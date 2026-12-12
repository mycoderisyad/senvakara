//! Platform hooks: the Slint backend the window uses, files dragged in from Windows Explorer,
//! and what the tray needs of the system: bringing the window to the front, desktop
//! notifications and the hand-over from a second launch. The last two are Windows code in
//! `windows.rs`; other systems get `elsewhere.rs`, which does nothing yet.

#[cfg(not(windows))]
mod elsewhere;
#[cfg(windows)]
mod windows;

#[cfg(not(windows))]
pub(crate) use self::elsewhere::{second_launch_name, second_launch_show, SecondLaunch, Toasts};
#[cfg(windows)]
pub(crate) use self::windows::{second_launch_name, second_launch_show, SecondLaunch, Toasts};

/// One desktop notification to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Toast {
    /// Handed back when the user clicks it.
    pub(crate) id: u64,
    pub(crate) title: String,
    pub(crate) body: String,
    /// What it is about: a later notification with the same tag takes its place in the
    /// notification centre.
    pub(crate) tag: String,
}

/// FNV-1a, 64 bit: a name for a pipe or a tag that is the same in every build of the app.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn fnv64(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The document of a toast: a title and one line, both as plain text. A click hands back
/// nothing the app reads; the app knows the toast by its id.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn toast_xml(toast: &Toast) -> String {
    // XML has no place for control characters, and markup in a name must stay text.
    let plain = |text: &str| -> String {
        text.chars()
            .filter(|c| !c.is_control())
            .map(|c| match c {
                '&' => "&amp;".to_string(),
                '<' => "&lt;".to_string(),
                '>' => "&gt;".to_string(),
                '"' => "&quot;".to_string(),
                c => c.to_string(),
            })
            .collect()
    };
    format!(
        "<toast launch=\"toast={}\" activationType=\"foreground\"><visual>\
         <binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding>\
         </visual></toast>",
        toast.id,
        plain(&toast.title),
        plain(&toast.body)
    )
}

/// Show `window` if it is hidden or minimised and bring it in front of other programs. Only
/// for something the user just did: a click on the tray icon or a notification, a second
/// launch. On Windows winit taps Alt to be allowed in front (`force_window_active`).
pub(crate) fn bring_to_front(window: &slint::Window) {
    use slint::winit_030::WinitWindowAccessor;
    let _ = window.show();
    window.set_minimized(false);
    window.with_winit_window(|w| w.focus_window());
}

/// Pick the Slint backend before the first window exists.
///
/// - Renderer: Slint's software renderer unless `SLINT_BACKEND` names another. With the
///   FemtoVG/OpenGL renderer an idle window cost about 0.5 % of a core in a time-critical
///   thread of the Intel OpenGL driver even with no frames drawn; the software renderer idled
///   at 0.16 % in total (TESTING §9, 2026-11-22). `SLINT_BACKEND=winit-femtovg` brings
///   OpenGL back.
/// - Title bar: always dark (dark theme only, ADR-023), whatever the Windows setting says.
pub(crate) fn select_backend() -> anyhow::Result<()> {
    let mut selector =
        slint::BackendSelector::new().with_winit_window_attributes_hook(|attributes| {
            attributes.with_theme(Some(slint::winit_030::winit::window::Theme::Dark))
        });
    if std::env::var_os("SLINT_BACKEND").is_none() {
        selector = selector
            .backend_name("winit".into())
            .renderer_name("software".into());
    }
    selector.select()?;
    Ok(())
}

/// What a drag of files from Windows Explorer is doing over the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FileEvent {
    /// A file is held over the window. Reported once per file of the drag.
    Hovered,
    /// The files were taken away again without being dropped.
    Left,
    /// One file was dropped. A drop of several files reports each one.
    Dropped(std::path::PathBuf),
}

/// Hear about files dragged onto `window` from Explorer, and about the window being moved or
/// resized (`placed`). Slint 1.18.1 has `DropArea` for drags that start inside the app, but its
/// winit backend does not hand drops from other programs to it, so they are read from the winit
/// window events instead. Minimising and restoring on Windows arrive only as a move or resize
/// (winit has no occlusion event there), and a `changed minimized` handler in Slint was not
/// called on a restore (seen 2026-11-27), so `placed` is how the app learns of both; it then
/// asks [`is_minimized`]. The events
/// go on to Slint untouched. With a backend other than winit nothing is reported.
///
/// Both handlers run on the UI thread, inside the event loop: they should only note the event.
pub(crate) fn on_window_events(
    window: &slint::Window,
    files: impl Fn(FileEvent) + 'static,
    placed: impl Fn() + 'static,
) {
    use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
    window.on_winit_window_event(move |_, event| {
        match event {
            WindowEvent::HoveredFile(_) => files(FileEvent::Hovered),
            WindowEvent::HoveredFileCancelled => files(FileEvent::Left),
            WindowEvent::DroppedFile(path) => files(FileEvent::Dropped(path.clone())),
            WindowEvent::Resized(_) | WindowEvent::Moved(_) => placed(),
            _ => {}
        }
        EventResult::Propagate
    });
}

