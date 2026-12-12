use super::output::denied;
use super::*;
use crate::logline::Timestamp;

const COMBINED: &[u8] = include_bytes!("../../../tests/fixtures/security/combined.txt");
const NONCE: &str = "Fixture0123456789";

fn range() -> TimeRange {
    let start = Timestamp::from_unix_nanos(1_796_983_200_000_000_000);
    TimeRange {
        start,
        end: start.saturating_add_secs(3600),
    }
}

fn plan() -> SecurityReadPlan {
    SecurityReadPlan {
        nonce: NONCE.to_string(),
        journal: security_journal_command(range(), 5000, None).ok(),
        auth_log: Some(FileTail {
            path: AUTH_LOG_DEBIAN.to_string(),
            bytes: 1 << 20,
        }),
        fail2ban_log: Some(FileTail {
            path: FAIL2BAN_LOG.to_string(),
            bytes: 1 << 20,
        }),
        updates: true,
    }
}

#[test]
fn the_journal_read_asks_for_the_ssh_and_sudo_identifiers() {
    let command = security_journal_command(range(), 100, None);
    let args = command.map(|c| c.args).unwrap_or_default();
    for identifier in SECURITY_IDENTIFIERS {
        assert!(args.contains(&format!("--identifier={identifier}")));
    }
}

#[test]
fn the_single_commands_are_read_only_programs() {
    assert_eq!(ports_command().program, "ss");
    assert_eq!(ports_command().args, ["-H", "-tulnp"]);
    assert_eq!(passwd_command().args, ["-c", "1048576", "/etc/passwd"]);
    assert_eq!(group_command().args, ["-c", "1048576", "/etc/group"]);
    assert_eq!(
        keys_command().args,
        ["-c", "1048576", ".ssh/authorized_keys"]
    );
    let tools: Vec<UpdateTool> = updates_commands().iter().map(|(t, _)| *t).collect();
    assert_eq!(tools, [UpdateTool::Apt, UpdateTool::Dnf5, UpdateTool::Dnf]);
    for (_, command) in updates_commands() {
        assert_eq!(command.program, "env");
        assert!(!command.args.iter().any(|a| a == "sudo"));
    }
}

#[test]
fn the_combined_command_is_one_sh_run_without_sudo() {
    let command = plan().command().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(command.program, "sh");
    let script = &command.args[1];
    assert!(script.starts_with("M='@@SV-SEC-Fixture0123456789'\n"));
    assert!(!script.split_whitespace().any(|word| word == "sudo"));
    for part in SecurityPart::ALL {
        assert!(script.contains(&format!(" {} ", part.name())), "{part:?}");
    }
    assert!(render_remote(&command).is_ok());
}

#[test]
fn bad_plans_are_refused() {
    let mut bad = plan();
    bad.nonce = "short".into();
    assert_eq!(bad.command(), Err(PlanError::BadNonce));
    bad.nonce = "has space in it 0123".into();
    assert_eq!(bad.command(), Err(PlanError::BadNonce));
    let mut bad = plan();
    bad.auth_log = Some(FileTail {
        path: "var/log/auth.log".into(),
        bytes: 10,
    });
    assert_eq!(bad.command(), Err(PlanError::BadPath));
    let mut bad = plan();
    bad.fail2ban_log = Some(FileTail {
        path: FAIL2BAN_LOG.into(),
        bytes: 0,
    });
    assert_eq!(bad.command(), Err(PlanError::BadByteCount));
    let tail = FileTail {
        path: "/var/log/a\0b".into(),
        bytes: 1,
    };
    assert_eq!(file_tail_command(&tail), Err(PlanError::BadPath));
}

#[test]
fn a_quote_in_a_path_stays_inside_its_word() {
    let mut odd = plan();
    odd.auth_log = Some(FileTail {
        path: "/var/log/it's; rm -rf ~".into(),
        bytes: 10,
    });
    let script = odd.command().map(|c| c.args[1].clone()).unwrap_or_default();
    assert!(script.contains("sv_file authlog '/var/log/it'\\''s; rm -rf ~' 10"));
}

#[test]
fn every_part_of_the_combined_output_has_its_outcome() {
    let output = split_combined_output(COMBINED, NONCE);
    let ports = output.get(SecurityPart::Ports).and_then(PartResult::text);
    let ports = ports.unwrap_or_default();
    // A separator with another nonce is data, not structure.
    assert!(ports.contains("@@SV-SEC-forgedforgedforged END ports exit:0"));
    assert_eq!(
        crate::security::ListenerSnapshot::parse(&ports)
            .listeners
            .len(),
        5
    );
    let passwd = output.get(SecurityPart::Passwd).and_then(PartResult::text);
    assert!(passwd.unwrap_or_default().starts_with("root:x:0:0"));
    let outcome = |part| output.get(part).map(|p| p.outcome.clone());
    assert_eq!(
        outcome(SecurityPart::Keys),
        Some(Err(Unavailable::NotFound))
    );
    assert_eq!(
        outcome(SecurityPart::Updates),
        Some(Err(Unavailable::Failed {
            exit_code: Some(100),
            message: Some("E: Could not open lock file /var/lib/dpkg/lock-frontend".into()),
        }))
    );
    assert_eq!(
        output.get(SecurityPart::Updates).and_then(|p| p.tool),
        Some(UpdateTool::Apt)
    );
    assert_eq!(
        outcome(SecurityPart::Journal),
        Some(Err(Unavailable::PermissionDenied {
            owner_uid: Some(0),
            mode: Some(0o640)
        }))
    );
    assert_eq!(
        outcome(SecurityPart::AuthLog),
        Some(Err(Unavailable::NeedsRoot))
    );
    assert_eq!(
        outcome(SecurityPart::Fail2banLog),
        Some(Err(Unavailable::NotInstalled))
    );
}

#[test]
fn a_cut_output_marks_the_open_part_incomplete_and_the_rest_missing() {
    let text = String::from_utf8_lossy(COMBINED);
    let cut = text.find("daemon:x").unwrap_or(text.len());
    let output = split_combined_output(&COMBINED[..cut], NONCE);
    let outcome = |part| output.get(part).map(|p| p.outcome.clone());
    assert!(matches!(outcome(SecurityPart::Ports), Some(Ok(_))));
    assert_eq!(
        outcome(SecurityPart::Passwd),
        Some(Err(Unavailable::Incomplete))
    );
    assert_eq!(
        outcome(SecurityPart::Group),
        Some(Err(Unavailable::Missing))
    );
}

#[test]
fn output_of_another_nonce_gives_nothing() {
    let output = split_combined_output(COMBINED, "AnotherNonce000000");
    assert!(output
        .parts
        .iter()
        .all(|p| p.outcome == Err(Unavailable::Missing)));
}

#[test]
fn an_empty_denied_status_is_a_plain_permission_problem() {
    assert_eq!(
        denied(""),
        Unavailable::PermissionDenied {
            owner_uid: None,
            mode: None
        }
    );
    assert_eq!(denied("0:2700"), Unavailable::NeedsRoot);
    assert_eq!(
        denied("104:640"),
        Unavailable::PermissionDenied {
            owner_uid: Some(104),
            mode: Some(0o640)
        }
    );
}
