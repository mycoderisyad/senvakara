//! The upload contract of the bundler plugins, pure part: routes, options,
//! chunk upload bodies, assemble states and the token, with the hostile
//! cases of each. Bundles are in `sourcemap_bundle.rs`.

use std::collections::HashSet;

use senvakara_monitor_core::sourcemap::upload::{
    assemble_step, bearer_token, new_upload_token, parse_assemble_request, parse_chunk_upload,
    token_matches, upload_route, verify_bundle, AssembleState, BundleStatus, ChunkUploadOptions,
    Endpoint, UploadError, MAX_CHUNKS_PER_REQUEST, MAX_CHUNK_SIZE, MAX_REQUEST_SIZE,
};
use serde_json::json;
use sha1::{Digest, Sha1};

fn sha1(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

const BOUNDARY: &str = "----senvakara-test";
const CONTENT_TYPE: &str = "multipart/form-data; boundary=----senvakara-test";

/// A chunk upload body with one part per `(field, filename, content)`.
fn multipart(parts: &[(&str, &str, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (field, filename, content) in parts {
        body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        body.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\"\r\n\
                 Content-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

#[test]
fn the_three_endpoints_are_recognised_and_nothing_else() {
    let route = |method, path| upload_route(method, path).map(|r| (r.endpoint, r.org));
    let org = || "my-org".to_owned();
    assert_eq!(
        route("GET", "/api/0/organizations/my-org/chunk-upload/"),
        Some((Endpoint::ChunkUploadOptions, org()))
    );
    assert_eq!(
        route("POST", "/api/0/organizations/my-org/chunk-upload"),
        Some((Endpoint::ChunkUpload, org()))
    );
    assert_eq!(
        route(
            "POST",
            "/api/0/organizations/my-org/artifactbundle/assemble/?x=1"
        ),
        Some((Endpoint::Assemble, org()))
    );
    for (method, path) in [
        (
            "GET",
            "/api/0/organizations/my-org/artifactbundle/assemble/",
        ),
        ("PUT", "/api/0/organizations/my-org/chunk-upload/"),
        ("GET", "/api/0/organizations//chunk-upload/"),
        ("GET", "/api/0/organizations/../chunk-upload/"),
        ("GET", "/api/0/organizations/a/b/chunk-upload/"),
        ("POST", "/api/1/envelope/"),
    ] {
        assert_eq!(upload_route(method, path), None, "{method} {path}");
    }
}

#[test]
fn the_options_answer_points_at_the_hub() {
    let url = "https://hub.example/api/0/organizations/o/chunk-upload/";
    let options = ChunkUploadOptions::for_hub(url);
    assert_eq!(options.url, url);
    assert_eq!(options.chunk_size, MAX_CHUNK_SIZE as u64);
    assert_eq!(options.max_request_size, MAX_REQUEST_SIZE as u64);
}

#[test]
fn chunks_named_by_their_sha1_are_read() {
    let (a, b) = (b"first chunk".as_slice(), vec![0u8; 70_000]);
    let body = multipart(&[("file", &sha1(a), a), ("file", &sha1(&b), &b)]);
    let chunks = parse_chunk_upload(CONTENT_TYPE, &body).unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].bytes, a);
    assert_eq!(chunks[0].checksum, sha1(a));
    assert_eq!(chunks[1].bytes, b.as_slice());
    // A part whose content holds CRLF and dashes is read to its delimiter.
    let tricky = b"\r\n--\r\n----senvakara-tes\r\n".as_slice();
    let body = multipart(&[("file", &sha1(tricky), tricky)]);
    assert_eq!(
        parse_chunk_upload(CONTENT_TYPE, &body).unwrap()[0].bytes,
        tricky
    );
    let empty = multipart(&[]);
    assert!(parse_chunk_upload(CONTENT_TYPE, &empty).unwrap().is_empty());
}

#[test]
fn bad_chunk_uploads_are_refused_with_their_reason() {
    let a = b"chunk".as_slice();
    let upper = sha1(a).to_ascii_uppercase();
    assert!(parse_chunk_upload(CONTENT_TYPE, &multipart(&[("file", &upper, a)])).is_ok());
    let cases: Vec<(Vec<u8>, UploadError)> = vec![
        (
            multipart(&[("file", &sha1(b"other"), a)]),
            UploadError::ChunkChecksumMismatch,
        ),
        (
            multipart(&[("blob", &sha1(a), a)]),
            UploadError::BadChunkName,
        ),
        (
            multipart(&[("file", "chunk.bin", a)]),
            UploadError::BadChunkName,
        ),
        (
            multipart(&vec![
                ("file", sha1(a).as_str(), a);
                MAX_CHUNKS_PER_REQUEST + 1
            ]),
            UploadError::TooManyChunks,
        ),
        (
            multipart(&[("file", &sha1(a), a)])
                .strip_suffix(format!("--{BOUNDARY}--\r\n").as_bytes())
                .unwrap()
                .to_vec(),
            UploadError::BadMultipart,
        ),
        (b"no delimiter at all".to_vec(), UploadError::BadMultipart),
        (
            format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"").into_bytes(),
            UploadError::BadMultipart,
        ),
    ];
    for (body, expected) in cases {
        assert_eq!(parse_chunk_upload(CONTENT_TYPE, &body), Err(expected));
    }
    assert_eq!(
        parse_chunk_upload("application/json", &multipart(&[("file", &sha1(a), a)])),
        Err(UploadError::NotMultipart)
    );
}

#[test]
fn oversize_chunks_and_bodies_are_refused_before_hashing() {
    let big = vec![b'x'; MAX_CHUNK_SIZE + 1];
    let body = multipart(&[("file", &"0".repeat(40), &big)]);
    assert_eq!(
        parse_chunk_upload(CONTENT_TYPE, &body),
        Err(UploadError::ChunkTooLarge)
    );
    let huge = vec![b'x'; MAX_REQUEST_SIZE + 1];
    assert_eq!(
        parse_chunk_upload(CONTENT_TYPE, &huge),
        Err(UploadError::TooLarge)
    );
}

fn request(chunks: &[String]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "checksum": "a".repeat(40), "chunks": chunks, "projects": ["shop"],
        "version": "1.0.0", "dist": "web"
    }))
    .unwrap()
}

