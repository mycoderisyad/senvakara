//! Caps on text that came from the network: issue titles, event messages,
//! stack frames, URLs, incident causes, map names. Such text is data: it
//! is cut to a length the screens can hold, stripped of control
//! characters, and never read as markup, a path or a link to open.

/// Bytes of a title, culprit, name or cause.
pub(crate) const SHORT: usize = 512;
/// Bytes of a URL, a file name, a frame's field or a context line.
pub(crate) const FIELD: usize = 1024;
/// Bytes of a message or an exception value.
pub(crate) const LONG: usize = 8 * 1024;

/// The longest prefix of `text` of at most `max` bytes that ends on a
/// character boundary.
fn prefix(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `text` on one line: control characters (line breaks included) become
/// spaces, cut to `max` bytes with an ellipsis when it was longer.
pub(crate) fn line(text: &str, max: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cut(&cleaned, max)
}

/// `text` with its line breaks and tabs kept and other control characters
/// dropped, cut to `max` bytes with an ellipsis when it was longer.
pub(crate) fn plain(text: &str, max: usize) -> String {
    let cleaned: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();
    cut(&cleaned, max)
}

fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut out = prefix(text, max.saturating_sub(3)).to_string();
    out.push('…');
    out
}

/// [`line`] in place.
pub(crate) fn tidy(field: &mut String, max: usize) {
    if field.len() > max || field.chars().any(char::is_control) {
        *field = line(field, max);
    }
}

/// [`tidy`] of an optional field.
pub(crate) fn tidy_opt(field: &mut Option<String>, max: usize) {
    if let Some(value) = field {
        tidy(value, max);
    }
}

/// Keeps at most `max` entries of `list`, each [`tidy`].
pub(crate) fn tidy_list(list: &mut Vec<String>, entries: usize, max: usize) {
    list.truncate(entries);
    for value in list {
        tidy(value, max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_the_network_is_cut_on_a_character_and_loses_its_controls() {
        assert_eq!(line("a\u{1b}[31mb\r\nc", 100), "a [31mb  c");
        assert_eq!(plain("a\u{1b}b\r\nc\td", 100), "ab\nc\td");
        let long = "é".repeat(400);
        let cut = line(&long, 101);
        assert!(cut.len() <= 101, "{}", cut.len());
        assert!(cut.ends_with('…'));
        let mut field = "x".repeat(2000);
        tidy(&mut field, FIELD);
        assert!(field.len() <= FIELD);
        let mut list = vec!["a\nb".to_string(); 40];
        tidy_list(&mut list, 16, SHORT);
        assert_eq!(list.len(), 16);
        assert_eq!(list[0], "a b");
    }
}
