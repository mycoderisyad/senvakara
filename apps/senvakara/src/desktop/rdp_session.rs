//! A Remote Desktop host in the desktop pane, through the embedded client (ADR-041, proof of
//! concept). The helper process hands over whole pictures; the pane keeps at most one waiting
//! for the UI and sends the user's input out through the [`RdpSession`].
//!
//! The pane exists before any session does: the certificate and the password are settled
//! first (`crate::rdp`), and a session that ended can be followed by another try in the same
//! pane. Every try has a number, so a session that is still closing cannot paint over its
//! successor.

use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use senvakara_app::{RdpFrame, RdpSession};
use slint::SharedPixelBuffer;

use super::pane::Link;
use super::{DesktopPane, Shared};

/// The smallest desktop asked for: Windows refuses anything under 200 pixels a side.
const MIN_SIDE: f32 = 200.0;
/// Every side is a whole number of RemoteFX tiles. xrdp 0.10.7 drops the connection with "bad
/// geometry" when the edge tiles of its RemoteFX capture reach past a desktop that is not
/// (neutrinolabs/xrdp#3998).
const TILE: u16 = 64;
/// The smallest whole number of tiles that is at least [`MIN_SIDE`].
const MIN_TILED: u16 = 256;
/// The helper's limits (ADR-041, rule 7).
const MAX_SIDE: f32 = 8192.0;
const MAX_PIXELS: f32 = 16_777_216.0;

/// The desktop size to ask a host for: the picture area (`width` x `height` logical pixels at
/// `scale`) in physical pixels, inside the helper's limits and with sides that are whole
/// [`TILE`]s. The size is asked for once: the session is not resized when the window is (the
/// view scales the picture).
pub fn desktop_size(width: f32, height: f32, scale: f32) -> (u16, u16) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let side = |length: f32| {
        let pixels = if length.is_finite() {
            length * scale
        } else {
            0.0
        };
        pixels.clamp(MIN_SIDE, MAX_SIDE)
    };
    let (mut width, mut height) = (side(width), side(height));
    let pixels = width * height;
    if pixels > MAX_PIXELS {
        // Shrink both sides alike, so the picture keeps the shape of the area.
        let shrink = (MAX_PIXELS / pixels).sqrt();
        width = (width * shrink).max(MIN_SIDE);
        height = (height * shrink).max(MIN_SIDE);
    }
    // Rounded down to whole tiles, which only makes the picture smaller, except that the
    // smallest desktop is rounded up to stay at least MIN_SIDE.
    let tiled = |length: f32| (length as u16 / TILE * TILE).max(MIN_TILED);
    (tiled(width), tiled(height))
}

/// Where one try of a session puts its pictures. For the session's reader thread: it only
/// stores the picture and queues a redraw.
#[derive(Clone)]
pub struct Feed {
    shared: Arc<Shared>,
    attempt: u32,
}

impl Feed {
    /// Keep `frame` as the one picture waiting for the UI, replacing an older one. Returns
    /// false when the session should close: the pane is gone, another try took over, or the
    /// picture does not have the size it claims.
    pub fn frame(&self, frame: RdpFrame) -> bool {
        let shared = &self.shared;
        if shared.closed.load(Ordering::Acquire)
            || shared.attempt.load(Ordering::Acquire) != self.attempt
        {
            return false;
        }
        let (width, height) = (u32::from(frame.width), u32::from(frame.height));
        if width == 0 || height == 0 || frame.rgba.len() != (width * height * 4) as usize {
            return false;
        }
        let picture = SharedPixelBuffer::clone_from_slice(&frame.rgba, width, height);
        *shared.frame.lock().unwrap() = Some(picture);
        shared.mark();
        true
    }
}

impl DesktopPane {
    /// A pane for an embedded Remote Desktop session that is still to be started. `notify`
    /// must only queue a refresh on the UI thread.
    pub fn embedded(
        id: i32,
        title: String,
        hue: i32,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let link = Link::Rdp(RefCell::new(None));
        Self::with_link(id, title, hue, Self::shared(notify), link, "")
    }

    /// Whether this pane shows a Remote Desktop host through the embedded client.
    pub fn is_embedded(&self) -> bool {
        matches!(self.link, Link::Rdp(_))
    }

    /// Start try number `attempt`: whatever session was attached is closed, and only pictures
    /// put into the returned feed are shown from now on.
    pub fn rdp_begin(&self, attempt: u32) -> Feed {
        self.rdp_end();
        self.shared.attempt.store(attempt, Ordering::Release);
        Feed {
            shared: self.shared.clone(),
            attempt,
        }
    }

