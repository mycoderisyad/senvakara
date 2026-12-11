//! The Monitoring section (plan phase 13, `docs/MONITORING.md`): what the user sees of the
//! health of an app and of the machines it runs on.
//!
//! Each part of the section is a child module. So far there is one: `chart`, the component the
//! Metrics, Overview and Alerts tabs draw their numbers with (MON-IMPL-16).

// Nothing puts a chart on a screen yet, so the binary uses none of this module and none of its
// re-exports; the tests do. Remove both allows with the Monitoring screen (MON-IMPL-15) or the
// Metrics tab (MON-IMPL-21), whichever lands first.
#[allow(dead_code, unused_imports)]
pub(crate) mod chart;
