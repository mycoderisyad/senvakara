//! `journalctl --follow` for a source, built from validated parts only.
//!
//! `logquery::journal_command` builds bounded reads; a follower needs
//! `--follow` and no time range, so this builder sits beside it and uses
//! the same name checks (`valid_unit_name`, `valid_identifier`,
//! `valid_container_name`). The cursor comes from journald through this
//! agent's own store, and is checked again before it goes on the command
//! line.

use senvakara_monitor_core::logquery::{
    valid_container_name, valid_full_id, valid_identifier, valid_unit_name, CommandError,
    JournalSelector,
};

/// Fields asked for; `__CURSOR` and `__REALTIME_TIMESTAMP` are always
/// printed (as in `logquery::journal_command`).
const FIELDS: &str = "MESSAGE,PRIORITY,_SYSTEMD_UNIT,SYSLOG_IDENTIFIER,CONTAINER_NAME,_HOSTNAME";

/// Longest cursor accepted.
const MAX_CURSOR_BYTES: usize = 512;

/// Where a journal follower starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start<'a> {
    /// After the entry with this cursor.
    After(&'a str),
    /// At entries from this Unix time on.
    Since(i64),
    /// With the next new entry.
    New,
}

/// A journald cursor: `key=value` pairs joined by `;`, hex and letters.
pub fn valid_cursor(cursor: &str) -> bool {
    !cursor.is_empty()
        && cursor.len() <= MAX_CURSOR_BYTES
        && cursor
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'=' | b';' | b'_' | b'-'))
}

/// The arguments of `journalctl` following `selector` from `start`.
pub fn follow_args(selector: &JournalSelector, start: Start) -> Result<Vec<String>, CommandError> {
    let mut args = vec![
        "--no-pager".to_string(),
        "--quiet".to_string(),
        "--follow".to_string(),
        "--output=json".to_string(),
        format!("--output-fields={FIELDS}"),
    ];
    match start {
        Start::After(cursor) if valid_cursor(cursor) => {
            args.push(format!("--after-cursor={cursor}"));
        }
        Start::After(_) => return Err(CommandError::BadCursor),
        Start::Since(secs) => args.push(format!("--since=@{secs}")),
        Start::New => args.push("--lines=0".to_string()),
    }
    match selector {
        JournalSelector::Unit(unit) if valid_unit_name(unit) => args.push(format!("--unit={unit}")),
        JournalSelector::Unit(unit) => return Err(CommandError::BadUnit(unit.clone())),
        JournalSelector::Identifiers(names) if !names.is_empty() => {
            for name in names {
                if !valid_identifier(name) {
                    return Err(CommandError::BadIdentifier(name.clone()));
                }
                args.push(format!("--identifier={name}"));
            }
        }
        JournalSelector::Identifiers(_) => return Err(CommandError::BadIdentifier(String::new())),
        JournalSelector::Container(name) if valid_container_name(name) => {
            args.push(format!("CONTAINER_NAME={name}"));
        }
        JournalSelector::Container(name) => return Err(CommandError::BadContainer(name.clone())),
        JournalSelector::ContainerId(id) if valid_full_id(id) => {
            args.push(format!("CONTAINER_ID_FULL={id}"));
        }
        JournalSelector::ContainerId(id) => return Err(CommandError::BadContainer(id.clone())),
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_follow_command_carries_only_checked_words() {
        let unit = JournalSelector::Unit("nginx.service".into());
        let args = follow_args(&unit, Start::After("s=ab12;i=3f;x=9")).unwrap();
        assert!(args.contains(&"--after-cursor=s=ab12;i=3f;x=9".to_string()));
        assert_eq!(args.last().unwrap(), "--unit=nginx.service");
        let args = follow_args(&unit, Start::New).unwrap();
        assert!(args.contains(&"--lines=0".to_string()));
        assert_eq!(
            follow_args(&unit, Start::After("x; rm -rf /")),
            Err(CommandError::BadCursor)
        );
        let bad = JournalSelector::Unit("--help".into());
        assert!(follow_args(&bad, Start::New).is_err());
        let none = JournalSelector::Identifiers(Vec::new());
        assert!(follow_args(&none, Start::Since(5)).is_err());
    }
}
