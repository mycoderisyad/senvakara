//! What the hub refuses around source maps: hostile bundles, oversize
//! uploads, a full chunk queue, crafted end records and other projects'
//! or public keys. Every input is built here.

use senvakara_monitor_core::protocol::{ErrorCode, HubRequest, UploadToken, UploadTokenNew};
use senvakara_monitor_core::sourcemap::upload::{checksum, AssembleState, MAX_BUNDLE_SIZE};
use serde_json::json;

use super::super::archive::check_end_record;
use super::{assemble, chunk, map_json, project_with_token, upload, zip_of, ID};
use crate::hub::answer::tests::{refused, reply};
use crate::hub::testing::{auth, hub, TestHub};

/// Uploads `bytes` whole and returns the error detail.
fn refused_bundle(test: &TestHub, project_id: i64, bytes: &[u8]) -> String {
    let answer = upload(test, project_id, bytes, MAX_BUNDLE_SIZE, None);
    assert_eq!(answer.state, AssembleState::Error);
    let detail = answer.detail.unwrap();
    let poll = assemble(test, project_id, &checksum(bytes), &[], None);
    assert_eq!(poll.state, AssembleState::Error, "a poll sees the error");
    assert_eq!(test.hub.store.lock().unwrap().map_bytes().unwrap(), 0);
    detail
}

#[test]
fn hostile_bundles_are_refused_and_store_nothing() {
    let test = hub();
    let (project_id, _) = project_with_token(&test);
    let map = map_json(Some(ID));
    let manifest = |name: &str| {
        serde_json::to_vec(&json!({"files": {name: {"url": "~/a.js.map", "type": "source_map"}}}))
            .unwrap()
    };
    let traversal = zip_of(&[
        ("manifest.json", &manifest("../a.js.map")),
        ("../a.js.map", &map),
    ]);
    assert!(refused_bundle(&test, project_id, &traversal).contains("unsafe name"));
    let absolute = zip_of(&[("manifest.json", &manifest("/a.map")), ("/a.map", &map)]);
    assert!(refused_bundle(&test, project_id, &absolute).contains("unsafe name"));

    let zeros = vec![0u8; 8 * 1024 * 1024];
    let bomb = zip_of(&[("manifest.json", &manifest("a.map")), ("a.map", &zeros)]);
    assert!(bomb.len() < 64 * 1024, "the bomb is small");
    assert!(refused_bundle(&test, project_id, &bomb).contains("inflates"));

    let not_zip = b"PK not really a zip".to_vec();
    assert!(refused_bundle(&test, project_id, &not_zip).contains("zip"));

    let mut bad_crc = zip_of(&[("manifest.json", &manifest("a.map")), ("a.map", &map)]);
    flip_crc(&mut bad_crc, "a.map");
    assert!(refused_bundle(&test, project_id, &bad_crc).contains("CRC"));

    let broken = zip_of(&[
        ("manifest.json", &manifest("a.map")),
        ("a.map", b"{\"version\":3}"),
    ]);
    assert!(refused_bundle(&test, project_id, &broken).contains("invalid"));
}

/// Changes the CRC-32 of entry `name` in its local header and its central
/// directory entry.
fn flip_crc(zip: &mut [u8], name: &str) {
    let mut flipped = 0;
    for (signature, name_at, crc_at) in [
        ([0x50, 0x4b, 0x03, 0x04], 30, 14),
        ([0x50, 0x4b, 0x01, 0x02], 46, 16),
    ] {
        let mut at = 0;
        while at + name_at + name.len() <= zip.len() {
            if zip[at..at + 4] == signature
                && &zip[at + name_at..at + name_at + name.len()] == name.as_bytes()
            {
                zip[at + crc_at] ^= 0xff;
                flipped += 1;
            }
            at += 1;
        }
    }
    assert_eq!(flipped, 2);
}

