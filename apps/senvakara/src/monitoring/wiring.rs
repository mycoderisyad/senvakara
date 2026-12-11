//! Connects the Monitoring view to its handlers. A callback only clones the app and calls one
//! handler.

use std::rc::Rc;

use slint::{ComponentHandle, ModelRc};

use crate::{App, MainWindow, Monitoring};

use super::table::column_views;

impl App {
    pub fn init_monitoring(self: &Rc<Self>, ui: &MainWindow) {
        let view = ui.global::<Monitoring>();
        let state = &self.mon;
        view.set_apps(ModelRc::from(state.app_model.clone()));
        view.set_columns(ModelRc::from(state.column_model.clone()));
        view.set_rows(ModelRc::from(state.row_model.clone()));
        view.set_hosts(ModelRc::from(state.host_model.clone()));
        self.monitoring_overview_models(&view);
        state.column_model.set_vec(column_views(state.sort.get()));

        macro_rules! wire {
            ($on:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = self.clone();
                view.$on(move |$($arg),*| $body);
            }};
        }
        wire!(on_open_all, |app| app.monitoring_open_all());
        wire!(on_open_hosts, |app| app.monitoring_open_hosts());
        wire!(on_open_app, |app, id| app.monitoring_open_app(&id));
        wire!(on_list_step, |app, delta| app.monitoring_list_step(delta));
        wire!(on_list_activate, |app| app.monitoring_list_activate());
        wire!(on_sort_by, |app, column| app.monitoring_sort_by(&column));
        wire!(on_pick_tab, |app, id| app.monitoring_pick_tab(&id));
        wire!(on_add_app, |app| app.monitoring_add_app());
        wire!(on_rename_app, |app| app.monitoring_rename_app());
        wire!(on_delete_app, |app| app.monitoring_delete_app());
        wire!(on_name_apply, |app, text| app.monitoring_name_apply(&text));
        wire!(on_dialog_close, |app| app.monitoring_dialog_close());
        wire!(on_add_components, |app| app.monitoring_add_components());
        wire!(on_remove_component, |app, id| app
            .monitoring_remove_component(id.into()));
        wire!(on_scan_pick_host, |app, index| app
            .monitoring_scan_pick_host(index));
        wire!(on_scan_run, |app| app.monitoring_scan_run());
        wire!(on_scan_toggle, |app, index, ticked| app
            .monitoring_scan_toggle(index, ticked));
        wire!(on_scan_confirm, |app| app.monitoring_scan_confirm());
    }
}
