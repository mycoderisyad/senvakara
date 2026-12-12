//! Windows only: desktop notifications as toasts, the per-user identity a toast needs to carry
//! the app's name and icon, and the named pipe through which a second launch asks the first
//! instance to show its window (ADR-045).
//!
//! No `unsafe` here: the toasts are WinRT calls of the `windows` crate, the registry key is
//! written through `windows-registry`, and the pipe is tokio's. What that leaves out is said in
//! `tray.rs`: no COM activator, so a toast clicked after the app has ended does not start it.
//!
//! Threads: the toasts live on a thread of their own, so no call to the notification platform
//! waits on the UI thread; a click arrives on a thread of the system.

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use senvakara_app::logging;
use senvakara_app::paths::APP_ID;
use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::ServerOptions;
use windows::core::{IInspectable, HSTRING};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager, ToastNotifier};

use super::{fnv64, toast_xml, Toast};

/// The picture beside a toast. Written to the data folder, because the registry names a file.
const ICON: &[u8] = include_bytes!("../../ui/icons/app.png");
const ICON_FILE: &str = "notification-icon.png";
/// The toasts whose click is still heard. An older one stays in the notification centre, but a
/// click on it only brings nothing: its handler is gone with it.
const KEPT: usize = 32;
/// The one word a second launch sends.
const SHOW: &[u8] = b"show";

enum Order {
    Show(Toast),
    Stop,
}

/// The thread that shows toasts and keeps them until the app ends.
pub(crate) struct Toasts {
    orders: mpsc::Sender<Order>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Toasts {
    /// `data_dir` takes the icon file. `clicked` gets the id of a toast the user clicked; it is
    /// called on a thread of the system and should only queue work for the UI thread.
    pub(crate) fn start(data_dir: PathBuf, clicked: Arc<dyn Fn(u64) + Send + Sync>) -> Self {
        let (orders, inbox) = mpsc::channel();
        let worker = std::thread::spawn(move || work(&inbox, &data_dir, &clicked));
        Self {
            orders,
            worker: Some(worker),
        }
    }

    pub(crate) fn show(&self, toast: Toast) {
        let _ = self.orders.send(Order::Show(toast));
    }

    /// Release every toast object and end the thread. Blocking for as long as a toast that is
    /// being shown right now takes; called once, after the event loop has ended.
    pub(crate) fn stop(&mut self) {
        let _ = self.orders.send(Order::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn work(inbox: &mpsc::Receiver<Order>, data_dir: &Path, clicked: &Arc<dyn Fn(u64) + Send + Sync>) {
    let mut notifier: Option<ToastNotifier> = None;
    let mut shown: VecDeque<ToastNotification> = VecDeque::new();
    while let Ok(Order::Show(toast)) = inbox.recv() {
        if notifier.is_none() {
            // Without the identity Windows files the toast but may not show it (MON-SPIKE-04).
            if let Err(error) = register_identity(data_dir) {
                logging::warn(&format!("notifications: identity not registered: {error}"));
            }
            notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
                .map_err(|error| logging::warn(&format!("notifications: no notifier: {error}")))
                .ok();
        }
        let Some(notifier) = &notifier else { continue };
        match show(notifier, &toast, clicked) {
            Ok(notification) => {
                shown.push_back(notification);
                if shown.len() > KEPT {
                    shown.pop_front();
                }
            }
            // The text of an alert is not logged, only that it could not be shown.
            Err(error) => logging::warn(&format!("notifications: a toast failed: {error}")),
        }
    }
    // The toast objects go before the thread does: MON-SPIKE-04 saw a process that did not
    // end while it still held them.
    shown.clear();
}

fn show(
    notifier: &ToastNotifier,
    toast: &Toast,
    clicked: &Arc<dyn Fn(u64) + Send + Sync>,
) -> windows::core::Result<ToastNotification> {
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(toast_xml(toast)))?;
    let notification = ToastNotification::CreateToastNotification(&document)?;
    // One toast per alert in the notification centre: a later one with the tag replaces it.
    notification.SetTag(&HSTRING::from(format!("{:016x}", fnv64(&toast.tag))))?;
    notification.SetGroup(&HSTRING::from("alerts"))?;
    let (id, clicked) = (toast.id, clicked.clone());
    // The id comes from this closure, not from the arguments Windows hands back, so nothing a
    // toast carries is parsed.
    notification.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_, _| {
            clicked(id);
            Ok(())
        },
    ))?;
    notifier.Show(&notification)?;
    Ok(notification)
}

/// Give toasts of this app their name and icon: `HKCU\Software\Classes\AppUserModelId\<id>`
/// with `DisplayName` and `IconUri`, the values the Windows App SDK writes for an unpackaged
/// app (`AppNotificationUtility.cpp`, `RegisterAssets`). Per user, no administrator needed.
fn register_identity(data_dir: &Path) -> Result<(), String> {
    let icon = data_dir.join(ICON_FILE);
    let current = std::fs::metadata(&icon).is_ok_and(|file| file.len() == ICON.len() as u64);
    let icon = (current || std::fs::write(&icon, ICON).is_ok()).then_some(icon);
    let key = windows_registry::CURRENT_USER
        .create(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))
        .map_err(|error| error.to_string())?;
    key.set_expand_string("DisplayName", "Senvakara")
        .map_err(|error| error.to_string())?;
    match icon {
        Some(icon) => key
            .set_expand_string("IconUri", icon.to_string_lossy())
            .map_err(|error| error.to_string()),
        // Without the value Windows draws its default icon.
        None => Ok(()),
    }
}

