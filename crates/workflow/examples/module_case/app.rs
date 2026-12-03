//! The fixed launcher scripts, read out of the app's sources so the runner
//! starts scripts with the same text the app sends.

use std::path::Path;

use crate::write;

/// Copies the fixed launcher scripts out of the app's sources, so the runner
/// starts scripts with the same text the app sends (ADR-030, ADR-031,
/// ADR-033). They are private constants of `crates/app`, read here as text.
pub(crate) fn write_app_scripts(dir: &Path) -> Result<(), String> {
    let wfrun = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/src/wfrun");
    // rustc reads a CRLF checkout (Windows) as LF, so the app sends LF text.
    let read = |file: &str| {
        std::fs::read_to_string(wfrun.join(file))
            .map(|text| text.replace("\r\n", "\n"))
            .map_err(|e| format!("read crates/app/src/wfrun/{file}: {e}"))
    };
    let remote = read("remote.rs")?;
    let script = read("remote/script.rs")?;
    let secrets = read("secrets.rs")?;
    let guard = read("guard.rs")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for (file, text, name) in [
        ("launcher.sh", &script, "LAUNCHER"),
        ("kill-group.sh", &script, "KILL_GROUP"),
        ("launcher-secrets.sh", &secrets, "LAUNCHER_WITH_SECRETS"),
        ("guard-arm.sh", &guard, "ARM"),
        ("guard-disarm.sh", &guard, "DISARM"),
        ("guard-undo.sh", &guard, "UNDO"),
    ] {
        write(&dir.join(file), &raw_const(text, name)?)?;
    }
    let sudo = string_array(&remote, "SUDO")?;
    write(&dir.join("sudo.argv"), &format!("{}\n", sudo.join("\n")))
}

/// The text of `const NAME: &str = r#"..."#;` in a Rust source file.
fn raw_const(source: &str, name: &str) -> Result<String, String> {
    let start = format!("const {name}: &str = r#\"");
    let from = source
        .find(&start)
        .ok_or(format!("the app no longer defines {name} as a raw string"))?
        + start.len();
    let len = source[from..]
        .find("\"#;")
        .ok_or(format!("{name} has no end"))?;
    Ok(source[from..from + len].to_string())
}

/// The items of `const NAME: [&str; N] = ["a", "b"];`.
fn string_array(source: &str, name: &str) -> Result<Vec<String>, String> {
    let start = format!("const {name}: [&str; ");
    let from = source
        .find(&start)
        .ok_or(format!("the app no longer defines {name}"))?;
    let rest = &source[from..];
    let open = rest.find("= [").ok_or(format!("{name} has no items"))? + 3;
    let close = rest[open..]
        .find("];")
        .ok_or(format!("{name} has no end"))?
        + open;
    rest[open..close]
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .map(str::to_string)
                .ok_or(format!("{name} holds something other than plain strings"))
        })
        .collect()
}
