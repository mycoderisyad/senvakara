//! `guard` mode: the probe's own way into the host while a guarded change
//! is tested. Two unpooled connections (`AppState::connect_fresh`) are
//! opened before anything changes and never carry workflow traffic: every
//! observation and every sabotage goes through the first, the second waits
//! in reserve.
//!
//! The sabotage blocks NEW SSH connections to one port with an nftables
//! table of its own (`inet sv_probe_guard`), which neither firewalld nor the
//! modules' scripts know about: firewalld (nftables backend) and its
//! `--reload` replace only firewalld's own tables. The rule matches only a
//! TCP segment whose flags are exactly SYN (a connection being opened), so
//! the segments of an established connection (the lifelines, the run's own
//! pooled connection) never match, with or without a conntrack entry. It
//! expires by itself twice over: the port sits in a set element with a
//! kernel timeout, and a transient systemd timer deletes the whole table a
//! little later. [`Sabotage`] removes it through the lifeline when dropped,
//! also on an error or a panic.

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use senvakara_adapters_ssh::{ExecEnd, ExecEvent, ExecLimits, SshConnection};
use senvakara_app::App;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::lab::Lab;

/// The nftables table of the sabotage (family `inet`).
pub(crate) const TABLE: &str = "sv_probe_guard";
/// The transient systemd unit that deletes [`TABLE`] as a second net.
const UNBLOCK_UNIT: &str = "sv-probe-unblock";
/// Where the guard keeps its state on the host (`crates/app/src/wfrun/guard.rs`).
pub(crate) const GUARD_ROOT: &str = "/var/lib/senvakara/guard";
/// The drop-in `security.ssh_hardening` writes.
pub(crate) const DROP_IN: &str = "/etc/ssh/sshd_config.d/00-senvakara-hardening.conf";

/// Puts the sabotage in place: `@PORT@` blocked for `@SECS@` s by the set
/// element, the table deleted after `@NET@` s by a transient timer.
const BLOCK: &str = r#"set -e
nft=$(command -v nft) || { echo "nft is missing" >&2; exit 3; }
systemctl stop sv-probe-unblock.timer 2>/dev/null || true
systemctl reset-failed sv-probe-unblock.timer sv-probe-unblock.service 2>/dev/null || true
"$nft" -f - <<EOF
table inet sv_probe_guard
delete table inet sv_probe_guard
table inet sv_probe_guard {
  set blocked {
    type inet_service
    flags timeout
  }
  chain input {
    type filter hook input priority -50; policy accept;
    iifname != "lo" tcp dport @blocked tcp flags & (fin | syn | rst | ack) == syn counter reject with tcp reset
  }
}
add element inet sv_probe_guard blocked { @PORT@ timeout @SECS@s }
EOF
systemd-run --quiet --unit=sv-probe-unblock --on-active=@NET@s --timer-property=AccuracySec=1s /bin/sh -c "$nft delete table inet sv_probe_guard 2>/dev/null; true"
"$nft" list table inet sv_probe_guard
"#;

/// Takes the sabotage away; prints `gone` when the table is no more.
const UNBLOCK: &str = r#"nft delete table inet sv_probe_guard 2>/dev/null
systemctl stop sv-probe-unblock.timer 2>/dev/null
if nft list table inet sv_probe_guard >/dev/null 2>&1; then echo still; else echo gone; fi
"#;

/// Two unpooled root shells on the host, the second in reserve.
pub(crate) struct Lifeline {
    rt: Handle,
    app: Arc<App>,
    host_id: String,
    conns: Vec<Arc<SshConnection>>,
    current: Cell<usize>,
    /// Signed in as root: commands run without sudo.
    root: bool,
    sudo: Option<String>,
}