/// The pipe of the instance that owns `data_dir`: one per data folder, as the instance lock,
/// and so one per user.
pub(crate) fn second_launch_name(data_dir: &Path) -> String {
    let folder = data_dir.to_string_lossy().to_lowercase();
    format!(r"\\.\pipe\{APP_ID}.{:016x}", fnv64(&folder))
}

/// Ask the instance behind `name` to show its window. Blocking for up to a second: called by
/// a second launch before it ends, never on a UI thread. False when nobody listened.
pub(crate) fn second_launch_show(name: &str) -> bool {
    for _ in 0..10 {
        // The first instance may still be starting, or busy with another caller.
        if let Ok(mut pipe) = std::fs::OpenOptions::new().write(true).open(name) {
            return pipe.write_all(SHOW).is_ok();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// The first instance's ear for a second launch.
pub(crate) struct SecondLaunch {
    task: tokio::task::JoinHandle<()>,
}

impl SecondLaunch {
    /// Listen on `name`. `asked` runs on a runtime thread for every launch that asks.
    ///
    /// The pipe takes writes only, from this PC only (tokio rejects remote clients unless
    /// told otherwise), under the default access list of a named pipe: the user who made it,
    /// administrators and the system may write. The only message it knows is one fixed word;
    /// anything else is dropped.
    pub(crate) fn listen(
        runtime: &tokio::runtime::Handle,
        name: String,
        asked: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let task = runtime.spawn(async move {
            // Only the first instance of the pipe insists on being the first: a name somebody
            // else already serves is not shared.
            let make = |first: bool| {
                ServerOptions::new()
                    .first_pipe_instance(first)
                    .access_outbound(false)
                    .create(&name)
                    .map_err(|error| logging::warn(&format!("second launch: no pipe: {error}")))
            };
            let Ok(mut waiting) = make(true) else { return };
            loop {
                if waiting.connect().await.is_err() {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
                // The next instance exists before this one goes, so the name is never free.
                let Ok(next) = make(false) else { return };
                let mut caller = std::mem::replace(&mut waiting, next);
                let mut word = [0u8; 16];
                let read = tokio::time::timeout(Duration::from_secs(2), caller.read(&mut word));
                if let Ok(Ok(length)) = read.await {
                    if &word[..length] == SHOW {
                        asked();
                    }
                }
            }
        });
        Self { task }
    }

    pub(crate) fn stop(&self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[test]
    fn each_data_folder_has_its_own_pipe_whatever_the_case_of_its_path() {
        let first = second_launch_name(Path::new("C:/Users/a/AppData/Roaming/senvakara"));
        assert!(first.starts_with(r"\\.\pipe\dev.senvakara.desktop."));
        assert_eq!(
            first,
            second_launch_name(Path::new("c:/users/A/appdata/roaming/SENVAKARA"))
        );
        assert_ne!(
            first,
            second_launch_name(Path::new("C:/Users/b/AppData/Roaming/senvakara"))
        );
    }

    #[test]
    fn a_second_launch_reaches_the_first_and_any_other_word_is_dropped() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let name = format!(
            r"\\.\pipe\senvakara-test-{}-{:016x}",
            std::process::id(),
            fnv64("a_second_launch_reaches_the_first")
        );
        let asked = Arc::new(AtomicU32::new(0));
        let counter = asked.clone();
        let listener = SecondLaunch::listen(runtime.handle(), name.clone(), move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });

        let mut stranger = None;
        for _ in 0..50 {
            stranger = std::fs::OpenOptions::new().write(true).open(&name).ok();
            if stranger.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        stranger.unwrap().write_all(b"quit").unwrap();
        assert!(second_launch_show(&name));
        for _ in 0..100 {
            if asked.load(Ordering::SeqCst) == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        listener.stop();
        std::thread::sleep(Duration::from_millis(100));
        assert!(!second_launch_show(&name), "nobody listens after the stop");
    }
}
