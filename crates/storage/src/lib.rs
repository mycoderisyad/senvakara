//! SQLite persistence (task CORE-02). Stores metadata only; secrets live in
//! the OS credential store and are referenced by opaque ids (ADR-009).
//!
//! Migrations are versioned with `PRAGMA user_version` and applied in a
//! transaction (docs/DATABASE.md §5).

mod agents;
mod alerts;
mod apps;
mod connections;
mod devices;
mod facts;
mod github;
mod graphs;
mod history;
mod hosts;
mod hub;
mod keychain;
mod named_files;
mod outputs;
mod posture;
mod recipes;
mod retention;
mod runs;
mod workflows;
mod workspaces;

pub use agents::{AgentRecord, MAX_AGENT_VERSION_LEN};
pub use alerts::{
    AlertSettingsRow, InboxRow, InboxSave, RuleRow, RuleSave, RuleSeed, RuleStateRow,
    DEFAULT_BACKGROUND_SECS, MAX_INBOX_EVENTS, MAX_RULE_JSON_LEN, MIN_BACKGROUND_SECS,
};
pub use apps::{
    AppRecord, ComponentRecord, ComponentSave, COMPONENT_KINDS, COMPONENT_SOURCES,
    MAX_APP_NAME_LEN, MAX_COMPONENT_NAME_LEN, MAX_LOCATOR_LEN,
};
pub use connections::{
    new_connection_id, ConnectionRecord, ConnectionSave, CONNECTION_OUTCOMES, CONNECTION_PROVIDERS,
    MAX_CONNECTION_NAME_LEN, MAX_CONNECTION_NOTE_LEN, MAX_CONNECTION_SCOPE_LEN,
};
pub use devices::DeviceRouteRecord;
pub use facts::{HostFactsRecord, MAX_FACTS_JSON_LEN};
pub use github::{GithubAccountRecord, GithubAccountSave, GithubTokenRefs, MAX_GITHUB_LOGIN_LEN};
pub use graphs::{WorkflowRecord, WorkflowSave, MAX_WORKFLOW_NAME_LEN};
pub use history::{RunDetail, RunRow, StepRow};
pub use hosts::{
    is_rdp_fingerprint, HostRecord, HostUpsert, Protocol, RdpEndpoint, RdpSecurity, SshAuth,
    SshEndpoint, VpnEndpoint, MAX_GROUP_LEN, MAX_SNIPPET_LEN, MAX_TAGS, MAX_TAG_LEN,
    MAX_VPN_ENDPOINTS,
};
pub use hub::{
    is_check_id, HubCheckLink, HubRecord, MAX_CHECK_ID_LEN, MAX_HUB_OPTIONS_LEN, MAX_HUB_URL_LEN,
};
pub use keychain::{KeyKind, KeyRecord, KeyUpsert, MAX_KEY_LABEL_LEN};
pub use named_files::{NamedFileRecord, MAX_NAMED_FILES, MAX_NAMED_PATH_LEN, NAMED_FILE_KINDS};
pub use outputs::{StepOutput, MAX_OUTPUT_KEY_LEN, MAX_OUTPUT_VALUE_LEN};
pub use posture::{PostureRecord, MAX_POSTURE_JSON_LEN};
pub use recipes::{RecipePermissions, RecipeRecord, RecipeSave, RecipeStep};
pub use runs::{RunStart, StepOutcome, RUN_MODES, SCRIPT_SOURCES, SCRIPT_VARIANTS};
pub use workflows::{RunRecord, StepRecord};
pub use workspaces::{PanelRecord, WorkspaceRecord, WorkspaceSave};

use rusqlite::Connection;
use std::path::Path;

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_workspaces.sql"),
    include_str!("../migrations/0003_workflows.sql"),
    include_str!("../migrations/0004_recipes.sql"),
    include_str!("../migrations/0005_credentials.sql"),
    include_str!("../migrations/0006_workflow_graphs.sql"),
    include_str!("../migrations/0007_host_posture.sql"),
    include_str!("../migrations/0008_github_accounts.sql"),
    include_str!("../migrations/0009_workflow_runs_v2.sql"),
    include_str!("../migrations/0010_rdp_trust.sql"),
    include_str!("../migrations/0011_monitoring_apps.sql"),
    include_str!("../migrations/0012_provider_connections.sql"),
    include_str!("../migrations/0013_alert_rules.sql"),
    include_str!("../migrations/0014_alert_inbox.sql"),
    include_str!("../migrations/0015_monitor_agents.sql"),
    include_str!("../migrations/0016_monitor_named_files.sql"),
    include_str!("../migrations/0017_monitor_hub.sql"),
];

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("database schema v{found} is newer than this app supports (v{supported})")]
    TooNew { found: u32, supported: u32 },
}

pub type Result<T> = std::result::Result<T, StorageError>;

/// How long a statement waits for a lock held by another connection.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        // Wait instead of failing with SQLITE_BUSY when another connection
        // (a second front end, a probe on the same file) holds the write lock.
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let mut db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    pub fn schema_version(&self) -> Result<u32> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    fn migrate(&mut self) -> Result<()> {
        let current = self.schema_version()? as usize;
        if current > MIGRATIONS.len() {
            return Err(StorageError::TooNew {
                found: current as u32,
                supported: MIGRATIONS.len() as u32,
            });
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
            let tx = self.conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as u32)?;
            tx.commit()?;
        }
        Ok(())
    }
}

