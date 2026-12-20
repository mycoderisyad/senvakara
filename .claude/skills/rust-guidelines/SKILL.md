---
name: rust-guidelines
description: >-
  Rust house style for the Senvakara workspace (crates/* and the
  apps/senvakara Slint app). Use whenever writing, editing, refactoring,
  or reviewing .rs files, adding or splitting a module, adding a crate,
  or changing any Cargo.toml (dependencies, version pins, features,
  profiles). Covers module layout, naming, imports, comments, errors,
  UI-thread rules, tests, Clippy, unsafe, and the checks to run before
  finishing. Not for .slint files.
---

# Rust guidelines for Senvakara

Rust 1.100.0, edition 2021 (`Cargo.toml:7`). One workspace: `crates/*` and
`apps/senvakara` (`Cargo.toml:3`). **Official** rules link to their page.
**House** rules cite the file they were read from. App paths are relative to
`apps/senvakara/src`. Cite `docs/AGENTS.md` by rule. Use line numbers only for
docs, manifests, and `crates/*`. `.slint` files belong to the `slint` skill.

The rules below are complete. Open a reference only for the matching task.

| When | Read |
|---|---|
| Adding, splitting, or moving an app module | `references/module-layout.md` |
| A feature module, a UI backend call, error text, or a commit | `references/house-patterns.md` |
| House style and an official page seem to disagree | `references/official-sources.md` |

## Authority

1. `cargo fmt` owns layout. There is no `rustfmt.toml`, so edition 2021
   defaults apply ([Style Guide][sg]). Do not hand-format; CI rejects the diff.
2. CI owns what merges: fmt, Clippy `-D warnings`, tests
   (`.github/workflows/ci.yml:24-29`).
3. This skill owns names, grouping, comments, module shape, and manifests.
4. Match a file you are not restyling. A mixed diff hides the change
   (`docs/AGENTS.md`, rule 11).

## Toolchain and this machine

- No language or library feature newer than Rust 1.100. CI and the release
  workflow pin the same toolchain (`ci.yml:19-22`, `release.yml`; no
  `rust-toolchain` file). Raise both pins in the same commit, or CI lints with
  a different Clippy.
- `slint` and `slint-build` are pinned `=1.19.0`
  (`apps/senvakara/Cargo.toml:17,41`; ADR-023). Move `unstable-winit-030` only
  with that pin, and recheck the dark title bar. `sysinfo` stays at 0.38
  (`crates/app/Cargo.toml`; `docs/TESTING.md:119`): 0.39+ needed rustc 1.95 and
  has not been tried on 1.100.
- Drive D: is short on space. While iterating, check one crate, not the
  workspace:

  ```sh
  cargo check -p senvakara
  cargo clippy -p <crate> --all-targets -- -D warnings
  cargo test -p <crate>
  ```

- Do not change workspace rustflags or the `[profile.*]` tables
  (`Cargo.toml:25-31`). The dev profile keeps `target/` small, and a flag
  change rebuilds every dependency.

## Layers

- `apps/senvakara` draws view models in `.slint`. Rust owns state and logic.
  `crates/app` is the headless service; the other crates are adapters, storage,
  secrets, metrics, and core types (`docs/ARCHITECTURE.md:8-11`).
- No `slint` or window types under `crates/`, so the backend stays testable
  headless.
- UI code calls `senvakara_app::App` (`self.backend`), not an adapter crate.
  The local terminal is the exception: it uses `senvakara-adapters-pty`
  (`apps/senvakara/Cargo.toml:11`).

## Modules in `apps/senvakara/src`

`references/module-layout.md` walks through `jobs` and `files`. Keep this shape.

1. A root is `src/<name>.rs` with children in `src/<name>/` (`jobs.rs`,
   `jobs/queue.rs`). No `mod.rs` ([Reference, modules][ref-mod]). No `#[path]`
   ([Style Guide, advice][sg-advice]).
2. The root holds `//!` docs, `mod` lines, re-exports, and types whose private
   fields children share (`Job` and `State` in `jobs.rs`; `Side` and
   `FilesPane` in `files.rs`). Split children by subject or user activity. A
   cut at an arbitrary line has no name.
3. Aim for 400 lines or fewer. Leave none above 600 (`logcat.rs` is 562).
   Split before a file could reach 1,000.
4. Name the file after what it holds (`files/paths.rs`, `inventory/metrics.rs`).
   No `utils.rs`, `helpers.rs`, `misc.rs`, or `common.rs`.
5. Narrowest visibility that compiles: private, then `pub(super)`, then
   `pub(crate)`. Callers outside the feature use root re-exports only. An
   unused `pub use` fails under `-D warnings`.
6. Unit tests sit in `#[cfg(test)] mod tests` beside the code. A tests block
   over about 150 lines moves to `tests.rs` (`automation/draft/tests.rs`,
   `workspace/stored/tests.rs`).
7. A move is its own change. Do not mix it with a behaviour change.
8. `main.rs` stays thin: crate docs, the crate attribute, `mod` lines, root
   re-exports, `slint::include_modules!()`, and `fn main`. App-wide code lives
   in `state.rs` (`App`, `app()`, `notifier`), `pane.rs` (`Pane`, `Place`),
   `confirm.rs` (`Question`, `Pending`, `ask_with`), `tabs.rs`, `present.rs`,
   `input.rs`, and `platform.rs`.

## A feature module

Copy the shapes in `references/house-patterns.md`.

- `//!` says what the feature is for the user, plus any thread or storage fact
  (`settings.rs`, `term.rs`).
- Rules and wording are pure functions with no Slint handle (`palette.rs`
  `filter`, `wireless.rs` `address_problem`, `settings.rs` `Values::parse`),
  so they can be tested without a window.
- One `#[derive(Default)] struct State`, fields private: `Cell` for `Copy`
  values, `RefCell` for collections, `Rc<VecModel<T>>` for models. `App` holds
  it in a `pub(crate)` field (`state.rs`).
- Behaviour is `impl App`: `init_<feature>(self: &Rc<Self>, ui:
  &crate::MainWindow)`, plus handlers named `<feature>_<verb>`
  (`palette_toggle`, `job_start`). The prefix matters because every feature
  shares one `App`. A callback only clones `self` and calls one handler. A
  handler another file of the feature calls is `pub(super)`.
- End a `RefCell` borrow before a call that may borrow the same cell
  (`jobs/queue.rs` `job_failed`). A second borrow panics.

## Names

- Types, traits, and variants are `UpperCamelCase`; functions, fields, modules,
  and macros are `snake_case`; constants are `SCREAMING_SNAKE_CASE`
  ([advice][sg-advice], [C-CASE][api-naming]). An acronym is one word: `Uuid`,
  `SftpUpload`.
- No `get_` on getters ([C-GETTER][api-naming]). `get_x` / `set_x` in the app
  are generated by Slint.
- `as_` borrows, `to_` does work, `into_` consumes ([C-CONV][api-naming]).
- A feature's state type is `State`, as in `palette::State`. In the app, bind
  full words (`error`, `entry`), not `e` or `s`, except inside a one-expression
  closure.

## Imports

`cargo fmt` sorts inside a group and never merges groups ([items][sg-items]).
Do not hand-sort to the 2024 style edition. This workspace is edition 2021, so
the order is `{json, Value}` ([editions][sg-editions]).

- App crate, one blank line between groups: `std`, external crates (including
  `senvakara_*`), `crate::`, then `super::` or this file's children.
- Backend crates: one sorted block (`crates/app/src/terminal.rs:12-25`). Match
  the crate you are in.
- In a root: `mod`, then `pub use`, then `use` (`main.rs`, `jobs.rs`,
  `crates/app/src/lib.rs:20-70`). The Style Guide puts imports first. This repo
  does not, so a root reads as a table of contents.
- `impl App` follows the types it uses. Tests come last.

## Comments

- Use `//` and `///`, not block comments. One space after the sigil, the
  comment on its own line, a complete sentence. `//!` is only for module or
  crate docs. Doc comments go before attributes ([Style Guide][sg]).
- Comment width is 80 in `crates/*` and 100 in the app. Match the crate.
- Say what the item means to its caller. An inline `//` says why: a constraint,
  a trap, or a decision. Delete a comment that restates the code.
- Put blocking and threading contracts in the doc comment: "Blocking: run it
  off the UI thread." (`settings.rs` `decoder_self_test`).
- Name the requirement or ADR (`TERM-01`, `ADR-023`) and link items in rustdoc,
  as ``[`JobSpec`]`` ([C-LINK][api-docs]).
- A `pub` function in `crates/*` says when it fails or panics. A sentence is
  the house form; `# Errors` / `# Panics` is the official one
  ([C-FAILURE][api-docs]).

## Errors and user text

- Backend functions return `CmdResult<T>`, that is `Result<T, CoreError>`.
  Convert with `to_core("what was being done", e)`, which redacts and logs
  (`crates/app/src/state.rs:65-78`). The message is already free of secrets,
  key paths, and credentials (`crates/core/src/error.rs:34-35`).
- Use `anyhow` with `.with_context(...)` inside adapters and at startup. Use
  `thiserror` for errors callers match on.
- Reject bad input with `ErrorCode::InvalidInput` before any side effect
  (`crates/app/src/terminal.rs:88-94`).
- In the UI, `inventory::friendly` or `friendly_with` (`inventory/text.rs`)
  turns a `CoreError` into a sentence that says what to check, with the backend
  wording in parentheses. Never show a bare code or `{error:?}`.
- User text is a full sentence that names the next step. A validation helper
  returns the problem as text, or nothing when the input is fine (`wireless.rs`
  `address_problem`).
- No `unwrap()` or `expect()` on user input, files, the network, or a device.
  `lock().unwrap()` on a `Mutex` is the house idiom.
- Log through `senvakara_app::logging`. Never log terminal output, file
  contents, or logcat data (`docs/AGENTS.md`, rule 4).

## Threads

- The UI thread never waits. Start backend work with
  `self.run(async move { .. }, move |app, result| { .. })` (`inventory.rs`
  `App::run`): the future runs on the backend runtime, the closure back on the
  UI thread.
- Blocking or CPU-heavy work uses `std::thread::spawn` and returns through
  `slint::invoke_from_event_loop` plus `crate::app()` (`settings.rs`
  `decoder_test`). `Rc<App>` is not `Send`, so a worker never captures it.
- A callback handed to a session thread only queues UI work (`state.rs`
  `notifier`). Coalesce a burst with a dirty flag (`jobs.rs` `Inbox`) so it
  does not flood the event loop.
- When a result arrives, check that the UI still wants it (`wireless.rs`
  `wireless_scan`, the `asked` check).
- Start no polling loop, stream, or child process without a user action, and
  tear it down on close. Long work reports progress and can be cancelled
  (`docs/AGENTS.md`, rule 8).

## Tests

- Name the behaviour: `an_empty_query_lists_everything_in_order`. A failure
  should read as the broken promise.
- Cover bad input, a missing file, cancelled work, and a stale route
  (`docs/AGENTS.md`, rule 12).
- For a bug fix, see the new test fail before the fix and pass after it
  ([LLM guidance][llm]).
- Integration tests live in `crates/<crate>/tests/` and use in-process fakes
  (`crates/adapters-ssh/tests/fallback.rs`). No hardware means "not tested",
  never "passed" (`docs/TESTING.md:88`).

## Lints and unsafe

- `-D warnings` fails the build on every Clippy and rustc warning, including
  `dead_code` ([Clippy usage][clippy-usage]).
- Fix the lint. When the code is right, allow that one lint on that one item
  and say why (`pane.rs`, `crates/app/src/crosshost.rs:33`). Do not allow a
  `clippy::correctness` lint: that group is code that is wrong or useless
  ([Clippy lints][clippy-lints]).
- No crate-wide `#![allow(...)]`, no `clippy.toml`, and no extra lint group
  unless the owner decides. The repo has none.
- `unsafe` exists only for the Win32 calls in `crates/app/src/instance.rs`,
  each with a `// SAFETY:` comment written from the API contract. Keep `unsafe`
  out of `apps/senvakara`.
- No `dbg!`, `todo!`, `unimplemented!`, or stray `println!` in shipped code.

## Cargo.toml

Follow the [Style Guide's Cargo.toml conventions][sg-cargo]: `[package]` first,
`name` then `version`, `description` last, a blank line between sections, bare
keys, one space around `=`.

- Members inherit `version`, `edition`, `license`, and `publish` with
  `<key>.workspace = true` and set their own `description`. Shared dependencies
  (`anyhow`, `serde`, `thiserror`) come from `[workspace.dependencies]`
  (`Cargo.toml:11-14`). A new backend crate is `crates/<name>`, package
  `senvakara-<name>`; the `crates/*` glob picks it up.
- Pin with `=` when a 0.x API moves or the version is coupled to something else
  (ADR-016): `russh`, `slint`, `alacritty_terminal`, `openh264`, `vnc-rs`.
  Comment every pin or non-obvious dependency
  (`apps/senvakara/Cargo.toml:14-32`).
- Group dependencies by purpose. The Style Guide version-sorts them; this repo
  does not. Add beside related entries, and do not re-sort in passing.
- Before adding a crate, check that nothing already here does the job, that it
  builds on rustc 1.100.0, and that the licence is permissive
  (`docs/TECH_STACK.md:33`). Turn off default features you do not need. Name
  the crate and its licence in the summary. `tools/licenses/gen-notices.mjs`
  builds the notices that ship.

## Security

Before connections, commands, or storage, read `docs/AGENTS.md` and
`docs/SECURITY.md`. In code:

- Run a program as an executable plus an argument list, never a shell string
  built from input (`docs/SECURITY.md:54`).
- Bind every Android command to a host and a transport id (rule 6).
- Listen on loopback only (`docs/SECURITY.md:31`).
- Do not weaken host-key checking (rule 3).
- Keep secrets out of SQLite, logs, and errors (`docs/SECURITY.md:33`).

## How to work

- Make the smallest change that solves the task. No unrelated refactor, and no
  compatibility layer nobody asked for.
- Read the source or the docs for an API, a flag, or a version. Do not trust
  memory.
- Nothing here is published, so internal APIs may change. Stored formats may
  not: `settings.json`, workspace JSON, and SQLite migrations.
- Be able to say what changed, what did not, which test shows it, and what is
  still unsure.
- Report what you ran and what you did not (`docs/AGENTS.md`, rule 2). A commit
  body ends with a `Not verified:` paragraph (`git log`, for example
  `68f6278`). List new `// SAFETY:` comments and security-relevant code so the
  owner reviews them.

## Before you finish

1. Run the three CI checks (`.github/workflows/ci.yml:21-26`):

   ```sh
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```

   If disk space or a lock blocks a workspace run, use `-p` for every crate you
   touched and say so.
2. Re-read the whole diff, not the conversation ([LLM guidance][llm]): no debug
   leftovers, no unrelated edits, no file over the size limits, no new
   `mod.rs`, and a sentence-named test for new logic.
3. Update docs the change makes false: `docs/CHANGELOG.md` for a user-visible
   change, `docs/DECISIONS.md` for a new decision or pin, and a `docs/TASKS.md`
   checkbox only when the work is verifiably done.
4. In the summary, name the commands, their real results, and anything not run
   or not tested. A check that did not run is not a pass.

[sg]: https://doc.rust-lang.org/stable/style-guide/index.html
[sg-items]: https://doc.rust-lang.org/stable/style-guide/items.html
[sg-editions]: https://doc.rust-lang.org/stable/style-guide/editions.html
[sg-advice]: https://doc.rust-lang.org/stable/style-guide/advice.html
[sg-cargo]: https://doc.rust-lang.org/stable/style-guide/cargo.html
[ref-mod]: https://doc.rust-lang.org/reference/items/modules.html
[api-naming]: https://rust-lang.github.io/api-guidelines/naming.html
[api-docs]: https://rust-lang.github.io/api-guidelines/documentation.html
[clippy-usage]: https://doc.rust-lang.org/clippy/usage.html
[clippy-lints]: https://doc.rust-lang.org/clippy/lints.html
[llm]: https://rustc-dev-guide.rust-lang.org/llm-guidance/writing.html
