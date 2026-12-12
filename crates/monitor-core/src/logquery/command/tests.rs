use super::*;
use crate::logline::Timestamp;

/// Words that try to leave a quoted word or start a second command.
const ATTACKS: [&str; 12] = [
    "a b",
    "it's",
    "'",
    "''",
    "$(reboot)",
    "`reboot`",
    "x; rm -rf ~",
    "x\nreboot",
    "x && reboot",
    "x | sh",
    "\"$HOME\" ${IFS} \\",
    "-rf",
];

fn range() -> TimeRange {
    let start = Timestamp::from_unix_nanos(1_796_983_200_000_000_000);
    let end = Timestamp::from_unix_nanos(1_796_986_800_500_000_000);
    TimeRange::new(start, end).unwrap()
}

/// Splits a command line the way a POSIX shell splits words made of bare
/// characters and single-quoted runs, and fails on anything a shell would
/// treat as syntax: an unquoted metacharacter, a variable or a substitution.
fn shell_words(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' => words.extend(word.take()),
            '\'' => {
                let current = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '\'' => break,
                        inner => current.push(inner),
                    }
                }
            }
            '\\' => {
                // Only the `'\''` form is expected outside quotes.
                if chars.next()? != '\'' {
                    return None;
                }
                word.get_or_insert_with(String::new).push('\'');
            }
            c if c.is_ascii_alphanumeric() || "-_./=:@,+%".contains(c) => {
                word.get_or_insert_with(String::new).push(c);
            }
            _ => return None,
        }
    }
    words.extend(word);
    Some(words)
}

fn argv(command: &SourceCommand) -> Vec<String> {
    std::iter::once(command.program.clone())
        .chain(command.args.iter().cloned())
        .collect()
}

#[test]
fn the_quoting_rule_is_the_one_of_the_ssh_adapter() {
    assert_eq!(shell_quote("adb"), "adb");
    assert_eq!(shell_quote("ro.product.model"), "ro.product.model");
    assert_eq!(shell_quote("a b"), "'a b'");
    assert_eq!(shell_quote("$(reboot)"), "'$(reboot)'");
    assert_eq!(shell_quote("x; rm -rf ~"), "'x; rm -rf ~'");
    assert_eq!(shell_quote("it's"), r"'it'\''s'");
    assert_eq!(shell_quote(""), "''");
}

#[test]
fn every_attack_word_reaches_the_program_unchanged() {
    for attack in ATTACKS {
        let quoted = shell_quote(attack);
        assert_eq!(
            shell_words(&quoted),
            Some(vec![attack.to_string()]),
            "{attack:?}"
        );
    }
}

#[test]
fn a_hostile_file_path_cannot_break_out_of_the_remote_command() {
    for attack in ATTACKS {
        let path = format!("/var/log/{attack}");
        let command = file_command(&path, 0, 1024).unwrap();
        let line = render_remote(&command).unwrap();
        assert_eq!(shell_words(&line), Some(argv(&command)), "{line}");
        assert_eq!(command.args[0], format!("if={path}"));
    }
}

#[test]
fn hostile_unit_identifier_and_container_names_are_refused() {
    for attack in ATTACKS
        .iter()
        .chain(&["", "nginx*", "ssh?.service", "[a]", "-x", ".hidden"])
    {
        let unit = JournalSelector::Unit(attack.to_string());
        assert!(
            journal_command(&unit, range(), 10, None).is_err(),
            "{attack:?}"
        );
        let ids = JournalSelector::Identifiers(vec![attack.to_string()]);
        assert!(
            journal_command(&ids, range(), 10, None).is_err(),
            "{attack:?}"
        );
        let container = JournalSelector::Container(attack.to_string());
        assert!(
            journal_command(&container, range(), 10, None).is_err(),
            "{attack:?}"
        );
        assert!(
            container_command(attack, range(), 10).is_err(),
            "{attack:?}"
        );
    }
    assert!(!valid_container_name("/web"));
    assert!(!valid_unit_name(&"a".repeat(256)));
}