#[test]
fn an_assemble_request_naming_chunks_never_uploaded_lists_them_as_missing() {
    let chunks: Vec<String> = ["1", "2", "3", "2"].iter().map(|c| c.repeat(40)).collect();
    let parsed = parse_assemble_request(&request(&chunks)).unwrap();
    let stored: HashSet<String> = HashSet::from(["2".repeat(40)]);
    let answer = assemble_step(&parsed, None, |c| stored.contains(c));
    assert_eq!(answer.state, AssembleState::NotFound);
    assert_eq!(answer.missing_chunks, ["1".repeat(40), "3".repeat(40)]);
    let json: serde_json::Value = serde_json::from_str(&answer.to_json()).unwrap();
    assert_eq!(json["state"], "not_found");
    assert_eq!(json["missingChunks"][1], "3".repeat(40));
}

#[test]
fn assembly_moves_through_its_states_and_resending_is_safe() {
    let chunks = vec!["1".repeat(40)];
    let full = parse_assemble_request(&request(&chunks)).unwrap();
    let poll = parse_assemble_request(&request(&[])).unwrap();
    let stored = |_: &str| true;
    assert_eq!(
        assemble_step(&poll, None, stored).state,
        AssembleState::NotFound
    );
    assert_eq!(
        assemble_step(&full, None, stored).state,
        AssembleState::Created
    );
    let running = BundleStatus::Assembling;
    assert_eq!(
        assemble_step(&full, Some(&running), stored).state,
        AssembleState::Assembling
    );
    assert_eq!(
        assemble_step(&poll, Some(&BundleStatus::Ok), stored).state,
        AssembleState::Ok
    );
    let failed = BundleStatus::Error("a source map in the bundle is invalid".to_owned());
    let answer = assemble_step(&poll, Some(&failed), stored);
    assert_eq!(answer.state, AssembleState::Error);
    assert!(answer.detail.unwrap().contains("invalid"));
    // A full request after an error retries.
    assert_eq!(
        assemble_step(&full, Some(&failed), stored).state,
        AssembleState::Created
    );
}

#[test]
fn malformed_assemble_requests_are_refused() {
    let bad = Err(UploadError::BadAssembleRequest);
    let parse =
        |value: serde_json::Value| parse_assemble_request(&serde_json::to_vec(&value).unwrap());
    let sha = "a".repeat(40);
    assert_eq!(
        parse(json!({"checksum": "xyz", "chunks": [], "projects": ["p"]})),
        bad
    );
    assert_eq!(
        parse(json!({"checksum": sha, "chunks": ["nope"], "projects": ["p"]})),
        bad
    );
    assert_eq!(
        parse(json!({"checksum": sha, "chunks": [], "projects": []})),
        bad
    );
    assert_eq!(
        parse(json!({"checksum": sha, "chunks": [], "projects": ["../x"]})),
        bad
    );
    assert_eq!(
        parse(json!({"checksum": sha, "chunks": [], "projects": ["p"], "dist": "d"})),
        bad
    );
    assert_eq!(
        parse(json!({"checksum": sha, "chunks": [], "projects": ["p"], "version": "a\nb"})),
        bad
    );
    let many: Vec<String> = (0..300).map(|_| sha.clone()).collect();
    assert_eq!(
        parse(json!({"checksum": sha, "chunks": many, "projects": ["p"]})),
        bad
    );
    assert_eq!(
        parse_assemble_request(&vec![b' '; 70_000]),
        Err(UploadError::TooLarge)
    );
    let ok = parse(json!({"checksum": sha.to_ascii_uppercase(), "chunks": [], "projects": ["p"]}));
    assert_eq!(ok.unwrap().checksum, sha);
}

#[test]
fn an_assembled_bundle_must_hash_to_its_checksum() {
    let (a, b) = (b"first".as_slice(), b"second".as_slice());
    let whole = sha1(b"firstsecond");
    assert_eq!(verify_bundle(&whole, &[a, b]), Ok(()));
    assert_eq!(
        verify_bundle(&whole, &[b, a]),
        Err(UploadError::BundleChecksumMismatch)
    );
    assert_eq!(
        verify_bundle("x", &[a]),
        Err(UploadError::BundleChecksumMismatch)
    );
}

#[test]
fn the_upload_token_is_a_bearer_secret_checked_against_its_digest() {
    let (token, digest) = new_upload_token([42; 32]);
    let header = format!("Bearer {token}");
    let presented = bearer_token(&header).unwrap();
    assert!(token_matches(presented, &digest));
    assert!(!token_matches("svk_upload_0000", &digest));
    assert!(bearer_token("Token abc").is_none());
}
