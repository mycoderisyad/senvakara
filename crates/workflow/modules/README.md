# Bundled module catalog

Every folder `modules/<category>/<id>/` with a `module.toml` is one module; `build.rs`
embeds all of its files and `Catalog::bundled()` checks them (plan WF §2, ADR-029/030/031,
ADR-033). The format, the scripts and the compose files are written in-house: steps follow
the vendor's own documentation (named in `docs_url`), nothing is copied or fetched from
other platforms, and no third-party logo or branding ships with a module. Every node uses one
of Senvakara's own drawings (see "Icons"): each brand that was read forbids a recoloured or
modified mark, asks for permission, or published no usable terms, and the rule when in doubt
is not to bundle. The brands, their terms and the deciding sentences are in the review table
`apps/senvakara/resources/BRAND_GLYPHS.md`.

## Files

| File | Runs as | Contract |
|---|---|---|
| `module.toml` | — | id `category.name`, name, summary, version (bump on every script change), `os = ["debian>=12", "ubuntu>=22.04"]`, `needs`, `timeout_secs`, `params`, `docs_url`, `icon` (see "Icons"), `[service]`, `[[outputs]]`, `min_memory_mb`, `listens` and `risk` (see the sections below), and `source` for a node that takes its source from another node (see below) |
| `key.sh` | root when `needs` has `root` | Modules with a `source` only. Runs before `check.sh`. Creates the module's deploy key if it is missing and changes nothing else. Prints exactly one line on stdout, `SV_DEPLOY_KEY ssh-ed25519 <base64> <comment>` (comment optional, `[A-Za-z0-9._@-]`, up to 64 characters); messages go to stderr |
| `check.sh` | root when `needs` has `root` | Read-only. Exit 0 = up to date, 10 = needs apply; any other status fails the step. Prints one short sentence saying why |
| `apply.sh` | same | Idempotent: running it twice changes nothing the second time. Must leave `check.sh` at exit 0 |
| `health.sh` | **the signed-in user, never sudo** | Read-only, on demand only. Ends with exactly one line `SV_HEALTH <running\|degraded\|stopped\|unknown\|absent\|failed> <detail>` and exits 0 (`absent` and `failed`: see "Service and node actions"). May wait up to `$SV_HEALTH_WAIT` seconds for the service to come up (0 on demand, up to 90 right after an apply); otherwise answers within a few seconds. Uses bash, coreutils and `systemctl` only (no curl, no docker CLI: the user may not be in the docker group). A TCP probe: `timeout 2 bash -c ': >/dev/tcp/127.0.0.1/PORT'` |
| `remove.sh` | same as apply | Started only by the user's explicit, confirmed Remove. Undoes what `apply.sh` added (service, packages, repository, compose project) but **never deletes data**: it prints where data was left |
| `prepare.sh` | root | Guarded modules only (ADR-031, amended 2026-12-04). Runs after `check.sh` said 10 and before the rollback is armed: installs what the change needs and changes nothing that can cut access (no rule, no sshd setting, no sign-in). Idempotent |
| `rollback.sh` | root | Guarded modules only (ADR-031) |
| other files (`compose.yml`, ...) | — | Uploaded with the scripts into the private run folder; scripts find them in `$SV_MODULE_DIR` (read-only copy, removed after the run) |

## Settings

- Every parameter reaches the scripts as `SV_<NAME>`. Ordinary values are `export` lines at
  the top of the script file. `secret` values (kept in Credential Manager, ADR-033) are never
  written to the script file or argv: the launcher receives them on stdin and exports them
  before the script starts. Scripts must not echo a secret, must not use `set -x`, and write
  secrets only into files of mode 0600. `health.sh` never receives secrets.
- Health states: `running` = it serves; `degraded` = up but not fully (unit active while its
  port is silent, still starting, one of two ports answers); `stopped` = not running, failed,
  or not installed (an app whose port stays silent counts as stopped); `unknown` = cannot tell
  without root. Right after an apply, `stopped` fails the step. A module that is not installed must report `stopped` (or `absent`), never `unknown`; the test harness checks this after `remove.sh`.
