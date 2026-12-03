//! Settings whose value runs as a command (ADR-040, amended 2026-12-04). A
//! value from an imported file that a script hands to `bash -c`, `sh -c`,
//! `eval` or `source` is code from that file, so it waits for review like an
//! imported script. The manifest says so with `executes = true`, and the
//! catalog refuses a bundled script that runs a setting not flagged.

use super::{Manifest, ParamKind};
use std::collections::BTreeMap;

/// Lowercase names of the `SV_*` values `text` runs as code: the argument
/// after a `-c` of `bash` or `sh`, anything after `eval`, and the file of
/// `source` or `.`. Comment lines are skipped.
pub fn executed_params(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        for (i, word) in words.iter().enumerate() {
            let shell = words[..i].iter().any(|w| is_shell(w));
            let runs: &[&str] = match *word {
                "eval" => &words[i + 1..],
                "source" | "." => &words[i + 1..(i + 2).min(words.len())],
                w if shell && is_c_flag(w) => &words[i + 1..(i + 2).min(words.len())],
                _ => &[],
            };
            for name in runs.iter().flat_map(|w| sv_names(w)) {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// `bash`, `sh`, `/bin/bash`, `(bash`: a shell that takes `-c`.
fn is_shell(word: &str) -> bool {
    let word = word.trim_start_matches(['(', '{', '!']);
    let name = word.rsplit('/').next().unwrap_or(word);
    matches!(name, "bash" | "sh" | "dash" | "zsh")
}

/// `-c`, `-ec`, `-euc`: a short option group that ends in `c`.
fn is_c_flag(word: &str) -> bool {
    word.strip_prefix('-').is_some_and(|rest| {
        !rest.is_empty() && rest.ends_with('c') && rest.chars().all(|c| c.is_ascii_alphabetic())
    })
}

/// The lowercase names after `$SV_` or `${SV_` in one word.
fn sv_names(word: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = word;
    while let Some(at) = rest.find("SV_") {
        let before = &rest[..at];
        let after = &rest[at + 3..];
        let name: String = after
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
            .collect();
        if (before.ends_with('$') || before.ends_with("${")) && !name.is_empty() {
            out.push(name.to_ascii_lowercase());
        }
        rest = &after[name.len()..];
    }
    out
}

/// `executes` only on a text setting, and every setting a bundled script
/// runs as code carries it.
pub(super) fn check(m: &Manifest, files: &BTreeMap<String, String>) -> Result<(), String> {
    for p in m.params.iter().filter(|p| p.executes) {
        if !matches!(p.kind, ParamKind::Text | ParamKind::Multiline) {
            return Err(format!(
                "module {}: executes is only for text and multiline settings, not `{}`",
                m.id, p.name
            ));
        }
    }
    for (file, text) in files.iter().filter(|(f, _)| f.ends_with(".sh")) {
        for name in executed_params(text) {
            let flagged = m.params.iter().find(|p| p.name == name).map(|p| p.executes);
            if flagged == Some(false) {
                return Err(format!(
                    "module {}: {file} runs the setting `{name}` as a command, so it needs executes = true",
                    m.id
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_handed_to_a_shell_or_eval_are_found() {
        let text = r#"# bash -c "$SV_IN_COMMENT"
(cd "$work" && bash -euo pipefail -c "$SV_COMMAND")
sh -c "${SV_HOOK:-true}"
eval "$SV_EXTRA"
. "$SV_RC_FILE"
echo "$SV_NAME" | bash -s
printf '%s' "$SV_NOTE" >"$file"
systemctl restart "$SV_UNIT"
"#;
        assert_eq!(
            executed_params(text),
            ["command", "hook", "extra", "rc_file"]
        );
        assert!(executed_params("bash -c 'echo $HOME'").is_empty());
        assert!(executed_params("grep -c \"$SV_NAME\" file").is_empty());
    }
}
