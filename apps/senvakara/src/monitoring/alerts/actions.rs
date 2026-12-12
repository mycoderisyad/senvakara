//! What the user does on the Alerts tab: acknowledge and mute an entry, jump to its cause,
//! and switch, edit, mute, remove, reset and restore a rule. Every action runs off the UI
//! thread and is followed by a fresh read of the tab and of the badges.

use std::rc::Rc;
use std::sync::Arc;

use senvakara_app::monitoring::{ComponentRecord, JumpTarget, RuleEdit};
use senvakara_app::CoreError;
use slint::ComponentHandle;

use crate::confirm::{Pending, Question};
use crate::inventory::friendly;
use crate::{App, Monitoring};

use super::super::tabs::{available, Tab};
use super::super::wording::{plain, NAME_CAP};
use super::super::{now_ms, Page};
use super::jump::{no_tab, plan};
use super::rules::{edit_of, mute_until, remove_body};

impl App {
    /// Run one change of the inbox or the rules, then read the tab and the badges again. A
    /// failure is said above the list.
    pub(super) fn monitoring_alerts_act(
        self: &Rc<Self>,
        work: impl FnOnce(&Arc<senvakara_app::App>) -> Result<(), CoreError> + Send + 'static,
    ) {
        self.monitoring_alerts_say("");
        let backend = self.backend.clone();
        self.run(async move { work(&backend) }, |app, result| {
            if let (Err(error), Some(ui)) = (result, app.ui.upgrade()) {
                ui.global::<Monitoring>()
                    .set_alert_status(friendly(&error).into());
            }
            app.monitoring_alerts_load();
            app.monitoring_badges_refresh();
        });
    }

    pub(in crate::monitoring) fn monitoring_alert_acknowledge(self: &Rc<Self>, id: &str) {
        let id = id.to_string();
        self.monitoring_alerts_act(move |backend| backend.monitoring_acknowledge(id));
    }

    /// Mute an entry for the picked duration, or unmute it with `None`.
    pub(in crate::monitoring) fn monitoring_alert_mute(
        self: &Rc<Self>,
        id: &str,
        choice: Option<i32>,
    ) {
        let id = id.to_string();
        let until = choice.map(|choice| mute_until(now_ms(), choice));
        self.monitoring_alerts_act(move |backend| backend.monitoring_mute_entry(id, until));
    }

