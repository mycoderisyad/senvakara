//! The log sources of a component, from its kind and locator, and one
//! probe exec per host that says which of them can be read.
//!
//! - systemd unit: journald by unit.
//! - container: `docker logs` when the SSH user may run Docker, else
//!   journald by `CONTAINER_ID_FULL` when that container's entries are in
//!   the journal (the journald log driver), else
//!   [`NotReadable::NeedsDockerAccess`].
//! - Compose project: its containers, from `docker ps` by the project
//!   label, else from the journal's `CONTAINER_NAME` values.
//! - nginx site: `/var/log/nginx/access.log` and `error.log`, shared by
//!   every site that does not name its own; Caddy site: the
//!   `caddy.service` journal and `/var/log/caddy/access.log`.
//! - bare process: none, unless the user names a file.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use senvakara_monitor_core::logquery::{file_command, valid_container_name, valid_unit_name};
use senvakara_monitor_core::scan::{Locator, SiteServer};
use senvakara_storage::ComponentRecord;
use tokio::sync::watch;

use super::remote::{self, state_reason, Program};
use super::views::{LogScope, LogSourceView, NamedFile, NotReadable, SourceSpec};
use crate::monitoring::collect;
use crate::monitoring::scheduler::Access;
use crate::state::{db_err, CmdResult};
use crate::App;

/// Longest the probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Containers taken from one Compose project.
pub(super) const MAX_COMPOSE_CONTAINERS: usize = 64;
/// Sources read in one call.
pub(super) const MAX_SOURCES: usize = 64;

pub(super) const NGINX_LOGS: [&str; 2] = ["/var/log/nginx/access.log", "/var/log/nginx/error.log"];
pub(super) const CADDY_ACCESS_LOG: &str = "/var/log/caddy/access.log";

/// Answers each argument in order with `@@SV-P <n> <answer>`: `journal`
/// and `docker` say whether the SSH user may read them, `id:<id>` how a
/// container can be read, `compose:<project>` lists its containers in
/// `@@SV-C <n> <id or -> <name>` lines, `file:<path>` whether the file can
/// be read and its size. Read-only; nothing uses sudo.
const PROBE_SCRIPT: &str = r#"sv_state() {
  if [ ! -e "$1" ]; then echo notfound
  elif [ ! -r "$1" ]; then echo "denied:$(stat -L -c %U:%G:%a -- "$1" 2>/dev/null)"
  else echo ok; fi
}
sv_n=0; sv_jok=no; sv_dok=no
for sv_a do
  sv_n=$((sv_n + 1))
  case $sv_a in
  journal)
    if ! command -v journalctl >/dev/null 2>&1; then sv_r=notinstalled; else
      sv_r=notfound
      for sv_f in /var/log/journal/*/system.journal /run/log/journal/*/system.journal; do
        if [ -r "$sv_f" ]; then sv_r=ok; break; fi
        if [ -e "$sv_f" ]; then sv_r="denied:$(stat -c %U:%G:%a -- "$sv_f" 2>/dev/null)"; fi
      done
    fi
    [ "$sv_r" = ok ] && sv_jok=yes
    printf '@@SV-P %s %s\n' "$sv_n" "$sv_r" ;;
  docker)
    if ! command -v docker >/dev/null 2>&1; then sv_r=notinstalled
    elif docker version --format '{{.Server.Version}}' >/dev/null 2>&1; then sv_r=ok; sv_dok=yes
    else sv_r="denied:$(stat -L -c %U:%G:%a -- /var/run/docker.sock 2>/dev/null)"; fi
    printf '@@SV-P %s %s\n' "$sv_n" "$sv_r" ;;
  id:*)
    sv_i=${sv_a#id:}
    if [ "$sv_dok" = yes ]; then
      if sv_x=$(docker inspect --format '{{.Name}}' "$sv_i" 2>/dev/null); then
        printf '@@SV-P %s docker %s\n' "$sv_n" "${sv_x#/}"
      else printf '@@SV-P %s gone\n' "$sv_n"; fi
    elif [ "$sv_jok" = yes ] && [ -n "$(journalctl --quiet --no-pager --lines=1 --output=short-unix "CONTAINER_ID_FULL=$sv_i" 2>/dev/null)" ]; then
      printf '@@SV-P %s journald\n' "$sv_n"
    else printf '@@SV-P %s nodocker\n' "$sv_n"; fi ;;
  compose:*)
    sv_c=${sv_a#compose:}
    if [ "$sv_dok" = yes ]; then
      docker ps -a --no-trunc --filter "label=com.docker.compose.project=$sv_c" --format '{{.ID}} {{.Names}}' 2>/dev/null | head -n 64 | while read -r sv_x sv_y; do printf '@@SV-C %s %s %s\n' "$sv_n" "$sv_x" "$sv_y"; done
      printf '@@SV-P %s docker\n' "$sv_n"
    elif [ "$sv_jok" = yes ]; then
      journalctl -F CONTAINER_NAME 2>/dev/null | while read -r sv_y; do case $sv_y in "$sv_c"-*|"$sv_c"_*) printf '@@SV-C %s - %s\n' "$sv_n" "$sv_y";; esac; done | head -n 64
      printf '@@SV-P %s journald\n' "$sv_n"
    else printf '@@SV-P %s nodocker\n' "$sv_n"; fi ;;
  file:*)
    sv_p=${sv_a#file:}
    sv_r=$(sv_state "$sv_p")
    if [ "$sv_r" = ok ]; then sv_r="ok $(stat -L -c %s -- "$sv_p" 2>/dev/null)"; fi
    printf '@@SV-P %s %s\n' "$sv_n" "$sv_r" ;;
  esac
done
"#;

/// What to ask the probe about for one component.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Want {
    Unit(String),
    Container(String),
    Compose(String),
    File(String),
    None(NotReadable),
}

