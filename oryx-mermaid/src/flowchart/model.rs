//! What the statements of a flowchart say.

use crate::ends::Head;
use crate::graph::Dir;
use crate::shapes::Shape;
use crate::style::Style;

/// A flowchart as its statements give it: the boxes by their names, each
/// with the names of its classes. A name can be the one of a box and of a
/// group, since a line can name a group that opens after it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Draft {
    pub dir: Dir,
    /// The boxes in the order of their first mention.
    pub boxes: Vec<DraftBox>,
    pub lines: Vec<DraftLine>,
    /// The groups in the order they close.
    pub groups: Vec<DraftGroup>,
    /// The words on the lines. Several lines can have the same ones:
    /// `a & b -- words --> c`.
    pub words: Vec<String>,
    /// The classes, each with its style. One that nothing defines has an
    /// empty style.
    pub classes: Vec<(String, Style)>,
    /// The style and the curve of `linkStyle default`.
    pub default_style: Style,
    pub default_curve: Option<Curve>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DraftBox {
    pub name: String,
    /// Its text when it is not its name. A markdown text is between
    /// backticks.
    pub label: Option<String>,
    pub shape: Option<Shape>,
    /// The places of its classes in [`Draft::classes`].
    pub classes: Vec<usize>,
    pub style: Style,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DraftLine {
    /// The name the author gave it: `a name@--> b`.
    pub name: Option<String>,
    /// The boxes it joins, by their places in [`Draft::boxes`].
    pub from: usize,
    pub to: usize,
    pub stroke: Stroke,
    /// Its heads, where it starts and where it ends.
    pub heads: (Head, Head),
    /// How many ranks it spans at least.
    pub length: usize,
    /// The place of its words in [`Draft::words`].
    pub words: Option<usize>,
    pub classes: Vec<usize>,
    pub style: Style,
    pub curve: Option<Curve>,
    /// Whether the author asked for a line that moves.
    pub moves: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DraftGroup {
    pub name: String,
    pub title: String,
    pub dir: Option<Dir>,
    /// The names of the boxes and of the groups it has. A name is in the
    /// first group that closes with it.
    pub members: Vec<String>,
    pub classes: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stroke {
    Normal,
    Thick,
    Dotted,
    /// A line that takes its room and is not drawn.
    Invisible,
}

/// How a line goes from point to point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Curve {
    /// At right angles, with round corners.
    Rounded,
    /// At right angles, with sharp corners.
    Step,
    /// Straight from point to point.
    Straight,
    Curved,
}

impl Curve {
    /// The curve that a name of Mermaid asks for. Its curves of d3 are
    /// one curve here.
    pub(crate) fn named(name: &str) -> Option<Curve> {
        Some(match name {
            "rounded" => Curve::Rounded,
            "step" | "stepAfter" | "stepBefore" => Curve::Step,
            "linear" => Curve::Straight,
            "basis" | "bumpX" | "bumpY" | "cardinal" | "catmullRom" | "monotoneX" | "monotoneY"
            | "natural" => Curve::Curved,
            _ => return None,
        })
    }
}
