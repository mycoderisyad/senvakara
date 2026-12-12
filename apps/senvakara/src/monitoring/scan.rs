//! "Add components": scan a host, show what runs there as proposals, and add what the user
//! ticked once they confirm. The scan only reads the host and nothing is stored before the
//! confirm.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{ComponentPick, ScanView};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::inventory::friendly;
use crate::{App, MonProposal, MonProposalGroup, Monitoring};

use super::wording::{kind_heading, plain, sentence, NAME_CAP};
use super::Page;

/// The stored kinds in the order their groups are listed.
const GROUP_ORDER: [&str; 5] = [
    "service.container",
    "service.compose",
    "service.systemd",
    "service.process",
    "web_server_site",
];

/// One thing a scan found, as the backend gave it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Found {
    /// The stored kind name, such as `service.systemd`.
    pub(super) kind: String,
    pub(super) name: String,
    pub(super) locator: String,
    pub(super) why: String,
    pub(super) note: Option<String>,
    pub(super) preselected: bool,
    /// The apps that already have it: id and name.
    pub(super) already_in: Vec<(String, String)>,
}

/// A proposal with its tick.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Item {
    pub(super) found: Found,
    pub(super) ticked: bool,
    /// False for one the open app already has: it cannot be added twice.
    pub(super) enabled: bool,
}

/// The outcome of one scan, as the dialog shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Scan {
    pub(super) host_id: String,
    pub(super) items: Vec<Item>,
    /// Sentences above the proposals.
    pub(super) notices: Vec<String>,
    /// What the scan could not see, as sentences.
    pub(super) unseen: Vec<String>,
}

/// A proposal with its place in the scan, which is what a tick hands back.
pub(super) type Placed<'a> = (usize, &'a Item);

impl Scan {
    /// The scan of `host_id` for the app `app_id`. A proposal is ticked from the start when
    /// the scan preselected it and the app does not have it yet.
    pub(super) fn of(
        app_id: &str,
        host_id: &str,
        found: Vec<Found>,
        resource_use_supported: bool,
        complete: bool,
        unseen: &[(String, String)],
    ) -> Scan {
        let mut notices = Vec::new();
        if !resource_use_supported {
            notices.push(
                "Per-app resource use is not supported on this host (cgroup v1). Services and \
                 containers can still be added, but their CPU and memory will read as not \
                 supported."
                    .to_string(),
            );
        }
        if !complete {
            notices.push(
                "The scan was cut short, so this list may be incomplete. Scan the host again."
                    .to_string(),
            );
        }
        Scan {
            host_id: host_id.to_string(),
            items: found
                .into_iter()
                .map(|found| {
                    let here = found.already_in.iter().any(|(id, _)| id == app_id);
                    Item {
                        ticked: found.preselected && !here,
                        enabled: !here,
                        found,
                    }
                })
                .collect(),
            notices,
            unseen: unseen
                .iter()
                .map(|(what, why)| sentence(&format!("{what}: {why}")))
                .collect(),
        }
    }

    /// Tick or untick the proposal at `index`; one the app already has stays unticked.
    pub(super) fn toggle(&mut self, index: usize, ticked: bool) {
        if let Some(item) = self.items.get_mut(index) {
            item.ticked = ticked && item.enabled;
        }
    }

    pub(super) fn picked(&self) -> usize {
        self.items.iter().filter(|item| item.ticked).count()
    }

    /// What the confirm adds: the ticked proposals, as the scan gave them.
    pub(super) fn picks(&self) -> Vec<ComponentPick> {
        self.items
            .iter()
            .filter(|item| item.ticked)
            .map(|item| ComponentPick {
                kind: item.found.kind.clone(),
                name: item.found.name.clone(),
                locator: item.found.locator.clone(),
            })
            .collect()
    }

    /// The proposals grouped by kind, each with its place in the scan.
    pub(super) fn groups(&self) -> Vec<(&'static str, Vec<Placed<'_>>)> {
        let place = |kind: &str| {
            GROUP_ORDER
                .iter()
                .position(|known| *known == kind)
                .unwrap_or(GROUP_ORDER.len())
        };
        let mut groups: Vec<(usize, &'static str, Vec<Placed<'_>>)> = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            let at = place(&item.found.kind);
            match groups.iter_mut().find(|group| group.0 == at) {
                Some(group) => group.2.push((index, item)),
                None => groups.push((at, kind_heading(&item.found.kind), vec![(index, item)])),
            }
        }
        groups.sort_by_key(|group| group.0);
        groups
            .into_iter()
            .map(|(_, title, items)| (title, items))
            .collect()
    }
}