pub(crate) fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_fresh_db_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("svk-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.db");
        let latest = MIGRATIONS.len() as u32;
        assert_eq!(Db::open(&path).unwrap().schema_version().unwrap(), latest);
        // Re-opening must not re-run migrations.
        assert_eq!(Db::open(&path).unwrap().schema_version().unwrap(), latest);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn waits_for_locks_instead_of_failing_at_once() {
        let db = Db::open_in_memory().unwrap();
        let ms: i64 = db
            .conn
            .pragma_query_value(None, "busy_timeout", |r| r.get(0))
            .unwrap();
        assert_eq!(ms, BUSY_TIMEOUT.as_millis() as i64);
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len() as u32);
    }

    #[test]
    fn upgrading_from_v4_keeps_hosts_signing_in_with_their_key_file() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for sql in &MIGRATIONS[..4] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 4).unwrap();
        conn.execute_batch(
            "INSERT INTO hosts(id, display_name, os_family, trust_state) VALUES('h1','Fedora','linux','trusted');
             INSERT INTO host_endpoints(id, host_id, transport, address, port, fingerprint)
                 VALUES('e1','h1','ssh','192.0.2.10',22,'SHA256:abc');
             INSERT INTO ssh_settings(endpoint_id, username, private_key_path, passphrase_ref)
                 VALUES('e1','dev','C:\\keys\\id','secret-p');",
        )
        .unwrap();

        let db = Db::init(conn).unwrap();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len() as u32);
        let host = db.get_host("h1").unwrap();
        assert_eq!(host.protocol, Protocol::Ssh);
        assert_eq!(host.trust_state, "trusted");
        assert!(host.tags.is_empty() && host.group_name.is_none() && host.rdp.is_none());
        let ssh = host.ssh.unwrap();
        assert_eq!(ssh.fingerprint.as_deref(), Some("SHA256:abc"));
        assert_eq!(ssh.username, "dev");
        assert_eq!(
            ssh.auth,
            SshAuth::KeyFile {
                path: r"C:\keys\id".into()
            }
        );
        assert_eq!(ssh.passphrase_ref.as_deref(), Some("secret-p"));
        assert_eq!(ssh.password_ref, None);
        // The rebuilt table still cascades from its endpoint.
        db.delete_host("h1").unwrap();
        let n: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM ssh_settings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn upgrading_from_v7_adds_github_accounts_and_keeps_what_was_there() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for sql in &MIGRATIONS[..7] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 7).unwrap();
        conn.execute_batch(
            "INSERT INTO hosts(id, display_name, os_family, trust_state) VALUES('h1','VPS','linux','trusted');",
        )
        .unwrap();

        let mut db = Db::init(conn).unwrap();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len() as u32);
        assert_eq!(db.get_host("h1").unwrap().display_name, "VPS");
        assert!(db.list_github_accounts().unwrap().is_empty());
        let (account, _) = db
            .upsert_github_account(&GithubAccountSave {
                login: "mona".into(),
                user_id: 7,
                tokens: GithubTokenRefs {
                    access_ref: "secret-a".into(),
                    refresh_ref: Some("secret-r".into()),
                    expires_at: Some(1),
                    refresh_expires_at: Some(2),
                },
            })
            .unwrap();
        assert_eq!(db.list_github_accounts().unwrap(), vec![account]);
    }

    #[test]
    fn upgrading_from_v9_keeps_remote_desktop_hosts_without_a_pin() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for sql in &MIGRATIONS[..9] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 9).unwrap();
        conn.execute_batch(
            "INSERT INTO hosts(id, display_name, os_family, trust_state, protocol)
                 VALUES('h1','Office PC','windows','external','rdp');
             INSERT INTO rdp_settings(host_id, address, port, username, credential_target)
                 VALUES('h1','192.0.2.30',3389,'alice','TERMSRV/192.0.2.30');",
        )
        .unwrap();

        let db = Db::init(conn).unwrap();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len() as u32);
        let rdp = db.get_host("h1").unwrap().rdp.unwrap();
        assert_eq!(rdp.address, "192.0.2.30");
        assert_eq!(rdp.credential_target.as_deref(), Some("TERMSRV/192.0.2.30"));
        assert_eq!(rdp.cert_fingerprint, None);
        assert_eq!(rdp.cert_security, None);
        assert_eq!(rdp.password_ref, None);
        // The column only takes the two known values.
        let refused = db.conn.execute(
            "UPDATE rdp_settings SET cert_security='rdp' WHERE host_id='h1'",
            [],
        );
        assert!(refused.is_err());
    }

    #[test]
    fn upgrading_from_v10_adds_empty_monitoring_apps_and_keeps_hosts() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for sql in &MIGRATIONS[..10] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 10).unwrap();
        conn.execute_batch(
            "INSERT INTO hosts(id, display_name, os_family, trust_state) VALUES('h1','VPS','linux','trusted');",
        )
        .unwrap();

        let mut db = Db::init(conn).unwrap();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len() as u32);
        assert_eq!(db.get_host("h1").unwrap().display_name, "VPS");
        assert!(db.list_apps().unwrap().is_empty());
        let app = db.create_app("Shop").unwrap();
        let added = db
            .add_components(&[ComponentSave {
                app_id: app.id.clone(),
                name: "nginx".into(),
                kind: "service.systemd".into(),
                host_id: Some("h1".into()),
                locator: "nginx.service".into(),
                sources: vec!["agentless".into()],
            }])
            .unwrap();
        assert_eq!(db.list_host_components().unwrap(), added);
    }

    #[test]
    fn foreign_keys_are_enforced() {
        let db = Db::open_in_memory().unwrap();
        let err = db
            .conn
            .execute(
                "INSERT INTO host_endpoints(id,host_id,transport,address) VALUES('e','missing','ssh','x')",
                [],
            )
            .unwrap_err();
        assert!(err.to_string().contains("FOREIGN KEY"));
    }
}
