use super::*;
use crate::module::{Category, Executor, Manifest};

fn module(files: &[(&str, &str)]) -> Module {
    let manifest: Manifest = toml::from_str(
        r#"
id = "networking.example"
name = "Example"
category = "networking"
summary = "Example"
version = 1
executor = "ssh_script"
needs = ["root"]
"#,
    )
    .unwrap();
    assert_eq!(manifest.category, Category::Networking);
    assert_eq!(manifest.executor, Executor::SshScript);
    Module {
        manifest,
        path: "networking/example".into(),
        files: files
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
    }
}

fn edits(files: &[(&str, &str)]) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

/// (file, variant, source, text, warned)
fn pick(
    module: &Module,
    overrides: &BTreeMap<String, String>,
    pkg: Option<PackageManager>,
) -> (String, Variant, ScriptSource, String, bool) {
    let r = resolve_script(module, overrides, "apply.sh", pkg).expect("a script");
    (r.file, r.variant, r.source, r.text, r.warning.is_some())
}

#[test]
fn the_nodes_edit_of_the_variant_wins_over_everything() {
    let m = module(&[("apply.sh", "base"), ("apply.dnf.sh", "dnf")]);
    let o = edits(&[("apply.sh", "my base"), ("apply.dnf.sh", "my dnf")]);
    assert_eq!(
        pick(&m, &o, Some(PackageManager::Dnf)),
        (
            "apply.dnf.sh".into(),
            Variant::Dnf,
            ScriptSource::Override,
            "my dnf".into(),
            false
        )
    );
}

#[test]
fn the_bundled_variant_comes_next_and_warns_about_an_unused_base_edit() {
    let m = module(&[("apply.sh", "base"), ("apply.dnf.sh", "dnf")]);
    assert_eq!(
        pick(&m, &BTreeMap::new(), Some(PackageManager::Dnf)),
        (
            "apply.dnf.sh".into(),
            Variant::Dnf,
            ScriptSource::Bundled,
            "dnf".into(),
            false
        )
    );
    let o = edits(&[("apply.sh", "my base")]);
    let r = resolve_script(&m, &o, "apply.sh", Some(PackageManager::Dnf)).unwrap();
    assert_eq!((r.source, r.text.as_str()), (ScriptSource::Bundled, "dnf"));
    assert_eq!(
        r.warning.as_deref(),
        Some("Your edit of apply.sh was made for the other package manager and is not used on this host, which runs the bundled apply.dnf.sh.")
    );
    assert_eq!(r.base(), "apply.sh");
}

#[test]
fn a_base_edit_is_used_when_the_module_has_no_variant_for_that_host() {
    let m = module(&[("apply.sh", "base"), ("apply.dnf.sh", "dnf")]);
    let o = edits(&[("apply.sh", "my base")]);
    // An apt host: no apt variant ships, so the edit of the base file runs.
    assert_eq!(
        pick(&m, &o, Some(PackageManager::Apt)),
        (
            "apply.sh".into(),
            Variant::Base,
            ScriptSource::Override,
            "my base".into(),
            false
        )
    );
    // Package managers without variants and unknown hosts use the base too.
    for pkg in [None, Some(PackageManager::Apk)] {
        assert_eq!(pick(&m, &o, pkg).2, ScriptSource::Override);
    }
}

#[test]
fn the_bundled_base_is_the_last_choice_and_blank_edits_do_not_count() {
    let m = module(&[("apply.sh", "base"), ("apply.dnf.sh", "dnf")]);
    let blank = edits(&[("apply.sh", "  \n"), ("apply.dnf.sh", "")]);
    assert_eq!(
        pick(&m, &blank, Some(PackageManager::Apt)),
        (
            "apply.sh".into(),
            Variant::Base,
            ScriptSource::Bundled,
            "base".into(),
            false
        )
    );
    // A blank variant edit falls through to the bundled variant.
    assert_eq!(pick(&m, &blank, Some(PackageManager::Dnf)).1, Variant::Dnf);
    assert_eq!(
        resolve_script(&m, &BTreeMap::new(), "remove.sh", None),
        None
    );
}