- Amended 2026-12-04: a `text` or `multiline` setting whose value a script runs as a command (`bash -c`, `sh -c`, `eval`, `source`) or an executor runs (`adb shell`) carries `executes = true`; the catalog refuses a bundled script that runs an unflagged setting that way. A value of such a setting from an imported file waits for review like an imported script (ADR-040). Flagged today: `deployment.github_deploy` `command` and `android.device_shell` `command`.
- Engine names (`SV_SESSION_*`, `SV_GUARD_*`, `SV_MODULE_DIR`, `SV_HEALTH_WAIT`,
  `SV_SOURCE_*`, `SV_DEPLOY_KEY`, `SV_HOST_*`, `SV_IN_*`, and `out_` for outputs) cannot be
  parameter names.
- Every script, health probes included, also gets the host's system from its cached facts
  (ADR-035): `SV_HOST_PKG` (`apt`, `dnf`, `apk`, `pacman`, `zypper`, or empty), `SV_HOST_OS_ID`,
  `SV_HOST_OS_VERSION` and `SV_HOST_INIT` (`systemd` or the name of process 1), empty when not
  known. Prefer a variant (below) to branching on them.

## Script variants per package manager (ADR-035, WF-PROD-27)

- Next to `<base>.sh` a module may ship `<base>.apt.sh` and/or `<base>.dnf.sh`, for base `key`, `prepare`,
  `check`, `apply`, `health`, `remove` or `rollback` (flat file names, embedded like any file). A
  variant needs its base file; any other `*.sh` name is refused.
- On a host whose facts say `pkg = dnf` (or `apt`) the script is chosen in this order: the
  node's own edit of the variant file, the bundled variant file, the node's edit of the base
  file (only when the module ships no variant for that package manager), the bundled base
  file. When a node's edit of the base file is passed over for a bundled variant, the run log
  and the inspector say so. A run records the variant (`base`, `apt`, `dnf`) per step.
- `os` still decides where a module may run. It accepts `<os-release ID>>=<VERSION_ID>` for
  any id, so `fedora>=40`, `rhel>=9`, `rocky>=9`, `almalinux>=9` and `centos>=9` work like
  `debian>=12`.
- A module that lists a dnf-family system (`fedora`, `rhel`, `rocky`, `almalinux`, `centos`)
  must ship a `.dnf.sh` variant of every base script that calls `apt`, `apt-get`, `apt-cache`,
  `apt-key`, `dpkg`, `dpkg-query` or `ufw` outside comments and `echo`/`printf` lines. The
  catalog refuses it otherwise, and so does `lint.sh`.

## Service and node actions (ADR-038, WF-PROD-29)

A module that installs a long-running service names it in an optional `[service]` table, so a
node can be started, stopped and restarted with fixed, reviewed scripts of the app (no command
is ever built from the manifest):

```toml
[service]                 # a systemd unit
kind = "systemd"
unit = "redis-server"     # letters, digits and :_.@- ; never starts with -
units = { dnf = "redis" } # optional: the unit's name with another package manager (apt, dnf)
details = ["service", "ports"]  # optional detail probes: service ports container db res fw journal

[service]                 # a bundled Docker app
kind = "compose"
project = "sv-adminer"    # the compose file's `name:`
dir = "/opt/senvakara/apps/adminer"   # exactly /opt/senvakara/apps/<name>
```

- `systemd` takes `unit` (and `units`), never `project`/`dir`; `compose` takes `project` and
  `dir`, never `unit`. Only bundled `ssh_script` modules that are not monitors carry it.
- Start, Stop and Restart run as root with the unit (or folder and project) as separate
  arguments, 120 s at most; Stop and Restart need the user's confirmation. After a Start or
  Restart the node's `health.sh` may wait up to 30 s for `running`.
- `health.sh` of a module with `[service]` prints `SV_HEALTH absent <detail>` when the
  package, unit or compose project is not on the host (`systemctl cat <unit>` fails, or
  `/opt/senvakara/apps/<id>/compose.yml` is missing) and `SV_HEALTH failed <detail>` when
  systemd reports the unit failed. Both count as `stopped` everywhere `stopped` did (after an
  apply, after Remove, in Watch); node states read them as Not installed and Failed. Put the
  absent check first, right after `wait=`, in the same shape as the bundled modules.

