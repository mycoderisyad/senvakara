//! Source map uploads over a real loopback socket: the token, the three
//! endpoints, and refusals before the body is read. Names and hosts are
//! made up.

use std::net::{SocketAddr, TcpListener};

use senvakara_monitor_core::sourcemap::upload::{checksum, MAX_REQUEST_SIZE};
use serde_json::{json, Value};

use super::super::serve;
use super::super::tests::{exchange, status_of, TIMING};
use crate::hub::sourcemaps::tests::{bundle, project_with_token, ID};
use crate::hub::testing::{hub, TestHub};

const BOUNDARY: &str = "----upload-test-boundary";

fn listening() -> (TestHub, SocketAddr, String, String) {
    let test = hub();
    let (_, token) = project_with_token(&test);
    let key = test.hub.create_project("Blog").unwrap().public_key;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = serve(test.hub.clone(), listener, TIMING).unwrap();
    (test, address, token, key)
}

fn request(method: &str, path: &str, token: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "{method} {path} HTTP/1.1\r\nHost: hub.example\r\nAuthorization: Bearer {token}\r\n\
         {headers}Content-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn multipart(parts: &[&[u8]]) -> Vec<u8> {
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; \
                 filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",
                checksum(part)
            )
            .as_bytes(),
        );
        body.extend_from_slice(part);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

fn chunk_headers() -> String {
    format!("Content-Type: multipart/form-data; boundary={BOUNDARY}\r\n")
}

fn body_of(answer: &str) -> Value {
    let body = answer.split_once("\r\n\r\n").map(|(_, body)| body).unwrap();
    serde_json::from_str(body).unwrap()
}

const CHUNKS: &str = "/api/0/organizations/shop/chunk-upload/";
const ASSEMBLE: &str = "/api/0/organizations/shop/artifactbundle/assemble/";

fn pending(test: &TestHub) -> u64 {
    test.hub
        .store
        .lock()
        .unwrap()
        .pending_chunk_bytes()
        .unwrap()
}

#[test]
fn a_bundle_goes_up_in_chunks_and_is_assembled() {
    let (test, address, token, _) = listening();
    let options = exchange(address, &request("GET", CHUNKS, &token, "", b""));
    assert_eq!(status_of(&options), 200, "{options}");
    let options = body_of(&options);
    assert_eq!(
        options["url"],
        "https://hub.example/api/0/organizations/shop/chunk-upload/"
    );
    assert_eq!(options["chunksPerRequest"], 4);

    let bytes = bundle(Some(ID), None);
    let parts: Vec<&[u8]> = bytes.chunks(256).collect();
    let names: Vec<String> = parts.iter().map(|part| checksum(part)).collect();
    let assemble = serde_json::to_vec(&json!({
        "checksum": checksum(&bytes), "chunks": names, "projects": ["shop"], "version": "shop@1.0"
    }))
    .unwrap();
    let first = exchange(address, &request("POST", ASSEMBLE, &token, "", &assemble));
    assert_eq!(body_of(&first)["state"], "not_found");
    assert_eq!(
        body_of(&first)["missingChunks"].as_array().unwrap().len(),
        names.len()
    );
    for group in parts.chunks(4) {
        let upload = exchange(
            address,
            &request("POST", CHUNKS, &token, &chunk_headers(), &multipart(group)),
        );
        assert_eq!(status_of(&upload), 200, "{upload}");
    }
    let done = exchange(address, &request("POST", ASSEMBLE, &token, "", &assemble));
    assert_eq!(body_of(&done)["state"], "ok", "{done}");
    assert_eq!(pending(&test), 0);
}

#[test]
fn a_wrong_or_public_key_is_refused_before_the_body() {
    let (test, address, _, key) = listening();
    let body = multipart(&[b"chunk"]);
    for token in [key.as_str(), "svk_upload_nope", ""] {
        let answer = exchange(
            address,
            &request("POST", CHUNKS, token, &chunk_headers(), &body),
        );
        assert_eq!(status_of(&answer), 401, "{token}: {answer}");
    }
    let bare = format!("GET {CHUNKS} HTTP/1.1\r\nHost: hub.example\r\n\r\n");
    assert_eq!(status_of(&exchange(address, bare.as_bytes())), 401);
    assert_eq!(pending(&test), 0);
}

#[test]
fn truncated_oversized_or_compressed_uploads_store_nothing() {
    let (test, address, token, _) = listening();
    let whole = multipart(&[b"chunk one"]);
    let cut = &whole[..whole.len() - 10];
    let answer = exchange(
        address,
        &request("POST", CHUNKS, &token, &chunk_headers(), cut),
    );
    assert_eq!(status_of(&answer), 400, "{answer}");

    let mismatch = multipart(&[b"chunk one"]).replace_name(b"chunk two");
    let answer = exchange(
        address,
        &request("POST", CHUNKS, &token, &chunk_headers(), &mismatch),
    );
    assert_eq!(status_of(&answer), 400, "{answer}");

    let huge = format!(
        "POST {CHUNKS} HTTP/1.1\r\nHost: hub.example\r\nAuthorization: Bearer {token}\r\n\
         {}Content-Length: {}\r\n\r\n",
        chunk_headers(),
        MAX_REQUEST_SIZE + 1
    );
    assert_eq!(status_of(&exchange(address, huge.as_bytes())), 413);

    let gzip = format!("{}Content-Encoding: gzip\r\n", chunk_headers());
    let answer = exchange(address, &request("POST", CHUNKS, &token, &gzip, &whole));
    assert_eq!(status_of(&answer), 415);

    let wrong_type = exchange(
        address,
        &request(
            "POST",
            CHUNKS,
            &token,
            "Content-Type: text/plain\r\n",
            &whole,
        ),
    );
    assert_eq!(status_of(&wrong_type), 400);
    assert_eq!(pending(&test), 0);

    let other = "/api/0/organizations/shop/releases/";
    assert_eq!(
        status_of(&exchange(address, &request("GET", other, &token, "", b""))),
        404
    );
    let bad_assemble = exchange(address, &request("POST", ASSEMBLE, &token, "", b"{}"));
    assert_eq!(status_of(&bad_assemble), 400);
}

/// Swaps the content of a one-part multipart body, keeping its name.
trait ReplaceName {
    fn replace_name(self, content: &[u8]) -> Vec<u8>;
}

impl ReplaceName for Vec<u8> {
    fn replace_name(self, content: &[u8]) -> Vec<u8> {
        let head_end = self.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let mut out = self[..head_end].to_vec();
        out.extend_from_slice(content);
        out.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
        out
    }
}
