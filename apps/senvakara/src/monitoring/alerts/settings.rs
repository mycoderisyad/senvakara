//! The settings of alerts, for every app (MON-IMPL-31 to MON-IMPL-33): keep running in the
//! tray, generic text in notifications, how often and for which apps the background mode
//! reads, and what that mode does now, with the hosts it left out and why.
//!
//! They are read when the view opens and after every change, off the UI thread; never on a
//! timer. A change is stored by the backend, which also restarts its background mode.

use std::collections::HashMap;
use std::rc::Rc;

use senvakara_app::monitoring::{AlertSettings, BackgroundView};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::inventory::friendly;
use crate::{App, MonBackgroundApp, MonMarkedHost, Monitoring};

use super::super::wording::{plain, NAME_CAP};
use super::rules::{duration_field, duration_text, parse_duration};

/// The shortest time between two background reads the backend accepts.
const SHORTEST_SECS: u64 = 30;
const LONGEST_SECS: u64 = 86_400;

struct Loaded {
    settings: AlertSettings,
    background: BackgroundView,
}

fn read(backend: &senvakara_app::App) -> Result<Loaded, CoreError> {
    Ok(Loaded {
        settings: backend.monitoring_alert_settings()?,
        background: backend.monitoring_background()?,
    })
}

/// The seconds of what was typed for the background interval, or what to type instead.
pub(super) fn interval_secs(text: &str) -> Result<u32, String> {
    let secs = parse_duration(text)?;
    if !(SHORTEST_SECS..=LONGEST_SECS).contains(&secs) {
        return Err(format!(
            "Between {} and {}. Hosts are not read more often in the background.",
            duration_text(SHORTEST_SECS),
            duration_text(LONGEST_SECS)
        ));
    }
    Ok(secs as u32)
}

/// What the background mode does now, in one sentence.
pub(super) fn background_text(keep_in_tray: bool, background: &BackgroundView) -> String {
    let apps = match background.apps.len() {
        1 => "1 app".to_string(),
        count => format!("{count} apps"),
    };
    let every = duration_text(background.interval_secs);
    if !keep_in_tray {
        "Off. Nothing is read while the window is closed, because closing it ends Senvakara. \
         Turn on \"Keep running in the tray\" first."
            .to_string()
    } else if background.apps.is_empty() {
        "Off. No app is switched on below, so nothing is read while the window is hidden."
            .to_string()
    } else if background.running {
        format!("Running: {apps} read every {every}.")
    } else {
        format!(
            "Waiting. It starts when the window is closed to the tray: {apps}, read every \
             {every}."
        )
    }
}

impl App {
    /// Read the settings and the state of the background mode again, off the UI thread.
    pub(in crate::monitoring) fn monitoring_alert_settings_load(self: &Rc<Self>) {
        self.monitoring_alert_settings_read(String::new());
    }

    /// Read them again; `status` is what stays said above them (why a change failed).
    fn monitoring_alert_settings_read(self: &Rc<Self>, status: String) {
        let alerts = &self.mon.alerts;
        let request = alerts.settings_request.get() + 1;
        alerts.settings_request.set(request);
        let backend = self.backend.clone();
        self.run(async move { read(&backend) }, move |app, loaded| {
            app.monitoring_alert_settings_loaded(request, loaded, status)
        });
    }

    fn monitoring_alert_settings_loaded(
        self: &Rc<Self>,
        request: u64,
        loaded: Result<Loaded, CoreError>,
        status: String,
    ) {
        let alerts = &self.mon.alerts;
        if request != alerts.settings_request.get() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let loaded = match loaded {
            Ok(loaded) => loaded,
            Err(error) => {
                view.set_alert_settings_status(friendly(&error).into());
                return;
            }
        };
        view.set_alert_settings_status(status.into());
        let settings = &loaded.settings;
        view.set_alert_keep_in_tray(settings.keep_in_tray);
        view.set_alert_generic_text(settings.generic_text);
        view.set_alert_interval(duration_field(u64::from(settings.background_secs)).into());
        view.set_alert_interval_problem("".into());
        view.set_alert_background_state(
            background_text(settings.keep_in_tray, &loaded.background).into(),
        );
        let apps: Vec<MonBackgroundApp> = self
            .mon
            .apps
            .borrow()
            .iter()
            .map(|app| MonBackgroundApp {
                id: app.app.id.as_str().into(),
                name: plain(&app.app.name, NAME_CAP).into(),
                on: settings.background_apps.contains(&app.app.id),
            })
            .collect();
        view.set_alert_background_apps(ModelRc::new(VecModel::from(apps)));
        let names: HashMap<String, String> = self
            .mon
            .hosts
            .borrow()
            .iter()
            .map(|host| (host.host_id.clone(), host.name.clone()))
            .collect();
        let marked: Vec<MonMarkedHost> = loaded
            .background
            .marked
            .iter()
            .map(|host| MonMarkedHost {
                name: plain(names.get(&host.host_id).unwrap_or(&host.host_id), NAME_CAP).into(),
                reason: plain(&host.reason, 200).into(),
            })
            .collect();
        view.set_alert_marked_hosts(ModelRc::new(VecModel::from(marked)));
        // The tray icon follows the setting, also when another change read it.
        self.tray_keep_changed(settings.keep_in_tray);
        *alerts.settings.borrow_mut() = Some(loaded.settings);
    }

