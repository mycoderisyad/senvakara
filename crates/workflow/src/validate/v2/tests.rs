use super::*;
use crate::graph::Retry;

fn node(id: &str) -> Node {
    Node {
        id: id.into(),
        module: "automation.custom_script".into(),
        ..Node::default()
    }
}

fn order(from: &str, to: &str) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind: EdgeKind::After,
        when: When::Success,
    }
}

fn frame(id: &str) -> Group {
    Group {
        id: id.into(),
        title: "Web".into(),
        color: 0,
        x: 0.0,
        y: 0.0,
        w: 100.0,
        h: 50.0,
    }
}

fn graph(nodes: Vec<Node>, edges: Vec<Edge>) -> Workflow {
    Workflow {
        nodes,
        edges,
        ..Workflow::default()
    }
}

fn messages(wf: &Workflow) -> Vec<String> {
    check(wf).into_iter().map(|p| p.message).collect()
}

#[test]
fn a_graph_without_v2_settings_has_no_v2_problems() {
    let wf = graph(vec![node("a"), node("b")], vec![order("a", "b")]);
    assert!(check(&wf).is_empty());
}

#[test]
fn a_condition_belongs_on_order_connections_only() {
    let mut wf = graph(vec![node("a"), node("b")], vec![order("a", "b")]);
    for when in [When::Success, When::Failure, When::Always] {
        wf.edges[0].when = when;
        assert!(check(&wf).is_empty(), "{when:?}");
    }
    let target = Edge {
        from: "a".into(),
        to: "b".into(),
        kind: EdgeKind::Target,
        when: When::Success,
    };
    wf.edges = vec![target.clone()];
    assert!(check(&wf).is_empty());
    wf.edges = vec![Edge {
        when: When::Failure,
        ..target
    }];
    let m = messages(&wf);
    assert!(m[0].contains("no success or failure condition"), "{m:?}");
}

#[test]
fn the_timeout_stays_between_ten_seconds_and_three_hours() {
    let mut a = node("a");
    for ok in [10, 600, 10_800] {
        a.timeout_secs = Some(ok);
        assert!(check(&graph(vec![a.clone()], vec![])).is_empty(), "{ok}");
    }
    for bad in [0, 9, 10_801] {
        a.timeout_secs = Some(bad);
        let m = messages(&graph(vec![a.clone()], vec![]));
        assert!(m[0].contains("timeout"), "{bad}: {m:?}");
    }
}

#[test]
fn retry_takes_one_to_three_tries_and_a_wait_up_to_ten_minutes() {
    let mut a = node("a");
    for (max, backoff_secs) in [(1, 1), (3, 600), (2, 30)] {
        a.retry = Some(Retry { max, backoff_secs });
        assert!(check(&graph(vec![a.clone()], vec![])).is_empty());
    }
    a.retry = Some(Retry {
        max: 0,
        backoff_secs: 5,
    });
    assert!(messages(&graph(vec![a.clone()], vec![]))[0].contains("1 to 3 times"));
    a.retry = Some(Retry {
        max: 4,
        backoff_secs: 5,
    });
    assert!(messages(&graph(vec![a.clone()], vec![]))[0].contains("1 to 3 times"));
    a.retry = Some(Retry {
        max: 1,
        backoff_secs: 601,
    });
    assert!(messages(&graph(vec![a.clone()], vec![]))[0].contains("1 to 600 seconds"));
    a.retry = Some(Retry {
        max: 1,
        backoff_secs: 0,
    });
    assert!(messages(&graph(vec![a], vec![]))[0].contains("1 to 600 seconds"));
}

#[test]
fn an_input_reads_from_a_node_that_runs_before() {
    let mut b = node("b");
    b.inputs.insert("db_url".into(), "a.url".into());
    let mut c = node("c");
    c.inputs.insert("db_url".into(), "a.url".into());
    // a -> m -> b: a is upstream of b through a chain.
    let wf = graph(
        vec![node("a"), node("m"), b, c],
        vec![order("a", "m"), order("m", "b")],
    );
    let problems = check(&wf);
    // b is fine, c has no connection to a.
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].node.as_deref(), Some("c"));
    assert!(problems[0].message.contains("does not run before"));
}

#[test]
fn a_bad_input_name_source_or_node_is_rejected() {
    let cases = [
        ("Bad", "a.url", "must start with a lowercase letter"),
        ("ok", "a", "must read"),
        ("ok", "a.", "must read"),
        ("ok", "a.bad key", "must read"),
        ("ok", "a.Url", "must read"),
        ("ok", "ghost.url", "not a node"),
        ("ok", "b.url", "does not run before"),
    ];
    for (name, source, expect) in cases {
        let mut b = node("b");
        b.inputs.insert(name.into(), source.into());
        let wf = graph(vec![node("a"), b], vec![order("a", "b")]);
        let m = messages(&wf);
        assert_eq!(m.len(), 1, "{name} {source}: {m:?}");
        assert!(m[0].contains(expect), "{name} {source}: {m:?}");
    }
}

#[test]
fn unreviewed_marks_name_a_script_or_a_setting_and_a_stale_one_is_no_problem() {
    let mut a = node("a");
    a.scripts.insert("apply.sh".into(), "echo".into());
    a.unreviewed.insert("apply.sh".into());
    a.unreviewed.insert("param:command".into());
    // Put back to the bundled script: the mark holds nothing back.
    a.unreviewed.insert("check.sh".into());
    assert!(check(&graph(vec![a.clone()], vec![])).is_empty());
    a.unreviewed.insert("rm -rf".into());
    let m = messages(&graph(vec![a], vec![]));
    assert!(m[0].contains("rm -rf is marked unreviewed"), "{m:?}");
}

#[test]
fn groups_need_unique_safe_ids_and_a_real_frame() {
    let ok = Workflow {
        groups: vec![frame("g1"), frame("g2")],
        ..Workflow::default()
    };
    assert!(check(&ok).is_empty());

    let broken = |edit: &dyn Fn(&mut Group)| {
        let mut g = frame("g");
        edit(&mut g);
        messages(&Workflow {
            groups: vec![g],
            ..Workflow::default()
        })
    };
    assert!(broken(&|g| g.id = "../g".into())[0].contains("unsafe id"));
    assert!(broken(&|g| g.title = "x".repeat(121))[0].contains("too long"));
    assert!(broken(&|g| g.color = 8)[0].contains("palette"));
    assert!(broken(&|g| g.w = 0.0)[0].contains("above zero"));
    assert!(broken(&|g| g.h = -1.0)[0].contains("above zero"));
    assert!(broken(&|g| g.x = f32::NAN)[0].contains("not a number"));
    assert!(broken(&|g| g.y = f32::INFINITY)[0].contains("not a number"));
    // The edge cases that stay valid.
    assert!(broken(&|g| g.color = 7).is_empty());
    assert!(broken(&|g| g.title = "x".repeat(120)).is_empty());

    let twins = Workflow {
        groups: vec![frame("g"), frame("g")],
        ..Workflow::default()
    };
    assert!(messages(&twins)[0].contains("share the id"));
}

#[test]
fn a_workflow_holds_at_most_one_hundred_groups() {
    let many = |n: usize| Workflow {
        groups: (0..n).map(|i| frame(&format!("g{i}"))).collect(),
        ..Workflow::default()
    };
    assert!(check(&many(100)).is_empty());
    assert!(messages(&many(101))[0].contains("at most 100 groups"));
}
