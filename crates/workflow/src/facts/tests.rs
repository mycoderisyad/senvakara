use super::*;

const HASH: &str = "4f8a2c0d9b1e7f3a5c6d8e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";

const DEBIAN: &str = "SV_FACT os_id debian
SV_FACT os_version 12
SV_FACT os_like
SV_FACT os_pretty Debian GNU/Linux 12 (bookworm)
SV_FACT arch x86_64
SV_FACT pkg apt
SV_FACT init systemd
SV_FACT sudo yes
SV_FACT admin_group sudo
SV_FACT docker no
SV_FACT compose no
SV_FACT virt kvm
SV_FACT selinux none
SV_FACT firewall none
SV_FACT mem_mb 1967
SV_FACT machine_id_sha256 4f8a2c0d9b1e7f3a5c6d8e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b
SV_FACT user deploy
SV_FACT uid 1000
SV_FACT end 1
";

const UBUNTU: &str = "Welcome to Ubuntu 24.04.1 LTS (GNU/Linux 6.8.0-45-generic x86_64)
SV_FACT os_id ubuntu
SV_FACT os_version 24.04
SV_FACT os_like debian
SV_FACT os_pretty Ubuntu 24.04.1 LTS
SV_FACT arch aarch64
SV_FACT pkg apt
SV_FACT init systemd
SV_FACT sudo yes
SV_FACT admin_group sudo
SV_FACT docker yes
SV_FACT compose yes
SV_FACT virt none
SV_FACT selinux none
SV_FACT firewall ufw
SV_FACT mem_mb 7940
SV_FACT user ubuntu
SV_FACT uid 1000
";

const FEDORA: &str = "SV_FACT os_id fedora
SV_FACT os_version 41
SV_FACT os_like
SV_FACT os_pretty Fedora Linux 41 (Server Edition)
SV_FACT arch x86_64
SV_FACT pkg dnf
SV_FACT init systemd
SV_FACT sudo yes
SV_FACT admin_group wheel
SV_FACT docker no
SV_FACT compose no
SV_FACT virt kvm
SV_FACT selinux enforcing
SV_FACT firewall firewalld
SV_FACT mem_mb 3901
SV_FACT user fedora
SV_FACT uid 1000
";

const ROCKY: &str = "SV_FACT os_id rocky
SV_FACT os_version 9.4
SV_FACT os_like rhel centos fedora
SV_FACT os_pretty Rocky Linux 9.4 (Blue Onyx)
SV_FACT arch x86_64
SV_FACT pkg dnf
SV_FACT init systemd
SV_FACT sudo yes
SV_FACT admin_group wheel
SV_FACT selinux permissive
SV_FACT firewall firewalld
SV_FACT mem_mb 1771
SV_FACT user rocky
SV_FACT uid 1000
";

const ALPINE: &str = "SV_FACT os_id alpine
SV_FACT os_version 3.20.3
SV_FACT os_like
SV_FACT os_pretty Alpine Linux v3.20
SV_FACT arch x86_64
SV_FACT pkg apk
SV_FACT init openrc-init
SV_FACT sudo no
SV_FACT admin_group none
SV_FACT docker no
SV_FACT compose no
SV_FACT virt none
SV_FACT selinux none
SV_FACT firewall nftables
SV_FACT mem_mb 481
SV_FACT user root
SV_FACT uid 0
";

#[test]
fn a_debian_probe_reads_into_typed_facts() {
    let facts = parse_facts(DEBIAN);
    assert_eq!(facts.os(), Some(("debian", "12")));
    assert_eq!(facts.os_like, None);
    assert_eq!(
        facts.os_pretty.as_deref(),
        Some("Debian GNU/Linux 12 (bookworm)")
    );
    assert_eq!(facts.pkg, Some(PackageManager::Apt));
    assert_eq!(facts.init.as_deref(), Some("systemd"));
    assert_eq!(facts.sudo, Some(true));
    assert_eq!(facts.admin_group, Some(AdminGroup::Sudo));
    assert_eq!((facts.docker, facts.compose), (Some(false), Some(false)));
    assert_eq!(facts.virt.as_deref(), Some("kvm"));
    assert_eq!((facts.selinux, facts.firewall), (None, None));
    assert_eq!(facts.mem_mb, Some(1967));
    assert_eq!(facts.machine_id_sha256.as_deref(), Some(HASH));
    assert_eq!(
        (facts.user.as_deref(), facts.uid),
        (Some("deploy"), Some(1000))
    );
}

#[test]
fn an_ubuntu_probe_after_a_login_banner_still_reads() {
    let facts = parse_facts(UBUNTU);
    assert_eq!(facts.os(), Some(("ubuntu", "24.04")));
    assert_eq!(facts.os_like.as_deref(), Some("debian"));
    assert_eq!(facts.arch.as_deref(), Some("aarch64"));
    assert_eq!((facts.docker, facts.compose), (Some(true), Some(true)));
    assert_eq!(facts.virt, None);
    assert_eq!(facts.firewall, Some(Firewall::Ufw));
    assert_eq!(facts.machine_id_sha256, None);
}

