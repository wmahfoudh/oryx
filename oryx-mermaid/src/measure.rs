//! What the crate asks its host: how large a text is, and how the
//! pieces of a line are set.

use std::ops::Range;

/// The size of one line of text in one style.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Extent {
    pub width: f32,
    /// How far the text rises above its baseline.
    pub ascent: f32,
    /// How far the text goes below its baseline.
    pub descent: f32,
}

impl Extent {
    /// The extent with each number a layout can use: a number that is
    /// not finite, or is negative, becomes zero.
    pub(crate) fn clean(self) -> Extent {
        fn real(v: f32) -> f32 {
            if v.is_finite() && v > 0.0 {
                v
            } else {
                0.0
            }
        }
        Extent {
            width: real(self.width),
            ascent: real(self.ascent),
            descent: real(self.descent),
        }
    }
}

/// The weight of a text and the one of a bold text, in the numbers of
/// a font file. A layout asks for a weight between the two for the name
/// of a box. A host whose font has no such face takes its nearest one.
pub const REGULAR: u16 = 400;
pub const BOLD: u16 = 700;

/// One piece of a line of text: a text in one style.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Piece<'a> {
    pub text: &'a str,
    pub weight: u16,
    pub italic: bool,
}

/// A part of a piece as it is on its line: which piece, the bytes of
/// the piece's text, its left edge from the left end of the line, and
/// its width.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub piece: usize,
    pub bytes: Range<usize>,
    pub x: f32,
    pub width: f32,
    /// A number of the host's for how it set the part, such as its
    /// direction and its font. The crate gives it back in the label of
    /// the part ([`Label::tag`](crate::Label::tag)), so that a host
    /// draws the part as it measured it. Zero for a host that needs
    /// none.
    pub tag: u32,
}

/// A line of pieces as a host sets it: its extent, and its parts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    pub extent: Extent,
    pub parts: Vec<Part>,
}

/// The host's fonts. The crate holds no font: a layout asks the size of
/// each text it places, in the units of the drawing, where the text of
/// a diagram is 14 units high.
pub trait Measure {
    /// The extent of `text` on one line at `size`. The text has no line
    /// break and can be empty.
    fn text(&self, text: &str, size: f32, weight: u16, italic: bool) -> Extent;

    /// Whether a text reads from right to left. A label that is cut into
    /// lines has one direction, the one of its whole text: a line of it
    /// can start with a number or with a word of another script.
    ///
    /// A host whose texts all read from left to right keeps this answer.
    fn reads_left(&self, _text: &str) -> bool {
        false
    }

    /// The pieces of one line at `size`, set as the host's shaper sets
    /// them. `left` is what `reads_left` answered for the whole text. The
    /// order of a line is the shaper's: a line read from right to left
    /// has its first piece at its right end, and a piece that holds both
    /// directions is in several parts. Each byte of each piece is in one
    /// part, and a part starts and ends between two characters: the crate
    /// takes any other answer as none, and sets the line as
    /// [`left_to_right`] does. A part with no byte is left out.
    ///
    /// The ascent and the descent of the line are those of the extent.
    /// The line is as wide as its extent says, or as far as its parts
    /// reach when that is further.
    ///
    /// A host whose texts all read from left to right keeps this
    /// answer: the pieces one after the other, each as `text` measures
    /// it.
    fn line(&self, pieces: &[Piece<'_>], size: f32, _left: bool) -> Row {
        left_to_right(self, pieces, size)
    }
}

/// The pieces of a line from left to right, each whole and as wide as
/// `Measure::text` answers. A host calls it from its own `line` for a
/// line that its shaper would set the same way.
pub fn left_to_right<M: Measure + ?Sized>(measure: &M, pieces: &[Piece<'_>], size: f32) -> Row {
    let mut row = Row::default();
    for (index, piece) in pieces.iter().enumerate() {
        let extent = measure
            .text(piece.text, size, piece.weight, piece.italic)
            .clean();
        if !piece.text.is_empty() {
            row.parts.push(Part {
                piece: index,
                bytes: 0..piece.text.len(),
                x: row.extent.width,
                width: extent.width,
                tag: 0,
            });
        }
        row.extent.width += extent.width;
        row.extent.ascent = row.extent.ascent.max(extent.ascent);
        row.extent.descent = row.extent.descent.max(extent.descent);
    }
    row
}

impl Row {
    /// The row when a layout can place it: each place a number, each
    /// width a size, and each byte of each piece in one part that
    /// starts and ends between two characters. None for any other
    /// answer of a host. A part with no byte is left out: a host can
    /// answer one for an empty piece. The row is as wide as its parts
    /// reach at least: a host can leave the width of its extent at
    /// zero.
    pub(crate) fn placed(mut self, pieces: &[Piece<'_>]) -> Option<Row> {
        self.extent = self.extent.clean();
        self.parts.retain(|part| part.bytes.start != part.bytes.end);
        // The bytes of each piece that the parts hold, in their order.
        let mut held: Vec<Vec<&Range<usize>>> = vec![Vec::new(); pieces.len()];
        let mut reach = 0.0f32;
        for part in &self.parts {
            let text = pieces.get(part.piece)?.text;
            let whole = part.bytes.start < part.bytes.end
                && text.is_char_boundary(part.bytes.start)
                && part.bytes.end <= text.len()
                && text.is_char_boundary(part.bytes.end);
            // A shaper can set a part a hair left of the line's start:
            // a place is any number, and a width is none under zero.
            let sized = part.x.is_finite() && part.width.is_finite() && part.width >= 0.0;
            if !whole || !sized {
                return None;
            }
            reach = reach.max(part.x + part.width);
            held[part.piece].push(&part.bytes);
        }
        if !reach.is_finite() {
            return None;
        }
        for (piece, ranges) in pieces.iter().zip(&mut held) {
            ranges.sort_by_key(|range| range.start);
            let mut at = 0;
            for range in ranges.iter() {
                if range.start != at {
                    return None;
                }
                at = range.end;
            }
            if at != piece.text.len() {
                return None;
            }
        }
        self.extent.width = self.extent.width.max(reach);
        Some(self)
    }
}
