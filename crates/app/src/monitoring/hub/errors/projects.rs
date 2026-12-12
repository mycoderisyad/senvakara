//! Error projects of the hub: their keys, DSNs and the components that
//! stand for them.

use std::collections::HashMap;
use std::sync::Arc;

use senvakara_core::CoreError;
use senvakara_monitor_core::model::{ComponentKind, Source};
use senvakara_monitor_core::protocol::{
    DsnParts, HubRequest, KeyAdd, KeyRemove, ProjectCreate, ProjectDelete, ProjectList, ProjectRow,
    MAX_KEYS, MAX_PROJECTS,
};
use senvakara_storage::{ComponentRecord, ComponentSave};

use super::{components, dsn, ProjectCreated, ProjectView, MAX_PROJECT_NAME};
use crate::monitoring::hub::text::{self, tidy_list, SHORT};
use crate::monitoring::hub::{auth, call, chosen, invalid, open, Hub, Need};
use crate::state::{db_err, CmdResult};
use crate::App;

fn view(app: &App, row: ProjectRow, components: &HashMap<i64, ComponentRecord>) -> ProjectView {
    let public_url = chosen(app).ok().flatten().and_then(|r| r.public_url);
    let mut keys = row.public_keys;
    tidy_list(&mut keys, MAX_KEYS, 64);
    let component = components.get(&row.id);
    ProjectView {
        dsns: public_url
            .as_deref()
            .map(|url| keys.iter().filter_map(|k| dsn(url, k, row.id)).collect())
            .unwrap_or_default(),
        public_keys: keys,
        name: text::line(&row.name, SHORT),
        id: row.id,
        created_ms: row.created_ms,
        component_id: component.map(|c| c.id.clone()),
        app_id: component.map(|c| c.app_id.clone()),
    }
}

async fn list(app: &App, hub: &Hub) -> CmdResult<Vec<ProjectView>> {
    let list: ProjectList = call(hub, HubRequest::ProjectsList, Need::Errors).await?;
    let components = components(app)?;
    Ok(list
        .projects
        .into_iter()
        .take(MAX_PROJECTS)
        .map(|row| view(app, row, &components))
        .collect())
}

async fn one(app: &App, hub: &Hub, project_id: i64) -> CmdResult<ProjectView> {
    list(app, hub)
        .await?
        .into_iter()
        .find(|p| p.id == project_id)
        .ok_or_else(|| invalid("The hub has no such project"))
}

fn add_component(
    app: &App,
    app_id: &str,
    name: &str,
    project_id: i64,
) -> CmdResult<ComponentRecord> {
    let save = ComponentSave {
        app_id: app_id.to_string(),
        name: name.to_string(),
        kind: ComponentKind::ErrorProject.as_str().to_string(),
        host_id: None,
        locator: project_id.to_string(),
        sources: vec![Source::Hub.as_str().to_string()],
    };
    let mut db = app.state.db.lock().unwrap();
    let added = db
        .add_components(std::slice::from_ref(&save))
        .map_err(|e| db_err("monitoring", e))?;
    crate::monitoring::alerts::seed_quietly(&mut db, &added);
    added
        .into_iter()
        .next()
        .ok_or_else(|| CoreError::internal("the project component was not added"))
}

impl App {
    /// The hub's error projects with their DSNs.
    pub async fn monitoring_hub_projects(self: &Arc<Self>) -> CmdResult<Vec<ProjectView>> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            list(&app, &hub).await
        })
        .await
    }

    /// Creates a project on the hub with one public key; with `app_id`,
    /// also adds it to that app as an `error_project` component with its
    /// default alerts.
    pub async fn monitoring_hub_create_project(
        self: &Arc<Self>,
        name: String,
        app_id: Option<String>,
    ) -> CmdResult<ProjectCreated> {
        let name = name.trim().to_string();
        if name.is_empty()
            || name.chars().count() > MAX_PROJECT_NAME
            || name.chars().any(char::is_control)
        {
            return Err(invalid(format!(
                "A project name needs 1 to {MAX_PROJECT_NAME} characters on one line"
            )));
        }
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let create = ProjectCreate {
                auth: auth(&app, &hub)?,
                name: name.clone(),
            };
            let parts: DsnParts =
                call(&hub, HubRequest::ProjectsCreate(create), Need::Errors).await?;
            let component = match app_id {
                Some(app_id) => Some(add_component(&app, &app_id, &name, parts.project_id)?),
                None => None,
            };
            let project = one(&app, &hub, parts.project_id).await?;
            Ok(ProjectCreated { project, component })
        })
        .await
    }

    /// Adds project `project_id` to app `app_id` as an `error_project`
    /// component (for a project made elsewhere or before the app).
    pub async fn monitoring_hub_attach_project(
        self: &Arc<Self>,
        project_id: i64,
        app_id: String,
    ) -> CmdResult<ComponentRecord> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let project = one(&app, &hub, project_id).await?;
            if project.component_id.is_some() {
                return Err(invalid("The project already belongs to an app"));
            }
            add_component(&app, &app_id, &project.name, project_id)
        })
        .await
    }

    /// Deletes a project with its keys, issues and events from the hub, and
    /// the component that stood for it.
    pub async fn monitoring_hub_delete_project(self: &Arc<Self>, project_id: i64) -> CmdResult<()> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let delete = ProjectDelete {
                auth: auth(&app, &hub)?,
                project_id,
            };
            call::<serde_json::Value>(&hub, HubRequest::ProjectsDelete(delete), Need::Errors)
                .await?;
            if let Some(component) = components(&app)?.remove(&project_id) {
                app.state
                    .db
                    .lock()
                    .unwrap()
                    .delete_component(&component.id)
                    .map_err(|e| db_err("monitoring", e))?;
            }
            Ok(())
        })
        .await
    }

    /// Adds a public key to a project (to rotate: add, move the clients
    /// over, then revoke the old one). At most 10 keys.
    pub async fn monitoring_hub_add_key(
        self: &Arc<Self>,
        project_id: i64,
    ) -> CmdResult<ProjectView> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let add = KeyAdd {
                auth: auth(&app, &hub)?,
                project_id,
            };
            call::<DsnParts>(&hub, HubRequest::ProjectsKeyAdd(add), Need::Errors).await?;
            one(&app, &hub, project_id).await
        })
        .await
    }

    /// Revokes a public key: events sent with it are refused from then on.
    /// The last key of a project cannot be revoked.
    pub async fn monitoring_hub_revoke_key(
        self: &Arc<Self>,
        project_id: i64,
        public_key: String,
    ) -> CmdResult<ProjectView> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let project = one(&app, &hub, project_id).await?;
            if !project.public_keys.contains(&public_key) {
                return Err(invalid("The project has no such key"));
            }
            if project.public_keys.len() <= 1 {
                return Err(invalid(
                    "This is the project's only key: add a new one before revoking it",
                ));
            }
            let remove = KeyRemove {
                auth: auth(&app, &hub)?,
                project_id,
                public_key,
            };
            call::<serde_json::Value>(&hub, HubRequest::ProjectsKeyRemove(remove), Need::Errors)
                .await?;
            one(&app, &hub, project_id).await
        })
        .await
    }
}
