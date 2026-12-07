//! Wording for the embedded Remote Desktop client: a fingerprint a person can compare, text
//! from the server made harmless, and what a security level means.

use senvakara_app::RdpSecurity;

/// The longest subject, issuer or expiry shown. They are chosen by the server.
pub(super) const SERVER_TEXT_LIMIT: usize = 160;

/// A `SHA256:AB:CD:...` fingerprint as sixteen groups of four hex digits, `per_line` groups
/// to a line, which is easier to compare by eye than one run of 95 characters. Anything else
/// (the helper is not trusted to send a well-formed one) is shown as capped plain text.
pub fn fingerprint_groups(fingerprint: &str, per_line: usize) -> String {
    let Some(bytes) = fingerprint.strip_prefix("SHA256:") else {
        return plain(fingerprint, SERVER_TEXT_LIMIT);
    };
    let bytes: Vec<&str> = bytes.split(':').collect();
    let hex = |byte: &&str| byte.len() == 2 && byte.bytes().all(|b| b.is_ascii_hexdigit());
    if bytes.len() != 32 || !bytes.iter().all(hex) {
        return plain(fingerprint, SERVER_TEXT_LIMIT);
    }
    let groups: Vec<String> = bytes
        .chunks(2)
        .map(|pair| pair.concat().to_ascii_uppercase())
        .collect();
    groups
        .chunks(per_line.max(1))
        .map(|line| line.join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Text the server chose, as one line of plain text of at most `limit` characters: control
/// characters (line breaks included) and characters that reorder text become spaces, so it
/// cannot draw over or imitate the rest of a dialog.
pub fn plain(text: &str, limit: usize) -> String {
    let harmless = |c: char| {
        let reorders = matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        if c.is_control() || reorders {
            ' '
        } else {
            c
        }
    };
    let mut out: String = text.chars().take(limit).map(harmless).collect();
    if text.chars().count() > limit {
        out.push_str("...");
    }
    let out = out.trim();
    if out.is_empty() {
        "(empty)".to_string()
    } else {
        out.to_string()
    }
}

/// The security level in words.
pub fn security_label(security: RdpSecurity) -> &'static str {
    match security {
        RdpSecurity::Nla => "NLA (TLS with Network Level Authentication)",
        RdpSecurity::Tls => "TLS only",
    }
}

/// What the user must know before accepting a level, or "" when there is nothing to add.
pub fn security_note(security: RdpSecurity) -> &'static str {
    match security {
        RdpSecurity::Nla => "",
        RdpSecurity::Tls => {
            "This host does not use Network Level Authentication. The password is sent to it after only the certificate check, inside the TLS connection."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fingerprint_is_shown_in_sixteen_groups_on_two_lines() {
        let bytes: Vec<String> = (0..32u8).map(|byte| format!("{byte:02x}")).collect();
        let fingerprint = format!("SHA256:{}", bytes.join(":"));
        assert_eq!(
            fingerprint_groups(&fingerprint, 8),
            "0001 0203 0405 0607 0809 0A0B 0C0D 0E0F\n1011 1213 1415 1617 1819 1A1B 1C1D 1E1F"
        );
        // A narrow place (the inspector) gets four lines.
        let narrow = fingerprint_groups(&fingerprint, 4);
        assert_eq!(narrow.lines().count(), 4);
        assert_eq!(narrow.lines().next(), Some("0001 0203 0405 0607"));
    }

    #[test]
    fn a_malformed_fingerprint_is_shown_as_capped_plain_text() {
        assert_eq!(fingerprint_groups("SHA256:AB:CD", 8), "SHA256:AB:CD");
        assert_eq!(fingerprint_groups("MD5:AB", 8), "MD5:AB");
        let odd = format!("SHA256:{}", ["ZZ"; 32].join(":"));
        assert_eq!(fingerprint_groups(&odd, 8), odd);
        let long = "x".repeat(500);
        assert_eq!(
            fingerprint_groups(&long, 8).chars().count(),
            SERVER_TEXT_LIMIT + 3
        );
        assert!(!fingerprint_groups("SHA256:AB\nTrusted: yes", 8).contains('\n'));
    }

    #[test]
    fn server_text_is_one_capped_line_without_control_characters() {
        assert_eq!(plain("CN=office-pc", 160), "CN=office-pc");
        assert_eq!(
            plain("CN=a\r\nIssuer: Microsoft", 160),
            "CN=a  Issuer: Microsoft"
        );
        assert_eq!(plain("CN=\u{202e}evil\u{0}", 160), "CN= evil");
        assert_eq!(plain("abcdef", 3), "abc...");
        assert_eq!(plain("  \n ", 160), "(empty)");
        assert_eq!(plain("", 160), "(empty)");
    }

    #[test]
    fn tls_only_says_what_happens_to_the_password() {
        assert_eq!(security_note(RdpSecurity::Nla), "");
        let note = security_note(RdpSecurity::Tls);
        assert!(note.contains("does not use Network Level Authentication"));
        assert!(note.contains("password is sent"));
        assert_eq!(security_label(RdpSecurity::Tls), "TLS only");
    }
}
