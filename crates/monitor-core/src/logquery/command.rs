//! Bounded reads of a log source as an executable plus arguments.
//!
//! Builders return a [`SourceCommand`], never a shell string. The agent runs
//! it directly; the agentless source sends it over SSH, where the server
//! runs it through the user's shell, so [`render_remote`] quotes every word
//! with [`shell_quote`], the rule `senvakara_adapters_ssh::shell_quote`
//! already applies to every SSH exec (POSIX single quotes, `'` written as
//! `'\''`). Unit, identifier and container names are checked against a
//! strict character set first, so they are also never read as an option or
//! a pattern by the program.

use super::TimeRange;

/// Most lines one journald or container read asks for.
pub const MAX_SOURCE_LINES: usize = 100_000;
/// Most bytes one file read asks for (16 MiB).
pub const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;
/// Block size of a file read: `dd` seeks in whole blocks.
pub const FILE_BLOCK_BYTES: u64 = 4096;
/// Longest systemd unit name (systemd.unit(5)).
const MAX_UNIT_BYTES: usize = 255;
/// Longest container name accepted.
const MAX_CONTAINER_BYTES: usize = 128;
/// Longest syslog identifier accepted.
const MAX_IDENTIFIER_BYTES: usize = 64;
/// Longest journald cursor accepted.
const MAX_CURSOR_BYTES: usize = 512;
/// Longest file path accepted (Linux `PATH_MAX`).
const MAX_PATH_BYTES: usize = 4096;
/// journald fields asked for; `__CURSOR` and `__REALTIME_TIMESTAMP` are
/// always printed with `--output-fields` (journalctl(1), systemd 236+).
const JOURNAL_FIELDS: &str =
    "MESSAGE,PRIORITY,_SYSTEMD_UNIT,SYSLOG_IDENTIFIER,CONTAINER_NAME,_HOSTNAME";

/// A program and its arguments, run without a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceCommand {
    pub program: String,
    pub args: Vec<String>,
    /// Bytes at the start of the output to drop before splitting lines:
    /// a file read starts at a block boundary before the asked offset.
    pub discard_prefix: u64,
}

/// Which journal entries to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalSelector {
    /// One systemd unit (`--unit`).
    Unit(String),
    /// Entries with any of these syslog identifiers (`--identifier`), as
    /// for SSH and sudo entries (MON-SPIKE-03).
    Identifiers(Vec<String>),
    /// A container logging with Docker's journald driver
    /// (`CONTAINER_NAME=`).
    Container(String),
    /// The same by its full id (`CONTAINER_ID_FULL=`), for a reader that
    /// knows the id but may not ask Docker for the name (MON-SPIKE-03).
    ContainerId(String),
}

/// Why a command was not built or rendered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error("`{0}` is not a valid systemd unit name")]
    BadUnit(String),
    #[error("`{0}` is not a valid syslog identifier")]
    BadIdentifier(String),
    #[error("`{0}` is not a valid container name or id")]
    BadContainer(String),
    #[error("the journal cursor is not valid")]
    BadCursor,
    #[error("the path must be absolute, without NUL bytes, at most {MAX_PATH_BYTES} bytes")]
    BadPath,
    #[error("the line cap must be 1 to {MAX_SOURCE_LINES}")]
    BadLineCap,
    #[error("the byte cap must be 1 to {MAX_SOURCE_BYTES}")]
    BadByteCap,
    #[error("an argument holds a NUL byte")]
    NulByte,
}

/// `journalctl` for one selector over `range`, newest `cap` entries, as
/// JSON. With `after_cursor`, only entries after it: when the answer holds
/// exactly `cap` lines, entries between the cursor and those may have been
/// left out, and the caller should say so. The range is widened to whole
/// seconds (journalctl's `@` form takes integers); [`super::search`] cuts
/// it back exactly.
///
/// With `after_cursor` the start of the range is not sent: journalctl 255
/// refuses `--since` together with `--after-cursor` ("Please specify only
/// one of --since=, --cursor=, and --after-cursor=", seen on Ubuntu 24.04),
/// so the cursor alone is the start and the search cuts the range.
pub fn journal_command(
    selector: &JournalSelector,
    range: TimeRange,
    cap: usize,
    after_cursor: Option<&str>,
) -> Result<SourceCommand, CommandError> {
    check_line_cap(cap)?;
    let mut args = vec![
        "--no-pager".to_string(),
        "--quiet".to_string(),
        "--output=json".to_string(),
        format!("--output-fields={JOURNAL_FIELDS}"),
    ];
    if after_cursor.is_none() {
        args.push(format!("--since=@{}", range.start.unix_secs_floor()));
    }
    args.push(format!("--until=@{}", range.end.unix_secs_ceil()));
    args.push(format!("--lines={cap}"));
    if let Some(cursor) = after_cursor {
        if !valid_cursor(cursor) {
            return Err(CommandError::BadCursor);
        }
        args.push(format!("--after-cursor={cursor}"));
    }
    push_selector(&mut args, selector)?;
    Ok(SourceCommand {
        program: "journalctl".to_string(),
        args,
        discard_prefix: 0,
    })
}