/// Which apps already have a proposal, for the line under it; empty when none has.
pub(super) fn already(item: &Item, app_id: &str) -> String {
    if item.found.already_in.is_empty() {
        return String::new();
    }
    if !item.enabled {
        return "Already in this app".to_string();
    }
    let names: Vec<String> = item
        .found
        .already_in
        .iter()
        .filter(|(id, _)| id != app_id)
        .map(|(_, name)| plain(name, NAME_CAP))
        .collect();
    format!("Already in {}", names.join(", "))
}

/// Why the scan proposes it and what to know before adding it.
pub(super) fn detail(found: &Found) -> String {
    let mut text = sentence(&found.why);
    if let Some(note) = &found.note {
        text.push(' ');
        text.push_str(&sentence(note));
    }
    text
}

fn found_of(view: &ScanView) -> Vec<Found> {
    view.proposals
        .iter()
        .map(|proposal| Found {
            kind: proposal.proposal.kind.as_str().to_string(),
            name: proposal.proposal.name.clone(),
            locator: proposal.proposal.locator.clone(),
            why: proposal.proposal.why.clone(),
            note: proposal.proposal.note.clone(),
            preselected: proposal.proposal.preselected,
            already_in: proposal
                .already_in
                .iter()
                .map(|app| (app.id.clone(), app.name.clone()))
                .collect(),
        })
        .collect()
}

/// The scan flow of the open dialog.
#[derive(Default)]
pub(super) struct Flow {
    /// The app the components go to.
    app_id: RefCell<String>,
    /// The hosts the picker lists: id and name.
    hosts: RefCell<Vec<(String, String)>>,
    host: Cell<usize>,
    /// Bumped by every scan and every close: an older scan's answer is dropped.
    request: Cell<u64>,
    scan: RefCell<Option<Scan>>,
}

impl App {
    /// Open the dialog for the open app.
    pub(super) fn monitoring_add_components(self: &Rc<Self>) {
        let Page::App(app_id) = self.mon.page.borrow().clone() else {
            return;
        };
        let flow = &self.mon.scan;
        *flow.app_id.borrow_mut() = app_id;
        *flow.hosts.borrow_mut() = self
            .mon
            .hosts
            .borrow()
            .iter()
            .map(|host| (host.host_id.clone(), plain(&host.name, NAME_CAP)))
            .collect();
        flow.host.set(0);
        flow.request.set(flow.request.get() + 1);
        *flow.scan.borrow_mut() = None;
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let names: Vec<SharedString> = flow
            .hosts
            .borrow()
            .iter()
            .map(|(_, name)| name.as_str().into())
            .collect();
        view.set_scan_hosts(ModelRc::new(VecModel::from(names)));
        view.set_scan_host(0);
        view.set_scan_state("pick".into());
        view.set_scan_error("".into());
        view.set_scan_adding(false);
        view.set_dialog("scan".into());
    }

