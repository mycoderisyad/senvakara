# Module test harness

Tests every bundled workflow module (`crates/workflow/modules/`) the way the plan's
"Verifikasi" section asks: `bash -n` and shellcheck over all scripts, then, per module, in a
fresh systemd container of Debian 12, Debian 13, Ubuntu 22.04, Ubuntu 24.04, Rocky Linux 9 and
Fedora 44 (each module only on the systems its `os` list names, ADR-035):

```text
key.sh (deploy modules) -> check (10) -> [guarded: prepare (0) -> arm] -> apply (0) -> check (0)
  -> [guarded: rollback by the armed timer -> check (10) -> prepare -> arm -> apply -> check (0)]
  -> apply again (0) + check (0) + nothing changed -> health (as the user, no sudo)
  -> remove (0) -> check (10) and health (stopped, absent or failed)
```

| Path | What it is |
|---|---|
| `cases/<category>/<id>.json` | One test case per host module. **Adding a module means adding its case file, nothing else.** |
| `run.sh` | Container runner (bash + Docker). |
| `lint.sh` | Static checks: syntax, shellcheck, the script contract, a case per module, version bumps. |
| `images/Dockerfile`, `images/Dockerfile.rhel` | The stand-in for a fresh VPS, one image per system (Debian and Ubuntu; Rocky 9 and Fedora). |
| `../../crates/workflow/examples/module_case/` | Turns cases into the exact files the app uploads (see "How it mirrors the app"). |
| `../../.github/workflows/modules.yml` | CI: lint when a pull request touches the workflow crate, the launch code or the harness; container tests when the catalog or harness changes. |

## Running it

Needs Linux with Docker (privileged containers allowed, cgroup v2) and, unless `--scripts-dir`
is given, cargo.

```sh
tools/module-test/lint.sh
tools/module-test/run.sh                                   # every case on every system its module lists
tools/module-test/run.sh --system rocky:9 --module database.postgresql   # RHEL family: rocky:9 or fedora:44
tools/module-test/run.sh --system debian:12 --module database.redis   # one module, one system
tools/module-test/run.sh --module app.adminer --keep       # leave the container for a look
```

Output goes to `target/module-test/`: `logs/<system>/<module>.log` (every step with its exit
status, timing and output, the health batch output, the idempotence diff), `summary.tsv` and
`summary.md` (module x system: `pass`, `fail` with the step and reason, `skip` with the reason).
`run.sh` exits non-zero when any case fails, including a host module that has no case.

### On Windows (WSL)

Build the scripts with cargo on Windows, run the containers in WSL, both on the same checkout:

```sh
cargo run -p senvakara-workflow --example module_case -- emit-all tools/module-test/cases target/module-test-out
wsl -e bash tools/module-test/run.sh --system debian:12 --module database.redis \
    --scripts-dir target/module-test-out --out target/module-test
```

(In WSL use the `/mnt/<drive>/...` form of the paths.) `--scripts-dir` makes the runner use
those files instead of calling cargo, so CI and a local run use the same runner. (A Windows
checkout has CRLF in `module.toml` and `compose.yml`; `include_str!` embeds them with LF, so the
emitted files are the same as on Linux.)

## Case files

```json
{
  "module": "database.redis",
  "params": {},
  "secrets": {},
  "skip": null,
  "skip_on": [],
  "expect_health": "running",
  "notes": "Redis from packages.redis.io on localhost."
}
```

