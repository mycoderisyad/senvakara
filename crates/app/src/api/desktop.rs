//! The `App` methods for a host's desktop: the VNC pane and the embedded
//! Remote Desktop client (ADR-041).

use crate::{
    background_failed, desktop, rdpembed, App, CertInfo, CmdResult, DesktopInfo, RdpConnect,
    RdpEnd, RdpEvent, RdpSession, RdpTrust, Secret, Sink, VncTarget,
};
use std::sync::Arc;

// ----------------------------------------------------------------- desktop
impl App {
    pub async fn desktop_info(self: &Arc<Self>, host_id: String) -> CmdResult<DesktopInfo> {
        on_rt!(self, desktop::desktop_info(host_id))
    }

    /// Start x11vnc for the host's X11 session (loopback only, one client,
    /// one-time password) and say where to reach it.
    pub async fn desktop_open(self: &Arc<Self>, host_id: String) -> CmdResult<VncTarget> {
        on_rt!(self, desktop::desktop_open(host_id))
    }

    /// Stop the session's x11vnc. Safe to call twice.
    pub async fn desktop_close(self: &Arc<Self>, id: u32) -> CmdResult<()> {
        on_rt!(self, desktop::desktop_close(id))
    }
}

// ------------------------------------------------- embedded remote desktop
impl App {
    /// Read the certificate a Remote Desktop host presents, through the
    /// helper process and without sending any credential (ADR-041). The
    /// user checks it and accepts it with [`App::rdp_trust_cert`].
    pub async fn rdp_probe(self: &Arc<Self>, host_id: String) -> Result<CertInfo, RdpEnd> {
        let app = self.clone();
        self.rt
            .spawn_blocking(move || rdpembed::probe_host(&app.state, &host_id))
            .await
            .unwrap_or_else(|e| Err(RdpEnd::Refused(background_failed(e))))
    }

    /// The embedded client's trust and saved-password state of a host.
    pub fn rdp_trust(&self, host_id: &str) -> CmdResult<RdpTrust> {
        rdpembed::trust_view(&self.state, host_id)
    }

    /// Pin the certificate the user accepted. A different certificate than
    /// the pinned one fails with [`RdpEnd::CertChanged`] (NLA to TLS with
    /// [`RdpEnd::Downgrade`]) and changes nothing, unless `replacing` names
    /// the pin now stored because the user saw both and chose the new one.
    pub fn rdp_trust_cert(
        &self,
        host_id: &str,
        cert: &CertInfo,
        replacing: Option<&str>,
    ) -> Result<RdpTrust, RdpEnd> {
        rdpembed::trust_cert(&self.state, host_id, cert, replacing)
    }

    /// Forget the pinned certificate; the next session needs a new probe
    /// and acceptance.
    pub fn rdp_forget_cert(&self, host_id: &str) -> CmdResult<RdpTrust> {
        rdpembed::forget_cert(&self.state, host_id)
    }

    /// Save (`Some`) or clear (`None` / empty) the embedded client's
    /// password in the OS store. Not the `TERMSRV/` entry of `mstsc.exe`.
    pub async fn rdp_set_password(
        self: &Arc<Self>,
        host_id: String,
        password: Option<Secret>,
    ) -> CmdResult<RdpTrust> {
        let app = self.clone();
        self.blocking(move || rdpembed::set_password(&app.state, &host_id, password))
            .await
    }

    /// Open an embedded session. Refused with [`RdpEnd::NotTrusted`] when no
    /// certificate is pinned. Returns once the helper has the request;
    /// [`RdpEvent::Connected`], the frames and the final [`RdpEvent::Ended`]
    /// go to `sink` from a reader thread. Dropping the [`RdpSession`] closes
    /// the session.
    pub async fn rdp_connect(
        self: &Arc<Self>,
        request: RdpConnect,
        sink: Sink<RdpEvent>,
    ) -> Result<RdpSession, RdpEnd> {
        let app = self.clone();
        self.rt
            .spawn_blocking(move || rdpembed::connect(&app.state, request, sink))
            .await
            .unwrap_or_else(|e| Err(RdpEnd::Refused(background_failed(e))))
    }
}
