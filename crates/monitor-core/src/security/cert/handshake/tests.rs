use super::*;
use crate::security::utc_date;

const SHOP: &str = include_str!("../../../../tests/fixtures/security/cert-shop.crt");
const FAR: &str = include_str!("../../../../tests/fixtures/security/cert-far.crt");
const OLD: &str = include_str!("../../../../tests/fixtures/security/cert-old.crt");
const S_CLIENT: &str = include_str!("../../../../tests/fixtures/security/s_client-shop.txt");

fn found(output: &str) -> Option<String> {
    match read_cert_output(output.as_bytes()) {
        CertRead::Found { not_after } => Some(utc_date(not_after)),
        _ => None,
    }
}

#[test]
fn an_https_url_gives_its_host_and_port() {
    let target = |url: &str| CertTarget::from_url(url);
    assert_eq!(
        target("https://Shop.Example.test/health?x=1"),
        Ok(CertTarget {
            host: "shop.example.test".into(),
            port: 443
        })
    );
    assert_eq!(
        target("HTTPS://shop.example.test:8443#top").map(|t| t.port),
        Ok(8443)
    );
    assert_eq!(
        target("https://[2001:db8::1]:9443/").map(|t| t.host),
        Ok("[2001:db8::1]".to_string())
    );
    assert_eq!(
        target("https://192.0.2.7").map(|t| t.host),
        Ok("192.0.2.7".to_string())
    );
}

#[test]
fn other_urls_say_why_they_are_not_read() {
    let error = |url: &str| CertTarget::from_url(url).err();
    assert_eq!(
        error("http://shop.example.test"),
        Some(CertTargetError::NotHttps)
    );
    assert_eq!(error("shop.example.test"), Some(CertTargetError::NotHttps));
    assert_eq!(error("https:/"), Some(CertTargetError::NotHttps));
    for url in [
        "https://",
        "https://user:secret@shop.example.test",
        "https://-servername.example.test",
        "https://shop..example.test",
        "https://shop.example.test;reboot",
        "https://shop example.test",
        "https://[not-an-address]",
        "https://[2001:db8::1",
        "https://é.example.test",
    ] {
        assert_eq!(error(url), Some(CertTargetError::BadHost), "{url}");
    }
    for url in [
        "https://shop.example.test:",
        "https://shop.example.test:0",
        "https://shop.example.test:65536",
        "https://shop.example.test:443x",
        "https://shop.example.test:000443",
    ] {
        assert_eq!(error(url), Some(CertTargetError::BadPort), "{url}");
    }
    let long = format!("https://{}.test", "a".repeat(260));
    assert_eq!(error(&long), Some(CertTargetError::BadHost));
}

#[test]
fn the_command_sends_a_name_only_for_a_name() {
    let named = CertTarget::from_url("https://shop.example.test").unwrap();
    let command = named.command();
    assert!(command.contains("-connect shop.example.test:443 -servername shop.example.test"));
    assert!(command.contains("timeout -k 1 10"));
    assert!(command.contains("head -c 65536"));
    assert!(command.contains("</dev/null"));
    let address = CertTarget::from_url("https://[2001:db8::1]:8443").unwrap();
    let command = address.command();
    assert!(
        command.contains("-connect '[2001:db8::1]:8443'"),
        "{command}"
    );
    assert!(!command.contains("-servername"));
    let v4 = CertTarget::from_url("https://192.0.2.7").unwrap().command();
    assert!(!v4.contains("-servername"));
}

#[test]
fn the_leaf_of_a_handshake_is_read() {
    assert_eq!(found(S_CLIENT).as_deref(), Some("2030-06-15"));
    // The Windows checkout may turn the fixture's line ends into CRLF.
    assert_eq!(
        found(&S_CLIENT.replace('\n', "\r\n")).as_deref(),
        Some("2030-06-15")
    );
}

#[test]
fn generalized_time_and_an_ec_key_are_read_too() {
    assert_eq!(found(FAR).as_deref(), Some("2099-12-31"));
    assert_eq!(found(OLD).as_deref(), Some("2024-01-01"));
    match read_cert_output(SHOP.as_bytes()) {
        CertRead::Found { not_after } => assert_eq!(not_after, 1_907_755_200),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_first_of_several_certificates_is_the_leaf() {
    let chain = format!("{FAR}{SHOP}");
    assert_eq!(found(&chain).as_deref(), Some("2099-12-31"));
}

#[test]
fn a_host_without_openssl_says_so() {
    assert_eq!(
        read_cert_output(b"@@SV-CERT notinstalled\n"),
        CertRead::NotInstalled
    );
}

#[test]
fn errors_of_s_client_are_named_and_never_echoed() {
    let failed = |text: &str| match read_cert_output(text.as_bytes()) {
        CertRead::Failed(why) => why,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        failed("connect:errno=111\nConnection refused\n@@SV-CERT exit:1\n"),
        CertFailure::Refused
    );
    assert_eq!(
        failed("BIO_lookup_ex:system lib:Name or service not known\n@@SV-CERT exit:1\n"),
        CertFailure::NoName
    );
    assert_eq!(failed("@@SV-CERT exit:124\n"), CertFailure::TimedOut);
    assert_eq!(failed("@@SV-CERT exit:137\n"), CertFailure::TimedOut);
    assert_eq!(
        failed("error:0A00010B:SSL routines::wrong version number\n"),
        CertFailure::NotTls
    );
    assert_eq!(
        failed("tlsv1 alert internal error\n@@SV-CERT exit:1\n"),
        CertFailure::HandshakeRefused
    );
    assert_eq!(failed(""), CertFailure::NoCertificate);
    assert_eq!(
        failed(&format!("{BEGIN}\n!!!!\n{END}\n")),
        CertFailure::NoCertificate
    );
    // Base64 that decodes to something other than a certificate.
    assert_eq!(
        failed(&format!("{BEGIN}\nZm9vYmFy\n{END}\n")),
        CertFailure::Unreadable
    );
    for why in [CertFailure::Refused, CertFailure::Unreadable] {
        assert!(!why.sentence().is_empty());
    }
}

#[test]
fn a_certificate_cut_short_or_past_the_output_cap_is_not_read() {
    let cut = &SHOP[..SHOP.len() - 40];
    assert_eq!(found(cut), None);
    let late = format!("{}\n{SHOP}", "x".repeat(MAX_CERT_OUTPUT));
    assert_eq!(found(&late), None);
}
