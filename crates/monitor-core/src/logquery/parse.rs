//! Parser of the filter language, with columns for its errors.

use super::{
    Filter, Label, LevelSet, Pattern, Query, Term, MAX_PATTERNS, MAX_QUERY_BYTES, MAX_TERMS,
};
use crate::logline::Level;

/// A parse error and the column (1-based, in characters) to point at.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind} at column {column}")]
pub struct QueryError {
    pub column: usize,
    pub kind: QueryErrorKind,
}

/// What is wrong with a query or a term.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueryErrorKind {
    #[error("the query is longer than {max} bytes")]
    TooLong { max: usize },
    #[error("the query has more than {max} terms")]
    TooManyTerms { max: usize },
    #[error("the query has more than {max} regular expressions")]
    TooManyPatterns { max: usize },
    #[error("`-` must be followed by what to leave out")]
    DanglingMinus,
    #[error("unknown label `{0}`")]
    UnknownLabel(String),
    #[error("label `{0}` needs a value")]
    MissingValue(String),
    #[error("`{value}` is not a value of `{label}`")]
    BadValue { label: &'static str, value: String },
    #[error("unknown level `{0}`")]
    UnknownLevel(String),
    #[error("`>=` works only with `level`")]
    OrderOnLabel,
    #[error("`>=` takes one level")]
    OrderOnList,
    #[error("a quote is not closed")]
    UnclosedQuote,
    #[error("a regular expression is not closed with `/`")]
    UnclosedPattern,
    #[error("put a space after the closing quote or slash")]
    JoinedTerms,
    #[error("the text to search for is empty")]
    EmptyText,
    #[error("the regular expression is empty")]
    EmptyPattern,
    #[error("the regular expression is longer than {max} bytes")]
    PatternTooLong { max: usize },
    #[error("invalid regular expression: {0}")]
    BadPattern(String),
}

impl QueryErrorKind {
    /// A next step for the user, when there is a useful one.
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            QueryErrorKind::UnknownLabel(_) => Some(
                "Labels are host, app, component, source, unit, identifier, container, \
                 file, stream and level. To search for text with `=`, put it in quotes.",
            ),
            QueryErrorKind::UnknownLevel(_) => {
                Some("Levels are trace, debug, info, warning, error, fatal and unknown.")
            }
            QueryErrorKind::BadValue {
                label: "source", ..
            } => Some("Sources are journald, container and file."),
            QueryErrorKind::BadValue {
                label: "stream", ..
            } => Some("Streams are stdout and stderr."),
            _ => None,
        }
    }
}

