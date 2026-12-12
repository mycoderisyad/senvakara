//! Host security reads: listeners, accounts, authorised keys, pending
//! updates, the combined output of one read, and events from log lines.

use senvakara_monitor_core::logline::{FileClock, LineReader, LineSplitter, Origin, Timestamp};
use senvakara_monitor_core::security::{
    accounts_and_keys_fingerprint, event_from_line, parse_message, split_combined_output,
    AccountSnapshot, KeySnapshot, ListenerSnapshot, PendingUpdates, SecurityPart, SecuritySummary,
    UpdateTool,
};

use super::mutate::{debug_len, fixture, linear, mutate, per_line, run, text, Inputs, Rng};

fn security(name: &str) -> Vec<u8> {
    fixture(&format!("security/{name}"))
}

fn time(rng: &mut Rng) -> Timestamp {
    Timestamp::from_unix_nanos(*rng.pick(&[1_796_983_200_000_000_000, 0, i64::MIN, i64::MAX]))
}

#[test]
fn listener_snapshots_and_their_diffs_survive_hostile_ss_output() {
    let files = [
        security("ss-before.txt"),
        security("ss-after.txt"),
        security("ss-odd.txt"),
    ];
    let before = ListenerSnapshot::parse(&text(&files[0]));
    let seeds: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0501, &seeds, 600);
    let mut rng = Rng::new(0x5eed_0501);
    run(
        "security/ListenerSnapshot::parse+diff",
        &inputs,
        linear,
        |input| {
            let now = ListenerSnapshot::parse(&text(input));
            let at = time(&mut rng);
            let events = before.diff(&now, at);
            let back = now.diff(&before, at);
            let labels: usize = now.public().map(|l| l.label().len()).sum();
            debug_len(&now)
                + debug_len(&events)
                + debug_len(&back)
                + now.fingerprint().len()
                + labels
        },
    );
}

#[test]
fn accounts_and_keys_survive_hostile_passwd_group_and_authorized_keys() {
    let passwd = [
        security("passwd-before.txt"),
        security("passwd-after.txt"),
        security("passwd-malformed.txt"),
    ];
    let group = [security("group-before.txt"), security("group-after.txt")];
    let before = AccountSnapshot::parse(&text(&passwd[0]), &text(&group[0]));
    let seeds: Vec<&[u8]> = passwd.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0502, &seeds, 500);
    let mut rng = Rng::new(0x5eed_0502);
    run(
        "security/AccountSnapshot::parse+diff",
        &inputs,
        |input| {
            // Bound: the group file is a mutant of a fixture too, so it counts.
            linear(input) + 16 * 64 * 1024
        },
        |input| {
            let base = rng.pick(&group);
            let groups = mutate(&mut rng, base);
            let now = AccountSnapshot::parse(&text(input), &text(&groups));
            let at = time(&mut rng);
            let events = before.diff(&now, at);
            let back = now.diff(&before, at);
            let root = now.uid0_accounts().len();
            debug_len(&now) + debug_len(&events) + debug_len(&back) + now.fingerprint().len() + root
        },
    );

    let keys = [
        security("authorized_keys-before.txt"),
        security("authorized_keys-after.txt"),
    ];
    let accounts = AccountSnapshot::parse(&text(&passwd[1]), &text(&group[1]));
    let before = KeySnapshot::parse(&text(&keys[0]));
    let seeds: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0503, &seeds, 600);
    run(
        "security/KeySnapshot::parse+diff",
        &inputs,
        linear,
        |input| {
            let now = KeySnapshot::parse(&text(input));
            let at = time(&mut rng);
            let owner = text(&input[..input.len().min(70)]);
            let events = before.diff(&now, &owner, at);
            let back = now.diff(&before, "root", at);
            let digest = accounts_and_keys_fingerprint(&accounts, Some(&now)).len()
                + accounts_and_keys_fingerprint(&accounts, None).len();
            debug_len(&now) + debug_len(&events) + debug_len(&back) + digest
        },
    );
}

