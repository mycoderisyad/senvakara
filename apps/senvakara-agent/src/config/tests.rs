use super::*;

const HASH: &str = "8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4";

fn with(extra: &str) -> String {
    format!(r#"{{"secret_sha256": "{HASH}"{extra}}}"#)
}

fn key_of(text: &str) -> String {
    Config::parse(text).unwrap_err().key
}

#[test]
fn a_file_with_only_the_secret_hash_gets_the_defaults() {
    let config = Config::parse(&with("")).unwrap();
    assert_eq!(config.roles, [Role::Collector]);
    assert_eq!(config.sample_interval_secs, 15);
    assert_eq!(config.store_cap_bytes, 256 * 1024 * 1024);
    assert_eq!(config.socket_path, PathBuf::from(DEFAULT_SOCKET_PATH));
    assert_eq!(
        config.store_path(),
        PathBuf::from("/var/lib/senvakara-agent/metrics.db")
    );
    assert_eq!(config.max_connections, 8);
    assert_eq!(config.secret.to_hex(), HASH);
}

#[test]
fn every_key_is_read_and_unknown_keys_are_ignored() {
    let text = with(
        r#", "roles": ["collector", "hub_uptime", "hub_errors"],
            "sample_interval_secs": 30, "store_cap_mb": 64,
            "socket_path": "/tmp/a.sock", "data_dir": "/srv/agent",
            "max_connections": 2, "max_series": 500, "added_later": {"x": 1}"#,
    );
    let config = Config::parse(&text).unwrap();
    assert_eq!(config.roles.len(), 3);
    assert_eq!(config.sample_interval_secs, 30);
    assert_eq!(config.store_cap_bytes, 64 * 1024 * 1024);
    assert_eq!(config.data_dir, PathBuf::from("/srv/agent"));
    assert_eq!((config.max_connections, config.max_series), (2, 500));
}

#[test]
fn a_bad_value_names_its_key() {
    assert_eq!(
        key_of(&with(r#", "sample_interval_secs": 7"#)),
        "sample_interval_secs"
    );
    assert_eq!(
        key_of(&with(r#", "sample_interval_secs": "15""#)),
        "sample_interval_secs"
    );
    assert_eq!(key_of(&with(r#", "store_cap_mb": 1"#)), "store_cap_mb");
    assert_eq!(key_of(&with(r#", "store_cap_mb": -5"#)), "store_cap_mb");
    assert_eq!(key_of(&with(r#", "roles": []"#)), "roles");
    assert_eq!(key_of(&with(r#", "roles": ["hub"]"#)), "roles");
    assert_eq!(
        key_of(&with(r#", "roles": ["collector", "collector"]"#)),
        "roles"
    );
    assert_eq!(
        key_of(&with(r#", "socket_path": "agent.sock""#)),
        "socket_path"
    );
    assert_eq!(key_of(&with(r#", "data_dir": 5"#)), "data_dir");
    assert_eq!(
        key_of(&with(r#", "max_connections": 0"#)),
        "max_connections"
    );
    assert_eq!(key_of(&with(r#", "max_series": 10"#)), "max_series");
    let error = Config::parse(&with(r#", "store_cap_mb": 1"#)).unwrap_err();
    assert_eq!(error.to_string(), "store_cap_mb: 1 is outside 16 to 65536");
}

#[test]
fn a_missing_or_malformed_secret_hash_refuses_the_start() {
    assert_eq!(key_of("{}"), "secret_sha256");
    assert_eq!(key_of(r#"{"secret_sha256": "abc"}"#), "secret_sha256");
    assert_eq!(key_of("[1, 2]"), "(file)");
    assert_eq!(key_of("not json"), "(file)");
}

#[test]
fn a_missing_file_names_the_file() {
    let path = std::env::temp_dir().join("senvakara-agent-no-such-config.json");
    let error = Config::load(&path).unwrap_err();
    assert_eq!(error.key, path.display().to_string());
}

#[test]
fn the_gate_socket_has_the_module_default_and_can_be_moved() {
    let config = Config::parse(&with("")).unwrap();
    assert_eq!(config.docker_gate, PathBuf::from(crate::gate::SOCKET_PATH));
    let moved = Config::parse(&with(r#", "docker_gate_socket": "/run/x/gate.sock""#)).unwrap();
    assert_eq!(moved.docker_gate, PathBuf::from("/run/x/gate.sock"));
    assert_eq!(
        key_of(&with(r#", "docker_gate_socket": "gate.sock""#)),
        "docker_gate_socket"
    );
}

#[test]
fn a_hub_file_adds_its_roles_and_settings_to_the_agent_file() {
    let hub = r#"{"roles": ["hub_uptime", "hub_errors"], "intake_port": 9100,
                  "intake_trust_forwarded_for": true, "hub_store_cap_mb": 64}"#;
    let config = Config::parse_with_hub(&with(""), Some(hub)).unwrap();
    assert_eq!(
        config.roles,
        [Role::Collector, Role::HubUptime, Role::HubErrors]
    );
    assert_eq!(config.hub.intake_port, 9100);
    assert!(config.hub.trust_forwarded_for);
    assert_eq!(config.hub.store_cap_bytes, 64 * 1024 * 1024);
    // The agent file's own roles are kept, a role named twice once.
    let both = with(r#", "roles": ["collector", "hub_errors"]"#);
    let config = Config::parse_with_hub(&both, Some(r#"{"roles": ["hub_errors"]}"#)).unwrap();
    assert_eq!(config.roles, [Role::Collector, Role::HubErrors]);
}

#[test]
fn a_hub_file_holds_hub_settings_only() {
    let refused = |hub: &str| Config::parse_with_hub(&with(""), Some(hub)).unwrap_err();
    for hub in [
        r#"{"secret_sha256": "00"}"#,
        r#"{"socket_path": "/tmp/x.sock"}"#,
        r#"{"roles": ["collector"]}"#,
        r#"{"roles": []}"#,
        r#"{"roles": "hub_uptime"}"#,
        r#"{"intake_added_later": 1}"#,
        "[]",
        "not json",
    ] {
        assert_eq!(refused(hub).key, "(hub file)", "{hub}");
    }
    // A bad value of a hub key names that key, as in the agent file.
    let error = refused(r#"{"intake_bind": "0.0.0.0"}"#);
    assert_eq!(error.key, "intake_bind");
}

#[test]
fn a_missing_hub_file_names_the_file() {
    let dir = std::env::temp_dir().join(format!("sv-agent-config-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let main = dir.join("agent.json");
    std::fs::write(&main, with("")).unwrap();
    let hub = dir.join("no-such-hub.json");
    let error = Config::load_with_hub(&main, Some(&hub)).unwrap_err();
    assert_eq!(error.key, hub.display().to_string());
    let _ = std::fs::remove_dir_all(&dir);
}
