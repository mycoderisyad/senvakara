//! MON-IMPL-52: every parser of the crate on hostile input. Mutants of the
//! real fixtures (from fixed seeds, so a failure repeats) and hand-written
//! worst cases go through each parser; every call must return without a
//! panic, within a time bound, with an output bounded by its input or by
//! the parser's documented cap. Each run prints one `hostile ...` record;
//! `cargo test --test parsers_hostile -- --nocapture` shows them.
//!
//! `intake_hostile.rs` and `sourcemap_hostile.rs` hold the hand-picked
//! refusals with their exact answers; these runs check only that nothing
//! breaks.

mod access;
mod cert;
mod cgroup;
mod intake;
mod logs;
mod mutate;
mod procfs;
mod protocol;
mod rules;
mod scan;
mod security;
mod sourcemap;
