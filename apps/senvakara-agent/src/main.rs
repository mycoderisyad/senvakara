//! The `senvakara-agent` binary; everything lives in the library crate.

fn main() -> std::process::ExitCode {
    senvakara_agent::cli::main(std::env::args_os())
}