    /// The session of try `attempt` is running: input goes to it from now on. A session of an
    /// older try is closed instead.
    pub fn rdp_attach(&self, attempt: u32, session: RdpSession) {
        let Link::Rdp(slot) = &self.link else { return };
        if self.shared.attempt.load(Ordering::Acquire) != attempt {
            return;
        }
        session.set_visible(self.shared.visible.load(Ordering::Acquire));
        *slot.borrow_mut() = Some(session);
    }

    /// Close the attached session, if there is one. Dropping the handle ends it.
    pub fn rdp_end(&self) {
        if let Link::Rdp(slot) = &self.link {
            // Nothing is held on a host that is no longer there.
            self.release_all();
            slot.borrow_mut().take();
        }
    }

    /// What closing the tab ends, for the confirmation.
    pub fn closing_note(&self) -> &'static str {
        if self.is_embedded() {
            "The Remote Desktop session is closed. Programs running on the host are not affected."
        } else {
            "Screen sharing stops on the host. Programs running on its desktop are not affected."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> DesktopPane {
        DesktopPane::embedded(7, "office".into(), 0, || {})
    }

    fn frame(width: u16, height: u16, bytes: usize) -> RdpFrame {
        RdpFrame {
            width,
            height,
            rgba: vec![255; bytes],
        }
    }

    #[test]
    fn the_desktop_is_the_pane_in_physical_pixels_in_whole_tiles() {
        assert_eq!(desktop_size(1280.0, 704.0, 1.0), (1280, 704));
        assert_eq!(desktop_size(1264.0, 694.0, 1.5), (1856, 1024));
        // Partial tiles are rounded down, never up: the size from neutrinolabs/xrdp#3998.
        assert_eq!(desktop_size(1696.0, 841.4, 1.5), (2496, 1216));
        assert_eq!(desktop_size(1265.0, 695.9, 1.0), (1216, 640));
        assert_eq!(desktop_size(801.0, 601.0, 1.25), (960, 704));
    }

    #[test]
    fn the_desktop_stays_inside_the_limits_of_the_helper() {
        // Too small, missing or nonsense: the smallest desktop.
        assert_eq!(desktop_size(0.0, 0.0, 1.0), (256, 256));
        assert_eq!(desktop_size(-5.0, f32::NAN, 1.0), (256, 256));
        assert_eq!(desktop_size(800.0, 600.0, 0.0), (768, 576));
        assert_eq!(desktop_size(800.0, 600.0, f32::INFINITY), (768, 576));
        // One side past the limit.
        assert_eq!(desktop_size(20000.0, 600.0, 1.0), (8192, 576));
        // Both sides fit but the picture would be too large: shrunk alike.
        let (width, height) = desktop_size(8000.0, 4000.0, 1.0);
        assert!(u32::from(width) * u32::from(height) <= 16_777_216);
        assert!(width % TILE == 0 && height % TILE == 0);
        assert!((f32::from(width) / f32::from(height) - 2.0).abs() < 0.01);
        assert!(width > 5700 && height > 2850, "{width}x{height}");
        let (width, height) = desktop_size(f32::INFINITY, f32::INFINITY, 3.0);
        assert!(u32::from(width) * u32::from(height) <= 16_777_216);
        assert!(width >= 200 && height >= 200);
    }

    #[test]
    fn one_picture_waits_and_a_newer_one_replaces_it() {
        let pane = pane();
        let feed = pane.rdp_begin(1);
        assert!(feed.frame(frame(2, 1, 8)));
        assert!(feed.frame(frame(4, 2, 32)));
        let update = pane.take();
        let picture = update.frame.expect("the newest picture");
        assert_eq!((picture.width(), picture.height()), (4, 2));
        // Taken once: nothing waits until the next picture.
        assert!(pane.take().frame.is_none());
    }

    #[test]
    fn a_picture_with_the_wrong_size_closes_the_session() {
        let pane = pane();
        let feed = pane.rdp_begin(1);
        assert!(!feed.frame(frame(2, 2, 15)));
        assert!(!feed.frame(frame(0, 2, 0)));
        assert!(!feed.frame(frame(2, 2, 17)));
        assert!(pane.take().frame.is_none());
    }

    #[test]
    fn an_older_try_and_a_closed_pane_are_turned_away() {
        let pane = pane();
        let old = pane.rdp_begin(1);
        let new = pane.rdp_begin(2);
        assert!(!old.frame(frame(2, 1, 8)));
        assert!(new.frame(frame(2, 1, 8)));
        drop(pane);
        assert!(!new.frame(frame(2, 1, 8)));
    }

    #[test]
    fn the_closing_note_names_what_ends() {
        assert!(pane().is_embedded());
        assert!(pane().closing_note().contains("Remote Desktop session"));
    }
}
