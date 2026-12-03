//! One Android screen pane: the scrcpy stream from the backend, decoded with OpenH264 (ADR-024)
//! on its own thread, and the input sent back.
//!
//! Only the newest decoded frame is kept: when the UI is behind, older frames are dropped.
//!
//! A pane that is not on screen decodes nothing (ADR-024, rule 8 of `docs/AGENTS.md`): its
//! packets are read and dropped so the phone never blocks, and coming back asks the phone for a
//! new key frame ("reset video") and resumes from it.
//!
//! The Rotate button turns the view, not the phone ([`turn`]): frames are turned on the decode
//! thread, and touches on the turned picture are mapped back to the phone's screen.

mod gate;
mod turn;

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

use openh264::decoder::{DecodeOptions, Decoder, Flush};
use openh264::formats::YUVSource;
use senvakara_app::{Input, MirrorEvent, Sink};
use slint::platform::Key;
use slint::{Rgba8Pixel, SharedPixelBuffer};

use gate::{Admit, Gate};

/// The touch pointer id the server sees (one finger).
const FINGER: u64 = 1;

struct Shared {
    /// The newest frame to show, already turned, with the quarter turns it was turned by.
    frame: Mutex<Option<(SharedPixelBuffer<Rgba8Pixel>, u8)>>,
    /// The newest decoded frame as the phone sent it, so a turn can be shown without waiting
    /// for the phone (a still screen sends no frames).
    raw: Mutex<Option<SharedPixelBuffer<Rgba8Pixel>>>,
    /// Clockwise quarter turns of the view (0 to 3). Only the UI thread changes it.
    quarters: AtomicU8,
    ended: Mutex<Option<String>>,
    dirty: AtomicBool,
    /// Decoded frames since the pane started.
    frames: AtomicU32,
    /// The backend's mirror id once the stream has started, -1 before.
    remote: AtomicI64,
    /// The pane was closed: stop as soon as possible.
    closed: AtomicBool,
    /// The pane is on screen. A hidden pane drops every packet instead of decoding it.
    visible: AtomicBool,
    /// A new key frame was asked for before the stream had started; it is sent when it has.
    reset_wanted: AtomicBool,
    notify: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn mark(&self) {
        if !self.dirty.swap(true, Ordering::AcqRel) {
            (self.notify)();
        }
    }

    /// Show the newest frame turned by the current view rotation: `decoded` when given, else the
    /// last one decoded. Blocking: turning copies the frame, so never call it on the UI thread.
    fn show(&self, decoded: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        // Held while turning, so the decoder and a Rotate press cannot publish out of order:
        // whichever runs last shows the newest frame with the newest rotation.
        let mut raw = self.raw.lock().unwrap();
        if decoded.is_some() {
            *raw = decoded;
        }
        let Some(frame) = raw.as_ref() else {
            return;
        };
        let quarters = self.quarters.load(Ordering::Acquire);
        let turned = turn::turn(frame, quarters);
        *self.frame.lock().unwrap() = Some((turned, quarters));
        drop(raw);
        self.mark();
    }
}

/// What the view should show now.
pub struct Update {
    pub frame: Option<SharedPixelBuffer<Rgba8Pixel>>,
    pub ended: Option<String>,
    pub fps: Option<u32>,
}

pub struct MirrorPane {
    pub id: i32,
    pub title: String,
    pub route: String,
    pub hue: i32,
    backend: Arc<senvakara_app::App>,
    shared: Arc<Shared>,
    /// Size of the last frame as the phone sent it: touches must carry it or the server ignores
    /// them.
    size: Cell<(u16, u16)>,
    /// Quarter turns of the frame on screen, to map touches on it back to the phone.
    shown: Cell<u8>,
    fps_mark: Cell<(Instant, u32)>,
    pub fps: Cell<u32>,
    pub error: std::cell::RefCell<String>,
    pub ended: Cell<bool>,
    /// The newest frame, for a view that starts showing this pane (a still screen sends none).
    pub last: std::cell::RefCell<Option<SharedPixelBuffer<Rgba8Pixel>>>,
}

