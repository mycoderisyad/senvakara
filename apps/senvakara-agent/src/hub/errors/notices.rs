//! The throttle of `hub.issue.new` notices. Anyone holding a public DSN
//! key can open a new issue with every event, and each notice is an entry
//! in the agent's event log, which keeps 10,000 entries shared with the
//! incidents and the agent's own alerts. A project sends at most
//! [`NOTICES_PER_WINDOW`] notices per [`NOTICE_WINDOW_MS`], then one
//! `hub.issue.throttled`; the next notice sent says how many were held
//! back. The newest issue still reaches the desktop through
//! `hub.signals`, which reads the store.

use std::collections::HashMap;

/// New-issue notices sent per project and window.
pub(crate) const NOTICES_PER_WINDOW: u32 = 10;
/// The window of [`NOTICES_PER_WINDOW`].
pub(crate) const NOTICE_WINDOW_MS: i64 = 10 * 60_000;

/// What to do with one project's new-issue notice.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pass {
    /// Send it, with the count of notices held back since the last one.
    Send { held: u64 },
    /// Hold it back and say once that the project is throttled until
    /// `until_ms`.
    Throttle { until_ms: i64 },
    /// Hold it back.
    Hold,
}

/// One project's window.
struct Window {
    start_ms: i64,
    /// Notices passed in the window, one past the limit once throttled.
    passed: u32,
    /// Notices held back since the last one sent.
    held: u64,
}

/// The windows of the projects that sent a notice, one entry each (a hub
/// keeps a bounded number of projects).
#[derive(Default)]
pub(crate) struct NoticeGate {
    projects: HashMap<i64, Window>,
}

impl NoticeGate {
    pub(crate) fn admit(&mut self, project_id: i64, now_ms: i64) -> Pass {
        let window = self.projects.entry(project_id).or_insert(Window {
            start_ms: now_ms,
            passed: 0,
            held: 0,
        });
        // A clock set back also starts a new window.
        if now_ms < window.start_ms || now_ms - window.start_ms >= NOTICE_WINDOW_MS {
            window.start_ms = now_ms;
            window.passed = 0;
        }
        if window.passed < NOTICES_PER_WINDOW {
            window.passed += 1;
            return Pass::Send {
                held: std::mem::take(&mut window.held),
            };
        }
        window.held += 1;
        if window.passed == NOTICES_PER_WINDOW {
            window.passed += 1;
            return Pass::Throttle {
                until_ms: window.start_ms + NOTICE_WINDOW_MS,
            };
        }
        Pass::Hold
    }

    /// Forgets a deleted project.
    pub(crate) fn forget(&mut self, project_id: i64) {
        self.projects.remove(&project_id);
    }
}

#[cfg(test)]
mod tests;
