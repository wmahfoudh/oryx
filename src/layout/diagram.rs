//! A mermaid diagram at the size it has on a page.
//!
//! `oryx-mermaid` lays a diagram out in its own units and asks the size
//! of each text. This module answers with Oryx's fonts, scales the
//! drawing to the page's text size, and gives the labels as runs of
//! side text, which the page paints and the export writes as it does
//! any text. The figures stay in the units of the drawing: a painter
//! scales them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};

use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Style, Weight};
use oryx_mermaid::{
    left_to_right, Color, Drawing, Error, Extent, Figure, Ink, Kind, Limits, Line, Measure,
    Outline, Part, Piece as LinePiece, Row, Seg, Shape, TEXT_SIZE,
};

use super::engine::glyph_groups;
use super::{DocY, LayoutDoc, TextRun, ViewConfig};
use crate::style::diagram::Palette;
use crate::style::fonts::{line_width, script_family, shapable, FontStore};
use crate::style::theme::Rgba;

/// The size of a diagram's text as a share of the page's: mermaid sets
/// its sizes for a text of 14 px on a page whose text is 16 px.
const TEXT_SHARE: f32 = 0.875;

/// How far the control points of a quarter of a circle are from its
/// ends, in radii. The painter and the PDF writer round a corner with
/// it, so a box has one shape on the page and in a PDF.
pub const KAPPA: f32 = 0.5523;

/// Past this many widths of a line, the point of a sharp corner is cut
/// flat: the limit of SVG, for the painter and for the PDF writer. It
/// is the crate's, which counts the point of a corner under it in the
/// size of a drawing.
pub use oryx_mermaid::MITER;

/// A diagram laid out for a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagram {
    pub kind: Kind,
    /// The size of the diagram in pixels.
    pub width: f32,
    pub height: f32,
    /// The pixels of one unit of the drawing.
    pub scale: f32,
    /// The figures and the labels, in painting order: a figure can
    /// cover a label drawn before it.
    pub shapes: Vec<Piece>,
}

/// A shape of a diagram: a figure in the units of the drawing, which a
/// painter scales, or a label in pixels.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Figure(Figure),
    Label(Text),
}

/// A label of a diagram, in pixels from the diagram's top left corner.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    /// The left edge.
    pub x: f32,
    pub baseline: f32,
    pub width: f32,
    pub size: f32,
    /// How far the face goes above and below the baseline.
    pub ascent: f32,
    pub descent: f32,
    /// The face of a script that has its own (`script_family`). None is
    /// the body family.
    pub family: Option<&'static str>,
    pub weight: u16,
    pub italic: bool,
    pub underline: bool,
    /// The angle of the baseline in degrees, clockwise, about its
    /// start (`x`, `baseline`). Zero is a text from left to right.
    pub turn: f32,
    pub text: String,
    pub ink: Ink,
    /// The fill the author wrote under the label.
    pub over: Option<Color>,
}

impl Text {
    /// The underline of the label, by the rule of the page's text: how
    /// far under the baseline its top is, and how thick it is. A
    /// painter draws it with the label, along its baseline.
    pub fn underline(&self) -> Option<(f32, f32)> {
        self.underline
            .then(|| (0.1 * self.size, (0.06 * self.size).max(1.0)))
    }
}

/// A line as a painter draws it: its color, its width in the units of
/// the drawing, and its dash.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    pub color: Rgba,
    pub width: f32,
    pub dash: Option<[f32; 2]>,
}

/// Why a diagram is not drawn.
#[derive(Debug, Clone, PartialEq)]
pub enum Refused {
    /// What `oryx-mermaid` says of the source: a fault with its line, a
    /// type it does not draw, a limit passed.
    Source(Error),
    /// `oryx-mermaid` stopped on a fault of its own.
    Fault,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::Source(error) => error.fmt(f),
            Refused::Fault => write!(f, "the diagram could not be drawn"),
        }
    }
}

