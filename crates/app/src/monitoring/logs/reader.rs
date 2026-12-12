//! From a source to the exec that reads it and the reader of its lines.
//! Every command comes from the `logquery` builders and is rendered with
//! `render_remote`; a path travels as a positional argument of the fixed
//! preamble or as a quoted word, never as script text of its own.

use senvakara_monitor_core::logline::Position;
use senvakara_monitor_core::logline::{FileClock, LineReader, Origin, Stream, Timestamp};
use senvakara_monitor_core::logquery::{
    container_command, container_follow_command, file_command, file_follow_command,
    journal_command, journal_follow_command, render_remote, JournalSelector, TimeRange,
    FILE_BLOCK_BYTES,
};

use super::remote::{Head, Program, READ_SCRIPT};
use super::sources::check_path;
use super::views::{Resume, SourceSpec};

/// One exec to run for a source.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Planned {
    pub script: String,
    pub args: Vec<String>,
    pub program: Program,
    /// The kernel name of the reader, for the kill check.
    pub comm: &'static str,
    /// Where a file read starts, and bytes to drop before the first line.
    pub file_start: u64,
    pub discard: u64,
    /// A read of older bytes ends here: later bytes were read before.
    pub file_end: Option<u64>,
}

fn with_exec(rendered: &str) -> String {
    format!("{READ_SCRIPT}exec {rendered}\n")
}

fn selector(spec: &SourceSpec) -> Option<JournalSelector> {
    match spec {
        SourceSpec::Unit { unit } => Some(JournalSelector::Unit(unit.clone())),
        SourceSpec::JournalContainerId { id } => Some(JournalSelector::ContainerId(id.clone())),
        SourceSpec::JournalContainerName { name } => Some(JournalSelector::Container(name.clone())),
        SourceSpec::Docker { .. } | SourceSpec::File { .. } => None,
    }
}

/// The bounded read of `spec` over `range`: at most `cap` journal or
/// container lines, or the newest `window` bytes of a file, or the part
/// `resume` names.
pub(super) fn search_plan(
    spec: &SourceSpec,
    range: TimeRange,
    cap: usize,
    window: u64,
    resume: Option<&Resume>,
) -> Result<Planned, String> {
    let range = match resume {
        Some(Resume::OlderThan { end }) => TimeRange::new(range.start, *end).unwrap_or(range),
        Some(Resume::After {
            position: Position::Time(t),
        }) => TimeRange::new(*t, range.end).unwrap_or(range),
        _ => range,
    };
    let base = Planned {
        script: String::new(),
        args: Vec::new(),
        program: Program::Journal,
        comm: "journalctl",
        file_start: 0,
        discard: 0,
        file_end: None,
    };
    if let Some(selector) = selector(spec) {
        let cursor = match resume {
            Some(Resume::After {
                position: Position::Cursor(c),
            }) => Some(c.as_str()),
            _ => None,
        };
        let command = journal_command(&selector, range, cap, cursor).map_err(|e| e.to_string())?;
        let rendered = render_remote(&command).map_err(|e| e.to_string())?;
        return Ok(Planned {
            script: with_exec(&rendered),
            args: vec!["journal".into()],
            ..base
        });
    }
    match spec {
        SourceSpec::Docker { container } => {
            let command = container_command(container, range, cap).map_err(|e| e.to_string())?;
            let rendered = render_remote(&command).map_err(|e| e.to_string())?;
            Ok(Planned {
                script: with_exec(&rendered),
                args: vec!["docker".into()],
                program: Program::Docker,
                comm: "docker",
                ..base
            })
        }
        SourceSpec::File { path } => {
            check_path(path)?;
            let file = |offset: u64, bytes: u64, end: Option<u64>| {
                let command = file_command(path, offset, bytes).map_err(|e| e.to_string())?;
                let rendered = render_remote(&command).map_err(|e| e.to_string())?;
                Ok(Planned {
                    script: with_exec(&rendered),
                    args: vec!["file".into(), path.clone()],
                    program: Program::File,
                    comm: "dd",
                    file_start: offset,
                    discard: command.discard_prefix,
                    file_end: end,
                })
            };
            match resume {
                Some(Resume::After {
                    position: Position::Offset(offset),
                }) => file(*offset, window, None),
                Some(Resume::BeforeOffset { offset }) if *offset > 0 => {
                    let start = offset.saturating_sub(window);
                    file(start, offset - start, Some(*offset))
                }
                _ => Ok(Planned {
                    script: READ_SCRIPT.to_string(),
                    args: vec!["window".into(), path.clone(), window.to_string()],
                    program: Program::File,
                    comm: "dd",
                    ..base
                }),
            }
        }
        _ => Err("no reader for this source".into()),
    }
}

