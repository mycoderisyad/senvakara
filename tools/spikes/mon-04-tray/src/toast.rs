//! Toasts two ways, for the comparison in the record:
//!
//! - `winrt`: the WinRT toast API through the `windows` crate. The toast carries a `launch`
//!   argument (`app=..&alert=..`), so a click on its body names the alert; plus a COM activator
//!   (`INotificationActivationCallback`) so a click from Action Center after the process ended
//!   starts the app again with that argument.
//! - `notify-rust`: the candidate crate. Its Windows backend (tauri-winrt-notification 0.8)
//!   writes no `launch` attribute and registers no activator.

use std::cell::RefCell;
use std::sync::{Arc, OnceLock};

use windows::core::{implement, Interface, Ref, BOOL, GUID, HSTRING, IInspectable, IUnknown, PCWSTR};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastDismissedEventArgs, ToastFailedEventArgs, ToastNotification,
    ToastNotificationManager, ToastNotifier,
};
use windows::Win32::Foundation::CLASS_E_NOAGGREGATION;
use windows::Win32::System::Com::{
    CoRegisterClassObject, IClassFactory, IClassFactory_Impl, CLSCTX_LOCAL_SERVER,
    REGCLS_MULTIPLEUSE,
};
use windows::Win32::UI::Notifications::{
    INotificationActivationCallback, INotificationActivationCallback_Impl,
    NOTIFICATION_USER_INPUT_DATA,
};

use crate::log::event;
use crate::{clsid, AUMID};

/// What a toast reports back. Called on a WinRT or COM thread: hop to the UI thread yourself.
pub type Sink = Arc<dyn Fn(String) + Send + Sync>;

pub struct Alert {
    pub app: String,
    pub alert: String,
    pub title: String,
    pub body: String,
}

thread_local! {
    /// Shown toasts stay referenced so their event handlers live as long as the process.
    static SHOWN: RefCell<Vec<(ToastNotifier, ToastNotification)>> = const { RefCell::new(Vec::new()) };
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn show_winrt(n: u32, alert: &Alert, sink: Sink) -> windows::core::Result<()> {
    let launch = format!("app={}&alert={}&toast={n}", alert.app, alert.alert);
    let xml = format!(
        r#"<toast launch="{l}" activationType="foreground"><visual><binding template="ToastGeneric"><text>{t}</text><text>{b}</text></binding></visual><actions><action content="Open alert" arguments="{l}&amp;via=button" activationType="foreground"/></actions></toast>"#,
        l = xml_escape(&launch),
        t = xml_escape(&alert.title),
        b = xml_escape(&alert.body),
    );
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;

    let on_activated = sink.clone();
    toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_, args| {
            let args: &Option<IInspectable> = &args;
            let text = args
                .as_ref()
                .and_then(|a| a.cast::<ToastActivatedEventArgs>().ok())
                .and_then(|a| a.Arguments().ok())
                .map(|h| h.to_string())
                .unwrap_or_default();
            on_activated(format!("toast {n} activated (in-process Activated event) args={text:?}"));
            Ok(())
        },
    ))?;
    let on_dismissed = sink.clone();
    toast.Dismissed(&TypedEventHandler::<ToastNotification, ToastDismissedEventArgs>::new(
        move |_, args| {
            let args: &Option<ToastDismissedEventArgs> = &args;
            let reason = args.as_ref().and_then(|a| a.Reason().ok());
            on_dismissed(format!("toast {n} dismissed reason={reason:?}"));
            Ok(())
        },
    ))?;
    let on_failed = sink;
    toast.Failed(&TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(
        move |_, args| {
            let args: &Option<ToastFailedEventArgs> = &args;
            let code = args.as_ref().and_then(|a| a.ErrorCode().ok());
            on_failed(format!("toast {n} failed code={code:?}"));
            Ok(())
        },
    ))?;

    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?;
    let setting = notifier.Setting();
    event(format!("toast {n} (winrt): notifier setting for {AUMID} = {setting:?}"));
    notifier.Show(&toast)?;
    event(format!("toast {n} (winrt) shown: launch={launch:?}"));
    SHOWN.with(|s| s.borrow_mut().push((notifier, toast)));
    Ok(())
}