## Icons (ADR-039, WF-PROD-32)

An optional `icon = "own:<name>"` picks one of Senvakara's own drawings (`apps/senvakara/ui/icons`,
including `own/`); `icon = "brand:<slug>"` is accepted by the catalog for a brand glyph that passed the
review, but none exists today (`BRANDS` in `apps/senvakara/src/workflows/icons.rs` is empty). The name
after the colon is lowercase letters, digits and `-`, at most 32 characters. A module without a
key, or with a key the app has no picture for, shows its category's icon. Do not add a third-party
logo: a glyph needs a `BRANDS` row, a notice entry and an entry in `BRAND_GLYPHS.md`, and a test fails
without them.

## Detail probes (ADR-038, WF-PROD-33)

`details` names what a node's card and inspector may show besides its health. The probes are
fixed scripts of the app (`crates/workflow/src/detail/scripts.rs`), never module files, and each
prints `SV_DETAIL <kind> <key>=<value> ...` lines (keys `[a-z][a-z0-9_]{0,23}`, values
percent-encoded, at most 200 bytes decoded, 512 bytes per line, 32 lines per node, 64 KiB per
host; unknown kinds and keys are ignored). They read the unit and the compose project from
`[service]` and the ports from the node's `port` settings, as quoted `SV_DETAIL_*` exports.

| Kind | Runs as | Shows |
|---|---|---|
| `service` | signed-in user | systemd: active and sub state, since, main pid, memory, restarts; compose: each container's state and health (`docker ps`, only when the user may talk to Docker) |
| `ports` | signed-in user | the unit's listening sockets when `ss -p` can tell them, else each `port` setting and whether it listens |
| `container` | signed-in user | name, image, state, health, status and published ports of the project's containers |
| `db` | signed-in user | PostgreSQL (`pg_isready`, installed major version), MariaDB (`mariadb-admin ping --no-defaults`), Redis and Valkey (`PING` without a password; "asks for a password" when it does): never reads or sends a password |
| `res` | signed-in user | load, memory total and available, free disk of `/` and of a compose app's folder |
| `fw` | root, on demand | ufw rules (numbered) or the firewalld zones with their ports and services |
| `journal` | root, on demand | the unit's last 20 journal lines, masked with the node's secrets and the sudo password |

The user-level kinds join the per-host health batch of the node states (one exec per host, the
same rounds as Watch, no timer of their own). `fw` and `journal` never join it and never run in
Watch: only an explicit call with the host's sudo password reads them (one exec, 20 s). Host
nodes show `res`; firewall and SSH-hardening nodes offer `fw` on demand without a `[service]`.

## Outputs and inputs (WF-PROD-34)

- In a real run (not a dry run), a step may print `SV_OUT <key> <value>` on standard output:
  key `[a-z][a-z0-9_]{0,31}`, the value the rest of the line, at most 1024 bytes and no control
  characters, at most 32 per node. Anything else is dropped with one line in the run log. A
  key printed again keeps its last value. The line shows in the log as written.
- **`SV_OUT` must never carry a secret.** A value that holds a secret of the run is stored and
  shown masked, but outputs are kept in the database and offered to other nodes.
- A later node takes a value through its `inputs` (`name = "<node id>.<key>"`) and reads it as
  `SV_IN_<NAME>`, exported like a setting. In a full run the value comes from this run; a run of
  one node, from a node, a retry of what failed and a dry run also look in the newest earlier run
  of the workflow. A missing value fails the step before anything is sent to the host.
- `[[outputs]] name = "..." summary = "..."` declares what the scripts print so the canvas can
  offer it before the first run; declare only what a script really prints. Prefer printing from
  `check.sh` (it runs again after `apply.sh`), so a node that was already up to date still
  gives its outputs. Parameter names starting with `in_` or `out_` are reserved.

## Copy files (WF-PROD-35)

`automation.copy_files` is carried out by Senvakara itself (`executor = "builtin"`, no scripts):
it copies one file or one folder from `from_path` on the host named by `from_host` (a
`host_node` setting: an SSH host node of the same workflow) into the folder `dest_path` of the
host the node runs on, as the signed-in user on both, streamed through this PC. The source path
may come from an input named `from_path`. It refuses an existing destination unless
`overwrite` is on, stops above `max_bytes` (1 GiB by default, 20 GiB at most), then compares
`sha256sum` (or `shasum -a 256`) of every file on both hosts and removes what it wrote when one
differs. It prints the output `path`.

