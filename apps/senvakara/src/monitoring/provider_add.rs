//! The provider path of "Add components" (MON-IMPL-27): pick the GitHub account or a
//! connection, list the projects, databases and repositories it reaches, tick what belongs to
//! the app, and add it once the user confirms. Listing only reads the provider; nothing is
//! stored before the confirm. A source that lists nothing says why in the provider's own
//! sentence.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{
    ComponentPick, ComponentRecord, ConnectionView, DiscoverItem, Fetched,
};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::inventory::friendly;
use crate::{App, MonDiscover, Monitoring};

use super::wording::{kind_label, plain, unavailable, NAME_CAP, SENTENCE_CAP};
use super::Page;

/// Where components are listed from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Source {
    /// The signed-in GitHub account: repositories.
    Github,
    Connection {
        id: String,
        label: String,
    },
}

impl Source {
    fn label(&self) -> &str {
        match self {
            Source::Github => "GitHub account",
            Source::Connection { label, .. } => label,
        }
    }

    /// The connection a picked component is linked to; none for a repository.
    fn connection(&self) -> Option<String> {
        match self {
            Source::Github => None,
            Source::Connection { id, .. } => Some(id.clone()),
        }
    }
}

/// The sources the picker lists: the GitHub account, then every connection.
pub(super) fn sources(connections: &[ConnectionView]) -> Vec<Source> {
    std::iter::once(Source::Github)
        .chain(connections.iter().map(|connection| Source::Connection {
            id: connection.id.clone(),
            label: format!(
                "{} ({})",
                plain(&connection.name, NAME_CAP),
                connection.provider.label()
            ),
        }))
        .collect()
}

/// One thing a source reaches, with its tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Found {
    pub(super) item: DiscoverItem,
    pub(super) ticked: bool,
    /// False for one the app already has: it cannot be added twice.
    pub(super) enabled: bool,
}

/// What a source listed, for an app that already has the components at `existing` locators.
/// Nothing is ticked from the start: a provider account usually reaches more than one app.
pub(super) fn found(items: Vec<DiscoverItem>, existing: &[String]) -> Vec<Found> {
    items
        .into_iter()
        .map(|item| Found {
            enabled: !existing.contains(&item.locator),
            ticked: false,
            item,
        })
        .collect()
}

/// "Hosted deployment  ·  team acme": the kind in words, then where it lives.
pub(super) fn detail(item: &DiscoverItem) -> String {
    let kind = kind_label(&item.kind);
    match item.note.as_deref().map(|note| plain(note, SENTENCE_CAP)) {
        Some(note) if !note.is_empty() => format!("{kind}  ·  {note}"),
        _ => kind.to_string(),
    }
}

fn picks(found: &[Found]) -> Vec<ComponentPick> {
    found
        .iter()
        .filter(|found| found.ticked)
        .map(|found| ComponentPick {
            kind: found.item.kind.clone(),
            name: found.item.name.clone(),
            locator: found.item.locator.clone(),
        })
        .collect()
}

/// The provider flow of the open dialog.
#[derive(Default)]
pub(super) struct Flow {
    /// The app the components go to.
    app_id: RefCell<String>,
    sources: RefCell<Vec<Source>>,
    source: Cell<usize>,
    /// Bumped by every listing and every close: an older answer is dropped.
    request: Cell<u64>,
    found: RefCell<Vec<Found>>,
}

impl App {
    /// "From a host" or "From a provider" was picked in one of the two dialogs.
    pub(super) fn monitoring_add_source_picked(self: &Rc<Self>, id: &str) {
        match id {
            "host" => {
                self.monitoring_provider_closed();
                self.monitoring_add_components();
            }
            "provider" => {
                self.monitoring_scan_closed();
                self.monitoring_provider_open();
            }
            _ => {}
        }
    }