/// `journalctl --follow` for one selector: new entries as JSON from now,
/// or every entry after `after_cursor`, until the process is stopped. For
/// the live tail; nothing bounds it but the caller's stop.
pub fn journal_follow_command(
    selector: &JournalSelector,
    after_cursor: Option<&str>,
) -> Result<SourceCommand, CommandError> {
    let mut args = vec![
        "--no-pager".to_string(),
        "--quiet".to_string(),
        "--output=json".to_string(),
        format!("--output-fields={JOURNAL_FIELDS}"),
        "--follow".to_string(),
    ];
    match after_cursor {
        Some(cursor) if valid_cursor(cursor) => args.push(format!("--after-cursor={cursor}")),
        Some(_) => return Err(CommandError::BadCursor),
        None => args.push("--lines=0".to_string()),
    }
    push_selector(&mut args, selector)?;
    Ok(SourceCommand {
        program: "journalctl".to_string(),
        args,
        discard_prefix: 0,
    })
}

/// `docker logs --timestamps --follow` of one container from `since` on,
/// until the container stops or the process is stopped. For the live tail.
pub fn container_follow_command(
    name: &str,
    since: super::Timestamp,
) -> Result<SourceCommand, CommandError> {
    if !valid_container_name(name) {
        return Err(CommandError::BadContainer(name.to_string()));
    }
    Ok(SourceCommand {
        program: "docker".to_string(),
        args: vec![
            "logs".to_string(),
            "--timestamps".to_string(),
            "--follow".to_string(),
            format!("--since={}", since.to_rfc3339()),
            "--".to_string(),
            name.to_string(),
        ],
        discard_prefix: 0,
    })
}

/// `tail -n 0 -F <path>`: lines appended to a file from now on, following
/// the name through a rotation, until the process is stopped. `-F` is in
/// GNU and BusyBox tail. For the live tail.
pub fn file_follow_command(path: &str) -> Result<SourceCommand, CommandError> {
    check_path(path)?;
    Ok(SourceCommand {
        program: "tail".to_string(),
        args: vec![
            "-n".to_string(),
            "0".to_string(),
            "-F".to_string(),
            path.to_string(),
        ],
        discard_prefix: 0,
    })
}

fn check_path(path: &str) -> Result<(), CommandError> {
    if !path.starts_with('/') || path.len() > MAX_PATH_BYTES || path.contains('\0') {
        return Err(CommandError::BadPath);
    }
    Ok(())
}

fn push_selector(args: &mut Vec<String>, selector: &JournalSelector) -> Result<(), CommandError> {
    match selector {
        JournalSelector::Unit(unit) if valid_unit_name(unit) => {
            args.push(format!("--unit={unit}"));
        }
        JournalSelector::Unit(unit) => return Err(CommandError::BadUnit(unit.clone())),
        JournalSelector::Identifiers(names) => {
            if names.is_empty() {
                return Err(CommandError::BadIdentifier(String::new()));
            }
            for name in names {
                if !valid_identifier(name) {
                    return Err(CommandError::BadIdentifier(name.clone()));
                }
                args.push(format!("--identifier={name}"));
            }
        }
        JournalSelector::Container(name) if valid_container_name(name) => {
            args.push(format!("CONTAINER_NAME={name}"));
        }
        JournalSelector::Container(name) => return Err(CommandError::BadContainer(name.clone())),
        JournalSelector::ContainerId(id) if valid_full_id(id) => {
            args.push(format!("CONTAINER_ID_FULL={id}"));
        }
        JournalSelector::ContainerId(id) => return Err(CommandError::BadContainer(id.clone())),
    }
    Ok(())
}

/// A full Docker id: 64 lowercase hexadecimal digits.
pub fn valid_full_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `docker logs --timestamps` of one container over `range`, last `cap`
/// lines. stdout and stderr arrive on their own pipes, which the caller
/// passes as the stream of [`crate::logline::LineReader::container`].
pub fn container_command(
    name: &str,
    range: TimeRange,
    cap: usize,
) -> Result<SourceCommand, CommandError> {
    check_line_cap(cap)?;
    if !valid_container_name(name) {
        return Err(CommandError::BadContainer(name.to_string()));
    }
    let args = vec![
        "logs".to_string(),
        "--timestamps".to_string(),
        format!("--since={}", range.start.to_rfc3339()),
        format!("--until={}", range.end.to_rfc3339()),
        format!("--tail={cap}"),
        "--".to_string(),
        name.to_string(),
    ];
    Ok(SourceCommand {
        program: "docker".to_string(),
        args,
        discard_prefix: 0,
    })
}

