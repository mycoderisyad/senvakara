//! The read-only commands of the Security tab, none needing sudo, and one
//! combined command for the agentless source.
//!
//! Every builder returns a [`SourceCommand`] (program plus arguments). The
//! combined command runs every part in one SSH exec through `sh -c`, with
//! a line `@@SV-SEC-<nonce> BEGIN <part> <variant>` before each part and
//! `@@SV-SEC-<nonce> END <part> <status>` after it, so one failing part
//! does not hide the others. The nonce is the caller's fresh random value:
//! log lines are written by whoever can make a log entry, and without the
//! nonce they cannot forge a separator. A part that cannot be read
//! unprivileged ends with a typed status ([`Unavailable`]) instead of
//! nothing:
//!
//! | Status | Meaning |
//! |---|---|
//! | `exit:<n>` | the part ran; `n` is its exit status |
//! | `notinstalled` | the program is not on the host |
//! | `notfound` | the file is not there |
//! | `denied:<uid>:<mode>` | the file exists and is not readable |

mod output;

pub use output::{split_combined_output, CombinedOutput, PartResult};

use crate::logquery::{
    journal_command, render_remote, CommandError, JournalSelector, SourceCommand, TimeRange,
    MAX_SOURCE_BYTES,
};
use serde::{Deserialize, Serialize};

/// Syslog identifiers of SSH and sudo entries (MON-SPIKE-03): `sshd` on
/// Ubuntu 24.04, `sshd-session` on Fedora 45, `sudo` on both.
pub const SECURITY_IDENTIFIERS: [&str; 3] = ["sshd", "sshd-session", "sudo"];
/// SSH and sudo log file on Debian and Ubuntu (`syslog:adm 640`).
pub const AUTH_LOG_DEBIAN: &str = "/var/log/auth.log";
/// SSH and sudo log file on Fedora and RHEL (`root:root 600`: needs root).
pub const SECURE_LOG_RHEL: &str = "/var/log/secure";
/// fail2ban's log file (`root:adm 640` on Ubuntu).
pub const FAIL2BAN_LOG: &str = "/var/log/fail2ban.log";
/// Most bytes read of `/etc/passwd`, `/etc/group` or `authorized_keys`.
const SMALL_FILE_BYTES: u64 = 1024 * 1024;
/// Shortest and longest nonce accepted.
const NONCE_CHARS: std::ops::RangeInclusive<usize> = 16..=64;
/// Longest file path accepted (Linux `PATH_MAX`).
const MAX_PATH_BYTES: usize = 4096;

/// One part of the Security tab's read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityPart {
    Ports,
    Passwd,
    Group,
    /// The SSH user's own `~/.ssh/authorized_keys`. The agent, a system
    /// user, cannot read any user's keys: it reports
    /// [`Unavailable::NeedsRoot`] for this part.
    Keys,
    Updates,
    Journal,
    AuthLog,
    Fail2banLog,
}

impl SecurityPart {
    pub const ALL: [SecurityPart; 8] = [
        SecurityPart::Ports,
        SecurityPart::Passwd,
        SecurityPart::Group,
        SecurityPart::Keys,
        SecurityPart::Updates,
        SecurityPart::Journal,
        SecurityPart::AuthLog,
        SecurityPart::Fail2banLog,
    ];

    /// The name in the separator lines.
    pub fn name(self) -> &'static str {
        match self {
            SecurityPart::Ports => "ports",
            SecurityPart::Passwd => "passwd",
            SecurityPart::Group => "group",
            SecurityPart::Keys => "keys",
            SecurityPart::Updates => "updates",
            SecurityPart::Journal => "journal",
            SecurityPart::AuthLog => "authlog",
            SecurityPart::Fail2banLog => "fail2ban",
        }
    }

    fn from_name(name: &str) -> Option<SecurityPart> {
        SecurityPart::ALL.into_iter().find(|p| p.name() == name)
    }
}

/// The package manager asked for pending updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateTool {
    Apt,
    Dnf5,
    /// dnf 4 (RHEL 8 and 9).
    Dnf,
}

impl UpdateTool {
    pub fn name(self) -> &'static str {
        match self {
            UpdateTool::Apt => "apt",
            UpdateTool::Dnf5 => "dnf5",
            UpdateTool::Dnf => "dnf",
        }
    }

    fn from_name(name: &str) -> Option<UpdateTool> {
        [UpdateTool::Apt, UpdateTool::Dnf5, UpdateTool::Dnf]
            .into_iter()
            .find(|t| t.name() == name)
    }
}

/// Why a part gave no output, for the UI to say instead of showing
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "reason")]
pub enum Unavailable {
    NotInstalled,
    NotFound,
    /// Only root can read it: owned by root with no group or other read
    /// bit (Fedora's `/var/log/secure`), or another user's keys.
    NeedsRoot,
    /// Not readable by this user, but a group could grant it (`adm`,
    /// `systemd-journal`). Owner and mode when the host told them.
    PermissionDenied {
        owner_uid: Option<u32>,
        mode: Option<u32>,
    },
    /// The program ran and failed; the first line it wrote to stderr.
    Failed {
        exit_code: Option<i32>,
        message: Option<String>,
    },
    /// The output stopped inside this part (cap or timeout).
    Incomplete,
    /// The part is not in the output.
    Missing,
}

