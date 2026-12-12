//! The agent binary that goes with the agent module (MON-IMPL-40): exactly
//! the bytes whose hash matches go into the module folder of the run; a
//! wrong hash, an unknown machine or a step that names another hash is
//! refused before anything is sent. Against the in-process SSH host.

use std::path::PathBuf;

use senvakara_adapters_ssh::sftp::ensure_private_dir;
use senvakara_workflow::{Binding, CheckedNode, FailureKind, HostFacts, ParamValue, Session};
use sha2::{Digest, Sha256};

use super::script::{agent_binary, upload_agent};
use super::HostRun;
use crate::agentbin::{AgentBinary, AgentTarget};
use crate::wfrun::tests::fake_host::{self, Ends, FakeHost, Replies, HOME, ROOMY, UBUNTU_FACTS};

const DIR: &str = "/home/tester/.cache/senvakara/run-agent/agent-files";

fn replies() -> Replies {
    Replies {
        sudo_accepts: true,
        check: Ends::Exit(0),
        apply: Ends::Exit(0),
        preflight: ROOMY,
        facts: UBUNTU_FACTS,
        health: "",
    }
}

async fn host_run(fake: &FakeHost, arch: Option<&str>) -> HostRun {
    let sftp = fake.conn.sftp().await.unwrap();
    ensure_private_dir(&sftp, DIR, 0o700).await.unwrap();
    HostRun {
        host_id: "web-1".into(),
        conn: fake.conn.clone(),
        sftp,
        dir: format!("{HOME}/.cache/senvakara/run-agent"),
        sudo_ok: None,
        name: "web".into(),
        session: Session {
            user: "tester".into(),
            port: 22,
            key_login: false,
        },
        recorded_port: 22,
        facts: Some(HostFacts {
            arch: arch.map(str::to_string),
            ..HostFacts::default()
        }),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A stand-in agent binary on disk: its bytes and where they are.
fn binary(bytes: &[u8], sha256: &'static str) -> (AgentBinary, PathBuf) {
    let dir = std::env::temp_dir().join(format!("sv-agentbin-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(AgentTarget::X86_64.file_name());
    std::fs::write(&path, bytes).unwrap();
    let binary = AgentBinary {
        target: AgentTarget::X86_64,
        path,
        sha256,
    };
    (binary, dir)
}

fn agent_step(sha256: &str) -> CheckedNode {
    CheckedNode {
        id: "agent".into(),
        module: "monitoring.agent".into(),
        target: Binding::Host {
            host_id: "web-1".into(),
        },
        params: [("agent_sha256".to_string(), ParamValue::Text(sha256.into()))].into(),
        needs_root: true,
        source: None,
        timeout_secs: None,
        retry: None,
        continue_on_error: false,
        inputs: Default::default(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn exactly_the_checked_bytes_of_the_agent_are_uploaded() {
    let fake = fake_host::start(replies()).await;
    let host = host_run(&fake, Some("x86_64")).await;
    let bytes = b"agent".to_vec();
    let sha: &'static str = Box::leak(sha256_hex(&bytes).into_boxed_str());
    let (binary, dir) = binary(&bytes, sha);
    upload_agent(&host, DIR, &binary).await.unwrap();
    let seen = fake.seen.lock().unwrap();
    let target = format!("{DIR}/senvakara-agent");
    assert_eq!(seen.written.get(&target), Some(&bytes));
    assert_eq!(seen.uploads, vec![target]);
    drop(seen);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binary_that_does_not_hash_right_is_never_sent() {
    let fake = fake_host::start(replies()).await;
    let host = host_run(&fake, Some("x86_64")).await;
    let other: &'static str = Box::leak(sha256_hex(b"something else").into_boxed_str());
    let (binary, dir) = binary(b"agent", other);
    let failure = upload_agent(&host, DIR, &binary).await.unwrap_err();
    assert_eq!(failure.kind, FailureKind::Refused);
    assert!(
        failure.message.contains("reinstall Senvakara"),
        "{}",
        failure.message
    );
    assert!(fake.seen.lock().unwrap().uploads.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_binary_follows_the_hosts_machine_type_and_the_steps_hash() {
    let fake = fake_host::start(replies()).await;
    let unknown = host_run(&fake, None).await;
    let failure = agent_binary(&unknown, &agent_step(&"a".repeat(64))).unwrap_err();
    assert!(
        failure.message.contains("machine type"),
        "{}",
        failure.message
    );
    let odd = host_run(&fake, Some("sparc64")).await;
    let failure = agent_binary(&odd, &agent_step(&"a".repeat(64))).unwrap_err();
    assert_eq!(failure.kind, FailureKind::Refused);
    let x86 = host_run(&fake, Some("x86_64")).await;
    match AgentTarget::X86_64.expected_sha256() {
        // A development build ships no agent: the step says so.
        None => {
            let failure = agent_binary(&x86, &agent_step(&"a".repeat(64))).unwrap_err();
            assert!(
                failure.message.contains(crate::agentbin::NOT_BUNDLED),
                "{}",
                failure.message
            );
        }
        // A release build refuses a step made for another binary.
        Some(shipped) => {
            let failure = agent_binary(&x86, &agent_step(&"a".repeat(64))).unwrap_err();
            assert!(failure.message.contains("set the agent up again"));
            assert!(agent_binary(&x86, &agent_step(shipped)).is_ok());
        }
    }
    assert!(fake.seen.lock().unwrap().uploads.is_empty());
}