| Key | Required | Meaning |
|---|---|---|
| `module` | yes | Module id; the file must be `cases/<category>/<name>.json`. |
| `params` | no (`{}`) | Node settings as the graph holds them. Checked with `check_params` and the graph rules (`validate`); a bad value fails the whole emit. |
| `secrets` | no (`{}`) | Test values of `secret` settings, by setting name. They become Credential Manager style references in the node and reach the host only in the stdin secret block. Never real credentials. |
| `scripts` | no | The node's own script edits (`check.sh`, `apply.sh`, ...), used instead of the bundled file as the app does. `automation.custom_script` needs it. |
| `source` | for `source` modules | Settings of the GitHub repository node a deploy module takes its source from (`repo`, `branch`). |
| `skip` | yes (`null`) | `null`, or a sentence saying why the module cannot run in a container at all. |
| `skip_on` | no (`[]`) | Systems (`debian:13`, `rocky:9`, `fedora:44`, ...) the case is not run on; say why in `notes`. A system the module's `os` list does not name is skipped without this. |
| `skip_steps` | no | Steps left out, with the reason in `notes`: `check`, `apply`, `recheck`, `rollback`, `reapply`, `idempotence`, `health`, `remove`, `after_remove`. Leaving out `apply` leaves out everything after the first check. `ps_secrets` accepts a secret seen in `ps` (only for a vendor process the module cannot change; say which in `notes`). |
| `expect_health` | when the module has `health.sh` | `running`, `degraded`, `stopped`, `unknown`, `absent` or `failed`: the state the probe must report after the second apply (monitoring modules: right away). `stopped` also accepts `absent` and `failed`, which count as stopped everywhere `stopped` did. `null` for modules without `health.sh`. |
| `expect_check` | no (`10`) | Exit status of the first `check.sh` on a fresh system. `0` only when a fresh image already has what the module sets up; apply then still runs, to prove it changes nothing. |
| `needs` | no (`[]`) | Modules applied first in the same container with their own cases; `"docker"` is short for `runtime.docker` (all `app.*` modules). A needed module's `uploads` must be declared by this case too (`monitoring.hub` declares the agent binary): they are uploaded from this case's files. |
| `notes` | yes | One sentence: what the case covers and why anything is skipped. |
| `uploads` | no (`{}`) | Files uploaded into the module folder next to the module's own, mode 0600, as the app uploads the agent binary for `monitoring.agent`: file name to `env:VAR` (a file the runner names; the case is skipped while `VAR` is unset) or `fixture:<file>` (in `tools/module-test/fixtures/`). A string setting `@sha256:<name>` or `@version:<name>` becomes that file's SHA-256 or the second word of what `<file> version` prints, the values the app fills in. |
| `runs` | no (`[]`) | Further runs, each `{name, when, params, replace, expect_check, expect_apply, expect_recheck, unchanged}`: `when` is `before` (the first check) or `after_health`; `params` override the case's; `replace` writes fixtures as root (0755) at absolute paths first; apply and the second check run only with their expected status; `unchanged` compares the idempotence snapshot before and after. Not for guarded modules. |
| `remove_keeps` | no (`[]`) | Paths that must still exist after `remove.sh` and that its output must name (data it never deletes). |

Unknown keys are an error. `emit-all` also fails on: two cases for one module, a case for a
module that runs nothing on a host, a `needs` without a case, a secret given under `params`.

## How it mirrors the app

