//! What panels are called: header titles, icons, the picker entries and the list summary.

use senvakara_app::HostView;
use serde_json::Value;

use super::availability::{route_text, trusted};
use super::{DeviceView, Shell, Spec};

fn host_name(hosts: &[HostView], id: &str) -> String {
    hosts
        .iter()
        .find(|host| host.id == id)
        .map(|host| host.display_name.clone())
        .unwrap_or_else(|| "a removed host".into())
}

fn device_name(devices: &[DeviceView], route_id: &str) -> String {
    devices
        .iter()
        .find(|device| device.record.route_id == route_id)
        .map(|device| format!("{} ({})", device.record.display_name, route_text(device)))
        .unwrap_or_else(|| "a forgotten phone".into())
}

/// What the header of a panel says.
pub fn panel_title(spec: &Spec, hosts: &[HostView], devices: &[DeviceView]) -> String {
    match spec {
        Spec::Terminal { title, .. } => title.clone(),
        Spec::Desktop { host_id } => format!("Desktop of {}", host_name(hosts, host_id)),
        Spec::Files { host_id } => format!("Files on {}", host_name(hosts, host_id)),
        Spec::Rdp { host_id } => format!("Remote Desktop of {}", host_name(hosts, host_id)),
        Spec::Mirror { route_id } => format!("Screen of {}", device_name(devices, route_id)),
        Spec::Logcat { route_id } => format!("Logcat of {}", device_name(devices, route_id)),
        Spec::Unavailable { panel_type, .. } => format!("Unavailable panel ({panel_type})"),
    }
}

/// The view that draws a panel, which is also its icon.
pub fn panel_kind(spec: &Spec) -> &'static str {
    match spec {
        Spec::Terminal { .. } | Spec::Unavailable { .. } => "terminal",
        Spec::Mirror { .. } => "mirror",
        Spec::Logcat { .. } => "logcat",
        Spec::Desktop { .. } | Spec::Rdp { .. } => "desktop",
        Spec::Files { .. } => "files",
    }
}

/// The kind of panel a picker entry opens, which is also the section it is listed under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Terminal,
    Files,
    Desktop,
    /// Remote Desktop hosts, through the embedded client.
    Rdp,
    Screen,
    Logcat,
}

impl Section {
    /// Every section, in the order the picker lists them.
    pub const ALL: [Section; 6] = [
        Section::Terminal,
        Section::Files,
        Section::Desktop,
        Section::Rdp,
        Section::Screen,
        Section::Logcat,
    ];

    /// The title of the section, and the start of an entry's full label.
    pub fn word(self) -> &'static str {
        match self {
            Section::Terminal => "Terminal",
            Section::Files => "Files",
            Section::Desktop => "Desktop",
            Section::Rdp => "RDP",
            Section::Screen => "Screen",
            Section::Logcat => "Logcat",
        }
    }

    /// The panel kind, for the icon (the same keys as [`panel_kind`]).
    pub fn kind(self) -> &'static str {
        match self {
            Section::Terminal => "terminal",
            Section::Files => "files",
            Section::Desktop | Section::Rdp => "desktop",
            Section::Screen => "mirror",
            Section::Logcat => "logcat",
        }
    }
}

/// One thing an empty panel can become.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelOption {
    pub section: Section,
    /// What the entry is called under its section title: "PowerShell", "SSH to Fedora".
    pub name: String,
    pub spec: Spec,
}

impl PanelOption {
    fn new(section: Section, name: impl Into<String>, spec: Spec) -> Self {
        Self {
            section,
            name: name.into(),
            spec,
        }
    }

    /// The full name, as the closed picker shows it: "Terminal: PowerShell".
    pub fn label(&self) -> String {
        format!("{}: {}", self.section.word(), self.name)
    }
}

/// Everything an empty panel can become, in the order the choices are numbered. A tmux entry
/// carries an empty session name: the name is made when the panel is added.
pub fn panel_options(
    hosts: &[HostView],
    devices: &[DeviceView],
    distros: &[String],
) -> Vec<PanelOption> {
    let mut options = vec![PanelOption::new(
        Section::Terminal,
        "PowerShell",
        Spec::Terminal {
            title: "PowerShell".into(),
            shell: Shell::Windows,
        },
    )];
    for distro in distros {
        options.push(PanelOption::new(
            Section::Terminal,
            format!("WSL {distro}"),
            Spec::Terminal {
                title: format!("WSL {distro}"),
                shell: Shell::Wsl(Some(distro.clone())),
            },
        ));
    }
    // A Remote Desktop host needs no connection beforehand: its panel settles the certificate
    // and the password itself.
    for host in hosts.iter().filter(|host| host.rdp.is_some()) {
        options.push(PanelOption::new(
            Section::Rdp,
            host.display_name.as_str(),
            Spec::Rdp {
                host_id: host.id.clone(),
            },
        ));
    }
    let ssh = |host: &&HostView| !host.is_local && host.rdp.is_none() && trusted(host);
    for host in hosts.iter().filter(ssh) {
        let name = &host.display_name;
        options.push(PanelOption::new(
            Section::Terminal,
            format!("SSH to {name}"),
            Spec::Terminal {
                title: format!("SSH {name}"),
                shell: Shell::Ssh {
                    host_id: host.id.clone(),
                    tmux: None,
                },
            },
        ));
        if host
            .capabilities
            .get("tmux")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            options.push(PanelOption::new(
                Section::Terminal,
                format!("tmux on {name} (survives disconnects)"),
                Spec::Terminal {
                    title: format!("tmux {name}"),
                    shell: Shell::Ssh {
                        host_id: host.id.clone(),
                        tmux: Some(String::new()),
                    },
                },
            ));
        }
        options.push(PanelOption::new(
            Section::Files,
            name.as_str(),
            Spec::Files {
                host_id: host.id.clone(),
            },
        ));
        options.push(PanelOption::new(
            Section::Desktop,
            name.as_str(),
            Spec::Desktop {
                host_id: host.id.clone(),
            },
        ));
    }
    for device in devices {
        let name = format!("{} ({})", device.record.display_name, route_text(device));
        let route_id = device.record.route_id.clone();
        options.push(PanelOption::new(
            Section::Screen,
            name.as_str(),
            Spec::Mirror {
                route_id: route_id.clone(),
            },
        ));
        options.push(PanelOption::new(
            Section::Logcat,
            name,
            Spec::Logcat { route_id },
        ));
    }
    options
}

/// One line naming the panels of a saved workspace.
pub fn summary(slots: &[Option<Spec>], hosts: &[HostView], devices: &[DeviceView]) -> String {
    let names: Vec<String> = slots
        .iter()
        .flatten()
        .map(|spec| panel_title(spec, hosts, devices))
        .collect();
    if names.is_empty() {
        "No panels".into()
    } else {
        names.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_always_offers_local_shells() {
        let options = panel_options(&[], &[], &["Ubuntu".to_string()]);
        let labels: Vec<String> = options.iter().map(PanelOption::label).collect();
        assert_eq!(labels, ["Terminal: PowerShell", "Terminal: WSL Ubuntu"]);
    }
}
