//! Byte layouts copied from the helper's own tests
//! (`rdp-helper/src/ipc/tests.rs`), so both sides are held to one format.

use std::io::Cursor;

use super::*;

const PIN: &str = "SHA256:41:7C:77:63:C4:E3:20:A6:B7:47:B3:CB:0C:6D:22:F9:37:41:B2:9A:32:B4:85:94:B8:EB:4C:14:4F:E6:D7:29";

/// Encodes a message the way the helper's tests do.
fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = (u32::try_from(payload.len()).unwrap() + 1)
        .to_le_bytes()
        .to_vec();
    out.push(tag);
    out.extend_from_slice(payload);
    out
}

fn text(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(&u16::try_from(value.len()).unwrap().to_le_bytes());
    out.extend_from_slice(value.as_bytes());
}

fn request<'a>(domain: Option<&'a str>, pin: &'a str) -> ConnectRequest<'a> {
    ConnectRequest {
        host: "10.0.0.5",
        port: 3389,
        user: "alice",
        domain,
        pin,
        expect_nla: true,
        width: 1280,
        height: 800,
    }
}

/// The helper's `connect_payload("CORP", PIN, 1)`.
fn connect_payload(domain: &str, expect_nla: u8) -> Vec<u8> {
    let mut p = Vec::new();
    text(&mut p, "10.0.0.5");
    p.extend_from_slice(&3389u16.to_le_bytes());
    text(&mut p, "alice");
    text(&mut p, domain);
    text(&mut p, PIN);
    p.push(expect_nla);
    p.extend_from_slice(&1280u16.to_le_bytes());
    p.extend_from_slice(&800u16.to_le_bytes());
    p
}

fn read_all(bytes: &[u8]) -> Result<Vec<HelperMessage>, IpcError> {
    let mut input = Cursor::new(bytes);
    let mut messages = Vec::new();
    while let Some(message) = read_message(&mut input)? {
        messages.push(message);
    }
    Ok(messages)
}

#[test]
fn every_app_message_has_the_helpers_byte_layout() {
    let mut probe = Vec::new();
    text(&mut probe, "rdp.example.test");
    probe.extend_from_slice(&3390u16.to_le_bytes());
    assert_eq!(
        probe_frame("rdp.example.test", 3390).unwrap(),
        frame(0x01, &probe)
    );

    let mut expected = frame(0x02, &connect_payload("CORP", 1));
    expected.extend(frame(0x03, "p\u{e4}ss w0rd".as_bytes()));
    let sent = connect_frames(&request(Some("CORP"), PIN), "p\u{e4}ss w0rd").unwrap();
    assert_eq!(*sent, expected);
    // No domain is an empty string on the wire.
    let mut expected = frame(0x02, &connect_payload("", 1));
    expected.extend(frame(0x03, b"x"));
    assert_eq!(*connect_frames(&request(None, PIN), "x").unwrap(), expected);

    let inputs = [
        (
            Input::Key {
                keysym: 0xff0d,
                down: true,
            },
            frame(0x10, &[0x0d, 0xff, 0, 0, 1]),
        ),
        (
            Input::Pointer {
                x: 16,
                y: 32,
                mask: 5,
            },
            frame(0x11, &[0x10, 0x00, 0x20, 0x00, 0x05]),
        ),
        (Input::ReleaseAll, frame(0x12, &[])),
        (Input::CtrlAltDel, frame(0x13, &[])),
        (Input::Visible(false), frame(0x14, &[0])),
        (Input::Close, frame(0x1F, &[])),
    ];
    for (input, bytes) in inputs {
        assert_eq!(input_frame(input), bytes, "{input:?}");
    }
}