#[test]
fn fedora_and_rocky_report_their_own_package_manager_and_selinux() {
    let fedora = parse_facts(FEDORA);
    assert_eq!(fedora.os(), Some(("fedora", "41")));
    assert_eq!(fedora.pkg, Some(PackageManager::Dnf));
    assert_eq!(fedora.init.as_deref(), Some("systemd"));
    assert_eq!(fedora.admin_group, Some(AdminGroup::Wheel));
    assert_eq!(fedora.selinux, Some(SeLinux::Enforcing));
    assert_eq!(fedora.firewall, Some(Firewall::Firewalld));
    let rocky = parse_facts(ROCKY);
    assert_eq!(rocky.os(), Some(("rocky", "9.4")));
    assert_eq!(rocky.os_like.as_deref(), Some("rhel centos fedora"));
    assert_eq!(rocky.pkg, Some(PackageManager::Dnf));
    assert_eq!(rocky.selinux, Some(SeLinux::Permissive));
    // Keys the probe left out stay unknown.
    assert_eq!((rocky.docker, rocky.virt), (None, None));
}

#[test]
fn alpine_has_apk_no_systemd_and_no_sudo() {
    let facts = parse_facts(ALPINE);
    assert_eq!(facts.os(), Some(("alpine", "3.20.3")));
    assert_eq!(facts.pkg, Some(PackageManager::Apk));
    assert_eq!(facts.init.as_deref(), Some("openrc-init"));
    assert_eq!((facts.sudo, facts.admin_group), (Some(false), None));
    assert_eq!(facts.firewall, Some(Firewall::Nftables));
    assert_eq!(facts.uid, Some(0));
}

#[test]
fn hostile_output_is_bounded_cleaned_and_never_overrides_the_first_value() {
    let mut text = String::from("SV_FACT os_id debian\nSV_FACT os_id fedora\n");
    text.push_str("SV_FACT pkg rm -rf /\n");
    text.push_str("SV_FACT os_pretty Debian\u{1b}[31m red\u{7}\n");
    text.push_str("SV_FACT user o'brien;reboot\n");
    text.push_str("SV_FACT mem_mb -5\n");
    text.push_str("SV_FACT uid 99999999999\n");
    text.push_str("SV_FACT machine_id_sha256 not-a-hash\n");
    text.push_str("SV_FACT surprise value\n");
    text.push_str(&format!("SV_FACT os_like {}\n", "x".repeat(5000)));
    let facts = parse_facts(&text);
    assert_eq!(facts.os_id.as_deref(), Some("debian"));
    assert_eq!(facts.pkg, None);
    assert_eq!(facts.os_pretty.as_deref(), Some("Debian[31m red"));
    assert_eq!(facts.user, None);
    assert_eq!((facts.mem_mb, facts.uid), (None, None));
    assert_eq!(facts.machine_id_sha256, None);
    assert_eq!(facts.os_like.unwrap().chars().count(), MAX_FACT_VALUE);

    // Only the first lines count; a flood cannot add more.
    let mut flood: String = (0..MAX_FACT_LINES)
        .map(|i| format!("SV_FACT junk{i} x\n"))
        .collect();
    flood.push_str("SV_FACT os_id debian\n");
    assert!(parse_facts(&flood).is_empty());
    assert!(parse_facts("").is_empty());
    assert!(parse_facts("SV_FACT\nSV_FACTos_id x\n garbage").is_empty());
}

#[test]
fn facts_round_trip_through_json_and_ignore_unknown_keys() {
    let facts = parse_facts(FEDORA);
    let json = serde_json::to_value(&facts).unwrap();
    assert_eq!(json["pkg"], "dnf");
    assert_eq!(json["selinux"], "enforcing");
    let back: HostFacts = serde_json::from_value(json).unwrap();
    assert_eq!(back, facts);
    let older: HostFacts =
        serde_json::from_value(serde_json::json!({ "os_id": "debian", "future": 1 })).unwrap();
    assert_eq!(older.os_id.as_deref(), Some("debian"));
}

#[test]
fn scripts_learn_the_host_system_as_quoted_exports() {
    let facts = parse_facts(ROCKY);
    assert_eq!(
        host_exports(Some(&facts)),
        "export SV_HOST_PKG='dnf'\nexport SV_HOST_OS_ID='rocky'\n\
         export SV_HOST_OS_VERSION='9.4'\nexport SV_HOST_INIT='systemd'\n"
    );
    assert_eq!(
        host_exports(None),
        "export SV_HOST_PKG=''\nexport SV_HOST_OS_ID=''\n\
         export SV_HOST_OS_VERSION=''\nexport SV_HOST_INIT=''\n"
    );
}

#[test]
fn the_probe_is_read_only_and_never_runs_sudo() {
    let code: Vec<&str> = FACTS_SCRIPT
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .collect();
    let text = code.join("\n");
    for word in [
        "sudo -",
        "sudo true",
        "rm ",
        "tee ",
        "systemctl ",
        "> /",
        ">/etc",
    ] {
        assert!(!text.contains(word), "{word}");
    }
    // The id itself is never printed, only its hash.
    assert!(!text.contains("fact machine_id \""));
    assert!(text.contains("sha256sum </etc/machine-id"));
}
