//! The preflight before a run (WF-PROD-23), as the UI lists it: blockers in the inspector's
//! "Before this can run" panel, warnings and notes inside the run confirmation. Pure: the
//! backend's findings are ordered, grouped and worded here.

use senvakara_app::workflow::{Level, PreflightItem};

/// One finding as the UI lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRow {
    pub level: Level,
    /// "attention" | "idle": the shape of the level.
    pub tone: &'static str,
    /// "Blocks the run" | "Warning" | "Note"
    pub word: &'static str,
    /// The node or host it is about, or "This workflow".
    pub place: String,
    pub text: String,
    /// The node it is about, "" when none: picking the row selects it.
    pub node_id: String,
    /// It asks for the sudo password: the password field takes the focus.
    pub sudo: bool,
}

/// (tone, word) of a level.
pub fn level_word(level: Level) -> (&'static str, &'static str) {
    match level {
        Level::Blocker => ("attention", "Blocks the run"),
        Level::Warning => ("attention", "Warning"),
        Level::Info => ("idle", "Note"),
    }
}

/// The findings in the order they are read: by level (blockers, warnings, notes), within a
/// level the workflow-wide ones first, then host by host in the order hosts first appear, and
/// otherwise as the backend listed them. `host_name` and `node_name` give the names shown.
pub fn check_rows(
    items: &[PreflightItem],
    host_name: impl Fn(&str) -> Option<String>,
    node_name: impl Fn(&str) -> Option<String>,
) -> Vec<CheckRow> {
    let mut hosts: Vec<&str> = Vec::new();
    for item in items {
        if let Some(host) = item.host_id.as_deref() {
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
    }
    let group = |item: &PreflightItem| {
        item.host_id
            .as_deref()
            .and_then(|h| hosts.iter().position(|x| *x == h))
            .map_or(0, |i| i + 1)
    };
    let mut sorted: Vec<&PreflightItem> = items.iter().collect();
    sorted.sort_by_key(|item| (item.level, group(item)));
    sorted
        .into_iter()
        .map(|item| {
            let (tone, word) = level_word(item.level);
            let node = item.node_id.as_deref().and_then(&node_name);
            let host = item
                .host_id
                .as_deref()
                .map(|h| host_name(h).unwrap_or_else(|| "A host no longer in Hosts".to_string()));
            CheckRow {
                level: item.level,
                tone,
                word,
                place: node.or(host).unwrap_or_else(|| "This workflow".to_string()),
                text: item.message.clone(),
                node_id: item.node_id.clone().unwrap_or_default(),
                sudo: matches!(item.code, "sudo_password" | "sudo_rejected"),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(
        level: Level,
        host: Option<&str>,
        node: Option<&str>,
        code: &'static str,
    ) -> PreflightItem {
        PreflightItem {
            host_id: host.map(String::from),
            node_id: node.map(String::from),
            level,
            code,
            message: format!("{code}."),
        }
    }

    fn names(id: &str) -> Option<String> {
        match id {
            "h1" => Some("Fedora".into()),
            "h2" => Some("Ubuntu".into()),
            "n1" => Some("Install Docker".into()),
            _ => None,
        }
    }

    #[test]
    fn blockers_come_first_then_warnings_then_notes_grouped_by_host() {
        let items = [
            item(Level::Info, Some("h2"), None, "ports_unchecked"),
            item(Level::Warning, Some("h2"), None, "disk_low"),
            item(Level::Blocker, Some("h1"), None, "unreachable"),
            item(Level::Warning, Some("h1"), Some("n1"), "memory_low"),
            item(Level::Blocker, None, None, "sudo_password"),
            item(Level::Warning, Some("h2"), None, "port_in_use"),
        ];
        let rows = check_rows(&items, names, names);
        let order: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.word, r.text.trim_end_matches('.')))
            .collect();
        assert_eq!(
            order,
            [
                ("Blocks the run", "sudo_password"),
                ("Blocks the run", "unreachable"),
                // Hosts in the order they first appear in the report: Ubuntu, then Fedora.
                ("Warning", "disk_low"),
                ("Warning", "port_in_use"),
                ("Warning", "memory_low"),
                ("Note", "ports_unchecked"),
            ]
        );
    }

    #[test]
    fn a_row_names_its_node_else_its_host_else_the_workflow() {
        let items = [
            item(Level::Warning, Some("h1"), Some("n1"), "memory_low"),
            item(Level::Blocker, Some("h1"), None, "unreachable"),
            item(Level::Blocker, None, None, "no_actions"),
            item(Level::Blocker, Some("gone"), None, "unknown_host"),
        ];
        let rows = check_rows(&items, names, names);
        let places: Vec<&str> = rows.iter().map(|r| r.place.as_str()).collect();
        assert_eq!(
            places,
            [
                "This workflow",
                "Fedora",
                "A host no longer in Hosts",
                "Install Docker"
            ]
        );
        assert_eq!(rows[3].node_id, "n1");
        assert!(rows[0].node_id.is_empty());
    }

    #[test]
    fn every_level_has_a_word_and_a_shape_and_sudo_findings_are_marked() {
        for level in [Level::Blocker, Level::Warning, Level::Info] {
            let (tone, word) = level_word(level);
            assert!(!tone.is_empty() && !word.is_empty());
        }
        let items = [
            item(Level::Blocker, Some("h1"), None, "sudo_rejected"),
            item(Level::Blocker, None, None, "sudo_password"),
            item(Level::Warning, Some("h1"), None, "sudo_unchecked"),
        ];
        let rows = check_rows(&items, names, names);
        let sudo: Vec<bool> = rows.iter().map(|r| r.sudo).collect();
        assert_eq!(sudo, [true, true, false]);
    }
}