#[test]
fn fields_the_helper_would_refuse_are_refused_here_first() {
    assert!(probe_frame("", 3389).is_err());
    assert!(probe_frame("a b", 3389).is_err());
    assert!(probe_frame("a\u{7}b", 3389).is_err());
    assert!(probe_frame(&"h".repeat(256), 3389).is_err());
    assert!(probe_frame(&"h".repeat(255), 3389).is_ok());
    assert!(probe_frame("host", 0).is_err());

    let ok = request(None, PIN);
    assert!(connect_frames(&ok, "pw").is_ok());
    let bad_pin = request(None, "SHA256:AB");
    assert!(connect_frames(&bad_pin, "pw").is_err());
    let lower_pin = PIN.to_lowercase();
    assert!(connect_frames(&request(None, &lower_pin), "pw").is_err());
    let no_user = ConnectRequest { user: "", ..ok };
    assert!(connect_frames(&no_user, "pw").is_err());
    let line_break = ConnectRequest {
        user: "alice\nbob",
        ..request(None, PIN)
    };
    assert!(connect_frames(&line_break, "pw").is_err());
    let long_domain = "d".repeat(257);
    assert!(connect_frames(&request(Some(&long_domain), PIN), "pw").is_err());
    let huge = ConnectRequest {
        width: 8192,
        height: 2049,
        ..request(None, PIN)
    };
    assert!(connect_frames(&huge, "pw").is_err());
    let empty = ConnectRequest {
        width: 0,
        ..request(None, PIN)
    };
    assert!(connect_frames(&empty, "pw").is_err());
    assert!(connect_frames(&request(None, PIN), &"p".repeat(1025)).is_err());
    assert!(connect_frames(&request(None, PIN), &"p".repeat(1024)).is_ok());
}

#[test]
fn a_refused_connect_never_mentions_the_password() {
    let secret = "hunter2-not-real";
    for request in [request(None, "SHA256:AB"), request(Some("a\u{0}b"), PIN)] {
        let reason = connect_frames(&request, secret).unwrap_err();
        assert!(!reason.contains(secret));
    }
}

/// The helper's `cert_message`, `connected_message`, `frame_message` and
/// `ended_message` with the values of its layout test.
fn helper_stream() -> Vec<u8> {
    let mut cert = Vec::new();
    text(&mut cert, PIN);
    text(&mut cert, "CN=host[31m");
    text(&mut cert, "CN=host");
    text(&mut cert, "2027-01-01T00:00:00Z");
    cert.push(1);
    let mut stream = frame(0x81, &cert);
    stream.extend(frame(0x82, &[0x00, 0x04, 0x00, 0x03, 2]));
    stream.extend(frame(0x83, &[2, 0, 1, 0, 1, 2, 3, 255, 4, 5, 6, 255]));
    let mut ended = vec![2];
    text(
        &mut ended,
        "The host presented a different certificate than the trusted one.",
    );
    stream.extend(frame(0x8F, &ended));
    stream
}

#[test]
fn every_helper_message_decodes() {
    let messages = read_all(&helper_stream()).unwrap();
    assert_eq!(
        messages,
        vec![
            HelperMessage::Cert(CertInfo {
                fingerprint: PIN.into(),
                subject: "CN=host[31m".into(),
                issuer: "CN=host".into(),
                not_after: "2027-01-01T00:00:00Z".into(),
                security: RdpSecurity::Nla,
            }),
            HelperMessage::Connected {
                width: 1024,
                height: 768,
                security: RdpSecurity::Tls,
            },
            HelperMessage::Frame(RdpFrame {
                width: 2,
                height: 1,
                rgba: vec![1, 2, 3, 255, 4, 5, 6, 255],
            }),
            HelperMessage::Ended(RdpEnd::CertChanged),
        ]
    );
}

