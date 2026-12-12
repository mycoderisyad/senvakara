//! Muting one subject of an inbox entry (ADR-048, ADR-053): the component or the host a rule
//! fires on, without silencing the rule for the others. The backend keeps the mute with the
//! rule's state of that subject and forwards it to the host's agent when the agent judges the
//! rule. It does not say which subjects are muted now, so the tab offers both actions.

use std::rc::Rc;

use senvakara_app::monitoring::InboxView;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{App, Monitoring};

use super::super::now_ms;
use super::super::wording::{plain, NAME_CAP};
use super::rules::mute_until;
use super::subject_name;

/// The subject at `index` of the list the tab shows for `entry`: every subject that took part.
pub(super) fn subject_at(entry: &InboxView, index: i32) -> Option<&str> {
    let index = usize::try_from(index).ok()?;
    entry.subjects.get(index).map(String::as_str)
}

/// The names of the list, in the order of [`subject_at`].
pub(super) fn subject_list(entry: &InboxView, name_of: &dyn Fn(&str) -> String) -> Vec<String> {
    entry
        .subjects
        .iter()
        .map(|subject| plain(&name_of(subject), NAME_CAP))
        .collect()
}

impl App {
    /// Fill the subject list of the open entry; empty when no entry is open.
    pub(super) fn monitoring_alert_subjects_publish(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let alerts = &self.mon.alerts;
        let names = self.monitoring_subject_names();
        let name_of = |id: &str| subject_name(&names, id);
        let open = alerts.open_entry.borrow();
        let list: Vec<SharedString> = alerts
            .inbox
            .borrow()
            .iter()
            .find(|entry| Some(&entry.id) == open.as_ref())
            .map(|entry| subject_list(entry, &name_of))
            .unwrap_or_default()
            .into_iter()
            .map(SharedString::from)
            .collect();
        ui.global::<Monitoring>()
            .set_alert_subjects(ModelRc::new(VecModel::from(list)));
    }

    /// Mute the subject at `index` of entry `id` for the picked duration, or unmute it with
    /// `None`.
    pub(in crate::monitoring) fn monitoring_alert_subject_mute(
        self: &Rc<Self>,
        id: &str,
        index: i32,
        choice: Option<i32>,
    ) {
        let found = self
            .mon
            .alerts
            .inbox
            .borrow()
            .iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| {
                subject_at(entry, index).map(|subject| (entry.rule_id.clone(), subject.to_string()))
            });
        let Some((rule_id, subject)) = found else {
            return;
        };
        let until = choice.map(|choice| mute_until(now_ms(), choice));
        self.monitoring_alerts_act(move |backend| {
            backend.monitoring_mute_subject(rule_id, subject, until)
        });
    }
}

#[cfg(test)]
mod tests {
    use senvakara_app::monitoring::Severity;

    use super::*;

    fn entry(subjects: &[&str]) -> InboxView {
        InboxView {
            id: "e1".into(),
            app_id: "a1".into(),
            rule_id: "r1".into(),
            rule_name: "CPU high".into(),
            severity: Severity::Warning,
            open: true,
            first_ms: 0,
            last_ms: 0,
            fired: 1,
            no_data: 0,
            firing: Vec::new(),
            subjects: subjects.iter().map(|subject| subject.to_string()).collect(),
            acknowledged: false,
            muted_until_ms: None,
            seen: true,
            target: None,
        }
    }

    #[test]
    fn a_subject_is_found_by_its_place_in_the_list_and_not_outside_it() {
        let entry = entry(&["c1", "host:h1"]);
        assert_eq!(subject_at(&entry, 0), Some("c1"));
        assert_eq!(subject_at(&entry, 1), Some("host:h1"));
        assert_eq!(subject_at(&entry, 2), None);
        assert_eq!(subject_at(&entry, -1), None);
    }

    #[test]
    fn the_list_names_every_subject_in_order_and_keeps_an_unknown_id() {
        let entry = entry(&["c1", "gone"]);
        let name_of = |id: &str| {
            if id == "c1" {
                "web".to_string()
            } else {
                id.to_string()
            }
        };
        assert_eq!(subject_list(&entry, &name_of), ["web", "gone"]);
        assert!(subject_list(&self::entry(&[]), &name_of).is_empty());
    }
}
