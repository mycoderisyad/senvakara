//! Access check for the WF-PROD real-host scenarios: signs in to the two
//! throw-away test hosts by their names in Hosts and prints what kind of
//! system each one is. Read-only on the hosts.
//!
//! Works on a copy of the app database (as `vnc_probe` does), so a running
//! Senvakara is not disturbed; sign-in uses the credentials already saved in
//! Credential Manager. It refuses any host whose name does not start with
//! `vps-test-`, so it can never touch a real machine.
//!
//! Run: cargo run -p senvakara-app --example wf_prod_probe

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{anyhow, bail, Context, Result};
use senvakara_app::AppState;

/// The only hosts this probe may sign in to.
const PREFIX: &str = "vps-test-";

/// One read-only round: system, kernel, memory, disk, who we are, sudo and
/// the tools later scenarios lean on.
const SURVEY: &str = r#"
. /etc/os-release 2>/dev/null
echo "os      $ID $VERSION_ID ($PRETTY_NAME)"
echo "arch    $(uname -m)  kernel $(uname -r)"
echo "user    $(id -un) uid=$(id -u)"
echo "memory  $(awk '/MemTotal/ {printf "%d MB", $2/1024}' /proc/meminfo), swap $(awk '/SwapTotal/ {printf "%d MB", $2/1024}' /proc/meminfo)"
echo "disk    $(df -P -h / | awk 'NR==2 {print $4 " free of " $2}')"
for tool in apt-get dnf systemctl sudo docker ufw firewall-cmd sshd setsid sha256sum; do
  if command -v "$tool" >/dev/null 2>&1; then echo "tool    $tool yes"; else echo "tool    $tool no"; fi
done
echo "selinux $(getenforce 2>/dev/null || echo none)"
"#;

fn side(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

/// Copies the app database and its WAL side files to a scratch file.
fn copy_database() -> Result<PathBuf> {
    let source =
        PathBuf::from(std::env::var("APPDATA")?).join("dev.senvakara.desktop/senvakara.db");
    let copy = std::env::temp_dir().join("senvakara-wf-prod-probe.db");
    std::fs::copy(&source, &copy).context("copy app database")?;
    for suffix in ["-wal", "-shm"] {
        if side(&source, suffix).exists() {
            std::fs::copy(side(&source, suffix), side(&copy, suffix))
                .context("copy app database side file")?;
        }
    }
    Ok(copy)
}

#[tokio::main]
async fn main() -> Result<()> {
    let copy = copy_database()?;
    let state = AppState::open(copy.clone())?;
    let hosts: Vec<_> = state
        .db
        .lock()
        .unwrap()
        .list_hosts()?
        .into_iter()
        .filter(|host| host.display_name.starts_with(PREFIX) && host.ssh.is_some())
        .collect();
    if hosts.is_empty() {
        bail!("no host named {PREFIX}* is registered in Hosts");
    }

    let mut failed = 0;
    for host in &hosts {
        println!("== {}", host.display_name);
        let started = Instant::now();
        let outcome = async {
            let conn = state
                .connection(&host.id)
                .await
                .map_err(|e| anyhow!("{e:?}"))?;
            println!("signed in after {:?}", started.elapsed());
            let out = conn
                .exec(&["sh", "-c", SURVEY])
                .await
                .map_err(|e| anyhow!("{e:?}"))?;
            print!("{}", String::from_utf8_lossy(&out.stdout));
            anyhow::Ok(())
        }
        .await;
        if let Err(e) = outcome {
            failed += 1;
            println!("FAILED: {e:#}");
        }
    }

    drop(state);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(side(&copy, suffix));
    }
    if failed > 0 {
        bail!(
            "{failed} of {} test hosts could not be reached",
            hosts.len()
        );
    }
    Ok(())
}
