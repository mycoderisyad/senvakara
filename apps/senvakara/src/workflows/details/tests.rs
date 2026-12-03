use super::*;

fn detail(kind: DetailKind, rows: &[&[(&str, &str)]]) -> NodeDetail {
    NodeDetail {
        kind,
        rows: rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect()
            })
            .collect(),
    }
}

fn block<'a>(blocks: &'a [Block], heading: &str) -> &'a Block {
    blocks
        .iter()
        .find(|b| b.heading == heading)
        .unwrap_or_else(|| panic!("no {heading} block in {blocks:?}"))
}

fn row<'a>(block: &'a Block, label: &str) -> &'a Row {
    block
        .rows
        .iter()
        .find(|r| r.label == label)
        .unwrap_or_else(|| panic!("no {label} row in {block:?}"))
}

#[test]
fn a_running_unit_reads_as_state_since_memory_and_restarts() {
    let found = blocks(&[detail(
        DetailKind::Service,
        &[&[
            ("unit", "nginx.service"),
            ("active", "active"),
            ("sub", "running"),
            ("since", "Thu 2026-12-04 10:12:33 UTC"),
            ("memory", "52428800"),
            ("restarts", "0"),
        ]],
    )]);
    let service = block(&found, "Service");
    let state = row(service, "State");
    assert_eq!((state.value.as_str(), state.tone), ("Running", "live"));
    assert_eq!(row(service, "Since").value, "Thu 2026-12-04 10:12:33 UTC");
    assert_eq!(row(service, "Memory").value, "50 MiB");
    assert!(row(service, "Memory").mono);
    assert_eq!(row(service, "Restarts").value, "0");
}

#[test]
fn a_unit_that_stopped_says_so_with_its_sub_state_and_skips_what_systemd_did_not_count() {
    let found = blocks(&[detail(
        DetailKind::Service,
        &[&[
            ("unit", "nginx.service"),
            ("active", "inactive"),
            ("sub", "dead"),
            ("memory", "18446744073709551615"),
        ]],
    )]);
    let service = block(&found, "Service");
    let state = row(service, "State");
    assert_eq!(
        (state.value.as_str(), state.tone),
        ("Stopped (dead)", "attention")
    );
    assert!(service.rows.iter().all(|r| r.label != "Memory"));
    let failed = blocks(&[detail(
        DetailKind::Service,
        &[&[
            ("unit", "a.service"),
            ("active", "failed"),
            ("sub", "failed"),
        ]],
    )]);
    assert_eq!(row(block(&failed, "Service"), "State").value, "Failed");
}

#[test]
fn ports_are_listed_by_number_with_listening_as_a_word_and_a_shape() {
    let found = blocks(&[detail(
        DetailKind::Ports,
        &[
            &[
                ("port", "443"),
                ("proto", "tcp"),
                ("listening", "yes"),
                ("addr", "0.0.0.0"),
            ],
            &[
                ("port", "80"),
                ("proto", "tcp"),
                ("listening", "yes"),
                ("addr", "*"),
            ],
            &[("port", "8080"), ("listening", "no")],
            &[("port", "x"), ("listening", "yes")],
        ],
    )]);
    let ports = block(&found, "Ports");
    let labels: Vec<&str> = ports.rows.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(labels, ["80/tcp", "443/tcp", "8080"]);
    assert_eq!(
        (ports.rows[0].value.as_str(), ports.rows[0].tone),
        ("Listening", "live")
    );
    assert_eq!(ports.rows[0].detail, "");
    assert_eq!(ports.rows[1].detail, "0.0.0.0");
    assert_eq!(
        (ports.rows[2].value.as_str(), ports.rows[2].tone),
        ("Not listening", "idle")
    );
    assert!(ports.rows.iter().all(|r| r.label_mono));
}

#[test]
fn containers_show_state_health_and_ports_and_a_compose_service_counts_as_containers() {
    let found = blocks(&[
        detail(
            DetailKind::Container,
            &[
                &[
                    ("name", "web-1"),
                    ("state", "running"),
                    ("health", "healthy"),
                    ("ports", "0.0.0.0:80->80/tcp"),
                ],
                &[("name", "db-1"), ("state", "exited")],
            ],
        ),
        detail(
            DetailKind::Service,
            &[&[("container", "cache-1"), ("state", "restarting")]],
        ),
    ]);
    let containers = block(&found, "Containers");
    assert_eq!(containers.rows.len(), 3);
    let web = row(containers, "web-1");
    assert_eq!((web.value.as_str(), web.tone), ("Running", "live"));
    assert_eq!(web.detail, "Health: healthy · 0.0.0.0:80->80/tcp");
    assert_eq!(row(containers, "db-1").tone, "attention");
    assert_eq!(row(containers, "cache-1").value, "Restarting");
    // A compose service has no unit, so there is no Service block.
    assert!(found.iter().all(|b| b.heading != "Service"));
}