impl MirrorPane {
    /// Start mirroring `route_id`. `notify` must only queue a refresh on the UI thread.
    pub fn start(
        id: i32,
        backend: Arc<senvakara_app::App>,
        route_id: String,
        title: String,
        route: String,
        hue: i32,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            frame: Mutex::new(None),
            raw: Mutex::new(None),
            quarters: AtomicU8::new(0),
            ended: Mutex::new(None),
            dirty: AtomicBool::new(false),
            frames: AtomicU32::new(0),
            remote: AtomicI64::new(-1),
            closed: AtomicBool::new(false),
            visible: AtomicBool::new(true),
            reset_wanted: AtomicBool::new(false),
            notify: Box::new(notify),
        });

        let (packets, inbox) = mpsc::channel::<MirrorEvent>();
        std::thread::Builder::new()
            .name(format!("mirror-decode-{id}"))
            .spawn({
                let shared = shared.clone();
                move || decode_loop(inbox, &shared)
            })
            .ok();

        let sink: Sink<MirrorEvent> = {
            let shared = shared.clone();
            Arc::new(move |event| {
                !shared.closed.load(Ordering::Acquire) && packets.send(event).is_ok()
            })
        };
        backend.rt.spawn({
            let backend = backend.clone();
            let shared = shared.clone();
            async move {
                match backend.mirror_start(route_id, sink).await {
                    Ok(started) => {
                        shared.remote.store(started.id as i64, Ordering::Release);
                        if shared.closed.load(Ordering::Acquire) {
                            backend.mirror_stop(started.id);
                        }
                        request_reset(&backend, &shared, false);
                    }
                    Err(error) => {
                        *shared.ended.lock().unwrap() = Some(crate::inventory::friendly(&error));
                        shared.mark();
                    }
                }
            }
        });

        Self {
            id,
            title,
            route,
            hue,
            backend,
            shared,
            size: Cell::new((0, 0)),
            shown: Cell::new(0),
            fps_mark: Cell::new((Instant::now(), 0)),
            fps: Cell::new(0),
            error: Default::default(),
            ended: Cell::new(false),
            last: Default::default(),
        }
    }

    /// The pane came on screen or left it. While it is hidden nothing is decoded; coming back
    /// asks the phone for a new key frame, and the picture on screen stays until it arrives.
    pub fn set_visible(&self, visible: bool) {
        if self.shared.visible.swap(visible, Ordering::AcqRel) != visible && visible {
            request_reset(&self.backend, &self.shared, true);
        }
    }

    pub fn size(&self) -> (u16, u16) {
        self.size.get()
    }

    /// Take what changed since the last call. UI thread only.
    pub fn take(&self) -> Update {
        self.shared.dirty.store(false, Ordering::Release);
        let shown = self.shared.frame.lock().unwrap().take();
        let frame = shown.map(|(frame, quarters)| {
            let (width, height) = (frame.width() as u16, frame.height() as u16);
            // A quarter or three-quarter turn swapped the sides of the phone's frame.
            self.size.set(if quarters % 2 == 1 {
                (height, width)
            } else {
                (width, height)
            });
            self.shown.set(quarters);
            *self.last.borrow_mut() = Some(frame.clone());
            frame
        });
        let ended = self.shared.ended.lock().unwrap().take();
        if let Some(reason) = &ended {
            self.ended.set(true);
            *self.error.borrow_mut() = reason.clone();
        }
        let (since, count) = self.fps_mark.get();
        let now = self.shared.frames.load(Ordering::Relaxed);
        let fps = (since.elapsed().as_millis() >= 1000).then(|| {
            let fps = ((now - count) as f64 / since.elapsed().as_secs_f64()).round() as u32;
            self.fps_mark.set((Instant::now(), now));
            self.fps.set(fps);
            fps
        });
        Update { frame, ended, fps }
    }

    fn send(&self, input: Input) {
        let remote = self.shared.remote.load(Ordering::Acquire);
        if remote >= 0 && !self.ended.get() {
            let _ = self.backend.mirror_input(remote as u32, input);
        }
    }

    /// The phone's frame size and the point in it under (`x`, `y`), fractions of the picture on
    /// screen. `None` before the first frame.
    fn point(&self, x: f32, y: f32) -> Option<(u16, u16, i32, i32)> {
        let (width, height) = self.size.get();
        if width == 0 {
            return None;
        }
        let (x, y) = turn::to_device(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), self.shown.get());
        Some((
            width,
            height,
            (x * width as f32).round() as i32,
            (y * height as f32).round() as i32,
        ))
    }

    /// action: 0 down, 1 up, 2 move. `x`, `y` are fractions of the picture on screen.
    pub fn touch(&self, action: u8, x: f32, y: f32) {
        let Some((width, height, x, y)) = self.point(x, y) else {
            return;
        };
        self.send(Input::Touch {
            action,
            pointer_id: FINGER,
            x,
            y,
            width,
            height,
            pressure: if action == 1 { 0.0 } else { 1.0 },
        });
    }

    pub fn wheel(&self, x: f32, y: f32, up: bool) {
        let Some((width, height, x, y)) = self.point(x, y) else {
            return;
        };
        let (h, v) = turn::scroll_to_device(if up { 1.0 } else { -1.0 }, self.shown.get());
        self.send(Input::Scroll {
            x,
            y,
            width,
            height,
            h,
            v,
        });
    }

    fn press(&self, keycode: i32) {
        for action in [0, 1] {
            self.send(Input::Key {
                action,
                keycode,
                meta_state: 0,
            });
        }
    }

    /// A key typed while the screen has focus. Returns false when it is not forwarded.
    pub fn key(&self, text: &str, control: bool, alt: bool) -> bool {
        if control || alt {
            return false;
        }
        // Android key codes for the keys that are not text.
        const KEYS: [(Key, i32); 13] = [
            (Key::Backspace, 67),
            (Key::Return, 66),
            (Key::Tab, 61),
            (Key::Escape, 111),
            (Key::Delete, 112),
            (Key::UpArrow, 19),
            (Key::DownArrow, 20),
            (Key::LeftArrow, 21),
            (Key::RightArrow, 22),
            (Key::Home, 122),
            (Key::End, 123),
            (Key::PageUp, 92),
            (Key::PageDown, 93),
        ];
        let mut chars = text.chars();
        let (Some(first), None) = (chars.next(), chars.next()) else {
            return false;
        };
        if let Some((_, code)) = KEYS.iter().find(|(key, _)| char::from(*key) == first) {
            self.press(*code);
            return true;
        }
        if first.is_control() || ('\u{e000}'..='\u{f8ff}').contains(&first) {
            return false;
        }
        self.send(Input::Text {
            text: text.to_string(),
        });
        true
    }

    /// One of the phone's own buttons.
    pub fn tool(&self, id: &str) {
        match id {
            "back" => self.press(4),
            "home" => self.press(3),
            "recents" => self.press(187),
            "power" => self.press(26),
            "volume-down" => self.press(25),
            "volume-up" => self.press(24),
            "notifications" => self.send(Input::ExpandNotifications),
            "rotate" => self.turn_view(),
            _ => {}
        }
    }

    /// Turn the view a quarter clockwise. The last frame is shown turned at once, off the UI
    /// thread, because a still phone screen sends no new frame.
    fn turn_view(&self) {
        let quarters = (self.shared.quarters.load(Ordering::Acquire) + 1) % 4;
        self.shared.quarters.store(quarters, Ordering::Release);
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name(format!("mirror-turn-{}", self.id))
            .spawn(move || shared.show(None))
            .ok();
    }
}

