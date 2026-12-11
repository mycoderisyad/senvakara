//! Units and fixed-point scales of stored series (MON-IMPL-35).
//!
//! The agent's store keeps every value as an `i64`. A series' values are
//! its measurement times a scale that depends only on the signal: percent
//! and load in hundredths, bytes, counts and seconds as they are. The
//! desktop reads the unit and the scale of every series from `series.list`
//! ([`super::SeriesEntry`]) and divides; [`series_unit`] is the one table
//! both sides use.
//!
//! Besides the signals of [`crate::model::Signal`], the agent writes a few
//! series it derives from logs and security snapshots ([`Derived`]). Their
//! names have the same `<subject>/<signal>` shape, with the subject
//! `source:<id>` for a log source the desktop configured, or `host`.

use serde::{Deserialize, Serialize};

use crate::model::{Signal, Unit};

/// The unit of a series and the factor its stored integers carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesUnit {
    pub unit: Unit,
    /// A stored value is the measurement times this.
    pub scale: u32,
}

/// The scale of a signal of the model: hundredths for percent and load,
/// whole units for bytes, rates, counts and seconds.
pub fn signal_scale(signal: Signal) -> u32 {
    match signal.unit() {
        Unit::Percent | Unit::Load => 100,
        Unit::Bytes | Unit::BytesPerSec | Unit::Count | Unit::Seconds => 1,
    }
}

/// A series the agent derives from logs or snapshots; not a signal of the
/// model (yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Derived {
    /// Lines of level error or fatal the agent counted in the sample
    /// interval that starts at the point's time (it commits every few
    /// seconds, so a line counts up to that much later than it was
    /// written). A 1 min point's sum (mean times count) is the count of
    /// that minute.
    LogErrors,
    /// Lines of level warning, as [`Derived::LogErrors`].
    LogWarnings,
    /// Requests of an access log, counted as [`Derived::LogErrors`].
    AccessRequests,
    /// 5xx responses per 100 requests logged in the five minutes before
    /// the point.
    AccessServerErrorPercent,
    /// The slowest response time logged in those five minutes.
    AccessSlowestMs,
    /// Failed SSH logins in the five minutes up to the point.
    FailedLogins5m,
    /// Packages with a pending security update.
    PendingSecurityUpdates,
}

/// Every derived series: its signal part, unit and scale. Stored names:
/// never rename one.
const DERIVED: [(Derived, &str, Unit, u32); 7] = [
    (Derived::LogErrors, "log.errors", Unit::Count, 1),
    (Derived::LogWarnings, "log.warnings", Unit::Count, 1),
    (Derived::AccessRequests, "access.requests", Unit::Count, 1),
    (
        Derived::AccessServerErrorPercent,
        crate::access::SIGNAL_SERVER_ERROR_PERCENT,
        Unit::Percent,
        100,
    ),
    // Seconds in thousandths: milliseconds.
    (
        Derived::AccessSlowestMs,
        "access.slowest_ms",
        Unit::Seconds,
        1000,
    ),
    (
        Derived::FailedLogins5m,
        crate::security::SIGNAL_FAILED_LOGINS_5M,
        Unit::Count,
        1,
    ),
    (
        Derived::PendingSecurityUpdates,
        "security.pending_updates",
        Unit::Count,
        1,
    ),
];

impl Derived {
    /// The signal part of the series name, such as `log.errors`.
    pub fn as_str(self) -> &'static str {
        DERIVED
            .iter()
            .find(|(derived, ..)| *derived == self)
            .map_or("", |(_, name, ..)| name)
    }

    pub fn parse(name: &str) -> Option<Self> {
        DERIVED
            .iter()
            .find(|(_, known, ..)| *known == name)
            .map(|(derived, ..)| *derived)
    }

    pub fn unit(self) -> SeriesUnit {
        DERIVED
            .iter()
            .find(|(derived, ..)| *derived == self)
            .map_or(
                SeriesUnit {
                    unit: Unit::Count,
                    scale: 1,
                },
                |(_, _, unit, scale)| SeriesUnit {
                    unit: *unit,
                    scale: *scale,
                },
            )
    }

    /// The full series name for a log source the desktop configured.
    pub fn of_source(self, source: &str) -> String {
        format!("source:{source}/{}", self.as_str())
    }

    /// The full series name for the whole host.
    pub fn of_host(self) -> String {
        format!("host/{}", self.as_str())
    }
}

/// The unit and scale of a stored series, from the signal after its last
/// `/`; `None` for a name neither the model nor [`Derived`] knows.
pub fn series_unit(name: &str) -> Option<SeriesUnit> {
    let (_, signal) = name.rsplit_once('/')?;
    if let Some(signal) = Signal::parse(signal) {
        return Some(SeriesUnit {
            unit: signal.unit(),
            scale: signal_scale(signal),
        });
    }
    Derived::parse(signal).map(Derived::unit)
}

/// A measurement as a stored integer, rounded to the nearest. `None` for
/// NaN and infinities; values beyond `i64` saturate.
pub fn to_fixed(value: f64, scale: u32) -> Option<i64> {
    if !value.is_finite() {
        return None;
    }
    // `as` saturates at the ends of `i64`.
    Some((value * f64::from(scale)).round() as i64)
}

/// A stored integer as the measurement.
pub fn from_fixed(value: i64, scale: u32) -> f64 {
    value as f64 / f64::from(scale.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_and_load_are_kept_in_hundredths_and_bytes_as_they_are() {
        let unit = |name| series_unit(name).unwrap();
        assert_eq!(unit("host/cpu.percent").scale, 100);
        assert_eq!(unit("host/load.1m").scale, 100);
        assert_eq!(unit("unit:ssh.service/memory.used").scale, 1);
        assert_eq!(unit("host/uptime").unit, Unit::Seconds);
        assert_eq!(unit("source:web/access.slowest_ms").scale, 1000);
        assert_eq!(
            unit("source:web/access.server_error_percent").unit,
            Unit::Percent
        );
        assert_eq!(series_unit("host/no.such"), None);
        assert_eq!(series_unit("no-slash"), None);
    }

    #[test]
    fn fixed_point_rounds_and_refuses_what_is_not_a_number() {
        assert_eq!(to_fixed(12.345, 100), Some(1235));
        assert_eq!(to_fixed(-0.004, 100), Some(0));
        assert_eq!(to_fixed(f64::NAN, 1), None);
        assert_eq!(to_fixed(f64::INFINITY, 1), None);
        assert_eq!(to_fixed(1e30, 100), Some(i64::MAX));
        assert_eq!(from_fixed(1235, 100), 12.35);
    }

    #[test]
    fn derived_names_round_trip_and_name_their_subject() {
        for (derived, ..) in DERIVED {
            assert_eq!(Derived::parse(derived.as_str()), Some(derived));
        }
        assert_eq!(Derived::LogErrors.of_source("web"), "source:web/log.errors");
        assert_eq!(
            Derived::FailedLogins5m.of_host(),
            "host/security.ssh_failed_logins_5m"
        );
    }
}