#[test]
fn an_oversized_frame_is_refused_before_its_pixels_are_allocated() {
    // The declared length is over the cap of the largest possible frame.
    let mut bytes = (MAX_FRAME + 1).to_le_bytes().to_vec();
    bytes.push(0x83);
    assert_eq!(read_all(&bytes), Err(IpcError::TooLarge));
    assert_eq!(read_all(&u32::MAX.to_le_bytes()), Err(IpcError::TooLarge));

    // A length within the cap but a desktop over the limits: refused after
    // the four size bytes, with no pixel data present at all.
    let mut bytes = MAX_FRAME.to_le_bytes().to_vec();
    bytes.extend_from_slice(&[0x83, 0x00, 0x20, 0x01, 0x20]); // 8192 x 8193
    assert_eq!(read_all(&bytes), Err(IpcError::TooLarge));
    let mut bytes = MAX_FRAME.to_le_bytes().to_vec();
    bytes.extend_from_slice(&[0x83, 0x00, 0x20, 0x01, 0x08]); // 8192 x 2049
    assert_eq!(read_all(&bytes), Err(IpcError::TooLarge));
    let mut bytes = 5u32.to_le_bytes().to_vec();
    bytes.extend_from_slice(&[0x83, 0, 0, 1, 0]); // 0 x 1
    assert_eq!(read_all(&bytes), Err(IpcError::TooLarge));

    // A length that does not match the declared size, larger or smaller.
    let mut bytes = (5 + 12u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(&[0x83, 2, 0, 1, 0]);
    bytes.extend_from_slice(&[0; 12]);
    assert_eq!(read_all(&bytes), Err(IpcError::Malformed));
    let mut bytes = (5 + 4u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(&[0x83, 2, 0, 1, 0, 0, 0, 0, 0]);
    assert_eq!(read_all(&bytes), Err(IpcError::Malformed));
    // A frame cut short.
    let mut bytes = (5 + 8u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(&[0x83, 2, 0, 1, 0, 1, 2, 3]);
    assert_eq!(read_all(&bytes), Err(IpcError::Truncated));
}

#[test]
fn other_messages_are_capped_and_checked_field_by_field() {
    // Over the cap for anything that is not a frame.
    let mut bytes = (MAX_CONTROL + 1).to_le_bytes().to_vec();
    bytes.push(0x81);
    assert_eq!(read_all(&bytes), Err(IpcError::TooLarge));

    assert_eq!(read_all(&0u32.to_le_bytes()), Err(IpcError::Empty));
    assert_eq!(read_all(&[5, 0]), Err(IpcError::Truncated));
    assert_eq!(read_all(&frame(0x01, &[])), Err(IpcError::UnknownTag(0x01)));
    assert_eq!(read_all(&[]), Ok(Vec::new()));

    let malformed = Err(IpcError::Malformed);
    // Bytes left over, an unknown security value, an unknown end code.
    assert_eq!(read_all(&frame(0x82, &[0, 4, 0, 3, 2, 0])), malformed);
    assert_eq!(read_all(&frame(0x82, &[0, 4, 0, 3, 3])), malformed);
    let mut ended = vec![12];
    text(&mut ended, "x");
    assert_eq!(read_all(&frame(0x8F, &ended)), malformed);
    // A Connected desktop over the limits.
    assert_eq!(
        read_all(&frame(0x82, &[0, 0, 0, 3, 1])),
        Err(IpcError::TooLarge)
    );

    let cert = |fingerprint: &str, subject: &str| {
        let mut payload = Vec::new();
        text(&mut payload, fingerprint);
        text(&mut payload, subject);
        text(&mut payload, "CN=ca");
        text(&mut payload, "2027-01-01T00:00:00Z");
        payload.push(2);
        frame(0x81, &payload)
    };
    assert!(read_all(&cert(PIN, "CN=host")).is_ok());
    // A fingerprint that is not one, control characters, overlong text.
    assert_eq!(read_all(&cert("SHA256:AB", "CN=host")), malformed);
    assert_eq!(read_all(&cert(PIN, "CN=host\u{1b}[31m")), malformed);
    assert_eq!(read_all(&cert(PIN, &"x".repeat(513))), malformed);
    // Text that is not UTF-8.
    let mut payload = Vec::new();
    text(&mut payload, PIN);
    payload.extend_from_slice(&[2, 0, 0xff, 0xfe]);
    assert_eq!(read_all(&frame(0x81, &payload)), malformed);
}

#[test]
fn desktop_limits_match_the_helper() {
    assert!(desktop_fits(1, 1));
    assert!(desktop_fits(1920, 1080));
    assert!(desktop_fits(4096, 4096));
    assert!(desktop_fits(8192, 2048));
    assert!(!desktop_fits(0, 768));
    assert!(!desktop_fits(8193, 10));
    assert!(!desktop_fits(u16::MAX, u16::MAX));
    assert!(!desktop_fits(8192, 2049));
    assert!(!desktop_fits(4097, 4096));
}
