use senvakara_app::CoreError;

use super::*;

const OLD: &str = "SHA256:old";
const NEW: &str = "SHA256:new";

fn cert(fingerprint: &str, security: RdpSecurity) -> CertInfo {
    CertInfo {
        fingerprint: fingerprint.into(),
        subject: "CN=office".into(),
        issuer: "CN=office".into(),
        not_after: "2027-01-01T00:00:00Z".into(),
        security,
    }
}

fn trust(fingerprint: Option<&str>, saved: bool) -> RdpTrust {
    RdpTrust {
        fingerprint: fingerprint.map(str::to_string),
        security: fingerprint.map(|_| RdpSecurity::Nla),
        has_saved_password: saved,
    }
}

fn ask(note: &str, saved_failed: bool) -> Step {
    Step::AskPassword {
        note: note.into(),
        saved_failed,
    }
}

/// A flow that was started with `stored` and has just got its answer to the probe.
fn probed(purpose: Purpose, stored: &RdpTrust, found: CertInfo) -> Flow {
    let mut flow = Flow::new(purpose);
    flow.on(Event::Start, &trust(None, false));
    assert_eq!(flow.step, Step::Probing);
    flow.on(Event::Probed(Ok(found)), stored);
    flow
}

#[test]
fn a_new_host_is_probed_accepted_asked_for_the_password_and_connected() {
    let nothing = trust(None, false);
    let mut flow = Flow::new(Purpose::Connect);
    assert_eq!(flow.on(Event::Start, &nothing), Effect::Probe);
    assert_eq!(flow.step, Step::Probing);

    let found = cert(NEW, RdpSecurity::Nla);
    assert_eq!(
        flow.on(Event::Probed(Ok(found.clone())), &nothing),
        Effect::None
    );
    assert_eq!(flow.step, Step::AskTrust(found.clone()));

    assert_eq!(
        flow.on(Event::Accept, &nothing),
        Effect::Pin {
            cert: found,
            replacing: None
        }
    );
    assert_eq!(flow.step, Step::Pinning);

    let pinned = trust(Some(NEW), false);
    assert_eq!(flow.on(Event::Pinned(Ok(())), &pinned), Effect::None);
    assert_eq!(flow.step, ask("", false));

    assert_eq!(
        flow.on(Event::Password, &pinned),
        Effect::Connect { saved: false }
    );
    assert_eq!(flow.step, Step::Connecting);
    assert_eq!(flow.on(Event::Connected, &pinned), Effect::None);
    assert_eq!(flow.step, Step::Live);
}

#[test]
fn a_trusted_host_with_a_saved_password_connects_at_once() {
    let mut flow = Flow::new(Purpose::Connect);
    assert_eq!(
        flow.on(Event::Start, &trust(Some(OLD), true)),
        Effect::Connect { saved: true }
    );
    assert_eq!(flow.step, Step::Connecting);
}

#[test]
fn a_trusted_host_without_a_saved_password_is_asked_for_it_first() {
    let mut flow = Flow::new(Purpose::Connect);
    assert_eq!(
        flow.on(Event::Start, &trust(Some(OLD), false)),
        Effect::None
    );
    assert_eq!(flow.step, ask("", false));
}

#[test]
fn nothing_connects_or_asks_for_a_password_before_a_certificate_is_pinned() {
    let nothing = trust(None, true);
    let found = cert(NEW, RdpSecurity::Tls);
    // Every event, in every order a late answer or a stray click could produce.
    let events = [
        Event::Start,
        Event::Password,
        Event::Connected,
        Event::Pinned(Ok(())),
        Event::Probed(Ok(found.clone())),
        Event::Password,
        Event::Pinned(Ok(())),
        Event::Connected,
        Event::SavedForgotten,
        Event::Failed(RdpEnd::AuthFailed),
        Event::Accept,
        Event::Password,
        // The store did not take the pin: still nothing pinned.
        Event::Pinned(Ok(())),
        Event::Password,
        Event::Failed(RdpEnd::AuthFailed),
        Event::Start,
    ];
    let mut flow = Flow::new(Purpose::Connect);
    for event in events {
        let effect = flow.on(event.clone(), &nothing);
        assert!(
            !matches!(effect, Effect::Connect { .. }),
            "{event:?} connected without a pin"
        );
        assert!(
            !matches!(flow.step, Step::AskPassword { .. } | Step::Connecting),
            "{event:?} led to {:?} without a pin",
            flow.step
        );
    }
}

