//! The `App` methods for hosts and their live metrics.

use crate::{hosts, monitor, rdp, App, CmdResult, HostKeyCheck, HostUpsert, HostView, Metrics};
use std::sync::Arc;

// ------------------------------------------------------------------- hosts
impl App {
    pub fn hosts_list(&self) -> CmdResult<Vec<HostView>> {
        hosts::hosts_list(self)
    }

    pub fn host_create(&self, input: HostUpsert) -> CmdResult<HostView> {
        hosts::host_create(self, input)
    }

    /// Saves the settings and drops the host's connection and device watch.
    pub async fn host_update(
        self: &Arc<Self>,
        id: String,
        input: HostUpsert,
    ) -> CmdResult<HostView> {
        on_rt!(self, hosts::host_update(id, input))
    }

    pub async fn host_delete(self: &Arc<Self>, id: String) -> CmdResult<()> {
        on_rt!(self, hosts::host_delete(id))
    }

    /// Read the host key the server presents, without authenticating.
    pub async fn host_check_key(self: &Arc<Self>, id: String) -> CmdResult<HostKeyCheck> {
        on_rt!(self, hosts::host_check_key(id))
    }

    /// Pin the fingerprint the user approved (the server is asked again).
    pub async fn host_trust_key(
        self: &Arc<Self>,
        id: String,
        fingerprint: String,
    ) -> CmdResult<HostView> {
        on_rt!(self, hosts::host_trust_key(id, fingerprint))
    }

    /// Save (`Some`) or clear (`None` / empty) the private-key passphrase.
    pub async fn host_set_passphrase(
        self: &Arc<Self>,
        id: String,
        passphrase: Option<String>,
    ) -> CmdResult<HostView> {
        on_rt!(self, hosts::host_set_passphrase(id, passphrase))
    }

    /// Save (`Some`) or clear (`None` / empty) the SSH login password, then
    /// drop the host's connection so the next one signs in with it.
    pub async fn host_set_password(
        self: &Arc<Self>,
        id: String,
        password: Option<String>,
    ) -> CmdResult<HostView> {
        on_rt!(self, hosts::host_set_password(id, password))
    }

    /// Save (`Some`) or clear (`None` / empty) the password Remote Desktop
    /// signs in with, under `TERMSRV/<address>` in the OS store.
    pub async fn host_set_rdp_password(
        self: &Arc<Self>,
        id: String,
        password: Option<String>,
    ) -> CmdResult<HostView> {
        let app = self.clone();
        self.blocking(move || hosts::host_set_rdp_password(&app.state, &id, password))
            .await
    }

    /// Open a Remote Desktop host in `mstsc.exe`; returns once it started.
    pub async fn rdp_launch(self: &Arc<Self>, host_id: String) -> CmdResult<()> {
        on_rt!(self, rdp::rdp_launch(host_id))
    }

    /// Connect (or reuse the connection), refresh capabilities, watch devices.
    pub async fn host_connect(self: &Arc<Self>, id: String) -> CmdResult<HostView> {
        on_rt!(self, hosts::host_connect(id))
    }

    /// Disconnect and cancel any automatic reconnect.
    pub async fn host_disconnect(self: &Arc<Self>, id: String) -> CmdResult<HostView> {
        on_rt!(self, hosts::host_disconnect(id))
    }

    pub fn host_add_vpn(&self, id: String, address: String, port: u16) -> CmdResult<HostView> {
        hosts::host_add_vpn(self, id, address, port)
    }

    pub fn host_remove_vpn(&self, id: String, endpoint_id: String) -> CmdResult<HostView> {
        hosts::host_remove_vpn(self, id, endpoint_id)
    }
}

// ----------------------------------------------------------------- monitor
impl App {
    /// One metrics sample of a host (this PC or a connected Linux host).
    pub async fn host_metrics(self: &Arc<Self>, host_id: String) -> CmdResult<Metrics> {
        on_rt!(self, monitor::host_metrics(host_id))
    }
}
