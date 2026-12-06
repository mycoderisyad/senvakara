use std::io::Cursor;
use std::sync::{Arc, Mutex};

use super::*;
use crate::rdpembed::RdpFrame;

const PIN: &str = "SHA256:41:7C:77:63:C4:E3:20:A6:B7:47:B3:CB:0C:6D:22:F9:37:41:B2:9A:32:B4:85:94:B8:EB:4C:14:4F:E6:D7:29";

fn endpoint(username: &str, security: Option<RdpSecurity>) -> RdpEndpoint {
    RdpEndpoint {
        address: "[2001:db8::7]".into(),
        port: 3390,
        username: username.into(),
        credential_target: Some("TERMSRV/2001:db8::7".into()),
        cert_fingerprint: security.map(|_| PIN.to_string()),
        cert_security: security,
        password_ref: Some("secret-x".into()),
    }
}

#[test]
fn a_session_is_refused_until_a_certificate_is_pinned() {
    assert_eq!(plan(&endpoint("alice", None)), Err(RdpEnd::NotTrusted));
    // A fingerprint without its security is not a usable pin either.
    let half = RdpEndpoint {
        cert_fingerprint: Some(PIN.into()),
        ..endpoint("alice", None)
    };
    assert_eq!(plan(&half), Err(RdpEnd::NotTrusted));
}

#[test]
fn a_host_trusted_with_nla_expects_nla() {
    let nla = plan(&endpoint("alice", Some(RdpSecurity::Nla))).unwrap();
    assert_eq!(
        nla,
        Plan {
            host: "2001:db8::7".into(),
            port: 3390,
            user: "alice".into(),
            domain: None,
            pin: PIN.into(),
            expect_nla: true,
            password_ref: Some("secret-x".into()),
        }
    );
    let tls = plan(&endpoint("alice", Some(RdpSecurity::Tls))).unwrap();
    assert!(!tls.expect_nla);
}

#[test]
fn a_domain_user_is_split_and_an_empty_user_is_refused() {
    let corp = plan(&endpoint("CORP\\bob", Some(RdpSecurity::Nla))).unwrap();
    assert_eq!(
        (corp.domain.as_deref(), corp.user.as_str()),
        (Some("CORP"), "bob")
    );
    let upn = plan(&endpoint("bob@corp.example", Some(RdpSecurity::Nla))).unwrap();
    assert_eq!((upn.domain, upn.user.as_str()), (None, "bob@corp.example"));
    let error = plan(&endpoint("  ", Some(RdpSecurity::Nla))).unwrap_err();
    assert!(matches!(error, RdpEnd::Refused(ref e) if e.code == ErrorCode::InvalidInput));
}

#[test]
fn the_password_never_shows_in_debug_output() {
    let request = RdpConnect {
        host_id: "host-1".into(),
        password: Some(Zeroizing::new("hunter2-not-real".into())),
        width: 1280,
        height: 800,
    };
    let shown = format!("{request:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("[secret]") && shown.contains("host-1"));
}

/// A sink that keeps every event and answers `keep`.
fn collect(keep: bool) -> (Sink<RdpEvent>, Arc<Mutex<Vec<RdpEvent>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    let sink: Sink<RdpEvent> = Arc::new(move |event| {
        seen.lock().unwrap().push(event);
        keep
    });
    (sink, events)
}

fn message(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = ((payload.len() + 1) as u32).to_le_bytes().to_vec();
    out.push(tag);
    out.extend_from_slice(payload);
    out
}

fn connected() -> Vec<u8> {
    message(0x82, &[2, 0, 1, 0, 1])
}

fn frame() -> Vec<u8> {
    message(0x83, &[2, 0, 1, 0, 1, 2, 3, 255, 4, 5, 6, 255])
}

fn ended(code: u8) -> Vec<u8> {
    message(0x8F, &[code, 1, 0, b'.'])
}

#[test]
fn a_session_reports_connected_then_frames_then_its_end() {
    let (sink, events) = collect(true);
    let ready = AtomicBool::new(false);
    let stream = [connected(), frame(), frame(), ended(10)].concat();
    let outcome = pump(&mut Cursor::new(stream), &sink, &ready);
    assert_eq!(outcome, Outcome::Ended(RdpEnd::ServerClosed));
    assert!(ready.load(Ordering::Acquire));
    let picture = RdpFrame {
        width: 2,
        height: 1,
        rgba: vec![1, 2, 3, 255, 4, 5, 6, 255],
    };
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            RdpEvent::Connected {
                width: 2,
                height: 1,
                security: RdpSecurity::Nla,
            },
            RdpEvent::Frame(picture.clone()),
            RdpEvent::Frame(picture),
        ]
    );
}

