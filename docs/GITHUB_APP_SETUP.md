# GitHub App setup

The owner's checklist to register the GitHub App that Workflows signs in with (ADR-032, point 2). Until this is done and the client ID is set, the sign-in in a GitHub repository node says it is not set up. Nothing below has been run: the App is not registered yet.

Steps 1 to 9 follow GitHub's documentation as read on 2026-11-29 (registering a GitHub App, and authenticating with the device flow). Check the GitHub pages if the settings look different.

## Register the App

1. On github.com open Settings, Developer settings, GitHub Apps, New GitHub App.
2. Give it a name that is unique on GitHub.
3. Fill in the Homepage URL (required).
4. Leave the Callback URL empty or put any address there: the device flow ignores it.
5. Keep "Expire user authorization tokens" ticked (access token 8 hours, refresh token 6 months; the app refreshes by itself).
6. Tick "Enable Device Flow".
7. Untick Webhook "Active": the app has no webhook and no listener.
8. Repository permissions: Metadata read (automatic), Contents read, Actions read, Administration read and write (the last one registers the deploy key). For the security alerts of Monitoring (MON-IMPL-27) also: Dependabot alerts read, Code scanning alerts read, Secret scanning alerts read. An App registered without them needs these three added in its settings.
9. "Where can this GitHub App be installed?": "Any account" if other people will use the app, otherwise "Only on this account". Create the App.

After creating it, copy the **Client ID** from the App's General page (not the App ID). No client secret is needed and none should be created for this app. Note the App's slug, the last part of its public address `https://github.com/apps/<slug>`.

## Tell the app

- In `crates/app/src/github/registration.rs` paste the client ID into `GITHUB_APP_CLIENT_ID` and the slug into `GITHUB_APP_SLUG`, then rebuild. The client ID is meant to be compiled into the app; GitHub's documentation does not say in words that it is public, so treat it as a plain identifier, not a secret, but do not publish it on purpose.
- To try it without a rebuild, set the environment variable `SENVAKARA_GITHUB_CLIENT_ID` before starting the app; it wins over the compiled value. The slug has no override: without it the app offers no "Install on repositories" link.

## What a user does

1. Opens a GitHub repository node in a workflow and presses "Sign in with GitHub".
2. Enters the code shown (also copied with "Copy code") at github.com/login/device ("Open GitHub" opens the page) and approves.
3. Installs the App on the repositories to use ("Install on repositories..." opens the App's installation page), then picks one with "Choose repository...".
4. To stop: "Sign out..." deletes the tokens from this PC. Revoking the authorization is done on GitHub.

## What is from GitHub's documentation and what is not

- From GitHub's documentation (read 2026-11-29): the registration settings above, the device flow needing no client secret (also for refreshing), the 8 hour access token and 6 month refresh token, the old pair being invalidated on refresh, and permissions coming from the App's settings.
- Not verified (2026-12-12): the three alert permissions were taken from the plan (MONITORING.md section 9.1) and the adapter; no request with them has been sent, and whether each installation must accept the added permissions was not looked up. Code and secret scanning on private repositories need paid add-ons, and secret scanning alerts need repository admin (MONITORING.md section 9.1).
- Not verified: the install page address `https://github.com/apps/<slug>/installations/new` (the app builds it from the slug; it was not found in GitHub's documentation), the page where a user revokes the authorization, the exact error GitHub returns for a dead refresh token, and that the client ID is public.
