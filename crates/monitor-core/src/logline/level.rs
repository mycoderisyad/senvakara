//! Normalised log levels and level detection from message text.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// How many leading words of a message may name its level. Levels sit at
/// the head of a line (`ERROR app: ...`, `host sshd[1]: error: ...`); a word
/// further on is more likely prose ("no error found").
const HEAD_WORDS: usize = 5;

/// Keys that hold the level in JSON and logfmt lines.
const LEVEL_KEYS: [&str; 4] = ["level", "severity", "lvl", "log.level"];

/// Normalised level. Ordered from least to most severe, except
/// [`Level::Unknown`], which has no place in the order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warning,
    Error,
    Fatal,
    #[default]
    Unknown,
}

impl Level {
    pub const ALL: [Level; 7] = [
        Level::Trace,
        Level::Debug,
        Level::Info,
        Level::Warning,
        Level::Error,
        Level::Fatal,
        Level::Unknown,
    ];

    /// The name used in the filter language and the UI.
    pub fn name(self) -> &'static str {
        match self {
            Level::Trace => "trace",
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warning => "warning",
            Level::Error => "error",
            Level::Fatal => "fatal",
            Level::Unknown => "unknown",
        }
    }

    /// Position in [`Level::ALL`], for per-level arrays.
    pub fn index(self) -> usize {
        self as usize
    }

    /// Severity rank, `None` for [`Level::Unknown`].
    pub fn rank(self) -> Option<u8> {
        (self != Level::Unknown).then_some(self as u8)
    }

    /// Reads a level name, ignoring ASCII case. Accepts the names of
    /// [`Level::name`] and the common spellings of logging libraries and
    /// syslog: `warn`, `err`, `dbg`, `notice`, `crit`, `critical`, `emerg`,
    /// `panic`. `alert` is left out because it is a common word.
    pub fn from_name(name: &str) -> Option<Level> {
        const NAMES: [(&str, Level); 15] = [
            ("trace", Level::Trace),
            ("debug", Level::Debug),
            ("dbg", Level::Debug),
            ("info", Level::Info),
            ("notice", Level::Info),
            ("warn", Level::Warning),
            ("warning", Level::Warning),
            ("err", Level::Error),
            ("error", Level::Error),
            ("fatal", Level::Fatal),
            ("crit", Level::Fatal),
            ("critical", Level::Fatal),
            ("emerg", Level::Fatal),
            ("panic", Level::Fatal),
            ("unknown", Level::Unknown),
        ];
        NAMES
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, level)| *level)
    }

    /// Level of a syslog priority (`PRIORITY` in journald), 0 to 7.
    pub fn from_priority(priority: u8) -> Level {
        match priority {
            0..=2 => Level::Fatal,
            3 => Level::Error,
            4 => Level::Warning,
            5 | 6 => Level::Info,
            7 => Level::Debug,
            _ => Level::Unknown,
        }
    }
}

/// Finds the level a message names, or `None`. In order:
///
/// 1. A JSON object with a `level`, `severity`, `lvl` or `log.level` key
///    (any case), as text or as a pino/bunyan number (10 to 60).
/// 2. logfmt: a word `level=...` (or one of the other keys), the value
///    maybe quoted.
/// 3. One of the first five words, bare or wrapped in `[]`, `()`, `<>` or
///    followed by `:`: `ERROR`, `[warn]`, `WARN:`, `info`. Whole words
///    only: `errors` and `information` name no level.
pub fn detect_level(message: &str) -> Option<Level> {
    let trimmed = message.trim_start();
    if trimmed.starts_with('{') {
        if let Ok(object) = serde_json::from_str::<Map<String, Value>>(trimmed) {
            return json_level(&object);
        }
    }
    logfmt_level(trimmed).or_else(|| head_level(trimmed))
}

fn json_level(object: &Map<String, Value>) -> Option<Level> {
    let value = object
        .iter()
        .find(|(key, _)| LEVEL_KEYS.iter().any(|k| k.eq_ignore_ascii_case(key)))
        .map(|(_, value)| value)?;
    match value {
        Value::String(name) => Level::from_name(name.trim()),
        Value::Number(number) => match number.as_u64()? {
            10 => Some(Level::Trace),
            20 => Some(Level::Debug),
            30 => Some(Level::Info),
            40 => Some(Level::Warning),
            50 => Some(Level::Error),
            60 => Some(Level::Fatal),
            _ => None,
        },
        _ => None,
    }
}

fn logfmt_level(message: &str) -> Option<Level> {
    message.split_ascii_whitespace().find_map(|word| {
        let (key, value) = word.split_once('=')?;
        if !LEVEL_KEYS.iter().any(|k| k.eq_ignore_ascii_case(key)) {
            return None;
        }
        Level::from_name(value.trim_matches('"'))
    })
}

fn head_level(message: &str) -> Option<Level> {
    message
        .split_ascii_whitespace()
        .take(HEAD_WORDS)
        .find_map(|word| {
            let word = word.trim_end_matches(':');
            let word = word
                .strip_prefix('[')
                .and_then(|w| w.strip_suffix(']'))
                .or_else(|| word.strip_prefix('(').and_then(|w| w.strip_suffix(')')))
                .or_else(|| word.strip_prefix('<').and_then(|w| w.strip_suffix('>')))
                .unwrap_or(word);
            Level::from_name(word).filter(|level| *level != Level::Unknown)
        })
}