/// Lays out the diagram of `source` for a column of `avail` pixels. The
/// text of the diagram follows the page's text size. A diagram wider
/// than the column is scaled down to it, labels included.
pub fn layout(
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    source: &str,
    avail: f32,
) -> Result<Diagram, Refused> {
    let unit = cfg.body_size * cfg.zoom * TEXT_SHARE / TEXT_SIZE;
    debug_assert!(unit > 0.0, "a page's text has a size");
    let measure = Fonts {
        fonts: RefCell::new(fonts),
        cfg,
        unit,
        shaped: RefCell::default(),
    };
    let drawing = drawn(source, &measure)?;
    // A column narrower than a pixel is taken as one: a label then has
    // a size, which the shaper needs.
    let scale = if drawing.width * unit > avail.max(1.0) {
        avail.max(1.0) / drawing.width
    } else {
        unit
    };
    debug_assert!(scale.is_finite() && scale > 0.0, "a diagram has a scale");
    let shrink = scale / unit;
    let shapes = drawing
        .shapes
        .into_iter()
        .map(|shape| match shape {
            Shape::Figure(figure) => Piece::Figure(figure),
            Shape::Label(label) => {
                // The canvas of `oryx-mermaid` refuses a text with no
                // size: the shaper stops on one.
                debug_assert!(label.size * scale > 0.0, "a label has a size");
                // The label as the measurer shaped it, at the size it
                // has when the diagram is not scaled down.
                let shaped = measure.shaped(&label.text, label.size, label.bold, label.italic);
                Piece::Label(Text {
                    x: label.x * scale,
                    baseline: label.y * scale,
                    width: label.width * scale,
                    size: label.size * scale,
                    ascent: shaped.ascent * shrink,
                    descent: shaped.descent * shrink,
                    family: shaped.family,
                    weight: shaped.weight,
                    italic: label.italic,
                    underline: label.underline,
                    turn: label.turn,
                    text: label.text,
                    ink: label.ink,
                    over: label.over,
                })
            }
        })
        .collect();
    Ok(Diagram {
        kind: drawing.kind,
        width: drawing.width * scale,
        height: drawing.height * scale,
        scale,
        shapes,
    })
}

/// The drawing of a source. A panic of `oryx-mermaid`, or of the shaper
/// inside a measure, is caught: the measurer holds the fonts, whose
/// state is caches alone, so nothing is left half done.
fn drawn(source: &str, measure: &dyn Measure) -> Result<Drawing, Refused> {
    catch_unwind(AssertUnwindSafe(|| {
        oryx_mermaid::draw(source, measure, &Limits::default())
    }))
    .map_err(|_| Refused::Fault)?
    .map_err(Refused::Source)
}

/// Whether an outline has something to paint: a rectangle or an ellipse
/// with an area, a path that starts with a move and goes on.
pub fn paintable(outline: &Outline) -> bool {
    match outline {
        &Outline::Rect { width, height, .. } => width > 0.0 && height > 0.0,
        &Outline::Ellipse { rx, ry, .. } => rx > 0.0 && ry > 0.0,
        Outline::Path(segs) => {
            matches!(segs.first(), Some(Seg::Move { .. }))
                && segs
                    .iter()
                    .any(|seg| matches!(seg, Seg::Line { .. } | Seg::Cubic { .. }))
        }
    }
}

/// The dash of a line when a painter can draw it: two lengths, none
/// negative and one above zero. Any other line is solid.
fn dash(line: &Line) -> Option<[f32; 2]> {
    line.dash
        .filter(|[dash, gap]| *dash >= 0.0 && *gap >= 0.0 && dash + gap > 0.0)
        .filter(|[dash, gap]| (dash + gap).is_finite())
}

impl Diagram {
    /// The figures, in painting order.
    pub fn figures(&self) -> impl Iterator<Item = &Figure> {
        self.shapes.iter().filter_map(|piece| match piece {
            Piece::Figure(figure) => Some(figure),
            Piece::Label(_) => None,
        })
    }

    /// The labels, in painting order.
    pub fn labels(&self) -> impl Iterator<Item = &Text> {
        self.shapes.iter().filter_map(|piece| match piece {
            Piece::Label(label) => Some(label),
            Piece::Figure(_) => None,
        })
    }

