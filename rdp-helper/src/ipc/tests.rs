use std::io::Cursor;

use super::*;

const PIN: &str = "SHA256:41:7C:77:63:C4:E3:20:A6:B7:47:B3:CB:0C:6D:22:F9:37:41:B2:9A:32:B4:85:94:B8:EB:4C:14:4F:E6:D7:29";

/// Encodes a frame the way the app does.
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

fn connect_payload(domain: &str, pin: &str, expect_nla: u8) -> Vec<u8> {
    let mut p = Vec::new();
    text(&mut p, "10.0.0.5");
    p.extend_from_slice(&3389u16.to_le_bytes());
    text(&mut p, "alice");
    text(&mut p, domain);
    text(&mut p, pin);
    p.push(expect_nla);
    p.extend_from_slice(&1280u16.to_le_bytes());
    p.extend_from_slice(&800u16.to_le_bytes());
    p
}

/// Reads and decodes every frame in `bytes`.
fn decode_all(bytes: &[u8]) -> Result<Vec<Command>, IpcError> {
    let mut input = Cursor::new(bytes);
    let mut commands = Vec::new();
    while let Some((tag, payload)) = read_frame(&mut input)? {
        commands.push(decode_command(tag, payload)?);
    }
    Ok(commands)
}

#[test]
fn every_app_message_round_trips() {
    let mut stream = Vec::new();
    let mut probe = Vec::new();
    text(&mut probe, "rdp.example.test");
    probe.extend_from_slice(&3390u16.to_le_bytes());
    stream.extend(frame(0x01, &probe));
    stream.extend(frame(0x02, &connect_payload("CORP", PIN, 1)));
    stream.extend(frame(0x03, "p\u{e4}ss w0rd".as_bytes()));
    stream.extend(frame(0x10, &[0x0d, 0xff, 0, 0, 1]));
    stream.extend(frame(0x11, &[0x10, 0x00, 0x20, 0x00, 0x05]));
    stream.extend(frame(0x12, &[]));
    stream.extend(frame(0x13, &[]));
    stream.extend(frame(0x14, &[0]));
    stream.extend(frame(0x1F, &[]));

    let expected = vec![
        Command::Probe {
            host: "rdp.example.test".into(),
            port: 3390,
        },
        Command::Connect(ConnectRequest {
            host: "10.0.0.5".into(),
            port: 3389,
            user: "alice".into(),
            domain: Some("CORP".into()),
            pin: PIN.into(),
            expect_nla: true,
            width: 1280,
            height: 800,
        }),
        Command::Password(Zeroizing::new("p\u{e4}ss w0rd".into())),
        Command::Key {
            keysym: 0xff0d,
            down: true,
        },
        Command::Pointer {
            x: 16,
            y: 32,
            mask: 5,
        },
        Command::ReleaseAll,
        Command::CtrlAltDel,
        Command::Visible(false),
        Command::Close,
    ];
    assert_eq!(decode_all(&stream).unwrap(), expected);
}

#[test]
fn an_empty_domain_means_none() {
    let commands = decode_all(&frame(0x02, &connect_payload("", PIN, 0))).unwrap();
    let [Command::Connect(request)] = commands.as_slice() else {
        panic!("{commands:?}");
    };
    assert_eq!(request.domain, None);
    assert!(!request.expect_nla);
}

#[test]
fn a_frame_over_the_cap_is_refused_before_it_is_read() {
    let mut bytes = (MAX_INCOMING + 1).to_le_bytes().to_vec();
    bytes.push(0x03);
    assert_eq!(decode_all(&bytes), Err(IpcError::TooLarge));
    assert_eq!(decode_all(&u32::MAX.to_le_bytes()), Err(IpcError::TooLarge));
    // Exactly at the cap is fine as a frame; a password that long is not.
    let at_cap = frame(0x03, &vec![b'a'; MAX_INCOMING as usize - 1]);
    assert_eq!(decode_all(&at_cap), Err(IpcError::Malformed));
}

#[test]
fn empty_truncated_and_unknown_frames_are_refused() {
    assert_eq!(decode_all(&0u32.to_le_bytes()), Err(IpcError::Empty));
    assert_eq!(decode_all(&[5, 0]), Err(IpcError::Truncated));
    assert_eq!(decode_all(&[5, 0, 0, 0, 0x10, 1]), Err(IpcError::Truncated));
    assert_eq!(
        decode_all(&frame(0x42, &[])),
        Err(IpcError::UnknownTag(0x42))
    );
    assert_eq!(decode_all(&[]), Ok(Vec::new()));
}

