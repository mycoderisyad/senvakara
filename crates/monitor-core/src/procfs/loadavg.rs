//! `/proc/loadavg`: `0.00 0.01 0.05 3/190 20628`.

use serde::{Deserialize, Serialize};

/// Load averages over 1, 5 and 15 minutes, and the task counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct LoadAvg {
    pub one: f64,
    pub five: f64,
    pub fifteen: f64,
    /// Runnable tasks now.
    pub running: u64,
    /// Tasks that exist now.
    pub tasks: u64,
}

/// True when the line has the shape of `/proc/loadavg`: five fields, the
/// fourth `running/total`.
pub(super) fn looks_like(fields: &[&str]) -> bool {
    fields.len() == 5 && fields[3].contains('/')
}

fn average(text: &str) -> Option<f64> {
    text.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Parses the first line of `/proc/loadavg`. `None` when it is not one.
pub fn parse_loadavg(text: &str) -> Option<LoadAvg> {
    let fields: Vec<&str> = text.lines().next()?.split_whitespace().collect();
    if !looks_like(&fields) {
        return None;
    }
    let (running, tasks) = fields[3].split_once('/')?;
    Some(LoadAvg {
        one: average(fields[0])?,
        five: average(fields[1])?,
        fifteen: average(fields[2])?,
        running: running.parse().ok()?,
        tasks: tasks.parse().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loadavg_line_is_read() {
        let load = parse_loadavg("1.03 0.49 0.18 2/767 8500\n").unwrap();
        assert_eq!((load.one, load.five, load.fifteen), (1.03, 0.49, 0.18));
        assert_eq!((load.running, load.tasks), (2, 767));
    }

    #[test]
    fn a_truncated_or_odd_line_is_refused() {
        for text in [
            "",
            "1.03 0.49",
            "1.03 0.49 0.18 2 8500",
            "NaN 0 0 1/2 3",
            "-1 0 0 1/2 3",
        ] {
            assert_eq!(parse_loadavg(text), None, "{text}");
        }
    }
}
