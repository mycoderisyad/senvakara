use super::*;

#[test]
fn a_good_output_line_gives_its_key_and_the_rest_of_the_line() {
    assert_eq!(
        parse_out_line("SV_OUT public_key abc= with spaces\r\n"),
        Some(Ok(("public_key".into(), "abc= with spaces".into())))
    );
    assert_eq!(
        parse_out_line("SV_OUT empty"),
        Some(Ok(("empty".into(), String::new())))
    );
    assert_eq!(parse_out_line("installed nginx"), None);
    assert_eq!(parse_out_line(" SV_OUT key value"), None);
    assert_eq!(parse_out_line("SV_OUTPUT key value"), None);
}

#[test]
fn bad_keys_long_values_and_control_characters_are_refused() {
    for line in [
        "SV_OUT Port 80",
        "SV_OUT 1port 80",
        "SV_OUT port-number 80",
        "SV_OUT  80",
        &format!("SV_OUT {} 80", "k".repeat(33)),
    ] {
        assert_eq!(
            parse_out_line(line),
            Some(Err(OutProblem::BadKey)),
            "{line}"
        );
    }
    let long = format!("SV_OUT k {}", "v".repeat(MAX_OUTPUT_VALUE + 1));
    assert_eq!(parse_out_line(&long), Some(Err(OutProblem::TooLong)));
    let edge = format!("SV_OUT k {}", "v".repeat(MAX_OUTPUT_VALUE));
    assert!(matches!(parse_out_line(&edge), Some(Ok(_))));
    assert_eq!(
        parse_out_line("SV_OUT k a\u{1b}[31mred"),
        Some(Err(OutProblem::Control))
    );
    assert_eq!(
        parse_out_line("SV_OUT k a\tb"),
        Some(Err(OutProblem::Control))
    );
    assert!(valid_output_key(&format!("a{}", "b".repeat(31))));
}

#[test]
fn a_step_keeps_at_most_32_outputs_and_says_once_what_it_dropped() {
    let mut got = Collected::default();
    got.take_line("SV_OUT port 80");
    got.take_line("hello");
    got.take_line("SV_OUT port 8080");
    for i in 0..40 {
        got.take_line(&format!("SV_OUT k{i} {i}"));
    }
    got.take_line("SV_OUT Bad 1");
    assert_eq!(got.values.len(), MAX_OUTPUTS);
    assert_eq!(got.values[0], ("port".into(), "8080".into()));
    // A key printed again still updates once the cap is reached.
    got.take_line("SV_OUT port 443");
    assert_eq!(got.values[0].1, "443");
    assert_eq!(got.dropped, 40 - (MAX_OUTPUTS - 1) + 1);
    assert_eq!(got.first_problem, Some(OutProblem::TooMany));
    let line = got.dropped_line().unwrap();
    assert!(line.starts_with("10 SV_OUT lines were not kept"), "{line}");
    assert_eq!(Collected::default().dropped_line(), None);
}

#[test]
fn inputs_read_a_node_and_a_key_and_export_as_quoted_words() {
    assert_eq!(input_source("build.artifact"), Some(("build", "artifact")));
    assert_eq!(input_source("build."), None);
    assert_eq!(input_source(".artifact"), None);
    assert_eq!(input_source("build.Artifact"), None);
    let values = BTreeMap::from([
        ("artifact".to_string(), "/srv/app's.tar".to_string()),
        ("port".to_string(), "80".to_string()),
    ]);
    assert_eq!(
        input_exports(&values).unwrap(),
        "export SV_IN_ARTIFACT='/srv/app'\\''s.tar'\nexport SV_IN_PORT='80'\n"
    );
}

#[test]
fn output_declarations_need_a_good_name_once_and_a_summary() {
    let decl = |name: &str, summary: &str| OutputDecl {
        name: name.into(),
        summary: summary.into(),
    };
    assert!(check_decls("a.b", &[decl("port", "The port")]).is_ok());
    assert!(check_decls("a.b", &[decl("Port", "The port")]).is_err());
    assert!(check_decls("a.b", &[decl("port", "x"), decl("port", "y")]).is_err());
    assert!(check_decls("a.b", &[decl("port", " ")]).is_err());
    assert!(check_decls("a.b", &[decl("port", "two\nlines")]).is_err());
}

#[test]
fn no_bundled_module_declares_an_output_its_scripts_never_print() {
    let catalog = crate::Catalog::bundled().unwrap();
    for list in catalog.by_category().values() {
        for module in list {
            for decl in &module.manifest.outputs {
                if module.manifest.executor != crate::Executor::SshScript {
                    continue;
                }
                let printed = module
                    .files
                    .values()
                    .any(|text| text.contains(&format!("SV_OUT {}", decl.name)));
                assert!(printed, "{}: {}", module.manifest.id, decl.name);
            }
        }
    }
}
