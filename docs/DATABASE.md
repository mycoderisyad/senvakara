# Database Design — Senvakara

**Status:** migration v1 implemented in `crates/storage/migrations/0001_init.sql` (hosts, host_endpoints, ssh_settings, devices, device_routes, sessions); migration v2 in `0002_workspaces.sql` adds `workspaces` and `workspace_panels` (panel targets stored as JSON references, max 4 panels); migration v3 in `0003_workflows.sql` adds `workflow_runs` and `workflow_steps` (status checks, started/finished times, summary JSON only); migration v4 in `0004_recipes.sql` adds `recipes` (name, target route, allowlisted step list and per-recipe permissions as JSON) and runs record their `recipe_id`. SQLite stores app metadata, **not** plaintext passwords, private keys or Android pairing secrets. OS credential manager/keyring is the designated secret boundary.

## 1. Entity model

```text
hosts 1 ── * host_endpoints
hosts 1 ── * device_routes * ── 1 devices
hosts 1 ── * sessions
workspaces 1 ── * workspace_panels
sessions 0..1 ── * workspace_panels
workspaces 1 ── * workflow_runs 1 ── * workflow_steps
workflow_runs 1 ── * workflow_step_outputs   (v9)
hosts 1 ── 0..1 host_facts                  (v9)
monitor_apps 1 ── * monitor_components 1 ── * monitor_component_sources   (v11)
hosts 1 ── * monitor_components             (v11, host kinds only)
monitor_connections 1 ── * monitor_component_connections * ── 1 monitor_components   (v12)
monitor_apps 1 ── * monitor_rules 1 ── * monitor_rule_states       (v13)
monitor_apps 1 ── * monitor_rule_seeds                             (v13)
monitor_apps 1 ── * monitor_inbox 1 ── * monitor_inbox_events      (v14)
monitor_apps 1 ── 0..1 monitor_app_settings; monitor_settings: one row   (v14)
hosts 1 ── 0..1 monitor_agents                                     (v15)
monitor_components 1 ── * monitor_named_files                      (v16)
hosts 1 ── 0..1 monitor_hub 1 ── * monitor_hub_checks * ── 1 monitor_components   (v17)
```

**Hosts** and **devices** are distinct. An Android can have multiple routes; a route attaches it to the host with ADB access. A device's persistent ID is not its volatile ADB transport ID.

## 2. Initial proposed schema (illustrative SQL)

```sql
PRAGMA foreign_keys = ON;

CREATE TABLE hosts (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    os_family TEXT NOT NULL CHECK(os_family IN ('windows','linux','macos','unknown')),
    is_local INTEGER NOT NULL DEFAULT 0 CHECK(is_local IN (0,1)),
    trust_state TEXT NOT NULL DEFAULT 'unpaired',
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    last_seen_at TEXT
);

CREATE TABLE host_endpoints (
    id TEXT PRIMARY KEY,
    host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    transport TEXT NOT NULL, -- ssh, agent, vpn, local
    address TEXT NOT NULL,
    port INTEGER,
    fingerprint TEXT, -- non-secret verified public identity; exact representation TBD
    priority INTEGER NOT NULL DEFAULT 100,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)),
    UNIQUE(host_id,transport,address,port)
);

CREATE TABLE devices (
    id TEXT PRIMARY KEY,
    device_type TEXT NOT NULL, -- initially android; extensible
    display_name TEXT NOT NULL,
    manufacturer TEXT,
    model TEXT,
    identity_status TEXT NOT NULL DEFAULT 'provisional',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE device_routes (
    id TEXT PRIMARY KEY,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    connection_type TEXT NOT NULL, -- usb_adb, wifi_adb
    transport_identifier TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'unavailable',
    last_seen_at TEXT,
    UNIQUE(host_id,connection_type,transport_identifier)
);

CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    host_id TEXT REFERENCES hosts(id) ON DELETE SET NULL,
    device_id TEXT REFERENCES devices(id) ON DELETE SET NULL,
    route_id TEXT REFERENCES device_routes(id) ON DELETE SET NULL,
    kind TEXT NOT NULL, -- ssh, local_pty, wsl, sftp, rdp, vnc, scrcpy, logcat
    state TEXT NOT NULL,
    created_at TEXT NOT NULL,
    last_active_at TEXT,
    closed_at TEXT
);

CREATE TABLE workspaces (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    layout_version INTEGER NOT NULL DEFAULT 1,
    layout_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE workspace_panels (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    panel_type TEXT NOT NULL,
    target_ref_json TEXT NOT NULL DEFAULT '{}',
    position INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE workflow_runs (
    id TEXT PRIMARY KEY,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
    recipe_id TEXT, -- set for runs started from a recipe (v4); no FK so history survives recipe deletion
    status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    finished_at TEXT,
    summary_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE workflow_steps (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    action_kind TEXT NOT NULL,
    status TEXT NOT NULL,
    safe_result_json TEXT,
    UNIQUE(run_id,ordinal)
);

CREATE INDEX idx_device_routes_host ON device_routes(host_id,state);
CREATE INDEX idx_sessions_state ON sessions(state);
CREATE INDEX idx_workflow_steps_run ON workflow_steps(run_id,ordinal);
```