/// Parses a query typed in the search box. See the module docs for the
/// language. Fails with the column of the first problem.
pub fn parse(text: &str) -> Result<Query, QueryError> {
    let mut parser = Parser { text, at: 0 };
    if text.len() > MAX_QUERY_BYTES {
        let mut end = MAX_QUERY_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        parser.at = end;
        return Err(parser.error(QueryErrorKind::TooLong {
            max: MAX_QUERY_BYTES,
        }));
    }
    let mut terms = Vec::new();
    let mut patterns = 0;
    loop {
        parser.skip_space();
        if parser.peek().is_none() {
            break;
        }
        let start = parser.at;
        let term = parser.term()?;
        let limit = if matches!(term.filter, Filter::Regex(_)) {
            patterns += 1;
            (patterns > MAX_PATTERNS)
                .then_some(QueryErrorKind::TooManyPatterns { max: MAX_PATTERNS })
        } else {
            None
        };
        let limit = limit.or_else(|| {
            (terms.len() == MAX_TERMS).then_some(QueryErrorKind::TooManyTerms { max: MAX_TERMS })
        });
        if let Some(kind) = limit {
            return Err(parser.error_at(start, kind));
        }
        terms.push(term);
    }
    Ok(Query { terms })
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn skip_space(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }

    fn at_word_end(&self) -> bool {
        self.peek().is_none_or(char::is_whitespace)
    }

    fn error(&self, kind: QueryErrorKind) -> QueryError {
        self.error_at(self.at, kind)
    }

    fn error_at(&self, at: usize, kind: QueryErrorKind) -> QueryError {
        QueryError {
            column: self.text[..at].chars().count() + 1,
            kind,
        }
    }

    fn term(&mut self) -> Result<Term, QueryError> {
        let start = self.at;
        let negated = self.peek() == Some('-');
        if negated {
            self.bump();
            if self.at_word_end() {
                return Err(self.error_at(start, QueryErrorKind::DanglingMinus));
            }
        }
        let filter = match self.peek() {
            Some('"') => {
                let text = self.quoted()?;
                self.end_of_term()?;
                Filter::text(&text).map_err(|kind| self.error_at(start, kind))?
            }
            Some('/') => {
                let source = self.pattern()?;
                self.end_of_term()?;
                Pattern::new(&source)
                    .map(Filter::Regex)
                    .map_err(|kind| self.error_at(start, kind))?
            }
            _ => match self.label_term(negated)? {
                Some(term) => return Ok(term),
                None => Filter::text(self.bare()).map_err(|kind| self.error_at(start, kind))?,
            },
        };
        Ok(Term { negated, filter })
    }

    /// Reads `name op value` when the word starts with a name and an
    /// operator; otherwise rewinds and returns `None`.
    fn label_term(&mut self, minus: bool) -> Result<Option<Term>, QueryError> {
        let name_start = self.at;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        {
            self.bump();
        }
        let name = &self.text[name_start..self.at];
        let rest = &self.text[self.at..];
        let (op, op_len) = if rest.starts_with("!=") {
            ("!=", 2)
        } else if rest.starts_with(">=") {
            (">=", 2)
        } else if rest.starts_with('=') {
            ("=", 1)
        } else {
            ("", 0)
        };
        if name.is_empty() || op.is_empty() {
            self.at = name_start;
            return Ok(None);
        }
        self.at += op_len;
        let value_start = self.at;
        let value = if self.peek() == Some('"') {
            let value = self.quoted()?;
            self.end_of_term()?;
            value
        } else {
            self.bare().to_string()
        };
        if value.is_empty() {
            return Err(self.error_at(value_start, QueryErrorKind::MissingValue(name.into())));
        }
        let negated = minus != (op == "!=");
        if name == "level" {
            let filter = self.level_filter(op, &value, value_start)?;
            return Ok(Some(Term { negated, filter }));
        }
        let Some(label) = Label::from_name(name) else {
            return Err(self.error_at(name_start, QueryErrorKind::UnknownLabel(name.into())));
        };
        if op == ">=" {
            return Err(self.error_at(value_start - 2, QueryErrorKind::OrderOnLabel));
        }
        let filter = Filter::label(label, &value).map_err(|k| self.error_at(value_start, k))?;
        Ok(Some(Term { negated, filter }))
    }

    fn level_filter(&self, op: &str, value: &str, start: usize) -> Result<Filter, QueryError> {
        let mut levels = Vec::new();
        let mut offset = 0;
        for name in value.split(',') {
            let at = start + offset;
            offset += name.len() + 1;
            let level = Level::from_name(name)
                .ok_or_else(|| self.error_at(at, QueryErrorKind::UnknownLevel(name.into())))?;
            levels.push(level);
        }
        match (op, levels.as_slice()) {
            (">=", [level]) => Ok(Filter::MinLevel(*level)),
            (">=", _) => Err(self.error_at(start, QueryErrorKind::OrderOnList)),
            _ => Ok(Filter::Levels(LevelSet::from_levels(levels))),
        }
    }

    fn end_of_term(&self) -> Result<(), QueryError> {
        if self.at_word_end() {
            Ok(())
        } else {
            Err(self.error(QueryErrorKind::JoinedTerms))
        }
    }

    /// A run of characters up to the next space.
    fn bare(&mut self) -> &str {
        let start = self.at;
        while !self.at_word_end() {
            self.bump();
        }
        &self.text[start..self.at]
    }

    /// `"..."` with `\"` and `\\` as escapes; another backslash is kept.
    fn quoted(&mut self) -> Result<String, QueryError> {
        let start = self.at;
        self.bump();
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err(self.error_at(start, QueryErrorKind::UnclosedQuote)),
                Some('"') => return Ok(out),
                Some('\\') => match self.peek() {
                    Some(c @ ('"' | '\\')) => {
                        self.bump();
                        out.push(c);
                    }
                    _ => out.push('\\'),
                },
                Some(c) => out.push(c),
            }
        }
    }

    /// `/.../` with `\/` as an escaped slash; other escapes are kept whole
    /// for the regex.
    fn pattern(&mut self) -> Result<String, QueryError> {
        let start = self.at;
        self.bump();
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err(self.error_at(start, QueryErrorKind::UnclosedPattern)),
                Some('/') => return Ok(out),
                Some('\\') => match self.bump() {
                    Some('/') => out.push('/'),
                    Some(c) => {
                        out.push('\\');
                        out.push(c);
                    }
                    None => return Err(self.error_at(start, QueryErrorKind::UnclosedPattern)),
                },
                Some(c) => out.push(c),
            }
        }
    }
}
