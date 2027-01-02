//! The bounds a host sets on the work of one diagram.

/// What a diagram may cost. A source that passes one of them gives
/// [`Error::Limit`](crate::Error::Limit) and no drawing, so that a
/// diagram is bounded work wherever the host calls the crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// The bytes of the source.
    pub source: usize,
    /// The nodes of the diagram: the slices of a pie, the boxes of a
    /// flowchart.
    pub nodes: usize,
    /// The lines of a graph. A source can ask for many in a few
    /// characters: `a & b --> c & d` has four.
    pub lines: usize,
    /// How deep the groups of a graph are, one in another.
    pub depth: usize,
    /// The shapes of the drawing.
    pub shapes: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            source: 256 * 1024,
            nodes: 1_000,
            lines: 500,
            depth: 100,
            shapes: 20_000,
        }
    }
}