    /// Open the provider dialog for the open app.
    fn monitoring_provider_open(self: &Rc<Self>) {
        let Page::App(app_id) = self.mon.page.borrow().clone() else {
            return;
        };
        let flow = &self.mon.provider;
        *flow.app_id.borrow_mut() = app_id;
        *flow.sources.borrow_mut() = sources(&self.monitoring_connections_known());
        flow.source.set(0);
        flow.request.set(flow.request.get() + 1);
        flow.found.borrow_mut().clear();
        self.monitoring_provider_publish_sources();
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_prov_state("pick".into());
            view.set_prov_error("".into());
            view.set_prov_gap("".into());
            view.set_prov_adding(false);
            view.set_prov_picked(0);
            view.set_dialog("provider".into());
        }
        // The list of connections may be older than the last change on the Connections page.
        let request = flow.request.get();
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_connections() },
            move |app, result| {
                let flow = &app.mon.provider;
                let Ok(connections) = result else { return };
                // Only while the dialog still waits for its first listing: the picker must
                // not change under a pick.
                if flow.request.get() != request {
                    return;
                }
                *flow.sources.borrow_mut() = sources(&connections);
                app.monitoring_provider_publish_sources();
            },
        );
    }

    fn monitoring_provider_publish_sources(&self) {
        let flow = &self.mon.provider;
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let names: Vec<SharedString> = flow
            .sources
            .borrow()
            .iter()
            .map(|source| source.label().into())
            .collect();
        view.set_prov_sources(ModelRc::new(VecModel::from(names)));
        view.set_prov_source(flow.source.get() as i32);
    }

    pub(super) fn monitoring_provider_pick_source(&self, index: i32) {
        let flow = &self.mon.provider;
        let count = flow.sources.borrow().len();
        let Some(index) = usize::try_from(index).ok().filter(|index| *index < count) else {
            return;
        };
        if index == flow.source.replace(index) {
            return;
        }
        // What another source listed is not this one's.
        flow.request.set(flow.request.get() + 1);
        flow.found.borrow_mut().clear();
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_prov_source(index as i32);
            view.set_prov_state("pick".into());
            view.set_prov_error("".into());
            view.set_prov_gap("".into());
            view.set_prov_picked(0);
        }
    }

    /// List what the picked source reaches; the answer fills the dialog if it still waits.
    pub(super) fn monitoring_provider_find(self: &Rc<Self>) {
        let flow = &self.mon.provider;
        let Some(source) = flow.sources.borrow().get(flow.source.get()).cloned() else {
            return;
        };
        let request = flow.request.get() + 1;
        flow.request.set(request);
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_prov_state("busy".into());
            view.set_prov_error("".into());
            view.set_prov_gap("".into());
        }
        let backend = self.backend.clone();
        self.run(
            async move {
                match source.connection() {
                    Some(id) => backend.monitoring_provider_discover(id).await,
                    None => backend.monitoring_github_discover().await,
                }
            },
            move |app, result| app.monitoring_provider_found(request, result),
        );
    }

    fn monitoring_provider_found(
        &self,
        request: u64,
        result: Result<Fetched<Vec<DiscoverItem>>, CoreError>,
    ) {
        let flow = &self.mon.provider;
        if flow.request.get() != request {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let items = match result {
            Ok(Ok(items)) => items,
            Ok(Err(gap)) => {
                flow.found.borrow_mut().clear();
                view.set_prov_gap(unavailable(&gap).into());
                view.set_prov_state("done".into());
                view.set_prov_picked(0);
                return;
            }
            Err(error) => {
                flow.found.borrow_mut().clear();
                view.set_prov_state("pick".into());
                view.set_prov_error(friendly(&error).into());
                return;
            }
        };
        let existing: Vec<String> = {
            let app_id = flow.app_id.borrow();
            self.mon
                .components
                .borrow()
                .iter()
                .filter(|component| component.app_id == *app_id)
                .map(|component| component.locator.clone())
                .collect()
        };
        *flow.found.borrow_mut() = found(items, &existing);
        let rows: Vec<MonDiscover> = flow
            .found
            .borrow()
            .iter()
            .enumerate()
            .map(|(index, found)| MonDiscover {
                index: index as i32,
                name: plain(&found.item.name, NAME_CAP).into(),
                detail: detail(&found.item).into(),
                ticked: found.ticked,
                enabled: found.enabled,
            })
            .collect();
        view.set_prov_items(ModelRc::new(VecModel::from(rows)));
        view.set_prov_picked(0);
        view.set_prov_state("done".into());
    }

    pub(super) fn monitoring_provider_toggle(&self, index: i32, ticked: bool) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let picked = {
            let mut found = self.mon.provider.found.borrow_mut();
            if let Some(found) = found.get_mut(index) {
                found.ticked = ticked && found.enabled;
            }
            found.iter().filter(|found| found.ticked).count()
        };
        // Only the count: the box already shows its own tick.
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>().set_prov_picked(picked as i32);
        }
    }

    /// Add what is ticked to the app. This is the only place the flow stores anything.
    pub(super) fn monitoring_provider_confirm(self: &Rc<Self>) {
        let flow = &self.mon.provider;
        let picks = picks(&flow.found.borrow());
        let Some(source) = flow.sources.borrow().get(flow.source.get()).cloned() else {
            return;
        };
        if picks.is_empty() {
            return;
        }
        let app_id = flow.app_id.borrow().clone();
        let request = flow.request.get();
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>().set_prov_adding(true);
        }
        let backend = self.backend.clone();
        self.run(
            async move {
                let mut added: Vec<ComponentRecord> = Vec::new();
                for pick in picks {
                    added.push(backend.monitoring_add_provider_component(
                        app_id.clone(),
                        source.connection(),
                        pick,
                    )?);
                }
                Ok::<usize, CoreError>(added.len())
            },
            move |app, result| {
                // What was added before a failure shows in the app all the same.
                app.monitoring_reload();
                if app.mon.provider.request.get() != request {
                    return;
                }
                match result {
                    Ok(_) => app.monitoring_dialog_close(),
                    Err(error) => {
                        if let Some(ui) = app.ui.upgrade() {
                            let view = ui.global::<Monitoring>();
                            view.set_prov_adding(false);
                            view.set_prov_error(friendly(&error).into());
                        }
                    }
                }
            },
        );
    }

    /// The dialog closed: an answer still on its way is dropped.
    pub(super) fn monitoring_provider_closed(&self) {
        let flow = &self.mon.provider;
        flow.request.set(flow.request.get() + 1);
        flow.found.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use senvakara_app::monitoring::{ConnectionState, ProviderKind};

    use super::*;

    fn item(name: &str, locator: &str, note: Option<&str>) -> DiscoverItem {
        DiscoverItem {
            kind: "provider_deployment".into(),
            locator: locator.into(),
            name: name.into(),
            note: note.map(str::to_string),
        }
    }

    #[test]
    fn the_github_account_comes_first_then_every_connection_with_its_provider() {
        let connections = [ConnectionView {
            id: "c1".into(),
            provider: ProviderKind::Vercel,
            name: "Work".into(),
            scope: None,
            created_at: String::new(),
            checked_at: None,
            state: ConnectionState::Ok,
            sentence: String::new(),
        }];
        let list = sources(&connections);
        assert_eq!(list[0], Source::Github);
        assert_eq!(list[0].connection(), None);
        assert_eq!(list[1].label(), "Work (Vercel)");
        assert_eq!(list[1].connection(), Some("c1".to_string()));
    }

    #[test]
    fn nothing_is_ticked_at_first_and_what_the_app_has_cannot_be_ticked() {
        let list = found(
            vec![
                item("shop", "vercel:shop", None),
                item("blog", "vercel:blog", None),
            ],
            &["vercel:blog".to_string()],
        );
        assert!(list.iter().all(|found| !found.ticked));
        assert!(list[0].enabled);
        assert!(!list[1].enabled);
        assert!(picks(&list).is_empty());
    }

    #[test]
    fn only_the_ticked_ones_are_added_as_the_provider_gave_them() {
        let mut list = found(
            vec![
                item("shop", "vercel:shop", None),
                item("blog", "vercel:blog", None),
            ],
            &[],
        );
        list[1].ticked = true;
        assert_eq!(
            picks(&list),
            [ComponentPick {
                kind: "provider_deployment".into(),
                name: "blog".into(),
                locator: "vercel:blog".into(),
            }]
        );
    }

    #[test]
    fn the_detail_names_the_kind_and_where_it_lives_as_plain_text() {
        assert_eq!(
            detail(&item("shop", "vercel:shop", Some("team\tacme"))),
            "Hosted deployment  ·  team acme"
        );
        assert_eq!(
            detail(&item("shop", "vercel:shop", None)),
            "Hosted deployment"
        );
    }
}