impl Lifeline {
    /// Opens both lifelines to test host `host` on the port Hosts names.
    pub fn open(lab: &Lab, host: usize) -> Result<Lifeline> {
        let host_id = lab.hosts[host].clone();
        let mut conns = Vec::new();
        for n in 1..=2 {
            let conn = lab
                .backend
                .block_on(async {
                    tokio::time::timeout(
                        Duration::from_secs(45),
                        lab.app.state.connect_fresh(&host_id, None),
                    )
                    .await
                })
                .with_context(|| format!("lifeline {n}: no answer in 45 s"))?
                .with_context(|| format!("lifeline {n}: sign-in failed"))?;
            conns.push(conn);
        }
        let mut life = Lifeline {
            rt: lab.backend.handle().clone(),
            app: lab.app.clone(),
            host_id,
            conns,
            current: Cell::new(0),
            root: true,
            sudo: None,
        };
        let uid = life.exec_plain(&life.conns[0], "id -u")?;
        if uid.trim() != "0" {
            life.root = false;
            life.sudo = Some(
                std::env::var("SV_PROBE_SUDO_PASSWORD")
                    .context("not signed in as root and SV_PROBE_SUDO_PASSWORD is not set")?,
            );
        }
        let (code, _) = life.sh("true", 30)?;
        if code != 0 {
            bail!("the lifeline cannot run commands as root (exit {code})");
        }
        Ok(life)
    }

    /// How many lifelines are still open.
    pub fn alive(&self) -> usize {
        self.conns.iter().filter(|c| !c.is_closed()).count()
    }

    pub fn is_root(&self) -> bool {
        self.root
    }

    fn exec_plain(&self, conn: &SshConnection, script: &str) -> Result<String> {
        let out = self.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(30), conn.exec(&["sh", "-c", script])).await
        })??;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn exec_root(&self, conn: &SshConnection, script: &str, secs: u64) -> Result<(u32, String)> {
        let line = self.sudo.as_ref().map(|p| format!("{p}\n"));
        let mut argv: Vec<&str> = Vec::new();
        if line.is_some() {
            argv.extend(["sudo", "-k", "-S", "-p", "", "--"]);
        }
        argv.extend(["sh", "-c", script]);
        let mut out = Vec::new();
        let report = self.rt.block_on(conn.exec_stream(
            &argv,
            line.as_deref().map(str::as_bytes),
            ExecLimits {
                timeout: Duration::from_secs(secs),
                drain: Duration::from_secs(2),
            },
            watch::channel(false).1,
            |event| match event {
                ExecEvent::Stdout(b) | ExecEvent::Stderr(b) => out.extend_from_slice(&b),
            },
            || async {},
        ))?;
        let text = String::from_utf8_lossy(&out).into_owned();
        match report.end {
            ExecEnd::Exited(code) => Ok((code, text)),
            other => bail!("the command ended as {other:?}"),
        }
    }

    /// Runs `script` as root through the lifeline in use, within `secs`;
    /// returns its exit status and output (stdout and stderr together). When
    /// that lifeline is gone it says so loudly and moves to the reserve.
    pub fn sh(&self, script: &str, secs: u64) -> Result<(u32, String)> {
        loop {
            let i = self.current.get();
            let conn = self.conns.get(i).context(
                "BOTH LIFELINES ARE GONE: recover the host through the provider console (see the recovery block printed at the start)",
            )?;
            match self.exec_root(conn, script, secs) {
                Ok(done) => return Ok(done),
                Err(e) if conn.is_closed() => {
                    println!(
                        "  !!!! lifeline {} is gone ({e:#}); switching to the reserve",
                        i + 1
                    );
                    self.current.set(i + 1);
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Like [`Lifeline::sh`] with a 90 s limit, output only.
    pub fn text(&self, script: &str) -> Result<String> {
        Ok(self.sh(script, 90)?.1)
    }

    /// Signs in on a brand-new connection (Hosts' address, `port` or Hosts'
    /// port), runs `true` and closes it: the proof that SSH lets a new
    /// client in.
    pub fn new_sign_in(&self, port: Option<u16>, secs: u64) -> Result<()> {
        self.rt.block_on(async {
            let conn = tokio::time::timeout(
                Duration::from_secs(secs),
                self.app.state.connect_fresh(&self.host_id, port),
            )
            .await
            .context("no answer")??;
            let out = tokio::time::timeout(Duration::from_secs(20), conn.exec(&["true"])).await;
            let _ = conn.close().await;
            out.context("no answer to `true`")??;
            anyhow::Ok(())
        })
    }

    /// Blocks new SSH connections to `port` for `secs` s (see the module
    /// docs). The returned guard removes the block when dropped.
    pub fn block_new_ssh(&self, port: u16, secs: u32) -> Result<Sabotage<'_>> {
        let script = BLOCK
            .replace("@PORT@", &port.to_string())
            .replace("@SECS@", &secs.to_string())
            .replace("@NET@", &(secs + 30).to_string());
        // From here on the block may exist, so the guard object exists too.
        let sabotage = Sabotage {
            life: self,
            port,
            removed: false,
        };
        let (code, out) = self.sh(&script, 60)?;
        if code != 0 {
            bail!(
                "the sabotage could not be placed (exit {code}): {}",
                out.trim()
            );
        }
        println!(
            "  sabotage on: new TCP connections to port {port} are refused for at most {secs} s (nft table inet {TABLE}; {UNBLOCK_UNIT}.timer deletes it after {} s)",
            secs + 30
        );
        Ok(sabotage)
    }

    pub fn close(self) {
        for conn in &self.conns {
            let _ = self.rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), conn.close()).await
            });
        }
    }
}