/// The last bytes of a log file to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTail {
    /// Absolute path.
    pub path: String,
    /// How many bytes from the end, 1 to [`MAX_SOURCE_BYTES`]. The first
    /// line is usually cut and should be dropped.
    pub bytes: u64,
}

/// What the combined agentless read covers. Ports, accounts and the SSH
/// user's keys are always read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityReadPlan {
    /// Fresh random letters and digits, 16 to 64, for the separators.
    pub nonce: String,
    /// From [`security_journal_command`], or `None` to skip the journal.
    pub journal: Option<SourceCommand>,
    pub auth_log: Option<FileTail>,
    pub fail2ban_log: Option<FileTail>,
    pub updates: bool,
}

/// Why the combined command was not built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("the nonce must be 16 to 64 ASCII letters and digits")]
    BadNonce,
    #[error("the path must be absolute, without NUL bytes, at most {MAX_PATH_BYTES} bytes")]
    BadPath,
    #[error("the byte count must be 1 to {MAX_SOURCE_BYTES}")]
    BadByteCount,
    #[error(transparent)]
    Command(#[from] CommandError),
}

/// SSH and sudo entries of the journal over `range`, at most `cap`, after
/// `after_cursor` when given. Needs membership of `systemd-journal` (or
/// `adm`, `wheel`), never sudo.
///
/// Fails as [`journal_command`] does: a bad cap or cursor.
pub fn security_journal_command(
    range: TimeRange,
    cap: usize,
    after_cursor: Option<&str>,
) -> Result<SourceCommand, CommandError> {
    let identifiers = SECURITY_IDENTIFIERS.iter().map(|s| s.to_string()).collect();
    journal_command(
        &JournalSelector::Identifiers(identifiers),
        range,
        cap,
        after_cursor,
    )
}

/// `ss -H -tulnp`: listening TCP and UDP sockets, numeric, no header, with
/// the owning process when it is the reading user's own.
pub fn ports_command() -> SourceCommand {
    plain("ss", &["-H", "-tulnp"])
}

/// `/etc/passwd`, at most 1 MiB.
pub fn passwd_command() -> SourceCommand {
    tail("/etc/passwd", SMALL_FILE_BYTES)
}

/// `/etc/group`, at most 1 MiB.
pub fn group_command() -> SourceCommand {
    tail("/etc/group", SMALL_FILE_BYTES)
}

/// The SSH user's `authorized_keys`, at most 1 MiB. The path is relative:
/// an SSH exec starts in the user's home directory.
pub fn keys_command() -> SourceCommand {
    tail(".ssh/authorized_keys", SMALL_FILE_BYTES)
}

/// The pending-update command of each package manager, in the order to
/// try them; the caller runs the first whose program exists. `LC_ALL=C`
/// keeps the words the parsers read in English.
pub fn updates_commands() -> [(UpdateTool, SourceCommand); 3] {
    [
        (
            UpdateTool::Apt,
            plain(
                "env",
                &["LC_ALL=C", "apt-get", "--simulate", "dist-upgrade"],
            ),
        ),
        (
            UpdateTool::Dnf5,
            plain(
                "env",
                &[
                    "LC_ALL=C",
                    "dnf5",
                    "-q",
                    "-C",
                    "advisory",
                    "list",
                    "--security",
                    "--json",
                ],
            ),
        ),
        (
            UpdateTool::Dnf,
            plain(
                "env",
                &[
                    "LC_ALL=C",
                    "dnf",
                    "-q",
                    "-C",
                    "updateinfo",
                    "list",
                    "--security",
                ],
            ),
        ),
    ]
}

/// `tail -c <bytes> <path>`: the end of a log file. `tail -c` is POSIX and
/// stops by itself.
///
/// Fails for a relative path, a NUL byte or a byte count out of range.
pub fn file_tail_command(file: &FileTail) -> Result<SourceCommand, PlanError> {
    check_tail(file)?;
    Ok(tail(&file.path, file.bytes))
}

fn check_tail(file: &FileTail) -> Result<(), PlanError> {
    if !file.path.starts_with('/') || file.path.len() > MAX_PATH_BYTES || file.path.contains('\0') {
        return Err(PlanError::BadPath);
    }
    if !(1..=MAX_SOURCE_BYTES).contains(&file.bytes) {
        return Err(PlanError::BadByteCount);
    }
    Ok(())
}

fn plain(program: &str, args: &[&str]) -> SourceCommand {
    SourceCommand {
        program: program.to_string(),
        args: args.iter().map(|a| a.to_string()).collect(),
        discard_prefix: 0,
    }
}