#[test]
fn docker_that_cannot_be_read_is_said_instead_of_an_empty_block() {
    let found = blocks(&[detail(DetailKind::Container, &[&[("docker", "no access")]])]);
    let containers = block(&found, "Containers");
    assert_eq!(containers.rows[0].label, "Docker");
    assert_eq!(containers.rows[0].value, "This user cannot read containers");
    let missing = blocks(&[detail(DetailKind::Service, &[&[("docker", "missing")]])]);
    assert_eq!(block(&missing, "Containers").rows[0].value, "Not installed");
}

#[test]
fn a_database_says_whether_it_answers_and_which_version() {
    let found = blocks(&[detail(
        DetailKind::Db,
        &[&[
            ("engine", "postgresql"),
            ("version", "16"),
            ("ready", "yes"),
        ]],
    )]);
    let db = block(&found, "Database");
    let answer = row(db, "Answer");
    assert_eq!(
        (answer.value.as_str(), answer.tone),
        ("Accepting connections", "live")
    );
    assert_eq!(row(db, "Version").value, "PostgreSQL 16");
    let locked = blocks(&[detail(
        DetailKind::Db,
        &[&[("engine", "redis"), ("ready", "yes"), ("auth", "required")]],
    )]);
    assert_eq!(
        row(block(&locked, "Database"), "Answer").value,
        "Answers and asks for a password"
    );
    let down = blocks(&[detail(
        DetailKind::Db,
        &[&[("engine", "mariadb"), ("ready", "no")]],
    )]);
    let db = block(&down, "Database");
    assert_eq!(row(db, "Answer").tone, "attention");
    assert!(db.rows.iter().all(|r| r.label != "Version"));
}

#[test]
fn resources_give_load_memory_and_disk_in_readable_sizes() {
    let found = blocks(&[detail(
        DetailKind::Res,
        &[
            &[
                ("load1", "0.42"),
                ("load5", "0.40"),
                ("load15", "0.31"),
                ("cpus", "4"),
                ("mem_total_kb", "4000000"),
                ("mem_avail_kb", "1048576"),
                ("disk_total_kb", "41943040"),
                ("disk_free_kb", "20971520"),
            ],
            &[("path", "/srv/app"), ("path_free_kb", "2048")],
        ],
    )]);
    let res = block(&found, "Resources");
    let load = row(res, "Load");
    assert_eq!(load.value, "0.42, 0.40, 0.31");
    assert_eq!(load.detail, "4 CPUs");
    assert_eq!(row(res, "Memory").value, "1.0 GiB free of 3.8 GiB");
    assert_eq!(row(res, "Disk").value, "20.0 GiB free of 40.0 GiB");
    assert_eq!(row(res, "App folder").value, "2 MiB free at /srv/app");
}

#[test]
fn a_block_shows_at_most_fifty_rows_and_counts_the_rest() {
    let many: Vec<Vec<(String, String)>> = (1..=60)
        .map(|i| {
            vec![
                ("port".to_string(), i.to_string()),
                ("listening".to_string(), "yes".to_string()),
            ]
        })
        .collect();
    let rows: Vec<Vec<(&str, &str)>> = many
        .iter()
        .map(|r| r.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect())
        .collect();
    let refs: Vec<&[(&str, &str)]> = rows.iter().map(Vec::as_slice).collect();
    let found = blocks(&[detail(DetailKind::Ports, &refs)]);
    let ports = block(&found, "Ports");
    assert_eq!(ports.rows.len(), MAX_ROWS);
    assert_eq!(ports.more, 10);
    assert_eq!(ports.more_text(), "and 10 more");
    let one = blocks(&[detail(
        DetailKind::Ports,
        &[&[("port", "1"), ("listening", "yes")]],
    )]);
    assert_eq!(block(&one, "Ports").more_text(), "");
}

#[test]
fn root_only_kinds_and_empty_details_make_no_block() {
    let found = blocks(&[
        detail(DetailKind::Fw, &[&[("tool", "ufw")]]),
        detail(DetailKind::Journal, &[&[("line", "started")]]),
        detail(DetailKind::Db, &[]),
    ]);
    assert!(found.is_empty());
    assert!(blocks(&[]).is_empty());
}

#[test]
fn blocks_come_in_a_fixed_order_whatever_order_the_kinds_arrived_in() {
    let found = blocks(&[
        detail(DetailKind::Res, &[&[("load1", "1.0")]]),
        detail(
            DetailKind::Ports,
            &[&[("port", "22"), ("listening", "yes")]],
        ),
        detail(
            DetailKind::Service,
            &[&[("unit", "ssh.service"), ("active", "active")]],
        ),
    ]);
    let headings: Vec<&str> = found.iter().map(|b| b.heading).collect();
    assert_eq!(headings, ["Service", "Ports", "Resources"]);
}