The SQL is a **starting model**, not a migration to execute blindly. Validate timestamps, schema/check constraints, unique handling of `NULL` port, lifecycle and relevant indexes before using in production. Workspaces may reference *session descriptors*, not raw process handles, across restarts.

### Implementation notes (v1)

- `host_endpoints.port` is `NOT NULL DEFAULT 0` (0 = not applicable) so the `UNIQUE(host_id,transport,address,port)` constraint is not bypassed by `NULL`.
- `ssh_settings(endpoint_id, username, private_key_path, passphrase_ref)` holds SSH login settings; `passphrase_ref` is an opaque Windows Credential Manager entry name, never the passphrase.
- Changing a host's SSH address or port keeps the host id but clears the pinned fingerprint and sets `trust_state='untrusted'`.
- Each newly observed (host, connection type, serial) route creates its own provisional `devices` row; routes are never merged across hosts or by model. The model replaces a serial placeholder name, but never a user-chosen name. Transport ids are runtime-only.
- **Migration `0005_credentials` (Phase 9, CRED-01..04, HOST-UI-02, DESK-IMPL-04).** Schema version 5; existing rows are kept (covered by the storage test `upgrading_from_v4_keeps_hosts_signing_in_with_their_key_file`). `private_ref` is nullable because a FIDO2 key has no private text. RDP hosts have no `ssh` endpoint, `trust_state='external'` (mstsc checks the server itself), and their protocol cannot change on edit.
  - `keychain_keys(id, label, algorithm, public_key, certificate NULL, private_ref, passphrase_ref NULL, kind CHECK(kind IN ('key','fido2')), created_at, updated_at)`: `private_ref`/`passphrase_ref` are opaque Credential Manager names (the secret may be chunked, ADR-025); public key and certificate are not secret.
  - `ssh_settings` is rebuilt (SQLite cannot drop NOT NULL) as `(…, username, auth_method CHECK(auth_method IN ('key_file','keychain','password','agent')), private_key_path NULL, key_id NULL REFERENCES keychain_keys ON DELETE RESTRICT, password_ref NULL, passphrase_ref NULL, startup_snippet NULL)`; old rows are copied as `key_file`. A key still used by a host cannot be deleted.
  - `hosts` gains `protocol` (`ssh`|`rdp`, default `ssh`) and `group_name NULL`.
  - `host_tags(host_id, tag)`, primary key on both, cascades with the host.
  - `rdp_settings(host_id PK, address, port DEFAULT 3389, username, credential_target NULL)`; `credential_target` is the `TERMSRV/<address>` name (ADR-026).