/// The endless read of `spec` for a tail: journald from now or after
/// `cursor`, `docker logs --follow` from `since`, `tail -F` of a file.
pub(super) fn follow_plan(
    spec: &SourceSpec,
    since: Timestamp,
    cursor: Option<&str>,
) -> Result<Planned, String> {
    let base = Planned {
        script: String::new(),
        args: Vec::new(),
        program: Program::Journal,
        comm: "journalctl",
        file_start: 0,
        discard: 0,
        file_end: None,
    };
    let (command, args, program, comm) = if let Some(selector) = selector(spec) {
        let command = journal_follow_command(&selector, cursor).map_err(|e| e.to_string())?;
        (
            command,
            vec!["journal".to_string()],
            Program::Journal,
            "journalctl",
        )
    } else {
        match spec {
            SourceSpec::Docker { container } => {
                let command =
                    container_follow_command(container, since).map_err(|e| e.to_string())?;
                (command, vec!["docker".into()], Program::Docker, "docker")
            }
            SourceSpec::File { path } => {
                check_path(path)?;
                let command = file_follow_command(path).map_err(|e| e.to_string())?;
                (
                    command,
                    vec!["file".into(), path.clone()],
                    Program::File,
                    "tail",
                )
            }
            _ => return Err("no reader for this source".into()),
        }
    };
    let rendered = render_remote(&command).map_err(|e| e.to_string())?;
    Ok(Planned {
        script: with_exec(&rendered),
        args,
        program,
        comm,
        ..base
    })
}

/// The reader of `spec`'s lines once the control lines are in. A file
/// window starts where the host said and, past the start of the file,
/// inside a line.
pub(super) fn line_reader(
    spec: &SourceSpec,
    origin: Origin,
    head: &Head,
    plan: &Planned,
    stream: Option<Stream>,
    read_time: Timestamp,
) -> LineReader {
    match spec {
        SourceSpec::Docker { container } => LineReader::container(origin, container, stream),
        SourceSpec::File { path } => {
            let clock = FileClock {
                read_time: head
                    .host_now
                    .and_then(Timestamp::from_unix_secs)
                    .unwrap_or(read_time),
                utc_offset_secs: head.utc_offset_secs.unwrap_or(0),
            };
            let start = head.size.map_or(plan.file_start, |(_, start)| start);
            LineReader::file(origin, path, clock, start, start > 0)
        }
        _ => LineReader::journal(origin),
    }
}

/// The default byte window of a file read: the newest 16 MiB, a whole
/// number of blocks.
pub(super) fn window_bytes(window: u64) -> u64 {
    let max = senvakara_monitor_core::logquery::MAX_SOURCE_BYTES;
    (window.clamp(FILE_BLOCK_BYTES, max) / FILE_BLOCK_BYTES) * FILE_BLOCK_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range() -> TimeRange {
        let at = |s| Timestamp::from_unix_secs(s).unwrap();
        TimeRange::new(at(1_700_000_000), at(1_700_003_600)).unwrap()
    }

    #[test]
    fn every_plan_quotes_its_words_and_names_its_reader() {
        let unit = SourceSpec::Unit {
            unit: "nginx.service".into(),
        };
        let plan = search_plan(&unit, range(), 20_000, 1 << 20, None).unwrap();
        assert!(plan.script.ends_with(
            "exec journalctl --no-pager --quiet --output=json \
             --output-fields=MESSAGE,PRIORITY,_SYSTEMD_UNIT,SYSLOG_IDENTIFIER,\
             CONTAINER_NAME,_HOSTNAME --since=@1700000000 --until=@1700003600 \
             --lines=20000 --unit=nginx.service\n"
        ));
        let file = SourceSpec::File {
            path: "/var/log/it's here.log".into(),
        };
        let plan = search_plan(&file, range(), 10, 1 << 20, None).unwrap();
        assert_eq!(plan.args, ["window", "/var/log/it's here.log", "1048576"]);
        assert_eq!(plan.script, READ_SCRIPT);
        let resume = Resume::BeforeOffset { offset: 5000 };
        let plan = search_plan(&file, range(), 10, 4096, Some(&resume)).unwrap();
        assert!(plan
            .script
            .ends_with("exec dd 'if=/var/log/it'\\''s here.log' bs=4096 skip=0 count=2\n"));
        assert_eq!(
            (plan.file_start, plan.discard, plan.file_end),
            (904, 904, Some(5000))
        );
        let follow = follow_plan(&file, range().start, None).unwrap();
        assert!(follow
            .script
            .ends_with("exec tail -n 0 -F '/var/log/it'\\''s here.log'\n"));
        assert_eq!(follow.comm, "tail");
    }

    #[test]
    fn a_hostile_unit_container_or_path_gets_no_plan() {
        let bad = [
            SourceSpec::Unit {
                unit: "x;reboot.service".into(),
            },
            SourceSpec::Docker {
                container: "-v".into(),
            },
            SourceSpec::File {
                path: "relative.log".into(),
            },
            SourceSpec::File {
                path: "/var/log/a\nb".into(),
            },
        ];
        for spec in &bad {
            assert!(
                search_plan(spec, range(), 10, 4096, None).is_err(),
                "{spec:?}"
            );
            assert!(follow_plan(spec, range().start, None).is_err(), "{spec:?}");
        }
    }
}