#[test]
fn only_the_accepted_certificate_is_pinned_and_only_after_accept() {
    let nothing = trust(None, false);
    let found = cert(NEW, RdpSecurity::Tls);
    let mut flow = probed(Purpose::Connect, &nothing, found.clone());
    for event in [Event::Password, Event::Connected, Event::Pinned(Ok(()))] {
        assert_eq!(flow.on(event, &nothing), Effect::None);
        assert_eq!(flow.step, Step::AskTrust(found.clone()));
    }
    assert_eq!(flow.on(Event::Cancel, &nothing), Effect::None);
    assert!(matches!(&flow.step, Step::Ended(text) if text.contains("not accepted")));
    // The dialog is gone: a late Accept does nothing.
    assert_eq!(flow.on(Event::Accept, &nothing), Effect::None);
    assert!(matches!(flow.step, Step::Ended(_)));
}

#[test]
fn a_changed_certificate_is_probed_again_and_replaced_only_by_name() {
    let stored = trust(Some(OLD), true);
    let mut flow = Flow::new(Purpose::Connect);
    flow.on(Event::Start, &stored);
    assert_eq!(
        flow.on(Event::Failed(RdpEnd::CertChanged), &stored),
        Effect::Probe
    );
    let found = cert(NEW, RdpSecurity::Nla);
    assert_eq!(
        flow.on(Event::Probed(Ok(found.clone())), &stored),
        Effect::None
    );
    assert_eq!(
        flow.step,
        Step::AskReplace {
            old: OLD.into(),
            cert: found.clone()
        }
    );
    assert_eq!(
        flow.on(Event::Accept, &stored),
        Effect::Pin {
            cert: found,
            replacing: Some(OLD.into())
        }
    );
    assert_eq!(
        flow.on(Event::Pinned(Ok(())), &trust(Some(NEW), true)),
        Effect::Connect { saved: true }
    );
}

#[test]
fn cancelling_a_changed_certificate_keeps_the_old_one_and_connects_nothing() {
    let stored = trust(Some(OLD), true);
    let mut flow = probed(Purpose::Connect, &stored, cert(NEW, RdpSecurity::Nla));
    assert!(matches!(flow.step, Step::AskReplace { .. }));
    assert_eq!(flow.on(Event::Cancel, &stored), Effect::None);
    assert!(matches!(&flow.step, Step::Ended(text) if text.contains("is kept")));
    for event in [Event::Accept, Event::Password, Event::Pinned(Ok(()))] {
        assert_eq!(flow.on(event, &stored), Effect::None);
    }
}

#[test]
fn a_certificate_that_changed_and_changed_back_ends_instead_of_looping() {
    let stored = trust(Some(OLD), true);
    let mut flow = Flow::new(Purpose::Connect);
    flow.on(Event::Start, &stored);
    flow.on(Event::Failed(RdpEnd::CertChanged), &stored);
    let effect = flow.on(Event::Probed(Ok(cert(OLD, RdpSecurity::Nla))), &stored);
    assert_eq!(effect, Effect::None);
    assert!(matches!(&flow.step, Step::Ended(text) if text.contains("interfering")));
}

#[test]
fn a_pin_that_was_refused_ends_with_its_sentence() {
    let stored = trust(Some(OLD), false);
    let mut flow = probed(Purpose::Connect, &stored, cert(NEW, RdpSecurity::Nla));
    flow.on(Event::Accept, &stored);
    let effect = flow.on(Event::Pinned(Err(RdpEnd::CertChanged)), &stored);
    assert_eq!(effect, Effect::None);
    assert_eq!(flow.step, Step::Ended(RdpEnd::CertChanged.message()));
}