/// Whether the window is minimised, asked of winit itself (Slint's own flag can lag behind a
/// restore). False when it cannot tell.
pub(crate) fn is_minimized(window: &slint::Window) -> bool {
    use slint::winit_030::WinitWindowAccessor;
    window
        .with_winit_window(|w| w.is_minimized())
        .flatten()
        .unwrap_or_else(|| window.is_minimized())
}

/// Whether `url` is a page on github.com that may be opened in the user's browser: it starts
/// with `https://github.com/` and holds only visible ASCII without a quote, so the address the
/// OS receives is one plain argument.
pub(crate) fn is_github_url(url: &str) -> bool {
    url.starts_with("https://github.com/") && url.bytes().all(|b| b.is_ascii_graphic() && b != b'"')
}

/// Opens a github.com page in the user's default browser. Anything else is refused. The OS
/// handler is started with the address as one argument, never through a shell string.
pub(crate) fn open_github_page(url: &str) -> Result<(), String> {
    if !is_github_url(url) {
        return Err("Senvakara opens only pages on github.com in the browser.".into());
    }
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    };
    command
        .spawn()
        .map(drop)
        .map_err(|_| format!("Could not open the browser. Open {url} yourself."))
}

/// Puts the per-file events of one drag back together: whether files are being held over the
/// window, and the paths of one drop.
#[derive(Default)]
pub(crate) struct FileDrops {
    hovering: std::cell::Cell<bool>,
    dropped: std::cell::RefCell<Vec<std::path::PathBuf>>,
}

impl FileDrops {
    /// A file is held over the window. True for the first file of a drag.
    pub(crate) fn hovered(&self) -> bool {
        !self.hovering.replace(true)
    }

    /// The drag ended, by leaving or by dropping. True when one was going on.
    pub(crate) fn ended(&self) -> bool {
        self.hovering.replace(false)
    }

    /// A file was dropped. True for the first file of a drop: the caller then arranges for
    /// [`FileDrops::take`] to run once the rest of the drop has been reported.
    pub(crate) fn dropped(&self, path: std::path::PathBuf) -> bool {
        let mut dropped = self.dropped.borrow_mut();
        dropped.push(path);
        dropped.len() == 1
    }

    /// The files of the drop, in the order they were reported.
    pub(crate) fn take(&self) -> Vec<std::path::PathBuf> {
        std::mem::take(&mut *self.dropped.borrow_mut())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_of_one_drop_are_delivered_together_and_only_once() {
        let drops = FileDrops::default();
        assert!(drops.dropped("C:/keys/id_ed25519".into()));
        assert!(!drops.dropped("C:/keys/id_rsa".into()));
        let files = drops.take();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0], std::path::PathBuf::from("C:/keys/id_ed25519"));
        assert!(drops.take().is_empty());
        // The next drop starts a new batch.
        assert!(drops.dropped("C:/keys/other".into()));
    }

    #[test]
    fn a_drag_of_several_files_enters_once_and_ends_once() {
        let drops = FileDrops::default();
        assert!(drops.hovered());
        assert!(!drops.hovered());
        assert!(drops.ended());
        assert!(!drops.ended());
        assert!(drops.hovered());
    }

    #[test]
    fn a_toast_carries_names_as_text_and_no_control_character() {
        let xml = toast_xml(&Toast {
            id: 7,
            title: "Disk <b>full</b> & \"more\"".into(),
            body: "Started in Shop.\u{0}\u{1b}[31m\n".into(),
            tag: "a1|disk".into(),
        });
        assert!(xml.starts_with("<toast launch=\"toast=7\" activationType=\"foreground\">"));
        assert!(xml.contains("<text>Disk &lt;b&gt;full&lt;/b&gt; &amp; &quot;more&quot;</text>"));
        assert!(xml.contains("<text>Started in Shop.[31m</text>"));
        assert!(!xml.contains("> <"), "no layout between the elements");
    }

    #[test]
    fn the_hash_behind_pipe_names_and_tags_never_changes() {
        // The published FNV-1a test vectors.
        assert_eq!(fnv64(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv64("a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv64("foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn only_pages_on_github_com_may_be_opened() {
        assert!(is_github_url("https://github.com/login/device"));
        assert!(is_github_url(
            "https://github.com/apps/senvakara/installations/new"
        ));
        assert!(!is_github_url("http://github.com/login/device"));
        assert!(!is_github_url("https://github.com.evil.example/login"));
        assert!(!is_github_url("https://github.com"));
        assert!(!is_github_url("https://gist.github.com/x"));
        assert!(!is_github_url("file:///C:/Windows/System32/calc.exe"));
        assert!(!is_github_url(""));
        assert!(!is_github_url("https://github.com/a b"));
        assert!(!is_github_url("https://github.com/a\"\" --flag"));
        assert!(!is_github_url("https://github.com/a\nb"));
    }

    #[test]
    fn a_refused_address_is_never_handed_to_the_os() {
        let error = open_github_page("https://example.com/").unwrap_err();
        assert!(error.contains("github.com"));
    }
}
