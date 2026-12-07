use std::io::Cursor;

use super::*;
use senvakara_storage::{HostUpsert, Protocol, SshAuth};

const PIN_A: &str = "SHA256:41:7C:77:63:C4:E3:20:A6:B7:47:B3:CB:0C:6D:22:F9:37:41:B2:9A:32:B4:85:94:B8:EB:4C:14:4F:E6:D7:29";
const PIN_B: &str = "SHA256:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF";

fn rdp_host(db: &mut Db) -> String {
    db.create_host(&HostUpsert {
        display_name: "Office PC".into(),
        os_family: "windows".into(),
        protocol: Protocol::Rdp,
        address: "192.0.2.30".into(),
        port: 3389,
        username: "alice".into(),
        auth: SshAuth::Password,
        group_name: None,
        tags: Vec::new(),
        startup_snippet: None,
    })
    .unwrap()
    .id
}

fn cert(fingerprint: &str, security: RdpSecurity) -> CertInfo {
    CertInfo {
        fingerprint: fingerprint.into(),
        subject: "CN=office".into(),
        issuer: "CN=office".into(),
        not_after: "2027-01-01T00:00:00Z".into(),
        security,
    }
}

fn pinned(db: &Db, id: &str) -> (Option<String>, Option<RdpSecurity>) {
    let rdp = db.get_host(id).unwrap().rdp.unwrap();
    (rdp.cert_fingerprint, rdp.cert_security)
}

#[test]
fn the_first_certificate_is_pinned_and_a_changed_one_is_refused() {
    let mut db = Db::open_in_memory().unwrap();
    let id = rdp_host(&mut db);
    pin(&db, &id, &cert(PIN_A, RdpSecurity::Nla), None).unwrap();
    assert_eq!(
        pinned(&db, &id),
        (Some(PIN_A.into()), Some(RdpSecurity::Nla))
    );
    // Accepting the same certificate again changes nothing.
    pin(&db, &id, &cert(PIN_A, RdpSecurity::Nla), None).unwrap();

    // Another certificate is its own error and leaves the pin alone, also
    // when the caller names a pin that is not the stored one.
    for replacing in [None, Some(PIN_B), Some("")] {
        let error = pin(&db, &id, &cert(PIN_B, RdpSecurity::Nla), replacing);
        assert_eq!(error.unwrap_err(), RdpEnd::CertChanged);
        assert_eq!(
            pinned(&db, &id),
            (Some(PIN_A.into()), Some(RdpSecurity::Nla))
        );
    }
    // Naming the stored pin replaces it.
    pin(&db, &id, &cert(PIN_B, RdpSecurity::Tls), Some(PIN_A)).unwrap();
    assert_eq!(
        pinned(&db, &id),
        (Some(PIN_B.into()), Some(RdpSecurity::Tls))
    );
}

#[test]
fn the_same_certificate_may_gain_nla_but_not_lose_it_unasked() {
    let mut db = Db::open_in_memory().unwrap();
    let id = rdp_host(&mut db);
    pin(&db, &id, &cert(PIN_A, RdpSecurity::Tls), None).unwrap();
    pin(&db, &id, &cert(PIN_A, RdpSecurity::Nla), None).unwrap();
    assert_eq!(pinned(&db, &id).1, Some(RdpSecurity::Nla));

    let error = pin(&db, &id, &cert(PIN_A, RdpSecurity::Tls), None);
    assert_eq!(error.unwrap_err(), RdpEnd::Downgrade);
    assert_eq!(pinned(&db, &id).1, Some(RdpSecurity::Nla));
    pin(&db, &id, &cert(PIN_A, RdpSecurity::Tls), Some(PIN_A)).unwrap();
    assert_eq!(pinned(&db, &id).1, Some(RdpSecurity::Tls));
}

#[test]
fn a_malformed_fingerprint_or_another_kind_of_host_is_refused() {
    let mut db = Db::open_in_memory().unwrap();
    let id = rdp_host(&mut db);
    let error = pin(&db, &id, &cert("SHA256:AB", RdpSecurity::Nla), None).unwrap_err();
    assert!(matches!(error, RdpEnd::Refused(ref e) if e.code == ErrorCode::InvalidInput));
    let error = pin(&db, "host-missing", &cert(PIN_A, RdpSecurity::Nla), None).unwrap_err();
    assert!(matches!(error, RdpEnd::Refused(_)));
    let local = db.ensure_local_host("PC").unwrap();
    let error = pin(&db, &local, &cert(PIN_A, RdpSecurity::Nla), None).unwrap_err();
    assert!(matches!(error, RdpEnd::Refused(ref e) if e.code == ErrorCode::UnsupportedCapability));
    assert_eq!(pinned(&db, &id), (None, None));
}

/// The helper's `cert_message` for [`PIN_A`] and `ended_message(Unreachable)`.
fn cert_bytes() -> Vec<u8> {
    let mut payload = Vec::new();
    for text in [PIN_A, "CN=office", "CN=office", "2027-01-01T00:00:00Z"] {
        payload.extend_from_slice(&(text.len() as u16).to_le_bytes());
        payload.extend_from_slice(text.as_bytes());
    }
    payload.push(1);
    let mut out = ((payload.len() + 1) as u32).to_le_bytes().to_vec();
    out.push(0x81);
    out.extend(payload);
    out
}

#[test]
fn a_probe_sends_its_request_and_takes_exactly_one_answer() {
    let request = ipc::probe_frame("192.0.2.30", 3389).unwrap();
    let mut sent = Vec::new();
    let answer = probe_over(&mut Cursor::new(cert_bytes()), &mut sent, &request);
    assert_eq!(answer.unwrap(), cert(PIN_A, RdpSecurity::Nla));
    assert_eq!(sent, request);

    // Length 5: the tag, code 6, a one-byte sentence.
    let ended = vec![5, 0, 0, 0, 0x8F, 6, 1, 0, b'.'];
    let answer = probe_over(&mut Cursor::new(ended), &mut Vec::new(), &request);
    assert_eq!(answer.unwrap_err(), RdpEnd::Unreachable);

    // Silence, garbage or a message that has no place in a probe.
    let connected = vec![6, 0, 0, 0, 0x82, 0, 4, 0, 3, 1];
    for reply in [Vec::new(), vec![1, 2, 3], connected] {
        let answer = probe_over(&mut Cursor::new(reply), &mut Vec::new(), &request);
        assert_eq!(answer.unwrap_err(), RdpEnd::HelperFailed);
    }
}

#[test]
fn an_ipv6_address_loses_its_brackets_for_the_helper() {
    assert_eq!(helper_address("[2001:db8::7]"), "2001:db8::7");
    assert_eq!(helper_address(" 192.0.2.7 "), "192.0.2.7");
    assert_eq!(helper_address("pc.example"), "pc.example");
}

/// Against the real helper built in `rdp-helper/` (not part of the normal
/// run): a closed local port must come back as unreachable.
#[test]
#[ignore = "needs rdp-helper/target/debug/senvakara-rdp.exe"]
fn the_real_helper_reports_a_closed_port_as_unreachable() {
    assert_eq!(probe("127.0.0.1", 1).unwrap_err(), RdpEnd::Unreachable);
}