/// A component's wants on one host.
#[derive(Debug, Clone)]
pub(super) struct Item {
    pub app: String,
    pub component_id: String,
    pub component: String,
    pub want: Want,
}

/// The components of `scope` with what to read for each, by host. A
/// component off any host (a web endpoint, a provider) has no log here.
pub(super) fn wanted(
    app: &App,
    scope: &LogScope,
    named: &[NamedFile],
) -> CmdResult<BTreeMap<String, Vec<Item>>> {
    let components = {
        let db = app.state.db.lock().unwrap();
        match scope {
            LogScope::App { app_id } => db.list_components(app_id),
            LogScope::Component { component_id } => db.get_component(component_id).map(|c| vec![c]),
        }
        .map_err(|e| db_err("monitoring", e))?
    };
    // The stored files come after the passed ones; an access log is a log.
    let named = &super::named::with_stored(app, &[super::named::LOG, super::named::ACCESS], named);
    let mut hosts: BTreeMap<String, Vec<Item>> = BTreeMap::new();
    let mut app_names: BTreeMap<String, String> = BTreeMap::new();
    for component in &components {
        let Some(host) = component.host_id.clone() else {
            continue;
        };
        let app_name = app_names
            .entry(component.app_id.clone())
            .or_insert_with(|| {
                let db = app.state.db.lock().unwrap();
                db.get_app(&component.app_id)
                    .map(|a| a.name)
                    .unwrap_or_default()
            })
            .clone();
        let item = |want| Item {
            app: app_name.clone(),
            component_id: component.id.clone(),
            component: component.name.clone(),
            want,
        };
        let list = hosts.entry(host).or_default();
        for want in wants_of(component) {
            list.push(item(want));
        }
        for file in named.iter().filter(|f| f.component_id == component.id) {
            list.push(item(match check_path(&file.path) {
                Ok(()) => Want::File(file.path.clone()),
                Err(message) => Want::None(NotReadable::Refused { message }),
            }));
        }
    }
    Ok(hosts)
}

