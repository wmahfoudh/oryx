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
    /// the source as it was given, its front matter included.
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

/// The limit a diagram passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// The source is longer than `Limits::source`.
    Source,
    /// The diagram has more nodes than `Limits::nodes`: the slices of a
    /// pie.
    Nodes,
    /// The drawing has more shapes than `Limits::shapes`.
    Shapes,
    /// A number of the drawing is not finite, or the drawing is larger
    /// than a host can place.
    Size,
}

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

    fn syntax(kind: SyntaxKind, line: usize, message: impl Into<String>) -> Error {
        Error::Syntax {
            kind,
            message: message.into(),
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
            Error::Limit(Limit::Source) => write!(f, "the source is too long"),
            Error::Limit(Limit::Nodes) => write!(f, "the diagram has too many nodes"),
            Error::Limit(Limit::Shapes) => write!(f, "the diagram has too many shapes"),
            Error::Limit(Limit::Size) => write!(f, "the diagram is too large"),
        }
    }
}

impl std::error::Error for Error {}
