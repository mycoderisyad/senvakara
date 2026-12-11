//! Apps, components, signals and series (MON-IMPL-10, ADR-043).
//!
//! An [`App`] is a named group of [`Component`]s; a component has a
//! [`ComponentKind`] and is filled by one or more [`Source`]s (MONITORING.md
//! §4). A measured value belongs to a series, named by a [`SeriesKey`] whose
//! text form is stable and safe to use as a plain key in a store.
//!
//! Plain data: no I/O and no clock. A time is always an argument.

mod component;
mod ids;
mod series;
mod signal;

pub use component::{App, Component, ComponentKind, ServiceKind, Source};
pub use ids::{AppId, ComponentId};
pub use series::{Sample, SeriesKey, Subject, MAX_SUBJECT_LEN};
pub use signal::{Signal, Unit};

/// A name that is not one of the fixed names of a model enum.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown name: {0}")]
pub struct UnknownName(pub String);

impl UnknownName {
    /// Keeps at most 64 characters of the offending text, so an error built
    /// from hostile input stays short.
    pub(crate) fn of(text: &str) -> Self {
        Self(text.chars().take(64).collect())
    }
}
