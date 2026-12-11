//! Normalisation of the parts that feed the grouping hash, so that what
//! changes between two occurrences of one error does not split its issue.

use crate::envelope::Frame;

/// Bytes of a normalised value or message line.
const MAX_LINE: usize = 512;

/// The file part of a frame: the base name of `filename`, else of
/// `abs_path`, lower-cased, without query or fragment, with runs of eight
/// or more hex digits (bundler content hashes such as `main.3f2a9c1b.js`)
/// replaced by `<hex>`. The base name only, because the same code runs
/// from different directories on different hosts and deployments
/// (`C:\Users\...` on one machine, `/srv/app/...` on another).
pub(super) fn file(frame: &Frame) -> Option<String> {
    let path = frame.filename.as_deref().or(frame.abs_path.as_deref())?;
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let base = path.rsplit(['/', '\\']).next().unwrap_or_default();
    (!base.is_empty()).then(|| hex_runs(&base.to_ascii_lowercase()))
}

/// The function name with PHP closure locations removed:
/// `Foo::{closure:/path/routes/web.php:10}` becomes `Foo::{closure}`, so a
/// line number inside the name does not split the issue.
pub(super) fn function(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(start) = rest.find("{closure:") {
        out.push_str(rest.get(..start).unwrap_or_default());
        out.push_str("{closure}");
        let after = rest.get(start..).unwrap_or_default();
        rest = match after.find('}') {
            Some(end) => after.get(end + 1..).unwrap_or_default(),
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// A frame's part of the hash: module or file, function, and source line;
/// line and column numbers are left out because they move with every edit
/// above the error. `None` when the frame names none of these.
pub(super) fn frame(frame: &Frame) -> Option<String> {
    let place = frame.module.clone().or_else(|| file(frame));
    let function = frame.function.as_deref().map(function);
    let line = frame
        .context_line
        .as_deref()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    if place.is_none() && function.is_none() && line.is_none() {
        return None;
    }
    Some(format!(
        "{}|{}|{}",
        place.unwrap_or_default(),
        function.unwrap_or_default(),
        line.unwrap_or_default()
    ))
}

/// The first line of `text`, trimmed and capped, with numbers replaced by
/// `<n>` and long hex or UUID tokens by `<id>`, so that ids, counts and
/// times in a message do not make every occurrence a new issue.
pub(super) fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let mut out = String::with_capacity(line.len());
    let mut word = String::new();
    for c in line.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
            word.push(c);
        } else {
            push_word(&mut out, &word);
            word.clear();
            out.push(c);
        }
        if out.len() > MAX_LINE {
            break;
        }
    }
    push_word(&mut out, &word);
    let mut end = MAX_LINE.min(out.len());
    while !out.is_char_boundary(end) {
        end -= 1;
    }
    out.truncate(end);
    out
}

fn push_word(out: &mut String, word: &str) {
    let has_digit = word.bytes().any(|b| b.is_ascii_digit());
    let numeric = word
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-');
    let hex = word.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    if has_digit && numeric {
        out.push_str("<n>");
    } else if has_digit && hex && word.len() >= 8 {
        out.push_str("<id>");
    } else {
        out.push_str(word);
    }
}

/// Replaces runs of eight or more hex digits that hold a digit.
fn hex_runs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |out: &mut String, run: &mut String| {
        if run.len() >= 8 && run.bytes().any(|b| b.is_ascii_digit()) {
            out.push_str("<hex>");
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in text.chars() {
        if c.is_ascii_hexdigit() {
            run.push(c);
        } else {
            flush(&mut out, &mut run);
            out.push(c);
        }
    }
    flush(&mut out, &mut run);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn located(filename: &str) -> Frame {
        Frame {
            filename: Some(filename.to_owned()),
            abs_path: None,
            module: None,
            function: None,
            lineno: None,
            colno: None,
            in_app: None,
            context_line: None,
            pre_context: Vec::new(),
            post_context: Vec::new(),
            vars: None,
            original: None,
        }
    }

    #[test]
    fn file_names_lose_directories_case_queries_and_content_hashes() {
        assert_eq!(
            file(&located("C:\\App\\Src\\Main.PHP")).as_deref(),
            Some("main.php")
        );
        assert_eq!(
            file(&located("/srv/app/src/main.php")).as_deref(),
            Some("main.php")
        );
        assert_eq!(
            file(&located("app:///static/main.3f2a9c1b.js?v=2")).as_deref(),
            Some("main.<hex>.js")
        );
        assert_eq!(file(&located("/")), None);
    }

    #[test]
    fn closure_locations_are_removed_from_function_names() {
        assert_eq!(
            function("Illuminate\\Routing\\RouteFileRegistrar::{closure:C:\\x\\web.php:10}"),
            "Illuminate\\Routing\\RouteFileRegistrar::{closure}"
        );
        assert_eq!(function("lambda$main$1"), "lambda$main$1");
    }

    #[test]
    fn numbers_and_ids_in_a_message_are_replaced() {
        assert_eq!(
            first_line("user 4211 not found after 3.5 s (req 9f86d081-884c-7d65)\nmore"),
            "user <n> not found after <n> s (req <id>)"
        );
        assert_eq!(first_line("deadbeef cafe"), "deadbeef cafe");
    }
}