/// A named path is absolute, without NUL or control characters (the probe
/// and the tail speak in lines), and passes the builders' own checks.
pub(crate) fn check_path(path: &str) -> Result<(), String> {
    if path.chars().any(char::is_control) {
        return Err("the path holds a control character".into());
    }
    file_command(path, 0, 1)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn wants_of(component: &ComponentRecord) -> Vec<Want> {
    let Some((_, locator)) = collect::locator(component) else {
        return vec![Want::None(NotReadable::Refused {
            message: "the stored locator does not pass the checks".into(),
        })];
    };
    match locator {
        Locator::Unit(unit) if valid_unit_name(&unit) => vec![Want::Unit(unit)],
        Locator::Container(id) => vec![Want::Container(id)],
        Locator::Compose(name) if valid_container_name(&name) => vec![Want::Compose(name)],
        Locator::Site {
            server: SiteServer::Nginx,
            ..
        } => NGINX_LOGS
            .iter()
            .map(|p| Want::File(p.to_string()))
            .collect(),
        Locator::Site {
            server: SiteServer::Caddy,
            ..
        } => vec![
            Want::Unit("caddy.service".into()),
            Want::File(CADDY_ACCESS_LOG.into()),
        ],
        Locator::Port(_) | Locator::Comm(_) => vec![Want::None(NotReadable::NoKnownLog)],
        Locator::Unit(_) | Locator::Compose(_) => vec![Want::None(NotReadable::Refused {
            message: "the stored locator does not pass the checks".into(),
        })],
    }
}

/// The sources of `items` on `host_id`, each with whether it can be read:
/// one probe exec, or none when the host would need the user.
pub(super) async fn resolve(
    app: &Arc<App>,
    host_id: &str,
    items: &[Item],
    cancel: watch::Receiver<bool>,
) -> Vec<LogSourceView> {
    if let Access::NeedsUser(message) = collect::access(app, host_id) {
        let reason = NotReadable::NeedsUser { message };
        return items
            .iter()
            .map(|item| {
                view(
                    host_id,
                    item,
                    placeholder(&item.want),
                    Some(reason.clone()),
                    None,
                )
            })
            .collect();
    }
    let args = probe_args(items);
    let answer = match app.state.connection(host_id).await {
        Ok(conn) => remote::oneshot(&conn, PROBE_SCRIPT, &args, PROBE_TIMEOUT, cancel)
            .await
            .map_err(|e| crate::state::to_core("read the log sources", e).message),
        Err(e) => Err(e.message),
    };
    match answer {
        Ok(text) => from_probe(host_id, items, &args, &text),
        Err(message) => {
            let reason = NotReadable::Failed { message };
            items
                .iter()
                .map(|i| view(host_id, i, placeholder(&i.want), Some(reason.clone()), None))
                .collect()
        }
    }
}

/// The probe's arguments: `journal` and `docker` first, then one per want.
fn probe_args(items: &[Item]) -> Vec<String> {
    let mut args = vec!["journal".to_string(), "docker".to_string()];
    for item in items {
        match &item.want {
            Want::Container(id) => args.push(format!("id:{id}")),
            Want::Compose(name) => args.push(format!("compose:{name}")),
            Want::File(path) => args.push(format!("file:{path}")),
            Want::Unit(_) | Want::None(_) => args.push("-".into()),
        }
    }
    args
}

/// Answers by argument number, and the containers of Compose answers.
type Answers = (
    BTreeMap<usize, String>,
    BTreeMap<usize, Vec<(String, String)>>,
);

fn parse_probe(text: &str) -> Answers {
    let mut answers = BTreeMap::new();
    let mut containers: BTreeMap<usize, Vec<(String, String)>> = BTreeMap::new();
    for line in text.lines() {
        let mut words = line.splitn(3, ' ');
        let tag = words.next();
        let Some(n) = words.next().and_then(|w| w.parse::<usize>().ok()) else {
            continue;
        };
        let rest = words.next().unwrap_or("").to_string();
        match tag {
            Some("@@SV-P") => {
                answers.insert(n, rest);
            }
            Some("@@SV-C") => {
                if let Some((id, name)) = rest.split_once(' ') {
                    let list = containers.entry(n).or_default();
                    if list.len() < MAX_COMPOSE_CONTAINERS && valid_container_name(name) {
                        list.push((id.to_string(), name.to_string()));
                    }
                }
            }
            _ => {}
        }
    }
    (answers, containers)
}

fn from_probe(host_id: &str, items: &[Item], args: &[String], text: &str) -> Vec<LogSourceView> {
    let (answers, containers) = parse_probe(text);
    let answer = |n: usize| answers.get(&n).map(String::as_str).unwrap_or("");
    let journal = match answer(1) {
        "" => Some(NotReadable::Failed {
            message: "the probe gave no answer".into(),
        }),
        state => state_reason(state, Program::Journal),
    };
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let n = i + 3;
        debug_assert!(args.len() >= n);
        match &item.want {
            Want::None(reason) => out.push(view(
                host_id,
                item,
                placeholder(&item.want),
                Some(reason.clone()),
                None,
            )),
            Want::Unit(unit) => out.push(view(
                host_id,
                item,
                SourceSpec::Unit { unit: unit.clone() },
                journal.clone(),
                None,
            )),
            Want::File(path) => {
                let words: Vec<&str> = answer(n).split(' ').collect();
                let spec = SourceSpec::File { path: path.clone() };
                let size = words.get(1).and_then(|w| w.parse().ok());
                let reason = match words.first().copied().unwrap_or("") {
                    "" => Some(NotReadable::Failed {
                        message: "the probe gave no answer".into(),
                    }),
                    state => state_reason(state, Program::File),
                };
                out.push(view(host_id, item, spec, reason, size));
            }
            Want::Container(id) => {
                let (spec, reason) = container_answer(id, answer(n));
                out.push(view(host_id, item, spec, reason, None));
            }
            Want::Compose(project) => {
                let found = containers.get(&n).cloned().unwrap_or_default();
                let by_docker = answer(n) == "docker";
                if found.is_empty() {
                    let reason = match answer(n) {
                        "nodocker" => NotReadable::NeedsDockerAccess,
                        _ => NotReadable::NotFound,
                    };
                    let spec = SourceSpec::Docker {
                        container: project.clone(),
                    };
                    out.push(view(host_id, item, spec, Some(reason), None));
                }
                for (_, name) in found {
                    let spec = if by_docker {
                        SourceSpec::Docker { container: name }
                    } else {
                        SourceSpec::JournalContainerName { name }
                    };
                    out.push(view(host_id, item, spec, None, None));
                }
            }
        }
    }
    out.truncate(MAX_SOURCES);
    out
}