/// The block on new SSH connections, while it may be in place.
pub(crate) struct Sabotage<'a> {
    life: &'a Lifeline,
    pub port: u16,
    removed: bool,
}

impl Sabotage<'_> {
    /// Takes the block away; true when the table is gone from the host.
    pub fn remove(&mut self) -> Result<bool> {
        let out = self.life.text(UNBLOCK)?;
        let gone = out.trim().ends_with("gone");
        self.removed |= gone;
        Ok(gone)
    }
}

impl Drop for Sabotage<'_> {
    fn drop(&mut self) {
        if self.removed {
            return;
        }
        match self.remove() {
            Ok(true) => println!("  sabotage on port {} removed on the way out", self.port),
            other => println!(
                "  !!!! THE SABOTAGE ON PORT {} MAY STILL BE IN PLACE ({}). It expires by itself within minutes; to remove it now, as root on the host: nft delete table inet {TABLE}",
                self.port,
                match other {
                    Ok(_) => "the table is still listed".to_string(),
                    Err(e) => format!("{e:#}"),
                }
            ),
        }
    }
}

/// What to type in the provider's console when both lifelines are gone.
pub(crate) fn print_recovery(drop_in: Option<&str>) {
    println!("  ---- manual recovery (provider console, as root), if both lifelines die ----");
    println!("  # 1. the probe's own block on new SSH connections (expires by itself anyway):");
    println!("  nft delete table inet {TABLE}");
    println!("  # 2. let SSH through firewalld again (or stop firewalld altogether):");
    println!("  firewall-cmd --add-service=ssh; firewall-cmd --add-port=22/tcp   # or: systemctl stop firewalld");
    println!("  # 3. sshd back on port 22 with the drop-in from before the probe:");
    match drop_in {
        Some(text) => {
            println!("  cat > {DROP_IN} <<'EOF'");
            for line in text.lines() {
                println!("  {line}");
            }
            println!("  EOF");
        }
        None => println!("  rm -f {DROP_IN}"),
    }
    println!("  restorecon -v {DROP_IN} /etc/ssh/sshd_config; sshd -t && systemctl restart sshd");
    println!("  # 4. a pending guard restores by itself; its state and backups are in:");
    println!("  systemctl list-timers --all 'sv-guard-*'; ls -la {GUARD_ROOT}/");
    println!("  #    e.g. {GUARD_ROOT}/<unit>/sshd_config, drop-in, etc-firewalld (the backups apply.sh wrote)");
    println!("  ---------------------------------------------------------------------------");
}
