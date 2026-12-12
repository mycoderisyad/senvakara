//! Certificate expiry of an app's web endpoints: one TLS handshake per
//! endpoint by `openssl s_client` on a host of the app, over that host's
//! SSH connection, parsed by monitor-core (`CertTarget`,
//! `read_cert_output`). No root, no prompt, no TLS library on the desktop.

use std::sync::Arc;
use std::time::Duration;

use senvakara_adapters_ssh::{ExecEvent, ExecLimits};
use senvakara_monitor_core::logline::Timestamp;
use senvakara_monitor_core::security::{
    cert_expiry, read_cert_output, utc_date, CertFailure, CertRead, CertTarget,
    DEFAULT_CERT_WARN_DAYS, MAX_CERT_OUTPUT,
};
use tokio::sync::watch;

use super::views::CertView;
use crate::monitoring::collect;
use crate::monitoring::logs::now;
use crate::monitoring::scheduler::Access;
use crate::App;

/// Endpoints read in one call; the others say why they were not.
pub(super) const MAX_CERTS: usize = 16;
/// Time budget of one handshake read, the host's own limit included.
pub const CERT_TIMEOUT: Duration = Duration::from_secs(20);

/// Why an endpoint has no host to read its certificate from.
pub const CERT_NO_HOST: &str = "No host of this app can make the TLS handshake: add \
     a component on a host to the app";
/// Why an endpoint past [`MAX_CERTS`] is not read.
pub const CERT_TOO_MANY: &str = "Not read: at most 16 certificates are read at once";

/// A web endpoint whose certificate is read, and the host it is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CertJob {
    pub component_id: String,
    pub endpoint: String,
    pub host_id: Option<String>,
}

impl CertJob {
    /// The view of this endpoint with no expiry and `reason`.
    pub(super) fn unread(&self, reason: impl Into<String>) -> CertView {
        CertView {
            component_id: self.component_id.clone(),
            endpoint: self.endpoint.clone(),
            expiry: None,
            not_after: None,
            host_id: self.host_id.clone(),
            reason: reason.into(),
        }
    }
}

/// Reads the certificate of every job, one after the other.
pub(super) async fn read_all(
    app: &Arc<App>,
    jobs: Vec<CertJob>,
    cancel: watch::Receiver<bool>,
) -> Vec<CertView> {
    let mut views = Vec::with_capacity(jobs.len());
    for (index, job) in jobs.iter().enumerate() {
        if index >= MAX_CERTS {
            views.push(job.unread(CERT_TOO_MANY));
            continue;
        }
        views.push(read_one(app, job, cancel.clone()).await);
    }
    views
}

/// Reads one endpoint's certificate from its host.
async fn read_one(app: &Arc<App>, job: &CertJob, cancel: watch::Receiver<bool>) -> CertView {
    let target = match CertTarget::from_url(&job.endpoint) {
        Ok(target) => target,
        Err(why) => return job.unread(format!("Not read: {why}")),
    };
    let Some(host_id) = job.host_id.as_deref() else {
        return job.unread(CERT_NO_HOST);
    };
    if let Access::NeedsUser(message) = collect::access(app, host_id) {
        return job.unread(message);
    }
    let conn = match app.state.connection(host_id).await {
        Ok(conn) => conn,
        Err(e) => return job.unread(e.message),
    };
    let script = target.command();
    let mut out = Vec::new();
    let report = conn
        .exec_stream(
            &["sh", "-c", &script, "sv-cert"],
            None,
            ExecLimits {
                timeout: CERT_TIMEOUT,
                drain: Duration::from_secs(1),
            },
            cancel,
            |event| {
                if let ExecEvent::Stdout(bytes) = event {
                    let room = MAX_CERT_OUTPUT.saturating_sub(out.len());
                    out.extend_from_slice(&bytes[..bytes.len().min(room)]);
                }
            },
            || async {},
        )
        .await;
    if let Err(e) = report {
        let message = crate::state::to_core("read a certificate", e).message;
        return job.unread(message);
    }
    view_of(job, &target, read_cert_output(&out), now())
}

/// The view of one handshake's outcome, seen at `now`.
fn view_of(job: &CertJob, target: &CertTarget, read: CertRead, now: Timestamp) -> CertView {
    let at = format!("{}:{}", target.host, target.port);
    let failed = |why: CertFailure| {
        job.unread(format!(
            "Cannot read the certificate of {at} from the host: {}",
            why.sentence()
        ))
    };
    match read {
        CertRead::Found { not_after } => match Timestamp::from_unix_secs(not_after) {
            Some(end) => CertView {
                expiry: Some(cert_expiry(end, now, DEFAULT_CERT_WARN_DAYS)),
                not_after: Some(utc_date(not_after)),
                reason: String::new(),
                ..job.unread("")
            },
            None => failed(CertFailure::Unreadable),
        },
        CertRead::NotInstalled => job.unread(
            "openssl is not installed on the host, so the certificate cannot be read: \
             install the openssl package or let the hub check it",
        ),
        CertRead::Failed(why) => failed(why),
    }
}

#[cfg(test)]
mod tests {
    use senvakara_monitor_core::security::CertState;

    use super::*;

    fn job() -> CertJob {
        CertJob {
            component_id: "c1".into(),
            endpoint: "https://shop.example.test".into(),
            host_id: Some("h1".into()),
        }
    }

    #[test]
    fn a_found_certificate_gives_its_days_and_day() {
        let target = CertTarget::from_url(&job().endpoint).unwrap();
        let now = Timestamp::from_unix_secs(1_907_755_200 - 10 * 86_400).unwrap();
        let view = view_of(
            &job(),
            &target,
            CertRead::Found {
                not_after: 1_907_755_200,
            },
            now,
        );
        let expiry = view.expiry.unwrap();
        assert_eq!(expiry.days_left, 10);
        assert_eq!(expiry.state, CertState::Expiring);
        assert_eq!(view.not_after.as_deref(), Some("2030-06-15"));
        assert!(view.reason.is_empty());
        assert_eq!(view.host_id.as_deref(), Some("h1"));
    }

    #[test]
    fn a_failed_handshake_names_the_target_and_the_reason() {
        let target = CertTarget::from_url(&job().endpoint).unwrap();
        let now = Timestamp::from_unix_secs(0).unwrap();
        let view = view_of(&job(), &target, CertRead::Failed(CertFailure::Refused), now);
        assert!(view.expiry.is_none());
        assert_eq!(
            view.reason,
            "Cannot read the certificate of shop.example.test:443 from the host: the \
             connection was refused"
        );
        let missing = view_of(&job(), &target, CertRead::NotInstalled, now);
        assert!(missing.reason.starts_with("openssl is not installed"));
    }
}