| App (`crates/app/src/wfrun/`) | Harness |
|---|---|
| Script head: `preamble(without_secrets(params))`, `source_exports`, `session_exports`, `SV_MODULE_DIR` (`remote.rs` `run_node`, `remove.rs`) | The same crate functions, in `module_case`; the node is checked by `validate` on a one-host workflow, so `needs_root` (including `root_switch`) comes from the real rules. |
| Session: signed-in user, port, key or password | `svtest`, port 22, key sign-in (`SV_SESSION_AUTH=key`). |
| Run folder `~/.cache/senvakara/run-<id>/` (0700), script files `<node>-<n>-<name>.sh` (0700), module files in `<node>-files/` (0600) over SFTP | The same paths and modes, written with `docker exec` as `svtest`. |
| `sudo -k -S -p '' --` with the password line on stdin, `setsid -w bash -c LAUNCHER`, script stdin `</dev/null` | The same argv, quoted the same way, run with `bash -c` as `svtest` (what sshd does with the command line). `SUDO`, `LAUNCHER`, `LAUNCHER_WITH_SECRETS` and `KILL_GROUP` are read out of the app's Rust sources by `module_case`, not copied. |
| Secret block after the password line (`secrets.rs`) | `secret_block` with a fresh nonce; the runner asserts no secret (nor the sudo password) is in any uploaded file, in `ps` output sampled every 0.5 s during each step, or in a step's output. |
| Timeout: `KILL_GROUP` through sudo on the process group in the pidfile | The same, after the module's `timeout_secs`. |
| Guarded modules: `prepare.sh`, then `ARM` (systemd-run timer with `rollback.sh`), apply under `[guard] apply_secs`, check, sign-in proof, `DISARM` (`guard.rs`, `remote/node.rs`; amended 2026-12-04) | `ARM`/`DISARM` text from `guard.rs`. The sign-in proof cannot happen in a container, so the first apply is left armed and the timer's service is started at once: `rollback.sh` must restore the old state (check back at 10, `.ran` marker, backup removed). Then apply again with a new guard unit and disarm, as a later run would. |
| Health: `host_exports` then `probe_head(params, wait)` in `batch_script` on `bash -s` as the user, no sudo, no secrets; 90 s wait after an apply | The same batch, as `svtest` without the password; parsed like `parse_batch` (every health word, `absent` and `failed` included); the probe must print exactly one `SV_HEALTH` line. |
| Script variants and host facts (ADR-035): `resolve_script` picks `<base>.<pm>.sh` or the base file for the host's package manager, and `host_exports` puts `SV_HOST_PKG`, `SV_HOST_OS_ID`, `SV_HOST_OS_VERSION` and `SV_HOST_INIT` in front of every script and probe | For every system the module's `os` list names, `module_case` writes `<module>/<system>/` (`debian-12`, `rocky-9`, `fedora-44`, ...) with the scripts `resolve_script` (the crate's own function) picks for that system's package manager and the same `SV_HOST_*` lines (`SV_HOST_OS_VERSION` is the major, `9` for Rocky; `SV_HOST_INIT` is `systemd`). |
| `check_os` against `/etc/os-release` | `Manifest::supports_os` decides which systems run; the runner checks the container really is that system (the RHEL family by major version). |

Before the steps the runner opens one TCP connection to port 22, because on a real host the
app's own SSH session keeps sshd running (Ubuntu 22.10+ starts it by socket activation, and
`sshd -T` fails until `/run/sshd` exists), and makes `/` a shared mount as systemd does on a real
host (node exporter's `rslave` mount needs it).

Differences: no SSH and no SFTP (docker exec instead), no PAM session, so no `XDG_RUNTIME_DIR`
or user systemd; the run folder is not removed after a run (the container is); the sign-in proof
of guarded modules is replaced as described above; the app skips `apply.sh` when the first check
says 0, the harness still runs it.

Idempotence: before the second apply the runner records installed packages (name, version,
status), enabled units and the SHA-256 of every file under `/etc`, `/usr/local/bin`,
`/usr/share/keyrings` and `/opt/senvakara` (three levels, so app data volumes are not compared),
and compares after. Rewriting a file with the same content passes; a changed file, package or
unit fails the case. It does not see changes elsewhere (for example `/var/lib`) or a restarted
service.

## The test images

`images/Dockerfile.rhel` builds Rocky Linux 9 (`rockylinux:9`) and Fedora 44 (`fedora:44`, a pinned
release, never `latest` or rawhide): the base image plus `systemd`, `systemd-pam`, `dbus`, `sudo`,
`openssh-server` (enabled), `tzdata`, `iproute`, `procps-ng`, `kmod`, `util-linux`, `findutils`,
`gawk`, with `dnf` (4 on Rocky, 5 on Fedora) and an empty metadata cache. As on Debian, `gnupg2` is
not there on purpose (the Docker and nginx modules install it when `gpg` is missing); `curl` comes
with the base images, as on cloud images. The signed-in test user is made with the group `wheel`
(Debian: `sudo`). There is no SELinux inside the container, so SELinux outcomes of the RHEL-family
scripts are "not tested" here; only a real VPS proves them (WF-PROD-30).

The Debian/Ubuntu image:

`images/Dockerfile`: the distribution's Docker base image plus `systemd`, `systemd-sysv`, `dbus`,
`libpam-systemd`, `sudo`, `openssh-server`, `ca-certificates`, `tzdata`, `iproute2`, `procps` and
`kmod`, without recommended packages, apt lists removed. That is what every Debian 12/13 and
Ubuntu 22.04/24.04 server has and what the app itself relies on (sshd, sudo, systemd with D-Bus
so the user can ask `systemctl`). Left out on purpose: `curl`, `wget`, `gnupg`, `python3`.
Ubuntu cloud images ship them, but Debian minimal and several provider images do not, so a
module that needs one must install it. Apt lists are empty, like a long-lived VPS with stale
ones, so a module must run `apt-get update` before it installs.

Containers run `--privileged --cgroupns=private` with `/run` and `/run/lock` on tmpfs:
systemd as PID 1 under cgroup v2 needs to manage its cgroup tree, and Docker Engine inside the
container (all `app.*` modules) needs privileged anyway. `/var/lib/docker` and
`/var/lib/containerd` are anonymous volumes (overlay on overlay does not work) removed with the
container. Privileged means kernel-wide settings are shared with the Docker host: that is why
`security.swap_file` stops after its first check. Network sysctls are per network namespace, so
`security.sysctl_hardening` only changes the container.

## Lint

`lint.sh` runs `bash -n` and shellcheck (`--shell=bash`, all severities) over every `*.sh` in
the catalog and in this folder, with shellcheck from `PATH` or, with `MODULE_LINT_DOCKER=1` or
none installed, the pinned image `koalaman/shellcheck:v0.10.0`.

Excluded everywhere: SC2154 (SV_* come from the preamble), SC1091 (`/etc/os-release` is on the
host), SC2016 (modules write `$` text into config files and pass single-quoted programs to
`bash -c` and awk on purpose). Single reviewed findings are listed in `ALLOW` in `lint.sh`, each
with its reason; anything new fails.

Contract checks: no `set -x`; `health.sh` prints `SV_HEALTH` with one of the six states (the four
and `absent`, `failed`), ends
with `exit 0`, uses no sudo, and outside `monitoring` runs no curl, wget or docker; `check.sh`
runs no package, service, file, user, firewall, sysctl or compose change and redirects only to
`/dev/null`/stderr; `remove.sh` deletes no volume or `/var/lib` data; every host module has a
case and every case a module; with `--base <ref>`, a module whose files changed bumped its
`version` (CI passes the pull request base).

## CI and cost

`.github/workflows/modules.yml`:

- `lint` on a pull request that touches `crates/workflow/`, `crates/app/src/wfrun/`, `tools/module-test/` or the workflow file (about a minute: checkout, shellcheck image pull, lint).
- `agent` builds the Linux agent for x86_64 (cargo-zigbuild, as `release.yml`) when the
  containers job runs; the containers job downloads it and names it in `MODULE_TEST_AGENT_BIN`
  for the `monitoring.agent` case.
- `containers` (matrix of the six systems, in parallel; a module is only tested on the systems its `os` list names) when a pull request touches the catalog,
  the harness, the example or the launch code, and by manual dispatch (optionally with module
  ids). A pull request that changes only some module folders tests only those modules. Each job
  builds the `module_case` example (cached), emits the scripts, builds its image, runs the cases
  and uploads `logs/` and `summary.md` as an artifact; the table also goes to the job summary.

Cost, from the first local run (2 CPUs, 3 GB WSL2, home connection): the 25 modules without
Docker took 20 to 40 minutes per system, the 10 Docker app cases about 35 minutes on Debian 12
(1.5 to 6.5 minutes each, Docker Engine installed inside every container). So the whole catalog
is roughly 60 to 80 runner minutes per system: about 4 to 5 runner hours for a full run of all
four systems, about 1 to 1.5 hours of wall time because they run in parallel. The job timeout is
150 minutes. A pull request that changes one module costs a few minutes per system.

## Limits

- One container per case: no case tests modules together, except `needs`.
- Health is checked once, after the second apply, not after the first.
- Services that refuse to run in a container (time sync daemons) and anything that needs a
  real account (GitHub, Cloudflare) cannot be tested here; see the cases' `notes`.
