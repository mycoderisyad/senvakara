//! The `App` methods for phones: devices, wireless pairing, the device tools
//! and the mirror.

use crate::{
    android, android_tools, mirror, AdbStatus, App, CmdResult, DeviceInfo, DeviceView, Input,
    LogcatEvent, MdnsService, MirrorEvent, MirrorStarted, ShellResult, Sink, SyncEntry,
    TransferEvent,
};
use std::sync::Arc;

// ----------------------------------------------------------------- android
impl App {
    pub fn devices_list(&self) -> CmdResult<Vec<DeviceView>> {
        android::devices_list(self)
    }

    pub fn adb_status(&self) -> AdbStatus {
        android::adb_status(self)
    }

    pub async fn device_info(self: &Arc<Self>, route_id: String) -> CmdResult<DeviceInfo> {
        on_rt!(self, android::device_info(route_id))
    }

    /// Run a user-typed shell command; `expected_serial` is what the user confirmed.
    pub async fn device_shell(
        self: &Arc<Self>,
        route_id: String,
        expected_serial: String,
        command: String,
    ) -> CmdResult<ShellResult> {
        on_rt!(
            self,
            android::device_shell(route_id, expected_serial, command)
        )
    }

    pub fn device_rename(&self, device_id: String, name: String) -> CmdResult<()> {
        android::device_rename(self, device_id, name)
    }

    /// Forget a device that is not currently connected.
    pub fn device_forget(&self, route_id: String) -> CmdResult<()> {
        android::device_forget(self, route_id)
    }

    /// Phones advertising Wireless debugging on the chosen host's network.
    pub async fn wireless_scan(self: &Arc<Self>, host_id: String) -> CmdResult<Vec<MdnsService>> {
        on_rt!(self, android::wireless_scan(host_id))
    }

    /// Pair with the code shown on the phone (never logged or stored).
    pub async fn wireless_pair(
        self: &Arc<Self>,
        host_id: String,
        address: String,
        code: String,
    ) -> CmdResult<String> {
        on_rt!(self, android::wireless_pair(host_id, address, code))
    }

    pub async fn wireless_connect(
        self: &Arc<Self>,
        host_id: String,
        address: String,
    ) -> CmdResult<String> {
        on_rt!(self, android::wireless_connect(host_id, address))
    }

    pub async fn wireless_disconnect(self: &Arc<Self>, route_id: String) -> CmdResult<String> {
        on_rt!(self, android::wireless_disconnect(route_id))
    }
}

// ------------------------------------------------------------ android tools
impl App {
    /// PNG bytes of the screen; also kept for [`App::device_screenshot_save`].
    pub async fn device_screenshot(self: &Arc<Self>, route_id: String) -> CmdResult<Vec<u8>> {
        on_rt!(self, android_tools::device_screenshot(route_id))
    }

    /// Write the last screenshot of `route_id` to `path`.
    pub async fn device_screenshot_save(
        self: &Arc<Self>,
        route_id: String,
        path: String,
    ) -> CmdResult<()> {
        on_rt!(self, android_tools::device_screenshot_save(route_id, path))
    }

    /// Last 500 lines, then live, until stopped or the device goes away.
    pub async fn logcat_start(
        self: &Arc<Self>,
        route_id: String,
        sink: Sink<LogcatEvent>,
    ) -> CmdResult<u32> {
        on_rt!(self, android_tools::logcat_start(route_id, sink))
    }

    /// Stop on the viewer's request (no `Ended` event follows).
    pub fn logcat_stop(&self, id: u32) {
        android_tools::logcat_stop(self, id)
    }

    /// User-installed packages, sorted.
    pub async fn device_packages(self: &Arc<Self>, route_id: String) -> CmdResult<Vec<String>> {
        on_rt!(self, android_tools::device_packages(route_id))
    }

    pub async fn device_uninstall(
        self: &Arc<Self>,
        route_id: String,
        expected_serial: String,
        package: String,
    ) -> CmdResult<String> {
        on_rt!(
            self,
            android_tools::device_uninstall(route_id, expected_serial, package)
        )
    }

    pub async fn device_install_apk(
        self: &Arc<Self>,
        route_id: String,
        expected_serial: String,
        local_path: String,
        sink: Sink<TransferEvent>,
    ) -> CmdResult<u32> {
        on_rt!(
            self,
            android_tools::device_install_apk(route_id, expected_serial, local_path, sink)
        )
    }

    pub async fn device_files_list(
        self: &Arc<Self>,
        route_id: String,
        path: String,
    ) -> CmdResult<Vec<SyncEntry>> {
        on_rt!(self, android_tools::device_files_list(route_id, path))
    }

    pub async fn device_push(
        self: &Arc<Self>,
        route_id: String,
        expected_serial: String,
        local_path: String,
        remote_dir: String,
        overwrite: bool,
        sink: Sink<TransferEvent>,
    ) -> CmdResult<u32> {
        on_rt!(
            self,
            android_tools::device_push(
                route_id,
                expected_serial,
                local_path,
                remote_dir,
                overwrite,
                sink
            )
        )
    }

    pub async fn device_pull(
        self: &Arc<Self>,
        route_id: String,
        remote_path: String,
        local_dir: String,
        overwrite: bool,
        sink: Sink<TransferEvent>,
    ) -> CmdResult<u32> {
        on_rt!(
            self,
            android_tools::device_pull(route_id, remote_path, local_dir, overwrite, sink)
        )
    }
}

// ------------------------------------------------------------------ mirror
impl App {
    /// Start mirroring. Video and the final [`MirrorEvent::Ended`] go to `sink`.
    pub async fn mirror_start(
        self: &Arc<Self>,
        route_id: String,
        sink: Sink<MirrorEvent>,
    ) -> CmdResult<MirrorStarted> {
        on_rt!(self, mirror::mirror_start(route_id, sink))
    }

    /// Queue one input event; written in order, queued touch moves merged.
    pub fn mirror_input(&self, id: u32, input: Input) -> CmdResult<()> {
        mirror::mirror_input(self, id, input)
    }

    /// Stop on the viewer's request (no `Ended` event follows).
    pub fn mirror_stop(&self, id: u32) {
        mirror::mirror_stop(self, id)
    }
}
