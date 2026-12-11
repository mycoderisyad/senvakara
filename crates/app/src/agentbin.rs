//! The agent binaries this desktop ships (MON-IMPL-38, ADR-044,
//! `MONITORING.md` §8).
//!
//! A release ships `senvakara-agent` for two Linux targets as files next to
//! `senvakara.exe`, like `senvakara-rdp.exe`, and has their SHA-256 compiled
//! in: `release.yml` builds both in the same run, checks them against the
//! sums the build job wrote, and sets `SENVAKARA_AGENT_SHA256_X86_64` and
//! `SENVAKARA_AGENT_SHA256_AARCH64` before it compiles this crate. A file is
//! hashed here before it is ever uploaded ([`verify`]), and the install
//! module hashes it again on the host before it installs anything.
//!
//! A developer build has no such variables: every function then answers
//! [`NOT_BUNDLED`] instead of a path or a hash. A malformed value stops the
//! build (the `const` check below), so no build carries a hash that could
//! never match.

use std::io::Read;
use std::path::{Path, PathBuf};

use senvakara_core::{CoreError, ErrorCode};
use sha2::{Digest, Sha256};

use crate::state::CmdResult;

/// What a build without the agent binaries answers.
pub const NOT_BUNDLED: &str = "agent binaries are not bundled in this build";

/// The agent version this desktop offers; the agent follows the workspace
/// version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const SHA256_X86_64: Option<&str> = option_env!("SENVAKARA_AGENT_SHA256_X86_64");
const SHA256_AARCH64: Option<&str> = option_env!("SENVAKARA_AGENT_SHA256_AARCH64");

const _: () = assert!(
    valid_hash(SHA256_X86_64) && valid_hash(SHA256_AARCH64),
    "SENVAKARA_AGENT_SHA256_* must be 64 lowercase hex characters"
);

/// Whether `hash`, when set, is 64 lowercase hex characters.
const fn valid_hash(hash: Option<&str>) -> bool {
    let Some(hash) = hash else {
        return true;
    };
    let bytes = hash.as_bytes();
    if bytes.len() != 64 {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        if !matches!(bytes[i], b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
        i += 1;
    }
    true
}

/// A Linux target the agent is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTarget {
    X86_64,
    Aarch64,
}

impl AgentTarget {
    pub const ALL: [AgentTarget; 2] = [AgentTarget::X86_64, AgentTarget::Aarch64];

    /// The Rust target triple.
    pub fn triple(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64-unknown-linux-musl",
            Self::Aarch64 => "aarch64-unknown-linux-musl",
        }
    }

    /// File name next to `senvakara.exe` and in the release assets.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::X86_64 => "senvakara-agent-x86_64-linux-musl",
            Self::Aarch64 => "senvakara-agent-aarch64-linux-musl",
        }
    }

    /// What `uname -m` prints on a host of this target.
    pub fn machine(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }

    /// The target of a host from its `uname -m`. Fails with
    /// `UnsupportedCapability` for any other machine (32-bit ARM, i686,
    /// RISC-V, ...): those hosts stay agentless.
    pub fn for_machine(machine: &str) -> CmdResult<Self> {
        match machine.trim() {
            "x86_64" | "amd64" => Ok(Self::X86_64),
            "aarch64" | "arm64" => Ok(Self::Aarch64),
            other => Err(CoreError::new(
                ErrorCode::UnsupportedCapability,
                format!(
                    "the agent runs on x86_64 and aarch64 Linux; this host is {}",
                    if other.is_empty() { "unknown" } else { other }
                ),
            )),
        }
    }

    /// The SHA-256 compiled into this build, `None` when it has none.
    pub fn expected_sha256(self) -> Option<&'static str> {
        match self {
            Self::X86_64 => SHA256_X86_64,
            Self::Aarch64 => SHA256_AARCH64,
        }
    }
}

/// One shipped binary: where it is and what it must hash to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentBinary {
    pub target: AgentTarget,
    pub path: PathBuf,
    pub sha256: &'static str,
}

impl AgentBinary {
    /// Hashes the file on disk; fails unless it is the compiled-in build.
    ///
    /// Blocking: reads the whole file (a few MB).
    pub fn verify(&self) -> CmdResult<()> {
        verify_against(&self.path, self.sha256)
    }
}

/// Whether this build ships both agent binaries.
pub fn is_bundled() -> bool {
    AgentTarget::ALL
        .iter()
        .all(|target| target.expected_sha256().is_some())
}

/// The folder the binaries ship in: the running executable's.
pub fn resource_dir() -> CmdResult<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .ok_or_else(|| CoreError::internal("the program's own folder is unknown"))
}

/// The shipped binary of `target` in `dir`, with its expected hash. Fails
/// with [`NOT_BUNDLED`] in a build without the hashes.
pub fn binary_in(dir: &Path, target: AgentTarget) -> CmdResult<AgentBinary> {
    let sha256 = target.expected_sha256().ok_or_else(not_bundled)?;
    Ok(AgentBinary {
        target,
        path: dir.join(target.file_name()),
        sha256,
    })
}

/// The binary for a host whose `uname -m` is `machine`, from the folder
/// the binaries ship in. Fails for an unsupported machine and with
/// [`NOT_BUNDLED`] in a build without the binaries.
pub fn binary_for(machine: &str) -> CmdResult<AgentBinary> {
    let target = AgentTarget::for_machine(machine)?;
    binary_in(&resource_dir()?, target)
}