    /// Store the settings with one change, then read them again. Nothing is stored before the
    /// first read has arrived: the other values would be made up.
    fn monitoring_alert_settings_change(self: &Rc<Self>, change: impl FnOnce(&mut AlertSettings)) {
        let Some(mut settings) = self.mon.alerts.settings.borrow().clone() else {
            return;
        };
        change(&mut settings);
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_set_alert_settings(settings) },
            |app, stored| app.monitoring_alert_settings_stored(stored.map(|_| ())),
        );
    }

    /// A change was stored, or was not: either way the boxes show what is stored now.
    fn monitoring_alert_settings_stored(self: &Rc<Self>, stored: Result<(), CoreError>) {
        let status = stored
            .err()
            .map(|error| friendly(&error))
            .unwrap_or_default();
        self.monitoring_alert_settings_read(status);
    }

    pub(in crate::monitoring) fn monitoring_alert_keep(self: &Rc<Self>, on: bool) {
        self.monitoring_alert_settings_change(|settings| settings.keep_in_tray = on);
    }

    pub(in crate::monitoring) fn monitoring_alert_generic(self: &Rc<Self>, on: bool) {
        self.monitoring_alert_settings_change(|settings| settings.generic_text = on);
    }

    /// Save the background interval. Text that is no time, or one that is too short, says
    /// why beside the field and nothing is stored.
    pub(in crate::monitoring) fn monitoring_alert_interval_save(self: &Rc<Self>, text: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        match interval_secs(text) {
            Ok(secs) => {
                view.set_alert_interval_problem("".into());
                self.monitoring_alert_settings_change(|settings| settings.background_secs = secs);
            }
            Err(problem) => view.set_alert_interval_problem(problem.into()),
        }
    }

    /// Switch the background reading of one app on or off.
    pub(in crate::monitoring) fn monitoring_alert_app_background(
        self: &Rc<Self>,
        app_id: &str,
        on: bool,
    ) {
        let app_id = app_id.to_string();
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_set_app_background(app_id, on) },
            |app, stored| app.monitoring_alert_settings_stored(stored),
        );
    }
}

#[cfg(test)]
mod tests {
    use senvakara_app::monitoring::MarkedHost;

    use super::*;

    fn background(running: bool, apps: &[&str]) -> BackgroundView {
        BackgroundView {
            running,
            interval_secs: 60,
            apps: apps.iter().map(|app| app.to_string()).collect(),
            marked: vec![MarkedHost {
                host_id: "h1".into(),
                reason: "The host key is not trusted yet.".into(),
            }],
        }
    }

    #[test]
    fn the_background_interval_is_at_least_thirty_seconds_and_at_most_a_day() {
        assert_eq!(interval_secs("30"), Ok(30));
        assert_eq!(interval_secs("5m"), Ok(300));
        assert_eq!(interval_secs("1d"), Ok(86_400));
        assert!(interval_secs("29")
            .unwrap_err()
            .starts_with("Between 30 s and 1 d"));
        assert!(interval_secs("0").is_err());
        assert!(interval_secs("2d").is_err());
    }

    #[test]
    fn an_interval_that_is_no_time_says_how_to_write_one() {
        for text in ["", "soon", "-60", "1.5m"] {
            assert!(interval_secs(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn the_background_state_says_why_it_is_off_or_what_it_reads() {
        assert!(background_text(false, &background(false, &["a1"])).starts_with("Off."));
        assert!(background_text(false, &background(false, &["a1"])).contains("Keep running"));
        assert!(background_text(true, &background(false, &[])).contains("No app is switched on"));
        assert_eq!(
            background_text(true, &background(false, &["a1", "a2"])),
            "Waiting. It starts when the window is closed to the tray: 2 apps, read every 1 min."
        );
        assert_eq!(
            background_text(true, &background(true, &["a1"])),
            "Running: 1 app read every 1 min."
        );
    }
}
