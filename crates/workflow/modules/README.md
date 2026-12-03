# Bundled module catalog

Every folder `modules/<category>/<id>/` with a `module.toml` is one module; `build.rs`
embeds all of its files and `Catalog::bundled()` checks them (plan WF §2, ADR-029/030/031,
ADR-033). The format, the scripts and the compose files are written in-house: steps follow
the vendor's own documentation (named in `docs_url`), nothing is copied or fetched from
other platforms, and no third-party logo or branding ships with a module.

## Files

| File | Runs as | Contract |
|---|---|---|
| `module.toml` | — | id `category.name`, name, summary, version (bump on every script change), `os = ["debian>=12", "ubuntu>=22.04"]`, `needs`, `timeout_secs`, `params`, `docs_url`, and `source` for a node that takes its source from another node (see below) |
| `key.sh` | root when `needs` has `root` | Modules with a `source` only. Runs before `check.sh`. Creates the module's deploy key if it is missing and changes nothing else. Prints exactly one line on stdout, `SV_DEPLOY_KEY ssh-ed25519 <base64> <comment>` (comment optional, `[A-Za-z0-9._@-]`, up to 64 characters); messages go to stderr |
| `check.sh` | root when `needs` has `root` | Read-only. Exit 0 = up to date, 10 = needs apply; any other status fails the step. Prints one short sentence saying why |
| `apply.sh` | same | Idempotent: running it twice changes nothing the second time. Must leave `check.sh` at exit 0 |
| `health.sh` | **the signed-in user, never sudo** | Read-only, on demand only. Ends with exactly one line `SV_HEALTH <running\|degraded\|stopped\|unknown> <detail>` and exits 0. May wait up to `$SV_HEALTH_WAIT` seconds for the service to come up (0 on demand, up to 90 right after an apply); otherwise answers within a few seconds. Uses bash, coreutils and `systemctl` only (no curl, no docker CLI: the user may not be in the docker group). A TCP probe: `timeout 2 bash -c ': >/dev/tcp/127.0.0.1/PORT'` |
| `remove.sh` | same as apply | Started only by the user's explicit, confirmed Remove. Undoes what `apply.sh` added (service, packages, repository, compose project) but **never deletes data**: it prints where data was left |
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
  without root. Right after an apply, `stopped` fails the step. A module that is not installed must report `stopped`, never `unknown`; the test harness checks this after `remove.sh`.
- Engine names (`SV_SESSION_*`, `SV_GUARD_*`, `SV_MODULE_DIR`, `SV_HEALTH_WAIT`,
  `SV_SOURCE_*`, `SV_DEPLOY_KEY`) cannot be parameter names.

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

## Conventions

- apt: `export DEBIAN_FRONTEND=noninteractive LC_ALL=C`, `apt-get -o DPkg::Lock::Timeout=300`.
  Vendor repositories use a keyring in `/etc/apt/keyrings/` and a deb822 file
  `/etc/apt/sources.list.d/<vendor>.sources` with `Signed-By:`, written only when its text
  differs (so a second apply changes nothing). Pin the versions the vendor lets you pin
  (a major-version choice, an image tag), never `latest`.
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

## Tests

- Every module that runs something on a host needs a case file `tools/module-test/cases/<category>/<id>.json` (see `tools/module-test/README.md`); `tools/module-test/lint.sh` fails without it. Run it before you push.
- Bump `version` in `module.toml` whenever any file of the module changes; `lint.sh --base <ref>` enforces it (CI passes the pull request base).
