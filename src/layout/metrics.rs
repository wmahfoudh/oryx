//! Locked layout metrics. Every value scales with the font size it applies
//! to, so zoom changes the whole rhythm proportionally.

/// Line height as a multiple of font size, in the standard measures.
pub const LINE_HEIGHT: f32 = 1.5;

/// The vertical measures a layout is made with: how high a row of text
/// is, and how far apart two blocks are. The settings give them to the
/// layout (`ViewConfig::measures`). What reads a layout afterwards, the
/// pointer, the caret, the selection, the painter, the line numbers and
/// the PDF export, takes them from it (`LayoutDoc::measures`), so a row
/// has one height wherever it is asked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measures {
    /// The height of a row of text as a multiple of its font size.
    pub line: f32,
    /// The factor of the spaces between two blocks, of the small gaps
    /// and of the pad of a table's row.
    pub gap: f32,
}

impl Measures {
    pub const STANDARD: Measures = Measures {
        line: LINE_HEIGHT,
        gap: 1.0,
    };

    /// The measures of a line spacing, a percent of the standard space.
    /// The percent counts the space between the lines, not the row: a
    /// row is its text and half the percent of it, so 40 gives 1.2
    /// times the size, 100 the standard 1.5 and 200 gives 2. The spaces
    /// between blocks, the small gaps and the pad of a table's row
    /// follow the percent itself.
    pub fn spaced(percent: u32) -> Measures {
        // In `f64`, so that each whole percent gives the `f32` nearest
        // to its value, and 100 the standard to the bit.
        let share = f64::from(percent) / 100.0;
        Measures {
            line: (1.0 + f64::from(LINE_HEIGHT - 1.0) * share) as f32,
            gap: share as f32,
        }
    }

    /// The height of a row of text of `size`.
    pub fn row(&self, size: f32) -> f32 {
        self.line * size
    }

    /// The height of the tallest line of text a layout can hold, a first
    /// level heading's, in the larger of the body and the code sizes
    /// since inline code in a heading is scaled with it. A run on such a
    /// line can be this far above the line's bottom, whatever its own
    /// size.
    pub fn tallest_line(&self, body_size: f32, code_size: f32, zoom: f32) -> f32 {
        self.line * heading_scale(1) * body_size.max(code_size) * zoom
    }

    /// Space above a block, from its own font size. Doubled for h1 and h2.
    pub fn space_above(&self, heading_level: Option<u8>, size: f32) -> f32 {
        let space = match heading_level {
            Some(1) | Some(2) => 1.5 * size,
            _ => 0.75 * size,
        };
        self.gap * space
    }

    /// Space below a block, from its own font size.
    pub fn space_below(&self, size: f32) -> f32 {
        self.gap * (0.35 * size)
    }

    /// The small space under a line that the next one follows closely:
    /// between two list items, under the title of an alert, and under a
    /// row of a formula or of a picture inside a paragraph.
    pub fn small_gap(&self, size: f32) -> f32 {
        self.gap * (0.25 * size)
    }

    /// The space above the text of a table's row, and the same under
    /// it, at `zoom`.
    pub fn cell_pad(&self, zoom: f32) -> f32 {
        self.gap * (6.0 * zoom)
    }
}

/// A layout that no pass began has the standard measures.
impl Default for Measures {
    fn default() -> Measures {
        Measures::STANDARD
    }
}

/// Each side margin as a fraction of viewport width.
pub const MARGIN_RATIO: f32 = 0.08;

/// Top and bottom margin as a multiple of the body font size.
pub const VERTICAL_MARGIN_EM: f32 = 2.0;

/// The room between an edge of a quote's panel and its text, above the
/// first line and under the last, as a multiple of the body font size.
/// It is the panel's own, as the padding of a code panel is: no line
/// spacing moves it.
pub const QUOTE_PAD: f32 = 0.5;

/// Indent step for quote depth and list nesting, in pixels at zoom 1.
pub const INDENT: f32 = 24.0;

/// Corner radius for panels and table outlines, in pixels at zoom 1.
pub const CORNER_RADIUS: f32 = 6.0;

