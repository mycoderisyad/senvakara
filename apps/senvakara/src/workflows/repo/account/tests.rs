use super::*;

fn account(until: Option<u64>, install: bool) -> GithubAccountView {
    GithubAccountView {
        id: "acc-1".into(),
        login: "octocat".into(),
        signed_in_until: until,
        install_url: install
            .then(|| "https://github.com/apps/senvakara/installations/new".to_string()),
    }
}

fn choice(name: &str, private: bool, branch: &str) -> GithubRepoChoice {
    GithubRepoChoice {
        full_name: name.into(),
        private,
        default_branch: branch.into(),
    }
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// The block for one combination of what is known.
fn facts<'a>(
    available: bool,
    account: Option<&'a GithubAccountView>,
    waiting: bool,
    uses_token: bool,
    picker: &'a Picker,
) -> Facts<'a> {
    Facts {
        available,
        account,
        waiting: waiting.then_some(("WDJB-MJHT", secs(14 * 60))),
        starting: false,
        uses_token,
        note: "",
        copied: false,
        picker,
    }
}

#[test]
fn the_block_is_one_of_four_by_what_is_known() {
    // (available, signed in, signing in) -> block
    assert_eq!(block_of(true, false, false), Block::SignedOut);
    assert_eq!(block_of(false, false, false), Block::NotSetUp);
    assert_eq!(block_of(true, false, true), Block::SigningIn);
    assert_eq!(block_of(true, true, false), Block::SignedIn);
    // An account that is there stays shown even if this build lost its App.
    assert_eq!(block_of(false, true, false), Block::SignedIn);
    // A sign-in being waited for wins over everything else.
    assert_eq!(block_of(true, true, true), Block::SigningIn);
}

#[test]
fn signed_out_with_sign_in_offers_the_button_and_says_what_it_is_for() {
    let view = view_of(&facts(true, None, false, false, &Picker::Closed));
    assert_eq!(view.block, "out");
    assert_eq!(
        view.lead,
        "Sign in to GitHub to let Senvakara read this repository and add a read-only deploy key."
    );
    assert_eq!(view.token_line, "");
    assert_eq!(view.code, "");
}

#[test]
fn signed_out_without_sign_in_points_to_the_personal_access_token() {
    let view = view_of(&facts(false, None, false, false, &Picker::Closed));
    assert_eq!(view.block, "unavailable");
    assert_eq!(
        view.lead,
        "GitHub sign-in is not set up in this build. Store a personal access token in this node's settings below instead."
    );
    // With the token already stored the sentence says the node uses it, once.
    let view = view_of(&facts(false, None, false, true, &Picker::Closed));
    assert_eq!(
        view.lead,
        "GitHub sign-in is not set up in this build. This node uses its personal access token."
    );
    assert_eq!(view.token_line, "");
}

#[test]
fn while_signing_in_the_code_and_the_minutes_left_are_shown() {
    let view = view_of(&facts(true, None, true, false, &Picker::Closed));
    assert_eq!(view.block, "signing");
    assert_eq!(view.code, "WDJB-MJHT");
    assert_eq!(
        view.waiting,
        "Enter this code on GitHub, then approve. Waiting... (expires in 14 min)"
    );
    assert_eq!(view.lead, "");
}

#[test]
fn signed_in_says_who_until_when_and_where_the_app_can_be_installed() {
    let acc = account(Some(1_800_000_000), true);
    let view = view_of(&facts(true, Some(&acc), false, false, &Picker::Closed));
    assert_eq!(view.block, "in");
    assert!(view.signed_in.starts_with("Signed in as octocat until 20"));
    assert!(view.can_install);
    assert_eq!(
        view.install_note,
        "The GitHub App only sees repositories it is installed on."
    );
    // Without an install link or a known end the block says less, never more.
    let acc = account(None, false);
    let view = view_of(&facts(true, Some(&acc), false, false, &Picker::Closed));
    assert_eq!(view.signed_in, "Signed in as octocat");
    assert!(!view.can_install);
}

#[test]
fn a_node_with_its_own_token_says_it_uses_it_instead_of_the_account() {
    let acc = account(None, false);
    let line = "This node uses its personal access token instead of the account.";
    for (available, account, waiting) in [
        (true, None, false),
        (true, None, true),
        (true, Some(&acc), false),
    ] {
        let view = view_of(&facts(available, account, waiting, true, &Picker::Closed));
        assert_eq!(view.token_line, line);
        let view = view_of(&facts(available, account, waiting, false, &Picker::Closed));
        assert_eq!(view.token_line, "");
    }
}

#[test]
fn a_note_and_the_copy_state_are_passed_on_as_they_are() {
    let mut f = facts(true, None, true, false, &Picker::Closed);
    f.note = LEFT_NOTE;
    f.copied = true;
    let view = view_of(&f);
    assert_eq!(
        view.note,
        "Sign-in was cancelled because you left this section."
    );
    assert!(view.copied);
}

