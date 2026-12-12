//! Splitting a script's output at its `@@NAME` lines.

/// One section: the text after its name on the marker line, and the lines
/// up to the next section.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Section<'a> {
    pub arg: &'a str,
    pub lines: Vec<&'a str>,
}

/// The sections of `text` whose names are in `names`. A marker with
/// another name (an inner marker such as `@@EXIT`) stays a line of the
/// section it is in. A name seen twice keeps its first section, so a
/// later line cannot replace what came first.
pub(super) fn split<'a>(text: &'a str, names: &[&'a str]) -> Vec<(&'a str, Section<'a>)> {
    let mut out: Vec<(&str, Section)> = Vec::new();
    let mut current: Option<usize> = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("@@") {
            let (name, arg) = rest.split_once(' ').unwrap_or((rest, ""));
            if let Some(known) = names.iter().find(|known| **known == name) {
                if out.iter().any(|(seen, _)| seen == known) {
                    current = None;
                    continue;
                }
                out.push((
                    known,
                    Section {
                        arg: arg.trim(),
                        lines: Vec::new(),
                    },
                ));
                current = Some(out.len() - 1);
                continue;
            }
        }
        if let Some(index) = current {
            out[index].1.lines.push(line);
        }
    }
    out
}

/// The section called `name`, if it was printed.
pub(super) fn find<'s, 'a>(
    sections: &'s [(&'a str, Section<'a>)],
    name: &str,
) -> Option<&'s Section<'a>> {
    sections
        .iter()
        .find(|(seen, _)| *seen == name)
        .map(|(_, section)| section)
}

/// The argument of an inner marker line such as `@@EXIT 1`.
pub(super) fn marker<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let rest = line.strip_prefix("@@")?.strip_prefix(name)?;
    if rest.is_empty() {
        Some("")
    } else {
        rest.strip_prefix(' ').map(str::trim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_keep_their_lines_and_inner_markers() {
        let text = "noise\n@@A 1\nx\n@@EXIT 0\n@@B\r\ny\n@@A again\nz\n";
        let sections = split(text, &["A", "B"]);
        assert_eq!(sections.len(), 2);
        let a = find(&sections, "A").unwrap();
        assert_eq!((a.arg, a.lines.clone()), ("1", vec!["x", "@@EXIT 0"]));
        assert_eq!(find(&sections, "B").unwrap().lines, ["y"]);
        assert_eq!(marker("@@EXIT 0", "EXIT"), Some("0"));
        assert_eq!(marker("@@EXITED", "EXIT"), None);
        assert_eq!(marker("@@ABSENT", "ABSENT"), Some(""));
    }
}
