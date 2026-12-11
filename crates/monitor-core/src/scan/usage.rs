//! The live read of resource use for a set of components on one host
//! (MON-IMPL-13): one shell script per interval, run as `sh -c` in one SSH
//! exec, that prints the host snapshot of [`crate::procfs::LINUX_COMMAND`],
//! the cgroup files ([`crate::cgroup::FILES`]) of every unit, container and
//! Compose project, and `/proc/<pid>/stat` with `VmRSS` for every process
//! of a bare process's tree.
//!
//! The script is a fixed prelude of shell functions plus one call per
//! component. Each call's only argument is a checked [`Locator`], quoted
//! with [`shell_quote`] (a port is a plain number), so no caller text is
//! ever read by the shell. The prelude reads only; `docker ps` is the one
//! command that asks Docker, for a Compose project's members.

use serde::{Deserialize, Serialize};

use crate::cgroup::{detect, CgroupVersion, Usage, FILES};
use crate::logquery::shell_quote;
use crate::procfs::{
    parse_linux, parse_proc_stat, parse_vm_rss, ProcSample, Snapshot, LINUX_COMMAND,
};

use super::locator::Locator;
use super::sections::{marker, split, Section};

/// Shell functions every usage script starts with. Fixed text.
const PRELUDE: &str = r#"exec </dev/null
cg() {
  if [ -n "$1" ] && [ -d "$1" ]; then
    for f in FILES; do echo "@@F $f"; cat "$1/$f" 2>/dev/null; done
  else
    echo '@@GONE'
  fi
}
unit_cg() {
  d=/sys/fs/cgroup/system.slice/$1
  if [ ! -d "$d" ]; then
    p=$(systemctl show -p ControlGroup --value -- "$1" 2>/dev/null)
    if [ -n "$p" ]; then d=/sys/fs/cgroup$p; else d=; fi
  fi
  cg "$d"
}
ctr_cg() {
  d=/sys/fs/cgroup/system.slice/docker-$1.scope
  [ -d "$d" ] || d=/sys/fs/cgroup/docker/$1
  cg "$d"
}
compose_cg() {
  ids=$(docker ps -q --no-trunc --filter "label=com.docker.compose.project=$1" 2>/dev/null) || { echo '@@DENIED'; return; }
  [ -n "$ids" ] || { echo '@@GONE'; return; }
  for id in $ids; do echo "@@MEMBER $id"; ctr_cg "$id"; done
}
tree() {
  [ -n "$1" ] || { echo '@@GONE'; return; }
  for p in $(ps -e -o pid= -o ppid= 2>/dev/null | awk -v r="$1" 'BEGIN{n=split(r,a," ");for(i=1;i<=n;i++)k[a[i]]=1}{pp[$1]=$2}END{c=1;while(c){c=0;for(x in pp)if(!(x in k)&&(pp[x] in k)){k[x]=1;c=1}}for(x in k)print x}' | head -n 500); do
    echo "@@P $p"; cat /proc/$p/stat 2>/dev/null; grep '^VmRSS:' /proc/$p/status 2>/dev/null
  done
}
port_tree() {
  l=$(ss -H -ltnp "sport = :$1" 2>/dev/null)
  [ -n "$l" ] || { echo '@@GONE'; return; }
  r=$(printf '%s\n' "$l" | grep -o 'pid=[0-9]*' | cut -d= -f2 | grep -vx 1 | sort -un | tr '\n' ' ')
  [ -n "$r" ] || { echo '@@NOPID'; return; }
  tree "$r"
}
comm_tree() {
  tree "$(pgrep -x -- "$1" 2>/dev/null | tr '\n' ' ')"
}
echo '@@USE 1'
echo "@@CLK $(getconf CLK_TCK 2>/dev/null)"
echo "@@UPTIME $(cut -d' ' -f1 /proc/uptime 2>/dev/null)"
echo '@@MOUNTS'
grep -E '^[^ ]+ [^ ]+ cgroup2? ' /proc/self/mounts 2>/dev/null | head -n 100
echo '@@HOST'
"#;

/// The script for `targets`, in that order. A site has no resource use of
/// its own: its block reads as [`TargetRead::NotMeasured`].
pub fn usage_script(targets: &[Locator]) -> String {
    let mut script = PRELUDE.replace("FILES", &FILES.join(" "));
    script.push_str(LINUX_COMMAND);
    script.push('\n');
    for (index, target) in targets.iter().enumerate() {
        script.push_str(&format!("echo '@@C {index}'\n"));
        let call = match target {
            Locator::Unit(name) => format!("unit_cg {}", shell_quote(name)),
            Locator::Container(id) => format!("ctr_cg {}", shell_quote(id)),
            Locator::Compose(project) => format!("compose_cg {}", shell_quote(project)),
            Locator::Port(port) => format!("port_tree {port}"),
            Locator::Comm(name) => format!("comm_tree {}", shell_quote(name)),
            Locator::Site { .. } => "echo '@@NOTMEASURED'".to_string(),
        };
        script.push_str(&call);
        script.push('\n');
    }
    script.push_str("echo '@@END'\n");
    script
}

/// What one component's block said.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "read")]
pub enum TargetRead {
    /// The cgroup of a unit or a container.
    Cgroup { usage: Box<Usage> },
    /// The containers of a Compose project, by full id.
    Members { members: Vec<(String, Usage)> },
    /// Every process of a bare process's tree.
    Processes { processes: Vec<ProcSample> },
    /// Not there: a stopped unit, a removed container, a project with no
    /// running container, a port nobody listens on.
    Gone,
    /// `docker ps` was refused, so a project's members are unknown.
    Denied,
    /// The port is open but its process belongs to another user, or only
    /// systemd (pid 1) holds it for socket activation.
    NoPid,
    /// A kind with no resource use of its own (a site).
    NotMeasured,
    /// The block is missing: the output was cut.
    Missing,
}