/// The body size an image's pixels are taken to be drawn for. An image
/// carries a size in pixels and nothing else, so it needs a reading size
/// to be a proportion of; at the default it keeps its natural size, and
/// smaller or larger text scales it to match.
pub const REFERENCE_BODY: f32 = 22.0;

/// Inner padding of a code panel. Pagination needs it: a panel continued
/// on the next page starts one padding above its first line.
pub const CODE_PAD: f32 = 12.0;

/// Inner padding of a missing image's placeholder box. Pagination needs
/// it: the box travels whole with the alt text it holds, one padding
/// above and below.
pub const PLACEHOLDER_PAD: f32 = 12.0;

/// Corner radius for inline code pills, in pixels at zoom 1.
pub const PILL_RADIUS: f32 = 4.0;

/// Heading size as a multiple of the body size.
pub fn heading_scale(level: u8) -> f32 {
    match level {
        1 => 2.0,
        2 => 1.6,
        3 => 1.35,
        4 => 1.15,
        5 => 1.0,
        _ => 0.9,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At 100 the spacing is the standard to the bit: a page laid out
    /// with the setting at its install value is the page of before.
    #[test]
    fn a_spacing_of_100_is_the_standard_to_the_bit() {
        let spaced = Measures::spaced(100);
        assert_eq!(spaced.line.to_bits(), Measures::STANDARD.line.to_bits());
        assert_eq!(spaced.gap.to_bits(), Measures::STANDARD.gap.to_bits());
        for size in [8.0, 17.0, 20.0, 22.0, 24.2, 32.0] {
            assert_eq!(
                spaced.row(size).to_bits(),
                Measures::STANDARD.row(size).to_bits(),
                "a row of {size}"
            );
        }
    }

    /// In the standard measures the small gap and the pad of a table's
    /// row are the numbers the engine had, to the bit: a quarter of the
    /// text size, and 6 px at a zoom of 1.
    #[test]
    fn the_small_gap_and_the_cell_pad_are_the_numbers_of_before_at_the_standard() {
        for size in [8.0f32, 17.0, 20.0, 22.0, 24.2, 27.5, 32.0, 44.0] {
            assert_eq!(
                Measures::STANDARD.small_gap(size).to_bits(),
                (0.25 * size).to_bits(),
                "a small gap at {size}"
            );
        }
        for zoom in [0.5f32, 1.0, 1.1, 1.25, 1.5, 2.0, 3.0] {
            assert_eq!(
                Measures::STANDARD.cell_pad(zoom).to_bits(),
                (6.0 * zoom).to_bits(),
                "a cell's pad at a zoom of {zoom}"
            );
        }
    }

    /// Both follow the percent, as the space around a block does.
    #[test]
    fn the_small_gap_and_the_cell_pad_follow_the_percent() {
        assert_eq!(Measures::spaced(200).small_gap(20.0), 10.0);
        assert_eq!(Measures::spaced(40).small_gap(20.0), 2.0);
        assert_eq!(Measures::spaced(200).cell_pad(1.0), 12.0);
        assert_eq!(Measures::spaced(50).cell_pad(2.0), 6.0);
    }

    /// The percent counts the space between the lines: a row keeps its
    /// text, and the half of it that the standard adds follows the
    /// percent.
    #[test]
    fn a_spacing_scales_the_space_and_leaves_the_text_its_height() {
        let cases = [
            (40, 1.2, 0.4),
            (50, 1.25, 0.5),
            (150, 1.75, 1.5),
            (200, 2.0, 2.0),
        ];
        for (percent, line, gap) in cases {
            let spaced = Measures::spaced(percent);
            assert_eq!(spaced.line, line, "{percent}%");
            assert_eq!(spaced.gap, gap, "{percent}%");
        }
        // At the code size of the install a step is a whole row.
        let rows: Vec<f32> = (40..=200)
            .step_by(10)
            .map(|percent| Measures::spaced(percent).row(20.0))
            .collect();
        let whole: Vec<f32> = (24..=40).map(|row| row as f32).collect();
        assert_eq!(rows, whole);
        // The space under a block follows the percent.
        assert_eq!(Measures::spaced(200).space_below(20.0), 14.0);
    }
}