#[test]
fn a_bundle_over_the_upload_cap_is_refused_before_its_chunks_are_read() {
    let test = hub();
    let (project_id, _) = project_with_token(&test);
    let names = ["a".repeat(40), "b".repeat(40)];
    {
        let store = test.hub.store.lock().unwrap();
        for name in &names {
            store
                .conn
                .execute(
                    "INSERT INTO upload_chunks VALUES (?1, ?2, ?3, ?4, x'00')",
                    rusqlite::params![
                        project_id,
                        name,
                        crate::hub::testing::T0_MS,
                        MAX_BUNDLE_SIZE as i64
                    ],
                )
                .unwrap();
        }
    }
    let answer = assemble(&test, project_id, &"c".repeat(40), &names, None);
    assert_eq!(answer.state, AssembleState::Error);
    assert!(answer.detail.unwrap().contains("larger"));
}

#[test]
fn chunks_past_the_pending_cap_are_refused() {
    let test = hub();
    let (project_id, _) = project_with_token(&test);
    let big = vec![7u8; MAX_BUNDLE_SIZE];
    test.hub.put_chunks(project_id, &[chunk(&big)]).unwrap();
    test.hub
        .put_chunks(project_id, &[chunk(&big[1..])])
        .unwrap();
    assert!(test.hub.put_chunks(project_id, &[chunk(b"xy")]).is_err());
    // Stale chunks expire, which makes room again.
    test.clock.advance(2 * 60 * 60 * 1000);
    assert!(test.hub.put_chunks(project_id, &[chunk(b"xy")]).is_ok());
}

#[test]
fn tokens_are_secret_per_project_and_replaced_on_request() {
    let test = hub();
    let (project_id, first) = project_with_token(&test);
    let parts = test.hub.create_project("Blog").unwrap();
    assert_eq!(
        test.hub.upload_project(&parts.public_key),
        None,
        "the DSN key is not a token"
    );
    assert_eq!(test.hub.upload_project("svk_upload_00"), None);
    let second: UploadToken = reply(
        &test.hub,
        HubRequest::SourceMapsToken(UploadTokenNew {
            auth: auth(),
            project_id,
        }),
    );
    assert_ne!(first, second.upload_token);
    assert_eq!(test.hub.upload_project(&first), None);
    assert_eq!(
        test.hub.upload_project(&second.upload_token),
        Some(project_id)
    );
    let stored: Vec<u8> = test
        .hub
        .store
        .lock()
        .unwrap()
        .conn
        .query_row("SELECT digest FROM upload_tokens", [], |row| row.get(0))
        .unwrap();
    assert_eq!(stored.len(), 32, "only a digest is kept");
    let unknown = HubRequest::SourceMapsToken(UploadTokenNew {
        auth: auth(),
        project_id: 99,
    });
    assert_eq!(refused(&test.hub, unknown), ErrorCode::NotFound);
}

#[test]
fn zip64_multi_disk_and_crowded_directories_are_refused_before_reading() {
    let good = zip_of(&[("manifest.json", b"{}")]);
    assert!(check_end_record(&good).is_ok());
    let end = good.len() - 22;
    let mut crowded = good.clone();
    crowded[end + 8..end + 12].copy_from_slice(&[0x40, 0x9c, 0x40, 0x9c]);
    assert!(check_end_record(&crowded).is_err());
    let mut zip64 = good.clone();
    zip64[end + 10..end + 12].copy_from_slice(&[0xff, 0xff]);
    zip64[end + 8..end + 10].copy_from_slice(&[0xff, 0xff]);
    assert!(check_end_record(&zip64).is_err());
    let mut disks = good.clone();
    disks[end + 4] = 1;
    assert!(check_end_record(&disks).is_err());
    let mut outside = good.clone();
    outside[end + 16..end + 20].copy_from_slice(&u32::MAX.wrapping_sub(1).to_le_bytes());
    assert!(check_end_record(&outside).is_err());
    assert!(check_end_record(b"").is_err());
    assert!(check_end_record(&good[..good.len() - 1]).is_err());
}
