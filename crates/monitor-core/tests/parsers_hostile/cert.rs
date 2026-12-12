//! Certificate expiry: the DER walk on mutated certificates, and the
//! reading of the handshake command's output.

use senvakara_monitor_core::logline::Timestamp;
use senvakara_monitor_core::security::{
    cert_expiry, cert_not_after, read_cert_output, utc_date, MAX_CERT_OUTPUT,
};

use super::mutate::{debug_len, fixture, mutate, run, text, Inputs, Rng};

/// Output bound of the DER walk and of the output reader: a time or a
/// reason, with its date written out; nothing grows with the input.
const FIXED: usize = 4096;

/// The base64 alphabet of RFC 4648.
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The DER of the first PEM block of `pem`.
fn der(pem: &[u8]) -> Vec<u8> {
    let pem = text(pem);
    let mut bits = 0u32;
    let mut held = 0;
    let mut out = Vec::new();
    for line in pem
        .lines()
        .skip_while(|l| !l.starts_with("-----BEGIN"))
        .skip(1)
    {
        if line.starts_with("-----END") {
            break;
        }
        for byte in line.trim().bytes() {
            let Some(value) = BASE64.iter().position(|b| *b == byte) else {
                continue;
            };
            bits = bits << 6 | value as u32;
            held += 6;
            if held >= 8 {
                held -= 8;
                out.push((bits >> held) as u8);
            }
        }
    }
    out
}

fn certificates() -> Vec<Vec<u8>> {
    ["cert-shop.crt", "cert-old.crt", "cert-far.crt"]
        .iter()
        .map(|name| der(&fixture(&format!("security/{name}"))))
        .collect()
}

#[test]
fn the_der_walk_reads_or_refuses_every_mutated_certificate() {
    let certificates = certificates();
    for certificate in &certificates {
        assert!(cert_not_after(certificate).is_some(), "the fixtures decode");
    }
    let seeds: Vec<&[u8]> = certificates.iter().map(Vec::as_slice).collect();
    // DER heads that announce more than there is: a long-form length of
    // eight bytes, one of 0x80 (indefinite), and a deep chain of SEQUENCEs.
    let lying = [
        vec![
            0x30, 0x88, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x30, 0x00,
        ],
        vec![0x30, 0x80, 0x30, 0x80, 0x00, 0x00],
        [0x30, 0x84, 0x7f, 0xff, 0xff, 0xff].repeat(50_000),
        [0x30, 0x82, 0xff, 0xff].repeat(100_000),
    ];
    let inputs = Inputs::new(0x5eed_0b01, &seeds, 4000).with(lying);
    let now = Timestamp::from_unix_secs(1_796_983_200).unwrap();
    run(
        "security/cert_not_after",
        &inputs,
        |_| FIXED,
        |input| {
            let not_after = cert_not_after(input);
            let date = not_after.map(utc_date);
            let expiry = not_after
                .and_then(Timestamp::from_unix_secs)
                .map(|at| cert_expiry(at, now, 14));
            debug_len(&not_after) + debug_len(&date) + debug_len(&expiry)
        },
    );
}

#[test]
fn hostile_handshake_output_is_read_within_its_cap() {
    let output = fixture("security/s_client-shop.txt");
    let mut rng = Rng::new(0x5eed_0b02);
    // Mutants that keep the PEM text but change the DER under it.
    let certificate = certificates().remove(0);
    let reencoded: Vec<Vec<u8>> = (0..50)
        .map(|_| {
            let der = mutate(&mut rng, &certificate);
            let mut pem = b"-----BEGIN CERTIFICATE-----\n".to_vec();
            for chunk in der.chunks(48) {
                pem.extend(encode(chunk));
                pem.push(b'\n');
            }
            pem.extend_from_slice(b"-----END CERTIFICATE-----\n");
            pem
        })
        .collect();
    let mut seeds: Vec<&[u8]> = vec![&output];
    seeds.extend(reencoded.iter().map(Vec::as_slice));
    let inputs = Inputs::new(0x5eed_0b02, &seeds, 1500).with([
        [&vec![b'x'; MAX_CERT_OUTPUT - 10][..], &output[..]].concat(),
        b"-----BEGIN CERTIFICATE-----\n".repeat(20_000),
        b"-----BEGIN CERTIFICATE-----\n====\n-----END CERTIFICATE-----\n".to_vec(),
    ]);
    // Bound: a time or a reason, whatever the output.
    run(
        "security/read_cert_output",
        &inputs,
        |_| FIXED,
        |input| debug_len(&read_cert_output(input)),
    );
}

/// `bytes` in base64 with padding.
fn encode(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for group in bytes.chunks(3) {
        let mut n = 0u32;
        for (at, byte) in group.iter().enumerate() {
            n |= u32::from(*byte) << (16 - 8 * at);
        }
        for at in 0..4 {
            if at <= group.len() {
                out.push(BASE64[(n >> (18 - 6 * at) & 63) as usize]);
            } else {
                out.push(b'=');
            }
        }
    }
    out
}
