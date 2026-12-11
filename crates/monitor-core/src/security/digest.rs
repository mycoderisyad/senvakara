//! SHA-256 for snapshot fingerprints and key fingerprints, and the base64
//! that OpenSSH writes keys and fingerprints in.

use sha2::{Digest, Sha256};

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `sha256:` and the lowercase hex digest of `text`: the form of every
/// snapshot fingerprint a "changed" rule compares.
pub(super) fn fingerprint_of(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(7 + 64);
    out.push_str("sha256:");
    for byte in digest.iter() {
        out.push(char::from(b"0123456789abcdef"[usize::from(byte >> 4)]));
        out.push(char::from(b"0123456789abcdef"[usize::from(byte & 0x0f)]));
    }
    out
}

/// The OpenSSH fingerprint of a key blob: `SHA256:` and the unpadded
/// base64 of its digest, as `ssh-keygen -l` and sshd print it.
pub(super) fn openssh_fingerprint(blob: &[u8]) -> String {
    let digest = Sha256::digest(blob);
    let mut out = String::from("SHA256:");
    out.push_str(&encode_base64_unpadded(digest.as_slice()));
    out
}

fn encode_base64_unpadded(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk.first().copied().unwrap_or(0);
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = u32::from(b0) << 16 | u32::from(b1) << 8 | u32::from(b2);
        let symbols = chunk.len() + 1;
        for i in 0..symbols {
            let index = (n >> (18 - 6 * i)) & 0x3f;
            out.push(char::from(ALPHABET[index as usize]));
        }
    }
    out
}

/// Decodes standard base64 with optional `=` padding. `None` for any other
/// character, a wrong length, or padding in the middle.
pub(super) fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let unpadded = text.trim_end_matches('=');
    let padding = bytes.len() - unpadded.len();
    if padding > 2 || (padding > 0 && !bytes.len().is_multiple_of(4)) || unpadded.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(unpadded.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in unpadded.bytes() {
        let value = ALPHABET.iter().position(|a| *a == byte)? as u32;
        buffer = buffer << 6 | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_every_tail_length() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar"] {
            let unpadded = encode_base64_unpadded(data);
            assert_eq!(decode_base64(&unpadded).as_deref(), Some(data));
        }
        assert_eq!(decode_base64("Zm9vYg==").as_deref(), Some(&b"foob"[..]));
    }

    #[test]
    fn broken_base64_is_refused() {
        for text in ["Zm9v!", "Z", "Zm9vY===", "Zm=9v", "Zg="] {
            assert_eq!(decode_base64(text), None, "{text}");
        }
    }

    #[test]
    fn a_snapshot_fingerprint_is_the_hex_sha256() {
        assert_eq!(
            fingerprint_of("abc"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
