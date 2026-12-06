//! The canvas callbacks: each Slint callback of the `Workflows` and `WfCanvas` globals is handed
//! to the `App` method that handles it.

use std::rc::Rc;

use super::scope::Scope;
use crate::{App, WfCanvas, Workflows};

impl App {
    /// Connects every callback of the `Workflows` global to its handler.
    pub(super) fn workflows_wire(self: &Rc<Self>, w: &Workflows<'_>) {
        macro_rules! wire {
            ($on:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = self.clone();
                w.$on(move |$($arg),*| $body);
            }};
        }
        wire!(on_pick, |app, index| app.workflows_pick(index));
        wire!(on_create, |app| app.workflows_create());
        wire!(on_rename, |app, name| app.workflows_rename(&name));
        wire!(on_remove, |app| app.workflows_remove_ask());
        wire!(on_search, |app, text| app.workflows_search(&text));
        wire!(on_fold_category, |app, name| app.workflows_fold(&name));
        wire!(on_add_module, |app, id| app.workflows_add(&id));
        wire!(on_canvas_resized, |app, wd, ht| app
            .workflows_resized(wd, ht));
        wire!(on_pan_start, |app, x, y| app.workflows_pan_start(x, y));
        wire!(on_pan_to, |app, x, y| app.workflows_pan_to(x, y));
        wire!(on_pan_end, |app| app.workflows_pan_end());
        wire!(on_marquee_done, |app, x, y, wd, ht, shift, ctrl| app
            .workflows_marquee(x, y, wd, ht, shift, ctrl));
        wire!(on_canvas_clicked, |app, x, y, keep| app
            .workflows_canvas_click(x, y, keep));
        wire!(on_canvas_wheel, |app, dx, dy, x, y, zoom| app
            .workflows_wheel(dx, dy, x, y, zoom));
        wire!(on_zoom_step, |app, by| app.workflows_zoom_step(by));
        wire!(on_zoom_reset, |app| app.workflows_zoom_reset());
        wire!(on_node_pressed, |app, id, ctrl, shift| app
            .workflows_lift(&id, ctrl, shift));
        // Every lifted card is dropped, whichever one the pointer held.
        wire!(on_node_released, |app, _id, alt| app.workflows_drop(alt));
        wire!(on_link_dragged, |app, from, x, y| app
            .workflows_link_drag(&from, x, y));
        wire!(on_link_released, |app, from, x, y| app
            .workflows_link_drop(&from, x, y));
        // The zoom commands move the view only, so `canvas.rs` takes them before `actions.rs`.
        wire!(on_command, |app, id| {
            if !app.workflows_zoom_command(&id) {
                app.workflows_command(&id);
            }
        });
        wire!(on_select_node, |app, id| app.workflows_select(&id));
        wire!(on_pick_node, |app, id, ctrl, shift| app
            .workflows_pick_node(&id, ctrl, shift));
        wire!(on_set_title, |app, text| app.workflows_set_title(&text));
        wire!(on_pick_machine, |app, index| app
            .workflows_pick_machine(index));
        wire!(on_field_text, |app, name, text| app
            .workflows_field_text(&name, &text));
        wire!(on_field_checked, |app, name, on| app
            .workflows_field_checked(&name, on));
        wire!(on_field_choice, |app, name, index| app
            .workflows_field_choice(&name, index));
        wire!(on_field_browse, |app, name| app
            .workflows_field_browse(&name));
        wire!(on_pick_script, |app, index| app
            .workflows_pick_script(index));
        wire!(on_script_edited, |app, text| app
            .workflows_script_edited(&text));
        wire!(on_script_reset, |app| app.workflows_script_reset());
        wire!(on_connect_to, |app, index| app.workflows_connect_to(index));
        wire!(on_link_remove, |app, from, to| app
            .workflows_link_remove(&from, &to));
        wire!(on_link_service, |app, from, to, on| app
            .workflows_link_service(&from, &to, on));
        wire!(on_set_permission, |app, which, on| app
            .workflows_set_permission(&which, on));
        wire!(on_run, |app| app.workflows_launch(Scope::Full));
        wire!(on_posture_refresh, |app| app.workflows_posture_refresh());
        wire!(on_posture_fix, |app, control| app
            .workflows_posture_fix(&control));
        wire!(on_add_template, |app, id| app.workflows_add_template(&id));
        wire!(on_service_refresh, |app| app.workflows_service_refresh());
        wire!(on_service_remove, |app| app.workflows_service_remove_ask());
        wire!(on_repo_refresh, |app| app.workflows_repo_refresh());
        wire!(on_field_secret_save, |app, name, value| app
            .workflows_secret_save(&name, &value));
        wire!(on_field_secret_clear, |app, name| app
            .workflows_secret_clear(&name));
        wire!(on_watch_toggled, |app, on| app.workflows_watch_toggle(on));
        wire!(on_watch_picked, |app, index| app
            .workflows_watch_pick(index));
        // workflow management
        wire!(on_manage_open, |app| app.workflows_manage_open());
        wire!(on_manage, |app, id| app.workflows_manage(&id));
        wire!(on_save_retry, |app| app.workflows_save_retry());
        wire!(on_rename_apply, |app, text| app
            .workflows_rename_apply(&text));
        wire!(on_dialog_close, |app| app.workflows_dialog_close());
        wire!(on_template_add, |app, id| app.workflows_template_add(&id));
        wire!(on_template_new, |app, id| app.workflows_template_new(&id));
        wire!(on_note_dismiss, |app| app.workflows_note(""));
        wire!(on_import_note_dismiss, |app, index| app
            .workflows_import_note_dismiss(index));
        wire!(on_script_reviewed, |app, file| app
            .workflows_script_reviewed(&file));
        wire!(on_param_reviewed, |app, name| app
            .workflows_param_reviewed(&name));
        // canvas menu and frames (WF-PROD-14, WF-PROD-16, WF-PROD-20)
        wire!(on_menu_open, |app, target, id, x, y| app
            .workflows_menu_open(&target, &id, x, y));
        wire!(on_menu_run, |app, id| app.workflows_menu_run(&id));
        wire!(on_frame_pressed, |app, id| app.workflows_frame_lift(&id));
        wire!(on_frame_resized, |app, id, hx, hy, dx, dy, free| app
            .workflows_frame_resize(&id, (hx, hy), (dx, dy), free));
        wire!(on_frame_title, |app, id, text, typing| app
            .workflows_frame_title(&id, &text, typing));
        wire!(on_frame_color, |app, id, color| app
            .workflows_frame_color(&id, color));
        wire!(on_pick_frame, |app, id| app.workflows_pick_frame(&id));
        // end of canvas menu and frames
        // runs (WF-PROD-21, -22, -23)
        wire!(on_check, |app| app.workflows_launch(Scope::Check));
        wire!(on_bar_cancel, |app| app.workflows_bar_cancel());
        wire!(on_bar_open_log, |app| app.workflows_bar_open_log());
        wire!(on_bar_retry, |app| app.workflows_bar_retry());
        wire!(on_bar_run_changes, |app| app.workflows_launch(Scope::Full));
        wire!(on_bar_dismiss, |app| app.workflows_bar_dismiss());
        wire!(on_open_run, |app, index| app.workflows_open_run(index));
        wire!(on_check_picked, |app, node| app.workflows_select(&node));
        // node actions (WF-PROD-26, -27, -28, -29)
        wire!(on_node_action, |app, node, action| app
            .workflows_node_action(&node, &action));
        // The typed password becomes a Secret in the handler; the dialog empties its field.
        wire!(on_sudo_submit, |app, text| app.workflows_sudo_submit(&text));
        wire!(on_sudo_cancel, |app| app.workflows_sudo_cancel());
        wire!(on_sudo_forget, |app, host| app.workflows_sudo_forget(&host));
        wire!(on_sudo_forget_all, |app| app.workflows_sudo_forget_all());
        wire!(on_system_refresh, |app| app.workflows_facts_refresh());
    }

    /// Connects the callbacks of the `WfCanvas` global: the card drag (WF-PROD-10).
    pub(super) fn workflows_wire_canvas(self: &Rc<Self>, c: &WfCanvas<'_>) {
        let app = self.clone();
        c.on_drag_live(move |dx, dy| app.workflows_drag_live(dx, dy));
        let app = self.clone();
        c.on_drag_cancelled(move || app.workflows_drag_cancel());
    }
}
