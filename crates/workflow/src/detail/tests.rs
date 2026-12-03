use super::*;
use crate::graph::{Edge, Node};

fn row(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn a_detail_line_decodes_its_values_and_groups_rows_by_kind() {
    let got = parse_details(&[
        "SV_DETAIL ports proto=tcp addr=0.0.0.0 port=80 listening=yes",
        "SV_DETAIL service unit=nginx active=active sub=running since=Mon%202026-12-01%2010%3A00",
        "SV_DETAIL ports proto=tcp addr=%5B%3A%3A%5D port=443 listening=yes",
    ]);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].kind, DetailKind::Ports);
    assert_eq!(got[0].rows.len(), 2);
    assert_eq!(got[0].rows[1]["addr"], "[::]");
    assert_eq!(got[1].rows[0]["since"], "Mon 2026-12-01 10:00");
    assert_eq!(summary(&got).as_deref(), Some("listening on 80, 443"));
}

#[test]
fn unknown_kinds_keys_and_odd_words_are_ignored() {
    let got = parse_details(&[
        "SV_DETAIL rootkit pwn=1",
        "SV_DETAIL service Unit=x unit=ok evil_key=1 novalue =empty",
        "SV_DETAIL service",
        "SV_DETAILX service unit=x",
        "  SV_DETAIL service unit=indented",
        "SV_DETAIL res load1=0.5 path=%ZZbroken%4",
    ]);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0].rows, [row(&[("unit", "ok")])]);
    assert_eq!(got[1].rows[0]["path"], "%ZZbroken%4");
}

#[test]
fn hostile_values_are_cleaned_and_bounded() {
    let escape = "%1B%5B31mred%0Anext%00";
    let long = "a".repeat(400);
    let line = format!("SV_DETAIL journal line={escape}");
    let got = parse_details(&[&line, &format!("SV_DETAIL journal line={long}")]);
    let value = &got[0].rows[0]["line"];
    assert!(!value.chars().any(char::is_control), "{value:?}");
    assert!(value.contains("red next"), "{value:?}");
    let cut = &got[0].rows[1]["line"];
    assert!(
        cut.len() <= MAX_DETAIL_VALUE && cut.ends_with("..."),
        "{}",
        cut.len()
    );
    // Multi-byte text is cut on a character boundary.
    let wide = format!("SV_DETAIL journal line={}", "é".repeat(150));
    let got = parse_details(&[&wide]);
    assert!(got[0].rows[0]["line"].len() <= MAX_DETAIL_VALUE);
    // A line over 512 bytes is dropped whole, not cut.
    let over = format!("SV_DETAIL res path=/{}", "b".repeat(MAX_DETAIL_LINE));
    assert!(parse_details(&[&over]).is_empty());
}

#[test]
fn a_node_keeps_32_lines_and_a_host_64_kib() {
    let lines: Vec<String> = (0..50)
        .map(|i| format!("SV_DETAIL journal line=n{i}"))
        .collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let got = parse_details(&refs);
    assert_eq!(got[0].rows.len(), MAX_DETAIL_LINES);

    let filler = format!("SV_DETAIL res path={}", "x".repeat(480));
    let mut output = String::new();
    for i in 0..10 {
        output.push_str(&format!("SV_DETAILS {i}\n"));
        for _ in 0..32 {
            output.push_str(&filler);
            output.push('\n');
        }
    }
    output.push_str("SV_DETAILS_END\nSV_DETAIL journal line=after-end\n");
    let got = parse_detail_batch(&output, 10);
    let total: usize = got
        .iter()
        .flat_map(|d| d.iter().flat_map(|k| &k.rows))
        .count();
    assert!(total * filler.len() <= MAX_DETAIL_BYTES, "{total}");
    assert!(total >= MAX_DETAIL_BYTES / filler.len() - 1, "{total}");
    assert!(got[9].is_empty(), "the cap stops before the last section");
}

#[test]
fn a_batch_section_out_of_range_or_outside_a_section_counts_for_nothing() {
    let output = "SV_DETAIL res load1=9\nSV_DETAILS 7\nSV_DETAIL res load1=8\n\
                  SV_DETAILS 1\nnoise\nSV_DETAIL res load1=1\nSV_DETAIL journal line=x\n\
                  SV_DETAIL fw tool=ufw\nSV_DETAILS_END\n";
    let got = parse_detail_batch(output, 2);
    assert!(got[0].is_empty());
    assert_eq!(got[1][0].rows[0]["load1"], "1");
    // Root-only kinds never count in the user batch, whatever a host prints.
    assert_eq!(got[1].len(), 1, "{got:?}");
}

fn wf_with(module: &str) -> Workflow {
    let node = |id: &str, module: &str| -> Node {
        serde_json::from_value(serde_json::json!({ "id": id, "module": module })).unwrap()
    };
    let mut host = node("h", "host.ssh");
    host.binding = Some(Binding::Host {
        host_id: "host-1".into(),
    });
    let mut wf = Workflow::default();
    wf.nodes.push(host);
    wf.nodes.push(node("s", module));
    wf.edges.push(Edge {
        from: "s".into(),
        to: "h".into(),
        kind: EdgeKind::Target,
        when: Default::default(),
    });
    wf
}