## Preflight, risk and dry run (WF-PROD-21, -23, -24)

- Optional manifest fields: `min_memory_mb` (1 to 1048576; preflight warns when the host has
  less memory), `listens = ["<setting>"]` (names of `port` or `port_list` settings, each once;
  preflight warns when one of those TCP ports is already in use on the host) and
  `risk = "low" | "medium" | "high"` (replaces the risk class the app derives from the guard,
  `needs` and user scripts; the reasons it shows stay). No bundled module sets them yet.
- A dry run uploads and runs only `check.sh`, prepared like a real step (run folder, system
  check, sudo when the module needs root, module files, secrets on stdin), and reports exit 10
  as "will change" and exit 0 as "up to date" with the check's last line. `check.sh` therefore
  must stay strictly read-only: it is the one script a user may run on a host to preview.
  `key.sh`, `apply.sh`, `rollback.sh` and `health.sh` never run in a dry run.

## Masking secrets in output (ADR-033, WF-PROD-25)

A `secret` value is masked as `[secret]` in the run tab and the step log as typed, line by
line, and in its derived forms: base64 (standard and URL-safe, with and without padding, and
the stable inner part at byte offsets 0, 1 and 2 of a longer encoded text), percent-encoded
(upper and lower hex, space as `%20` and `+`), hex (lower and upper) and JSON-escaped. A value
shorter than 4 characters is **not** masked, and a derived form shorter than 6 characters is
dropped, because either would blank out ordinary text. Other encodings (gzip, other
alphabets, a value split by the script itself) are not caught: scripts still must never print
a secret.

## GitHub and deploy (ADR-032)

Category `integration` holds nodes that Senvakara itself carries out from this PC. The
GitHub repository node (`executor = "github"`) runs no script and needs no machine: it has
no "runs on" connection, and the app asks the GitHub API with its access token (a `secret`,
ADR-033) only while the workflow is open or running. A `github` module carries no scripts,
guard, `root_switch`, `user_scripts` or `root` need.

A module with `source = "<module id>"` (only `ssh_script` modules; the named module must be
a `github` module of the catalog) takes its source from a node of that module: the workflow
must connect exactly one such node to it with "uses the service of", so that node runs
first. Its scripts get the source node's settings, secrets left out, as `SV_SOURCE_<NAME>`
(`SV_SOURCE_REPO`, `SV_SOURCE_BRANCH`). Deploy from GitHub runs `key.sh` on the host, the
app registers the printed public key read-only on the repository, and the scripts then
clone over SSH with that key against a pinned GitHub host key (`github_host_key`, checked
against the fingerprint GitHub publishes); the token never goes to the host. Its folder is
`/opt/senvakara/deploy/<name>/` with `key/` (0700) and `repo/`; the world-readable
`deployed` marker holds the deployed commit, written only after a build finished.

## Monitoring modules

Category `monitoring` (WF-IMPL-10) watches something already on the host: a systemd unit, an
HTTP(S) address, a TCP port, disk use, a Docker container. Such a module ships `health.sh`
and nothing else that runs, asks for no permission and takes no secret; the catalog refuses
it otherwise. Its probe joins the per-host health batch like any other. In a run it is a
step that runs the probe once: `stopped` fails the step, so the steps that use it through
"uses the service of" are skipped. Its settings are checked in Rust (`url`,
`systemd_unit`, `container_name`, `host_path`) before they reach the script. The HTTP probe
may use curl, or wget when curl is missing, and the container probe the docker CLI: both
only read, and say Unknown when neither curl nor wget is there or the signed-in user is not
in the docker group.

