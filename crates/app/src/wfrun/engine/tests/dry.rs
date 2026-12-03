//! The engine in a dry run (ADR-036): every step is checked, failed checks
//! skip nothing, and the closing sentence counts the verdicts.

use super::*;

#[tokio::test(start_paused = true)]
async fn a_dry_run_checks_every_step_and_counts_what_it_found() {
    // b waits for a on success; a's check fails, yet b is still checked.
    let plan = plan_of(
        vec![
            node("a", "h1"),
            node("b", "h1"),
            node("c", "h2"),
            node("d", "h2"),
        ],
        &[(0, 1, When::Success), (2, 3, When::Success)],
    );
    let will: &[Act] = &[Act::Verdict(DryVerdict::WillChange)];
    let ran = run_as(
        &plan,
        3,
        &[
            (0, &[Act::Fail(FailureKind::Exit)]),
            (1, will),
            (
                2,
                &[
                    Act::Fail(FailureKind::Refused),
                    Act::Verdict(DryVerdict::UpToDate),
                ],
            ),
            (3, &[Act::Verdict(DryVerdict::Unsupported)]),
        ],
        SECOND,
        None,
        true,
    )
    .await;
    assert!(
        !ran.steps().iter().any(|(_, s)| *s == "skipped"),
        "{:?}",
        ran.steps()
    );
    let RunEvent::Step {
        verdict, status, ..
    } = ran.last(1)
    else {
        unreachable!()
    };
    assert_eq!(
        (*verdict, *status),
        (Some(DryVerdict::WillChange), StepStatus::Succeeded)
    );
    let RunEvent::Step {
        verdict,
        failure_kind,
        ..
    } = ran.last(0)
    else {
        unreachable!()
    };
    assert_eq!((*verdict, *failure_kind), (None, Some(FailureKind::Exit)));
    // A refused connection is tried again; nothing else is.
    assert_eq!(ran.calls_of(2).len(), 2);
    assert_eq!(ran.calls_of(0).len(), 1);
    assert_eq!(ran.status, RunStatus::Failed);
    assert_eq!(
        ran.message,
        "1 would change, 1 up to date, 1 unsupported, 1 could not be checked"
    );
}

#[tokio::test(start_paused = true)]
async fn a_dry_run_where_every_check_answers_succeeds() {
    let plan = plan_of(vec![node("a", "h1"), node("b", "h1")], &[]);
    let up: &[Act] = &[Act::Verdict(DryVerdict::UpToDate)];
    let unknown: &[Act] = &[Act::Verdict(DryVerdict::Unknown)];
    let ran = run_as(&plan, 1, &[(0, up), (1, unknown)], SECOND, None, true).await;
    assert_eq!(ran.status, RunStatus::Succeeded);
    assert_eq!(ran.message, "0 would change, 1 up to date, 1 unknown");
}