#[test]
fn bad_fields_are_refused() {
    let malformed = Err(IpcError::Malformed);
    // Bytes left over, a bool that is neither 0 nor 1, a short field.
    assert_eq!(decode_all(&frame(0x12, &[0])), malformed);
    assert_eq!(decode_all(&frame(0x14, &[2])), malformed);
    assert_eq!(decode_all(&frame(0x11, &[1, 0, 2])), malformed);
    // Port 0, an empty host, a host with a control character.
    let mut probe = Vec::new();
    text(&mut probe, "host");
    probe.extend_from_slice(&0u16.to_le_bytes());
    assert_eq!(decode_all(&frame(0x01, &probe)), malformed);
    for host in ["", "a\u{7}b", "a b"] {
        let mut probe = Vec::new();
        text(&mut probe, host);
        probe.extend_from_slice(&3389u16.to_le_bytes());
        assert_eq!(decode_all(&frame(0x01, &probe)), malformed, "{host:?}");
    }
    // A pin that is not a fingerprint.
    let bad_pin = connect_payload("", "SHA256:AB", 0);
    assert_eq!(decode_all(&frame(0x02, &bad_pin)), malformed);
    // A password that is not UTF-8.
    assert_eq!(decode_all(&frame(0x03, &[0xff, 0xfe])), malformed);
}

#[test]
fn a_password_never_shows_in_debug_output() {
    let commands = decode_all(&frame(0x03, b"hunter2")).unwrap();
    let shown = format!("{commands:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("[secret]"));
}

/// Splits one helper message into its tag and payload.
fn split(message: &[u8]) -> (u8, &[u8]) {
    let length = u32::from_le_bytes(message[..4].try_into().unwrap()) as usize;
    assert_eq!(length, message.len() - 4);
    (message[4], &message[5..])
}

fn read_text(payload: &mut &[u8]) -> String {
    let length = usize::from(u16::from_le_bytes([payload[0], payload[1]]));
    let value = String::from_utf8(payload[2..2 + length].to_vec()).unwrap();
    *payload = &payload[2 + length..];
    value
}

#[test]
fn helper_messages_have_the_documented_layout() {
    let cert = CertInfo {
        fingerprint: PIN.into(),
        subject: "CN=host\u{1b}[31m".into(),
        issuer: "CN=host".into(),
        not_after: "2027-01-01T00:00:00Z".into(),
        security: Security::Nla,
    };
    let message = cert_message(&cert);
    let (tag, mut payload) = split(&message);
    assert_eq!(tag, 0x81);
    assert_eq!(read_text(&mut payload), PIN);
    // Control characters from the server are dropped.
    assert_eq!(read_text(&mut payload), "CN=host[31m");
    assert_eq!(read_text(&mut payload), "CN=host");
    assert_eq!(read_text(&mut payload), "2027-01-01T00:00:00Z");
    assert_eq!(payload, [1]);

    let message = connected_message(1024, 768, Security::Tls);
    assert_eq!(split(&message), (0x82, &[0x00, 0x04, 0x00, 0x03, 2][..]));

    let message = ended_message(EndCode::CertChanged);
    let (tag, mut payload) = split(&message);
    assert_eq!((tag, payload[0]), (0x8F, 2));
    payload = &payload[1..];
    assert_eq!(read_text(&mut payload), EndCode::CertChanged.message());
    assert!(payload.is_empty());
}

#[test]
fn a_frame_forces_alpha_and_checks_its_size() {
    let rgba = [1, 2, 3, 0, 4, 5, 6, 7];
    let message = frame_message(2, 1, &rgba).unwrap();
    let (tag, payload) = split(&message);
    assert_eq!(tag, 0x83);
    assert_eq!(payload, [2, 0, 1, 0, 1, 2, 3, 255, 4, 5, 6, 255]);
    assert_eq!(frame_message(2, 2, &rgba), None);
}

#[test]
fn long_certificate_text_is_cut_on_a_character_boundary() {
    let long = "\u{e9}".repeat(400);
    let cut = plain_text(&long);
    assert!(cut.len() <= MAX_CERT_TEXT);
    assert_eq!(cut.chars().count(), MAX_CERT_TEXT / 2);
}

#[test]
fn every_end_code_has_its_wire_value_and_a_sentence() {
    let codes = [
        (EndCode::Closed, 0),
        (EndCode::NotTrusted, 1),
        (EndCode::CertChanged, 2),
        (EndCode::Downgrade, 3),
        (EndCode::LegacySecurityOnly, 4),
        (EndCode::AuthFailed, 5),
        (EndCode::Unreachable, 6),
        (EndCode::Timeout, 7),
        (EndCode::TooLarge, 8),
        (EndCode::Redirect, 9),
        (EndCode::ServerClosed, 10),
        (EndCode::Protocol, 11),
    ];
    for (code, value) in codes {
        assert_eq!(code as u8, value);
        assert!(code.message().ends_with('.'));
    }
}