impl Drop for MirrorPane {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        let remote = self.shared.remote.load(Ordering::Acquire);
        if remote >= 0 {
            self.backend.mirror_stop(remote as u32);
        }
    }
}

/// Ask the phone to restart its encoder, so a new config packet and key frame follow. Before the
/// stream has started the request is kept and sent when it has.
fn request_reset(backend: &senvakara_app::App, shared: &Shared, wanted: bool) {
    if wanted {
        shared.reset_wanted.store(true, Ordering::Release);
    }
    let remote = shared.remote.load(Ordering::Acquire);
    if remote >= 0 && shared.reset_wanted.swap(false, Ordering::AcqRel) {
        let _ = backend.mirror_input(remote as u32, Input::ResetVideo);
    }
}

fn new_decoder(shared: &Shared) -> Option<Decoder> {
    match Decoder::new() {
        Ok(decoder) => Some(decoder),
        Err(error) => {
            *shared.ended.lock().unwrap() =
                Some(format!("The video decoder could not start. ({error})"));
            shared.mark();
            None
        }
    }
}

fn decode_loop(inbox: mpsc::Receiver<MirrorEvent>, shared: &Shared) {
    let Some(mut decoder) = new_decoder(shared) else {
        return;
    };
    let mut gate = Gate::default();
    // The packet that follows a config event carries the new parameter sets.
    let mut config = false;
    for event in inbox {
        if shared.closed.load(Ordering::Acquire) {
            break;
        }
        match event {
            MirrorEvent::Config(_) => config = true,
            MirrorEvent::Packet { key, data, .. } => {
                let with_config = std::mem::take(&mut config);
                match gate.admit(shared.visible.load(Ordering::Acquire), key, with_config) {
                    Admit::Skip => continue,
                    Admit::Decode => {}
                    Admit::DecodeFresh => {
                        // Frames were skipped: start clean from this key frame.
                        let Some(fresh) = new_decoder(shared) else {
                            return;
                        };
                        decoder = fresh;
                    }
                }
                // One packet is one access unit (parameter sets are already prepended to key
                // frames by the adapter): decode it whole, without the flush that makes the
                // decoder lose its place between frames.
                let result = decoder.decode_with_options(
                    &data,
                    DecodeOptions::new().flush_after_decode(Flush::NoFlush),
                );
                // Errors before the first key frame are expected: keep going.
                if let Ok(Some(picture)) = result {
                    let (width, height) = picture.dimensions();
                    let mut buffer =
                        SharedPixelBuffer::<Rgba8Pixel>::new(width as u32, height as u32);
                    picture.write_rgba8(buffer.make_mut_bytes());
                    shared.frames.fetch_add(1, Ordering::Relaxed);
                    shared.show(Some(buffer));
                }
            }
            MirrorEvent::Ended(reason) => {
                *shared.ended.lock().unwrap() = Some(reason);
                shared.mark();
                break;
            }
        }
    }
}