Two monitoring modules install: `monitoring.agent` (MON-IMPL-39) and `monitoring.hub`
(MON-IMPL-47) ship `apply.sh` and so are not probes (`Module::is_monitor` is false). The catalog then asks for the whole contract (check,
apply, health, remove), `needs` with `root` and a systemd `[service]`. It installs the agent
binary the app ships, which the app uploads into the module folder as `senvakara-agent` and
whose SHA-256 and version it fills into `agent_sha256` and `agent_version` from the hash
compiled into the app (`crates/app/src/agentbin.rs`); check and apply refuse, changing nothing,
when the file is missing, is for another machine, hashes to anything else, or would replace a
newer agent without `force_downgrade`. Its units are module files (`agent.service`,
`docker-gate.socket`, `docker-gate.service`); with Docker it adds the read-only gate
(`senvakara-agent docker-gate`). Remove leaves `/var/lib/senvakara-agent` and says so.

`monitoring.hub` runs the hub roles as their own service and user (ADR-057): the units are
module files (`hub.socket`, `hub.service`), installed as `senvakara-hub.socket` and
`senvakara-hub.service`, which runs `senvakara-agent hub` as `senvakara-hub` with the socket
`/run/senvakara-hub/hub.sock` (0600, the agent's user) on its stdin. It needs the agent first
and refuses (exit 2) without it, or when the installed agent cannot run the hub this way:
`check.sh` and `apply.sh` pass the rendered settings to `senvakara-agent check-hub`, so the
hub's own rules check them before anything is written. It writes `/etc/senvakara/hub.json`
(0640, root and the hub's group, with a copy of the agent's `secret_sha256`) and the drop-in
`senvakara-hub.service.d/network.conf`, which adds `IPAddressAllow=any` for uptime checks (or
the trusted proxies, for an intake bound off loopback without them) to the hub's unit; it never
edits the agent's own files, which the agent module compares byte for byte. Its data is in
`/var/lib/senvakara-hub`. An install from before ADR-057 ran the hub inside the agent from the
drop-in `senvakara-agent.service.d/senvakara-hub.conf`: `apply.sh` (and the agent module's,
from version 3) takes the proxy sites down, removes that drop-in and restarts the agent, then
moves `hub.db-wal`, `hub.db-shm` and `hub.db` into the hub's folder; both folders holding a
`hub.db` is refused. A proxy site is written only once the hub's own process holds the intake
port. With `publish` = `caddy` or `nginx` it writes a site that forwards only `/hb/` and `/api/`
with capped bodies and answers 404 for anything else, puts the earlier site back when the proxy
refuses the result, and opens no firewall port; `cloudflared` only prints what to add to the
tunnel. Its shared logic is `settings.bash`, which `check.sh` and `apply.sh` source from
`$SV_MODULE_DIR`. Remove takes the sites down, then stops and removes the hub's units, file and
account, and leaves `hub.db` in `/var/lib/senvakara-hub` (root, 0700), saying how to delete it.
Removing the agent removes the hub too.

## Conventions

- apt: `export DEBIAN_FRONTEND=noninteractive LC_ALL=C`, `apt-get -o DPkg::Lock::Timeout=300`.
  Vendor repositories use a keyring in `/etc/apt/keyrings/` and a deb822 file
  `/etc/apt/sources.list.d/<vendor>.sources` with `Signed-By:`, written only when its text
  differs (so a second apply changes nothing). Pin the versions the vendor lets you pin
  (a major-version choice, an image tag), never `latest`.
- dnf (Fedora and the RHEL family, `*.dnf.sh` variants): `export LC_ALL=C`, `dnf -y`, package checks with `rpm -q`
  (never `dnf` in `check`). Vendor repositories are a `.repo` file in `/etc/yum.repos.d/` written only when its text
  differs, with `gpgcheck=1`; the signing key is downloaded, its fingerprint compared with the one on the vendor's
  page, then imported with `rpmkeys --import`, so dnf never asks. Scripts work with dnf 4 (RHEL family 9) and dnf5
  (Fedora 41 and later): global options only (`--refresh`, `--cacheonly`, `-y`), `check-update` or `check-upgrade`
  chosen by `dnf --version`. SELinux stays enforcing and is never switched; a script that needs a boolean or a port label
  says so in its output instead of changing it. No script opens a firewall port.
- Docker apps (category `app`): Docker Engine with the compose plugin must already be there
  (`runtime.docker`; `check.sh` exits 2 with that sentence otherwise). The app lives in
  `/opt/senvakara/apps/<id>/` (0755): `compose.yml` copied from `$SV_MODULE_DIR` (0644) and
  `.env` (0600, root) rendered from the settings; the compose project is named
  `sv-<id>` by the file's `name:`. Values reach the compose file only through `${VAR}`.
  Published ports bind to a `bind` setting that defaults to `127.0.0.1`: Docker's published
  ports bypass ufw, so exposing an app is an explicit choice (or put Caddy/Nginx in front).
- Scripts run with `set -euo pipefail`; messages are plain sentences, no colours.
- Under `pipefail` a failing command inside `$(...)` ends the script silently. `sshd -T` can fail (for example before `/run/sshd` exists), so give it `|| true` or an explicit message when its output is only a hint (`networking.firewall` and `security.fail2ban` read the extra ports as `{ sshd -T 2>/dev/null || true; } | awk …`; the session's own port is always included).
- Guarded modules (`rollback.sh`, ADR-031) are `security.ssh_hardening`, `networking.firewall` and `networking.tailscale`.
  Amended 2026-12-04: a guarded step has two phases. `prepare.sh` (`networking.firewall`: ufw or firewalld, installed and left off; `networking.tailscale`: the repository, the package and tailscaled) runs before the rollback is armed; `security.ssh_hardening` installs nothing and has none. The guarded `apply.sh` then runs under `[guard] apply_secs` instead of `timeout_secs`, which the catalog and `lint.sh` require for a guarded module and which must be at most `rollback_secs` minus 60: firewall 120 of 180, SSH hardening 120 of 180, Tailscale 180 of 240. When the disarm finds the rollback already ran, the step fails (Lost) with a sentence to check the host and what `check.sh` then reports.
  The guard picks `rollback.dnf.sh` on a dnf host like any other variant, and its arm, disarm and
  undo scripts use only bash, coreutils, `find` and `systemd-run`/`systemctl`, so they are the same
  on both families. On the RHEL family (WF-PROD-30):
  - `security.ssh_hardening`: the drop-in `00-senvakara-hardening.conf` sorts before
    `50-redhat.conf` (first value wins). A port move is refused while `sshd.socket` is active
    (its port lives in the unit), when SELinux is on and `semanage` is missing, when SELinux
    gives the port to another type, when firewalld is enabled but stopped, and when no firewalld
    zone opens the session's port by port or service (a rich rule cannot be copied). Otherwise the
    port is labelled `ssh_port_t` and opened (runtime and permanent) in every zone that opens the
    session's port, all before sshd reloads; `rollback.dnf.sh` reloads sshd with the old files
    first, then removes only the firewalld rules and the SELinux label it recorded in
    `$SV_GUARD_DIR`.
  - `networking.firewall`: firewalld, with the SSH ports and then the asked ports added to the
    runtime and the permanent configuration of the default zone and every active zone (no
    `--reload`, no `--runtime-to-permanent`, so runtime-only rules of fail2ban or Docker are
    neither dropped nor saved). A default zone with target `ACCEPT` is refused, not changed. When
    firewalld is stopped, SSH is first written into the saved zones with `firewall-offline-cmd`,
    then the service starts. `rollback.dnf.sh` restores `/etc/firewalld` from its copy in
    `$SV_GUARD_DIR` and the service's previous running and enabled state.
- `security.fail2ban` on Rocky and AlmaLinux turns on CRB and EPEL (`epel-release` from the
  distribution's own repository) as a visible step; RHEL itself is not listed, because EPEL there
  needs a subscription-managed CRB repository. Its jail names the ban action:
  `firewallcmd-rich-rules` while firewalld runs, `nftables-multiport` otherwise, so it never
  installs firewalld.

## Tests

- Every module that runs something on a host needs a case file `tools/module-test/cases/<category>/<id>.json` (see `tools/module-test/README.md`); `tools/module-test/lint.sh` fails without it. Run it before you push.
- Bump `version` in `module.toml` whenever any file of the module changes. Run `bash tools/module-test/lint.sh --base origin/main` from the repository root to check it.
- `lint.sh` applies the `check.sh`, `health.sh` and `remove.sh` rules to their `.apt.sh` and `.dnf.sh` variants too, refuses a variant without its base, and enforces the dnf-family rule above.
