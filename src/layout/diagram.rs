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
use std::sync::Arc;

use cosmic_text::Weight;
use oryx_mermaid::{
    left_to_right, Color, Drawing, Error, Extent, Figure, Ink, Kind, Limit, Limits, Line, Measure,
    Outline, Part, Piece as LinePiece, Row, Seg, Shape, TEXT_SIZE,
};
use unicode_bidi::Level;

use super::engine::visual_order;
use super::metrics::Measures;
use super::{DocY, LayoutDoc, TextRun, ViewConfig};
use crate::doc::model::{Block, BlockKind, CodeBody};
use crate::style::diagram::Palette;
use crate::style::fonts::{
    line_width, row_end_levels, script_family, script_segments, shapable, FontStore, Reading,
};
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
    /// The page's body family, the face of each label that has none of
    /// its own.
    pub family: String,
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

/// A shape as a painter takes it: a figure, or a label with the place
/// of its run in the runs of the layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shown<'a> {
    Figure(&'a Figure),
    Label(&'a Text, usize),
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
    /// The face of a script that has its own, as the page gives one to
    /// a stretch of a text (`script_segments`). None is the body
    /// family.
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
    /// How a painter shapes the text: by the direction its line gave
    /// it for a part of a line, alone for a line that is one label.
    pub reading: Reading,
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
/// the drawing, its dash, and whether its ends are round.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    pub color: Rgba,
    pub width: f32,
    pub dash: Option<[f32; 2]>,
    pub round: bool,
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

/// The line a page shows under the source of the diagram.
impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Diagram not drawn")?;
        match self {
            Refused::Source(Error::Empty) => write!(f, ": the block has no diagram"),
            Refused::Source(Error::UnknownType(word)) => {
                write!(f, ": unknown type \"{word}\"")
            }
            Refused::Source(Error::NotDrawn(name)) => {
                write!(f, ": Oryx does not draw this type yet ({name})")
            }
            Refused::Source(Error::Syntax { message, line, .. }) => {
                write!(f, ", line {line}: {message}")
            }
            Refused::Source(error @ Error::Limit(_)) => write!(f, ": {error}"),
            Refused::Fault => write!(f, ": an error in Oryx"),
        }
    }
}

/// Whether a block of a page asks for a diagram: a code block whose
/// language is `mermaid`.
pub fn asked(block: &Block) -> bool {
    matches!(
        &block.kind,
        BlockKind::CodeBlock { language: Some(language), .. }
            if language.eq_ignore_ascii_case("mermaid")
    )
}