/// Hashes the shipped binary at `path` (its file name says which target it
/// is) and fails unless it matches the hash compiled into this build.
///
/// Blocking: reads the whole file.
pub fn verify(path: &Path) -> CmdResult<()> {
    let name = path.file_name().and_then(|name| name.to_str());
    let target = AgentTarget::ALL
        .into_iter()
        .find(|target| Some(target.file_name()) == name)
        .ok_or_else(|| {
            CoreError::new(ErrorCode::InvalidInput, "this file is not an agent binary")
        })?;
    let expected = target.expected_sha256().ok_or_else(not_bundled)?;
    verify_against(path, expected)
}

fn not_bundled() -> CoreError {
    CoreError::new(ErrorCode::UnsupportedCapability, NOT_BUNDLED)
}

fn verify_against(path: &Path, expected: &str) -> CmdResult<()> {
    let name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let actual = sha256_file(path).map_err(|error| {
        CoreError::new(
            ErrorCode::InternalError,
            format!("the agent binary {name} cannot be read ({error})"),
        )
    })?;
    if actual == expected {
        Ok(())
    } else {
        Err(CoreError::new(
            ErrorCode::Conflict,
            format!(
                "the agent binary {name} is not the one this build ships \
                 (SHA-256 {actual}, expected {expected}); reinstall Senvakara"
            ),
        ))
    }
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHA-256 of the bytes `agent`.
    const AGENT_SHA256: &str = "d4f0bc5a29de06b510f9aa428f1eedba926012b591fef7a518e776a7c9bd1824";

    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sv-agentbin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn the_table_names_both_targets_with_their_triples_and_files() {
        let names: Vec<(&str, &str, &str)> = AgentTarget::ALL
            .iter()
            .map(|t| (t.machine(), t.triple(), t.file_name()))
            .collect();
        assert_eq!(
            names,
            [
                (
                    "x86_64",
                    "x86_64-unknown-linux-musl",
                    "senvakara-agent-x86_64-linux-musl"
                ),
                (
                    "aarch64",
                    "aarch64-unknown-linux-musl",
                    "senvakara-agent-aarch64-linux-musl"
                ),
            ]
        );
    }

    #[test]
    fn a_host_machine_maps_to_its_binary_or_is_refused() {
        assert_eq!(
            AgentTarget::for_machine("x86_64\n"),
            Ok(AgentTarget::X86_64)
        );
        assert_eq!(AgentTarget::for_machine("amd64"), Ok(AgentTarget::X86_64));
        assert_eq!(
            AgentTarget::for_machine("aarch64"),
            Ok(AgentTarget::Aarch64)
        );
        assert_eq!(AgentTarget::for_machine("arm64"), Ok(AgentTarget::Aarch64));
        for other in ["armv7l", "i686", "riscv64", "ppc64le", "s390x", ""] {
            let error = AgentTarget::for_machine(other).unwrap_err();
            assert_eq!(error.code, ErrorCode::UnsupportedCapability, "{other}");
        }
    }

    #[test]
    fn a_file_with_the_expected_hash_verifies_and_any_other_does_not() {
        let good = temp_file("good", b"agent");
        assert_eq!(verify_against(&good, AGENT_SHA256), Ok(()));
        let bad = temp_file("bad", b"agent!");
        let error = verify_against(&bad, AGENT_SHA256).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(error.message.contains("expected"), "{}", error.message);
        let missing = good.with_file_name("missing");
        let error = verify_against(&missing, AGENT_SHA256).unwrap_err();
        assert_eq!(error.code, ErrorCode::InternalError);
    }

    #[test]
    fn only_lowercase_hex_of_the_right_length_is_a_valid_compiled_hash() {
        assert!(valid_hash(None));
        assert!(valid_hash(Some(AGENT_SHA256)));
        assert!(!valid_hash(Some(&AGENT_SHA256[1..])));
        assert!(!valid_hash(Some(&AGENT_SHA256.to_uppercase())));
        assert!(!valid_hash(Some("")));
    }

    #[test]
    fn an_unknown_file_name_is_not_an_agent_binary() {
        let path = temp_file("senvakara-agent", b"agent");
        assert_eq!(verify(&path).unwrap_err().code, ErrorCode::InvalidInput);
    }

    /// Without the hashes compiled in, nothing pretends to have a binary;
    /// with them, every lookup answers with a path and that hash.
    #[test]
    fn a_build_without_the_hashes_answers_not_bundled() {
        for target in AgentTarget::ALL {
            match (target.expected_sha256(), binary_in(Path::new("x"), target)) {
                (None, Err(error)) => {
                    assert_eq!(error.code, ErrorCode::UnsupportedCapability);
                    assert_eq!(error.message, NOT_BUNDLED);
                }
                (Some(hash), Ok(binary)) => {
                    assert_eq!(binary.sha256, hash);
                    assert!(binary.path.ends_with(target.file_name()));
                }
                (hash, result) => panic!("{target:?}: {hash:?} with {result:?}"),
            }
        }
    }

    /// The release check (`release.yml`): with `SENVAKARA_REQUIRE_AGENT=1`
    /// at run time this build must have both hashes compiled in, and the
    /// files in `SENVAKARA_AGENT_DIR` must match them. Without the variable
    /// it checks nothing.
    #[test]
    fn a_release_build_ships_files_that_match_the_compiled_hashes() {
        if std::env::var("SENVAKARA_REQUIRE_AGENT").as_deref() != Ok("1") {
            return;
        }
        assert!(is_bundled(), "{NOT_BUNDLED}");
        let dir = std::env::var("SENVAKARA_AGENT_DIR").expect("SENVAKARA_AGENT_DIR");
        for target in AgentTarget::ALL {
            let binary = binary_in(Path::new(&dir), target).unwrap();
            binary.verify().unwrap();
            verify(&binary.path).unwrap();
        }
    }
}