/// Releases the shown toasts while COM is still initialised on this thread (call after the
/// event loop, before `CoUninitialize`).
pub fn release_shown() -> usize {
    SHOWN.with(|s| {
        let n = s.borrow().len();
        s.borrow_mut().clear();
        n
    })
}

/// How many toasts of this app sit in Action Center now.
pub fn history_count() -> String {
    let count = ToastNotificationManager::History()
        .and_then(|h| h.GetHistoryWithId(&HSTRING::from(AUMID)))
        .and_then(|v| v.Size());
    format!("{count:?}")
}

pub fn show_notify_rust(n: u32, alert: &Alert, sink: Sink) -> Result<(), String> {
    let mut note = notify_rust::Notification::new();
    note.summary(&alert.title).body(&alert.body).app_id(AUMID);
    let handle = note.show().map_err(|e| e.to_string())?;
    event(format!(
        "toast {n} (notify-rust) shown for app={} alert={} (the alert lives only in this closure)",
        alert.app, alert.alert
    ));
    let (app, id) = (alert.app.clone(), alert.alert.clone());
    std::thread::spawn(move || {
        // One blocked thread per toast until it is clicked or closed.
        handle.wait_for_action(|action| {
            sink(format!(
                "toast {n} (notify-rust) wait_for_action={action:?} (captured app={app} alert={id})"
            ))
        });
    });
    Ok(())
}

// ---------- COM activator ----------

static ACTIVATION_SINK: OnceLock<Sink> = OnceLock::new();

#[implement(INotificationActivationCallback)]
struct Activator;

impl INotificationActivationCallback_Impl for Activator_Impl {
    fn Activate(
        &self,
        appusermodelid: &PCWSTR,
        invokedargs: &PCWSTR,
        _data: *const NOTIFICATION_USER_INPUT_DATA,
        count: u32,
    ) -> windows::core::Result<()> {
        // SAFETY: COM hands valid NUL-terminated strings (or null) for the call's duration.
        let aumid = unsafe { appusermodelid.to_string() }.unwrap_or_default();
        let args = if invokedargs.is_null() {
            String::new()
        } else {
            // SAFETY: as above.
            unsafe { invokedargs.to_string() }.unwrap_or_default()
        };
        let line = format!("COM Activate aumid={aumid:?} args={args:?} inputs={count}");
        match ACTIVATION_SINK.get() {
            Some(sink) => sink(line),
            None => event(line),
        }
        Ok(())
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<'_, IUnknown>,
        iid: *const GUID,
        object: *mut *mut core::ffi::c_void,
    ) -> windows::core::Result<()> {
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let unknown: IUnknown = Activator.into();
        // SAFETY: COM passes valid iid and out pointers.
        unsafe { unknown.query(iid, object).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

/// Registers the activator class object for this process. Needs COM initialised (STA) on the
/// calling thread, which must pump messages: the Slint event loop does.
/// What the shell does when a toast of this AUMID is clicked: create the registered activator
/// out of process (COM starts the LocalServer32 command if no process has registered the class)
/// and call Activate. Used only by `--com-selftest`; the argument carries `selftest=1`, so the
/// receiving app logs it and opens no window.
pub fn com_selftest(args: &str) -> windows::core::Result<()> {
    use windows::Win32::System::Com::CoCreateInstance;
    // SAFETY: CLSID is static; COM returns a proxy for the interface.
    let callback: INotificationActivationCallback =
        unsafe { CoCreateInstance(&clsid(), None, CLSCTX_LOCAL_SERVER)? };
    let aumid = HSTRING::from(AUMID);
    let args = HSTRING::from(args);
    // SAFETY: valid strings for the call; no input data.
    unsafe { callback.Activate(PCWSTR(aumid.as_ptr()), PCWSTR(args.as_ptr()), &[]) }
}

pub fn revoke_activator(cookie: u32) -> windows::core::Result<()> {
    // SAFETY: the cookie came from CoRegisterClassObject in this process.
    unsafe { windows::Win32::System::Com::CoRevokeClassObject(cookie) }
}

pub fn register_activator(sink: Sink) -> windows::core::Result<u32> {
    let _ = ACTIVATION_SINK.set(sink);
    let factory: IClassFactory = Factory.into();
    // SAFETY: CLSID is a static GUID; the factory is a live COM object.
    unsafe { CoRegisterClassObject(&clsid(), &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE) }
}