#[test]
fn the_user_batch_never_holds_a_root_only_probe() {
    let catalog = Catalog::bundled().unwrap();
    for module in [
        "database.postgresql",
        "networking.firewall",
        "networking.nginx",
    ] {
        let wf = wf_with(module);
        let probes = detail_probes(&wf, &catalog, &BTreeMap::new());
        assert!(probes
            .iter()
            .all(|p| p.kinds.iter().all(|k| !k.root_only())));
        let refs: Vec<&DetailProbe> = probes.iter().collect();
        let batch = detail_batch(&refs);
        assert!(!batch.contains("journalctl") && !batch.contains("ufw status"));
    }
    // Even a probe handed in with a root kind loses it in the batch.
    let forced = DetailProbe {
        node_id: "s".into(),
        host_id: "host-1".into(),
        kinds: vec![DetailKind::Journal, DetailKind::Fw, DetailKind::Res],
        target: DetailTarget {
            unit: Some("nginx".into()),
            ..Default::default()
        },
    };
    let batch = detail_batch(&[&forced]);
    assert!(!batch.contains("journalctl") && !batch.contains("firewall-cmd"));
    assert!(batch.contains("/proc/loadavg"));
    assert!(batch.starts_with("echo 'SV_DETAILS 0'\ntimeout -k 2 10 bash -c '"));
    assert!(batch.ends_with("echo 'SV_DETAILS_END'\n"));
    assert!(batch.contains("head -n 32 | cut -b 1-513"));
}

#[test]
fn nodes_offer_their_kinds_and_anchors_their_host() {
    let catalog = Catalog::bundled().unwrap();
    let wf = wf_with("database.postgresql");
    let probes = detail_probes(&wf, &catalog, &BTreeMap::new());
    let by: BTreeMap<&str, &DetailProbe> = probes.iter().map(|p| (p.node_id.as_str(), p)).collect();
    assert_eq!(by["h"].kinds, [DetailKind::Res]);
    assert_eq!(by["h"].host_id, "host-1");
    let pg = &by["s"];
    assert!(pg.kinds.contains(&DetailKind::Db));
    assert_eq!(pg.target.unit.as_deref(), Some("postgresql"));
    let dnf = BTreeMap::from([("host-1".to_string(), PackageManager::Dnf)]);
    let probes = detail_probes(&wf, &catalog, &dnf);
    let pg = probes.iter().find(|p| p.node_id == "s").unwrap();
    assert_eq!(pg.target.unit.as_deref(), Some("postgresql-18"));
    let fw = catalog.get("networking.firewall").unwrap();
    assert_eq!(offered(fw), [DetailKind::Fw]);
    assert!(offered(catalog.get("automation.wait").unwrap()).is_empty());
}

#[test]
fn a_port_setting_reaches_the_probe_as_a_quoted_export() {
    let catalog = Catalog::bundled().unwrap();
    let mut wf = wf_with("database.valkey");
    wf.nodes[1]
        .params
        .insert("port".into(), serde_json::json!(6390));
    let probes = detail_probes(&wf, &catalog, &BTreeMap::new());
    let valkey = probes.iter().find(|p| p.node_id == "s").unwrap();
    assert_eq!(valkey.target.ports, [6390]);
    let exports = valkey.target.exports();
    assert!(
        exports.contains("export SV_DETAIL_PORTS='6390'\n"),
        "{exports}"
    );
    assert!(exports.contains("export SV_DETAIL_UNIT='valkey-server'\n"));
}

#[test]
fn the_root_call_takes_only_offered_root_kinds() {
    let target = DetailTarget {
        unit: Some("nginx".into()),
        ..Default::default()
    };
    let offered = [DetailKind::Service, DetailKind::Journal];
    assert_eq!(
        root_detail_args(
            &offered,
            &[DetailKind::Journal, DetailKind::Journal],
            &target
        )
        .unwrap(),
        ["nginx", "journal"]
    );
    assert!(root_detail_args(&offered, &[DetailKind::Service], &target).is_err());
    assert!(root_detail_args(&offered, &[DetailKind::Fw], &target).is_err());
    assert!(root_detail_args(&offered, &[], &target).is_err());
    let no_unit = DetailTarget::default();
    assert!(root_detail_args(&offered, &[DetailKind::Journal], &no_unit).is_err());
    assert_eq!(
        root_detail_args(&[DetailKind::Fw], &[DetailKind::Fw], &no_unit).unwrap(),
        ["", "fw"]
    );
    assert!(ROOT_DETAIL_SCRIPT.starts_with("exec </dev/null\necho SV_ROOT_OK\n"));
}

#[test]
fn summaries_read_like_a_card_line() {
    let detail = |kind, rows: Vec<BTreeMap<String, String>>| NodeDetail { kind, rows };
    let pg = [detail(
        DetailKind::Db,
        vec![row(&[
            ("engine", "postgresql"),
            ("version", "18"),
            ("ready", "yes"),
        ])],
    )];
    assert_eq!(
        summary(&pg).as_deref(),
        Some("PostgreSQL 18 accepting connections")
    );
    let running = row(&[("container", "a"), ("state", "running")]);
    let apps = [detail(DetailKind::Service, vec![running.clone(); 3])];
    assert_eq!(summary(&apps).as_deref(), Some("3 of 3 containers running"));
    let unit = [detail(
        DetailKind::Service,
        vec![row(&[
            ("active", "failed"),
            ("sub", "failed"),
            ("restarts", "4"),
        ])],
    )];
    assert_eq!(
        summary(&unit).as_deref(),
        Some("failed (failed), restarted 4 times")
    );
    let host = [detail(
        DetailKind::Res,
        vec![row(&[
            ("load1", "0.25"),
            ("mem_total_kb", "4000000"),
            ("mem_avail_kb", "524288"),
            ("disk_free_kb", "20971520"),
        ])],
    )];
    assert_eq!(
        summary(&host).as_deref(),
        Some("load 0.25, 512 MiB of 3.8 GiB memory free, 20 GiB disk free")
    );
    let quiet = [detail(
        DetailKind::Ports,
        vec![row(&[("port", "8080"), ("listening", "no")])],
    )];
    assert_eq!(
        summary(&quiet).as_deref(),
        Some("nothing listening on 8080")
    );
    assert_eq!(summary(&[]), None);
}