#[test]
fn script_names_split_into_base_and_variant() {
    assert_eq!(
        split_script_name("apply.sh"),
        Some(("apply.sh", Variant::Base))
    );
    assert_eq!(
        split_script_name("health.dnf.sh"),
        Some(("health.sh", Variant::Dnf))
    );
    assert_eq!(
        split_script_name("key.apt.sh"),
        Some(("key.sh", Variant::Apt))
    );
    for bad in [
        "run.sh",
        "apply.apk.sh",
        "apply.dnf",
        "dnf.sh",
        "apply..sh",
        "x.apply.dnf.sh",
        "apply.dnf.dnf.sh",
    ] {
        assert!(!valid_script_name(bad), "{bad}");
    }
    assert_eq!(variant_file("check.sh", Variant::Dnf), "check.dnf.sh");
    assert_eq!(variant_file("check.sh", Variant::Base), "check.sh");
}

#[test]
fn debian_only_commands_are_found_outside_comments_and_messages() {
    let text = "# apt-get is used below\n\
                echo \"run apt update first\"\n\
                export DEBIAN_FRONTEND=noninteractive\n\
                install -d /etc/apt/keyrings\n\
                if ! dpkg-query -W nginx >/dev/null; then apt-get -y install nginx; fi\n\
                x=$(ufw status)\n";
    assert_eq!(debian_tools(text), ["dpkg-query", "apt-get", "ufw"]);
    assert!(debian_tools("dnf -y install nginx\nsystemctl enable --now nginx\n").is_empty());
}

#[test]
fn a_dnf_family_module_must_ship_a_dnf_variant_of_each_debian_only_script() {
    let os = |entries: &[&str]| entries.iter().map(|e| e.to_string()).collect::<Vec<_>>();
    let files = edits(&[
        ("check.sh", "dpkg-query -W nginx"),
        ("apply.sh", "apt-get -y install nginx"),
        ("health.sh", "systemctl is-active nginx"),
    ]);
    let debian = os(&["debian>=12", "ubuntu>=22.04"]);
    assert!(missing_dnf_variants(&debian, &files).is_empty());
    assert!(check_variants("networking.nginx", &debian, &files).is_ok());

    let rhel = os(&["debian>=12", "rocky>=9"]);
    let missing: Vec<String> = missing_dnf_variants(&rhel, &files)
        .into_iter()
        .map(|(f, _)| f)
        .collect();
    assert_eq!(missing, ["check.sh", "apply.sh"]);
    let error = check_variants("networking.nginx", &rhel, &files).unwrap_err();
    assert_eq!(
        error,
        "module networking.nginx: it lists a dnf-family system but check.sh calls dpkg-query and there is no check.dnf.sh"
    );

    let mut complete = files.clone();
    complete.insert("check.dnf.sh".into(), "rpm -q nginx".into());
    complete.insert("apply.dnf.sh".into(), "dnf -y install nginx".into());
    assert!(check_variants("networking.nginx", &rhel, &complete).is_ok());
    for id in DNF_FAMILY {
        assert!(lists_dnf_family(&os(&[&format!("{id}>=9")])), "{id}");
    }
}

#[test]
fn a_variant_needs_its_base_and_a_known_package_manager() {
    let only_variant = edits(&[("apply.dnf.sh", "dnf -y install x")]);
    assert_eq!(
        check_variants("runtime.example", &[], &only_variant).unwrap_err(),
        "module runtime.example: apply.dnf.sh has no apply.sh next to it"
    );
    let odd = edits(&[("apply.sh", ""), ("apply.zypper.sh", "")]);
    assert_eq!(
        check_variants("runtime.example", &[], &odd).unwrap_err(),
        "module runtime.example: unexpected script apply.zypper.sh"
    );
    let fine = edits(&[("apply.sh", ""), ("apply.apt.sh", ""), ("notes.txt", "")]);
    assert!(check_variants("runtime.example", &[], &fine).is_ok());
}