#[test]
fn the_card_shows_its_summary_only_while_running_or_degraded_and_no_run_is_going() {
    let said = Some("listening on 80, 443");
    assert_eq!(
        card_summary(NodeState::Running, said, false),
        "listening on 80, 443"
    );
    assert_eq!(
        card_summary(
            NodeState::Degraded,
            Some("2 of 3 containers running"),
            false
        ),
        "2 of 3 containers running"
    );
    for state in [
        NodeState::Stopped,
        NodeState::Failed,
        NodeState::NotInstalled,
        NodeState::Unknown,
        NodeState::Unsupported,
        NodeState::Misconfigured,
    ] {
        assert_eq!(card_summary(state, said, false), "", "{state:?}");
    }
    assert_eq!(card_summary(NodeState::Running, said, true), "");
    assert_eq!(card_summary(NodeState::Running, None, false), "");
    assert_eq!(card_summary(NodeState::Running, Some("  "), false), "");
}

#[test]
fn only_root_only_kinds_get_a_button_and_each_gets_one() {
    let offered = [
        DetailKind::Service,
        DetailKind::Journal,
        DetailKind::Fw,
        DetailKind::Journal,
        DetailKind::Res,
    ];
    assert_eq!(
        root_buttons(&offered),
        [
            (DetailKind::Journal, "Show recent log lines"),
            (DetailKind::Fw, "Show firewall rules")
        ]
    );
    assert!(root_buttons(&[DetailKind::Service, DetailKind::Ports]).is_empty());
}

#[test]
fn the_catalog_offers_the_firewall_button_to_firewall_nodes_and_log_lines_to_services_that_ask() {
    let catalog = senvakara_app::catalog();
    let fw = catalog.get("networking.firewall").unwrap();
    assert_eq!(
        module_buttons(fw),
        [(DetailKind::Fw, "Show firewall rules")]
    );
    let host = catalog.get("host.ssh").unwrap();
    assert!(module_buttons(host).is_empty());
}

#[test]
fn the_checked_time_is_hours_and_minutes_in_the_given_zone() {
    // 2026-12-04 14:05:30 UTC.
    let at = 1_796_393_130_000;
    assert_eq!(clock_in(at, &chrono::Utc).as_deref(), Some("14:05"));
    assert!(checked_text(at).starts_with("Checked "));
    assert_eq!(checked_text(u64::MAX), "");
}

#[test]
fn ufw_rules_become_three_columns_and_the_header_lines_are_skipped() {
    let ufw = |line: &str| detail(DetailKind::Fw, &[&[("tool", "ufw"), ("line", line)]]);
    let details = [
        detail(
            DetailKind::Fw,
            &[&[("tool", "ufw"), ("line", "Status: active")]],
        ),
        ufw("     To                         Action      From"),
        ufw("[ 1] 22/tcp                     ALLOW IN    Anywhere"),
        ufw("[ 2] 80/tcp (v6)                ALLOW IN    Anywhere (v6)"),
    ];
    let table = rules(&details).unwrap();
    assert_eq!(table.heads, ["To", "Action", "From"]);
    assert_eq!(table.rows.len(), 2);
    assert_eq!(table.rows[0], ["22/tcp", "ALLOW IN", "Anywhere"]);
    assert_eq!(table.rows[1], ["80/tcp (v6)", "ALLOW IN", "Anywhere (v6)"]);
    assert_eq!(table.note, "");
}

#[test]
fn firewalld_zones_and_a_host_without_a_firewall_are_told_plainly() {
    let zones = rules(&[detail(
        DetailKind::Fw,
        &[&[
            ("tool", "firewalld"),
            ("zone", "public"),
            ("ports", "80/tcp 443/tcp"),
            ("services", "ssh"),
        ]],
    )])
    .unwrap();
    assert_eq!(zones.heads, ["Zone", "Ports", "Services"]);
    assert_eq!(zones.rows[0], ["public", "80/tcp 443/tcp", "ssh"]);
    let none = rules(&[detail(
        DetailKind::Fw,
        &[&[("tool", "none"), ("active", "no")]],
    )])
    .unwrap();
    assert!(none.rows.is_empty());
    assert_eq!(none.note, "No firewall is active on this host.");
    assert_eq!(rules(&[]), None);
}

#[test]
fn log_lines_are_capped_at_twenty_and_none_means_nothing_was_read() {
    let lines: Vec<[(&str, &str); 1]> = (0..30).map(|_| [("line", "started nginx")]).collect();
    let refs: Vec<&[(&str, &str)]> = lines.iter().map(|l| l.as_slice()).collect();
    let got = log_lines(&[detail(DetailKind::Journal, &refs)]).unwrap();
    assert_eq!(got.len(), 20);
    assert_eq!(log_lines(&[detail(DetailKind::Journal, &[])]), None);
    assert_eq!(log_lines(&[]), None);
}