    /// Check the provider rules now; host rules are checked with every read of a host.
    pub(in crate::monitoring) fn monitoring_alerts_check(self: &Rc<Self>) {
        let alerts = &self.mon.alerts;
        if alerts.entered.borrow().is_none() || alerts.checking.replace(true) {
            return;
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>().set_alert_checking(true);
        }
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_poll_alerts().await },
            |app, result| {
                app.mon.alerts.checking.set(false);
                if let Some(ui) = app.ui.upgrade() {
                    let view = ui.global::<Monitoring>();
                    view.set_alert_checking(false);
                    if let Err(error) = result {
                        view.set_alert_status(friendly(&error).into());
                    }
                }
                app.monitoring_alerts_load();
                app.monitoring_badges_refresh();
            },
        );
    }

    /// Open what the entry points at: the tab that shows its cause, at its component and its
    /// time where the tab has them.
    pub(in crate::monitoring) fn monitoring_alert_jump(self: &Rc<Self>, id: &str) {
        let alerts = &self.mon.alerts;
        let target = alerts
            .inbox
            .borrow()
            .iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| entry.target.clone());
        let (Some(target), Some(app_id)) = (target, alerts.entered.borrow().clone()) else {
            return;
        };
        if let Err(why) = self.monitoring_jump_to(&app_id, &target) {
            self.monitoring_alerts_say(&why);
        }
    }

    /// Open the tab that shows the cause `target` names, in the open app `app_id`. The
    /// sentence of the error says why it cannot be opened. Also the path of a click on a
    /// desktop notification (`landing`).
    pub(in crate::monitoring) fn monitoring_jump_to(
        self: &Rc<Self>,
        app_id: &str,
        target: &JumpTarget,
    ) -> Result<(), String> {
        let plan = plan(target);
        let has_tab = {
            let components = self.mon.components.borrow();
            let own: Vec<&ComponentRecord> = components
                .iter()
                .filter(|component| component.app_id == app_id)
                .collect();
            available(&own).contains(&plan.tab)
        };
        if !has_tab {
            return Err(no_tab(plan.tab));
        }
        if let Some(component) = &plan.component {
            match plan.tab {
                Tab::Metrics => self.monitoring_metric_show(component),
                Tab::Deploys => self.monitoring_deploys_show(component),
                Tab::Errors => self.monitoring_errors_show(component, plan.issue.as_deref()),
                _ => {}
            }
        }
        self.mon.tab.set(plan.tab);
        self.monitoring_publish();
        if let Some((from_ms, to_ms)) = plan.range {
            self.monitoring_with_charts(|charts| charts.absolute_ms(from_ms, to_ms));
        }
        Ok(())
    }

    /// Open an app at its Alerts tab: a click on the count of its open alerts.
    pub(in crate::monitoring) fn monitoring_open_alerts(self: &Rc<Self>, id: &str) {
        self.monitoring_open_app(id);
        if *self.mon.page.borrow() == Page::App(id.to_string()) {
            self.mon.tab.set(Tab::Alerts);
            self.monitoring_publish();
        }
    }

    pub(in crate::monitoring) fn monitoring_rule_enable(self: &Rc<Self>, id: &str, on: bool) {
        let id = id.to_string();
        let edit = RuleEdit {
            enabled: Some(on),
            ..RuleEdit::default()
        };
        self.monitoring_alerts_act(move |backend| {
            backend.monitoring_edit_rule(id, edit).map(|_| ())
        });
    }

    /// Save the editor of a rule. A field that cannot be read says why beside it and nothing
    /// is saved.
    pub(in crate::monitoring) fn monitoring_rule_save(
        self: &Rc<Self>,
        id: &str,
        threshold: &str,
        hold: &str,
    ) {
        let alerts = &self.mon.alerts;
        let checked = alerts
            .rules
            .borrow()
            .iter()
            .find(|rule| rule.rule.id.as_str() == id)
            .map(|rule| edit_of(rule, threshold, hold));
        let Some(checked) = checked else { return };
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let edit = match checked {
            Ok(edit) => edit,
            Err(problem) => {
                view.set_rule_problem(problem.into());
                return;
            }
        };
        view.set_rule_problem("".into());
        view.set_rule_open("".into());
        alerts.open_rule.borrow_mut().take();
        if edit == RuleEdit::default() {
            return;
        }
        let id = id.to_string();
        self.monitoring_alerts_act(move |backend| {
            backend.monitoring_edit_rule(id, edit).map(|_| ())
        });
    }

    /// Mute a whole rule for the picked duration, or unmute it with `None`.
    pub(in crate::monitoring) fn monitoring_rule_mute(
        self: &Rc<Self>,
        id: &str,
        choice: Option<i32>,
    ) {
        let id = id.to_string();
        let until = choice.map(|choice| mute_until(now_ms(), choice));
        self.monitoring_alerts_act(move |backend| {
            backend.monitoring_mute_rule(id, until).map(|_| ())
        });
    }

    /// Put a default rule back as it came: an edited one is reset, a removed one restored.
    pub(in crate::monitoring) fn monitoring_rule_reset(self: &Rc<Self>, id: &str) {
        let Some(app_id) = self.mon.alerts.entered.borrow().clone() else {
            return;
        };
        let id = id.to_string();
        self.monitoring_alerts_act(move |backend| {
            backend.monitoring_reset_rule(app_id, id).map(|_| ())
        });
    }

    /// Ask before a rule is removed.
    pub(in crate::monitoring) fn monitoring_rule_remove(self: &Rc<Self>, id: &str) {
        let found = self
            .mon
            .alerts
            .rules
            .borrow()
            .iter()
            .find(|rule| rule.rule.id.as_str() == id)
            .map(|rule| (plain(&rule.rule.name, NAME_CAP), rule.default_key.is_some()));
        let Some((name, is_default)) = found else {
            return;
        };
        self.ask(
            Question {
                title: format!("Remove the rule {name}?"),
                body: remove_body(is_default),
                confirm: "Remove rule".to_string(),
                danger: true,
            },
            Pending::RemoveMonitoringRule(id.to_string()),
        );
    }

    pub(crate) fn monitoring_rule_remove_confirmed(self: &Rc<Self>, id: String) {
        self.monitoring_alerts_act(move |backend| backend.monitoring_remove_rule(id));
    }
}