    /// A line as the painter and the PDF writer draw it, or None for a
    /// line that is not drawn: one with no width, as in SVG, or with
    /// no opacity. On the page a line is a pixel wide at least, and in
    /// a PDF a point: a thinner one fades on a diagram that is scaled
    /// down.
    pub fn stroke(&self, line: &Line, palette: &Palette) -> Option<Stroke> {
        if line.width.is_nan() || line.width <= 0.0 || palette.ink(line.ink).a == 0 {
            return None;
        }
        Some(Stroke {
            color: palette.line(line.ink),
            width: line.width.max(1.0 / self.scale),
            dash: dash(line),
        })
    }

    /// Adds the labels to a layout as runs of side text, a run per
    /// label in their painting order, the diagram's top left corner at
    /// (`x`, `y`). As a list marker, a label is no part of a selection.
    /// The run of a turned label starts where the label starts, and a
    /// painter turns it about that point.
    pub fn emit_labels(
        &self,
        palette: &Palette,
        cfg: &ViewConfig,
        x: f32,
        y: DocY,
        block: usize,
        out: &mut LayoutDoc,
    ) {
        for label in self.labels() {
            let color = palette.text(label.ink);
            let line_height = cfg.measures.row(label.size);
            let baseline = y + DocY::from(label.baseline);
            // The line box the painter gives a run: the shaper centers
            // the ascent and the descent of the face in a row.
            let top = baseline - DocY::from((line_height + label.ascent - label.descent) / 2.0);
            let text = out.side_ref(&label.text);
            let family = out.family_id(label.family.unwrap_or(&cfg.body_family));
            out.runs.push(TextRun {
                text,
                x: x + label.x,
                y: top,
                baseline,
                width: label.width,
                size: label.size,
                rise: 0.0,
                line_height,
                family,
                weight: label.weight,
                italic: label.italic,
                color,
                block,
                span: usize::MAX,
            });
        }
    }
}

/// A text as the shaper placed it, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Shaped {
    width: f32,
    ascent: f32,
    descent: f32,
    family: Option<&'static str>,
    weight: u16,
}

/// The measurer `oryx-mermaid` asks: Oryx's fonts at the page's text
/// size. A text is shaped at the size it has on the page when the
/// diagram is not scaled down, and answered in the units of the
/// drawing. A diagram scaled down relies on a width that follows the
/// size (`a_width_follows_the_size`).
struct Fonts<'a> {
    fonts: RefCell<&'a mut FontStore>,
    cfg: &'a ViewConfig,
    /// The pixels of one unit of the drawing, before any scaling down.
    unit: f32,
    /// What was shaped, by text, size in units and style. A layout
    /// asks the size of one text several times.
    shaped: RefCell<HashMap<Key, Shaped>>,
}

type Key = (String, u32, bool, bool);

impl Fonts<'_> {
    /// The text at `size` units as the shaper places it, in pixels.
    fn shaped(&self, text: &str, size: f32, bold: bool, italic: bool) -> Shaped {
        let px = size * self.unit;
        // The shaper refuses a size of zero.
        if !(px.is_finite() && px > 0.0) {
            return Shaped::default();
        }
        *self
            .shaped
            .borrow_mut()
            .entry((text.to_string(), size.to_bits(), bold, italic))
            .or_insert_with(|| {
                let mut fonts = self.fonts.borrow_mut();
                let family = script_family(text);
                shape(
                    &mut fonts,
                    family,
                    family.unwrap_or(&self.cfg.body_family),
                    text,
                    px,
                    bold,
                    italic,
                )
            })
    }
}