#[test]
fn the_first_poll_comes_after_the_interval_and_the_next_ones_after_each_answer() {
    assert_eq!(
        after_answer(5, Duration::ZERO, secs(900)),
        Next::Wait(secs(5))
    );
    // GitHub asked to slow down: the larger interval is used.
    assert_eq!(after_answer(10, secs(30), secs(900)), Next::Wait(secs(10)));
}

#[test]
fn the_wait_is_never_shorter_than_one_second_whatever_the_backend_says() {
    assert_eq!(
        after_answer(0, Duration::ZERO, secs(900)),
        Next::Wait(secs(1))
    );
}

#[test]
fn the_wait_ends_at_expiry_and_an_expired_code_is_not_waited_for() {
    assert_eq!(after_answer(5, secs(897), secs(900)), Next::Wait(secs(3)));
    assert_eq!(after_answer(5, secs(900), secs(900)), Next::Expired);
    assert_eq!(after_answer(5, secs(1000), secs(900)), Next::Expired);
}

#[test]
fn the_timer_polls_on_screen_and_ends_the_sign_in_off_screen_or_when_expired() {
    assert_eq!(on_tick(secs(10), secs(900), true), Tick::Poll);
    assert_eq!(on_tick(secs(900), secs(900), true), Tick::Expired);
    assert_eq!(on_tick(secs(10), secs(900), false), Tick::LeftScreen);
    // Off screen wins: nothing is asked of GitHub from a section nobody sees.
    assert_eq!(on_tick(secs(900), secs(900), false), Tick::LeftScreen);
}

#[test]
fn the_minutes_left_round_up_and_the_last_minute_says_under_one() {
    let text = |s| waiting_text(secs(s));
    assert!(text(900).ends_with("(expires in 15 min)"));
    assert!(text(61).ends_with("(expires in 2 min)"));
    assert!(text(60).ends_with("(expires in 1 min)"));
    assert!(text(59).ends_with("(expires in under 1 min)"));
    assert!(text(0).ends_with("(expires in under 1 min)"));
}

#[test]
fn a_sign_in_end_is_shown_as_a_date_in_the_local_zone_and_unknown_ones_are_left_out() {
    // 2027-01-15 08:00:00 UTC.
    let at = 1_800_000_000;
    assert_eq!(date_in(at, &chrono::Utc).as_deref(), Some("2027-01-15"));
    let east = chrono::FixedOffset::east_opt(17 * 3600).unwrap();
    assert_eq!(date_in(at, &east).as_deref(), Some("2027-01-16"));
    let west = chrono::FixedOffset::west_opt(9 * 3600).unwrap();
    assert_eq!(date_in(at, &west).as_deref(), Some("2027-01-14"));
    assert_eq!(date_in(0, &chrono::Utc), None);
    assert_eq!(date_in(u64::MAX, &chrono::Utc), None);
    assert_eq!(
        signed_in_text("octocat", Some("2027-01-15")),
        "Signed in as octocat until 2027-01-15"
    );
}

#[test]
fn the_picker_lists_repositories_with_a_prompt_and_marks_private_ones() {
    let list = [
        choice("octo-org/shop-api", false, "main"),
        choice("octo-org/internal", true, "develop"),
    ];
    assert_eq!(
        choice_names(&list),
        [
            "Choose a repository (2 available)",
            "octo-org/shop-api",
            "octo-org/internal (private)"
        ]
    );
    assert_eq!(chosen(&list, 0), None, "the prompt is no repository");
    assert_eq!(chosen(&list, 2).unwrap().full_name, "octo-org/internal");
    assert_eq!(chosen(&list, 3), None);
}

#[test]
fn the_picker_says_what_it_is_doing_and_what_went_wrong() {
    assert_eq!(picker_text(&Picker::Closed), "");
    assert!(picker_text(&Picker::Loading).starts_with("Loading"));
    assert_eq!(
        picker_text(&Picker::Failed("Could not reach GitHub.".into())),
        "Could not reach GitHub."
    );
    assert!(picker_text(&Picker::Ready(Vec::new())).contains("not installed on any repository"));
    assert_eq!(
        picker_text(&Picker::Ready(vec![choice("a/b", false, "main")])),
        ""
    );
    let view = view_of(&facts(
        true,
        Some(&account(None, true)),
        false,
        false,
        &Picker::Loading,
    ));
    assert!(view.listing);
}

#[test]
fn a_chosen_repository_brings_its_branch_only_when_the_branch_was_not_touched() {
    // Empty, or still the module's own default: take the repository's.
    assert_eq!(
        branch_after_pick("", "main", "develop").as_deref(),
        Some("develop")
    );
    assert_eq!(
        branch_after_pick("main", "main", "develop").as_deref(),
        Some("develop")
    );
    assert_eq!(
        branch_after_pick("  ", "main", "master").as_deref(),
        Some("master")
    );
    // A branch the user typed stays.
    assert_eq!(branch_after_pick("release", "main", "develop"), None);
    // Nothing to change when it is the same, or GitHub gave none.
    assert_eq!(branch_after_pick("main", "main", "main"), None);
    assert_eq!(branch_after_pick("", "main", " "), None);
}
