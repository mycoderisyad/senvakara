//! `/proc/uptime`: `7372.49 7151.82`, seconds up and seconds idle (summed
//! over CPUs).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Uptime {
    pub up_secs: f64,
    pub idle_secs: f64,
}

/// One line of exactly two non-negative finite numbers.
pub(super) fn line(line: &str) -> Option<Uptime> {
    let mut fields = line.split_whitespace();
    let (up, idle) = (fields.next()?, fields.next()?);
    if fields.next().is_some() {
        return None;
    }
    let seconds = |text: &str| {
        text.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
    };
    Some(Uptime {
        up_secs: seconds(up)?,
        idle_secs: seconds(idle)?,
    })
}

/// Parses `/proc/uptime`. `None` when its first line is not two numbers.
pub fn parse_uptime(text: &str) -> Option<Uptime> {
    line(text.lines().next()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_is_read_and_garbage_refused() {
        let up = parse_uptime("16158.24 31731.18\n").unwrap();
        assert_eq!(up.up_secs, 16158.24);
        for text in ["", "16158.24", "a b", "1 2 3", "inf 1", "NaN 1", "-5 1"] {
            assert_eq!(parse_uptime(text), None, "{text}");
        }
    }
}