#[test]
fn real_unit_and_container_names_are_accepted() {
    for unit in [
        "nginx.service",
        "session-7.scope",
        "getty@tty1.service",
        "systemd-fsck@dev-disk-by\\x2duuid-0a1b.service",
        "user-1000.slice",
    ] {
        assert!(valid_unit_name(unit), "{unit}");
    }
    for name in ["app-web-1", "mon03app_cache.1", "f00dfeed1234"] {
        assert!(valid_container_name(name), "{name}");
    }
    for name in ["sshd", "sshd-session", "sudo", "systemd-journald"] {
        assert!(valid_identifier(name), "{name}");
    }
}

#[test]
fn a_journal_read_asks_for_json_whole_seconds_and_the_cap() {
    let unit = JournalSelector::Unit("nginx.service".into());
    let command = journal_command(&unit, range(), 500, None).unwrap();
    assert_eq!(command.program, "journalctl");
    assert_eq!(
        command.args,
        [
            "--no-pager",
            "--quiet",
            "--output=json",
            "--output-fields=MESSAGE,PRIORITY,_SYSTEMD_UNIT,SYSLOG_IDENTIFIER,CONTAINER_NAME,_HOSTNAME",
            "--since=@1796983200",
            "--until=@1796986801",
            "--lines=500",
            "--unit=nginx.service",
        ]
    );
    assert_eq!(
        render_remote(&command).unwrap(),
        "journalctl --no-pager --quiet --output=json \
         --output-fields=MESSAGE,PRIORITY,_SYSTEMD_UNIT,SYSLOG_IDENTIFIER,CONTAINER_NAME,_HOSTNAME \
         --since=@1796983200 --until=@1796986801 --lines=500 --unit=nginx.service"
    );
}

#[test]
fn a_journal_resume_carries_the_cursor_and_identifiers_repeat() {
    let cursor = "s=6f1c;i=1a2b;b=0f1e;m=2b3c;t=644a;x=1f2e";
    let ids = JournalSelector::Identifiers(vec!["sshd".into(), "sudo".into()]);
    let command = journal_command(&ids, range(), 10, Some(cursor)).unwrap();
    let tail = &command.args[command.args.len() - 3..];
    assert_eq!(
        tail,
        [
            format!("--after-cursor={cursor}"),
            "--identifier=sshd".into(),
            "--identifier=sudo".into(),
        ]
    );
    let line = render_remote(&command).unwrap();
    assert!(line.contains("'--after-cursor=s=6f1c;i=1a2b;b=0f1e;m=2b3c;t=644a;x=1f2e'"));
    assert_eq!(shell_words(&line), Some(argv(&command)));
    for bad in ["", "s=1 x", "s=1$(id)", "s=1\n"] {
        assert_eq!(
            journal_command(&ids, range(), 10, Some(bad)),
            Err(CommandError::BadCursor)
        );
    }
}

#[test]
fn a_journal_resume_leaves_out_since_which_journalctl_refuses_with_a_cursor() {
    // journalctl 255 on Ubuntu 24.04 answered "Please specify only one of
    // --since=, --cursor=, and --after-cursor=" with both.
    let unit = JournalSelector::Unit("ssh.service".into());
    let command = journal_command(&unit, range(), 10, Some("s=6f1c;i=1a2b")).unwrap();
    assert!(!command.args.iter().any(|a| a.starts_with("--since")));
    assert!(command.args.contains(&"--until=@1796986801".to_string()));
    let fresh = journal_command(&unit, range(), 10, None).unwrap();
    assert!(fresh.args.contains(&"--since=@1796983200".to_string()));
}

