//! The `App` methods for host files (SFTP) and for copies between a host and
//! a phone.

use crate::{crosshost, files, App, CmdResult, Listing, Sink, TransferEvent};
use std::sync::Arc;

// ------------------------------------------------------------------- files
impl App {
    pub async fn sftp_list(self: &Arc<Self>, host_id: String, path: String) -> CmdResult<Listing> {
        on_rt!(self, files::sftp_list(host_id, path))
    }

    /// Returns the transfer id; progress and the result go to `sink`.
    pub async fn sftp_download(
        self: &Arc<Self>,
        host_id: String,
        remote_path: String,
        local_dir: String,
        overwrite: bool,
        sink: Sink<TransferEvent>,
    ) -> CmdResult<u32> {
        on_rt!(
            self,
            files::sftp_download(host_id, remote_path, local_dir, overwrite, sink)
        )
    }

    pub async fn sftp_upload(
        self: &Arc<Self>,
        host_id: String,
        local_path: String,
        remote_dir: String,
        overwrite: bool,
        sink: Sink<TransferEvent>,
    ) -> CmdResult<u32> {
        on_rt!(
            self,
            files::sftp_upload(host_id, local_path, remote_dir, overwrite, sink)
        )
    }

    /// Cancel any transfer (SFTP, device, cross-host) by id.
    pub fn transfer_cancel(&self, id: u32) {
        files::transfer_cancel(self, id)
    }
}

// --------------------------------------------------------------- crosshost
impl App {
    /// Linux host file → Android device folder, without a local copy.
    #[allow(clippy::too_many_arguments)]
    pub async fn xfer_host_to_device(
        self: &Arc<Self>,
        host_id: String,
        remote_path: String,
        route_id: String,
        expected_serial: String,
        device_dir: String,
        overwrite: bool,
        sink: Sink<TransferEvent>,
    ) -> CmdResult<u32> {
        on_rt!(
            self,
            crosshost::xfer_host_to_device(
                host_id,
                remote_path,
                route_id,
                expected_serial,
                device_dir,
                overwrite,
                sink
            )
        )
    }

    /// Android device file → Linux host folder, without a local copy.
    pub async fn xfer_device_to_host(
        self: &Arc<Self>,
        route_id: String,
        device_path: String,
        host_id: String,
        remote_dir: String,
        overwrite: bool,
        sink: Sink<TransferEvent>,
    ) -> CmdResult<u32> {
        on_rt!(
            self,
            crosshost::xfer_device_to_host(
                route_id,
                device_path,
                host_id,
                remote_dir,
                overwrite,
                sink
            )
        )
    }
}