#[test]
fn messages_out_of_order_or_a_silent_exit_are_helper_failures() {
    let failed = Outcome::Ended(RdpEnd::HelperFailed);
    for stream in [
        // A frame before Connected, Connected twice, a Cert in a session.
        frame(),
        [connected(), connected()].concat(),
        message(0x81, &[]),
        // The helper exits without Ended, or mid-message.
        connected(),
        [connected(), vec![9, 0]].concat(),
    ] {
        let (sink, _) = collect(true);
        let ready = AtomicBool::new(false);
        assert_eq!(pump(&mut Cursor::new(stream), &sink, &ready), failed);
    }
    // A refusal before Connected is the helper's own reason.
    let (sink, events) = collect(true);
    let ready = AtomicBool::new(false);
    let outcome = pump(&mut Cursor::new(ended(2)), &sink, &ready);
    assert_eq!(outcome, Outcome::Ended(RdpEnd::CertChanged));
    assert!(events.lock().unwrap().is_empty() && !ready.load(Ordering::Acquire));
}

#[test]
fn a_viewer_that_left_stops_the_session() {
    let (sink, events) = collect(false);
    let ready = AtomicBool::new(false);
    let stream = [connected(), frame(), ended(0)].concat();
    let outcome = pump(&mut Cursor::new(stream), &sink, &ready);
    assert_eq!(outcome, Outcome::ViewerGone);
    assert_eq!(events.lock().unwrap().len(), 1);
}

#[test]
fn pointer_moves_merge_and_close_is_written_last() {
    let (ops, queue) = mpsc::channel();
    for x in 0..5 {
        ops.send(Op::Input(Input::Pointer { x, y: 1, mask: 0 }))
            .unwrap();
    }
    ops.send(Op::Input(Input::Pointer {
        x: 9,
        y: 9,
        mask: 1,
    }))
    .unwrap();
    ops.send(Op::Input(Input::Key {
        keysym: 0x61,
        down: true,
    }))
    .unwrap();
    ops.send(Op::Close).unwrap();
    ops.send(Op::Input(Input::ReleaseAll)).unwrap();
    let mut written = Vec::new();
    assert!(!write_session(&mut written, queue));
    let expected = [
        ipc::input_frame(Input::Pointer {
            x: 4,
            y: 1,
            mask: 0,
        }),
        ipc::input_frame(Input::Pointer {
            x: 9,
            y: 9,
            mask: 1,
        }),
        ipc::input_frame(Input::Key {
            keysym: 0x61,
            down: true,
        }),
        ipc::input_frame(Input::Close),
    ]
    .concat();
    assert_eq!(written, expected);
}

#[test]
fn a_failed_write_is_reported() {
    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (ops, queue) = mpsc::channel();
    ops.send(Op::Input(Input::CtrlAltDel)).unwrap();
    assert!(write_session(Broken, queue));
}

/// Against the real helper built in `rdp-helper/` (not part of the normal
/// run): a session to a closed local port ends as unreachable, reported to
/// the sink as the last event, and the helper is gone afterwards.
#[test]
#[ignore = "needs rdp-helper/target/debug/senvakara-rdp.exe"]
fn the_real_helper_ends_a_session_to_a_closed_port_as_unreachable() {
    use senvakara_storage::{HostUpsert, Protocol, SshAuth};
    let dir = std::env::temp_dir().join(format!("svk-rdpsession-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut state = AppState::open(dir.join("test.db")).unwrap();
    let id = {
        let db = state.db.get_mut().unwrap();
        let id = db
            .create_host(&HostUpsert {
                display_name: "Closed port".into(),
                os_family: "windows".into(),
                protocol: Protocol::Rdp,
                address: "127.0.0.1".into(),
                port: 1,
                username: "tester".into(),
                auth: SshAuth::Password,
                group_name: None,
                tags: Vec::new(),
                startup_snippet: None,
            })
            .unwrap()
            .id;
        db.pin_rdp_cert(&id, None, PIN, RdpSecurity::Nla).unwrap();
        id
    };
    let (sink, events) = collect(true);
    let request = RdpConnect {
        host_id: id,
        password: Some(Zeroizing::new("not-a-real-password".into())),
        width: 1024,
        height: 768,
    };
    let session = connect(&state, request, sink).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while events.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        *events.lock().unwrap(),
        vec![RdpEvent::Ended(RdpEnd::Unreachable)]
    );
    drop(session);
    drop(state);
    let _ = std::fs::remove_dir_all(dir);
}