#[test]
fn a_downgrade_is_refused_with_its_sentence_and_no_way_to_connect() {
    // The probe sees the trusted certificate, but TLS only where NLA was trusted.
    let stored = trust(Some(OLD), true);
    for purpose in [Purpose::Connect, Purpose::Check] {
        let mut flow = probed(purpose, &stored, cert(OLD, RdpSecurity::Tls));
        assert_eq!(flow.step, Step::Ended(RdpEnd::Downgrade.message()));
        for event in [Event::Accept, Event::Password, Event::Pinned(Ok(()))] {
            assert_eq!(flow.on(event, &stored), Effect::None);
        }
    }
    // The session itself was refused for it.
    let mut flow = Flow::new(Purpose::Connect);
    flow.on(Event::Start, &stored);
    assert_eq!(
        flow.on(Event::Failed(RdpEnd::Downgrade), &stored),
        Effect::None
    );
    assert_eq!(flow.step, Step::Ended(RdpEnd::Downgrade.message()));
}

#[test]
fn a_refused_password_is_asked_for_again_with_the_reason() {
    let stored = trust(Some(OLD), false);
    let mut flow = Flow::new(Purpose::Connect);
    flow.on(Event::Start, &stored);
    flow.on(Event::Password, &stored);
    assert_eq!(
        flow.on(Event::Failed(RdpEnd::AuthFailed), &stored),
        Effect::None
    );
    // It was typed, not saved: there is nothing to forget.
    assert_eq!(flow.step, ask(&RdpEnd::AuthFailed.message(), false));
    assert_eq!(
        flow.on(Event::Password, &stored),
        Effect::Connect { saved: false }
    );
}

#[test]
fn a_saved_password_that_failed_is_kept_until_the_user_forgets_it() {
    let stored = trust(Some(OLD), true);
    let mut flow = Flow::new(Purpose::Connect);
    assert_eq!(
        flow.on(Event::Start, &stored),
        Effect::Connect { saved: true }
    );
    flow.on(Event::Connected, &stored);
    assert_eq!(
        flow.on(Event::Failed(RdpEnd::AuthFailed), &stored),
        Effect::None
    );
    let note = RdpEnd::AuthFailed.message();
    assert_eq!(flow.step, ask(&note, true));
    assert_eq!(
        flow.on(Event::SavedForgotten, &trust(Some(OLD), false)),
        Effect::None
    );
    assert_eq!(flow.step, ask(&note, false));
    // The typed one is used next, not the saved one.
    assert_eq!(
        flow.on(Event::Password, &stored),
        Effect::Connect { saved: false }
    );
}

#[test]
fn a_saved_password_that_cannot_be_read_is_asked_for() {
    let stored = trust(Some(OLD), true);
    let mut flow = Flow::new(Purpose::Connect);
    flow.on(Event::Start, &stored);
    let gone = RdpEnd::Refused(CoreError::new(ErrorCode::Unauthenticated, "no password"));
    assert_eq!(flow.on(Event::Failed(gone), &stored), Effect::None);
    assert!(
        matches!(&flow.step, Step::AskPassword { saved_failed: false, note } if !note.is_empty())
    );
}

#[test]
fn a_pin_removed_meanwhile_sends_the_flow_back_to_the_certificate() {
    let stored = trust(Some(OLD), false);
    let nothing = trust(None, false);
    let mut flow = Flow::new(Purpose::Connect);
    flow.on(Event::Start, &stored);
    // Forgotten while the password dialog was open.
    assert_eq!(flow.on(Event::Password, &nothing), Effect::Probe);
    assert_eq!(flow.step, Step::Probing);
    // Or between the click and the helper's start.
    let mut flow = Flow::new(Purpose::Connect);
    flow.on(Event::Start, &trust(Some(OLD), true));
    assert_eq!(
        flow.on(Event::Failed(RdpEnd::NotTrusted), &nothing),
        Effect::Probe
    );
    let found = cert(NEW, RdpSecurity::Nla);
    flow.on(Event::Probed(Ok(found.clone())), &nothing);
    assert_eq!(flow.step, Step::AskTrust(found));
}

