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
    Drawing, Error, Extent, Figure, Ink, Kind, Limits, Line, Measure, Outline, Seg, Shape,
    TEXT_SIZE,
};

use super::{DecoRect, DocY, LayoutDoc, TextRun, ViewConfig};
use crate::style::diagram::Palette;
use crate::style::fonts::{line_width, script_family, shapable, FontStore};

/// The size of a diagram's text as a share of the page's: mermaid sets
/// its sizes for a text of 14 px on a page whose text is 16 px.
const TEXT_SHARE: f32 = 0.875;

/// A diagram laid out for a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagram {
    pub kind: Kind,
    /// The size of the diagram in pixels.
    pub width: f32,
    pub height: f32,
    /// The pixels of one unit of the drawing.
    pub scale: f32,
    /// The figures in painting order, in the units of the drawing.
    pub figures: Vec<Figure>,
    pub labels: Vec<Text>,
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
    pub text: String,
    pub ink: Ink,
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
    let mut figures = Vec::new();
    let mut labels = Vec::new();
    for shape in drawing.shapes {
        match shape {
            Shape::Figure(figure) => figures.push(figure),
            Shape::Label(label) => {
                // The label as the measurer shaped it, at the size it
                // has when the diagram is not scaled down.
                let shaped = measure.shaped(&label.text, label.size, label.bold, label.italic);
                labels.push(Text {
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
                    text: label.text,
                    ink: label.ink,
                });
            }
        }
    }
    Ok(Diagram {
        kind: drawing.kind,
        width: drawing.width * scale,
        height: drawing.height * scale,
        scale,
        figures,
        labels,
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
pub fn dash(line: &Line) -> Option<[f32; 2]> {
    line.dash
        .filter(|[dash, gap]| *dash >= 0.0 && *gap >= 0.0 && dash + gap > 0.0)
        .filter(|[dash, gap]| (dash + gap).is_finite())
}

impl Diagram {
    /// The width of a line in the units of the drawing. On the page it
    /// is a pixel at least, and in a PDF a point: a thinner line fades
    /// on a diagram that is scaled down.
    pub fn line_width(&self, line: &Line) -> f32 {
        line.width.max(1.0 / self.scale)
    }

    /// Adds the labels to a layout as runs of side text, the diagram's
    /// top left corner at (`x`, `y`). As a list marker, a label is no
    /// part of a selection.
    pub fn emit_labels(
        &self,
        palette: &Palette,
        cfg: &ViewConfig,
        x: f32,
        y: DocY,
        block: usize,
        out: &mut LayoutDoc,
    ) {
        for label in &self.labels {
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
            if label.underline {
                // The underline of the page's text.
                out.rects.push(DecoRect::fill(
                    x + label.x,
                    baseline + DocY::from(0.1 * label.size),
                    label.width,
                    DocY::from((0.06 * label.size).max(1.0)),
                    color,
                ));
            }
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

impl Measure for Fonts<'_> {
    fn text(&self, text: &str, size: f32, bold: bool, italic: bool) -> Extent {
        let shaped = self.shaped(text, size, bold, italic);
        Extent {
            width: shaped.width / self.unit,
            ascent: shaped.ascent / self.unit,
            descent: shaped.descent / self.unit,
        }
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
        let texts: Vec<&str> = diagram.labels.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            ["Time of a key press", "60%", "40%", "Layout", "Paint"]
        );
        assert_eq!(diagram.labels[0].size, 25.0 * unit);
        assert_eq!(diagram.labels[1].size, 13.0 * unit);
        for label in &diagram.labels {
            assert!(label.x >= 0.0 && label.x + label.width <= diagram.width);
            assert!(label.baseline - label.ascent >= 0.0);
            assert!(label.baseline + label.descent <= diagram.height);
            assert!(label.family.is_none() && label.weight == 400);
        }
        assert!(!diagram.figures.is_empty());
    }

    #[test]
    fn a_label_is_as_wide_as_the_page_draws_it() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        for avail in [4_000.0, 333.0] {
            let diagram = layout(&mut fonts, &cfg, PIE, avail).unwrap();
            for label in &diagram.labels {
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
        assert_eq!(small.figures, whole.figures);
        for (a, b) in small.labels.iter().zip(&whole.labels) {
            assert!((a.size - b.size * shrink).abs() < 0.001);
            assert!((a.x - b.x * shrink).abs() < 0.01);
            assert!((a.baseline - b.baseline * shrink).abs() < 0.01);
        }
        // A column wider than the diagram does not enlarge it.
        assert_eq!(layout(&mut fonts, &cfg, PIE, 9_000.0).unwrap(), whole);
        // A column with no width still gives each label a size.
        let none = layout(&mut fonts, &cfg, PIE, 0.0).unwrap();
        assert!(none.labels.iter().all(|label| label.size > 0.0));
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
        assert_eq!(large.labels[0].size, 2.0 * plain.labels[0].size);
        assert!((large.width - 2.0 * plain.width).abs() < 0.01);
    }

    #[test]
    fn a_label_in_arabic_is_in_its_face_and_a_bold_one_is_bold() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let source = "pie title <b>Bold</b> plain\n\"\u{645}\u{631}\u{62d}\u{628}\u{627}\" : 1\n";
        let diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
        let bold = diagram.labels.iter().find(|l| l.text == "Bold").unwrap();
        assert_eq!(bold.weight, 700);
        let arabic = diagram
            .labels
            .iter()
            .find(|l| l.text.starts_with('\u{645}'))
            .unwrap();
        assert_eq!(arabic.family, Some(crate::style::fonts::ARABIC_FAMILY));
        assert!(arabic.width > 0.0);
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
        assert_eq!(out.runs.len(), diagram.labels.len());
        let doc = Document::default();
        for (run, label) in out.runs.iter().zip(&diagram.labels) {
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
        // The underline of the title, under its baseline.
        let title = &out.runs[0];
        assert_eq!(out.rects.len(), 1);
        assert_eq!(out.rects[0].x, title.x);
        assert_eq!(out.rects[0].width, title.width);
        assert!(out.rects[0].y > title.baseline);
    }
}