    pub(super) fn monitoring_scan_pick_host(&self, index: i32) {
        let flow = &self.mon.scan;
        let count = flow.hosts.borrow().len();
        let Some(index) = usize::try_from(index).ok().filter(|index| *index < count) else {
            return;
        };
        if index == flow.host.replace(index) {
            return;
        }
        // The proposals of another host are not this host's.
        flow.request.set(flow.request.get() + 1);
        *flow.scan.borrow_mut() = None;
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_scan_host(index as i32);
            view.set_scan_state("pick".into());
            view.set_scan_error("".into());
        }
    }

    /// Scan the picked host; the answer fills the dialog if it still waits for it.
    pub(super) fn monitoring_scan_run(self: &Rc<Self>) {
        let flow = &self.mon.scan;
        let Some((host_id, _)) = flow.hosts.borrow().get(flow.host.get()).cloned() else {
            return;
        };
        let request = flow.request.get() + 1;
        flow.request.set(request);
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_scan_state("busy".into());
            view.set_scan_error("".into());
        }
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_scan_host(host_id).await },
            move |app, result| {
                let flow = &app.mon.scan;
                if flow.request.get() != request {
                    return;
                }
                let Some(ui) = app.ui.upgrade() else { return };
                let view = ui.global::<Monitoring>();
                match result {
                    Ok(scan) => {
                        let unseen: Vec<(String, String)> = scan
                            .unseen
                            .iter()
                            .map(|unseen| (unseen.what.clone(), unseen.why.clone()))
                            .collect();
                        *flow.scan.borrow_mut() = Some(Scan::of(
                            &flow.app_id.borrow(),
                            &scan.host_id,
                            found_of(&scan),
                            scan.resource_use_supported,
                            scan.complete,
                            &unseen,
                        ));
                        view.set_scan_state("done".into());
                        app.monitoring_scan_publish();
                    }
                    Err(error) => {
                        *flow.scan.borrow_mut() = None;
                        view.set_scan_state("pick".into());
                        view.set_scan_error(friendly(&error).into());
                    }
                }
            },
        );
    }

    fn monitoring_scan_publish(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let flow = &self.mon.scan;
        let scan = flow.scan.borrow();
        let Some(scan) = scan.as_ref() else { return };
        let app_id = flow.app_id.borrow();
        let groups: Vec<MonProposalGroup> = scan
            .groups()
            .into_iter()
            .map(|(title, items)| {
                let items: Vec<MonProposal> = items
                    .into_iter()
                    .map(|(index, item)| MonProposal {
                        index: index as i32,
                        name: plain(&item.found.name, NAME_CAP).into(),
                        detail: detail(&item.found).into(),
                        already: already(item, &app_id).into(),
                        ticked: item.ticked,
                        enabled: item.enabled,
                    })
                    .collect();
                MonProposalGroup {
                    title: title.into(),
                    items: ModelRc::new(VecModel::from(items)),
                }
            })
            .collect();
        let strings = |list: &[String]| -> ModelRc<SharedString> {
            let list: Vec<SharedString> = list.iter().map(|text| text.as_str().into()).collect();
            ModelRc::new(VecModel::from(list))
        };
        view.set_scan_groups(ModelRc::new(VecModel::from(groups)));
        view.set_scan_notices(strings(&scan.notices));
        view.set_scan_unseen(strings(&scan.unseen));
        view.set_scan_picked(scan.picked() as i32);
    }

    pub(super) fn monitoring_scan_toggle(&self, index: i32, ticked: bool) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let picked = {
            let mut scan = self.mon.scan.scan.borrow_mut();
            let Some(scan) = scan.as_mut() else { return };
            scan.toggle(index, ticked);
            scan.picked()
        };
        // Only the count: the box already shows its own tick, and rebuilding the list would
        // move the scroll position.
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>().set_scan_picked(picked as i32);
        }
    }

    /// Add what is ticked to the app. This is the only place a scan stores anything.
    pub(super) fn monitoring_scan_confirm(self: &Rc<Self>) {
        let flow = &self.mon.scan;
        let (host_id, picks) = match flow.scan.borrow().as_ref() {
            Some(scan) if scan.picked() > 0 => (scan.host_id.clone(), scan.picks()),
            _ => return,
        };
        let app_id = flow.app_id.borrow().clone();
        let request = flow.request.get();
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>().set_scan_adding(true);
        }
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_confirm(app_id, host_id, picks) },
            move |app, result| {
                if app.mon.scan.request.get() != request {
                    // The dialog was closed or scanned again meanwhile; what was added shows
                    // in the app all the same.
                    app.monitoring_reload();
                    return;
                }
                match result {
                    Ok(_) => {
                        app.monitoring_dialog_close();
                        app.monitoring_reload();
                    }
                    Err(error) => {
                        if let Some(ui) = app.ui.upgrade() {
                            let view = ui.global::<Monitoring>();
                            view.set_scan_adding(false);
                            view.set_scan_error(friendly(&error).into());
                        }
                    }
                }
            },
        );
    }

    /// The dialog closed: an answer still on its way is dropped.
    pub(super) fn monitoring_scan_closed(&self) {
        let flow = &self.mon.scan;
        flow.request.set(flow.request.get() + 1);
        *flow.scan.borrow_mut() = None;
    }
}

#[cfg(test)]
mod tests;