/// The source of a diagram, the lines of its block. One longer than the
/// limit is refused before it is copied.
fn source_of(lines: &CodeBody, source: &str) -> Result<String, Refused> {
    let most = Limits::default().source;
    let breaks = lines.len().saturating_sub(1);
    let bytes = breaks + (0..lines.len()).map(|at| lines.line_len(at)).sum::<usize>();
    if bytes > most {
        return Err(Refused::Source(Error::Limit(Limit::Source { bytes, most })));
    }
    let mut out = String::with_capacity(bytes);
    for (at, line) in lines.iter(source).enumerate() {
        if at > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    Ok(out)
}

/// The most diagrams kept. The older half goes past it.
const KEPT_MOST: usize = 512;

/// The diagrams laid out so far. One is kept by its source, the text
/// size and the body family: a new width of the page reduces it again
/// and does not read the source again. A source that is refused is kept
/// too, since a fault of the layout costs the fonts their caches at
/// each try.
#[derive(Debug, Default)]
pub struct Kept {
    diagrams: HashMap<KeptBy, Slot>,
    /// How many times a diagram was asked for: the age of a slot.
    asks: u64,
}

/// The source, the bits of the text size and the body family.
type KeptBy = (String, u32, String);

#[derive(Debug)]
struct Slot {
    /// The diagram at its own size.
    whole: Result<Arc<Diagram>, Refused>,
    /// The diagram at the last width it was reduced to.
    reduced: Option<Arc<Diagram>>,
    asked: u64,
}

impl Kept {
    /// The diagram of a block for a column of `avail` pixels, or why it
    /// has none. `source` is the document's.
    pub fn diagram(
        &mut self,
        fonts: &mut FontStore,
        cfg: &ViewConfig,
        lines: &CodeBody,
        source: &str,
        avail: f32,
    ) -> Result<Arc<Diagram>, Refused> {
        let text = source_of(lines, source)?;
        self.asks += 1;
        let size = (cfg.body_size * cfg.zoom).to_bits();
        let by = (text, size, cfg.body_family.clone());
        if !self.diagrams.contains_key(&by) {
            self.forget_old();
            let whole = whole(fonts, cfg, &by.0).map(Arc::new);
            self.diagrams.insert(
                by.clone(),
                Slot {
                    whole,
                    reduced: None,
                    asked: 0,
                },
            );
        }
        let slot = self.diagrams.get_mut(&by).expect("the slot was just made");
        slot.asked = self.asks;
        let whole = slot.whole.clone()?;
        let Some(share) = whole.share_of(avail) else {
            return Ok(whole);
        };
        let scale = whole.scale * share;
        match &slot.reduced {
            Some(reduced) if reduced.scale == scale => Ok(Arc::clone(reduced)),
            _ => {
                let reduced = Arc::new(whole.reduced(share));
                slot.reduced = Some(Arc::clone(&reduced));
                Ok(reduced)
            }
        }
    }

    /// Makes room for a diagram when the most are kept.
    fn forget_old(&mut self) {
        if self.diagrams.len() < KEPT_MOST {
            return;
        }
        let mut ages: Vec<u64> = self.diagrams.values().map(|slot| slot.asked).collect();
        ages.sort_unstable();
        let middle = ages[ages.len() / 2];
        self.diagrams.retain(|_, slot| slot.asked >= middle);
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
    let whole = whole(fonts, cfg, source)?;
    Ok(match whole.share_of(avail) {
        Some(share) => whole.reduced(share),
        None => whole,
    })
}

/// Lays out the diagram of `source` at its own size, whatever the
/// column is.
fn whole(fonts: &mut FontStore, cfg: &ViewConfig, source: &str) -> Result<Diagram, Refused> {
    layout_of(fonts, cfg, |measure| {
        oryx_mermaid::draw(source, measure, &Limits::default())
    })
}

/// Lays out what `draw` gives for the fonts of a page. A fault of its
/// own leaves the fonts as new.
fn layout_of(
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    draw: impl FnOnce(&dyn Measure) -> Result<Drawing, Error>,
) -> Result<Diagram, Refused> {
    let unit = cfg.body_size * cfg.zoom * TEXT_SHARE / TEXT_SIZE;
    debug_assert!(unit > 0.0, "a page's text has a size");
    let measure = Fonts {
        fonts: RefCell::new(fonts),
        cfg,
        unit,
        shaped: RefCell::default(),
        tags: RefCell::default(),
    };
    let drawing = match drawn(draw, &measure) {
        Ok(drawing) => drawing,
        Err(refused) => {
            if refused == Refused::Fault {
                measure.fonts.into_inner().renew();
            }
            return Err(refused);
        }
    };
    let shapes = drawing
        .shapes
        .into_iter()
        .map(|shape| match shape {
            Shape::Figure(figure) => Piece::Figure(figure),
            Shape::Label(label) => {
                // The canvas of `oryx-mermaid` refuses a text with no
                // size: the shaper stops on one.
                debug_assert!(label.size * unit > 0.0, "a label has a size");
                let how = measure.how(label.tag, &label.text);
                let (reading, family) = how;
                let shaped =
                    measure.shaped(&label.text, label.size, label.weight, label.italic, how);
                Piece::Label(Text {
                    x: label.x * unit,
                    baseline: label.y * unit,
                    width: label.width * unit,
                    size: label.size * unit,
                    ascent: shaped.ascent,
                    descent: shaped.descent,
                    family,
                    weight: shaped.weight,
                    italic: slanted(label.italic, family),
                    underline: label.underline,
                    turn: label.turn,
                    text: label.text,
                    ink: label.ink,
                    over: label.over,
                    reading,
                })
            }
        })
        .collect();
    Ok(Diagram {
        kind: drawing.kind,
        width: drawing.width * unit,
        height: drawing.height * unit,
        scale: unit,
        family: cfg.body_family.clone(),
        shapes,
    })
}

/// A place in pixels that no rounding error takes across a whole pixel:
/// half a step of 1/1024 past it. The painter cuts a place to its whole
/// pixel. The scale, the corner of the diagram and the shaper of a
/// right-to-left text each add an error, so a label exactly on a pixel, or
/// a hair under it, is painted a pixel away at some places of the page.
fn settled(at: f32) -> f32 {
    ((at * 1024.0).round() + 0.5) / 1024.0
}

/// What `draw` gives. A panic of `oryx-mermaid`, or of the shaper inside
/// a measure, is caught. It can leave the fonts of the measurer half
/// done, which the caller repairs.
fn drawn(
    draw: impl FnOnce(&dyn Measure) -> Result<Drawing, Error>,
    measure: &dyn Measure,
) -> Result<Drawing, Refused> {
    catch_unwind(AssertUnwindSafe(|| draw(measure)))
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

/// The dash of a line when a painter can draw it: a dash and a gap, a
/// pixel long together at least at the scale of the diagram. Any other
/// line is solid. Dashes with no gap show where they meet. Shorter ones
/// are not seen, each one costs its time, and the painter of the page
/// draws no line at all past a million of them, where a PDF has one.
fn dash(line: &Line, scale: f32) -> Option<[f32; 2]> {
    line.dash
        .filter(|[dash, gap]| *dash >= 0.0 && *gap > 0.0)
        .filter(|[dash, gap]| (dash + gap).is_finite() && (dash + gap) * scale >= 1.0)
}

impl Diagram {
    /// The share of its size a diagram has in a column of `avail`
    /// pixels, or None when it goes in as it is. A column narrower than
    /// a pixel is taken as one: a label then has a size, which the
    /// shaper needs.
    fn share_of(&self, avail: f32) -> Option<f32> {
        let avail = avail.max(1.0);
        (self.width > avail).then_some(avail / self.width)
    }

    /// The diagram at a share of its size, its labels included. Its
    /// lines are reduced by the painter, which keeps them from fading
    /// (`thick`).
    pub fn reduced(&self, share: f32) -> Diagram {
        debug_assert!(share.is_finite() && share > 0.0, "a diagram has a size");
        let shapes = self
            .shapes
            .iter()
            .map(|piece| match piece {
                Piece::Figure(figure) => Piece::Figure(figure.clone()),
                Piece::Label(label) => Piece::Label(Text {
                    x: label.x * share,
                    baseline: label.baseline * share,
                    width: label.width * share,
                    size: label.size * share,
                    ascent: label.ascent * share,
                    descent: label.descent * share,
                    ..label.clone()
                }),
            })
            .collect();
        Diagram {
            kind: self.kind,
            width: self.width * share,
            height: self.height * share,
            scale: self.scale * share,
            family: self.family.clone(),
            shapes,
        }
    }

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

    /// The width a line is drawn with. On the page it is a pixel at
    /// least, and in a PDF a point: a thinner one fades on a diagram
    /// that is scaled down.
    pub fn thick(&self, width: f32) -> f32 {
        width.max(1.0 / self.scale)
    }

    /// A line as the painter and the PDF writer draw it, or None for a
    /// line that is not drawn: one with no width, as in SVG, or with
    /// no opacity.
    pub fn stroke(&self, line: &Line, palette: &Palette) -> Option<Stroke> {
        if line.width.is_nan() || line.width <= 0.0 {
            return None;
        }
        Some(Stroke {
            color: palette.line(line.ink)?,
            width: self.thick(line.width),
            dash: dash(line, self.scale),
            round: line.round,
        })
    }

    /// The shapes a painter draws with a palette, in painting order:
    /// each figure, and each label that has a color. A label is added
    /// to the layout as a run of side text, the diagram's top left
    /// corner at (`x`, `y`): as a list marker, it is no part of a
    /// selection. The run of a turned label starts where the label
    /// starts, and a painter turns it about that point.
    pub fn shown(
        &self,
        palette: &Palette,
        measures: &Measures,
        (x, y): (f32, DocY),
        block: usize,
        out: &mut LayoutDoc,
    ) -> Vec<Shown<'_>> {
        let mut shown = Vec::with_capacity(self.shapes.len());
        for piece in &self.shapes {
            let label = match piece {
                Piece::Figure(figure) => {
                    shown.push(Shown::Figure(figure));
                    continue;
                }
                Piece::Label(label) => label,
            };
            let Some(color) = palette.text(label.ink, label.over) else {
                continue;
            };
            let line_height = measures.row(label.size);
            let baseline = y + DocY::from(settled(label.baseline));
            // The line box the painter gives a run: the shaper centers
            // the ascent and the descent of the face in a row.
            let top = baseline - DocY::from((line_height + label.ascent - label.descent) / 2.0);
            let text = out.side_ref(&label.text);
            let family = out.family_id(label.family.unwrap_or(&self.family));
            shown.push(Shown::Label(label, out.runs.len()));
            out.runs.push(TextRun {
                text,
                x: x + settled(label.x),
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
                reading: label.reading,
                line_rtl: false,
                before: 0,
                after: 0,
            });
        }
        shown
    }
}

/// A text as the shaper placed it, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Shaped {
    width: f32,
    ascent: f32,
    descent: f32,
    weight: u16,
}

/// How a text is shaped: its reading, and the face of a script that
/// has its own, None for the body family.
type How = (Reading, Option<&'static str>);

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
    /// What was shaped, by text, size in units, style and how. A
    /// layout asks the size of one text several times.
    shaped: RefCell<HashMap<Key, Shaped>>,
    /// How the parts of the lines were shaped. The tag of a part is
    /// its place here plus one, and `oryx-mermaid` gives it back in
    /// the part's label.
    tags: RefCell<Vec<How>>,
}

type Key = (String, u32, u16, bool, How);

impl Fonts<'_> {
    /// The text at `size` units as the shaper places it, in pixels.
    fn shaped(&self, text: &str, size: f32, weight: u16, italic: bool, how: How) -> Shaped {
        let px = size * self.unit;
        // The shaper refuses a size of zero.
        if !(px.is_finite() && px > 0.0) {
            return Shaped::default();
        }
        let italic = slanted(italic, how.1);
        *self
            .shaped
            .borrow_mut()
            .entry((text.to_string(), size.to_bits(), weight, italic, how))
            .or_insert_with(|| {
                let mut fonts = self.fonts.borrow_mut();
                let (reading, family) = how;
                let family = family.unwrap_or(&self.cfg.body_family);
                shape(&mut fonts, family, text, px, weight, italic, reading)
            })
    }

    /// The tag of a part shaped so.
    fn tag(&self, how: How) -> u32 {
        let mut tags = self.tags.borrow_mut();
        let at = tags.iter().position(|known| *known == how);
        let at = at.unwrap_or_else(|| {
            tags.push(how);
            tags.len() - 1
        });
        at as u32 + 1
    }

    /// How the text of a label is shaped, by its tag. A label with no
    /// tag is a line of one piece in one script: read alone, in the
    /// face of that script.
    fn how(&self, tag: u32, text: &str) -> How {
        let tagged = tag.checked_sub(1).map(|at| at as usize);
        tagged
            .and_then(|at| self.tags.borrow().get(at).copied())
            .unwrap_or((Reading::Alone, script_family(text)))
    }

    /// A line at `size` units, cut and ordered as the page cuts and
    /// orders a line. None for a line that is one label: a line of one
    /// piece in one script, which the painter shapes whole.
    ///
    /// A piece is cut at its scripts as the page cuts a text
    /// (`script_segments`): a stretch of Arabic or of Hebrew is in the
    /// face of its script, with the numbers and the marks after it,
    /// and a Latin word is in the body's face. The levels are those of
    /// the Unicode rule on the whole line, the text of the pieces one
    /// after the other, with the blanks at its end at the level of the
    /// line (`row_end_levels`). A part ends where its stretch does and
    /// where the level changes, so it has one style, one face and one
    /// direction. The parts are ordered by `visual_order` and follow
    /// each other from the left, each as wide as it is shaped alone in
    /// the direction of its level, which is how the painter draws it.
    ///
    /// No text is shaped as a line of several styles: the shaper sets
    /// a mark at the wrong side of a right-to-left word of another
    /// style, and walks the styles of the line for each word.
    ///
    /// `left` is the direction of the text that the line is a part of. A
    /// line that is one label reads in the direction of its own first
    /// letter, so one that would read the other way is set here too.
    fn ordered(&self, pieces: &[LinePiece<'_>], size: f32, left: bool) -> Option<Row> {
        // The stretches of the line that one face draws: the piece,
        // the bytes of its text, the face.
        let mut stretches = Vec::new();
        for (index, piece) in pieces.iter().enumerate() {
            for (bytes, family) in script_segments(piece.text) {
                if !bytes.is_empty() {
                    stretches.push((index, bytes, family));
                }
            }
        }
        if stretches.len() < 2
            && pieces
                .iter()
                .all(|piece| self.reads_left(piece.text) == left)
        {
            return None;
        }

        // The shapable text has the bytes of the piece's: a place in
        // the line is a place in a piece. It has no character that
        // ends a paragraph, so the line is one paragraph.
        let mut starts = Vec::with_capacity(pieces.len());
        let mut joined = String::new();
        for piece in pieces {
            starts.push(joined.len());
            joined.push_str(&shapable(piece.text));
        }
        let level = if left { Level::rtl() } else { Level::ltr() };
        let bidi = unicode_bidi::BidiInfo::new(&joined, Some(level));
        let [paragraph] = bidi.paragraphs.as_slice() else {
            return None;
        };
        let levels = row_end_levels(&bidi, paragraph.level);

        // The parts in the order of the text: the piece, the bytes of
        // its text, the level, the face.
        let mut cuts = Vec::new();
        for (index, bytes, family) in stretches {
            let (text, start) = (pieces[index].text, starts[index]);
            let mut from = bytes.start;
            for (at, _) in text[bytes.clone()].char_indices().skip(1) {
                let at = bytes.start + at;
                if levels[start + at] != levels[start + from] {
                    cuts.push((index, from..at, levels[start + from], family));
                    from = at;
                }
            }
            cuts.push((index, from..bytes.end, levels[start + from], family));
        }
        let part_levels: Vec<_> = cuts.iter().map(|cut| cut.2).collect();
        let mut row = Row::default();
        for at in visual_order(&part_levels) {
            let (index, bytes, level, family) = &cuts[at];
            let piece = &pieces[*index];
            let how = (Reading::of_line(level.is_rtl()), *family);
            let text = &piece.text[bytes.clone()];
            let shaped = self.shaped(text, size, piece.weight, piece.italic, how);
            let width = shaped.width / self.unit;
            row.parts.push(Part {
                piece: *index,
                bytes: bytes.clone(),
                x: row.extent.width,
                width,
                tag: self.tag(how),
            });
            row.extent.width += width;
            row.extent.ascent = row.extent.ascent.max(shaped.ascent / self.unit);
            row.extent.descent = row.extent.descent.max(shaped.descent / self.unit);
        }
        Some(row)
    }
}

impl Measure for Fonts<'_> {
    fn text(&self, text: &str, size: f32, weight: u16, italic: bool) -> Extent {
        let how = (Reading::Alone, script_family(text));
        let shaped = self.shaped(text, size, weight, italic, how);
        Extent {
            width: shaped.width / self.unit,
            ascent: shaped.ascent / self.unit,
            descent: shaped.descent / self.unit,
        }
    }

    fn reads_left(&self, text: &str) -> bool {
        unicode_bidi::get_base_direction(shapable(text).as_ref()) == unicode_bidi::Direction::Rtl
    }

    /// The order of a line is the page's, and so is the face of each
    /// of its parts. A right-to-left line has its first piece at its
    /// right end, and a Latin word among Hebrew words is in the body's
    /// face, as on the page. A line of one piece in one script is one
    /// label, which the painter shapes whole.
    fn line(&self, pieces: &[LinePiece<'_>], size: f32, left: bool) -> Row {
        let px = size * self.unit;
        let ordered = if px.is_finite() && px > 0.0 {
            self.ordered(pieces, size, left)
        } else {
            None
        };
        ordered.unwrap_or_else(|| left_to_right(self, pieces, size))
    }
}

/// Whether a text in a face is slanted. The faces of Arabic and of
/// Hebrew have no italic, and the page draws a word in one upright.
fn slanted(italic: bool, family: Option<&'static str>) -> bool {
    italic && family.is_none()
}

/// Shapes one line of text as the page's painter shapes a label
/// (`draw_run`): by its reading, the family by name, the weight of the
/// family that is the nearest to the one asked.
fn shape(
    fonts: &mut FontStore,
    family: &str,
    text: &str,
    size: f32,
    weight: u16,
    italic: bool,
    reading: Reading,
) -> Shaped {
    let weight = fonts.weight_for(family, Weight(weight));
    let line = crate::style::fonts::shape(fonts, text, family, size, weight.0, italic, reading);
    Shaped {
        width: line_width(&line.glyphs),
        ascent: line.ascent,
        descent: line.descent,
        weight: weight.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::model::Document;
    use crate::style::diagram::Table;
    use crate::style::theme::Theme;
    use oryx_mermaid::{BOLD, REGULAR};

    const PIE: &str = "pie title Time of a key press\n\"Layout\" : 42\n\"Paint\" : 28\n";

    fn unit(cfg: &ViewConfig) -> f32 {
        cfg.body_size * cfg.zoom * TEXT_SHARE / TEXT_SIZE
    }

    #[test]
    fn a_width_follows_the_size() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        for (text, weight, italic) in [
            ("Time of a key press, AV Wa fi", REGULAR, false),
            ("Time of a key press, AV Wa fi", BOLD, false),
            ("Time of a key press, AV Wa fi", REGULAR, true),
            ("\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}", REGULAR, false),
            ("\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd}", BOLD, false),
            ("42%", REGULAR, false),
        ] {
            let name = script_family(text).unwrap_or(&cfg.body_family);
            let alone = Reading::Alone;
            let large = shape(&mut fonts, name, text, 19.25, weight, italic, alone);
            for size in [3.1, 7.0, 11.37, 40.0] {
                let small = shape(&mut fonts, name, text, size, weight, italic, alone);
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
            assert!(label.family.is_none());
            // The title is bold.
            let wanted = if label.size > 20.0 * unit {
                BOLD
            } else {
                REGULAR
            };
            assert_eq!(label.weight, wanted);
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
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
        let outline = Kind::Pie
            .parts()
            .iter()
            .position(|p| p.name == "outline")
            .unwrap();
        let ink = Ink {
            part: outline as u16,
            author: None,
            opacity: u8::MAX,
        };
        let line = |width: f32, dash: Option<[f32; 2]>| Line {
            ink,
            width,
            dash,
            round: false,
        };
        let diagram = |scale: f32| Diagram {
            kind: Kind::Pie,
            width: 10.0,
            height: 10.0,
            scale,
            family: ViewConfig::default().body_family,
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
                round: false,
            };
            assert_eq!(diagram(1.0).stroke(&hidden, &palette), None);
        }
        let drawn = diagram(1.0).stroke(&line(2.0, None), &palette).unwrap();
        assert_eq!(Some(drawn.color), palette.line(ink));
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
            [5.0, 0.0],
            [-1.0, 2.0],
            [2.0, -1.0],
            [f32::NAN, 1.0],
            [f32::INFINITY, 1.0],
        ] {
            assert_eq!(dash(wrong), None, "{wrong:?}");
        }
        // A dash and its gap are a pixel together at least, at the
        // scale of the diagram.
        let scaled = |scale: f32, of: [f32; 2]| {
            let line = line(1.0, Some(of));
            diagram(scale).stroke(&line, &palette).unwrap().dash
        };
        assert_eq!(scaled(1.0, [0.0001, 0.0001]), None);
        assert_eq!(scaled(1.0, [0.4, 0.5]), None);
        assert_eq!(scaled(2.0, [0.25, 0.25]), Some([0.25, 0.25]));
        assert_eq!(scaled(0.05, [5.0, 6.0]), None);
        assert_eq!(scaled(0.1, [5.0, 6.0]), Some([5.0, 6.0]));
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
                    &cfg.body_family,
                    &label.text,
                    label.size,
                    label.weight,
                    false,
                    label.reading,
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
    fn a_weight_the_family_has_not_is_its_nearest() {
        // The body font of Oryx has a regular and a bold face.
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let mut weight = |asked: u16| {
            let alone = Reading::Alone;
            shape(
                &mut fonts,
                &cfg.body_family,
                "Dusk",
                14.0,
                asked,
                false,
                alone,
            )
            .weight
        };
        assert_eq!(
            [weight(REGULAR), weight(500), weight(BOLD)],
            [400, 400, 700]
        );
    }

    #[test]
    fn a_label_in_arabic_is_in_its_face_and_a_bold_one_is_bold() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let source =
            "pie\n\"<b>Bold</b> plain\" : 1\n\"\u{645}\u{631}\u{62d}\u{628}\u{627}\" : 1\n";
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
            let source = format!("pie\n\"<b>{bold}</b> {rest}\" : 1\n");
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
    fn a_cut_line_reads_in_the_direction_of_its_label() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        // Arabic words, then a line that starts with Latin letters.
        let words =
            "\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}";
        let (latin, arabic) = ("ABCDEFGH", "\u{648}\u{634}\u{643}\u{631}\u{627}");
        let cut = format!("flowchart TD\na[\"{words} {latin} {arabic}\"]\n");
        let config = "---\nconfig:\n  flowchart:\n    wrappingWidth: 130\n---\n";
        let diagram = layout(&mut fonts, &cfg, &format!("{config}{cut}"), 4_000.0).unwrap();
        let of = |text: &str| {
            let label = diagram.labels().find(|label| label.text.contains(text));
            label.unwrap_or_else(|| panic!("{text} in {:?}", diagram.shapes))
        };
        let (first, second) = (of(latin), of(arabic));
        assert_eq!(
            first.baseline, second.baseline,
            "the two words are on one line"
        );
        assert!(of(words.split(' ').next().unwrap()).baseline < first.baseline);
        assert!(
            first.x > second.x,
            "a right-to-left line starts at its right end: {} {}",
            first.x,
            second.x
        );
        // The same line alone reads from the left.
        let alone = format!("flowchart TD\na[\"{latin} {arabic}\"]\n");
        let diagram = layout(&mut fonts, &cfg, &alone, 4_000.0).unwrap();
        let labels: Vec<&Text> = diagram.labels().collect();
        assert!(labels[0].text.contains(latin) && labels[0].x < labels[1].x);
    }

    #[test]
    fn a_line_of_both_directions_has_the_order_of_the_page() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        // A bold word, then a right-to-left stretch with a comma and a
        // number, then a word: the stretch reads from its right.
        let (shalom, olam) = (
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
            "\u{5e2}\u{5d5}\u{5dc}\u{5dd}",
        );
        let source = format!("pie\n\"<b>abc</b> {shalom}, 12 {olam} def\" : 1\n");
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
        // Each part is as wide as the painter draws it, in the
        // direction its line gave it and in the face of its script: the
        // number in the Hebrew face, the last word in the body's.
        for label in &line {
            let drawn = shape(
                &mut fonts,
                label.family.unwrap_or(&cfg.body_family),
                &label.text,
                label.size,
                label.weight,
                label.italic,
                label.reading,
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
        let source = "pie\n\"<b>a</b> \u{1f44d}\u{1f3fd} b\" : 1\n";
        let diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
        assert!(diagram
            .labels()
            .any(|l| l.text.contains("\u{1f44d}\u{1f3fd}")));
    }

    #[test]
    fn a_part_is_in_the_face_of_its_script_as_on_the_page() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let hebrew = Some(crate::style::fonts::HEBREW_FAMILY);
        let (shalom, olam) = (
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
            "\u{5e2}\u{5d5}\u{5dc}\u{5dd}",
        );
        let source = format!("pie\n\"<b>Note:</b> {shalom} 10, 20 {olam} def\" : 1\n");
        let diagram = layout(&mut fonts, &cfg, &source, 4_000.0).unwrap();
        let label = |text: &str| diagram.labels().find(|l| l.text == text).unwrap();
        // A number and a comma among Hebrew words are in the Hebrew
        // face, and a Latin word in the body's.
        assert_eq!(label("10").family, hebrew);
        assert_eq!(label(", ").family, hebrew);
        assert_eq!(label("def").family, None);
        assert_eq!(label("Note:").family, None);
        // Each has the direction its line gave it.
        assert_eq!(label("10").reading, Reading::LeftToRight);
        assert_eq!(label(", ").reading, Reading::RightToLeft);
        assert_eq!(label("def").reading, Reading::LeftToRight);

        // A line of one piece in one script is one label, read alone.
        let source = format!("pie title {shalom} 10, 20 {olam}\n\"A\" : 1\n");
        let diagram = layout(&mut fonts, &cfg, &source, 4_000.0).unwrap();
        let whole = diagram.labels().find(|l| l.text.contains(shalom)).unwrap();
        assert!(whole.text.ends_with(olam));
        assert_eq!((whole.family, whole.reading), (hebrew, Reading::Alone));

        // A line of one piece in two scripts is cut at its scripts.
        let source = "pie title Tom \u{5d5} Jerry\n\"A\" : 1\n";
        let diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
        let label = |text: &str| diagram.labels().find(|l| l.text == text).unwrap();
        assert_eq!(label("Tom ").family, None);
        assert_eq!(label("Jerry").family, None);
        let and = label("\u{5d5}");
        assert_eq!((and.family, and.reading), (hebrew, Reading::RightToLeft));
        assert!(label("Tom ").x < and.x && and.x < label("Jerry").x);

        // A Latin letter with a Hebrew mark is in the body's face, and
        // a dotted circle in the face of the mark it shows.
        let source = "pie title a\u{5b8}\n\"\u{25cc}\u{5b8}\" : 1\n";
        let diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
        let label = |text: &str| diagram.labels().find(|l| l.text == text).unwrap();
        assert_eq!(label("a\u{5b8}").family, None);
        assert_eq!(label("\u{25cc}\u{5b8}").family, hebrew);

        // The faces of Hebrew and of Arabic have no italic: a word in
        // one is upright, as on the page, and a Latin word is slanted.
        let source = format!("pie title <i>{shalom}</i> <i>abc</i>\n\"A\" : 1\n");
        let diagram = layout(&mut fonts, &cfg, &source, 4_000.0).unwrap();
        let label = |text: &str| diagram.labels().find(|l| l.text == text).unwrap();
        assert!(!label(shalom).italic);
        assert!(label("abc").italic);
        let source = format!("pie title <i>{shalom}</i>\n\"A\" : 1\n");
        let diagram = layout(&mut fonts, &cfg, &source, 4_000.0).unwrap();
        assert!(!diagram.labels().find(|l| l.text == shalom).unwrap().italic);
    }

    /// A run of a line as a painter gets it: its text, its face, how it
    /// is read, and its width for a text of one pixel.
    type Drawn = (String, String, Reading, f32);

    /// The runs of a page of one line, from the left.
    fn page_line(fonts: &mut FontStore, cfg: &ViewConfig, text: &str) -> Vec<Drawn> {
        let doc = crate::doc::markdown::parse(text);
        let theme = Theme::default_dark();
        let mut media = crate::doc::images::MediaCache::offline(std::path::PathBuf::from("."));
        let page = crate::layout::layout(&doc, &theme, fonts, &mut media, cfg, 4_000.0);
        let mut runs: Vec<&TextRun> = page.runs.iter().collect();
        runs.sort_by(|a, b| a.x.total_cmp(&b.x));
        runs.iter()
            .map(|run| {
                (
                    page.run_text(&doc, run).to_string(),
                    page.run_family(run).to_string(),
                    run.reading,
                    run.width / run.size,
                )
            })
            .collect()
    }

    /// The labels of the title of a pie, from the left.
    fn title_line(fonts: &mut FontStore, cfg: &ViewConfig, text: &str) -> Vec<Drawn> {
        let source = format!("pie title {text}\n\"A\" : 1\n");
        let diagram = layout(fonts, cfg, &source, 4_000.0).unwrap();
        let baseline = diagram.labels().next().unwrap().baseline;
        let mut line: Vec<&Text> = diagram
            .labels()
            .filter(|label| label.baseline == baseline)
            .collect();
        line.sort_by(|a, b| a.x.total_cmp(&b.x));
        line.iter()
            .map(|label| {
                (
                    label.text.clone(),
                    label.family.unwrap_or(&cfg.body_family).to_string(),
                    label.reading,
                    label.width / label.size,
                )
            })
            .collect()
    }

    #[test]
    fn a_line_of_a_diagram_has_the_runs_of_the_same_line_on_the_page() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        for (name, text) in [
            // The joiner gives the letter before it its initial form,
            // the one that marks a Hijri year. In a part without the
            // joiner the letter has its isolated form.
            ("a joiner at the end", "Year 1445 \u{647}\u{200d}"),
            ("a joiner on each side", "Forms \u{200d}\u{647}\u{200d}"),
            ("a soft hyphen at the end", "Year 1445 \u{647}\u{ad}"),
            // The mark and its circle are one run, in the face of the mark.
            (
                "marks on a circle",
                "qamats \u{25cc}\u{5b8} fatha \u{25cc}\u{64e} x",
            ),
        ] {
            // The title of a pie is bold.
            let page = page_line(&mut fonts, &cfg, &format!("**{text}**"));
            let title = title_line(&mut fonts, &cfg, text);
            let shape = |line: &[Drawn]| -> Vec<(String, String, Reading)> {
                line.iter()
                    .map(|(text, family, reading, _)| (text.clone(), family.clone(), *reading))
                    .collect()
            };
            assert_eq!(shape(&title), shape(&page), "{name}");
            for (label, run) in title.iter().zip(&page) {
                assert!(
                    (label.3 - run.3).abs() < 0.001,
                    "{name}: {:?} is {} wide, and {} on the page",
                    label.0,
                    label.3,
                    run.3
                );
            }
        }
    }

    /// A glyph as a painter draws it: the byte of its line it starts
    /// at, its number in its face, the face, its left edge.
    type Glyph = (usize, u16, cosmic_text::fontdb::ID, f32);

    fn weight_of(bold: bool) -> u16 {
        if bold {
            BOLD
        } else {
            REGULAR
        }
    }

    /// The glyphs of a line of a diagram, a piece per style: its text,
    /// bold, italic.
    fn glyphs_of_a_diagram(
        fonts: &mut FontStore,
        cfg: &ViewConfig,
        pieces: &[(String, bool, bool)],
    ) -> Vec<Glyph> {
        let size = cfg.body_size;
        let measure = Fonts {
            fonts: RefCell::new(fonts),
            cfg,
            unit: 1.0,
            shaped: RefCell::default(),
            tags: RefCell::default(),
        };
        let line: Vec<LinePiece<'_>> = pieces
            .iter()
            .map(|(text, bold, italic)| LinePiece {
                text,
                weight: weight_of(*bold),
                italic: *italic,
            })
            .collect();
        let mut glyphs = Vec::new();
        let whole: String = pieces.iter().map(|piece| piece.0.as_str()).collect();
        let left = measure.reads_left(&whole);
        for part in measure.line(&line, size, left).parts {
            let (piece, bold, italic) = &pieces[part.piece];
            let text = &piece[part.bytes.clone()];
            let how = measure.how(part.tag, text);
            let weight = measure
                .shaped(text, size, weight_of(*bold), *italic, how)
                .weight;
            let family = how.1.unwrap_or(&cfg.body_family);
            let shaped = crate::style::fonts::shape(
                &mut measure.fonts.borrow_mut(),
                text,
                family,
                size,
                weight,
                slanted(*italic, how.1),
                how.0,
            );
            let before: usize = pieces[..part.piece].iter().map(|piece| piece.0.len()).sum();
            let from = before + part.bytes.start;
            let x = part.x + shaped.anchor(part.width);
            let of_part = shaped.glyphs.iter();
            glyphs.extend(of_part.map(|g| (from + g.start, g.glyph_id, g.font_id, x + g.x)));
        }
        glyphs
    }

    /// The glyphs of the same line on the page. None when the page
    /// differs from a diagram by a known line of `internal/known.md`:
    /// the letters of a word join across two of its styles.
    fn glyphs_of_the_page(
        fonts: &mut FontStore,
        cfg: &ViewConfig,
        pieces: &[(String, bool, bool)],
    ) -> Option<Vec<Glyph>> {
        use crate::doc::model::{BlockKind, Span};
        let spans = pieces.iter().map(|(text, bold, italic)| {
            let mut span = Span::plain(text.clone());
            span.bold = *bold;
            span.italic = *italic;
            span
        });
        let mut doc = crate::doc::markdown::parse("x\n");
        doc.blocks[0].kind = BlockKind::Paragraph {
            spans: spans.collect(),
        };
        let theme = Theme::default_dark();
        let mut media = crate::doc::images::MediaCache::offline(std::path::PathBuf::from("."));
        // Wider than any line, and no more: a line read right to left is
        // at the right of the page, and the steps of an `f32` grow with
        // the place.
        let page = crate::layout::layout(&doc, &theme, fonts, &mut media, cfg, 4_000.0);
        let mut glyphs = Vec::new();
        for run in &page.runs {
            if run.before > 0 || run.after > 0 {
                return None;
            }
            let crate::layout::TextRef::Model { start, .. } = run.text else {
                panic!("a run of the paragraph is of the model");
            };
            let before: usize = pieces[..run.span].iter().map(|piece| piece.0.len()).sum();
            let from = before + start as usize;
            let shaped = crate::style::fonts::shape(
                fonts,
                page.run_text(&doc, run),
                page.run_family(run),
                run.size,
                run.weight,
                run.italic,
                run.reading,
            );
            let x = run.x + shaped.anchor(run.width);
            let of_run = shaped.glyphs.iter();
            glyphs.extend(of_run.map(|g| (from + g.start, g.glyph_id, g.font_id, x + g.x)));
        }
        Some(glyphs)
    }

    /// Random lines of one to three styles, of Latin, Hebrew and Arabic
    /// words, numbers, blanks, marks with no script, combining marks,
    /// joiners and emoji: a diagram draws the glyphs the page draws for
    /// the same line, at the same places. A mark that opens a style
    /// after its base is left out: a diagram draws each style alone
    /// (`internal/known.md`).
    #[test]
    #[ignore]
    fn fuzz_line_of_a_diagram() {
        use proptest::prelude::*;
        use unicode_segmentation::GraphemeCursor;
        const ATOMS: [&[&str]; 9] = [
            &["Tom", "a", "year", "x", "fi", "e"],
            &[
                "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
                "\u{5e9}",
                "\u{5d5}",
                "\u{5d5}\u{5b0}\u{5d0}\u{5b8}\u{5d4}",
            ],
            &[
                "\u{645}\u{631}\u{62d}\u{628}\u{627}",
                "\u{647}",
                "\u{628}",
                "\u{633}\u{64e}\u{646}\u{629}",
                "\u{647}\u{640}",
            ],
            &[
                "5",
                "12",
                "1445",
                "\u{662}\u{660}\u{662}\u{664}",
                "3.5",
                "10%",
            ],
            &[" ", " ", " ", " ", "\u{a0}", "\u{2009}"],
            &[
                "-", "(", ")", ",", ".", ":", "\u{25cc}", "\u{25cc}", "\u{ab}",
            ],
            &[
                "\u{5b8}",
                "\u{5b4}",
                "\u{64e}",
                "\u{651}\u{64e}",
                "\u{650}",
                "\u{301}",
                "\u{fe0f}",
            ],
            &[
                "\u{200d}", "\u{200c}", "\u{ad}", "\u{200e}", "\u{200f}", "\u{2060}",
            ],
            &[
                "\u{1f44d}\u{1f3fd}",
                "\u{1f468}\u{200d}\u{1f469}",
                "1\u{fe0f}\u{20e3}",
            ],
        ];
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        let kind =
            prop::sample::select(vec![0usize, 0, 1, 1, 2, 2, 3, 4, 4, 4, 4, 5, 5, 6, 6, 7, 8]);
        let atoms = prop::collection::vec((kind, 0usize..60), 1..6);
        let fonts = RefCell::new(FontStore::new());
        let cfg = ViewConfig::default();
        let (lines, judged) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        proptest!(config, |(styled in prop::collection::vec((atoms, 0u8..4), 1..4))| {
            let mut pieces: Vec<(String, bool, bool)> = Vec::new();
            for (atoms, style) in &styled {
                let text: String = atoms
                    .iter()
                    .map(|(kind, at)| ATOMS[*kind][at % ATOMS[*kind].len()])
                    .collect();
                let (bold, italic) = (*style == 1, *style == 2);
                match pieces.last_mut() {
                    Some(last) if (last.1, last.2) == (bold, italic) => last.0.push_str(&text),
                    _ => pieces.push((text, bold, italic)),
                }
            }
            lines.set(lines.get() + 1);
            let line: String = pieces.iter().map(|piece| piece.0.as_str()).collect();
            let inside = |text: &str, at: usize| {
                GraphemeCursor::new(at, text.len(), true).is_boundary(text, 0) == Ok(false)
            };
            let mut from = 0;
            for (text, ..) in &pieces {
                if inside(&line, from) {
                    return Ok(());
                }
                from += text.len();
            }
            // A mark after a soft hyphen or a direction mark has no
            // base for Unicode, and has that character for the shaper.
            let astray = |(at, c): (usize, char)| {
                at > 0 && !inside(&line, at) && inside(&format!("a{c}"), 1)
            };
            if line.char_indices().any(astray) {
                return Ok(());
            }
            let fonts = &mut fonts.borrow_mut();
            let Some(page) = glyphs_of_the_page(fonts, &cfg, &pieces) else {
                return Ok(());
            };
            judged.set(judged.get() + 1);
            // What shows something, from the left of the leftmost one.
            let shown = |glyphs: Vec<Glyph>| {
                let mut glyphs = glyphs;
                glyphs.retain(|glyph| {
                    let c = line[glyph.0..].chars().next().unwrap();
                    !c.is_whitespace() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{ad}' | '\u{2060}')
                });
                let left = glyphs.iter().map(|glyph| glyph.3).fold(f32::MAX, f32::min);
                glyphs.iter_mut().for_each(|glyph| glyph.3 -= left);
                glyphs.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then(a.3.total_cmp(&b.3)));
                glyphs
            };
            let (page, diagram) = (shown(page), shown(glyphs_of_a_diagram(fonts, &cfg, &pieces)));
            let letters = |glyphs: &[Glyph]| -> Vec<_> {
                glyphs.iter().map(|glyph| (glyph.0, glyph.1, glyph.2)).collect()
            };
            prop_assert_eq!(letters(&page), letters(&diagram), "the glyphs of {:?}", &pieces);
            for (a, b) in page.iter().zip(&diagram) {
                prop_assert!(
                    (a.3 - b.3).abs() < 0.01,
                    "the glyph at byte {} is at {} on the page and at {} in a diagram, in {pieces:?}",
                    a.0, a.3, b.3
                );
            }
        });
        let (lines, judged) = (lines.get(), judged.get());
        assert!(judged * 2 > lines, "{judged} of {lines} lines are compared");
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
            "Diagram not drawn, line 2: a value cannot be negative: '-1'"
        );
        assert_eq!(
            layout(&mut fonts, &cfg, "", 800.0),
            Err(Refused::Source(Error::Empty))
        );
    }

    #[test]
    fn each_refusal_is_one_line_that_says_why() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let many = format!("pie\n{}", "\"A\" : 1\n".repeat(1_200));
        for (source, said) in [
            ("", "Diagram not drawn: the block has no diagram"),
            ("%% a note\n", "Diagram not drawn: the block has no diagram"),
            ("cake\n", "Diagram not drawn: unknown type \"cake\""),
            (
                "gantt\ntitle A\n",
                "Diagram not drawn: Oryx does not draw this type yet (gantt chart)",
            ),
            (
                &many,
                "Diagram not drawn: the diagram has 1,200 entries, the limit is 1,000",
            ),
        ] {
            let refused = layout(&mut fonts, &cfg, source, 800.0).unwrap_err();
            assert_eq!(refused.to_string(), said);
        }
        assert_eq!(
            Refused::Fault.to_string(),
            "Diagram not drawn: an error in Oryx"
        );
    }

    /// The code block of a page whose first block is a diagram's.
    fn body_of(doc: &Document) -> &CodeBody {
        let BlockKind::CodeBlock { lines, .. } = &doc.blocks[0].kind else {
            panic!("a code block");
        };
        lines
    }

    fn fenced(source: &str) -> Document {
        let source = source.trim_end_matches('\n');
        crate::doc::markdown::parse(format!("```mermaid\n{source}\n```\n"))
    }

    #[test]
    fn a_diagram_is_read_once_and_reduced_for_each_width() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let doc = fenced(PIE);
        let mut kept = Kept::default();
        let mut ask = |kept: &mut Kept, cfg: &ViewConfig, avail: f32| {
            let given = kept.diagram(&mut fonts, cfg, body_of(&doc), &doc.source, avail);
            let given = given.expect("a diagram");
            let fresh = layout(&mut fonts, cfg, PIE, avail).expect("a diagram");
            assert_eq!(*given, fresh);
            given
        };
        let whole = ask(&mut kept, &cfg, 4_000.0);
        assert!(Arc::ptr_eq(&whole, &ask(&mut kept, &cfg, 3_000.0)));
        let small = ask(&mut kept, &cfg, 300.0);
        assert!(small.width <= 300.0 && whole.width > 300.0);
        assert!(Arc::ptr_eq(&small, &ask(&mut kept, &cfg, 300.0)));
        assert!(!Arc::ptr_eq(&small, &ask(&mut kept, &cfg, 320.0)));
        assert!(Arc::ptr_eq(&whole, &ask(&mut kept, &cfg, 4_000.0)));
        assert_eq!(kept.diagrams.len(), 1);
        // Another text size or another font is another diagram.
        let zoomed = ViewConfig {
            zoom: 1.5,
            ..cfg.clone()
        };
        assert!(ask(&mut kept, &zoomed, 4_000.0).width > whole.width);
        let other = ViewConfig {
            body_family: crate::style::fonts::CODE_FAMILY.to_string(),
            ..cfg.clone()
        };
        ask(&mut kept, &other, 4_000.0);
        assert_eq!(kept.diagrams.len(), 3);
    }

    #[test]
    fn a_source_past_the_limit_is_refused_and_not_kept() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let most = Limits::default().source;
        let long = fenced(&format!("pie\n%% {}\n\"A\" : 1\n", "a".repeat(most)));
        let mut kept = Kept::default();
        let given = kept.diagram(&mut fonts, &cfg, body_of(&long), &long.source, 800.0);
        let bytes = most + "pie\n%% \n\"A\" : 1".len();
        let limit = Limit::Source { bytes, most };
        assert_eq!(given, Err(Refused::Source(Error::Limit(limit))));
        assert!(kept.diagrams.is_empty());
    }

    #[test]
    fn the_diagrams_asked_for_last_are_kept() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let docs: Vec<Document> = (0..KEPT_MOST + 1)
            .map(|at| fenced(&format!("cake{at}")))
            .collect();
        let mut kept = Kept::default();
        let mut ask = |kept: &mut Kept, at: usize| {
            let doc = &docs[at];
            let given = kept.diagram(&mut fonts, &cfg, body_of(doc), &doc.source, 800.0);
            assert!(given.is_err());
        };
        let has = |kept: &Kept, at: usize| {
            let source = format!("cake{at}");
            kept.diagrams.keys().any(|(kept, ..)| *kept == source)
        };
        for at in 0..KEPT_MOST {
            ask(&mut kept, at);
        }
        assert_eq!(kept.diagrams.len(), KEPT_MOST);
        // The first one is asked for again: it is not the oldest.
        ask(&mut kept, 0);
        ask(&mut kept, KEPT_MOST);
        assert!(kept.diagrams.len() <= KEPT_MOST / 2 + 1);
        assert!(has(&kept, 0) && has(&kept, KEPT_MOST) && has(&kept, KEPT_MOST - 1));
        assert!(!has(&kept, 1));
    }

    #[test]
    fn a_panic_under_the_layout_is_caught() {
        struct Broken;
        impl Measure for Broken {
            fn text(&self, _: &str, _: f32, _: u16, _: bool) -> Extent {
                panic!("a measurer that stops")
            }
        }
        let draw = |measure: &dyn Measure| oryx_mermaid::draw(PIE, measure, &Limits::default());
        assert_eq!(drawn(draw, &Broken), Err(Refused::Fault));
    }

    #[test]
    fn the_fonts_are_made_again_after_a_fault() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let before = layout(&mut fonts, &cfg, PIE, 4_000.0).unwrap();
        // A mark on the store: a store made again finds its math face.
        let math = fonts.math_face;
        let other = fonts.font_system.db().faces().next().unwrap().id;
        assert_ne!(other, math);
        fonts.math_face = other;
        let fault = layout_of(&mut fonts, &cfg, |measure| {
            measure.text("a text", 14.0, REGULAR, false);
            panic!("a layout that stops")
        });
        assert_eq!(fault, Err(Refused::Fault));
        assert_eq!(fonts.math_face, math);
        assert_eq!(layout(&mut fonts, &cfg, PIE, 4_000.0).unwrap(), before);
        // A source that is refused leaves the store as it is.
        fonts.math_face = other;
        assert!(layout(&mut fonts, &cfg, "cake\n", 4_000.0).is_err());
        assert_eq!(fonts.math_face, other);
    }

    #[test]
    fn the_labels_are_runs_of_side_text() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let source = "pie title <u>Under</u>\n\"A\" : 1\n";
        let diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(diagram.kind, &theme, theme.surface.background);
        let mut out = LayoutDoc::default();
        diagram.shown(&palette, &cfg.measures, (30.0, 1_000.0), 7, &mut out);
        assert_eq!(out.runs.len(), diagram.labels().count());
        let doc = Document::default();
        for (run, label) in out.runs.iter().zip(diagram.labels()) {
            assert_eq!(out.run_text(&doc, run), label.text);
            assert_eq!(out.run_family(run), cfg.body_family);
            assert_eq!(run.x, 30.0 + settled(label.x));
            assert_eq!(run.baseline, 1_000.0 + DocY::from(settled(label.baseline)));
            assert_eq!(run.color, palette.text(label.ink, label.over).unwrap());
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

    #[test]
    fn a_label_is_shown_with_its_own_run() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let source = "pie title Top\n\"One\" : 1\n\"Two\" : 2\n\"Three\" : 3\n";
        let mut diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
        // One label in two has no opacity: it has no run.
        let mut hidden = true;
        for piece in &mut diagram.shapes {
            if let Piece::Label(label) = piece {
                hidden = !hidden;
                label.ink.opacity = if hidden { 0 } else { u8::MAX };
            }
        }
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(diagram.kind, &theme, theme.surface.background);
        let mut out = LayoutDoc::default();
        // A page has other runs before those of a diagram.
        diagram.shown(&palette, &cfg.measures, (0.0, 0.0), 0, &mut out);
        let before = out.runs.len();
        let shown = diagram.shown(&palette, &cfg.measures, (0.0, 0.0), 1, &mut out);
        let doc = Document::default();
        let (mut figures, mut labels) = (0, 0);
        for shape in shown {
            match shape {
                Shown::Figure(_) => figures += 1,
                Shown::Label(label, run) => {
                    assert_eq!(label.ink.opacity, u8::MAX);
                    assert_eq!(run, before + labels);
                    assert_eq!(out.run_text(&doc, &out.runs[run]), label.text);
                    labels += 1;
                }
            }
        }
        assert_eq!(figures, diagram.figures().count());
        assert!(labels > 2 && labels == diagram.labels().count().div_ceil(2));
        assert_eq!(out.runs.len(), before + labels);
    }

    #[test]
    fn a_label_has_the_weight_its_face_has_and_each_weight_its_width() {
        // The body font of Oryx has a regular and a bold face: a label
        // of a medium weight is a regular one, for the painter too.
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let source = "pie\n\"Dusk <b>Dusk</b>\" : 1\n";
        let weighed = |fonts: &mut FontStore, regular: u16| {
            let diagram = layout_of(fonts, &cfg, |measure| {
                let mut drawing = oryx_mermaid::draw(source, measure, &Limits::default())?;
                // The same word in one size, at three weights.
                for shape in &mut drawing.shapes {
                    if let Shape::Label(label) = shape {
                        if label.weight == REGULAR {
                            label.weight = regular;
                        }
                    }
                }
                let wide = |weight| measure.text("Dusk", 14.0, weight, false).width;
                assert!(wide(BOLD) > wide(REGULAR));
                assert_eq!(wide(REGULAR), wide(500));
                Ok(drawing)
            });
            let weights = diagram.unwrap();
            weights.labels().map(|l| l.weight).collect::<Vec<u16>>()
        };
        let regular = weighed(&mut fonts, REGULAR);
        assert!(regular.contains(&REGULAR) && regular.contains(&BOLD));
        assert_eq!(weighed(&mut fonts, 500), regular);
    }

    /// The lines of finding 1 of the second read of Task 597: a name,
    /// a source, a word of the line to find its labels by, and the
    /// text of the line.
    const TWO_WAY_LINES: &[(&str, &str, &str, &str)] = &[
        (
            "a bold word and a digit",
            "pie\n\"<b>\u{5e9}\u{5dc}\u{5d1}</b> 5\" : 1\n",
            "\u{5e9}\u{5dc}\u{5d1}",
            "\u{5e9}\u{5dc}\u{5d1} 5",
        ),
        (
            "a bold word and a letter",
            "pie\n\"<b>\u{5d2}\u{5e8}\u{5e3}</b> A\" : 1\n",
            "\u{5d2}\u{5e8}\u{5e3}",
            "\u{5d2}\u{5e8}\u{5e3} A",
        ),
        (
            "a bold word, a comma, an italic word",
            "pie\n\"<b>\u{5e9}\u{5dc}\u{5d5}\u{5dd}</b>, <i>\u{5e2}\u{5d5}\u{5dc}\u{5dd}</i>\" : 1\n",
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}, \u{5e2}\u{5d5}\u{5dc}\u{5dd}",
        ),
        (
            "a bold word, a colon, a number",
            "pie\n\"<b>\u{5e9}\u{5dd}</b>: 12\" : 1\n",
            "\u{5e9}\u{5dd}",
            "\u{5e9}\u{5dd}: 12",
        ),
        (
            "a bold Latin word, then numbers among Hebrew",
            "pie\n\"<b>Note:</b> \u{5e9}\u{5dc}\u{5d5}\u{5dd} 10, 20 \u{5e2}\u{5d5}\u{5dc}\u{5dd}\" : 1\n",
            "Note:",
            "Note: \u{5e9}\u{5dc}\u{5d5}\u{5dd} 10, 20 \u{5e2}\u{5d5}\u{5dc}\u{5dd}",
        ),
        (
            "a letter between two names",
            "pie\n\"<b>Tom</b> \u{5d5} Jerry\" : 1\n",
            "Tom",
            "Tom \u{5d5} Jerry",
        ),
        (
            "the value of a pie in brackets",
            "pie showData\n\"<b>\u{5e9}\u{5dc}\u{5d5}\u{5dd}</b>\" : 12\n",
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd} [12]",
        ),
    ];

    #[test]
    fn a_line_of_two_directions_shows_its_characters_in_the_order_of_the_unicode_rule() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let mut off = Vec::new();
        for (name, source, word, text) in TWO_WAY_LINES {
            let diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
            let baseline = diagram
                .labels()
                .find(|l| l.text.contains(word))
                .unwrap()
                .baseline;
            let mut line: Vec<&Text> = diagram
                .labels()
                .filter(|l| l.baseline == baseline)
                .collect();
            line.sort_by(|a, b| a.x.total_cmp(&b.x));
            // The characters as the painter shows them from the left:
            // the glyphs of each label, by their place.
            let mut shown = String::new();
            for label in &line {
                let shaped = crate::style::fonts::shape(
                    &mut fonts,
                    &label.text,
                    label.family.unwrap_or(&cfg.body_family),
                    label.size,
                    label.weight,
                    label.italic,
                    label.reading,
                );
                let mut glyphs: Vec<_> = shaped.glyphs.iter().collect();
                glyphs.sort_by(|a, b| a.x.total_cmp(&b.x));
                for glyph in glyphs {
                    let cluster = &label.text[glyph.start..glyph.end];
                    assert_eq!(cluster.chars().count(), 1, "{name}: {cluster:?}");
                    shown.push_str(cluster);
                }
                let drawn = line_width(&shaped.glyphs);
                if (drawn - label.width).abs() > 0.01 {
                    off.push(format!(
                        "{name}: {:?} is {} wide and drawn {drawn} wide",
                        label.text, label.width
                    ));
                }
            }
            // The order the Unicode rule gives the whole line.
            let bidi = unicode_bidi::BidiInfo::new(text, None);
            let paragraph = &bidi.paragraphs[0];
            let ruled = bidi.reorder_line(paragraph, paragraph.range.clone());
            if shown != ruled {
                off.push(format!("{name}: shows {shown:?}, the rule {ruled:?}"));
            }
            for pair in line.windows(2) {
                if (pair[1].x - pair[0].x - pair[0].width).abs() > 0.01 {
                    off.push(format!(
                        "{name}: {:?} ends at {} and {:?} starts at {}",
                        pair[0].text,
                        pair[0].x + pair[0].width,
                        pair[1].text,
                        pair[1].x
                    ));
                }
            }
        }
        assert!(off.is_empty(), "{off:#?}");
    }
}
