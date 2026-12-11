//! Subcommands and exit codes.
//!
//! ```text
//! senvakara-agent run [--config PATH]           serve (Linux)
//! senvakara-agent query [--socket PATH]         relay stdin/stdout (Linux)
//! senvakara-agent check-config [--config PATH]  check the configuration
//! senvakara-agent version                       print the versions
//! senvakara-agent docker-gate [--docker PATH]   one gate connection (Linux)
//! ```
//!
//! Exit codes: 0 done, 1 failed (the message says why), 2 wrong use or not
//! Linux, 3 `query` could not connect.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use senvakara_monitor_core::protocol::SUPPORTED;

use crate::config::{Config, DEFAULT_CONFIG_PATH, DEFAULT_SOCKET_PATH};

const USAGE: &str = "usage: senvakara-agent <run|query|check-config|version|docker-gate> \
                     [--config PATH] [--socket PATH] [--docker PATH]";

/// Runs the subcommand named in `args` (the first item is the program).
pub fn main<I: IntoIterator<Item = OsString>>(args: I) -> ExitCode {
    let mut args = args.into_iter().skip(1);
    let Some(command) = args.next() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let rest: Vec<OsString> = args.collect();
    match command.to_str() {
        Some("version") => {
            println!(
                "{}, protocol {}..={}",
                crate::agent_name(),
                SUPPORTED.min,
                SUPPORTED.max
            );
            ExitCode::SUCCESS
        }
        Some("check-config") => match option(&rest, "--config", DEFAULT_CONFIG_PATH) {
            Ok(path) => check_config(&path),
            Err(problem) => usage(&problem),
        },
        Some("run") => match option(&rest, "--config", DEFAULT_CONFIG_PATH) {
            Ok(path) => run(&path),
            Err(problem) => usage(&problem),
        },
        Some("query") => match option(&rest, "--socket", DEFAULT_SOCKET_PATH) {
            Ok(socket) => crate::query::relay(&socket),
            Err(problem) => usage(&problem),
        },
        Some("docker-gate") => match option(&rest, "--docker", crate::gate::DOCKER_SOCKET) {
            Ok(docker) => crate::gate::main(&docker),
            Err(problem) => usage(&problem),
        },
        Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => usage(&format!("unknown command {:?}", command.to_string_lossy())),
    }
}

fn usage(problem: &str) -> ExitCode {
    eprintln!("{problem}\n{USAGE}");
    ExitCode::from(2)
}

/// The value of `name` among `args`, or `default`; nothing else may be
/// there.
fn option(args: &[OsString], name: &str, default: &str) -> Result<PathBuf, String> {
    match args {
        [] => Ok(PathBuf::from(default)),
        [flag, value] if flag.to_str() == Some(name) => Ok(PathBuf::from(value)),
        _ => Err(format!("this command takes only {name} PATH")),
    }
}

fn check_config(path: &Path) -> ExitCode {
    match Config::load(path) {
        Ok(config) => {
            let roles: Vec<&str> = config.roles.iter().map(|role| role.name()).collect();
            println!("configuration OK: {}", path.display());
            println!("  roles: {}", roles.join(", "));
            println!("  sample every {} s", config.sample_interval_secs);
            println!(
                "  store {} capped at {} MiB, at most {} series",
                config.store_path().display(),
                config.store_cap_bytes / (1024 * 1024),
                config.max_series
            );
            println!(
                "  socket {}, at most {} connections",
                config.socket_path.display(),
                config.max_connections
            );
            println!("  write secret: hash set");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("configuration refused: {error}");
            ExitCode::from(1)
        }
    }
}

fn run(path: &Path) -> ExitCode {
    let config = match Config::load(path) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("configuration refused: {error}");
            return ExitCode::from(1);
        }
    };
    match crate::run::run(&config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) if error == crate::UNIX_ONLY => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_take_one_flag_with_a_value_or_nothing() {
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(
            option(&args(&[]), "--config", "/d"),
            Ok(PathBuf::from("/d"))
        );
        assert_eq!(
            option(&args(&["--config", "/x.json"]), "--config", "/d"),
            Ok(PathBuf::from("/x.json"))
        );
        assert!(option(&args(&["--socket", "/s"]), "--config", "/d").is_err());
        assert!(option(&args(&["--config"]), "--config", "/d").is_err());
    }

    #[test]
    fn unknown_or_missing_commands_are_a_usage_error() {
        let code = |list: &[&str]| main(list.iter().map(OsString::from));
        assert_eq!(code(&["agent"]), ExitCode::from(2));
        assert_eq!(code(&["agent", "serve"]), ExitCode::from(2));
        assert_eq!(code(&["agent", "version"]), ExitCode::SUCCESS);
    }
}
