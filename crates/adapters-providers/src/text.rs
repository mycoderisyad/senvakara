//! Text that came from a server, made safe to show: one line, no control
//! or invisible direction-changing characters, a bounded length.

/// Longest message or name kept from a response, in characters.
const TEXT_MAX: usize = 200;

/// `text` as one line of at most 200 characters: control and invisible
/// direction-changing characters dropped, runs of whitespace made one space.
pub(crate) fn one_line(text: &str) -> String {
    clean(text, TEXT_MAX)
}

/// Like [`one_line`] with another length limit, for log messages.
pub(crate) fn clean(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let words = text
        .split(|c: char| c.is_whitespace() || c.is_control() || is_invisible(c))
        .filter(|word| !word.is_empty());
    for word in words {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if max_chars > 0 && out.chars().count() > max_chars {
        out = out.chars().take(max_chars - 1).collect();
        out.push('…');
    }
    out
}

/// Zero-width and bidirectional formatting characters, which could make a
/// message read differently from what it holds.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_text_becomes_one_short_clean_line() {
        assert_eq!(one_line("  two\n\tlines\u{202e}x "), "two lines x");
        let long = one_line(&"a".repeat(500));
        assert_eq!(long.chars().count(), 200);
        assert!(long.ends_with('…'));
        assert_eq!(clean("abc", 0), "abc");
    }
}