fn tail(path: &str, bytes: u64) -> SourceCommand {
    plain("tail", &["-c", &bytes.to_string(), path])
}

/// Shell functions of the combined script. `sv_part` runs one command
/// with its stdout passed through (fd 3) and its stderr kept for the ERR
/// line; `sv_state` tells a missing file from an unreadable one.
const PRELUDE: &str = r#"exec 3>&1
sv_part() {
  sv_p=$1; sv_v=$2; shift 2
  printf '%s BEGIN %s %s\n' "$M" "$sv_p" "$sv_v"
  sv_err=$("$@" 2>&1 1>&3 </dev/null); sv_rc=$?
  printf '\n'
  if [ -n "$sv_err" ]; then
    printf '%s ERR %s %s\n' "$M" "$sv_p" "$(printf '%s\n' "$sv_err" | head -n 1 | cut -c 1-200)"
  fi
  printf '%s END %s exit:%s\n' "$M" "$sv_p" "$sv_rc"
}
sv_skip() { printf '%s BEGIN %s %s\n\n%s END %s %s\n' "$M" "$1" "$2" "$M" "$1" "$3"; }
sv_has() { command -v "$1" >/dev/null 2>&1; }
sv_state() {
  if [ ! -e "$1" ]; then echo notfound
  elif [ ! -r "$1" ]; then echo "denied:$(stat -c %u:%a "$1" 2>/dev/null)"
  else echo ok; fi
}
sv_file() {
  sv_s=$(sv_state "$2")
  if [ "$sv_s" = ok ]; then sv_part "$1" - tail -c "$3" "$2"; else sv_skip "$1" - "$sv_s"; fi
}
if sv_has ss; then sv_part ports - ss -H -tulnp; else sv_skip ports - notinstalled; fi
sv_file passwd /etc/passwd 1048576
sv_file group /etc/group 1048576
sv_file keys "$HOME/.ssh/authorized_keys" 1048576
"#;

const UPDATES: &str = r#"if sv_has apt-get; then sv_part updates apt env LC_ALL=C apt-get --simulate dist-upgrade
elif sv_has dnf5; then sv_part updates dnf5 env LC_ALL=C dnf5 -q -C advisory list --security --json
elif sv_has dnf; then sv_part updates dnf env LC_ALL=C dnf -q -C updateinfo list --security
else sv_skip updates - notinstalled; fi
"#;

const JOURNAL_CHECK: &str = r#"if ! sv_has journalctl; then sv_skip journal - notinstalled; else
  sv_j=notfound
  for sv_f in /var/log/journal/*/system.journal /run/log/journal/*/system.journal; do
    if [ -r "$sv_f" ]; then sv_j=ok; break; fi
    if [ -e "$sv_f" ]; then sv_j="denied:$(stat -c %u:%a "$sv_f" 2>/dev/null)"; fi
  done
"#;

impl SecurityReadPlan {
    /// The combined read as `sh -c <script>`, for
    /// [`crate::logquery::render_remote`]. Every command in it is
    /// read-only and none uses sudo.
    ///
    /// Fails for a bad nonce, a bad file tail or a journal command with a
    /// NUL byte.
    pub fn command(&self) -> Result<SourceCommand, PlanError> {
        let nonce_ok = NONCE_CHARS.contains(&self.nonce.len())
            && self.nonce.bytes().all(|b| b.is_ascii_alphanumeric());
        if !nonce_ok {
            return Err(PlanError::BadNonce);
        }
        let mut script = format!("M='@@SV-SEC-{}'\n", self.nonce);
        script.push_str(PRELUDE);
        if self.updates {
            script.push_str(UPDATES);
        }
        if let Some(journal) = &self.journal {
            script.push_str(JOURNAL_CHECK);
            script.push_str(&format!(
                "  if [ \"$sv_j\" = ok ]; then sv_part journal - {}; \
                 else sv_skip journal - \"$sv_j\"; fi\nfi\n",
                render_remote(journal)?
            ));
        }
        if let Some(file) = &self.auth_log {
            check_tail(file)?;
            script.push_str(&format!(
                "sv_file authlog {} {}\n",
                crate::logquery::shell_quote(&file.path),
                file.bytes
            ));
        }
        if let Some(file) = &self.fail2ban_log {
            check_tail(file)?;
            let path = crate::logquery::shell_quote(&file.path);
            script.push_str(&format!(
                "if [ -e {path} ]; then sv_file fail2ban {path} {bytes}\n\
                 elif sv_has fail2ban-client || sv_has fail2ban-server; \
                 then sv_skip fail2ban - notfound\n\
                 else sv_skip fail2ban - notinstalled; fi\n",
                bytes = file.bytes
            ));
        }
        Ok(SourceCommand {
            program: "sh".to_string(),
            args: vec!["-c".to_string(), script, "sv-security".to_string()],
            discard_prefix: 0,
        })
    }
}

#[cfg(test)]
mod tests;