- The local Windows machine is a singleton row with `is_local=1` and cannot be deleted.
- VPN addresses are `host_endpoints` rows with `transport='vpn'`, `priority=200` (max 4 per host). They carry no fingerprint of their own: connections through them must present the fingerprint pinned on the host's `ssh` endpoint (ADR-022).
- **Migration `0006_workflow_graphs` (Phase 10, WF-IMPL-01, ADR-028).** Schema version 6. New table `workflows` (`id`, `name`, `graph_json`, `from_recipe_id` UNIQUE, timestamps): the Workflows canvas graph as JSON, opaque to storage (name 1–120 characters, graph a JSON object of at most 4 MiB); `crates/workflow` checks it against the bundled module catalog before a run, and drafts with problems may be saved. `workflow_runs` gains `workflow_id` (`ON DELETE SET NULL`, so runs outlive their workflow) and `workflow_steps` gains `node_id`, `exit_code` and `changed`. At start, every recipe without a workflow is converted once into a straight-line workflow on its device (`from_recipe_id` prevents duplicates); recipes are kept until Automations is removed.
- **Migration `0007_host_posture` (Phase 10, WF-IMPL-04, ADR-031).** Schema version 7. New table `host_posture(host_id PK → hosts ON DELETE CASCADE, checked_at, results_json)`: the summary of the last read-only security check of a host (control id, pass/fail/unknown/info, evidence of at most 200 characters, `/etc/os-release` ID and version), a JSON object of at most 64 KiB, replaced by each check and shared by every workflow. No command output or file contents are stored. Moving sshd to a new port (WF-IMPL-03) updates `host_endpoints.port` of the host's `ssh` row and of `vpn` rows on the old port; the pinned fingerprint stays.
- **Migration `0008_github_accounts` (Phase 5, WF-IMPL-18, ADR-032).** Schema version 8. New table `github_accounts(id TEXT PK, login TEXT NOT NULL, user_id INTEGER NOT NULL UNIQUE, access_ref TEXT NOT NULL, refresh_ref TEXT, expires_at INTEGER, refresh_expires_at INTEGER, created_at, updated_at)`: a GitHub account the app signed in to through the GitHub App device flow. `access_ref` and `refresh_ref` are opaque keys into Credential Manager; the table holds references only, never a token. Expiries are UNIX seconds. The app uses one account today (a new sign-in replaces it); the table is keyed by GitHub's user id so more can come later. Covered by the storage test `upgrading_from_v7_adds_github_accounts_and_keeps_what_was_there`.
- **Migration `0009_workflow_runs_v2` (Phase 11, WF-PROD-06, ADR-035, ADR-036).** Schema version 9. `workflow_runs` gains `mode` (`full|dry_run|node|from_here|retry|action`, default `full`, so older runs read as full; `action` is a node action such as Start, Stop, Restart, Install or Remove, `RUN_MODES` in `crates/storage/src/runs.rs`; `frame`, a run of the nodes of one frame, was added later without a migration, since the column is plain `TEXT` checked by the app), `parent_run_id` (self reference, `ON DELETE SET NULL`, NULL default as SQLite requires for an added foreign key), `graph_snapshot_json` (the graph as it ran: ids and references only, never a secret value; at most 4 MiB, refused when larger) and `graph_sha256` (SHA-256 of the graph's JSON text, `wfrun/record.rs`). `workflow_steps` gains `attempt` (last attempt, default 1), `failure_kind`, `duration_ms`, `host_id`, `module_version`, `script_variant` (`base|apt|dnf`), `script_source` (`bundled|override`) and `script_sha256`; the step row stays the step's final state and the status `CHECK` is unchanged. `script_sha256` is the hash of the script file as uploaded (the settings exports and the script text, `wfrun/remote/script.rs`); the text itself is not stored. The verdict of a dry run (`will_change`, `up_to_date`, `unsupported`, `unknown`) is not a column: it is the `verdict` key of the step's existing `safe_result_json`, next to `detail` (`wfrun/record.rs`; read back by `wfhistory.rs`). The engine writes the per-step fields when a step ends, and writes `host_facts` and `workflow_step_outputs` itself (`crates/app/src/facts.rs`, `wfrun/outputs.rs`). Hashes are 64 lowercase hex characters. New table `workflow_step_outputs(run_id → workflow_runs ON DELETE CASCADE, node_id, key, value, PK on the first three)`: non-secret values a node prints for later nodes (the caller guarantees no secret; storage enforces a key of 1 to 32 characters and a value of at most 1024 bytes; a repeated put replaces the value). New table `host_facts(host_id PK → hosts ON DELETE CASCADE, probed_at, machine_id_sha256, facts_json)`: the last facts probe of a host as a JSON object of at most 64 KiB, replaced by each probe, the machine id kept only as a hash. New index `idx_workflow_steps_node(node_id, finished_at)`. Retention: `prune_runs(keep_per_workflow, keep_days)` deletes a run only when it is not among the newest `keep_per_workflow` of its workflow, is older than `keep_days` days and is not `running`; runs without a workflow (legacy recipe runs) form one group; steps and outputs cascade, children of a deleted run keep existing with a NULL `parent_run_id`, and the deleted run ids are returned so the caller removes their log folders. The app runs it after each run with 200 runs per workflow and 90 days (`KEEP_RUNS`, `KEEP_DAYS` in `wfrun/record.rs`), so a run is kept when it is among the newest 200 of its workflow or younger than 90 days. A total cap on log size (the plan said 512 MiB) is not built. Covered by the storage tests `upgrading_from_v8_keeps_runs_and_steps_with_the_defaults_filled`, `outputs_go_with_their_run` and `retention_never_removes_a_running_run`.
- **Migration `0010_rdp_trust` (DESK-IMPL-01, ADR-041, proof of concept).** Schema version 10. `rdp_settings` gains three nullable columns for the embedded Remote Desktop client (the helper process); `mstsc.exe` hosts (ADR-026) do not use them and `hosts.trust_state` stays `external`. `cert_fingerprint` is the SHA-256 fingerprint of the server's leaf certificate the user accepted (`SHA256:` and 32 uppercase hex pairs, checked by `is_rdp_fingerprint`), trust on first use like an SSH host key; `cert_security` is `nla` or `tls` (`CHECK`), how the host was secured when it was accepted, so a later TLS-only answer from a host trusted with NLA is refused as a downgrade; `password_ref` is the opaque name of a Senvakara-owned Credential Manager entry holding the embedded client's password, never the password, and separate from the `TERMSRV/<address>` entry in `credential_target`. A pin is written only through `pin_rdp_cert(id, expected, fingerprint, security)`, which changes the row only while the stored pin is still `expected` (compare and swap), so a changed certificate never replaces the pin without the caller naming the old one. Changing the address or the port clears `cert_fingerprint` and `cert_security`; the app removes the saved password when the address or the user name changes and when the host is deleted (`crates/app/src/rdpembed/password.rs`). Covered by the storage tests `upgrading_from_v9_keeps_remote_desktop_hosts_without_a_pin`, `a_remote_desktop_pin_is_only_replaced_by_a_caller_that_names_it`, `a_bad_fingerprint_or_a_host_that_is_not_remote_desktop_is_refused` and `moving_a_remote_desktop_host_drops_its_pin_but_keeps_its_saved_password`.
- **Migration `0011_monitoring_apps` (Phase 13, MON-IMPL-11, ADR-043).** Schema version 11. New tables for the Monitoring section, `crates/storage/src/apps.rs`:
  - `monitor_apps(id TEXT PK, name, created_at, updated_at)`: an app, a named group of components (name 1 to 80 characters, trimmed; two apps may share a name; renaming keeps the id and so the history).
  - `monitor_components(id TEXT PK, app_id → monitor_apps ON DELETE CASCADE, name, kind, host_id NULL → hosts ON DELETE CASCADE, locator, confirmed CHECK(0,1) DEFAULT 1, created_at, updated_at)`: one monitored thing. `kind` is the stored name of `senvakara_monitor_core::model::ComponentKind` (`service.container`, `service.compose`, `service.systemd`, `service.process`, `web_endpoint`, `web_server_site`, `provider_deployment`, `managed_database`, `repository`, `error_project`), checked by storage against `COMPONENT_KINDS` rather than by `CHECK`, so a new kind needs no table rebuild (the app crate tests that both lists agree). `host_id` is set for kinds that run on a host and NULL otherwise (checked by the app). `locator` says where the thing is: a unit name (`nginx.service`), a full 64-digit container id, a Compose project name, `port:<n>` or `comm:<process name>` for a bare process, `nginx:<server name>` or `caddy:<address>` for a site. The app checks it against a strict character set per kind (`senvakara_monitor_core::scan::Locator`) before it is stored and again before it reaches a command; storage refuses an empty one, one over 512 bytes and one with a control character. A bare process is never stored by its command line, which can carry secrets. `confirmed` is 1 for every row the app writes today: a scan only proposes, and a proposal becomes a row only through an explicit confirm (ADR-043).
  - `monitor_component_sources(component_id → monitor_components ON DELETE CASCADE, source, PK on both)`: which sources fill a component, the stored names of `Source` (`agentless`, `agent`, `hub`, `provider`, `COMPONENT_SOURCES`); at least one.
  - Indexes: `idx_monitor_components_thing` UNIQUE on `(app_id, kind, COALESCE(host_id,''), locator)`, so a thing is in an app once (adding it again returns the stored row) and the list of an app is an index range; `idx_monitor_components_host(host_id, kind, locator)` for the host view and for marking the proposals of a scan that are already added. A thing may be in several apps.
  - **Deleting** an app deletes its components and their sources, and nothing else (no host, no other app). **Deleting a host** deletes the components on that host, because a unit name or a container id means nothing without its host; the app and its other components stay. No column holds a password, token, key, environment or command line (storage test `no_column_is_meant_for_a_secret`). Covered by the storage tests `apps_and_components_survive_a_restart` (the database file reopened), `deleting_an_app_removes_its_components_and_nothing_else`, `deleting_a_host_removes_its_components_but_keeps_the_app`, `a_component_already_in_the_app_is_not_added_twice`, `bad_input_is_refused_and_nothing_is_half_added` and `upgrading_from_v10_adds_empty_monitoring_apps_and_keeps_hosts`.
- **Migration `0012_provider_connections` (Phase 13, MON-IMPL-23, ADR-046).** Schema version 12, `crates/storage/src/connections.rs`.
  - `monitor_connections(id TEXT PK, provider CHECK IN ('vercel','cloudflare','supabase'), name, scope NULL, created_at, checked_at NULL, outcome NULL CHECK IN ('ok','connect_again','missing_permission','unreachable'), note NULL)`: a provider token the user pasted. The token is **not** in the database, nor a hash of it: it is in Credential Manager under `monitor-connection-<id>`, a name derived from the id, so the table needs no reference column. `scope` is the team id (Vercel), account id (Cloudflare) or project ref (Supabase) the token is meant for. `note` is words for the outcome (missing permissions, why it could not be reached), never a token, header or response body. GitHub has no row: it uses `github_accounts` (v8).
  - `monitor_component_connections(component_id PK → monitor_components ON DELETE CASCADE, connection_id → monitor_connections ON DELETE CASCADE)`, index on `connection_id`: which connection a provider component reads through. Removing a connection removes the link, not the component (the component then says it needs a connection); the app removes the Credential Manager entry before the row.
  - Covered by `no_column_of_a_connection_is_meant_for_a_token`, `a_connection_survives_a_restart_and_keeps_its_last_outcome`, `removing_a_connection_unlinks_its_components_but_keeps_them`, `deleting_an_app_removes_the_links_of_its_components_but_not_the_connection` and `bad_connections_and_outcomes_are_refused`.
- **Migration `0013_alert_rules` (Phase 13, MON-IMPL-29, ADR-048).** Schema version 13, `crates/storage/src/alerts/rules.rs`.
  - `monitor_rules(id TEXT PK, app_id → monitor_apps CASCADE, component_id NULL → monitor_components CASCADE, host_id NULL → hosts CASCADE, origin CHECK IN ('default','user'), default_key NULL, version DEFAULT 1, muted_until_ms NULL, rule_json, created_at, updated_at)`, index on `app_id`: one rule, the JSON of `senvakara_monitor_core::rules::Rule` (at most `MAX_RULE_JSON_LEN`). A rule covers one component, or one host inside one app (host rules, id `default.<key>.host:<host>.app:<app>`).
  - `monitor_rule_seeds(app_id CASCADE, subject, default_key, rule_id, component_id NULL CASCADE, host_id NULL CASCADE, removed CHECK(0,1), PK(app_id, subject, default_key))`: which defaults were ever given to a subject. A default is created only when its seed row is new, so defaults come exactly once, also for the backfill of components added before v13; removing a default keeps the seed with `removed = 1`, so it does not come back until the user resets it.
  - `monitor_rule_states(rule_id → monitor_rules CASCADE, subject, state_json, updated_at, PK(rule_id, subject))`: `RuleState` as JSON, so an alert continues after a restart. A state for a rule that is gone is skipped.
  - Covered by `defaults_are_given_once_and_a_removed_one_stays_removed`, `an_edited_rule_and_its_state_survive_a_restart`, `deleting_an_app_a_component_or_a_host_takes_its_rules_along` and `bad_rules_are_refused_and_a_state_of_a_gone_rule_is_skipped`.
- **Migration `0014_alert_inbox` (Phase 13, MON-IMPL-30, MON-IMPL-32).** Schema version 14, `crates/storage/src/alerts/inbox.rs` and `settings.rs`.
  - `monitor_inbox(id TEXT PK, app_id CASCADE, rule_id, rule_name, severity CHECK IN ('info','warning','critical'), open, first_ms, last_ms, acknowledged, muted_until_ms NULL, seen, entry_json, target_json)`, indexes `(app_id, open, last_ms)` and `(app_id, rule_id, last_ms)`: one entry per rule and app (`InboxEntry` as JSON), folded in place; `rule_id` has no foreign key so an entry stays readable after its rule is removed. Reopening an entry clears its acknowledge and mute. `target_json` is where "Jump to cause" goes (chart, log, deploy, security alert, issue). Closed entries older than 30 days are pruned when the engine starts.
  - `monitor_inbox_events(entry_id → monitor_inbox CASCADE, at_ms, event_json)`, index `(entry_id, at_ms)`: the transitions of an entry, the newest 200 kept (`MAX_INBOX_EVENTS`).
  - `monitor_settings(id = 1, keep_in_tray DEFAULT 0, generic_text DEFAULT 0, background_secs DEFAULT 60 CHECK >= 30)`: one row, inserted by the migration. `monitor_app_settings(app_id PK CASCADE, background DEFAULT 0)`: the background switch of each app, off unless the user turns it on.
  - No column holds a token, a log line or a response body. Covered by `an_entry_is_folded_in_place_and_reopening_ends_its_acknowledge`, `events_are_capped_and_closed_entries_are_pruned` and `settings_keep_their_floor_and_survive_a_restart`.
- **Migration `0015_monitor_agents` (Phase 13, MON-IMPL-40, ADR-044, ADR-048).** Schema version 15, `crates/storage/src/agents.rs`.
  - `monitor_agents(host_id TEXT PK → hosts ON DELETE CASCADE, events_cursor DEFAULT 0 CHECK >= 0, rules_version DEFAULT 0 CHECK >= 0, rules_sha256 NULL, agent_version NULL, seen_ms NULL)`: the desktop's side of a host's monitoring agent, written once its agent answered. `events_cursor` is the `next_cursor` of the last `events.since` page the desktop read (`API.md` §12.4), so an event is read once across launches; a `cursor_reset` answer starts it again. `rules_version` and `rules_sha256` (SHA-256 of the pushed rule set's JSON, 64 lowercase hex characters) are the rule set last accepted by `rules.put`, so an unchanged set is not pushed again and a changed one gets the next version. `agent_version` (at most 32 characters, no space) and `seen_ms` (Unix ms) are what last answered, for the agent status shown while the host is offline; a cursor or version above `i64::MAX` is refused.
  - The per-host write secret is **not** in the database, nor its hash: the app keeps the secret in Credential Manager under `monitor-agent-<host id>`, a name derived from the host id, and the agent's configuration holds only `SHA-256("senvakara-agent-secret-v1\n" || secret)`. Removing the agent deletes the entry and the row; deleting the host deletes the row by cascade.
  - Covered by `no_column_of_an_agent_record_is_meant_for_the_secret`, `the_cursor_and_the_pushed_rules_survive_a_restart`, `deleting_the_host_or_forgetting_the_agent_removes_the_record` and `bad_input_is_refused_before_anything_is_written`.
- **Migration `0016_monitor_named_files` (Phase 13, MON-IMPL-17, 19, 40).** Schema version 16, `crates/storage/src/named_files.rs`.
  - `monitor_named_files(component_id → monitor_components ON DELETE CASCADE, kind CHECK IN ('log','access'), path, created_at, PK(component_id, kind, path))`: a log file (`log`) or an nginx or Caddy access log (`access`) the user named for a component, so the Logs and Access tabs read it without the UI sending it again. The Logs tab reads both kinds, the Access tab the `access` ones; files passed with a call are still read beside the stored ones. The app checks the path with the log readers' validators (`logs::sources::check_path`) before it is stored; storage refuses a kind outside the list, a path that is empty, relative, over 4,096 bytes or holds a control character, and a 17th file of one component (`MAX_NAMED_FILES`). Naming a file again returns the stored row. A path names a file on the component's host; nothing of the file's content is stored.
  - Covered by `named_files_are_kept_per_kind_once_each`, `a_component_takes_its_named_files_along` and `bad_files_and_too_many_are_refused`.
- **Migration `0017_monitor_hub` (Phase 13, MON-IMPL-45, 47, 49, 50).** Schema version 17, `crates/storage/src/hub.rs`.
  - `monitor_hub(id INTEGER PK CHECK id = 1, host_id → hosts ON DELETE CASCADE, chosen_ms, public_url NULL, options_json NULL)`: the one host of this installation whose agent carries the hub roles (`API.md` §13). `public_url` is where the intake is published (`https://` or `http://`, no space, at most 512 bytes), used to write DSNs and heartbeat URLs; `options_json` (at most 8 KiB) holds the `monitoring.hub` parameters the hub was last set up with, so the Errors tab can show the quota per project. Choosing another host replaces the row and forgets its address, settings and check links; choosing the same host again keeps them.
  - `monitor_hub_checks(check_id TEXT PK, hub_id → monitor_hub ON DELETE CASCADE, component_id → monitor_components ON DELETE CASCADE)`: which web endpoint component an uptime check of the hub stands for, so the endpoint's default rules (`endpoint_down`, `certificate_expiring`) and the All apps view read the check's state. Storage refuses a check id outside 1 to 64 of `A-Z a-z 0-9 - _`, a link without a hub and a component that is not a `web_endpoint`.
  - Nothing secret is here: the hub's write secret is its agent's per-host secret in Credential Manager; DSN keys are public by design; heartbeat tokens and source-map upload tokens are shown once by the app and never written. Check definitions, issues and events stay on the hub; an error project component keeps the hub's project id as its locator.
  - Covered by `the_hub_keeps_its_address_settings_and_links_until_another_host_is_chosen`, `links_go_with_the_component_and_the_hub_with_its_host` and `bad_input_is_refused_before_anything_is_written` (`hub/tests.rs`).
- `recipes.steps_json` holds at most 20 steps of the allowlisted kinds `install_apk`, `uninstall_package`, `launch_app`, `wait`, `device_shell`, `screenshot`, `flutter_deploy`; `permissions_json` is `{install, shell}`. Parameters are validated by the app before saving and again (with permissions) before every run. Deleting a recipe keeps its runs.

### Hub store (`hub.db`, plan phase 13)

The hub keeps its data in a SQLite file of its own, `hub.db` (`apps/senvakara-agent/src/hub/store.rs`). Since ADR-057 it is in `/var/lib/senvakara-hub` (0700, owned by the hub's user `senvakara-hub`), apart from the agent's `metrics.db` in `/var/lib/senvakara-agent`, where it was before; `monitoring.hub` moves an existing one (`hub.db-wal`, `hub.db-shm`, then `hub.db`) and refuses to run when both folders hold one. It is not a desktop database: the desktop reaches it only through the agent's `hub.*` methods, which the agent passes on to the hub's service (API.md sections 12 and 13). Its migrations are `apps/senvakara-agent/migrations/hub/0001` to `0005`; `PRAGMA user_version` holds how many have been applied. Times are Unix milliseconds. The tables below are written from the SQL files; the retention periods are those the migrations state.

- **`0001_uptime` (schema 1, MON-IMPL-42 to 44).**
  - `meta(key PK, value INTEGER)`: the version of the check set (`checks_version`) and the end of the last hour rolled up (`rolled_up_to_ms`).
  - `checks(id PK, spec, token_sha256 UNIQUE NULL, tracker, heartbeat NULL, days_left NULL)`: the checks the desktop pushed. `spec` is the check as JSON without a heartbeat token; the token is kept only as its SHA-256. `tracker` and `heartbeat` are the state of the status window and of a heartbeat as JSON; `days_left` is the latest reading of a certificate check.
  - `results(check_id → checks ON DELETE CASCADE, at_ms, outcome, response_ms NULL, reason NULL, PK on check_id and at_ms)`: every result, kept 31 days. `outcome` is 0 up, 1 down, 2 not run; `reason` is set for down and not run.
  - `results_hourly(check_id → checks ON DELETE CASCADE, hour_ms, up, down, not_run, rt_min, rt_max, rt_sum, rt_count, up_ms, down_ms, no_data_ms, maintenance_ms, PK on check_id and hour_ms)`: one row per check and hour, kept 400 days, so an availability over a long range is a sum of whole hours.
  - `incidents(id AUTOINCREMENT, check_id → checks ON DELETE CASCADE, started_ms, ended_ms NULL, cause, failed_checks)` with index `incidents_by_check`: kept 400 days after they closed.
  - `maintenance(id PK, check_id → checks ON DELETE CASCADE NULL, spec, label)`: a window as JSON; a null `check_id` mutes every check.
- **`0002_errors` (schema 2, MON-IMPL-46 to 48).**
  - `projects(id AUTOINCREMENT, name, created_ms)`: the ids that DSNs and envelope paths use.
  - `project_keys(public_key PK, project_id → projects ON DELETE CASCADE, created_ms)`: 32 lowercase hex digits, at most 10 per project. A DSN key is public by design.
  - `issues(id AUTOINCREMENT, project_id → projects ON DELETE CASCADE, hash, state, count, last_seen_ms, issue, first_event_id NULL, regressed_ms NULL, regressed_count NULL, UNIQUE(project_id, hash))` with indexes by last seen and by count: one row per grouping hash and project; `issue` is the grouped issue as JSON, and `state`, `count` and `last_seen_ms` repeat it for filtering and sorting. The two `regressed_*` columns are set when a resolved issue happened again. Issue rows count toward the project's quota (MON-IMPL-51): over it, resolved and ignored issues go before first events and open issues; the size cap of `hub.db` removes resolved and ignored issues only.
  - `events(id AUTOINCREMENT, issue_id → issues ON DELETE CASCADE, project_id, event_id, received_ms, level, release NULL, environment NULL, size, trimmed, body)` with indexes by issue and by project: the stored, scrubbed events, the newest 30 of each issue plus its first, within the project's quota and at most 90 days (the first stays). `body` is the event as JSON, at most 256 KiB; `trimmed` lists the optional parts removed to fit.
  - `event_minutes(project_id → projects ON DELETE CASCADE, minute_ms, count, PK on both)`: events received per project and minute, kept an hour, for the `errors.events_5m` signal.
- **`0003_sourcemaps` (schema 3, MON-IMPL-50).**
  - `upload_tokens(project_id PK → projects ON DELETE CASCADE, digest, created_ms)`: only the SHA-256 of a project's upload token, never the token.
  - `upload_chunks(project_id → projects ON DELETE CASCADE, checksum, received_ms, size, bytes, PK on project_id and checksum)`: chunks of a bundle not yet assembled, by SHA-1; removed once assembled and after an hour.
  - `bundles(id AUTOINCREMENT, project_id → projects ON DELETE CASCADE, checksum, release NULL, dist NULL, state, detail NULL, created_ms, UNIQUE(project_id, checksum))`: assembled bundles; `state` is `ok` or `error`, which is what the assemble endpoint answers when asked again. An error row has no maps and goes after a day.
  - `source_maps(id AUTOINCREMENT, bundle_id → bundles ON DELETE CASCADE, project_id, debug_id NULL, release NULL, dist NULL, url, size, created_ms, body BLOB)` with indexes by debug id and by bundle: maps as uploaded, at most 32 MiB each; past `sourcemaps_cap_mb` for all maps together the oldest release goes first.
  - `source_map_files(map_id → source_maps ON DELETE CASCADE, project_id, release, dist, url, PK on project_id, release, dist, url and map_id)` with an index by map: the minified files each map is for, for the lookup by release.
- **`0004_paused` (schema 4).** `ALTER TABLE checks ADD COLUMN paused INTEGER NOT NULL DEFAULT 0`: a check the user paused is neither run nor judged and reports no signal; its state and history stay. This column is the only place the flag is kept; the spec JSON is stored without it.
- **`0005_notices` (schema 5, MON-IMPL-56, ADR-057).** `notices(seq AUTOINCREMENT, ts, kind, body)`: incident and issue notices (`hub.*` kinds, `body` as JSON text, `ts` in Unix seconds) waiting for the agent to pull them into its event log (API.md section 13.5). A pull deletes the notices up to the cursor it asks from; at most the newest 10,000 are kept.
- **Secrets.** No credential is stored: heartbeat and upload tokens are kept as SHA-256 only, DSN keys are public, and the hub's write secret is the agent's per-host secret (its hash is in `agent.json` and, copied by `monitoring.hub`, in `hub.json`).
- **Tests.** Not run on a Linux host. Tests that touch this store are in `apps/senvakara-agent/src/hub/errors/tests.rs`, `hub/sourcemaps/tests` and `hub/notices.rs`; they ran on the development PC.

## 3. Runtime vs persisted state

Runtime live connections, ADB transport handles and stream sockets remain in Rust memory. Database retains preferred routes, host definitions, non-secret UI state and last-observed metadata. Never treat last-seen as current online proof.

## 4. Sensitive data policy

- No raw passwords/private keys/tokens/ADB pairing credentials in SQLite.
- Persist only opaque references to OS keychain entries (future `credential_refs` table if needed).
- Minimize logging of terminal output, APK paths and device identifiers.
- Encrypt backups at rest if user-configured backups are offered later; deletion/migration documented.

## 5. Migration strategy

- Version each migration, test upgrade and rollback/recovery pathway; `PRAGMA user_version` or formal migration manager.
- Transactional migrations, foreign key checks, backup before destructive change.
- Add indexes based on query/profile evidence.
- Never silently merge duplicate device records based on model/name; reconciliation requires verified evidence.

## 6. Data lifecycle

Unregistering host should ask whether to retain associated device metadata/workspace references; schema's cascade behavior is only a starting point and requires confirmation at implementation. Clear stale device_routes on host removal safely. Session history retention and privacy settings are TBD.

## 7. Test cases

- Same Android via USB and Wi-Fi does not silently create unverified merge.
- Two identical-model Android phones stay separate.
- Foreign keys and workspace restore survive restart.
- Unplugged Android route becomes unavailable without deleting user display labels.
- Concurrent writes and upgrades preserve data integrity.