#[test]
fn other_ends_show_their_sentence_and_reconnect_starts_over() {
    let stored = trust(Some(OLD), true);
    for end in [
        RdpEnd::HelperMissing,
        RdpEnd::Unreachable,
        RdpEnd::LegacySecurityOnly,
        RdpEnd::Redirect,
        RdpEnd::ServerClosed,
    ] {
        let mut flow = Flow::new(Purpose::Connect);
        flow.on(Event::Start, &stored);
        assert_eq!(flow.on(Event::Failed(end.clone()), &stored), Effect::None);
        assert_eq!(flow.step, Step::Ended(end.message()));
        assert!(matches!(flow.step, Step::Ended(_)));
        assert_eq!(
            flow.on(Event::Start, &stored),
            Effect::Connect { saved: true }
        );
    }
    // A probe that fails says why as well.
    let mut flow = Flow::new(Purpose::Connect);
    flow.on(Event::Start, &trust(None, false));
    flow.on(
        Event::Probed(Err(RdpEnd::HelperMissing)),
        &trust(None, false),
    );
    assert_eq!(flow.step, Step::Ended(RdpEnd::HelperMissing.message()));
}

#[test]
fn a_late_answer_does_not_move_a_flow_that_went_on() {
    let stored = trust(Some(OLD), true);
    let mut flow = Flow::new(Purpose::Connect);
    flow.on(Event::Start, &stored);
    flow.on(Event::Connected, &stored);
    for event in [
        Event::Probed(Ok(cert(NEW, RdpSecurity::Nla))),
        Event::Pinned(Ok(())),
        Event::Accept,
        Event::Cancel,
        Event::Password,
        Event::Start,
    ] {
        assert_eq!(flow.on(event, &stored), Effect::None);
        assert_eq!(flow.step, Step::Live);
    }
}

#[test]
fn checking_never_connects_whatever_it_finds() {
    let found = cert(NEW, RdpSecurity::Nla);
    // Nothing trusted yet: accepting pins and ends.
    let nothing = trust(None, true);
    let mut flow = probed(Purpose::Check, &nothing, found.clone());
    assert_eq!(flow.step, Step::AskTrust(found.clone()));
    assert!(matches!(
        flow.on(Event::Accept, &nothing),
        Effect::Pin {
            replacing: None,
            ..
        }
    ));
    assert_eq!(
        flow.on(Event::Pinned(Ok(())), &trust(Some(NEW), true)),
        Effect::None
    );
    assert_eq!(flow.step, Step::Ended(String::new()));
    // The trusted certificate: said so, closed.
    let stored = trust(Some(NEW), true);
    let mut flow = probed(Purpose::Check, &stored, found.clone());
    assert_eq!(flow.step, Step::Matches(found.clone()));
    assert_eq!(flow.on(Event::Accept, &stored), Effect::None);
    assert_eq!(flow.on(Event::Cancel, &stored), Effect::None);
    assert_eq!(flow.step, Step::Ended(String::new()));
    // Another certificate: replaced by name, still no connection.
    let stored = trust(Some(OLD), true);
    let mut flow = probed(Purpose::Check, &stored, found);
    assert!(matches!(
        flow.on(Event::Accept, &stored),
        Effect::Pin {
            replacing: Some(_),
            ..
        }
    ));
    assert_eq!(
        flow.on(Event::Pinned(Ok(())), &trust(Some(NEW), true)),
        Effect::None
    );
    assert!(matches!(flow.step, Step::Ended(_)));
}