fn container_answer(id: &str, answer: &str) -> (SourceSpec, Option<NotReadable>) {
    let by_id = SourceSpec::Docker {
        container: id.to_string(),
    };
    let mut words = answer.split(' ');
    match words.next().unwrap_or("") {
        "docker" => match words.next().filter(|n| valid_container_name(n)) {
            Some(name) => (
                SourceSpec::Docker {
                    container: name.to_string(),
                },
                None,
            ),
            None => (by_id, None),
        },
        "journald" => (SourceSpec::JournalContainerId { id: id.to_string() }, None),
        "gone" => (by_id, Some(NotReadable::Gone)),
        "nodocker" => (by_id, Some(NotReadable::NeedsDockerAccess)),
        _ => (
            by_id,
            Some(NotReadable::Failed {
                message: "the probe gave no answer".into(),
            }),
        ),
    }
}

/// The spec shown for a want that was not probed.
fn placeholder(want: &Want) -> SourceSpec {
    match want {
        Want::Unit(unit) => SourceSpec::Unit { unit: unit.clone() },
        Want::Container(id) => SourceSpec::Docker {
            container: id.clone(),
        },
        Want::Compose(name) => SourceSpec::Docker {
            container: name.clone(),
        },
        Want::File(path) => SourceSpec::File { path: path.clone() },
        Want::None(_) => SourceSpec::File {
            path: String::new(),
        },
    }
}

/// What the UI shows for `spec`.
pub(super) fn label(spec: &SourceSpec) -> String {
    match spec {
        SourceSpec::Unit { unit } => format!("journal {unit}"),
        SourceSpec::JournalContainerId { id } => {
            format!("journal container {}", &id[..id.len().min(12)])
        }
        SourceSpec::JournalContainerName { name } => format!("journal container {name}"),
        SourceSpec::Docker { container } => format!("docker {container}"),
        SourceSpec::File { path } if path.is_empty() => "no log".into(),
        SourceSpec::File { path } => path.clone(),
    }
}

fn view(
    host_id: &str,
    item: &Item,
    spec: SourceSpec,
    not_readable: Option<NotReadable>,
    size: Option<u64>,
) -> LogSourceView {
    LogSourceView {
        host_id: host_id.to_string(),
        app: item.app.clone(),
        component_id: item.component_id.clone(),
        component: item.component.clone(),
        label: label(&spec),
        spec,
        size,
        reason: not_readable.as_ref().map(NotReadable::sentence),
        not_readable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(want: Want) -> Item {
        Item {
            app: "Shop".into(),
            component_id: "c1".into(),
            component: "web".into(),
            want,
        }
    }

    #[test]
    fn a_probe_answer_says_per_source_what_can_be_read_and_why_not() {
        let id = "a".repeat(64);
        let items = [
            item(Want::Unit("nginx.service".into())),
            item(Want::File("/var/log/nginx/access.log".into())),
            item(Want::Container(id.clone())),
            item(Want::Compose("shop".into())),
            item(Want::None(NotReadable::NoKnownLog)),
        ];
        let args = probe_args(&items);
        assert_eq!(args[0..2], ["journal", "docker"]);
        let text = "@@SV-P 1 denied:root:systemd-journal:640\n@@SV-P 2 denied:root:docker:660\n\
                    @@SV-P 4 denied:www-data:adm:640\n@@SV-P 5 journald\n\
                    @@SV-C 6 - shop-web-1\n@@SV-C 6 - bad;name\n@@SV-P 6 journald\n";
        let views = from_probe("h1", &items, &args, text);
        let reasons: Vec<Option<String>> = views.iter().map(|v| v.reason.clone()).collect();
        assert_eq!(
            reasons[0].as_deref(),
            Some("Not readable: the journal needs group systemd-journal (or adm)")
        );
        assert_eq!(reasons[1].as_deref(), Some("Not readable: needs group adm"));
        assert_eq!(views[2].spec, SourceSpec::JournalContainerId { id });
        assert_eq!(
            views[3].spec,
            SourceSpec::JournalContainerName {
                name: "shop-web-1".into()
            }
        );
        assert_eq!(views[4].not_readable, Some(NotReadable::NoKnownLog));
        assert_eq!(views.len(), 5);
    }

    #[test]
    fn a_named_path_with_a_newline_or_relative_is_refused() {
        assert!(check_path("/var/log/app.log").is_ok());
        assert!(check_path("var/log/app.log").is_err());
        assert!(check_path("/var/log/a\nb").is_err());
        assert!(check_path("/var/log/a\0b").is_err());
    }
}
