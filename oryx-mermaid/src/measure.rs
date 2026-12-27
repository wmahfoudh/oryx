//! The one question the crate asks its host: how large a text is.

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

/// The host's fonts. The crate holds no font: a layout asks the size of
/// each text it places, in the units of the drawing, where the text of
/// a diagram is 14 units high.
pub trait Measure {
    /// The extent of `text` on one line at `size`. The text has no line
    /// break and can be empty.
    fn text(&self, text: &str, size: f32, bold: bool, italic: bool) -> Extent;
}
