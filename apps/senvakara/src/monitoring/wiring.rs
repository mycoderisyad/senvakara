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
        self.monitoring_logs_models(&view);
        self.monitoring_connections_models(&view);
        self.monitoring_alerts_models(&view);
        self.monitoring_alerts_listen();
        self.monitoring_hub_init(ui);
        state.column_model.set_vec(column_views(state.sort.get()));

        macro_rules! wire {
            ($on:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = self.clone();
                view.$on(move |$($arg),*| $body);
            }};
        }
        wire!(on_open_all, |app| app.monitoring_open_all());
        wire!(on_open_hosts, |app| app.monitoring_open_hosts());
        wire!(on_open_hub, |app| app.monitoring_open_hub());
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

        // The charts: everything goes to their group, which owns the range.
        wire!(on_metric_pick, |app, index| app
            .monitoring_metric_pick(index));
        wire!(on_chart_resized, |app, id, width, height| app
            .monitoring_with_charts(
                |charts| charts.resized(id, width, height)
            ));
        wire!(on_chart_hovered, |app, id, x| app
            .monitoring_with_charts(|charts| charts.hover(id, x)));
        wire!(on_chart_hover_ended, |app, id| app
            .monitoring_with_charts(|charts| charts.hover_end(id)));
        wire!(on_chart_zoomed, |app, id, from_x, to_x| app
            .monitoring_with_charts(
                |charts| charts.zoom_drag(id, from_x, to_x)
            ));
        wire!(on_chart_series_toggled, |app, id, index| app
            .monitoring_with_charts(
                |charts| charts.toggle_series(id, index)
            ));
        wire!(on_chart_panned, |app, direction| app
            .monitoring_with_charts(|charts| charts.pan_step(direction)));
        wire!(on_chart_zoom_stepped, |app, direction| app
            .monitoring_with_charts(|charts| charts.zoom_step(direction)));
        wire!(on_range_preset, |app, seconds| app
            .monitoring_with_charts(|charts| charts.preset(seconds)));
        wire!(on_range_absolute, |app, from, to| app
            .monitoring_with_charts(|charts| charts.absolute(&from, &to)));
        wire!(on_range_live, |app| app
            .monitoring_with_charts(|charts| charts.back_to_live()));
        wire!(on_range_stepped, |app, direction| app
            .monitoring_with_charts(|charts| charts.pan_step(direction)));
        wire!(on_range_refresh_toggled, |app, on| app
            .monitoring_range_refresh(Some(on), None));
        wire!(on_range_refresh_picked, |app, index| app
            .monitoring_range_refresh(None, Some(index)));

        // The Logs tab.
        wire!(on_log_scope_picked, |app, index| app
            .monitoring_logs_scope_picked(index));
        wire!(on_log_query_edited, |app, text| app
            .monitoring_logs_query_edited(&text));
        wire!(on_log_search, |app| app.monitoring_logs_run_search());
        wire!(on_log_continue, |app| app.monitoring_logs_continue());
        wire!(on_log_stop, |app| app.monitoring_logs_user_stop());
        wire!(on_log_tail_toggled, |app, on| app
            .monitoring_logs_tail_toggled(on));
        wire!(on_log_line_picked, |app, index| app
            .monitoring_logs_line_picked(index));
        wire!(on_log_line_step, |app, delta| app
            .monitoring_logs_line_step(delta));
        wire!(on_log_sources_check, |app| app.monitoring_logs_probe());
        wire!(on_log_file_add, |app, component, path| app
            .monitoring_logs_file_add(component, &path));
        wire!(on_log_file_remove, |app, index| app
            .monitoring_logs_file_remove(index));
        wire!(on_access_read, |app| app.monitoring_access_read());
        wire!(on_sec_read, |app| app.monitoring_security_read());

        // The host agent on the Hosts page.
        wire!(on_agent_setup, |app, host| app
            .monitoring_agent_setup(&host));
        wire!(on_agent_check, |app, host| app
            .monitoring_agent_check(&host));
        wire!(on_agent_remove, |app, host| app
            .monitoring_agent_remove(&host));
        wire!(on_agent_forget, |app, host| app
            .monitoring_agent_forget(&host));
        wire!(on_agent_cancel, |app, host| app
            .monitoring_agent_cancel(&host));
        wire!(on_agent_apply, |app| app.monitoring_agent_apply());
        wire!(on_agent_sudo_submit, |app, text| app
            .monitoring_agent_sudo_submit(&text));

        // Connections and the provider path of "Add components".
        wire!(on_open_connections, |app| app.monitoring_open_connections());
        wire!(on_conn_add, |app| app.monitoring_conn_add());
        wire!(on_conn_recheck, |app, id| app.monitoring_conn_recheck(&id));
        wire!(on_conn_reconnect, |app, id| app
            .monitoring_conn_reconnect(&id));
        wire!(on_conn_remove, |app, id| app.monitoring_conn_remove(&id));
        wire!(on_conn_provider_picked, |app, index| app
            .monitoring_conn_provider_picked(index));
        wire!(on_conn_check_token, |app, scope, token| app
            .monitoring_conn_check(&scope, &token));
        wire!(on_conn_edited, |app| app.monitoring_conn_edited());
        wire!(on_conn_save, |app, name| app.monitoring_conn_save(&name));
        wire!(on_add_source_picked, |app, id| app
            .monitoring_add_source_picked(&id));
        wire!(on_prov_source_picked, |app, index| app
            .monitoring_provider_pick_source(index));
        wire!(on_prov_find, |app| app.monitoring_provider_find());
        wire!(on_prov_toggle, |app, index, ticked| app
            .monitoring_provider_toggle(index, ticked));
        wire!(on_prov_confirm, |app| app.monitoring_provider_confirm());

        // The Deploys tab.
        wire!(on_deploy_read, |app| app.monitoring_deploys_again());
        wire!(on_deploy_log, |app, index| app
            .monitoring_deploys_log(index));
        wire!(on_deploy_component_picked, |app, index| app
            .monitoring_deploys_pick(Some(index)));

        // The Alerts tab and the badges.
        wire!(on_open_alerts, |app, id| app.monitoring_open_alerts(&id));
        wire!(on_alert_view_picked, |app, id| app
            .monitoring_alerts_view_picked(&id));
        wire!(on_alert_check, |app| app.monitoring_alerts_check());
        wire!(on_alert_toggle, |app, id| app.monitoring_alert_toggle(&id));
        wire!(on_alert_acknowledge, |app, id| app
            .monitoring_alert_acknowledge(&id));
        wire!(on_alert_mute, |app, id, choice| app
            .monitoring_alert_mute(&id, Some(choice)));
        wire!(on_alert_unmute, |app, id| app
            .monitoring_alert_mute(&id, None));
        wire!(on_alert_subject_mute, |app, id, subject, choice| app
            .monitoring_alert_subject_mute(&id, subject, Some(choice)));
        wire!(on_alert_subject_unmute, |app, id, subject| app
            .monitoring_alert_subject_mute(&id, subject, None));
        wire!(on_alert_jump, |app, id| app.monitoring_alert_jump(&id));
        wire!(on_rule_toggle, |app, id| app.monitoring_rule_toggle(&id));
        wire!(on_rule_enable, |app, id, on| app
            .monitoring_rule_enable(&id, on));
        wire!(on_rule_save, |app, id, threshold, hold| app
            .monitoring_rule_save(&id, &threshold, &hold));
        wire!(on_rule_mute, |app, id, choice| app
            .monitoring_rule_mute(&id, Some(choice)));
        wire!(on_rule_unmute, |app, id| app
            .monitoring_rule_mute(&id, None));
        wire!(on_rule_remove, |app, id| app.monitoring_rule_remove(&id));
        wire!(on_rule_reset, |app, id| app.monitoring_rule_reset(&id));
        wire!(on_rule_restore, |app, id| app.monitoring_rule_reset(&id));

        // The settings of alerts: the tray, notifications and background reading.
        wire!(on_alert_keep_toggled, |app, on| app
            .monitoring_alert_keep(on));
        wire!(on_alert_generic_toggled, |app, on| app
            .monitoring_alert_generic(on));
        wire!(on_alert_interval_save, |app, text| app
            .monitoring_alert_interval_save(&text));
        wire!(on_alert_app_background, |app, id, on| app
            .monitoring_alert_app_background(&id, on));
    }
}