/// A bounded read of a file: at most `max_bytes` from `offset`.
///
/// `dd if=<path> bs=4096 skip=<blocks> count=<blocks>` is POSIX (GNU and
/// BusyBox alike), seeks instead of reading the skipped part, and stops by
/// itself. `tail -c +N` and `cat` would not stop, and `tail -c N` cannot
/// start at a saved offset. The read starts at the block boundary before
/// `offset`; the bytes before `offset` are [`SourceCommand::discard_prefix`].
/// For the newest part of a file the caller takes `offset` = size minus the
/// window and tells the reader the read starts inside a line.
pub fn file_command(
    path: &str,
    offset: u64,
    max_bytes: u64,
) -> Result<SourceCommand, CommandError> {
    if !(1..=MAX_SOURCE_BYTES).contains(&max_bytes) {
        return Err(CommandError::BadByteCap);
    }
    if !path.starts_with('/') || path.len() > MAX_PATH_BYTES || path.contains('\0') {
        return Err(CommandError::BadPath);
    }
    let skip = offset / FILE_BLOCK_BYTES;
    let discard = offset % FILE_BLOCK_BYTES;
    let count = (discard + max_bytes).div_ceil(FILE_BLOCK_BYTES);
    Ok(SourceCommand {
        program: "dd".to_string(),
        args: vec![
            format!("if={path}"),
            format!("bs={FILE_BLOCK_BYTES}"),
            format!("skip={skip}"),
            format!("count={count}"),
        ],
        discard_prefix: discard,
    })
}

/// The command as one string for a remote shell, every word quoted with
/// [`shell_quote`]. Fails when a word holds a NUL byte, which no shell word
/// or program argument can carry.
pub fn render_remote(command: &SourceCommand) -> Result<String, CommandError> {
    let words = std::iter::once(&command.program).chain(&command.args);
    let mut out = Vec::with_capacity(command.args.len() + 1);
    for word in words {
        if word.contains('\0') {
            return Err(CommandError::NulByte);
        }
        out.push(shell_quote(word));
    }
    Ok(out.join(" "))
}

/// POSIX single-quotes a word, the rule of
/// `senvakara_adapters_ssh::shell_quote`: a word made only of
/// `[A-Za-z0-9-_./=:@,+%]` stays bare, any other is wrapped in `'...'` with
/// each `'` written as `'\''`. Inside single quotes the shell gives no byte
/// a meaning (`$`, backtick, `;`, newline included), so the word reaches the
/// program as it is.
pub fn shell_quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=:@,+%".contains(&b))
    {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// A systemd unit name: ASCII letters, digits and `:-_.@\` (systemd.unit(5),
/// `\` for escapes such as `\x2d`), 1 to 255 bytes, not starting with `-` or
/// `.`. Glob characters are refused, so `--unit` never takes it as a
/// pattern.
pub fn valid_unit_name(name: &str) -> bool {
    name.len() <= MAX_UNIT_BYTES
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b"_:@\\".contains(&b))
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":-_.@\\".contains(&b))
}

/// A syslog identifier: ASCII letters, digits and `-_.@:`, 1 to 64 bytes,
/// starting with a letter, digit or `_`.
pub fn valid_identifier(name: &str) -> bool {
    name.len() <= MAX_IDENTIFIER_BYTES
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.@:".contains(&b))
}

/// A Docker container name or id: the rule Docker states when it refuses
/// a name, `[a-zA-Z0-9][a-zA-Z0-9_.-]+`, at most 128 bytes. A Compose name
/// such as `app-web-1` fits; a leading `/` as the API prints it does not.
pub fn valid_container_name(name: &str) -> bool {
    name.len() >= 2
        && name.len() <= MAX_CONTAINER_BYTES
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// A journald cursor as journalctl prints it: `s=...;i=...;b=...;...`,
/// hexadecimal values, `=` and `;`.
fn valid_cursor(cursor: &str) -> bool {
    !cursor.is_empty()
        && cursor.len() <= MAX_CURSOR_BYTES
        && cursor
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"=;-_".contains(&b))
}

fn check_line_cap(cap: usize) -> Result<(), CommandError> {
    if (1..=MAX_SOURCE_LINES).contains(&cap) {
        Ok(())
    } else {
        Err(CommandError::BadLineCap)
    }
}

#[cfg(test)]
mod tests;