impl Fonts<'_> {
    /// A line of several pieces at `size` units, as the shaper orders
    /// it. The line is shaped whole for the order of its parts, the
    /// runs the page cuts a line into (`glyph_groups`): a part ends
    /// where the style changes and where the direction does. Each part
    /// is then as wide as it is shaped alone, which is how the painter
    /// draws it, and the parts follow each other from the left. None
    /// when the shaper gives no line.
    fn shaped_line(&self, pieces: &[LinePiece<'_>], size: f32) -> Option<Row> {
        let mut order = self.line_order(pieces, size * self.unit)?;
        order.sort_by(|a, b| a.2.total_cmp(&b.2));
        let mut row = Row::default();
        for (piece, bytes, _) in order {
            let of = pieces.get(piece)?;
            let shaped = self.shaped(of.text.get(bytes.clone())?, size, of.bold, of.italic);
            let width = shaped.width / self.unit;
            row.parts.push(Part {
                piece,
                bytes,
                x: row.extent.width,
                width,
            });
            row.extent.width += width;
            row.extent.ascent = row.extent.ascent.max(shaped.ascent / self.unit);
            row.extent.descent = row.extent.descent.max(shaped.descent / self.unit);
        }
        Some(row)
    }

    /// The parts of a line shaped whole at `px`: for each, its piece,
    /// its bytes in the piece's text, and its left edge on the line.
    fn line_order(
        &self,
        pieces: &[LinePiece<'_>],
        px: f32,
    ) -> Option<Vec<(usize, std::ops::Range<usize>, f32)>> {
        let mut fonts = self.fonts.borrow_mut();
        // The shapable text has the bytes of the piece's: a place in
        // the line is a place in a piece.
        let texts: Vec<_> = pieces.iter().map(|piece| shapable(piece.text)).collect();
        let mut starts = Vec::with_capacity(pieces.len());
        let mut joined = String::new();
        for text in &texts {
            starts.push(joined.len());
            joined.push_str(text);
        }
        let faces: Vec<(&str, Weight)> = pieces
            .iter()
            .map(|piece| {
                let family = script_family(piece.text).unwrap_or(&self.cfg.body_family);
                let asked = if piece.bold {
                    Weight::BOLD
                } else {
                    Weight::NORMAL
                };
                (family, fonts.weight_for(family, asked))
            })
            .collect();
        let rich: Vec<(&str, Attrs)> = pieces
            .iter()
            .enumerate()
            .filter(|(_, piece)| !piece.text.is_empty())
            .map(|(index, piece)| {
                let (family, weight) = faces[index];
                let mut attrs = Attrs::new()
                    .family(Family::Name(family))
                    .weight(weight)
                    .metadata(index);
                if piece.italic {
                    attrs = attrs.style(Style::Italic);
                }
                (&*texts[index], attrs)
            })
            .collect();
        let mut buffer = Buffer::new(&mut fonts.font_system, Metrics::new(px, px));
        buffer.set_size(&mut fonts.font_system, None, None);
        let plain = Attrs::new().family(Family::Name(&self.cfg.body_family));
        buffer.set_rich_text(
            &mut fonts.font_system,
            rich,
            &plain,
            Shaping::Advanced,
            None,
        );
        let line = buffer.line_layout(&mut fonts.font_system, 0)?.first()?;
        let mut order = Vec::new();
        for group in glyph_groups(&line.glyphs, &joined, false, &[]) {
            let start = *starts.get(group.meta)?;
            order.push((
                group.meta,
                group.bytes.start.checked_sub(start)?..group.bytes.end.checked_sub(start)?,
                group.x,
            ));
        }
        Some(order)
    }
}

impl Measure for Fonts<'_> {
    fn text(&self, text: &str, size: f32, bold: bool, italic: bool) -> Extent {
        let shaped = self.shaped(text, size, bold, italic);
        Extent {
            width: shaped.width / self.unit,
            ascent: shaped.ascent / self.unit,
            descent: shaped.descent / self.unit,
        }
    }

    /// The order of a line is the shaper's. A line of several pieces
    /// has its parts in the order of the line shaped whole, so that a
    /// right-to-left line has its first piece at its right end, as on
    /// the page. A line of one piece is one label, which the painter
    /// shapes whole.
    fn line(&self, pieces: &[LinePiece<'_>], size: f32) -> Row {
        let px = size * self.unit;
        let shaped = if pieces.len() > 1 && px.is_finite() && px > 0.0 {
            self.shaped_line(pieces, size)
        } else {
            None
        };
        shaped.unwrap_or_else(|| left_to_right(self, pieces, size))
    }
}

/// Shapes one line of text as the page's painter does (`draw_run`): the
/// family by name, the weight the family has for a bold or a regular
/// text, the text made shapable.
fn shape(
    fonts: &mut FontStore,
    script: Option<&'static str>,
    family: &str,
    text: &str,
    size: f32,
    bold: bool,
    italic: bool,
) -> Shaped {
    let asked = if bold { Weight::BOLD } else { Weight::NORMAL };
    let weight = fonts.weight_for(family, asked);
    let mut buffer = Buffer::new(&mut fonts.font_system, Metrics::new(size, size));
    buffer.set_size(&mut fonts.font_system, None, None);
    let mut attrs = Attrs::new().family(Family::Name(family)).weight(weight);
    if italic {
        attrs = attrs.style(Style::Italic);
    }
    buffer.set_text(
        &mut fonts.font_system,
        &shapable(text),
        &attrs,
        Shaping::Advanced,
        None,
    );
    let line = buffer
        .line_layout(&mut fonts.font_system, 0)
        .and_then(|lines| lines.first());
    Shaped {
        width: line.map_or(0.0, |line| line_width(&line.glyphs)),
        ascent: line.map_or(0.0, |line| line.max_ascent),
        descent: line.map_or(0.0, |line| line.max_descent),
        family: script,
        weight: weight.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::model::Document;
    use crate::style::diagram::Table;
    use crate::style::theme::Theme;

    const PIE: &str = "pie title Time of a key press\n\"Layout\" : 42\n\"Paint\" : 28\n";

    fn unit(cfg: &ViewConfig) -> f32 {
        cfg.body_size * cfg.zoom * TEXT_SHARE / TEXT_SIZE
    }

    #[test]
    fn a_width_follows_the_size() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        for (text, bold, italic) in [
            ("Time of a key press, AV Wa fi", false, false),
            ("Time of a key press, AV Wa fi", true, false),
            ("Time of a key press, AV Wa fi", false, true),
            ("\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}", false, false),
            ("\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd}", true, false),
            ("42%", false, false),
        ] {
            let family = script_family(text);
            let name = family.unwrap_or(&cfg.body_family);
            let large = shape(&mut fonts, family, name, text, 19.25, bold, italic);
            for size in [3.1, 7.0, 11.37, 40.0] {
                let small = shape(&mut fonts, family, name, text, size, bold, italic);
                let scaled = large.width * size / 19.25;
                assert!(
                    (small.width - scaled).abs() <= 0.001 * scaled,
                    "{text:?} at {size}: {} for {scaled}",
                    small.width
                );
                assert!((small.ascent - large.ascent * size / 19.25).abs() <= 0.001 * size);
                assert!((small.descent - large.descent * size / 19.25).abs() <= 0.001 * size);
            }
        }
    }

    #[test]
    fn a_pie_is_laid_out_at_the_page_s_text_size() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let diagram = layout(&mut fonts, &cfg, PIE, 4_000.0).unwrap();
        let unit = unit(&cfg);
        assert_eq!(diagram.kind, Kind::Pie);
        assert_eq!(diagram.scale, unit);
        // The pie, its two margins and the legend at its right.
        assert!(diagram.width > 450.0 * unit && diagram.width < 700.0 * unit);
        let labels: Vec<&Text> = diagram.labels().collect();
        let texts: Vec<&str> = labels.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            ["Time of a key press", "60%", "40%", "Layout", "Paint"]
        );
        assert_eq!(labels[0].size, 25.0 * unit);
        assert_eq!(labels[1].size, 13.0 * unit);
        for label in labels {
            assert!(label.x >= 0.0 && label.x + label.width <= diagram.width);
            assert!(label.baseline - label.ascent >= 0.0);
            assert!(label.baseline + label.descent <= diagram.height);
            assert!(label.family.is_none() && label.weight == 400);
            assert!(label.turn == 0.0 && label.over.is_none());
        }
        assert!(diagram.figures().next().is_some());
    }

    #[test]
    fn the_shapes_keep_the_order_of_the_drawing() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let diagram = layout(&mut fonts, &cfg, PIE, 4_000.0).unwrap();
        let order: String = diagram
            .shapes
            .iter()
            .map(|piece| match piece {
                Piece::Figure(_) => 'f',
                Piece::Label(_) => 'l',
            })
            .collect();
        // The title, the two slices with their lines and the circle,
        // the two percentages, then each swatch before its label.
        assert_eq!(order, "lffffllflfl");
    }

    #[test]
    fn a_line_of_no_width_or_of_no_opacity_is_not_drawn() {
        let palette = Table::shipped().palette(Kind::Pie, &Theme::default_dark());
        let outline = Kind::Pie
            .parts()
            .iter()
            .position(|p| *p == "outline")
            .unwrap();
        let ink = Ink {
            part: outline as u16,
            author: None,
            opacity: u8::MAX,
        };
        let line = |width: f32, dash: Option<[f32; 2]>| Line { ink, width, dash };
        let diagram = |scale: f32| Diagram {
            kind: Kind::Pie,
            width: 10.0,
            height: 10.0,
            scale,
            shapes: Vec::new(),
        };
        let width = |scale: f32, of: f32| {
            diagram(scale)
                .stroke(&line(of, None), &palette)
                .map(|stroke| stroke.width)
        };
        // In the units of the drawing: a line of one unit is two units
        // wide on a diagram at half its size, a pixel on the page.
        assert_eq!(width(0.5, 1.0), Some(2.0));
        assert_eq!(width(2.0, 1.0), Some(1.0));
        assert_eq!(width(2.0, 0.1), Some(0.5));
        // No width is no line, as in SVG.
        assert_eq!(width(1.0, 0.0), None);
        assert_eq!(width(1.0, -1.0), None);
        assert_eq!(width(1.0, f32::NAN), None);
        // No opacity is no line: the author's, or the color's.
        let clear = [
            Ink { opacity: 0, ..ink },
            Ink {
                author: Some([255, 0, 0, 0]),
                ..ink
            },
        ];
        for ink in clear {
            let hidden = Line {
                ink,
                width: 2.0,
                dash: None,
            };
            assert_eq!(diagram(1.0).stroke(&hidden, &palette), None);
        }
        let drawn = diagram(1.0).stroke(&line(2.0, None), &palette).unwrap();
        assert_eq!(drawn.color, palette.line(ink));
        // A dash is one a painter draws, or the line is solid.
        let dash = |dash: [f32; 2]| {
            diagram(1.0)
                .stroke(&line(1.0, Some(dash)), &palette)
                .unwrap()
                .dash
        };
        assert_eq!(dash([4.0, 2.0]), Some([4.0, 2.0]));
        assert_eq!(dash([0.0, 2.0]), Some([0.0, 2.0]));
        assert_eq!(drawn.dash, None);
        for wrong in [
            [0.0, 0.0],
            [-1.0, 2.0],
            [2.0, -1.0],
            [f32::NAN, 1.0],
            [f32::INFINITY, 1.0],
        ] {
            assert_eq!(dash(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn a_label_is_as_wide_as_the_page_draws_it() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        for avail in [4_000.0, 333.0] {
            let diagram = layout(&mut fonts, &cfg, PIE, avail).unwrap();
            for label in diagram.labels() {
                let drawn = shape(
                    &mut fonts,
                    None,
                    &cfg.body_family,
                    &label.text,
                    label.size,
                    false,
                    false,
                );
                assert!(
                    (drawn.width - label.width).abs() <= 0.01,
                    "{:?} at {avail}: {} for {}",
                    label.text,
                    label.width,
                    drawn.width
                );
            }
        }
    }

    #[test]
    fn a_diagram_wider_than_the_column_is_scaled_down() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let whole = layout(&mut fonts, &cfg, PIE, 4_000.0).unwrap();
        let small = layout(&mut fonts, &cfg, PIE, 333.0).unwrap();
        assert!((small.width - 333.0).abs() < 0.01, "{}", small.width);
        let shrink = small.width / whole.width;
        assert!((small.height - whole.height * shrink).abs() < 0.01);
        assert!(small.figures().eq(whole.figures()));
        for (a, b) in small.labels().zip(whole.labels()) {
            assert!((a.size - b.size * shrink).abs() < 0.001);
            assert!((a.x - b.x * shrink).abs() < 0.01);
            assert!((a.baseline - b.baseline * shrink).abs() < 0.01);
        }
        // A column wider than the diagram does not enlarge it.
        assert_eq!(layout(&mut fonts, &cfg, PIE, 9_000.0).unwrap(), whole);
        // A column with no width still gives each label a size.
        let none = layout(&mut fonts, &cfg, PIE, 0.0).unwrap();
        assert!(none.labels().all(|label| label.size > 0.0));
    }

    #[test]
    fn the_text_of_a_diagram_follows_the_zoom() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let zoomed = ViewConfig {
            zoom: 2.0,
            ..ViewConfig::default()
        };
        let plain = layout(&mut fonts, &cfg, PIE, 9_000.0).unwrap();
        let large = layout(&mut fonts, &zoomed, PIE, 9_000.0).unwrap();
        assert_eq!(large.scale, 2.0 * plain.scale);
        let first = |diagram: &Diagram| diagram.labels().next().unwrap().size;
        assert_eq!(first(&large), 2.0 * first(&plain));
        assert!((large.width - 2.0 * plain.width).abs() < 0.01);
    }

    #[test]
    fn a_label_in_arabic_is_in_its_face_and_a_bold_one_is_bold() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let source = "pie title <b>Bold</b> plain\n\"\u{645}\u{631}\u{62d}\u{628}\u{627}\" : 1\n";
        let diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
        let bold = diagram.labels().find(|l| l.text == "Bold").unwrap();
        assert_eq!(bold.weight, 700);
        let arabic = diagram
            .labels()
            .find(|l| l.text.starts_with('\u{645}'))
            .unwrap();
        assert_eq!(arabic.family, Some(crate::style::fonts::ARABIC_FAMILY));
        assert!(arabic.width > 0.0);
    }

    #[test]
    fn a_right_to_left_line_of_two_styles_reads_from_the_right() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        for (bold, rest) in [
            (
                "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
                "\u{5e2}\u{5d5}\u{5dc}\u{5dd}",
            ),
            (
                "\u{645}\u{631}\u{62d}\u{628}\u{627}",
                "\u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}",
            ),
        ] {
            let source = format!("pie title <b>{bold}</b> {rest}\n\"A\" : 1\n");
            let diagram = layout(&mut fonts, &cfg, &source, 4_000.0).unwrap();
            let first = diagram.labels().find(|l| l.text.contains(bold)).unwrap();
            let second = diagram.labels().find(|l| l.text.contains(rest)).unwrap();
            assert_eq!(first.weight, 700);
            // The first word of a right-to-left line is at its right
            // end, and the second ends where the first starts.
            assert!(
                first.x >= second.x + second.width - 0.5,
                "{bold} at {}, {rest} from {} to {}",
                first.x,
                second.x,
                second.x + second.width
            );
        }
    }

    #[test]
    fn a_line_of_both_directions_has_the_order_of_its_shaper() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        // A bold word, then a right-to-left stretch with a comma and a
        // number, then a word: the stretch reads from its right.
        let (shalom, olam) = (
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
            "\u{5e2}\u{5d5}\u{5dc}\u{5dd}",
        );
        let source = format!("pie title <b>abc</b> {shalom}, 12 {olam} def\n\"A\" : 1\n");
        let diagram = layout(&mut fonts, &cfg, &source, 4_000.0).unwrap();
        let title = diagram
            .labels()
            .find(|l| l.text.contains("abc"))
            .unwrap()
            .baseline;
        let mut line: Vec<&Text> = diagram.labels().filter(|l| l.baseline == title).collect();
        line.sort_by(|a, b| a.x.total_cmp(&b.x));
        let place = |word: &str| line.iter().position(|l| l.text.contains(word)).unwrap();
        assert!(place("abc") < place(olam), "{line:#?}");
        assert!(place(olam) < place("12"), "{line:#?}");
        assert!(place("12") < place(shalom), "{line:#?}");
        assert!(place(shalom) < place("def"), "{line:#?}");
        // No part is over another.
        for pair in line.windows(2) {
            assert!(
                pair[1].x >= pair[0].x + pair[0].width - 0.5,
                "{:?} then {:?}",
                pair[0].text,
                pair[1].text
            );
        }
        // Each part is as wide as the painter draws it, alone and in
        // its own face: the number and the last word in the body's.
        for label in &line {
            let drawn = shape(
                &mut fonts,
                label.family,
                label.family.unwrap_or(&cfg.body_family),
                &label.text,
                label.size,
                label.weight == 700,
                label.italic,
            );
            assert!(
                (drawn.width - label.width).abs() <= 0.01,
                "{:?}: {} for {}",
                label.text,
                label.width,
                drawn.width
            );
        }
        // An emoji with a skin tone stays in one part.
        let source = "pie title <b>a</b> \u{1f44d}\u{1f3fd} b\n\"A\" : 1\n";
        let diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
        assert!(diagram
            .labels()
            .any(|l| l.text.contains("\u{1f44d}\u{1f3fd}")));
    }

    #[test]
    fn a_source_that_is_not_drawn_says_why() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let fault = layout(&mut fonts, &cfg, "pie\n\"A\" : -1\n", 800.0).unwrap_err();
        assert!(
            matches!(fault, Refused::Source(Error::Syntax { line: 2, .. })),
            "{fault:?}"
        );
        assert_eq!(
            fault.to_string(),
            "line 2: pie slice value must be non-negative: '-1'"
        );
        assert_eq!(
            layout(&mut fonts, &cfg, "", 800.0),
            Err(Refused::Source(Error::Empty))
        );
    }

    #[test]
    fn a_panic_under_the_layout_is_caught() {
        struct Broken;
        impl Measure for Broken {
            fn text(&self, _: &str, _: f32, _: bool, _: bool) -> Extent {
                panic!("a measurer that stops")
            }
        }
        assert_eq!(drawn(PIE, &Broken), Err(Refused::Fault));
        assert_eq!(Refused::Fault.to_string(), "the diagram could not be drawn");
    }

    #[test]
    fn the_labels_are_runs_of_side_text() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let source = "pie title <u>Under</u>\n\"A\" : 1\n";
        let diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(diagram.kind, &theme);
        let mut out = LayoutDoc::default();
        diagram.emit_labels(&palette, &cfg, 30.0, 1_000.0, 7, &mut out);
        assert_eq!(out.runs.len(), diagram.labels().count());
        let doc = Document::default();
        for (run, label) in out.runs.iter().zip(diagram.labels()) {
            assert_eq!(out.run_text(&doc, run), label.text);
            assert_eq!(out.run_family(run), cfg.body_family);
            assert_eq!(run.x, 30.0 + label.x);
            assert_eq!(run.baseline, 1_000.0 + DocY::from(label.baseline));
            assert_eq!(run.color, palette.text(label.ink));
            assert_eq!((run.block, run.span), (7, usize::MAX));
            // The run's box holds the face, above and below.
            assert!(run.y <= run.baseline - DocY::from(label.ascent));
            assert!(
                run.y + DocY::from(run.line_height) >= run.baseline + DocY::from(label.descent)
            );
        }
        // The underline of the title is the painter's to draw with
        // the title, under its baseline: no rectangle of the page,
        // which is painted under the figures.
        assert!(out.rects.is_empty());
        let title = diagram.labels().next().unwrap();
        let (under, thick) = title.underline().unwrap();
        assert!(under > 0.0 && thick >= 1.0);
        assert!(diagram
            .labels()
            .skip(1)
            .all(|label| label.underline().is_none()));
    }
}