/// The whole output of a usage script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRead {
    /// Clock ticks per second of the host, for process CPU time.
    pub clk_tck: Option<u64>,
    /// `/proc/uptime`: the host's own clock for rates, which does not
    /// include the network's delay.
    pub uptime_secs: Option<f64>,
    pub cgroup: CgroupVersion,
    pub host: Snapshot,
    /// One entry per target, in the order given to [`usage_script`].
    pub targets: Vec<TargetRead>,
}

fn cgroup_usage(lines: &[&str]) -> Usage {
    let mut files: Vec<(&str, String)> = Vec::new();
    for line in lines {
        if let Some(name) = marker(line, "F") {
            files.push((name, String::new()));
        } else if let Some((_, text)) = files.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    Usage::from_files(files.iter().map(|(name, text)| (*name, text.as_str())))
}

fn processes(lines: &[&str]) -> Vec<ProcSample> {
    let mut out = Vec::new();
    let mut stat = None;
    let mut rss = None;
    let flush = |out: &mut Vec<ProcSample>, stat: &mut Option<_>, rss: &mut Option<u64>| {
        if let Some(stat) = stat.take() {
            out.push(ProcSample::new(&stat, rss.take()));
        }
        *rss = None;
    };
    for line in lines {
        if marker(line, "P").is_some() {
            flush(&mut out, &mut stat, &mut rss);
        } else if line.starts_with("VmRSS:") {
            rss = parse_vm_rss(line);
        } else if stat.is_none() {
            stat = parse_proc_stat(line);
        }
    }
    flush(&mut out, &mut stat, &mut rss);
    out
}

fn members(lines: &[&str]) -> Vec<(String, Usage)> {
    let mut out = Vec::new();
    let mut current: Option<(String, Vec<&str>)> = None;
    for line in lines {
        if let Some(id) = marker(line, "MEMBER") {
            if let Some((id, block)) = current.take() {
                if !block.iter().any(|l| marker(l, "GONE").is_some()) {
                    out.push((id, cgroup_usage(&block)));
                }
            }
            current = Some((id.to_string(), Vec::new()));
        } else if let Some((_, block)) = current.as_mut() {
            block.push(line);
        }
    }
    if let Some((id, block)) = current {
        if !block.iter().any(|l| marker(l, "GONE").is_some()) {
            out.push((id, cgroup_usage(&block)));
        }
    }
    out
}

fn target(locator: &Locator, block: Option<&Section>) -> TargetRead {
    let Some(block) = block else {
        return TargetRead::Missing;
    };
    let lines = block.lines.as_slice();
    let has = |name: &str| lines.iter().any(|line| marker(line, name).is_some());
    if has("NOTMEASURED") {
        return TargetRead::NotMeasured;
    }
    if has("DENIED") {
        return TargetRead::Denied;
    }
    if has("NOPID") {
        return TargetRead::NoPid;
    }
    match locator {
        Locator::Compose(_) => {
            let members = members(lines);
            if members.is_empty() {
                TargetRead::Gone
            } else {
                TargetRead::Members { members }
            }
        }
        _ if has("GONE") => TargetRead::Gone,
        Locator::Unit(_) | Locator::Container(_) => TargetRead::Cgroup {
            usage: Box::new(cgroup_usage(lines)),
        },
        Locator::Port(_) | Locator::Comm(_) => {
            let processes = processes(lines);
            if processes.is_empty() {
                TargetRead::Gone
            } else {
                TargetRead::Processes { processes }
            }
        }
        Locator::Site { .. } => TargetRead::NotMeasured,
    }
}

/// Parses the output of [`usage_script`] for the same `targets`. Never
/// fails: a block that is missing reads as [`TargetRead::Missing`].
pub fn parse_usage(text: &str, targets: &[Locator]) -> UsageRead {
    // `@@C <i>` lines: the name is `C` and the index its argument, so the
    // blocks are found by a pass of their own.
    let mut blocks: Vec<Option<Section>> = vec![None; targets.len()];
    let mut current: Option<usize> = None;
    let mut head: Vec<&str> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(index) = marker(line, "C") {
            current = index
                .parse::<usize>()
                .ok()
                .filter(|i| *i < targets.len() && blocks[*i].is_none());
            if let Some(i) = current {
                blocks[i] = Some(Section::default());
            }
            continue;
        }
        if marker(line, "END").is_some() {
            current = None;
            continue;
        }
        match current {
            Some(i) => blocks[i]
                .get_or_insert_with(Section::default)
                .lines
                .push(line),
            None => head.push(line),
        }
    }
    let head_text = head.join("\n");
    let sections = split(&head_text, &["USE", "CLK", "UPTIME", "MOUNTS", "HOST"]);
    let arg = |name: &str| {
        sections
            .iter()
            .find(|(seen, _)| *seen == name)
            .map(|(_, section)| section.arg)
    };
    let lines = |name: &str| {
        sections
            .iter()
            .find(|(seen, _)| *seen == name)
            .map(|(_, section)| section.lines.join("\n"))
            .unwrap_or_default()
    };
    UsageRead {
        clk_tck: arg("CLK")
            .and_then(|text| text.parse().ok())
            .filter(|t| *t > 0),
        uptime_secs: arg("UPTIME")
            .and_then(|text| text.parse::<f64>().ok())
            .filter(|secs| secs.is_finite() && *secs > 0.0),
        cgroup: detect(&lines("MOUNTS")),
        host: parse_linux(&lines("HOST")),
        targets: targets
            .iter()
            .zip(&blocks)
            .map(|(locator, block)| target(locator, block.as_ref()))
            .collect(),
    }
}
