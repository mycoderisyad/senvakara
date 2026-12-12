//! Source maps and quotas of an error project (MON-IMPL-50): the upload
//! token (made by the hub, shown once), the maps stored per release, and
//! their removal.

use std::fmt;
use std::sync::Arc;

use senvakara_monitor_core::protocol::{
    HubRequest, SourceMapsDelete, SourceMapsList, SourceMapsQuery, UploadToken, UploadTokenNew,
    MAX_MAPS_PER_LIST,
};
use serde::Serialize;

use super::text::{tidy, tidy_list, FIELD, SHORT};
use super::{auth, call, chosen, invalid, open, Need};
use crate::state::CmdResult;
use crate::App;

/// Most bytes of a release name.
const MAX_RELEASE_LEN: usize = 200;

/// A new upload token. `Debug` does not print the token.
#[derive(Clone, PartialEq, Serialize)]
pub struct UploadTokenView {
    pub project_id: i64,
    /// The bundler plugin's `authToken`; the hub keeps only its hash.
    pub upload_token: String,
    /// The plugin's `url`: the hub's public address, when known.
    pub url: Option<String>,
}

impl fmt::Debug for UploadTokenView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadTokenView")
            .field("project_id", &self.project_id)
            .field("upload_token", &"<hidden>")
            .field("url", &self.url)
            .finish()
    }
}

/// What a project may store and what it holds, as far as the hub says.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuotaView {
    pub project_id: i64,
    /// Events and issues one project may keep, from the hub's settings as
    /// last set up from this desktop; `None` when not known.
    pub project_quota_mb: Option<u32>,
    /// Bytes the project's stored events take, as its quota counts them;
    /// `None` from a hub too old to report it.
    pub project_bytes: Option<u64>,
    /// Bytes of the project's source maps.
    pub maps_bytes: u64,
    /// Bytes of every stored map of the hub and the hub's cap on them.
    pub maps_total_bytes: u64,
    pub maps_cap_bytes: u64,
    pub has_upload_token: bool,
}

fn release_problem(release: &str) -> Option<&'static str> {
    (release.len() > MAX_RELEASE_LEN || release.chars().any(char::is_control))
        .then_some("A release name is one line of at most 200 bytes")
}

fn tidy_list_answer(list: &mut SourceMapsList) {
    list.maps.truncate(MAX_MAPS_PER_LIST);
    list.releases.truncate(MAX_MAPS_PER_LIST);
    for release in &mut list.releases {
        tidy(&mut release.release, MAX_RELEASE_LEN);
    }
    for map in &mut list.maps {
        tidy(&mut map.url, FIELD);
        tidy_list(&mut map.files, 16, FIELD);
        for value in [&mut map.debug_id, &mut map.release, &mut map.dist]
            .into_iter()
            .flatten()
        {
            tidy(value, SHORT);
        }
    }
}

async fn maps(
    app: &Arc<App>,
    project_id: i64,
    release: Option<String>,
) -> CmdResult<SourceMapsList> {
    if let Some(problem) = release.as_deref().and_then(release_problem) {
        return Err(invalid(problem));
    }
    let hub = open(app, Need::Errors).await?;
    let query = SourceMapsQuery {
        project_id,
        release,
    };
    let mut list: SourceMapsList =
        call(&hub, HubRequest::SourceMapsList(query), Need::Errors).await?;
    tidy_list_answer(&mut list);
    Ok(list)
}

impl App {
    /// A new upload token for a project's builds, replacing the one it
    /// had. Shown once: neither the hub nor the desktop keeps it.
    pub async fn monitoring_hub_upload_token(
        self: &Arc<Self>,
        project_id: i64,
    ) -> CmdResult<UploadTokenView> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let new = UploadTokenNew {
                auth: auth(&app, &hub)?,
                project_id,
            };
            let token: UploadToken =
                call(&hub, HubRequest::SourceMapsToken(new), Need::Errors).await?;
            if token.upload_token.len() > 256 || token.upload_token.chars().any(char::is_control) {
                return Err(invalid("The hub sent an upload token that is not one"));
            }
            Ok(UploadTokenView {
                project_id: token.project_id,
                upload_token: token.upload_token,
                url: chosen(&app)?.and_then(|r| r.public_url),
            })
        })
        .await
    }

    /// A project's source maps per release; with `release` (`""` for maps
    /// without one), also that release's maps, newest first.
    pub async fn monitoring_hub_sourcemaps(
        self: &Arc<Self>,
        project_id: i64,
        release: Option<String>,
    ) -> CmdResult<SourceMapsList> {
        let app = self.clone();
        self.run(async move { maps(&app, project_id, release).await })
            .await
    }

    /// Deletes every map of one release of a project (`""` for the maps
    /// without one); returns what is left.
    pub async fn monitoring_hub_delete_sourcemaps(
        self: &Arc<Self>,
        project_id: i64,
        release: String,
    ) -> CmdResult<SourceMapsList> {
        if let Some(problem) = release_problem(&release) {
            return Err(invalid(problem));
        }
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let delete = SourceMapsDelete {
                auth: auth(&app, &hub)?,
                project_id,
                release,
            };
            let mut list: SourceMapsList =
                call(&hub, HubRequest::SourceMapsDelete(delete), Need::Errors).await?;
            tidy_list_answer(&mut list);
            Ok(list)
        })
        .await
    }

    /// What a project may store and holds.
    pub async fn monitoring_hub_quota(self: &Arc<Self>, project_id: i64) -> CmdResult<QuotaView> {
        let app = self.clone();
        self.run(async move {
            let list = maps(&app, project_id, None).await?;
            let options = chosen(&app)?
                .and_then(|r| r.options_json)
                .and_then(|json| serde_json::from_str::<super::HubOptions>(&json).ok());
            Ok(QuotaView {
                project_id,
                project_quota_mb: options.map(|o| o.errors_project_quota_mb),
                project_bytes: list.event_bytes,
                maps_bytes: list.releases.iter().map(|r| r.bytes).sum(),
                maps_total_bytes: list.total_bytes,
                maps_cap_bytes: list.cap_bytes,
                has_upload_token: list.has_token,
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upload_token_is_never_printed() {
        let view = UploadTokenView {
            project_id: 3,
            upload_token: "sntrys_secret_value".into(),
            url: None,
        };
        let printed = format!("{view:?}");
        assert!(!printed.contains("secret_value"), "{printed}");
        assert!(printed.contains("<hidden>"));
    }
}
