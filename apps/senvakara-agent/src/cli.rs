//! Subcommands and exit codes.
//!
//! ```text
//! senvakara-agent run [--config PATH] [--hub-config PATH]     serve (Linux)
//! senvakara-agent query [--socket PATH]         relay stdin/stdout (Linux)
//! senvakara-agent check-config [--config PATH] [--hub-config PATH]
//! senvakara-agent version                       print the versions
//! senvakara-agent docker-gate [--docker PATH]   one gate connection (Linux)
//! ```
//!
//! `--hub-config` names the hub file of the `monitoring.hub` module
//! (`crate::config`); without it the agent reads only `--config`.
//!
//! Exit codes: 0 done, 1 failed (the message says why), 2 wrong use or not
//! Linux, 3 `query` could not connect.

use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use senvakara_monitor_core::protocol::{Role, SUPPORTED};

use crate::config::{Config, DEFAULT_CONFIG_PATH, DEFAULT_SOCKET_PATH};

const USAGE: &str = "usage: senvakara-agent <run|query|check-config|version|docker-gate> \
                     [--config PATH] [--hub-config PATH] [--socket PATH] [--docker PATH]";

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
        Some("check-config") => match config_paths(&rest) {
            Ok((path, hub)) => check_config(&path, hub.as_deref()),
            Err(problem) => usage(&problem),
        },
        Some("run") => match config_paths(&rest) {
            Ok((path, hub)) => run(&path, hub.as_deref()),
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

/// `--config PATH` and `--hub-config PATH`, each at most once and in any
/// order; nothing else may be there.
fn config_paths(args: &[OsString]) -> Result<(PathBuf, Option<PathBuf>), String> {
    let wrong = || "this command takes only --config PATH and --hub-config PATH".to_string();
    let (mut config, mut hub) = (None, None);
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let slot = match flag.to_str() {
            Some("--config") => &mut config,
            Some("--hub-config") => &mut hub,
            _ => return Err(wrong()),
        };
        let value = rest.next().ok_or_else(wrong)?;
        if slot.replace(PathBuf::from(value)).is_some() {
            return Err(wrong());
        }
    }
    let config = config.unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG_PATH));
    Ok((config, hub))
}

fn check_config(path: &Path, hub: Option<&Path>) -> ExitCode {
    match Config::load_with_hub(path, hub) {
        Ok(config) => {
            let roles: Vec<&str> = config.roles.iter().map(|role| role.name()).collect();
            println!("configuration OK: {}", path.display());
            if let Some(hub) = hub {
                println!("  hub file: {}", hub.display());
            }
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
            if config.roles.iter().any(|role| *role != Role::Collector) {
                let intake = SocketAddr::new(config.hub.intake_bind, config.hub.intake_port);
                println!("  intake on {intake}");
            }
            println!("  docker gate {}", config.docker_gate.display());
            println!("  write secret: hash set");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("configuration refused: {error}");
            ExitCode::from(1)
        }
    }
}

fn run(path: &Path, hub: Option<&Path>) -> ExitCode {
    let config = match Config::load_with_hub(path, hub) {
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
    fn run_and_check_config_take_a_config_and_a_hub_file_in_any_order() {
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(
            config_paths(&args(&[])),
            Ok((PathBuf::from(DEFAULT_CONFIG_PATH), None))
        );
        let both = (PathBuf::from("/a.json"), Some(PathBuf::from("/h.json")));
        assert_eq!(
            config_paths(&args(&["--hub-config", "/h.json", "--config", "/a.json"])),
            Ok(both)
        );
        assert!(config_paths(&args(&["--hub-config"])).is_err());
        assert!(config_paths(&args(&["--config", "/a", "--config", "/b"])).is_err());
        assert!(config_paths(&args(&["--socket", "/s"])).is_err());
    }

    #[test]
    fn unknown_or_missing_commands_are_a_usage_error() {
        let code = |list: &[&str]| main(list.iter().map(OsString::from));
        assert_eq!(code(&["agent"]), ExitCode::from(2));
        assert_eq!(code(&["agent", "serve"]), ExitCode::from(2));
        assert_eq!(code(&["agent", "version"]), ExitCode::SUCCESS);
    }
}
