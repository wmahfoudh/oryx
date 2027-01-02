//! What the crate answers in place of a drawing.

use std::fmt;

/// Why a source gave no drawing.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The source holds no diagram: it is empty, or comments alone.
    Empty,
    /// The first word of the source names no type of diagram. The word
    /// is cut at 40 characters.
    UnknownType(String),
    /// The type is one of Mermaid's and the crate does not draw it. The
    /// name is the type's, in plain words.
    NotDrawn(&'static str),
    /// A line of the source could not be read. `line` counts from 1 in
    /// the source as it was given, its front matter included. The
    /// message is one short line: it holds 120 characters at most.
    Syntax {
        kind: SyntaxKind,
        message: String,
        line: usize,
    },
    /// The diagram passes a limit of [`Limits`](crate::Limits).
    Limit(Limit),
}

/// The kind of a fault of the source, for a host that words its own
/// message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxKind {
    /// The opening word of the diagram is missing or misspelled.
    MissingHeader,
    /// A line is no statement of the diagram's grammar.
    UnknownStatement,
    /// A number could not be read, or is not one a diagram can draw.
    InvalidNumber,
    /// A bracket, a brace, a quote or a block is left open.
    Unclosed,
    /// A statement lacks a part, or a part has the wrong shape.
    Malformed,
}

/// The limit a diagram passed. `most` is the value of the limit, so
/// that a host can say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// The source has `bytes` bytes, more than `Limits::source`.
    Source { bytes: usize, most: usize },
    /// The diagram has `count` nodes, more than `Limits::nodes`. `name`
    /// is the plain word for a node of this type of diagram, in the
    /// plural: "entries" for a pie.
    Nodes {
        name: &'static str,
        count: usize,
        most: usize,
    },
    /// The graph has `count` lines, more than `Limits::lines`.
    Lines { count: usize, most: usize },
    /// The groups of the graph are `depth` deep, more than
    /// `Limits::depth`.
    Depth { depth: usize, most: usize },
    /// The drawing has more shapes than `Limits::shapes`. They are not
    /// counted: the drawing stops at the limit.
    Shapes { most: usize },
    /// A number of the drawing is not finite, or the drawing is larger
    /// than a host can place.
    Size,
}

/// The most characters of a message. A message can quote the source,
/// and a host shows it on one line under the diagram's source.
const MESSAGE_MOST: usize = 120;

impl Error {
    pub(crate) fn header(line: usize, message: impl Into<String>) -> Error {
        Error::syntax(SyntaxKind::MissingHeader, line, message)
    }

    pub(crate) fn unknown(line: usize, message: impl Into<String>) -> Error {
        Error::syntax(SyntaxKind::UnknownStatement, line, message)
    }

    pub(crate) fn number(line: usize, message: impl Into<String>) -> Error {
        Error::syntax(SyntaxKind::InvalidNumber, line, message)
    }

    pub(crate) fn malformed(line: usize, message: impl Into<String>) -> Error {
        Error::syntax(SyntaxKind::Malformed, line, message)
    }

    pub(crate) fn unclosed(line: usize, message: impl Into<String>) -> Error {
        Error::syntax(SyntaxKind::Unclosed, line, message)
    }

    fn syntax(kind: SyntaxKind, line: usize, message: impl Into<String>) -> Error {
        let mut message = message.into();
        if let Some((cut, _)) = message.char_indices().nth(MESSAGE_MOST - 1) {
            if cut + 1 < message.len() {
                message.truncate(cut);
                message.push('\u{2026}');
            }
        }
        Error::Syntax {
            kind,
            message,
            line,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Empty => write!(f, "empty diagram"),
            Error::UnknownType(word) => write!(f, "unknown diagram type: {word}"),
            Error::NotDrawn(name) => write!(f, "not drawn: {name}"),
            Error::Syntax { message, line, .. } => write!(f, "line {line}: {message}"),
            Error::Limit(Limit::Source { bytes, most }) => write!(
                f,
                "the source has {} bytes, the limit is {}",
                thousands(*bytes),
                thousands(*most)
            ),
            Error::Limit(Limit::Nodes { name, count, most }) => write!(
                f,
                "the diagram has {} {name}, the limit is {}",
                thousands(*count),
                thousands(*most)
            ),
            Error::Limit(Limit::Lines { count, most }) => write!(
                f,
                "the diagram has {} lines, the limit is {}",
                thousands(*count),
                thousands(*most)
            ),
            Error::Limit(Limit::Depth { depth, most }) => write!(
                f,
                "the groups are {} deep, the limit is {}",
                thousands(*depth),
                thousands(*most)
            ),
            Error::Limit(Limit::Shapes { most }) => write!(
                f,
                "the drawing has too many shapes, the limit is {}",
                thousands(*most)
            ),
            Error::Limit(Limit::Size) => write!(f, "the diagram is too large"),
        }
    }
}

impl std::error::Error for Error {}

/// A count with a comma between its thousands: 1,200.
fn thousands(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_says_its_value() {
        let said = |limit| Error::Limit(limit).to_string();
        let nodes = Limit::Nodes {
            name: "entries",
            count: 1_200,
            most: 1_000,
        };
        assert_eq!(
            said(nodes),
            "the diagram has 1,200 entries, the limit is 1,000"
        );
        let source = Limit::Source {
            bytes: 1_234_567,
            most: 262_144,
        };
        assert_eq!(
            said(source),
            "the source has 1,234,567 bytes, the limit is 262,144"
        );
        let lines = Limit::Lines {
            count: 1_001,
            most: 1_000,
        };
        assert_eq!(
            said(lines),
            "the diagram has 1,001 lines, the limit is 1,000"
        );
        let depth = Limit::Depth {
            depth: 101,
            most: 100,
        };
        assert_eq!(said(depth), "the groups are 101 deep, the limit is 100");
        assert_eq!(
            said(Limit::Shapes { most: 999 }),
            "the drawing has too many shapes, the limit is 999"
        );
    }

    #[test]
    fn a_message_is_one_short_line() {
        let message = |text: String| match Error::malformed(1, text) {
            Error::Syntax { message, .. } => message,
            other => panic!("{other:?}"),
        };
        // A message that quotes 7,000 characters of the source is cut,
        // on a character, and says so with an ellipsis.
        let long = message(format!("expected a label: '{}'", "\u{6f22}".repeat(7_000)));
        assert_eq!(long.chars().count(), MESSAGE_MOST);
        assert!(long.starts_with("expected a label: '\u{6f22}") && long.ends_with('\u{2026}'));
        // One of 120 characters, and a shorter one, are whole.
        let whole = "a".repeat(MESSAGE_MOST);
        assert_eq!(message(whole.clone()), whole);
        assert_eq!(message("empty label".to_string()), "empty label");
    }
}