#[test]
fn pending_updates_survive_hostile_apt_and_dnf_output() {
    let files = [
        security("apt-get-simulate.txt"),
        security("dnf4-updateinfo.txt"),
        security("dnf5-advisory.json"),
    ];
    let seeds: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0504, &seeds, 800);
    run("security/PendingUpdates::parse", &inputs, linear, |input| {
        let input = text(input);
        [UpdateTool::Apt, UpdateTool::Dnf5, UpdateTool::Dnf]
            .into_iter()
            .map(|tool| {
                let updates = PendingUpdates::parse(tool, &input);
                assert!(updates.packages.len() <= 1000, "the documented list cap");
                debug_len(&updates)
            })
            .sum()
    });
}

#[test]
fn combined_output_splits_into_bounded_parts_whatever_its_framing() {
    let files = [
        security("combined.txt"),
        security("combined-ubuntu-24.04.txt"),
    ];
    let seeds: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0505, &seeds, 600);
    let nonces = ["Fixture0123456789", "Ab12Cd34Ef56Gh78Ij90", "", "@@SV-SEC-"];
    let mut rng = Rng::new(0x5eed_0505);
    run("security/split_combined_output", &inputs, linear, |input| {
        let nonce = rng.pick(&nonces);
        let output = split_combined_output(input, nonce);
        let texts: usize = SecurityPart::ALL
            .into_iter()
            .filter_map(|part| output.get(part)?.text())
            .map(|text| text.len())
            .sum();
        debug_len(&output) + texts
    });
}

fn origin() -> Origin {
    Origin {
        host: "web-01".into(),
        app: "shop".into(),
        component: "host".into(),
    }
}

#[test]
fn security_events_and_their_summary_survive_hostile_logs() {
    let files = [
        security("auth-ubuntu.txt"),
        security("fail2ban.txt"),
        security("journal-ubuntu.jsonl"),
        security("journal-fedora.jsonl"),
    ];
    let seeds: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0506, &seeds, 400);
    let mut rng = Rng::new(0x5eed_0506);
    let identifiers = [
        "sshd",
        "sshd-session",
        "sudo",
        "fail2ban.actions",
        "cron",
        "",
    ];
    run(
        "security/event_from_line+SecuritySummary",
        &inputs,
        per_line,
        |input| {
            let clock = FileClock {
                read_time: time(&mut rng),
                utc_offset_secs: *rng.pick(&[0, 25_200, i32::MIN, i32::MAX]),
            };
            let mut readers = [
                LineReader::journal(origin()),
                LineReader::file(origin(), "/var/log/auth.log", clock, 0, false),
                LineReader::file(origin(), "/var/log/fail2ban.log", clock, 0, false),
            ];
            let mut splitter = LineSplitter::new();
            let mut raw = splitter.push(input);
            raw.extend(splitter.finish());
            let mut summary = SecuritySummary::new();
            let mut other = SecuritySummary::new();
            let mut size = 0;
            for line in &raw {
                let message = text(&line.bytes);
                let identifier = rng.pick(&identifiers);
                size += debug_len(&parse_message(identifier, &message, time(&mut rng)));
                for reader in &mut readers {
                    if let Ok(log) = reader.read(line) {
                        size += debug_len(&event_from_line(&log));
                        summary.observe_line(&log);
                    }
                }
            }
            other.merge(&summary);
            summary.merge(&other);
            let now = time(&mut rng);
            let n = *rng.pick(&[0, 5, usize::MAX]);
            let report = (
                summary.failed_logins_5m(now),
                summary.top_failure_addresses(n),
                summary.top_failure_users(n),
                summary.current_bans(),
                summary.accepted_logins().count(),
                summary.sudo_uses().count(),
                summary.recent().count(),
                summary.skipped(),
                summary.unmatched(),
            );
            size + debug_len(&summary) + debug_len(&report)
        },
    );
}
