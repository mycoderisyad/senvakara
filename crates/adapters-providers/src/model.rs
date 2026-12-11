//! Our own types for what the providers report, shared by every adapter so
//! the screens treat a Vercel deployment and a Cloudflare one alike. None
//! is a copy of a provider's JSON.

/// What a token check found, for the Connections screen before it saves
/// the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenCheck {
    /// Who or what the token belongs to, as the provider names it.
    pub owner: String,
    /// When the token expires, in milliseconds since 1970, if the provider
    /// says.
    pub expires_at_ms: Option<i64>,
    /// The permissions the app needs that the provider refused, named as
    /// the provider's token page names them. Empty when nothing was
    /// refused, which is not proof that every later call will pass.
    pub missing: Vec<String>,
}

/// A list read up to this crate's page limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed<T> {
    pub items: Vec<T>,
    /// The provider has more than was read.
    pub more: bool,
}

/// How serious a log line is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warning,
    Error,
    Fatal,
    /// A level word this crate does not know; holds it.
    Other(String),
}

impl Level {
    /// Reads the usual level words of the providers, case ignored.
    pub(crate) fn from_word(word: &str) -> Level {
        match word.trim().to_ascii_lowercase().as_str() {
            "trace" | "debug" => Level::Debug,
            "info" | "log" | "notice" | "default" => Level::Info,
            "warn" | "warning" => Level::Warning,
            "error" | "err" => Level::Error,
            "fatal" | "critical" | "panic" => Level::Fatal,
            other => Level::Other(crate::text::one_line(other)),
        }
    }
}

/// One log line from a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Milliseconds since 1970.
    pub time_ms: Option<i64>,
    pub level: Level,
    /// The message, control characters removed, at most 2,000 characters.
    pub message: String,
    /// Where the line came from (build step, function, log source).
    pub source: Option<String>,
    /// The request path, for a request log.
    pub path: Option<String>,
    /// The response status, for a request log.
    pub status: Option<u16>,
}

/// Where a deployment stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeployState {
    Queued,
    Building,
    Ready,
    Failed,
    Canceled,
    Skipped,
    /// A state this crate does not know; holds the provider's word.
    Other(String),
}

/// A deployment of a project or a Worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployment {
    pub id: String,
    pub state: DeployState,
    /// `production`, `preview` or the provider's word, when given.
    pub environment: Option<String>,
    /// The deployment's own address, https only.
    pub url: Option<String>,
    /// Milliseconds since 1970.
    pub created_ms: Option<i64>,
    pub branch: Option<String>,
    pub commit: Option<String>,
    /// The commit or deploy message, or the provider's error message.
    pub message: Option<String>,
}

/// A time window, in milliseconds since 1970: `from` before `to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    from_ms: i64,
    to_ms: i64,
}

impl Window {
    /// Fails with [`Error::Invalid`](crate::Error::Invalid) unless
    /// `from_ms` is before `to_ms` and both are after 1970.
    pub fn new(from_ms: i64, to_ms: i64) -> Result<Window, crate::Error> {
        if from_ms < 0 || from_ms >= to_ms {
            return Err(crate::Error::Invalid(
                "The time window must start before it ends.".into(),
            ));
        }
        Ok(Window { from_ms, to_ms })
    }

    pub fn from_ms(self) -> i64 {
        self.from_ms
    }

    pub fn to_ms(self) -> i64 {
        self.to_ms
    }

    /// Fails with [`Error::Invalid`](crate::Error::Invalid) when the window
    /// is longer than `max_ms`, naming the limit in `what`.
    pub(crate) fn at_most(self, max_ms: i64, what: &str) -> Result<Window, crate::Error> {
        if self.to_ms - self.from_ms > max_ms {
            return Err(crate::Error::Invalid(format!(
                "The time window is too long: {what}."
            )));
        }
        Ok(self)
    }
}

/// Longest log message kept, in characters.
pub(crate) const LOG_MESSAGE_MAX: usize = 2000;

/// An address the app may show as a link: `https://` and no whitespace
/// or control characters; anything else is dropped.
pub(crate) fn https_url(text: &str) -> Option<String> {
    (text.starts_with("https://")
        && text.len() <= 2048
        && !text.chars().any(|c| c.is_control() || c.is_whitespace()))
    .then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_words_of_every_provider_are_read() {
        assert_eq!(Level::from_word("WARNING"), Level::Warning);
        assert_eq!(Level::from_word("log"), Level::Info);
        assert_eq!(Level::from_word("fatal"), Level::Fatal);
        assert_eq!(Level::from_word("odd\n"), Level::Other("odd".into()));
    }

    #[test]
    fn only_plain_https_addresses_are_kept() {
        assert!(https_url("https://a.example/x").is_some());
        for bad in [
            "http://a.example",
            "javascript:x",
            "https://a b",
            "https://a\n",
        ] {
            assert_eq!(https_url(bad), None, "{bad}");
        }
    }
}