#[test]
fn a_container_id_selects_by_the_full_id_only() {
    let id = "91b3571aeb12d0d098c3e1c10db0f10828591115d6d035043154715a91b69a21";
    let by_id = JournalSelector::ContainerId(id.into());
    let command = journal_command(&by_id, range(), 10, None).unwrap();
    assert_eq!(
        command.args.last().unwrap(),
        &format!("CONTAINER_ID_FULL={id}")
    );
    for bad in ["abc", &id.to_uppercase(), &format!("{id}0")] {
        let selector = JournalSelector::ContainerId(bad.to_string());
        assert!(
            journal_command(&selector, range(), 10, None).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn follow_commands_are_programs_with_checked_words() {
    let unit = JournalSelector::Unit("nginx.service".into());
    let now = journal_follow_command(&unit, None).unwrap();
    assert_eq!(now.program, "journalctl");
    assert!(now.args.contains(&"--follow".to_string()));
    assert!(now.args.contains(&"--lines=0".to_string()));
    let resumed = journal_follow_command(&unit, Some("s=6f1c;i=1a2b")).unwrap();
    assert!(resumed
        .args
        .contains(&"--after-cursor=s=6f1c;i=1a2b".to_string()));
    assert!(!resumed.args.iter().any(|a| a.starts_with("--lines")));
    assert_eq!(
        journal_follow_command(&unit, Some("s=1$(id)")),
        Err(CommandError::BadCursor)
    );
    let since = range().start;
    let docker = container_follow_command("app-web-1", since).unwrap();
    assert_eq!(
        render_remote(&docker).unwrap(),
        "docker logs --timestamps --follow --since=2026-12-11T10:00:00.000000000Z -- app-web-1"
    );
    let file = file_follow_command("/var/log/app's log").unwrap();
    assert_eq!(
        render_remote(&file).unwrap(),
        r"tail -n 0 -F '/var/log/app'\''s log'"
    );
    for attack in ATTACKS {
        assert!(container_follow_command(attack, since).is_err(), "{attack}");
        assert!(journal_follow_command(&JournalSelector::Unit(attack.into()), None).is_err());
        let path = format!("/var/log/{attack}");
        let line = render_remote(&file_follow_command(&path).unwrap()).unwrap();
        assert_eq!(shell_words(&line).unwrap()[4], path);
    }
    assert_eq!(file_follow_command("relative"), Err(CommandError::BadPath));
}

#[test]
fn a_journald_driver_container_is_a_field_match() {
    let container = JournalSelector::Container("app-cache-1".into());
    let command = journal_command(&container, range(), 10, None).unwrap();
    assert_eq!(command.args.last().unwrap(), "CONTAINER_NAME=app-cache-1");
}

#[test]
fn a_container_read_uses_rfc3339_bounds_and_ends_options() {
    let command = container_command("app-web-1", range(), 2_000).unwrap();
    assert_eq!(command.program, "docker");
    assert_eq!(
        command.args,
        [
            "logs",
            "--timestamps",
            "--since=2026-12-11T10:00:00.000000000Z",
            "--until=2026-12-11T11:00:00.500000000Z",
            "--tail=2000",
            "--",
            "app-web-1",
        ]
    );
}

#[test]
fn a_file_read_is_block_aligned_and_bounded() {
    let command = file_command("/var/log/nginx/error.log", 10_000, 5_000).unwrap();
    assert_eq!(command.program, "dd");
    assert_eq!(
        command.args,
        [
            "if=/var/log/nginx/error.log",
            "bs=4096",
            "skip=2",
            "count=2"
        ]
    );
    assert_eq!(command.discard_prefix, 1_808);
    let start = file_command("/x", 0, 1).unwrap();
    assert_eq!(
        (start.args[2].as_str(), start.args[3].as_str()),
        ("skip=0", "count=1")
    );
}

#[test]
fn caps_relative_paths_and_nul_bytes_are_refused() {
    let unit = JournalSelector::Unit("a.service".into());
    assert_eq!(
        journal_command(&unit, range(), 0, None),
        Err(CommandError::BadLineCap)
    );
    assert_eq!(
        journal_command(&unit, range(), MAX_SOURCE_LINES + 1, None),
        Err(CommandError::BadLineCap)
    );
    assert_eq!(
        container_command("web", range(), 0),
        Err(CommandError::BadLineCap)
    );
    assert_eq!(file_command("/x", 0, 0), Err(CommandError::BadByteCap));
    assert_eq!(
        file_command("/x", 0, MAX_SOURCE_BYTES + 1),
        Err(CommandError::BadByteCap)
    );
    for path in ["relative/log", "", "/a\0b"] {
        assert_eq!(
            file_command(path, 0, 10),
            Err(CommandError::BadPath),
            "{path:?}"
        );
    }
    let nul = SourceCommand {
        program: "cat".into(),
        args: vec!["a\0b".into()],
        discard_prefix: 0,
    };
    assert_eq!(render_remote(&nul), Err(CommandError::NulByte));
}
