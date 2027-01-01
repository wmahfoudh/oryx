//! The layout engine: document model in, positioned runs and rects out.
//! Pure with respect to the window: no pixels, fully testable with numbers.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cosmic_text::{
    Align, Attrs, AttrsList, Buffer, Family, Hinting, LayoutLine, LayoutRun, LayoutRunIter,
    Metrics, ShapeLine, Shaping, Style, Weight, Wrap,
};

use crate::style::fonts::line_width;

use super::diagram::{Diagram, Refused};
use super::{length_f32, metrics};
use crate::doc::frontmatter::{web_address, FrontMatter, Piece as FrontPiece, Row as FrontRow};
use crate::doc::images::MediaCache;
use crate::doc::model::{
    space_separator, AlertKind, Block, BlockKind, CodeBody, ColumnAlign, Document, Marker, Span,
    SpanImage, SpanScript,
};
use crate::layout::pool::{Job, ShapeCtx, StepKey, Work};
use crate::layout::DocY;
use crate::style::diagram::{quote_ground, Palette, Table};
use crate::style::fonts::{FontStore, Reading, BODY_FAMILY, CODE_FAMILY};
use crate::style::highlight::{SyntaxRole, LONG_LINE};
use crate::style::theme::{Rgba, Theme};

#[derive(Debug, Clone)]
pub struct ViewConfig {
    pub body_family: String,
    pub code_family: String,
    pub body_size: f32,
    pub code_size: f32,
    /// Session zoom multiplier, never persisted.
    pub zoom: f32,
    /// Stretch prose to the content width, book typography: paragraphs,
    /// list items and quote text justify, everything else keeps its
    /// natural width. The app sets it from the book preference on a book
    /// and from the markdown preference on other prose, never on a code
    /// or text file (`justify_pref` in the app).
    pub justify: bool,
    /// A comic's display state; layout reads it only when the document
    /// is a comic. The page states carry the viewport height, which the
    /// app refreshes on resize.
    pub comic: ComicFit,
    /// The file's reading direction, cycled by Ctrl+D and remembered
    /// per file.
    pub direction: DirectionMode,
    /// The layout is bound for the page export: marks that only guide a
    /// reader on screen, the page break's dashed line, are left out.
    pub print: bool,
    /// The room the line numbers need left of a file of lines, zero
    /// when they are off. The page's own margin usually holds it and
    /// nothing moves; a wider need steps the lines right by the
    /// difference. A rendered page ignores it.
    pub gutter: f32,
    /// The widest the text of a file of lines may be, in pixels, None
    /// for the page's own width: the "Text width" setting, which the
    /// app sets on a text file and in the editor of a markdown file.
    /// A cap narrower than the text centers it (`column_geometry`). A
    /// rendered page ignores it.
    pub column: Option<f32>,
    /// How high a row of text is and how far apart two blocks are. The
    /// layout keeps them for what reads it afterwards
    /// (`LayoutDoc::measures`).
    pub measures: metrics::Measures,
    /// How the front matter of a markdown file is shown. The layout
    /// keeps it for what reads a run of the block afterwards.
    pub front_matter: FrontMatterLook,
}

impl Default for ViewConfig {
    fn default() -> ViewConfig {
        ViewConfig {
            body_family: BODY_FAMILY.to_string(),
            code_family: CODE_FAMILY.to_string(),
            body_size: 22.0,
            code_size: 20.0,
            zoom: 1.0,
            justify: false,
            comic: ComicFit::Width,
            direction: DirectionMode::Auto,
            print: false,
            gutter: 0.0,
            column: None,
            measures: metrics::Measures::STANDARD,
            front_matter: FrontMatterLook::Table,
        }
    }
}

/// The per-file reading direction. Automatic reads each text block's
/// first strong character; the forced states override every text block
/// and flip a comic's two-page pairing, for manga, Arabic comics and
/// books whose text Oryx misreads. Code and tables never turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DirectionMode {
    #[default]
    Auto,
    Rtl,
    Ltr,
}

impl DirectionMode {
    /// The Ctrl+D cycle: automatic, right to left, left to right.
    pub fn step(self) -> DirectionMode {
        match self {
            DirectionMode::Auto => DirectionMode::Rtl,
            DirectionMode::Rtl => DirectionMode::Ltr,
            DirectionMode::Ltr => DirectionMode::Auto,
        }
    }
}

/// How a page shows the front matter of a markdown file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FrontMatterLook {
    /// A table of the keys and their values.
    #[default]
    Table,
    /// The lines of the file.
    Text,
    /// Nothing, for the block that is the first of the file.
    Hidden,
}

impl FrontMatterLook {
    pub const ALL: [FrontMatterLook; 3] = [
        FrontMatterLook::Table,
        FrontMatterLook::Text,
        FrontMatterLook::Hidden,
    ];

    /// The word of the settings dialog.
    pub fn label(self) -> &'static str {
        match self {
            FrontMatterLook::Table => "Table",
            FrontMatterLook::Text => "Text",
            FrontMatterLook::Hidden => "Hidden",
        }
    }

    /// The word of the settings file.
    pub fn name(self) -> &'static str {
        match self {
            FrontMatterLook::Table => "table",
            FrontMatterLook::Text => "text",
            FrontMatterLook::Hidden => "hidden",
        }
    }

    /// The look a word names.
    pub fn named(word: &str) -> Option<FrontMatterLook> {
        FrontMatterLook::ALL
            .into_iter()
            .find(|look| look.name() == word)
    }

    /// The look `by` places after this one, around at each end.
    pub fn step(self, by: i32) -> FrontMatterLook {
        let count = FrontMatterLook::ALL.len() as i32;
        let at = FrontMatterLook::ALL
            .iter()
            .position(|look| *look == self)
            .unwrap_or(0) as i32;
        FrontMatterLook::ALL[(at + by).rem_euclid(count) as usize]
    }
}

impl<'de> serde::Deserialize<'de> for FrontMatterLook {
    /// A word the settings file does not know, or a value that is no
    /// word, reads as the table. An error here would give each other
    /// setting of the file its default.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = toml::Value::deserialize(deserializer)?;
        Ok(value
            .as_str()
            .and_then(FrontMatterLook::named)
            .unwrap_or_default())
    }
}

/// How a comic shows its pages, stepped by the zoom keys: the strip
/// scales every page to the window width; the page states fit one page,
/// or the cover and then pairs, entirely inside the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ComicFit {
    Width,
    Page { height: f32 },
    Two { height: f32 },
}

/// Where a run's display text lives. A run references text instead of
/// owning it: a model reference slices its span's display text (or its
/// code line's), a side reference slices the layout's own buffer of
/// synthesized text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextRef {
    Model { start: u32, len: u32 },
    Side { start: u32, len: u32 },
}

/// One styled, positioned run of text on a single visual line. Text,
/// family and link answer through `LayoutDoc::run_text`, `run_family`
/// and `run_link`; the run itself owns no string.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    pub text: TextRef,
    pub x: f32,
    /// Top of the run's box: its line box's top, less the run's rise.
    pub y: DocY,
    /// Baseline y, used by glyph rasterization at paint.
    pub baseline: DocY,
    pub width: f32,
    pub size: f32,
    /// How far the run sits above its line: positive for a superscript
    /// or a footnote mark, negative for a subscript. Its line box starts
    /// at `y + rise`.
    pub rise: f32,
    /// The height of the run's line box, by which an aligned block tells
    /// one visual line from the next. A marker's and a code line's is
    /// the row of the run's size (`Measures::row`).
    pub line_height: f32,
    /// Id into `LayoutDoc::families`.
    pub family: u16,
    pub weight: u16,
    pub italic: bool,
    pub color: Rgba,
    /// Source position for selection, copy and links: the block index,
    /// and inside it the span index (the line index for code blocks,
    /// the flattened header-then-rows cell chain index for tables, the
    /// marker sentinel for bullets and checkmarks).
    pub block: usize,
    pub span: usize,
    /// How a reader shapes the run's text: by the direction its line
    /// gave it, or alone.
    pub reading: Reading,
    /// The run's paragraph reads right to left. False for a text that
    /// is no part of a paragraph: a marker, a label, a caption.
    pub line_rtl: bool,
    /// The bytes of the run's word before its text and after it, in the
    /// runs beside it, that its line shaped with it: a reader shapes
    /// them with the run (`LayoutDoc::run_word`). Zero for a run that
    /// holds its word, or the part of it in its face.
    pub before: u8,
    pub after: u8,
}

// A layout holds a run for each word of a justified page.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<TextRun>() == 80);

/// The model span a run indexes, through the block kind's own span
/// addressing. None for code lines, markers and synthesized spans.
///
/// Each reader of a run comes here, for each run of a screen at each
/// frame. A table's spans are one chain, the header's then the rows':
/// a span of a row is found by the start of its row, not by a walk of
/// the table.
fn model_span(doc: &Document, block: usize, span: usize) -> Option<&Span> {
    match &doc.blocks.get(block)?.kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. }
        | BlockKind::FootnoteDef { spans, .. }
        | BlockKind::Summary { spans, .. } => spans.get(span),
        BlockKind::Table { header, rows, .. } => {
            let head: usize = header.iter().map(Vec::len).sum();
            match span.checked_sub(head) {
                Some(at) => rows.span(at),
                None => header.iter().flatten().nth(span),
            }
        }
        _ => None,
    }
}

/// The display text a model reference slices: the span's text, the
/// code line's for code blocks, or the line's for a front matter.
fn model_text(doc: &Document, block: usize, span: usize) -> &str {
    match &doc.blocks[block].kind {
        BlockKind::CodeBlock { lines, .. } => lines.line(&doc.source, span),
        BlockKind::Frontmatter(matter) => matter.line(&doc.source, span),
        _ => model_span(doc, block, span)
            .map(|s| s.text(&doc.source))
            .unwrap_or(""),
    }
}

/// A decoration rectangle: panels, bars, strike lines, table grid.
/// Zero radii and zero stroke give a plain filled rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecoRect {
    pub x: f32,
    pub y: DocY,
    pub width: f32,
    pub height: DocY,
    pub color: Rgba,
    /// Radius of the two top corners.
    pub radius_top: f32,
    /// Radius of the two bottom corners.
    pub radius_bottom: f32,
    /// Outline width; 0 fills the rectangle instead.
    pub stroke: f32,
    /// Paints with anti-aliasing. Math rules join anti-aliased glyph ink
    /// at subpixel positions; panel edges stay crisp on the pixel grid.
    pub anti_alias: bool,
    /// A piece of a line drawn along a text, such as an underline: the
    /// line has a box per run, and the next box starts where this one
    /// ends.
    pub along_text: bool,
}

impl DecoRect {
    pub fn fill(x: f32, y: DocY, width: f32, height: DocY, color: Rgba) -> DecoRect {
        DecoRect {
            x,
            y,
            width,
            height,
            color,
            radius_top: 0.0,
            radius_bottom: 0.0,
            stroke: 0.0,
            anti_alias: false,
            along_text: false,
        }
    }

    pub fn rounded(self, radius_top: f32, radius_bottom: f32) -> DecoRect {
        DecoRect {
            radius_top,
            radius_bottom,
            ..self
        }
    }

    pub fn stroked(self, stroke: f32) -> DecoRect {
        DecoRect { stroke, ..self }
    }

    pub fn smooth(self) -> DecoRect {
        DecoRect {
            anti_alias: true,
            ..self
        }
    }

    pub fn along_text(self) -> DecoRect {
        DecoRect {
            along_text: true,
            ..self
        }
    }
}

#[derive(Debug, Default)]
pub struct LayoutDoc {
    pub height: DocY,
    pub runs: Vec<TextRun>,
    pub rects: Vec<DecoRect>,
    /// Placed images, blitted by paint from the media cache.
    pub images: Vec<ImagePlace>,
    /// Typeset math glyphs in the math face, painted from the raster
    /// cache by glyph id; noad positions them, shaping never sees them.
    pub math_glyphs: Vec<MathGlyph>,
    /// Coarse y buckets over runs, rects and images, so the band
    /// painter and hit testing search instead of scanning.
    index: YIndex,
    /// Heading anchor slugs and their y positions.
    pub anchors: Vec<(String, DocY)>,
    /// The link each footnote definition's number carries, back to the
    /// first reference: the block index and the `fnref:` target. The
    /// number is a marker run, so it answers here and not in the model.
    pub footnote_backs: Vec<(usize, String)>,
    /// Row bands of every table, in document order. Pagination needs
    /// them because a row is several lines that must not be split.
    pub table_rows: Vec<TableRow>,
    /// Per-line records for code blocks, ordered by block then line;
    /// `recolor_code_lines` re-shapes through them.
    pub code_lines: Vec<CodeLine>,
    /// The resolved families runs shaped with; runs carry ids.
    pub families: Vec<String>,
    /// The code face every code line is set in, family name and size
    /// with the zoom applied: the caret's seat on a line the layout
    /// holds no glyphs for shapes the line's whitespace in it.
    pub code_family: String,
    pub code_size: f32,
    /// The measures the layout was made with, set by `layout_begin`:
    /// what takes the height of a row from a run's size reads them
    /// here. Inside a pass the engine reads the settings instead, since
    /// a scratch layout has the standard ones.
    measures: metrics::Measures,
    /// How the layout shows a front matter, set by `layout_begin`: a
    /// value of the table can be a link, a line of the text is none.
    front_matter: FrontMatterLook,
    /// Synthesized display text with no model home: markers, alert
    /// titles, the commas of a front matter's list, expanded math,
    /// placeholder alts.
    /// Append-only; side references slice it.
    pub side: String,
    /// Every placed block's recorded position, whether or not its
    /// geometry is retained.
    table: BlockTable,
    /// Materialized-window bookkeeping while retention is bounded.
    window: Option<WindowState>,
    /// The checkbox square every placed task item draws, keyed by
    /// block, the click's hit targets. Outside the window's eviction:
    /// positions are exact wherever the window sits, so a recorded box
    /// stays valid until the layout itself is dropped;
    /// re-materialization re-pushes and replaces by key.
    checkboxes: Vec<TaskBox>,
}

/// One drawn checkbox: its square in document coordinates and the
/// model block it flips.
#[derive(Debug, Clone, Copy)]
pub struct TaskBox {
    pub x: f32,
    pub y: DocY,
    pub side: f32,
    pub block: u32,
}

/// Recorded placement of one order position: where the block sits and
/// how tall it is, enough to re-shape it at its recorded y or to skip
/// over it without geometry.
#[derive(Debug, Clone)]
struct BlockEntry {
    /// Model block index.
    block: u32,
    /// Region top: where the block's output begins, alert title included.
    y: DocY,
    /// Where the block's own emission splices, past any alert title; a
    /// code block's panel top.
    content_y: DocY,
    /// Emission height: the shaped kind's, or the code panel's.
    height: DocY,
    /// Quote decoration top; NaN when the block paints no quote panel.
    deco_top: DocY,
    /// What the block has under its emission, zero for most. A `mermaid`
    /// block with no diagram has the line that says why and the gap
    /// above it (`ENTRY_NOTE`). The last block of a quote's panel has the
    /// panel's pad (`ENTRY_ENDS_PANEL`), under that line.
    tail: f32,
    /// Code blocks: the line height every unwrapped line advances by,
    /// and the panel padding above the first line.
    line_height: f32,
    pad: f32,
    /// Code blocks: where a line's first glyph stands, the block's
    /// left edge past the panel padding.
    x0: f32,
    flags: u8,
}

/// The text size of the line under a `mermaid` block with no diagram, as
/// a share of the page's. A footnote has the same.
const NOTE_SIZE: f32 = 0.85;

/// The block emitted nothing: `block_metrics` answered None.
const ENTRY_SILENT: u8 = 1;
const ENTRY_CODE: u8 = 2;
/// The block opened its alert region and carries the bold title line.
const ENTRY_ALERT_TITLE: u8 = 4;
/// A `mermaid` block shown as its diagram: a code block of the model
/// with no line on the page.
const ENTRY_DRAWN: u8 = 8;
/// The line that says why a `mermaid` block has no diagram is under its
/// panel.
const ENTRY_NOTE: u8 = 16;
/// The block ends the panel of its quote.
const ENTRY_ENDS_PANEL: u8 = 32;

impl BlockEntry {
    /// The bottom of the block's own emission, decorations included:
    /// under the last block of a quote's panel, the panel's pad too.
    fn bottom(&self) -> DocY {
        self.content_y + self.height + DocY::from(self.tail)
    }
}

/// The pass's record of every placed block: y and height per order
/// position, the inverse block map, and the code lines that wrapped
/// taller than their block's shared line height. Heights are shaped,
/// never estimated, so the table stays exact wherever the window sits.
#[derive(Debug, Default)]
pub(crate) struct BlockTable {
    entries: Vec<BlockEntry>,
    /// Order position of each model block; u32::MAX until placed.
    position_of_block: Vec<u32>,
    /// `(position, line, height)` for code lines taller than the shared
    /// line height, in placement order: the exceptions that keep every
    /// line's y exact.
    tall: Vec<(u32, u32, f32)>,
    /// Beside each entry of `tall`, the extra height of its position's
    /// wrapped lines up to and including it: the sum a walk from the
    /// position's first entry would reach, added in the same order, so
    /// a line's top is one lookup and equal to the walk bit for bit.
    tall_extra: Vec<DocY>,
    /// The footnote rule's order position and y, once placed.
    notes_rule: Option<(usize, DocY)>,
    /// The pass geometry blocks were placed against, for re-shaping.
    margin: f32,
    content_width: f32,
    /// The long lines of each code position read so far, by position:
    /// what turns a unit of the position into a line or a piece of one.
    /// A position with no long line has an entry with none.
    long: Vec<LongLines>,
}

/// The lines of one code position longer than `LONG_LINE`, in order.
#[derive(Debug, Default, Clone)]
struct LongLines {
    position: u32,
    lines: Vec<Pieced>,
}

/// A line longer than `LONG_LINE`, placed as one unit per piece.
#[derive(Debug, Clone, PartialEq)]
struct Pieced {
    line: u32,
    /// The units the long lines above this one add to their position,
    /// beyond one a line: the line's first unit is `line + before`.
    before: u32,
    /// Where each piece ends, in bytes from the line's start.
    ends: Vec<u32>,
}

impl Pieced {
    fn first_unit(&self) -> usize {
        (self.line + self.before) as usize
    }

    /// The units this line and those above add beyond one a line.
    fn after(&self) -> usize {
        self.before as usize + self.ends.len() - 1
    }
}

/// A unit of a code block: a line, or one piece of a line longer than
/// `LONG_LINE`. The table, the window, the pool and the count place
/// units; a block with no long line has its lines as units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UnitPlace {
    line: usize,
    /// The piece's bytes in its line; None for a whole line.
    piece: Option<(usize, usize)>,
}

/// Where the pieces of a long line end.
fn piece_ends(line: &str) -> Vec<u32> {
    long_line_chunks(line)
        .into_iter()
        .map(|chunk| chunk.end as u32)
        .collect()
}

/// The long lines of a code body, each with its pieces.
fn long_lines_of(lines: &CodeBody, source: &str) -> Vec<Pieced> {
    let mut found = Vec::new();
    let mut before = 0_u32;
    for line in 0..lines.len() {
        if lines.line_len(line) <= LONG_LINE {
            continue;
        }
        let ends = piece_ends(lines.line(source, line));
        let added = ends.len() as u32 - 1;
        found.push(Pieced {
            line: line as u32,
            before,
            ends,
        });
        before += added;
    }
    found
}

/// Whether `long` is a map of the long lines of `lines`: each line
/// over `LONG_LINE`, in order, with pieces of 1 byte to `LONG_LINE`
/// that end on character boundaries and at the line's length. An edit
/// cuts again the pieces it touches alone, so the map of an edited
/// line is not the one `long_lines_of` reads: this is what holds.
fn long_lines_hold(lines: &CodeBody, source: &str, long: &[Pieced]) -> bool {
    let mut found = long.iter();
    let mut before = 0_u32;
    for line in 0..lines.len() {
        if lines.line_len(line) <= LONG_LINE {
            continue;
        }
        let Some(p) = found.next() else {
            return false;
        };
        let text = lines.line(source, line);
        let mut start = 0;
        let pieces = p.ends.iter().all(|&end| {
            let end = end as usize;
            let holds = end > start && end - start <= LONG_LINE && text.is_char_boundary(end);
            start = end;
            holds
        });
        if p.line as usize != line || p.before != before || !pieces || start != text.len() {
            return false;
        }
        before += p.ends.len() as u32 - 1;
    }
    found.next().is_none()
}

/// The text of one unit and its styled ranges, counted from the unit's
/// first byte.
struct UnitText<'a> {
    line: usize,
    /// The first byte of a piece in its line; None for a whole line.
    piece: Option<usize>,
    text: &'a str,
    segments: std::borrow::Cow<'a, [(Range<usize>, SyntaxRole)]>,
}

fn unit_text<'a>(
    table: &BlockTable,
    position: usize,
    unit: usize,
    lines: &'a CodeBody,
    highlights: &'a [Vec<(Range<usize>, SyntaxRole)>],
    source: &'a str,
) -> UnitText<'a> {
    let place = table.unit_place(position, unit);
    let line = lines.line(source, place.line);
    let colors: &[(Range<usize>, SyntaxRole)] = highlights.get(place.line).map_or(&[], |s| s);
    match place.piece {
        None => UnitText {
            line: place.line,
            piece: None,
            text: line,
            segments: std::borrow::Cow::Borrowed(colors),
        },
        Some((start, end)) => UnitText {
            line: place.line,
            piece: Some(start),
            text: &line[start..end],
            segments: std::borrow::Cow::Owned(segments_within(colors, &(start..end))),
        },
    }
}

impl BlockTable {
    /// Reads the long lines of a code position, once. The pool asks
    /// ahead of the pass, the pass when it opens the block.
    fn read_long(&mut self, doc: &Document, position: usize, block: usize) {
        let at = self
            .long
            .partition_point(|l| (l.position as usize) < position);
        if self
            .long
            .get(at)
            .is_some_and(|l| l.position as usize == position)
        {
            return;
        }
        let lines = match &doc.blocks[block].kind {
            BlockKind::CodeBlock { lines, .. } => long_lines_of(lines, &doc.source),
            _ => Vec::new(),
        };
        self.long.insert(
            at,
            LongLines {
                position: position as u32,
                lines,
            },
        );
    }

    /// Follows an edit that put the lines `new` where the lines `old`
    /// were: the long lines below move with the lines, and the pieces
    /// the edit touches are cut again, they alone. `edit` is the new
    /// text's bytes in the source. Answers how many units at the start
    /// of the touched lines and how many at their end the edit left as
    /// they were: the pieces of a long line that end at or before the
    /// edit, and those that start at or after it.
    ///
    /// The text of the touched pieces is one stretch (`cut_stretch`).
    /// A stretch shorter than `SHORT_STRETCH` is cut with the kept
    /// piece before it, else with the one after, so a deletion leaves
    /// no row of a few characters. A line with no kept piece is cut
    /// from its start, as a pass cuts it.
    fn edit_long(
        &mut self,
        lines: &CodeBody,
        source: &str,
        position: usize,
        old: &Range<usize>,
        new: &Range<usize>,
        edit: &Range<usize>,
    ) -> (usize, usize) {
        let at = self
            .long
            .partition_point(|l| (l.position as usize) < position);
        let Some(long) = self
            .long
            .get_mut(at)
            .filter(|l| l.position as usize == position)
        else {
            return (0, 0);
        };
        let list = &mut long.lines;
        let lo = list.partition_point(|p| (p.line as usize) < old.start);
        let hi = list.partition_point(|p| (p.line as usize) < old.end);
        let delta = new.len() as i64 - old.len() as i64;
        for p in &mut list[hi..] {
            p.line = (p.line as i64 + delta) as u32;
        }

        // The pieces the edit left as they were, as their ends in the
        // new lines. The first touched line starts where it did, so a
        // piece of it that ends at or before the edit has its bytes.
        // The last touched line ends with the same bytes after the
        // edit, so a piece of it that starts in them has its bytes
        // too, as far from the line's end as before.
        let touched = (!old.is_empty() && !new.is_empty() && new.end <= lines.len())
            .then(|| Some((lines.line_range(new.start)?, lines.line_range(new.end - 1)?)))
            .flatten()
            .filter(|(first, last)| {
                first.start <= edit.start
                    && edit.start <= first.end
                    && last.start <= edit.end
                    && edit.start <= edit.end
            });
        let mut head: Vec<u32> = Vec::new();
        let mut tail: Vec<u32> = Vec::new();
        // Where the first piece of `tail` starts.
        let mut tail_start = None;
        if let Some((first, last)) = &touched {
            let before_edit = edit.start - first.start;
            // A line break written at the very end of the text is past
            // the last line: the line table has no row after it. No
            // byte of the line follows the edit then.
            let after_edit = last.end.saturating_sub(edit.end);
            let was = &list[lo..hi];
            let old_first = was.first().filter(|p| p.line as usize == old.start);
            let old_last = was.last().filter(|p| p.line as usize + 1 == old.end);
            if let Some(p) = old_first {
                head.extend(
                    p.ends
                        .iter()
                        .take_while(|&&end| end as usize <= before_edit),
                );
            }
            let old_len = old_last.map_or(0, |p| p.ends[p.ends.len() - 1] as usize);
            // What the edit removed of a line that is both the first
            // and the last lies between the two kept parts.
            let apart = old.len() > 1 || before_edit + after_edit <= old_len;
            if let (Some(p), true) = (old_last, after_edit <= old_len && apart) {
                let kept_from = old_len - after_edit;
                let from = match kept_from {
                    0 => 0,
                    _ => p.ends.partition_point(|&end| (end as usize) < kept_from) + 1,
                };
                let moved = last.len() as i64 - old_len as i64;
                if from < p.ends.len() {
                    let start = match from {
                        0 => 0,
                        _ => p.ends[from - 1],
                    };
                    tail_start = Some((start as i64 + moved) as usize);
                    tail.extend(
                        p.ends[from..]
                            .iter()
                            .map(|&end| (end as i64 + moved) as u32),
                    );
                }
            }
        }

        let mut same = (0, 0);
        let mut fresh: Vec<Pieced> = Vec::new();
        for line in new.clone() {
            if line >= lines.len() || lines.line_len(line) <= LONG_LINE {
                continue;
            }
            let text = lines.line(source, line);
            let (is_first, is_last) = (line == new.start, line + 1 == new.end);
            let mut before = if is_first {
                std::mem::take(&mut head)
            } else {
                Vec::new()
            };
            let mut after = if is_last {
                std::mem::take(&mut tail)
            } else {
                Vec::new()
            };
            let mut from = before.last().map_or(0, |&end| end as usize);
            let mut to = match tail_start {
                Some(start) if is_last => start,
                _ => text.len(),
            };
            // A line with no kept piece is cut as a pass cuts it; one
            // whose only kept piece goes to a short stretch is not.
            let fresh_line = before.is_empty() && after.is_empty();
            if (1..SHORT_STRETCH).contains(&(to - from)) {
                if before.pop().is_some() {
                    from = before.last().map_or(0, |&end| end as usize);
                } else if !after.is_empty() {
                    to = after.remove(0) as usize;
                }
            }
            let ends = if fresh_line {
                piece_ends(text)
            } else {
                if is_first {
                    same.0 = before.len();
                }
                if is_last {
                    same.1 = after.len();
                }
                before.extend(cut_stretch(text, from..to));
                before.append(&mut after);
                before
            };
            fresh.push(Pieced {
                line: line as u32,
                before: 0,
                ends,
            });
        }

        list.splice(lo..hi, fresh);
        let mut before = match lo.checked_sub(1) {
            Some(above) => list[above].after() as u32,
            None => 0,
        };
        for p in &mut list[lo..] {
            p.before = before;
            before += p.ends.len() as u32 - 1;
        }
        same
    }

    /// The long lines of a position, none before `read_long`.
    fn long_of(&self, position: usize) -> &[Pieced] {
        let at = self
            .long
            .partition_point(|l| (l.position as usize) < position);
        match self.long.get(at) {
            Some(l) if l.position as usize == position => &l.lines,
            _ => &[],
        }
    }

    /// The first unit of line `line` of a position. A line past the
    /// last answers the position's unit count.
    fn unit_of(&self, position: usize, line: usize) -> usize {
        let long = self.long_of(position);
        let above = long.partition_point(|p| (p.line as usize) < line);
        match above {
            0 => line,
            n => line + long[n - 1].after(),
        }
    }

    /// The unit holding byte `byte` of a line; a byte at a piece's end
    /// belongs to the next piece, and past the last to the last.
    fn unit_of_byte(&self, position: usize, line: usize, byte: usize) -> usize {
        let long = self.long_of(position);
        let at = long.partition_point(|p| (p.line as usize) < line);
        match long.get(at) {
            Some(p) if p.line as usize == line => {
                let piece = p.ends.partition_point(|&end| end as usize <= byte);
                p.first_unit() + piece.min(p.ends.len() - 1)
            }
            _ => self.unit_of(position, line),
        }
    }

    /// The line a unit belongs to and, in a long line, its bytes.
    fn unit_place(&self, position: usize, unit: usize) -> UnitPlace {
        let long = self.long_of(position);
        let upto = long.partition_point(|p| p.first_unit() <= unit);
        let Some(p) = upto.checked_sub(1).map(|i| &long[i]) else {
            return UnitPlace {
                line: unit,
                piece: None,
            };
        };
        let piece = unit - p.first_unit();
        if piece < p.ends.len() {
            let start = match piece {
                0 => 0,
                k => p.ends[k - 1] as usize,
            };
            return UnitPlace {
                line: p.line as usize,
                piece: Some((start, p.ends[piece] as usize)),
            };
        }
        UnitPlace {
            line: unit - p.after(),
            piece: None,
        }
    }

    fn push(&mut self, block: usize, entry: BlockEntry) {
        if self.position_of_block.len() <= block {
            self.position_of_block.resize(block + 1, u32::MAX);
        }
        self.position_of_block[block] = self.entries.len() as u32;
        self.entries.push(entry);
    }

    /// Backfills what only the end of the block knows: its shaped height
    /// and, when quoted, its decoration top and the pad its panel ends
    /// with.
    fn finish(&mut self, height: DocY, deco_top: DocY, panel_pad: Option<f32>) {
        let entry = self.entries.last_mut().expect("a block was placed");
        entry.height = height;
        entry.deco_top = deco_top;
        if let Some(pad) = panel_pad {
            entry.tail += pad;
            entry.flags |= ENTRY_ENDS_PANEL;
        }
    }

    /// Records the line under the panel of the block being placed.
    fn push_note(&mut self, height: f32) {
        let entry = self.entries.last_mut().expect("a block was placed");
        entry.tail = height;
        entry.flags |= ENTRY_NOTE;
    }

    /// Records a code line taller than its block's line height. The
    /// lines of a position arrive in order.
    fn push_tall(&mut self, position: usize, line: u32, height: f32) {
        let before = match self.tall.last() {
            Some(&(p, _, _)) if p as usize == position => {
                self.tall_extra.last().copied().unwrap_or(0.0)
            }
            _ => 0.0,
        };
        let extra = before + (DocY::from(height) - DocY::from(self.entries[position].line_height));
        self.tall.push((position as u32, line, height));
        self.tall_extra.push(extra);
    }

    /// The sums of `tall_extra` again from entry `from` of the list to
    /// the end of that entry's position, after the entries moved.
    fn resum_tall(&mut self, from: usize) {
        let Some(&(position, _, _)) = self.tall.get(from) else {
            return;
        };
        let line_height = self.entries[position as usize].line_height;
        let mut extra = match from.checked_sub(1) {
            Some(prev) if self.tall[prev].0 == position => self.tall_extra[prev],
            _ => 0.0,
        };
        for k in from..self.tall.len() {
            if self.tall[k].0 != position {
                break;
            }
            extra += DocY::from(self.tall[k].2) - DocY::from(line_height);
            self.tall_extra[k] = extra;
        }
    }

    /// Whether each stored sum equals the walk from its position's
    /// first entry, bit for bit, and the lines of a position rise.
    fn tall_sums_hold(&self) -> bool {
        if self.tall.len() != self.tall_extra.len() {
            return false;
        }
        let mut extra: DocY = 0.0;
        let mut prev: Option<(u32, u32)> = None;
        for (k, &(position, line, height)) in self.tall.iter().enumerate() {
            match prev {
                Some((p, l)) if p == position => {
                    if l >= line {
                        return false;
                    }
                }
                _ => extra = 0.0,
            }
            extra += DocY::from(height) - DocY::from(self.entries[position as usize].line_height);
            if extra.to_bits() != self.tall_extra[k].to_bits() {
                return false;
            }
            prev = Some((position, line));
        }
        true
    }

    /// The extra height of the wrapped lines of `position` above
    /// `line`, and how many of the position's entries they are.
    fn extra_above(&self, position: usize, line: usize) -> (DocY, usize) {
        let p = position as u32;
        let lo = self.tall.partition_point(|&(tp, _, _)| tp < p);
        let above = self.tall[lo..].partition_point(|&(tp, l, _)| tp == p && (l as usize) < line);
        let extra = match above {
            0 => 0.0,
            n => self.tall_extra[lo + n - 1],
        };
        (extra, above)
    }

    /// This position's slice of the tall-line exceptions.
    fn tall_of(&self, position: usize) -> &[(u32, u32, f32)] {
        let position = position as u32;
        let lo = self.tall.partition_point(|&(p, _, _)| p < position);
        let hi = self.tall.partition_point(|&(p, _, _)| p <= position);
        &self.tall[lo..hi]
    }

    /// The recorded top of unit `unit`, reproducing the placement
    /// arithmetic bit for bit: the shared advance in closed form, plus
    /// the wrapped units' extra heights as the pass accumulated them.
    fn unit_top(&self, position: usize, unit: usize) -> DocY {
        let entry = &self.entries[position];
        let (extra, _) = self.extra_above(position, unit);
        code_line_y(
            entry.content_y + DocY::from(entry.pad),
            unit,
            entry.line_height,
            extra,
        )
    }

    /// The recorded top of line `line`: its first unit's.
    fn code_line_top(&self, position: usize, line: usize) -> DocY {
        self.unit_top(position, self.unit_of(position, line))
    }
}

/// A code line's top from the panel's first-line base: one shared
/// expression, so placement, the table and re-entry agree bit for bit.
fn code_line_y(base: DocY, line: usize, line_height: f32, extra: DocY) -> DocY {
    base + line as DocY * DocY::from(line_height) + extra
}

/// Materialized positions while retention is bounded: a contiguous
/// range from `start`, with cumulative element ends per position.
#[derive(Debug, Default)]
struct WindowState {
    start: usize,
    marks: std::collections::VecDeque<PosMarks>,
}

/// One materialized position's cumulative element ends in the layout's
/// vectors and, for a code block, the materialized line range.
#[derive(Debug, Clone)]
struct PosMarks {
    runs: usize,
    rects: usize,
    images: usize,
    math: usize,
    rows: usize,
    code: usize,
    lines: Range<usize>,
}

impl PosMarks {
    fn of(lay: &LayoutDoc, lines: Range<usize>) -> PosMarks {
        PosMarks {
            runs: lay.runs.len(),
            rects: lay.rects.len(),
            images: lay.images.len(),
            math: lay.math_glyphs.len(),
            rows: lay.table_rows.len(),
            code: lay.code_lines.len(),
            lines,
        }
    }

    fn zero() -> PosMarks {
        PosMarks {
            runs: 0,
            rects: 0,
            images: 0,
            math: 0,
            rows: 0,
            code: 0,
            lines: 0..0,
        }
    }
}

impl LayoutDoc {
    /// The measures the layout was made with.
    pub fn measures(&self) -> metrics::Measures {
        self.measures
    }

    /// A run's display text. Every consumer reads through this, so the
    /// run itself is free to reference the model instead of owning a
    /// copy.
    pub fn run_text<'a>(&'a self, doc: &'a Document, run: &'a TextRun) -> &'a str {
        match run.text {
            TextRef::Side { start, len } => &self.side[start as usize..(start + len) as usize],
            TextRef::Model { start, len } => {
                let base = model_text(doc, run.block, run.span);
                &base[start as usize..(start + len) as usize]
            }
        }
    }

    /// The whole display text of the span a model reference slices, the
    /// run's own bytes included: the highlight boxes and the match
    /// anchors read past a run's visible end into the whitespace layout
    /// trimmed there. Empty for a side reference.
    pub fn span_text<'a>(&self, doc: &'a Document, run: &TextRun) -> &'a str {
        match run.text {
            TextRef::Side { .. } => "",
            TextRef::Model { .. } => model_text(doc, run.block, run.span),
        }
    }

    /// The text a reader shapes for a run, and the run's bytes in it:
    /// the run's text with the letters of its word that are in the runs
    /// beside it, `before` bytes and `after` bytes. The shaper then
    /// gives the run's letters the forms they have in the line, where
    /// an Arabic letter joins the letter of the next span.
    ///
    /// A side run has these letters around its own in the side buffer.
    /// A model run has them in its span's text, then in the spans
    /// before and after: the layout joins two pieces of the model only
    /// when they are of one span or of two spans that follow each
    /// other. A text that the model lacks is left out.
    pub fn run_word<'a>(
        &'a self,
        doc: &'a Document,
        run: &TextRun,
    ) -> (std::borrow::Cow<'a, str>, Range<usize>) {
        use std::borrow::Cow;
        let (before, after) = (run.before as usize, run.after as usize);
        let (start, len) = match run.text {
            TextRef::Side { start, len } => {
                let (start, len) = (start as usize, len as usize);
                let text = &self.side[start - before..start + len + after];
                return (Cow::Borrowed(text), before..before + len);
            }
            TextRef::Model { start, len } => (start as usize, len as usize),
        };
        let base = model_text(doc, run.block, run.span);
        let end = start + len;
        if before <= start && end + after <= base.len() {
            return (
                Cow::Borrowed(&base[start - before..end + after]),
                before..before + len,
            );
        }
        // The letters go on in the spans beside this one.
        let mut head: Vec<&str> = Vec::new();
        let mut need = before.saturating_sub(start);
        let mut span = run.span;
        while need > 0 && span > 0 {
            span -= 1;
            let text = model_span(doc, run.block, span).map_or("", |s| s.text(&doc.source));
            let Some(tail) = text.get(text.len().saturating_sub(need)..) else {
                break;
            };
            if tail.is_empty() {
                break;
            }
            head.push(tail);
            need -= tail.len();
        }
        let mut word = String::with_capacity(before + len + after);
        word.extend(head.iter().rev().copied());
        let inside = before.min(start);
        word.push_str(base.get(start - inside..start).unwrap_or(""));
        let own = word.len()..word.len() + len;
        let reach = (end + after).min(base.len());
        word.push_str(&base[start..end]);
        word.push_str(base.get(end..reach).unwrap_or(""));
        let mut need = end + after - reach;
        let mut span = run.span;
        while need > 0 {
            span += 1;
            let text = model_span(doc, run.block, span).map_or("", |s| s.text(&doc.source));
            let Some(lead) = text.get(..need.min(text.len())) else {
                break;
            };
            if lead.is_empty() {
                break;
            }
            word.push_str(lead);
            need -= lead.len();
        }
        (Cow::Owned(word), own)
    }

    /// The resolved family a run shaped with.
    pub fn run_family<'a>(&'a self, run: &'a TextRun) -> &'a str {
        &self.families[run.family as usize]
    }

    /// A run's link target, resolved through the model span the run
    /// indexes; synthesized runs carry none.
    pub fn run_link<'a>(&'a self, doc: &'a Document, run: &'a TextRun) -> Option<&'a str> {
        if run.span == usize::MAX {
            return self
                .footnote_backs
                .iter()
                .find(|(block, _)| *block == run.block)
                .map(|(_, target)| target.as_str());
        }
        if let BlockKind::Frontmatter(matter) = &doc.blocks.get(run.block)?.kind {
            let TextRef::Model { start, .. } = run.text else {
                return None;
            };
            return (self.front_matter != FrontMatterLook::Text)
                .then(|| matter.link_at(&doc.source, run.span, start as usize))
                .flatten();
        }
        model_span(doc, run.block, run.span)?.link.as_deref()
    }

    /// The expansion of the abbreviation under (`x`, `y`), if a run
    /// standing for one sits there.
    pub fn abbr_at<'a>(&'a self, doc: &'a Document, x: f32, y: DocY) -> Option<&'a str> {
        let (head, tail) = self.runs_in(y, y);
        self.runs[head]
            .iter()
            .chain(&self.runs[tail])
            .find_map(|r| {
                let inside = x >= r.x
                    && x <= r.x + r.width
                    && y >= r.y
                    && y <= r.y + DocY::from(self.measures.row(r.size));
                if !inside {
                    return None;
                }
                model_span(doc, r.block, r.span)?.abbr(doc)
            })
    }

    /// The id of a family in this layout's table, interned on first use.
    /// The resolved families of a document number a handful, so a scan
    /// beats a map.
    pub(crate) fn family_id(&mut self, name: &str) -> u16 {
        if let Some(index) = self.families.iter().position(|f| f == name) {
            return index as u16;
        }
        self.families.push(name.to_string());
        (self.families.len() - 1) as u16
    }

    /// Appends synthesized text to the side buffer and answers its
    /// reference.
    pub(crate) fn side_ref(&mut self, text: &str) -> TextRef {
        let start = self.side.len() as u32;
        self.side.push_str(text);
        TextRef::Side {
            start,
            len: text.len() as u32,
        }
    }

    /// Drains a step's scratch into the document with every position
    /// dropped by `top` and every carried run index shifted behind the
    /// existing elements. Height stays the caller's: the pass owns the
    /// cursor. The scratch comes back empty for reuse.
    /// Adopts another layout's side buffer and family table, answering
    /// the side offset and the id remap its runs need before they join
    /// this layout's vector.
    pub(crate) fn merge_refs(&mut self, other: &mut LayoutDoc) -> (u32, Vec<u16>) {
        let side_base = self.side.len() as u32;
        let family_map: Vec<u16> = other
            .families
            .iter()
            .map(|name| {
                if let Some(index) = self.families.iter().position(|f| f == name) {
                    index as u16
                } else {
                    self.families.push(name.clone());
                    (self.families.len() - 1) as u16
                }
            })
            .collect();
        self.side.push_str(&other.side);
        other.side.clear();
        other.families.clear();
        (side_base, family_map)
    }

    pub fn splice(&mut self, scratch: &mut LayoutDoc, top: DocY) {
        let base_runs = self.runs.len();
        let (side_base, family_map) = self.merge_refs(scratch);
        self.runs.extend(scratch.runs.drain(..).map(|mut run| {
            run.y += top;
            run.baseline += top;
            if let TextRef::Side { start, .. } = &mut run.text {
                *start += side_base;
            }
            run.family = family_map[run.family as usize];
            run
        }));
        self.rects.extend(scratch.rects.drain(..).map(|mut rect| {
            rect.y += top;
            rect
        }));
        self.images
            .extend(scratch.images.drain(..).map(|mut image| {
                image.y += top;
                image
            }));
        self.math_glyphs
            .extend(scratch.math_glyphs.drain(..).map(|mut g| {
                g.y += top;
                g.top += top;
                g.bottom += top;
                g
            }));
        self.anchors
            .extend(scratch.anchors.drain(..).map(|mut anchor| {
                anchor.1 += top;
                anchor
            }));
        for back in scratch.footnote_backs.drain(..) {
            if !self.footnote_backs.iter().any(|(b, _)| *b == back.0) {
                self.footnote_backs.push(back);
            }
        }
        self.table_rows
            .extend(scratch.table_rows.drain(..).map(|mut row| {
                row.top += top;
                row.bottom += top;
                row
            }));
        self.code_lines
            .extend(scratch.code_lines.drain(..).map(|mut line| {
                line.runs = line.runs.start + base_runs..line.runs.end + base_runs;
                line.y0 += top;
                line
            }));
        for mut tb in scratch.checkboxes.drain(..) {
            tb.y += top;
            self.push_checkbox(tb);
        }
        scratch.height = 0.0;
    }

    /// Records a task item's checkbox square, replacing the block's
    /// earlier record when re-materialization shapes it again.
    fn push_checkbox(&mut self, tb: TaskBox) {
        match self.checkboxes.iter_mut().find(|c| c.block == tb.block) {
            Some(slot) => *slot = tb,
            None => self.checkboxes.push(tb),
        }
    }

    /// The task block whose checkbox square holds the point, a small
    /// halo included so the square is easy to hit.
    pub fn checkbox_at(&self, x: f32, y: DocY) -> Option<usize> {
        let pad = 2.0;
        self.checkboxes
            .iter()
            .find(|c| {
                x >= c.x - pad
                    && x <= c.x + c.side + pad
                    && y >= c.y - DocY::from(pad)
                    && y <= c.y + DocY::from(c.side) + DocY::from(pad)
            })
            .map(|c| c.block as usize)
    }

    /// Drops the materialized window so the next slide refills the
    /// band from the model at its recorded positions: the cost of a
    /// far scroll jump, paid when the model changed without its
    /// geometry moving, which is the checkbox flip. False when the
    /// layout is not windowed; the caller restarts instead.
    pub fn rematerialize(&mut self) -> bool {
        let Some(window) = self.window.as_ref() else {
            return false;
        };
        let start = window.start;
        self.window_clear(start);
        true
    }
}

/// One typeset math glyph: the math face at an absolute position. `y` is
/// the glyph's baseline in document coordinates; paint rasterizes by
/// glyph id through the swash cache. `top` and `bottom` are the whole
/// equation's vertical extent, shared by every glyph of one equation, so
/// pagination can treat the equation as an unbreakable band; `ch` is the
/// character the glyph renders when one exists, which is what the PDF
/// export writes into its ToUnicode map.
#[derive(Debug, Clone, PartialEq)]
pub struct MathGlyph {
    pub glyph: u16,
    pub x: f32,
    pub y: DocY,
    pub size: f32,
    pub ch: Option<char>,
    pub top: DocY,
    pub bottom: DocY,
    /// The left and right edges of the formula's box, as `top` and
    /// `bottom` are its vertical edges: a table's measuring pass and the
    /// alignment of a line read them, a space or a phantom that opens or
    /// ends the formula counted.
    pub left: f32,
    pub right: f32,
    pub color: crate::style::theme::Rgba,
    pub block: usize,
}

impl MathGlyph {
    /// The vertical extent the glyph's ink lies in, for the index and
    /// the paint of a strip: its formula's box, which holds a sized
    /// delimiter and a display operator whole, and a margin around the
    /// baseline for a glyph whose ink passes the box.
    pub fn ink(&self) -> (DocY, DocY) {
        (
            self.top.min(self.y - DocY::from(1.2 * self.size)),
            self.bottom.max(self.y + DocY::from(0.6 * self.size)),
        )
    }
}

/// One table row's vertical band, stripe and padding included.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableRow {
    pub block: usize,
    pub top: DocY,
    pub bottom: DocY,
}

/// One laid-out code line: the runs it produced and the inputs to
/// re-shape it, so arriving highlights recolor in place without a
/// relayout. Code runs differ only by color across syntax roles, so
/// re-shaping a line never moves anything.
#[derive(Debug, Clone, PartialEq)]
pub struct CodeLine {
    pub block: usize,
    pub line: usize,
    /// The record's bytes in its line: the whole line, or one piece of
    /// a line longer than `LONG_LINE`.
    pub bytes: Range<usize>,
    /// The record's unit in its block's position.
    unit: usize,
    /// Whether the record is a piece of a line longer than `LONG_LINE`.
    piece: bool,
    pub(crate) runs: Range<usize>,
    pub(crate) x0: f32,
    pub(crate) y0: DocY,
    pub(crate) size: f32,
    line_height: f32,
    pub(crate) wrap_width: f32,
    /// The rows of a record that wraps, from the top. Empty for a
    /// record of one row, which has the record's top and its bytes.
    pub(crate) rows: Vec<CodeRow>,
}

/// One row of a code line that wraps, as the shaper cut it. The runs
/// of a row leave out the blanks that end it, and a row of blanks alone
/// has no run: the caret reads the rows here.
#[derive(Debug, Clone, PartialEq)]
pub struct CodeRow {
    /// The row's top, under the top of its record.
    pub(crate) top: f32,
    /// The bytes of the line that the row's glyphs hold, its blanks
    /// among them. The shaper gives no glyph to a blank it wraps at:
    /// such a blank is between two rows. A row with no glyph is empty,
    /// at the end of the row before it.
    pub(crate) bytes: Range<u32>,
}

/// Height of one index bucket in layout units.
const BUCKET_H: DocY = 512.0;

/// Coarse y buckets over the layout's element vectors. Filled in append
/// order behind a watermark; queries answer with a conservative indexed
/// range plus the unindexed tail, so a stale index can never miss an
/// element, only cost a longer linear tail.
#[derive(Debug, Default)]
pub struct YIndex {
    runs: Buckets,
    rects: Buckets,
    images: Buckets,
    math: Buckets,
}

/// Per bucket, the first and last element index touching it, and the
/// watermark below which elements are noted.
#[derive(Debug, Default)]
struct Buckets {
    spans: Vec<Option<(usize, usize)>>,
    indexed: usize,
}

impl Buckets {
    fn note(&mut self, index: usize, y0: DocY, y1: DocY) {
        let b0 = (y0.max(0.0) / BUCKET_H) as usize;
        let b1 = (y1.max(y0).max(0.0) / BUCKET_H) as usize;
        if self.spans.len() <= b1 {
            self.spans.resize(b1 + 1, None);
        }
        for entry in &mut self.spans[b0..=b1] {
            *entry = Some(match *entry {
                Some((first, last)) => (first.min(index), last.max(index)),
                None => (index, index),
            });
        }
    }

    fn query(&self, y0: DocY, y1: DocY, len: usize) -> (Range<usize>, Range<usize>) {
        let tail = self.indexed.min(len)..len;
        if self.spans.is_empty() {
            return (0..0, tail);
        }
        let top = self.spans.len() - 1;
        let b0 = ((y0.max(0.0) / BUCKET_H) as usize).min(top);
        let b1 = ((y1.max(y0).max(0.0) / BUCKET_H) as usize).min(top);
        let (mut first, mut last) = (usize::MAX, 0usize);
        for entry in self.spans[b0..=b1].iter().flatten() {
            first = first.min(entry.0);
            last = last.max(entry.1);
        }
        let head = if first == usize::MAX {
            0..0
        } else {
            first..last + 1
        };
        (head, tail)
    }

    fn clear(&mut self) {
        self.spans.clear();
        self.indexed = 0;
    }
}

impl LayoutDoc {
    /// Extends the index over elements appended since the last call.
    pub fn index_more(&mut self) {
        let measures = self.measures;
        let index = &mut self.index;
        for (i, run) in self.runs.iter().enumerate().skip(index.runs.indexed) {
            index
                .runs
                .note(i, run.y, run.y + DocY::from(measures.row(run.size)));
        }
        index.runs.indexed = self.runs.len();
        for (i, rect) in self.rects.iter().enumerate().skip(index.rects.indexed) {
            index.rects.note(i, rect.y, rect.y + rect.height);
        }
        index.rects.indexed = self.rects.len();
        for (i, image) in self.images.iter().enumerate().skip(index.images.indexed) {
            index
                .images
                .note(i, image.y, image.y + DocY::from(image.height));
        }
        index.images.indexed = self.images.len();
        for (i, g) in self.math_glyphs.iter().enumerate().skip(index.math.indexed) {
            let (top, bottom) = g.ink();
            index.math.note(i, top, bottom);
        }
        index.math.indexed = self.math_glyphs.len();
    }

    /// Index ranges whose union holds every run touching `[y0, y1]`:
    /// the indexed head range and the unindexed tail.
    pub fn runs_in(&self, y0: DocY, y1: DocY) -> (Range<usize>, Range<usize>) {
        self.index.runs.query(y0, y1, self.runs.len())
    }

    /// As `runs_in`, over the decoration rectangles.
    pub fn rects_in(&self, y0: DocY, y1: DocY) -> (Range<usize>, Range<usize>) {
        self.index.rects.query(y0, y1, self.rects.len())
    }

    /// As `runs_in`, over the placed images.
    pub fn images_in(&self, y0: DocY, y1: DocY) -> (Range<usize>, Range<usize>) {
        self.index.images.query(y0, y1, self.images.len())
    }

    /// As `runs_in`, over the typeset math glyphs.
    pub fn math_in(&self, y0: DocY, y1: DocY) -> (Range<usize>, Range<usize>) {
        self.index.math.query(y0, y1, self.math_glyphs.len())
    }

    /// Link target under a point in document coordinates, if any.
    /// The hit box of a run spans its full line height. The index keeps
    /// this a search; it runs on every mouse move.
    pub fn link_at<'a>(&'a self, doc: &'a Document, x: f32, y: DocY) -> Option<&'a str> {
        let (head, tail) = self.runs_in(y, y);
        let run_hit = self.runs[head]
            .iter()
            .chain(&self.runs[tail])
            .find_map(|r| {
                let target = self.run_link(doc, r)?;
                let inside = x >= r.x
                    && x <= r.x + r.width
                    && y >= r.y
                    && y <= r.y + DocY::from(self.measures.row(r.size));
                inside.then_some(target)
            });
        run_hit.or_else(|| {
            let (head, tail) = self.images_in(y, y);
            self.images[head]
                .iter()
                .chain(&self.images[tail])
                .find_map(|i| {
                    let target = i.link.as_deref()?;
                    let inside = x >= i.x
                        && x <= i.x + i.width
                        && y >= i.y
                        && y <= i.y + DocY::from(i.height);
                    inside.then_some(target)
                })
        })
    }

    /// The details group of the summary row under `y`, when `x` sits at
    /// or right of the content column's start. The whole row toggles,
    /// the disclosure convention, so only the vertical band is tested.
    pub fn summary_at(&self, doc: &Document, x: f32, y: DocY) -> Option<u16> {
        if x < 0.0 {
            return None;
        }
        let (head, tail) = self.runs_in(y, y);
        self.runs[head]
            .iter()
            .chain(&self.runs[tail])
            .find_map(|r| {
                let BlockKind::Summary { group, .. } = &doc.blocks[r.block].kind else {
                    return None;
                };
                let inside = y >= r.y && y <= r.y + DocY::from(self.measures.row(r.size));
                inside.then_some(*group)
            })
    }

    /// Y position of a `#anchor` link target or a `footnote:` reference.
    pub fn anchor_y(&self, target: &str) -> Option<DocY> {
        let slug = target.strip_prefix('#').unwrap_or(target);
        self.anchors
            .iter()
            .find(|(s, _)| s == slug)
            .map(|(_, y)| *y)
    }

    /// The y span of materialized geometry, None under full retention.
    pub fn window_span(&self) -> Option<Range<DocY>> {
        let window = self.window.as_ref()?;
        if window.marks.is_empty() {
            return Some(0.0..0.0);
        }
        let first = &self.table.entries[window.start];
        let last = &self.table.entries[window.start + window.marks.len() - 1];
        Some(first.y..last.bottom())
    }

    /// The pass's placement frontier: how many order positions carry an
    /// entry, the last possibly still filling.
    pub(crate) fn placed_positions(&self) -> usize {
        self.table.entries.len()
    }

    /// A placed block's order position, None before the pass reaches it.
    pub(crate) fn block_position(&self, block: usize) -> Option<usize> {
        let position = *self.table.position_of_block.get(block)?;
        (position != u32::MAX).then_some(position as usize)
    }

    /// The recorded top of a block, and of a line inside a code block,
    /// from the block table: the position of a cold region without its
    /// geometry. None before the pass places the block.
    pub fn approx_top(&self, block: usize, span: usize) -> Option<DocY> {
        let position = *self.table.position_of_block.get(block)?;
        if position == u32::MAX {
            return None;
        }
        let entry = &self.table.entries[position as usize];
        if entry.flags & ENTRY_CODE != 0 {
            return Some(self.table.code_line_top(position as usize, span));
        }
        Some(entry.y)
    }

    /// The model block standing at height `y`, from the block table:
    /// the block of the last placed position whose top is at or above
    /// `y`, the inverse of `approx_top(block, 0)`. The positions are in
    /// the order of the page, not of the source: a footnote definition
    /// stands at the end of the page wherever the source declares it,
    /// and a block folded inside a closed details group has no
    /// position. None above the first block, and before the pass
    /// places one.
    pub fn block_at(&self, y: DocY) -> Option<usize> {
        let top = |position: usize| {
            let entry = &self.table.entries[position];
            if entry.flags & ENTRY_CODE != 0 {
                self.table.unit_top(position, 0)
            } else {
                entry.y
            }
        };
        let after = partition(self.table.entries.len(), |position| top(position) <= y);
        let position = after.checked_sub(1)?;
        Some(self.table.entries[position].block as usize)
    }

    /// The line of code block `block` standing at height `y`, from the
    /// block table: the last of its `lines` whose top is at or above
    /// `y`, the inverse of `approx_top`. None before the pass places
    /// the block, and for a block that is not code.
    pub fn code_line_at(&self, block: usize, lines: usize, y: DocY) -> Option<usize> {
        let position = *self.table.position_of_block.get(block)?;
        if position == u32::MAX {
            return None;
        }
        let position = position as usize;
        if self.table.entries[position].flags & ENTRY_CODE == 0 {
            return None;
        }
        let units = self.table.unit_of(position, lines);
        let (mut at, mut past) = (0, units.max(1));
        while at + 1 < past {
            let mid = at + (past - at) / 2;
            if self.table.unit_top(position, mid) <= y {
                at = mid;
            } else {
                past = mid;
            }
        }
        Some(self.table.unit_place(position, at).line)
    }

    /// The recorded top and bottom of a block, from the block table.
    /// None before the pass places the block.
    pub fn block_span(&self, block: usize) -> Option<Range<DocY>> {
        let position = *self.table.position_of_block.get(block)?;
        if position == u32::MAX {
            return None;
        }
        let entry = &self.table.entries[position as usize];
        Some(entry.y..entry.bottom().max(entry.y))
    }

    /// Whether the page shows the code block `block` as a diagram: it
    /// has no line there, and is one box. False before the pass places
    /// the block.
    pub fn draws(&self, block: usize) -> bool {
        self.block_position(block)
            .is_some_and(|position| self.table.entries[position].flags & ENTRY_DRAWN != 0)
    }

    /// Whether each line of the code block `block` is placed by itself:
    /// its lines answer for a source offset, and the page shows them. A
    /// block shown as its diagram is placed whole, as a picture is.
    pub fn places_lines(&self, doc: &Document, block: usize) -> bool {
        matches!(
            &doc.blocks[block].kind,
            BlockKind::CodeBlock { lines, .. } if !lines.is_empty() && lines.has_rows()
        ) && !self.draws(block)
    }

    /// The diagrams that touch `[y0, y1]`, in the order of the page.
    pub fn diagrams_in(&self, y0: DocY, y1: DocY) -> impl Iterator<Item = &ImagePlace> {
        let (head, tail) = self.images_in(y0, y1);
        self.images[head]
            .iter()
            .chain(&self.images[tail])
            .filter(move |image| {
                image.diagram_block().is_some()
                    && image.y <= y1
                    && image.y + DocY::from(image.height) >= y0
            })
    }

    /// The top of the quote panel that `block` opens, a pad above the
    /// block's first line. None for a block that goes on with the panel
    /// of the block before it, outside a quote, and before the pass has
    /// finished the block.
    pub fn panel_top(&self, block: usize) -> Option<DocY> {
        let entry = &self.table.entries[self.block_position(block)?];
        // A block that opens its panel draws it from its own top; one
        // that goes on draws it from inside the block before.
        (entry.deco_top == entry.y).then_some(entry.y)
    }

    /// The end of the quote panel that `block` ends, a pad under the
    /// block's last line. None for a block that another block of its
    /// panel follows, outside a quote, and before the pass has finished
    /// the block.
    pub fn panel_end(&self, block: usize) -> Option<DocY> {
        let entry = &self.table.entries[self.block_position(block)?];
        (entry.flags & ENTRY_ENDS_PANEL != 0).then(|| entry.bottom())
    }

    /// Where the first glyph of line `line` of code block `block`
    /// stands, from the block table alone: the caret's seat on a line
    /// the layout holds no glyphs for. None before the pass places the
    /// block, and for a block that is not code.
    pub fn code_line_seat(&self, block: usize, line: usize) -> Option<LineSeat> {
        self.code_seat_at(block, line, 0)
    }

    /// The rows the lines `lines` of code block `block` take, from the
    /// top of the first to the top of the line after the last, or to
    /// the block's end when `lines` reaches the last of its `count`
    /// lines. None before the pass places the block, for a block that
    /// is not code, and for no line.
    pub fn code_rows(
        &self,
        block: usize,
        lines: Range<usize>,
        count: usize,
    ) -> Option<Range<DocY>> {
        if lines.is_empty() || lines.start >= count {
            return None;
        }
        let top = self.code_line_seat(block, lines.start)?.y;
        let bottom = if lines.end < count {
            self.code_line_seat(block, lines.end)?.y
        } else {
            self.block_span(block)?.end
        };
        Some(top..bottom.max(top))
    }

    /// `code_line_seat` for a place inside a line: in a line longer
    /// than `LONG_LINE`, the first row of the piece holding byte `byte`
    /// of the line, the nearest row the table knows.
    pub fn code_seat_at(&self, block: usize, line: usize, byte: usize) -> Option<LineSeat> {
        let position = *self.table.position_of_block.get(block)?;
        if position == u32::MAX {
            return None;
        }
        let position = position as usize;
        let entry = &self.table.entries[position];
        if entry.flags & ENTRY_CODE == 0 {
            return None;
        }
        let unit = self.table.unit_of_byte(position, line, byte);
        Some(LineSeat {
            x: entry.x0,
            y: self.table.unit_top(position, unit),
            height: entry.line_height,
        })
    }

    /// Whether the page shows `block`, placed yet or not. A block
    /// inside a closed details group, and the front matter the hidden
    /// look took out, are not in the order and get no place.
    pub fn shows(&self, doc: &Document, block: usize) -> bool {
        block < doc.blocks.len()
            && in_order(doc, block, self.front_matter == FrontMatterLook::Hidden)
    }

    /// `approx_top` for a place inside a line: in a code line longer
    /// than `LONG_LINE`, the top of the piece holding byte `byte` of
    /// the line. The line's top for any other line, the block's for a
    /// block that is not code.
    pub fn approx_top_at(&self, block: usize, span: usize, byte: usize) -> Option<DocY> {
        let position = *self.table.position_of_block.get(block)?;
        if position == u32::MAX {
            return None;
        }
        let position = position as usize;
        let entry = &self.table.entries[position];
        if entry.flags & ENTRY_CODE == 0 {
            return Some(entry.y);
        }
        let unit = self.table.unit_of_byte(position, span, byte);
        Some(self.table.unit_top(position, unit))
    }

    /// The top and the bottom of what `approx_top_at` answers for in a
    /// code block: a line, or the piece of a long line holding `byte`.
    /// None for a block that is not code.
    pub fn code_span_at(&self, block: usize, line: usize, byte: usize) -> Option<Range<DocY>> {
        let position = *self.table.position_of_block.get(block)?;
        if position == u32::MAX {
            return None;
        }
        let position = position as usize;
        if self.table.entries[position].flags & ENTRY_CODE == 0 {
            return None;
        }
        // The units tile the block, so one ends where the next starts.
        let unit = self.table.unit_of_byte(position, line, byte);
        let top = self.table.unit_top(position, unit);
        Some(top..self.table.unit_top(position, unit + 1).max(top))
    }

    /// The bytes, in its line, of the piece holding byte `byte` of a
    /// code line longer than `LONG_LINE`. None for any other line.
    pub fn code_piece_at(&self, block: usize, line: usize, byte: usize) -> Option<Range<usize>> {
        let position = *self.table.position_of_block.get(block)?;
        if position == u32::MAX {
            return None;
        }
        let position = position as usize;
        if self.table.entries[position].flags & ENTRY_CODE == 0 {
            return None;
        }
        let unit = self.table.unit_of_byte(position, line, byte);
        let (start, end) = self.table.unit_place(position, unit).piece?;
        Some(start..end)
    }

    /// `code_line_at` with the place inside the line: the line standing
    /// at height `y` and, in a line longer than `LONG_LINE`, the first
    /// byte of the piece there; zero for any other line.
    pub fn code_place_at(&self, block: usize, lines: usize, y: DocY) -> Option<(usize, usize)> {
        let position = *self.table.position_of_block.get(block)?;
        if position == u32::MAX {
            return None;
        }
        let position = position as usize;
        if self.table.entries[position].flags & ENTRY_CODE == 0 {
            return None;
        }
        let units = self.table.unit_of(position, lines);
        let at = partition(units.max(1), |unit| {
            self.table.unit_top(position, unit) <= y
        });
        let place = self.table.unit_place(position, at.saturating_sub(1));
        Some((place.line, place.piece.map_or(0, |(start, _)| start)))
    }
}

/// A code line's first-glyph position and its row height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineSeat {
    pub x: f32,
    pub y: DocY,
    pub height: f32,
}

/// What is placed whole at one place of the page.
#[derive(Debug, Clone, PartialEq)]
pub enum Placed {
    /// A picture, by its source in the media cache.
    File(String),
    /// The diagram of the code block `block`, with its colors.
    Diagram {
        diagram: Arc<Diagram>,
        palette: Arc<Palette>,
        block: usize,
    },
    /// The line under the code block `block`, which says why it has no
    /// diagram.
    Note { note: Arc<Note>, block: usize },
}

/// A text placed whole, outside the runs of the page: a selection and a
/// search do not see it.
#[derive(Debug)]
pub struct Note {
    /// The runs, from the top left corner of the text.
    pub text: LayoutDoc,
}

impl PartialEq for Note {
    fn eq(&self, other: &Note) -> bool {
        self.text.side == other.text.side && self.text.runs == other.text.runs
    }
}

/// A picture, a diagram or a note scaled and positioned in the document.
#[derive(Debug, Clone, PartialEq)]
pub struct ImagePlace {
    pub what: Placed,
    pub x: f32,
    pub y: DocY,
    pub width: f32,
    pub height: f32,
    /// Click target when the image is wrapped in a link.
    pub link: Option<String>,
}

impl ImagePlace {
    /// The source of a picture, None for a diagram and a note.
    pub fn src(&self) -> Option<&str> {
        match &self.what {
            Placed::File(src) => Some(src),
            Placed::Diagram { .. } | Placed::Note { .. } => None,
        }
    }

    /// The block of a diagram, None for the others.
    pub fn diagram_block(&self) -> Option<usize> {
        match self.what {
            Placed::Diagram { block, .. } => Some(block),
            Placed::File(_) | Placed::Note { .. } => None,
        }
    }

    /// The block of a diagram or of a note. None for a picture, which
    /// can be a part of a line of text.
    pub fn block(&self) -> Option<usize> {
        match self.what {
            Placed::Diagram { block, .. } | Placed::Note { block, .. } => Some(block),
            Placed::File(_) => None,
        }
    }
}

/// The first slice at open: the same budget highlighting gets, which
/// places several screens at any document size.
pub const OPEN_SLICE: Duration = Duration::from_millis(40);

/// A wash-in slice, short enough that input latency stays invisible.
pub const SLICE: Duration = Duration::from_millis(16);

/// What a slice boundary carries: the block loop's running values and,
/// when a code block is open, the position inside it. A code file is one
/// block, so stopping between its lines is what bounds a slice.
pub struct LayoutPass {
    order: Vec<usize>,
    position: usize,
    /// Model blocks considered so far; above the order's length when
    /// folded blocks were skipped.
    covered: usize,
    /// The front matter that is the first block of the file is not
    /// shown: the look of the settings the pass started with.
    hides_front: bool,
    notes_start: usize,
    has_notes: bool,
    cursor: DocY,
    first: bool,
    prev_quote_depth: u8,
    prev_alert: Option<AlertKind>,
    prev_is_list: bool,
    prev_space_below: f32,
    /// A plain text file: rows are uniform and blocks meet with no
    /// added gap or trailing space.
    plain: bool,
    margin: f32,
    content_width: f32,
    vertical_margin: f32,
    open: Option<OpenCode>,
    done: bool,
    /// Reused per-step buffer: kind emission shapes into it from zero and
    /// the splice drops it at the cursor, the arithmetic a pooled worker
    /// reproduces.
    scratch: LayoutDoc,
    /// The shaping pool and the generation this pass last claimed. A
    /// mismatch means another pass or a model change superseded the fed
    /// work, and the next slice reclaims and reseeds from the
    /// assembler's own position.
    pool: Option<std::sync::Arc<crate::layout::pool::ShapePool>>,
    pool_generation: u64,
    ctx: Option<std::sync::Arc<crate::layout::pool::ShapeCtx>>,
    /// Where seeding reached: the order position and, inside a code
    /// block, the next unit to claim.
    seed_position: usize,
    seed_line: usize,
    /// Retention bound: scroll position and viewport height. None keeps
    /// every placed block, the export's and the tests' full layout.
    retain: Option<(DocY, f32)>,
    /// The character widths of the code face, once a long code block's
    /// lines are measured past the kept ones: such a line of plain
    /// ASCII is counted, not shaped (`rows`). None in a face that
    /// cannot be counted and before a block asks.
    counter: Option<super::rows::Widths>,
    /// The order position whose lines are counted from here on, so the
    /// pool is not fed the lines the count answers.
    counting: Option<usize>,
}

/// A code block is counted once this many of its units are left when
/// the pass moves past the kept ones. A shorter block is shaped whole,
/// as before: reading a face's table costs more than it saves there.
const COUNT_FROM: usize = 2048;

/// How far ahead of the assembler the seed may run in a block that is
/// counted. The seed starts again at half this distance, and the
/// assembler places about four million counted units a second: a worker
/// has 8 ms or more for a unit the count does not answer, and the
/// longest unit, 8 KB, takes it about 6 ms. A quarter of this bound left
/// the window's thread to shape such lines itself. A short line the
/// seed passes costs about 0.1 µs, under 7 ms for a seed a wave of
/// coloring puts back; a piece of a long line costs the read of its 8 KB.
const SEED_AHEAD: usize = 65_536;

/// Whether a code line's styled ranges all draw in the regular face.
/// A markdown source asks for bold and italic, which the count's table
/// does not hold.
fn regular_face(segments: &[(Range<usize>, SyntaxRole)]) -> bool {
    segments
        .iter()
        .all(|(_, role)| crate::style::highlight::role_face(*role) == (false, false))
}

impl LayoutPass {
    /// True once every block is placed.
    pub fn is_complete(&self) -> bool {
        self.done
    }

    /// The blocks of the page in the order the pass places them: the
    /// blocks that show, then the footnotes by their number.
    pub fn order(&self) -> &[usize] {
        &self.order
    }

    /// Whether the layout holds the rows of byte `byte` of line `line`
    /// of the open code block: the line is in the stretch the pass
    /// kept, and in a line longer than `LONG_LINE`, the piece holding
    /// the byte is. None when no code block is open.
    pub fn keeps(&self, lay: &LayoutDoc, line: usize, byte: usize) -> Option<bool> {
        let open = self.open.as_ref()?;
        let unit = lay.table.unit_of_byte(open.position, line, byte);
        Some(open.kept.as_ref().is_some_and(|kept| kept.contains(&unit)))
    }

    /// Attaches the shaping pool; the next slice claims it and seeds
    /// ahead. Without one the pass shapes every step itself.
    pub fn attach_pool(&mut self, pool: std::sync::Arc<crate::layout::pool::ShapePool>) {
        self.pool = Some(pool);
    }

    /// Marks the pool's fed work stale after a model change, a highlight
    /// fold or a parse swap: the next slice reclaims and reseeds.
    pub fn invalidate_pool(&mut self) {
        if let Some(pool) = &self.pool {
            pool.begin();
        }
    }

    /// Follows a recolor that rebuilt the runs `run_lo..run_hi` into a
    /// span `delta` longer. An open code block holds the run count at
    /// its start across steps, to drop the block whole or to align it
    /// when it closes; runs added before that start move it. A rebuild
    /// reaching into the block's own lines leaves the start at its
    /// first record's. The family table only grows under a recolor, and
    /// the names it added stay, since recolored runs carry their ids.
    fn follow_recolor(&mut self, lay: &LayoutDoc, run_lo: usize, run_hi: usize, delta: isize) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let first_record = lay.code_lines.get(open.counts.code).map(|c| c.runs.start);
        let moved = |start: usize| {
            if start <= run_lo {
                start
            } else if start >= run_hi {
                start.wrapping_add_signed(delta)
            } else {
                first_record.unwrap_or(start)
            }
        };
        open.counts.runs = moved(open.counts.runs);
        open.frame.marks.runs = moved(open.frame.marks.runs);
        open.frame.lines.runs = moved(open.frame.lines.runs);
        open.counts.families = open.counts.families.max(lay.families.len());
    }

    /// True while the pass stands inside a code block it places line by
    /// line: the block's element counts are held across steps.
    pub fn has_open_code(&self) -> bool {
        self.open.is_some()
    }

    /// Bounds retention around a scroll position: blocks outside the
    /// band and its margin are measured into the table and dropped.
    pub fn retain_around(&mut self, scroll: DocY, viewport_h: f32) {
        self.retain = Some((scroll, viewport_h));
    }

    /// Shifts the indices the pass holds into the layout's vectors
    /// after a consumer drained emitted geometry from their front: the
    /// open code block's panel, which is never part of what such a
    /// consumer may drop, and the places the block noted at its start
    /// (its marks and its counts), which its end reads again to align
    /// its lines and to insert a quote's decoration. A place the drain
    /// passed is the front of what remains.
    pub(crate) fn rebase(
        &mut self,
        runs: usize,
        rects: usize,
        images: usize,
        math: usize,
        code: usize,
    ) {
        if let Some(open) = &mut self.open {
            if open.framed {
                open.panel -= rects;
            }
            for marks in [&mut open.frame.marks, &mut open.frame.lines] {
                marks.runs = marks.runs.saturating_sub(runs);
                marks.rects = marks.rects.saturating_sub(rects);
                marks.images = marks.images.saturating_sub(images);
                marks.math = marks.math.saturating_sub(math);
            }
            open.counts.runs = open.counts.runs.saturating_sub(runs);
            open.counts.rects = open.counts.rects.saturating_sub(rects);
            open.counts.images = open.counts.images.saturating_sub(images);
            open.counts.math = open.counts.math.saturating_sub(math);
            open.counts.code = open.counts.code.saturating_sub(code);
        }
    }

    /// The attached pool and the generation this pass last claimed, for
    /// emission jobs to ride the same claim.
    pub(crate) fn pool_state(
        &self,
    ) -> Option<(std::sync::Arc<crate::layout::pool::ShapePool>, u64)> {
        self.pool.clone().map(|pool| (pool, self.pool_generation))
    }
}

/// The y range retention keeps materialized around a scroll position:
/// wide enough to cover the paint band wherever its clamping puts it,
/// with a viewport of margin so a small scroll re-shapes nothing.
pub fn retain_range(scroll: DocY, viewport_h: f32) -> Range<DocY> {
    let viewport_h = DocY::from(viewport_h);
    scroll - 5.0 * viewport_h..scroll + 6.0 * viewport_h
}

/// Element counts at a block's start: the truncation point when the
/// block places outside the retention bound. Truncation only ever cuts
/// what the block just appended, so the anchors and the table survive.
struct ElementCounts {
    runs: usize,
    rects: usize,
    images: usize,
    math: usize,
    rows: usize,
    code: usize,
    side: usize,
    families: usize,
}

impl ElementCounts {
    fn of(out: &LayoutDoc) -> ElementCounts {
        ElementCounts {
            runs: out.runs.len(),
            rects: out.rects.len(),
            images: out.images.len(),
            math: out.math_glyphs.len(),
            rows: out.table_rows.len(),
            code: out.code_lines.len(),
            side: out.side.len(),
            families: out.families.len(),
        }
    }

    fn truncate(&self, out: &mut LayoutDoc) {
        out.runs.truncate(self.runs);
        out.rects.truncate(self.rects);
        out.images.truncate(self.images);
        out.math_glyphs.truncate(self.math);
        out.table_rows.truncate(self.rows);
        out.code_lines.truncate(self.code);
        out.side.truncate(self.side);
        out.families.truncate(self.families);
        // A truncation below an index watermark would leave bucket spans
        // pointing past the vectors; those buckets restart.
        if out.index.runs.indexed > self.runs {
            out.index.runs.clear();
        }
        if out.index.rects.indexed > self.rects {
            out.index.rects.clear();
        }
        if out.index.images.indexed > self.images {
            out.index.images.clear();
        }
        if out.index.math.indexed > self.math {
            out.index.math.clear();
        }
    }
}

/// Settles the block just placed against the retention bound: outside
/// it the geometry drops back to `counts`, inside it the materialized
/// window extends over the position. `lines` is the retained line
/// range, meaningful for code blocks. A window that holds no position
/// yet follows the pass, so the next kept position joins it. When the
/// scroll lies past the end of the page, as after the page got much
/// shorter, the pass keeps no block: its empty window is what lets
/// `window_to` fill the view once the scroll is clamped.
fn settle_retention(
    out: &mut LayoutDoc,
    pass: &LayoutPass,
    counts: &ElementCounts,
    lines: Range<usize>,
) {
    let Some((scroll, viewport_h)) = pass.retain else {
        return;
    };
    let range = retain_range(scroll, viewport_h);
    let position = out.table.entries.len() - 1;
    let entry = &out.table.entries[position];
    let retained = entry.y <= range.end && entry.bottom().max(entry.y) >= range.start;
    if !retained {
        counts.truncate(out);
        match out.window.as_mut() {
            Some(window) if window.marks.is_empty() => window.start = position + 1,
            Some(_) => {}
            None => {
                out.window = Some(WindowState {
                    start: position + 1,
                    marks: std::collections::VecDeque::new(),
                });
            }
        }
        return;
    }
    // The bound moved past the window while the pass ran: the blocks
    // between were placed outside the bound of their slice and dropped.
    // A new window opens on this block; extending the old one would hand
    // its marks to the wrong positions. The old window's blocks may still
    // lie inside the bound of this slice, and the slide re-shapes them.
    let follows = out
        .window
        .as_ref()
        .is_none_or(|window| window.start + window.marks.len() == position);
    if !follows {
        let held = out.window.as_ref().map_or(0, |window| window.marks.len());
        out.window_drop_front(held);
        out.window.as_mut().expect("windowed layout").start = position;
    }
    let marks = PosMarks::of(out, lines);
    match out.window.as_mut() {
        Some(window) => {
            debug_assert_eq!(window.start + window.marks.len(), position);
            window.marks.push_back(marks);
        }
        None => {
            out.window = Some(WindowState {
                start: position,
                marks: [marks].into(),
            });
        }
    }
}

/// The code lines a y range shows, one entry per code block it
/// crosses. The speculation trigger reads it to learn what the viewport
/// wants colored; blocks the pass has not placed answer nothing.
pub fn code_lines_in(
    lay: &LayoutDoc,
    doc: &Document,
    range: Range<DocY>,
) -> Vec<(usize, Range<usize>)> {
    let mut out = Vec::new();
    for position in positions_over(&lay.table, &range) {
        let entry = &lay.table.entries[position];
        if entry.flags & ENTRY_CODE == 0 {
            continue;
        }
        let block = entry.block as usize;
        let total = code_unit_count(doc, &lay.table, position);
        let units = lay.table.lines_over(position, total, &range);
        if !units.is_empty() {
            let first = lay.table.unit_place(position, units.start).line;
            let last = lay.table.unit_place(position, units.end - 1).line;
            out.push((block, first..last + 1));
        }
    }
    out
}

/// The placed positions whose emission overlaps `range`.
fn positions_over(table: &BlockTable, range: &Range<DocY>) -> Range<usize> {
    let start = table.entries.partition_point(|e| e.bottom() < range.start);
    let end = table.entries.partition_point(|e| e.y <= range.end);
    start..end.max(start)
}

/// First index in `0..n` where `pred` turns false; `pred` is monotone.
fn partition(n: usize, pred: impl Fn(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if pred(mid) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

impl BlockTable {
    /// Units of code position `position` overlapping `range`, out of
    /// `total` units. A unit's bottom is the next unit's top, since the
    /// units tile the panel.
    fn lines_over(&self, position: usize, total: usize, range: &Range<DocY>) -> Range<usize> {
        let start = partition(total, |u| self.unit_top(position, u + 1) < range.start);
        let end = partition(total, |u| self.unit_top(position, u) <= range.end);
        start..end.max(start)
    }
}

/// A code block's line count; zero for anything else.
fn code_line_count(doc: &Document, block: usize) -> usize {
    match &doc.blocks[block].kind {
        BlockKind::CodeBlock { lines, .. } => lines.len(),
        _ => 0,
    }
}

/// The unit count of a placed code position; zero for anything else.
fn code_unit_count(doc: &Document, table: &BlockTable, position: usize) -> usize {
    let lines = code_line_count(doc, table.entries[position].block as usize);
    table.unit_of(position, lines)
}

/// One side of a window fill: whole positions to replay and, at the
/// seam with the surviving window, the line extension of a code block
/// already materialized, shaped without its panel. `fill` is the y
/// range boundary code positions clip their lines to.
#[derive(Debug, Clone)]
struct FillPlan {
    positions: Range<usize>,
    extend: Option<(usize, Range<usize>)>,
    fill: Range<DocY>,
}

impl FillPlan {
    fn is_empty(&self) -> bool {
        self.positions.is_empty() && self.extend.as_ref().is_none_or(|(_, l)| l.is_empty())
    }
}

/// One replayed region: elements in document order, absolutely
/// positioned, plus the cumulative marks of each whole position. When
/// the seam extension replays first, `seam` holds its element counts,
/// which the existing seam position's marks absorb.
#[derive(Default)]
struct Assembly {
    doc: LayoutDoc,
    marks: Vec<PosMarks>,
    seam: Option<PosMarks>,
}

impl LayoutDoc {
    /// Whether `window_to` can slide the window. Not before the pass
    /// has settled a first block. Not while elements stand beyond the
    /// marks either: they belong to the pass's open code block, and
    /// moving them would break the indices the pass holds, so the slide
    /// waits for the block to close. A code or text file is one such
    /// block, so its window slides only once the pass has ended.
    pub fn slides(&self) -> bool {
        let Some(window) = self.window.as_ref() else {
            return false;
        };
        let ends = window.marks.back().cloned().unwrap_or_else(PosMarks::zero);
        self.runs.len() <= ends.runs
            && self.rects.len() <= ends.rects
            && self.images.len() <= ends.images
            && self.math_glyphs.len() <= ends.math
            && self.table_rows.len() <= ends.rows
            && self.code_lines.len() <= ends.code
    }
}

/// Slides the materialized window to cover the band at `scroll`,
/// evicting what fell behind and re-shaping missing blocks at their
/// recorded positions, through the pool when one is given. With
/// `fill_band` false only the viewport is filled, the interactive
/// path's cheaper frame; eviction still holds the band's bounds.
/// Answers whether the materialized window changed.
#[allow(clippy::too_many_arguments)]
pub fn window_to(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    lay: &mut LayoutDoc,
    pool: Option<&std::sync::Arc<crate::layout::pool::ShapePool>>,
    scroll: DocY,
    viewport_h: f32,
    fill_band: bool,
) -> bool {
    debug_assert!(
        lay.measures == cfg.measures,
        "a window is filled under the measures its layout began with"
    );
    if !lay.slides() || lay.table.entries.is_empty() {
        return false;
    }
    let range = retain_range(scroll, viewport_h);
    let fill = if fill_band {
        range.clone()
    } else {
        scroll..scroll + DocY::from(viewport_h)
    };
    let keep = positions_over(&lay.table, &range);
    let target = positions_over(&lay.table, &fill);
    let window = lay.window.as_ref().expect("windowed layout");
    let current = window.start..window.start + window.marks.len();

    // What survives eviction. A target beyond the survivors, with a gap
    // of positions between, starts the window over instead of bridging;
    // a far jump inside a boundary code block is the same case at line
    // granularity, since a position's lines stay one contiguous range.
    let kept = current.start.max(keep.start)..current.end.min(keep.end);
    let fresh = kept.is_empty()
        || target.end < kept.start
        || target.start > kept.end
        || line_jump(doc, lay, &kept, &target, &range, &fill);

    if fresh {
        if target.is_empty() && current.is_empty() {
            return false;
        }
        let plan = FillPlan {
            positions: target.clone(),
            extend: None,
            fill,
        };
        let take = seed_fills(doc, theme, cfg, &lay.table, pool, &plan, None);
        lay.window_clear(target.start);
        let assembly = replay_fill(doc, theme, fonts, media, cfg, &lay.table, &plan, &take);
        lay.window_append(assembly, plan.extend.clone());
        lay.compact_side();
        return true;
    }

    // Boundary code lines, planned against the pre-eviction marks: what
    // the range no longer covers goes, what the fill adds comes back.
    let (evict_lines_front, evict_lines_back) = plan_line_evictions(doc, lay, &kept, &range);
    let front = plan_fill_front(doc, lay, &kept, &target, &fill);
    let back = plan_fill_back(doc, lay, &kept, &target, &fill);

    let evict_front = kept.start - current.start;
    let evict_back = current.end - kept.end;
    let changed = evict_front > 0
        || evict_back > 0
        || evict_lines_front.is_some()
        || evict_lines_back.is_some()
        || !front.is_empty()
        || !back.is_empty();
    if !changed {
        return false;
    }

    let take = seed_fills(doc, theme, cfg, &lay.table, pool, &front, Some(&back));
    if evict_front > 0 {
        lay.window_drop_front(evict_front);
    }
    if evict_back > 0 {
        lay.window_drop_back(evict_back);
    }
    if let Some(upto) = evict_lines_front {
        lay.window_evict_code_front(upto);
    }
    if let Some(from) = evict_lines_back {
        lay.window_evict_code_back(from);
    }
    if !front.is_empty() {
        let assembly = replay_fill(doc, theme, fonts, media, cfg, &lay.table, &front, &take);
        lay.window_prepend(assembly, front.positions.start, front.extend.clone());
    }
    if !back.is_empty() {
        let assembly = replay_fill(doc, theme, fonts, media, cfg, &lay.table, &back, &take);
        lay.window_append(assembly, back.extend.clone());
    }
    lay.compact_side();
    true
}

/// Whether the fill needs lines of a kept boundary code position with
/// a gap to what stays materialized there. Extending would shape every
/// line across the gap, so the caller starts the window over instead.
fn line_jump(
    doc: &Document,
    lay: &LayoutDoc,
    kept: &Range<usize>,
    target: &Range<usize>,
    range: &Range<DocY>,
    fill: &Range<DocY>,
) -> bool {
    let window = lay.window.as_ref().expect("windowed layout");
    let jump = |position: usize| {
        let entry = &lay.table.entries[position];
        if entry.flags & ENTRY_CODE == 0 || !target.contains(&position) {
            return false;
        }
        let total = code_unit_count(doc, &lay.table, position);
        let allowed = lay.table.lines_over(position, total, range);
        let lines = &window.marks[position - window.start].lines;
        // The segment line eviction will leave, including its collapse
        // point when the range misses every materialized line.
        let start = allowed.start.clamp(lines.start, lines.end);
        let end = allowed.end.clamp(start, lines.end);
        let need = lay.table.lines_over(position, total, fill);
        need.end < start || need.start > end
    };
    jump(kept.start) || jump(kept.end - 1)
}

/// The planned evictions of boundary code lines outside the retention
/// range: the first kept position's new line start, the last one's new
/// line end, None where nothing goes.
fn plan_line_evictions(
    doc: &Document,
    lay: &LayoutDoc,
    kept: &Range<usize>,
    range: &Range<DocY>,
) -> (Option<usize>, Option<usize>) {
    let window = lay.window.as_ref().expect("windowed layout");
    let mark_of = |position: usize| &window.marks[position - window.start];
    let mut front = None;
    let mut back = None;
    let first = &lay.table.entries[kept.start];
    if first.flags & ENTRY_CODE != 0 {
        let total = code_unit_count(doc, &lay.table, kept.start);
        let allowed = lay.table.lines_over(kept.start, total, range);
        let lines = &mark_of(kept.start).lines;
        if lines.start < allowed.start {
            front = Some(allowed.start.min(lines.end));
        }
    }
    let last_pos = kept.end - 1;
    let last = &lay.table.entries[last_pos];
    if last.flags & ENTRY_CODE != 0 {
        let total = code_unit_count(doc, &lay.table, last_pos);
        let allowed = lay.table.lines_over(last_pos, total, range);
        let lines = &mark_of(last_pos).lines;
        if lines.end > allowed.end {
            back = Some(allowed.end.max(lines.start));
        }
    }
    (front, back)
}

/// The front fill: positions ahead of the surviving window and, at the
/// seam, the first kept code block's upward line extension.
fn plan_fill_front(
    doc: &Document,
    lay: &LayoutDoc,
    kept: &Range<usize>,
    target: &Range<usize>,
    fill: &Range<DocY>,
) -> FillPlan {
    let positions = target.start..kept.start.min(target.end).max(target.start);
    let mut extend = None;
    let first = &lay.table.entries[kept.start];
    if first.flags & ENTRY_CODE != 0 && target.contains(&kept.start) {
        let window = lay.window.as_ref().expect("windowed layout");
        let lines = &window.marks[kept.start - window.start].lines;
        let total = code_unit_count(doc, &lay.table, kept.start);
        let need = lay.table.lines_over(kept.start, total, fill);
        if need.start < lines.start {
            extend = Some((kept.start, need.start..lines.start));
        }
    }
    FillPlan {
        positions,
        extend,
        fill: fill.clone(),
    }
}

/// The back fill: the last kept code block's downward line extension
/// and the positions behind the surviving window.
fn plan_fill_back(
    doc: &Document,
    lay: &LayoutDoc,
    kept: &Range<usize>,
    target: &Range<usize>,
    fill: &Range<DocY>,
) -> FillPlan {
    let positions = kept.end.max(target.start)..target.end.max(kept.end);
    let mut extend = None;
    let last_pos = kept.end - 1;
    let last = &lay.table.entries[last_pos];
    if last.flags & ENTRY_CODE != 0 && target.contains(&last_pos) {
        let window = lay.window.as_ref().expect("windowed layout");
        let lines = &window.marks[last_pos - window.start].lines;
        let total = code_unit_count(doc, &lay.table, last_pos);
        let need = lay.table.lines_over(last_pos, total, fill);
        if need.end > lines.end {
            extend = Some((last_pos, lines.end..need.end));
        }
    }
    FillPlan {
        positions,
        extend,
        fill: fill.clone(),
    }
}

/// Where a block's output starts, so its decoration splices under its own
/// rects and centering moves only its own runs.
#[derive(Clone, Copy)]
struct Marks {
    rects: usize,
    runs: usize,
    images: usize,
    math: usize,
}

/// What a block derives on entry and needs again when it finishes.
#[derive(Clone, Copy)]
struct Frame {
    marks: Marks,
    /// Where the block's own lines start, after the title of an alert
    /// it opens: the block's alignment moves these and leaves the title.
    lines: Marks,
    x_base: f32,
    avail: f32,
    gap: f32,
    region_top: DocY,
    base_size: f32,
    is_list: bool,
}

/// A code block placed over several steps. Its panel is pushed on entry
/// and grows as lines land, which moves no index. Line positions are
/// closed-form over the line index, with wrapped lines' extra heights
/// accumulated in order, the same arithmetic the block table replays.
struct OpenCode {
    block: usize,
    /// The block's order position, the key its line steps pool under.
    position: usize,
    frame: Frame,
    /// Panel background rect; the border rect follows it. Meaningless
    /// while `framed` is false, when no rects were pushed.
    panel: usize,
    /// Whether the block draws its panel; a whole-file code document
    /// does not.
    framed: bool,
    y0: DocY,
    pad: f32,
    size: f32,
    line_height: f32,
    wrap_width: f32,
    /// The next unit to place.
    unit: usize,
    /// Height beyond the shared line height accumulated by wrapped units.
    extra: DocY,
    /// Units inside the retention bound so far.
    kept: Option<Range<usize>>,
    /// Element state at the block's start, for dropping it whole.
    counts: ElementCounts,
    /// Why a `mermaid` block has no diagram, the line under its panel.
    refused: Option<Refused>,
}

impl OpenCode {
    /// The top of the next unit to place: the bottom of what is placed.
    fn line_top(&self) -> DocY {
        code_line_y(
            self.y0 + DocY::from(self.pad),
            self.unit,
            self.line_height,
            self.extra,
        )
    }
}

pub fn layout(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    viewport_width: f32,
) -> LayoutDoc {
    let (mut out, mut pass) = layout_begin(doc, cfg, viewport_width);
    layout_more(doc, theme, fonts, media, cfg, &mut out, &mut pass, None);
    out
}

/// The left margin and the width of the text on a page
/// `viewport_width` wide. `lines` says the page is a file of lines. Such
/// a file keeps room for its line numbers on the left (`gutter`): the
/// margin itself while the digits fit it, more when they do not. A
/// `cap` narrower than its text centers the text: each margin takes
/// half of what the cap leaves. A rendered page has neither.
pub fn column_geometry(
    lines: bool,
    gutter: f32,
    cap: Option<f32>,
    viewport_width: f32,
) -> (f32, f32) {
    let right = metrics::MARGIN_RATIO * viewport_width;
    let margin = if lines { right.max(gutter) } else { right };
    let width = (viewport_width - margin - right).max(50.0);
    match cap.filter(|_| lines) {
        Some(cap) if cap < width => {
            let cap = cap.max(50.0);
            (margin + (width - cap) / 2.0, cap)
        }
        _ => (margin, width),
    }
}

/// Starts a pass: derives the geometry and the block order.
pub fn layout_begin(
    doc: &Document,
    cfg: &ViewConfig,
    viewport_width: f32,
) -> (LayoutDoc, LayoutPass) {
    let lines = doc.code_file || doc.plain_file;
    let (margin, content_width) = column_geometry(lines, cfg.gutter, cfg.column, viewport_width);
    let vertical_margin = metrics::VERTICAL_MARGIN_EM * cfg.body_size * cfg.zoom;

    // Footnote definitions collect at the document end under a rule,
    // wherever the source declared them. Model indices stay untouched so
    // selection and copy keep their mapping. Blocks folded inside a
    // closed details group never enter the order; a toggle restarts the
    // pass, so visibility is fixed for its lifetime.
    let hides_front = cfg.front_matter == FrontMatterLook::Hidden;
    let (body_order, mut note_order): (Vec<usize>, Vec<usize>) = (0..doc.blocks.len())
        .filter(|&i| in_order(doc, i, hides_front))
        .partition(|&i| !matches!(doc.blocks[i].kind, BlockKind::FootnoteDef { .. }));
    note_order.sort_by_key(|&i| footnote_number(&doc.blocks[i]));
    let notes_start = body_order.len();
    let has_notes = !note_order.is_empty();
    let order: Vec<usize> = body_order.into_iter().chain(note_order).collect();

    let pass = LayoutPass {
        order,
        position: 0,
        covered: doc.blocks.len(),
        hides_front,
        notes_start,
        has_notes,
        cursor: 0.0,
        first: true,
        prev_quote_depth: 0,
        prev_alert: None,
        prev_is_list: false,
        prev_space_below: 0.0,
        plain: doc.plain_file,
        margin,
        content_width,
        vertical_margin,
        open: None,
        done: false,
        scratch: LayoutDoc::default(),
        pool: None,
        pool_generation: 0,
        ctx: None,
        seed_position: 0,
        seed_line: 0,
        retain: None,
        counter: None,
        counting: None,
    };
    let mut out = LayoutDoc::default();
    out.table.margin = margin;
    out.table.content_width = content_width;
    let (family, size) = code_face(doc.plain_file, cfg);
    out.code_family = family.to_string();
    out.code_size = size * cfg.zoom;
    out.measures = cfg.measures;
    out.front_matter = cfg.front_matter;
    (out, pass)
}

/// Whether a block is the front matter the "hidden" look takes out of
/// the page (`FrontMatter::hides`). A block between two fences further
/// down stays, and a first block that is no list of keys too.
fn leading_front(block: &Block) -> bool {
    matches!(&block.kind, BlockKind::Frontmatter(matter) if matter.hides())
}

/// Whether the page shows block `index`: each details group around it
/// is open, and it is not the front matter the hidden look takes out.
/// The order of a pass holds these blocks and no other.
fn in_order(doc: &Document, index: usize, hides_front: bool) -> bool {
    doc.block_visible(index) && !(hides_front && leading_front(&doc.blocks[index]))
}

/// Extends a pass over a document that grew by appending blocks, the
/// parse swap's splice. The placed prefix stays; answers false when the
/// pass cannot extend, because a placed footnote section would put
/// appended body blocks after the notes, and the caller restarts instead.
pub fn layout_extend(doc: &Document, pass: &mut LayoutPass) -> bool {
    if pass.has_notes {
        return false;
    }
    // Folded blocks never enter the order, so coverage is tracked as a
    // model high-water mark rather than the order's length.
    let covered = pass.covered;
    if doc.blocks.len() <= covered {
        return true;
    }
    let hides_front = pass.hides_front;
    let (body, mut notes): (Vec<usize>, Vec<usize>) = (covered..doc.blocks.len())
        .filter(|&i| in_order(doc, i, hides_front))
        .partition(|&i| !matches!(doc.blocks[i].kind, BlockKind::FootnoteDef { .. }));
    notes.sort_by_key(|&i| footnote_number(&doc.blocks[i]));
    // A pass that placed its last block in a quote closed the panel
    // there, with the pad under it. An appended block that goes on
    // with that panel cannot follow it: the caller restarts.
    let closed = pass.open.is_none() && next_emitting(doc, &pass.order[pass.position..]).is_none();
    if closed {
        let appended: Vec<usize> = body.iter().chain(&notes).copied().collect();
        let joins = next_emitting(doc, &appended)
            .is_some_and(|next| joins_panel(pass.prev_quote_depth, pass.prev_alert, next));
        if joins {
            return false;
        }
    }
    pass.covered = doc.blocks.len();
    pass.order.extend(body);
    pass.notes_start = pass.order.len();
    pass.has_notes = !notes.is_empty();
    pass.order.extend(notes);
    pass.done = false;
    true
}

/// Places steps until the deadline, or to the end when there is none.
/// Returns true when the document is complete.
#[allow(clippy::too_many_arguments)]
pub fn layout_more(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    out: &mut LayoutDoc,
    pass: &mut LayoutPass,
    deadline: Option<Instant>,
) -> bool {
    debug_assert!(
        out.measures == cfg.measures,
        "a pass is given the measures its layout began with"
    );
    // A comic's pass is one loop over its page blocks: geometry comes
    // from stored header dimensions, nothing shapes and nothing decodes,
    // so it always completes inside any slice.
    if doc.comic_file {
        if !pass.done {
            layout_comic(doc, media, cfg, out, pass);
        }
        return true;
    }
    pool_sync(doc, theme, cfg, pass);
    // Seed before the first deadline check, so even an expired slice
    // leaves the workers fed for the next one.
    pool_top_up(doc, out, pass);
    while !pass.done {
        if deadline.is_some_and(|at| Instant::now() >= at) {
            return false;
        }
        pool_top_up(doc, out, pass);
        layout_step(doc, theme, fonts, media, cfg, out, pass);
    }
    // A bounded pass dropped most blocks but their side text stayed
    // behind; one compaction at the end settles it.
    if pass.retain.is_some() {
        out.compact_side();
    }
    true
}

/// Places a comic's pages under the active fit. The strip fills the
/// viewport width edge to edge with no gap, so webtoon strips stay
/// unbroken; the page states give every page (or pair row) one slot of
/// exactly the viewport height with the drawn page centered inside, so
/// a snapped scroll shows one whole slot. Pair members share their
/// row's slot top in the block table, which is what the outline jump
/// and the page snap read.
fn layout_comic(
    doc: &Document,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    out: &mut LayoutDoc,
    pass: &mut LayoutPass,
) {
    let viewport = pass.content_width + 2.0 * pass.margin;
    let mut cursor: DocY = 0.0;
    // A pair row stays open while its left page waits for the right.
    let mut open_row = false;
    let mut page = 0usize;
    for (block_index, block) in doc.blocks.iter().enumerate() {
        let BlockKind::Image { path, .. } = &block.kind else {
            out.table.push(
                block_index,
                BlockEntry {
                    block: block_index as u32,
                    y: cursor,
                    content_y: cursor,
                    height: 0.0,
                    deco_top: DocY::NAN,
                    tail: 0.0,
                    line_height: 0.0,
                    pad: 0.0,
                    x0: 0.0,
                    flags: ENTRY_SILENT,
                },
            );
            continue;
        };
        // A page whose header would not read keeps a slot in the page
        // ratio; its pixels never arrive and the slot stays background.
        let (iw, ih) = media
            .dimensions(path)
            .map(|(w, h)| (w as f32, h as f32))
            .unwrap_or((3.0, 4.0));
        let (x, y, w, h, slot_top, advance) = match cfg.comic {
            ComicFit::Width => {
                let w = viewport;
                let h = w * ih / iw;
                (0.0, cursor, w, h, cursor, h)
            }
            ComicFit::Page { height } => {
                let slot = height.max(50.0);
                let scale = (viewport / iw).min(slot / ih);
                let (w, h) = (iw * scale, ih * scale);
                let x = (viewport - w) / 2.0;
                (x, cursor + DocY::from((slot - h) / 2.0), w, h, cursor, slot)
            }
            ComicFit::Two { height } => {
                let slot = height.max(50.0);
                if page == 0 {
                    let scale = (viewport / iw).min(slot / ih);
                    let (w, h) = (iw * scale, ih * scale);
                    let x = (viewport - w) / 2.0;
                    (x, cursor + DocY::from((slot - h) / 2.0), w, h, cursor, slot)
                } else {
                    let half = viewport / 2.0;
                    let scale = (half / iw).min(slot / ih);
                    let (w, h) = (iw * scale, ih * scale);
                    let first = page % 2 == 1;
                    let left = first != (cfg.direction == DirectionMode::Rtl);
                    let x = if left { half - w } else { half };
                    let y = cursor + DocY::from((slot - h) / 2.0);
                    // The first page of a spread holds its row open at
                    // the cursor; its pair closes it and the cursor
                    // moves on. Forced RTL seats the first page right.
                    let advance = if first { 0.0 } else { slot };
                    open_row = first;
                    (x, y, w, h, cursor, advance)
                }
            }
        };
        out.images.push(ImagePlace {
            what: Placed::File(path.clone()),
            x,
            y,
            width: w,
            height: h,
            link: None,
        });
        out.table.push(
            block_index,
            BlockEntry {
                block: block_index as u32,
                y: slot_top,
                content_y: slot_top,
                height: match cfg.comic {
                    ComicFit::Width => DocY::from(h),
                    ComicFit::Page { height } | ComicFit::Two { height } => {
                        DocY::from(height.max(50.0))
                    }
                },
                deco_top: DocY::NAN,
                tail: 0.0,
                line_height: 0.0,
                pad: 0.0,
                x0: 0.0,
                flags: 0,
            },
        );
        cursor += DocY::from(advance);
        page += 1;
    }
    if open_row {
        // A last odd page left its row open; the row still spans a slot.
        if let ComicFit::Two { height } = cfg.comic {
            cursor += DocY::from(height.max(50.0));
        }
    }
    out.height = cursor;
    pass.cursor = cursor;
    pass.first = false;
    pass.position = pass.order.len();
    pass.done = true;
}

/// Claims the pool when attached and not current: a fresh pass, a model
/// change, or another pass having taken it over. Seeding restarts at the
/// assembler's own position, so nothing stale is ever consumed.
fn pool_sync(doc: &Document, theme: &Theme, cfg: &ViewConfig, pass: &mut LayoutPass) {
    let Some(pool) = pass.pool.clone() else {
        return;
    };
    if pass.ctx.is_some() && pool.generation() == pass.pool_generation {
        return;
    }
    pass.pool_generation = pool.begin();
    pass.ctx = Some(std::sync::Arc::new(ShapeCtx {
        theme: theme.clone(),
        cfg: cfg.clone(),
        source: std::sync::Arc::clone(&doc.source),
    }));
    match &pass.open {
        Some(open) => {
            pass.seed_position = open.position;
            pass.seed_line = open.unit;
        }
        None => {
            pass.seed_position = pass.position;
            pass.seed_line = 0;
        }
    }
}

/// Keeps the claim queue ahead of the assembler by a bounded window.
fn pool_top_up(doc: &Document, out: &mut LayoutDoc, pass: &mut LayoutPass) {
    // This runs before each step, and under the count a step costs less
    // than a read of the backlog behind its locks. A seed still half its
    // bound ahead of the assembler waits.
    if let (Some(counted), Some(open)) = (pass.counting, pass.open.as_ref()) {
        if open.position == counted
            && pass.seed_position == counted
            && pass.seed_line >= open.unit + SEED_AHEAD / 2
        {
            return;
        }
    }
    let Some(pool) = pass.pool.clone() else {
        return;
    };
    let Some(ctx) = pass.ctx.clone() else {
        return;
    };
    let window = 4 * pool.width();
    // Under the count the assembler passes a unit without taking its
    // result, so the pool stays full and the seed stops while the
    // assembler goes on. A job for a unit already placed serves nothing:
    // the seed starts at the assembler's place, as `pool_sync` puts it.
    let assembler = pass.counting.map(|_| match &pass.open {
        Some(open) => (open.position, open.unit),
        None => (pass.position, 0),
    });
    if let Some(at) = assembler {
        if (pass.seed_position, pass.seed_line) < at {
            (pass.seed_position, pass.seed_line) = at;
        }
    }
    // The backlog is read behind two locks: once here and once after
    // each job, not at each line the loop passes without a job.
    let mut backlog = pool.backlog();
    while backlog < window && pass.seed_position < pass.order.len() {
        let index = pass.order[pass.seed_position];
        let block = &doc.blocks[index];
        // A block that asks for a diagram has lines to shape only when
        // its source gives none, which the pass knows when it places it.
        if asks_diagram(doc, block) {
            pass.seed_position += 1;
            pass.seed_line = 0;
            continue;
        }
        if let BlockKind::CodeBlock {
            lines, highlights, ..
        } = &block.kind
        {
            out.table.read_long(doc, pass.seed_position, index);
            if pass.seed_line >= out.table.unit_of(pass.seed_position, lines.len()) {
                pass.seed_position += 1;
                pass.seed_line = 0;
                continue;
            }
            // In the block being counted no unit left may need a job,
            // and only a job fills the backlog: the distance to the
            // assembler bounds the seed there, not the end of the block.
            if pass.counting == Some(pass.seed_position)
                && assembler.is_some_and(|(position, unit)| {
                    position == pass.seed_position && pass.seed_line >= unit + SEED_AHEAD
                })
            {
                break;
            }
            let unit_index = pass.seed_line;
            pass.seed_line += 1;
            let unit = unit_text(
                &out.table,
                pass.seed_position,
                unit_index,
                lines,
                highlights,
                &doc.source,
            );
            if unit.text.is_empty() {
                continue;
            }
            // A unit the assembler counts needs no shaping.
            if pass.counting == Some(pass.seed_position)
                && pass.counter.is_some()
                && super::rows::countable(unit.text)
                && highlights.get(unit.line).is_none_or(|s| regular_face(s))
            {
                continue;
            }
            // Mirrors open_code: the pad and wrap width the assembler
            // will place the line against.
            let (x_base, avail) = block_geometry(
                block,
                pass.margin,
                pass.content_width,
                &ctx.cfg,
                &doc.source,
            );
            let size = code_face(doc.plain_file, &ctx.cfg).1 * ctx.cfg.zoom;
            let pad = if code_framed(doc) {
                metrics::CODE_PAD * ctx.cfg.zoom
            } else {
                0.0
            };
            pool.submit(Job {
                generation: pass.pool_generation,
                key: StepKey::step(pass.seed_position, unit_index),
                ctx: std::sync::Arc::clone(&ctx),
                work: Work::CodeLine {
                    line: unit.text.to_string(),
                    segments: unit.segments.into_owned(),
                    block_index: index,
                    line_index: unit.line,
                    unit: unit_index,
                    piece: unit.piece,
                    x0: x_base + pad,
                    size,
                    line_height: ctx.cfg.measures.row(size),
                    wrap_width: (avail - 2.0 * pad).max(40.0),
                    prose: doc.plain_file,
                },
            });
            backlog = pool.backlog();
        } else {
            let position = pass.seed_position;
            pass.seed_position += 1;
            pass.seed_line = 0;
            if !poolable(block) {
                continue;
            }
            let Some((heading, _, base_size)) = block_metrics(block, &ctx.cfg, doc.plain_file)
            else {
                continue;
            };
            let (x_base, avail) = block_geometry(
                block,
                pass.margin,
                pass.content_width,
                &ctx.cfg,
                &doc.source,
            );
            pool.submit(Job {
                generation: pass.pool_generation,
                key: StepKey::step(position, 0),
                ctx: std::sync::Arc::clone(&ctx),
                work: Work::Block {
                    block: block.clone(),
                    block_index: index,
                    heading,
                    base_size,
                    x_base,
                    avail,
                },
            });
            backlog = pool.backlog();
        }
    }
}

/// Whether the pool may shape this block's kind. Image bearers need the
/// media cache the assembler owns; code blocks pool per line instead;
/// summary rows read the fold state only the assembler's document has.
fn poolable(block: &Block) -> bool {
    match &block.kind {
        BlockKind::Image { .. } | BlockKind::CodeBlock { .. } | BlockKind::Summary { .. } => false,
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. } => !spans.iter().any(|s| s.image.is_some()),
        _ => true,
    }
}

/// Whether a block emits anything: a styled kind with no spans does
/// not, and the pass leaves its state as it was for it.
fn block_emits(block: &Block) -> bool {
    match &block.kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. } => !spans.is_empty(),
        _ => true,
    }
}

/// Whether `block` goes on with the panel of the block placed before
/// it, which was `depth` deep in a quote with the alert `alert`: both
/// are in a quote, with the same alert. One rule for the two ends of a
/// panel: a block opens one when it does not go on with the block
/// before, and ends one when the block after does not go on with it.
fn joins_panel(depth: u8, alert: Option<AlertKind>, block: &Block) -> bool {
    depth > 0 && block.quote_depth > 0 && alert == block.alert
}

/// The block the pass places next among `order` that emits something.
fn next_emitting<'a>(doc: &'a Document, order: &[usize]) -> Option<&'a Block> {
    order
        .iter()
        .map(|&index| &doc.blocks[index])
        .find(|block| block_emits(block))
}

/// The block's own metrics: heading level, list flag, base size. None
/// when the block emits nothing.
fn block_metrics(block: &Block, cfg: &ViewConfig, plain: bool) -> Option<(Option<u8>, bool, f32)> {
    if !block_emits(block) {
        return None;
    }
    let heading = match &block.kind {
        BlockKind::Heading { level, .. } => Some(*level),
        _ => None,
    };
    let is_list = matches!(block.kind, BlockKind::ListItem { .. });
    let base_size = match &block.kind {
        BlockKind::Heading { .. } | BlockKind::Paragraph { .. } | BlockKind::ListItem { .. } => {
            cfg.body_size * heading.map(metrics::heading_scale).unwrap_or(1.0) * cfg.zoom
        }
        // A summary row renders its chevron even with no text.
        BlockKind::Summary { .. } => cfg.body_size * cfg.zoom,
        BlockKind::CodeBlock { .. } => code_face(plain, cfg).1 * cfg.zoom,
        BlockKind::Rule
        | BlockKind::Table { .. }
        | BlockKind::Image { .. }
        | BlockKind::MathBlock { .. }
        | BlockKind::Frontmatter(_)
        | BlockKind::ChapterBreak { .. }
        | BlockKind::PageBreak => cfg.body_size * cfg.zoom,
        BlockKind::FootnoteDef { .. } => 0.85 * cfg.body_size * cfg.zoom,
    };
    Some((heading, is_list, base_size))
}

/// Whether a paragraph reads right to left: the forced direction, or
/// the Unicode rule over its text (`fonts::paragraph_rtl`), which is
/// what the shaper reads for its lines. A formula and a picture are
/// boxes of their line and say nothing of it: the code of the one and
/// the alt text of the other are not read. It is the one reader of a
/// paragraph's direction: the lines of the flow, the side of a list
/// marker, of a quote's indent and of its bars, and the side of a cell
/// with a formula all follow it.
fn paragraph_reads_rtl(spans: &[Span], source: &str, mode: DirectionMode) -> bool {
    match mode {
        DirectionMode::Rtl => true,
        DirectionMode::Ltr => false,
        DirectionMode::Auto => crate::style::fonts::paragraph_rtl(
            spans
                .iter()
                .filter(|span| !span.math && span.image.is_none())
                .map(|span| span.text(source)),
        ),
    }
}

/// A block's base direction (`paragraph_reads_rtl`). Only the
/// text-bearing kinds answer; tables keep their column order and code
/// is always LTR.
fn block_rtl(block: &Block, source: &str, mode: DirectionMode) -> bool {
    let spans: &[Span] = match &block.kind {
        BlockKind::Paragraph { spans } => spans,
        BlockKind::Heading { spans, .. } => spans,
        BlockKind::ListItem { spans, .. } => spans,
        _ => return false,
    };
    paragraph_reads_rtl(spans, source, mode)
}

/// The x origin and available width a block shapes against, derived from
/// its quote depth and the pass geometry alone, so seeding and assembly
/// agree by construction. An RTL block's quote indents step in from the
/// right, so its column keeps the left edge and loses the right.
fn block_geometry(
    block: &Block,
    margin: f32,
    content_width: f32,
    cfg: &ViewConfig,
    source: &str,
) -> (f32, f32) {
    let quote_indent = block.quote_depth as f32 * metrics::INDENT * cfg.zoom;
    let quote_pad = if block.quote_depth > 0 {
        12.0 * cfg.zoom
    } else {
        0.0
    };
    let x_base = if block.quote_depth > 0 && block_rtl(block, source, cfg.direction) {
        margin + quote_pad
    } else {
        margin + quote_indent + quote_pad
    };
    let avail = (content_width - quote_indent - 2.0 * quote_pad).max(40.0);
    (x_base, avail)
}

/// The pad above the first line of a quote's panel and under its last,
/// from the body size alone: a heading that opens a quote gets the pad
/// of a paragraph, and no line spacing moves it.
fn quote_pad(cfg: &ViewConfig) -> f32 {
    metrics::QUOTE_PAD * cfg.body_size * cfg.zoom
}

/// Places one step: a whole block, or one line of an open code block.
pub fn layout_step(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    out: &mut LayoutDoc,
    pass: &mut LayoutPass,
) -> bool {
    if pass.done {
        return true;
    }
    match pass.open.take() {
        Some(open) => place_code_line(doc, theme, fonts, cfg, open, out, pass),
        None if pass.position < pass.order.len() => {
            place_block(doc, theme, fonts, media, cfg, out, pass)
        }
        None => {}
    }
    if pass.open.is_none() && pass.position >= pass.order.len() {
        pass.done = true;
    }
    out.height = placed_height(pass);
    pass.done
}

/// Height of what is placed: the running cursor, or the open code block's
/// panel bottom while it fills.
fn placed_height(pass: &LayoutPass) -> DocY {
    if pass.first {
        return 0.0;
    }
    match &pass.open {
        Some(open) => open.line_top() + DocY::from(open.pad) + DocY::from(pass.vertical_margin),
        None => pass.cursor + DocY::from(pass.vertical_margin),
    }
}

fn place_block(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    out: &mut LayoutDoc,
    pass: &mut LayoutPass,
) {
    let position = pass.position;
    let block_index = pass.order[position];
    pass.position += 1;
    let block = &doc.blocks[block_index];
    let counts = ElementCounts::of(out);

    if pass.has_notes && position == pass.notes_start && !pass.first {
        let size = cfg.body_size * cfg.zoom;
        pass.cursor += DocY::from(cfg.measures.space_above(None, size));
        out.rects.push(DecoRect::fill(
            pass.margin,
            pass.cursor,
            pass.content_width,
            DocY::from((1.0 * cfg.zoom).max(1.0)),
            theme.blocks.rule,
        ));
        out.table.notes_rule = Some((position, pass.cursor));
        pass.cursor += DocY::from((1.0 * cfg.zoom).max(1.0));
    }
    let Some((heading, is_list, base_size)) = block_metrics(block, cfg, doc.plain_file) else {
        out.table.push(
            block_index,
            BlockEntry {
                block: block_index as u32,
                y: pass.cursor,
                content_y: pass.cursor,
                height: 0.0,
                deco_top: DocY::NAN,
                tail: 0.0,
                line_height: 0.0,
                pad: 0.0,
                x0: 0.0,
                flags: ENTRY_SILENT,
            },
        );
        settle_retention(out, pass, &counts, 0..0);
        return;
    };
    let mut gap = 0.0;
    if pass.first {
        pass.cursor = DocY::from(pass.vertical_margin);
        pass.first = false;
    } else if doc.plain_file {
        // A plain file's rows are uniform: blank lines are real rows
        // inside the blocks, so blocks meet with no added gap.
    } else if is_list && pass.prev_is_list {
        gap = cfg.measures.small_gap(base_size);
        pass.cursor += DocY::from(gap);
    } else {
        gap = cfg.measures.space_above(heading, base_size);
        pass.cursor += DocY::from(gap);
    }
    if let BlockKind::Heading { anchor, .. } = &block.kind {
        out.anchors.push((anchor.clone(), pass.cursor));
    }

    let (x_base, avail) = block_geometry(block, pass.margin, pass.content_width, cfg, &doc.source);
    let marks = Marks {
        rects: out.rects.len(),
        runs: out.runs.len(),
        images: out.images.len(),
        math: out.math_glyphs.len(),
    };

    // The first block of an alert region gets the bold title line; the
    // quote panel later extends up to cover it.
    let alert_start =
        block.alert.is_some() && (pass.prev_quote_depth == 0 || pass.prev_alert != block.alert);
    let region_top = pass.cursor;
    // A block that opens a panel leaves the panel's pad above its
    // lines, and above the title of an alert.
    if block.quote_depth > 0 && !joins_panel(pass.prev_quote_depth, pass.prev_alert, block) {
        pass.cursor += DocY::from(quote_pad(cfg));
    }
    let mut scratch = std::mem::take(&mut pass.scratch);
    if alert_start {
        let kind = block.alert.expect("alert start has a kind");
        let title_h = shape_alert_title(
            fonts,
            theme,
            cfg,
            &doc.source,
            kind,
            block_index,
            x_base,
            avail,
            &mut scratch,
        );
        out.splice(&mut scratch, pass.cursor);
        pass.cursor += title_h + DocY::from(cfg.measures.small_gap(base_size));
    }
    let lines = Marks {
        rects: out.rects.len(),
        runs: out.runs.len(),
        images: out.images.len(),
        math: out.math_glyphs.len(),
    };

    let frame = Frame {
        marks,
        lines,
        x_base,
        avail,
        gap,
        region_top,
        base_size,
        is_list,
    };

    // A source that gives no diagram is shown as the code it is, with
    // the reason under it.
    let (drawn, refused) = match &block.kind {
        BlockKind::CodeBlock { lines, .. } if asks_diagram(doc, block) => {
            let kept = media.diagrams();
            match kept.diagram(fonts, cfg, lines, &doc.source, avail) {
                Ok(_) => (true, None),
                Err(refused) => (false, Some(refused)),
            }
        }
        _ => (false, None),
    };
    let is_code = matches!(block.kind, BlockKind::CodeBlock { .. }) && !drawn;
    let size = code_face(doc.plain_file, cfg).1 * cfg.zoom;
    let pad = if is_code && code_framed(doc) {
        metrics::CODE_PAD * cfg.zoom
    } else {
        0.0
    };
    out.table.push(
        block_index,
        BlockEntry {
            block: block_index as u32,
            y: region_top,
            content_y: pass.cursor,
            height: 0.0,
            deco_top: DocY::NAN,
            tail: 0.0,
            line_height: if is_code { cfg.measures.row(size) } else { 0.0 },
            pad,
            x0: x_base + pad,
            flags: if is_code { ENTRY_CODE } else { 0 }
                | if drawn { ENTRY_DRAWN } else { 0 }
                | if alert_start { ENTRY_ALERT_TITLE } else { 0 },
        },
    );

    // A code file is one block, so it is opened and its lines land
    // over as many steps as the slice budget allows.
    if is_code {
        pass.scratch = scratch;
        out.table.read_long(doc, pass.position - 1, block_index);
        let open = open_code(
            theme,
            cfg,
            block_index,
            frame,
            counts,
            code_framed(doc),
            doc.plain_file,
            refused,
            out,
            pass,
        );
        place_code_line(doc, theme, fonts, cfg, open, out, pass);
        return;
    }
    if let BlockKind::FootnoteDef {
        label,
        continued: false,
        ..
    } = &block.kind
    {
        out.anchors.push((format!("footnote:{label}"), pass.cursor));
    }
    if let Some(shaped) = pass
        .pool
        .as_ref()
        .and_then(|pool| pool.take(pass.pool_generation, StepKey::step(position, 0)))
    {
        pass.scratch = scratch;
        let mut ready = shaped.scratch;
        out.splice(&mut ready, pass.cursor);
        finish_block(theme, cfg, block, frame, shaped.height, out, pass, doc);
        settle_retention(out, pass, &counts, 0..0);
        return;
    }
    let summary_open = match &block.kind {
        BlockKind::Summary { group, .. } => doc.details[*group as usize].open,
        _ => false,
    };
    let height = shape_kind(
        fonts,
        theme,
        cfg,
        &doc.source,
        media,
        block,
        block_index,
        heading,
        base_size,
        x_base,
        avail,
        summary_open,
        &mut scratch,
    );
    out.splice(&mut scratch, pass.cursor);
    pass.scratch = scratch;
    finish_block(theme, cfg, block, frame, height, out, pass, doc);
    settle_retention(out, pass, &counts, 0..0);
}

/// Shapes one block's own emission into the scratch from zero: the kind
/// dispatch the serial pass and a pool worker share. Of the code blocks,
/// only one shown as its diagram comes here, since the others open and
/// step per line. A worker never sees one, nor a block whose spans carry
/// images, so its media cache stays untouched.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shape_kind(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    media: &mut MediaCache,
    block: &Block,
    block_index: usize,
    heading: Option<u8>,
    base_size: f32,
    x_base: f32,
    avail: f32,
    summary_open: bool,
    scratch: &mut LayoutDoc,
) -> DocY {
    match &block.kind {
        BlockKind::Summary { spans, .. } => layout_summary(
            fonts,
            theme,
            cfg,
            source,
            media,
            spans,
            summary_open,
            block_index,
            x_base,
            avail,
            scratch,
        ),
        BlockKind::Heading { spans, .. } | BlockKind::Paragraph { spans } => {
            let base = BlockStyle {
                size: base_size,
                color: match heading {
                    Some(level) => heading_color(theme, level),
                    None => theme.text.body,
                },
                bold: heading.is_some(),
                block_index,
                // A paragraph the document places at the center or at
                // the right has one alignment, as in CSS: each line
                // keeps its own width and `align_lines` places it.
                justify: heading.is_none() && cfg.justify && !(block.centered || block.right),
                align: None,
            };
            flow_or_shape(
                fonts, theme, cfg, source, media, spans, &base, x_base, 0.0, avail, scratch,
            )
        }
        BlockKind::ListItem {
            marker,
            depth,
            spans,
        } => layout_list_item(
            fonts,
            theme,
            cfg,
            source,
            media,
            marker,
            *depth,
            spans,
            block_index,
            x_base,
            0.0,
            avail,
            scratch,
        ),
        BlockKind::CodeBlock { lines, .. } => layout_diagram(
            fonts,
            theme,
            cfg,
            source,
            media,
            block,
            lines,
            block_index,
            x_base,
            avail,
            scratch,
        ),
        // The chapter seam: one blank body line, nothing drawn; the
        // block spacing on both sides completes the larger gap.
        BlockKind::ChapterBreak { .. } => DocY::from(cfg.measures.row(base_size)),
        // A page break takes the seam's blank line. On screen a dashed
        // hairline in the rule color shows where the page ends; the
        // export draws nothing, the break itself is the paginator's.
        BlockKind::PageBreak => {
            let height = cfg.measures.row(base_size);
            if !cfg.print {
                let thickness = (1.0 * cfg.zoom).max(1.0);
                let dash = 8.0 * cfg.zoom;
                let gap = 6.0 * cfg.zoom;
                let y = ((height - thickness) / 2.0).round();
                let end = x_base + avail;
                let mut x = x_base;
                while x < end {
                    let width = dash.min(end - x);
                    scratch.rects.push(DecoRect::fill(
                        x,
                        DocY::from(y),
                        width,
                        DocY::from(thickness),
                        theme.blocks.rule,
                    ));
                    x += dash + gap;
                }
            }
            DocY::from(height)
        }
        BlockKind::Rule => {
            let thickness = (1.0 * cfg.zoom).max(1.0);
            scratch.rects.push(DecoRect::fill(
                x_base,
                0.0,
                avail,
                DocY::from(thickness),
                theme.blocks.rule,
            ));
            DocY::from(thickness)
        }
        BlockKind::Table {
            header,
            rows,
            aligns,
        } => layout_table(
            fonts,
            theme,
            cfg,
            source,
            media,
            header,
            rows,
            aligns,
            block_index,
            x_base,
            0.0,
            avail,
            scratch,
        ),
        BlockKind::Image { path, alt } => layout_image(
            fonts,
            theme,
            cfg,
            source,
            media,
            path,
            alt,
            block_index,
            x_base,
            0.0,
            avail,
            scratch,
        ),
        BlockKind::Frontmatter(matter) => layout_frontmatter(
            fonts,
            theme,
            cfg,
            source,
            matter,
            block_index,
            x_base,
            0.0,
            avail,
            scratch,
        ),
        BlockKind::MathBlock { tex } => layout_math_block(
            fonts,
            theme,
            cfg,
            tex,
            block_index,
            x_base,
            0.0,
            avail,
            scratch,
        ),
        BlockKind::FootnoteDef {
            label,
            number,
            continued,
            spans,
        } => layout_footnote_def(
            fonts,
            theme,
            cfg,
            source,
            media,
            label,
            *number,
            *continued,
            spans,
            base_size,
            block_index,
            x_base,
            0.0,
            avail,
            scratch,
        ),
    }
}

impl LayoutDoc {
    /// Empties every element vector; the window starts over at `start`.
    fn window_clear(&mut self, start: usize) {
        self.runs.clear();
        self.rects.clear();
        self.images.clear();
        self.math_glyphs.clear();
        self.table_rows.clear();
        self.code_lines.clear();
        let window = self.window.as_mut().expect("windowed layout");
        window.marks.clear();
        window.start = start;
        self.index = YIndex::default();
    }

    /// Drops the first `count` materialized positions' elements.
    fn window_drop_front(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        let window = self.window.as_mut().expect("windowed layout");
        let base = window.marks[count - 1].clone();
        window.marks.drain(..count);
        for mark in window.marks.iter_mut() {
            mark.runs -= base.runs;
            mark.rects -= base.rects;
            mark.images -= base.images;
            mark.math -= base.math;
            mark.rows -= base.rows;
            mark.code -= base.code;
        }
        window.start += count;
        self.runs.drain(..base.runs);
        self.rects.drain(..base.rects);
        self.images.drain(..base.images);
        self.math_glyphs.drain(..base.math);
        self.table_rows.drain(..base.rows);
        self.code_lines.drain(..base.code);
        for record in &mut self.code_lines {
            record.runs = record.runs.start - base.runs..record.runs.end - base.runs;
        }
        self.index = YIndex::default();
    }

    /// Takes the pieces of the long lines of `other`, before a pass
    /// places them. An edit cuts again the pieces it touches alone, so
    /// a test compares an edited layout with a fresh pass over the
    /// same pieces.
    #[doc(hidden)]
    pub fn adopt_pieces(&mut self, other: &LayoutDoc) {
        self.table.long.clone_from(&other.table.long);
    }

    /// Whether the code line records, the run vector and the window's
    /// marks agree: every record's runs lie inside the vector and rise
    /// with the records, the marks rise and stay inside both, and each
    /// position's records lie inside the position's own runs. The error
    /// names the first thing out of step. Every operation that moves
    /// runs has to leave this true; the tests hold them to it.
    pub fn records_consistent(&self) -> Result<(), String> {
        let runs = self.runs.len();
        let mut floor = 0;
        for (i, record) in self.code_lines.iter().enumerate() {
            let range = &record.runs;
            if range.start > range.end || range.end > runs || range.start < floor {
                return Err(format!(
                    "record {i} (block {}, line {}) holds runs {range:?} after {floor}, of {runs}",
                    record.block, record.line
                ));
            }
            floor = range.end;
        }
        let Some(window) = self.window.as_ref() else {
            return Ok(());
        };
        let (mut lo_runs, mut lo_code) = (0, 0);
        for (i, mark) in window.marks.iter().enumerate() {
            if mark.runs < lo_runs
                || mark.code < lo_code
                || mark.runs > runs
                || mark.code > self.code_lines.len()
            {
                return Err(format!(
                    "mark {i} ends at run {} and record {} after {lo_runs} and {lo_code}, of {runs} and {}",
                    mark.runs,
                    mark.code,
                    self.code_lines.len()
                ));
            }
            for record in &self.code_lines[lo_code..mark.code] {
                if record.runs.start < lo_runs || record.runs.end > mark.runs {
                    return Err(format!(
                        "position {i} spans runs {lo_runs}..{} and its record (block {}, line {}) holds {:?}",
                        mark.runs, record.block, record.line, record.runs
                    ));
                }
            }
            (lo_runs, lo_code) = (mark.runs, mark.code);
        }
        Ok(())
    }

    /// Drops the last `count` materialized positions' elements.
    fn window_drop_back(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        let window = self.window.as_mut().expect("windowed layout");
        let len = window.marks.len();
        let keep = if len > count {
            window.marks[len - count - 1].clone()
        } else {
            PosMarks::zero()
        };
        window.marks.truncate(len - count);
        self.runs.truncate(keep.runs);
        self.rects.truncate(keep.rects);
        self.images.truncate(keep.images);
        self.math_glyphs.truncate(keep.math);
        self.table_rows.truncate(keep.rows);
        self.code_lines.truncate(keep.code);
        self.index = YIndex::default();
    }

    /// Drops the first position's code lines before `upto`. Records of
    /// the first position are the first `marks[0].code` records, and a
    /// code position's runs are exactly its line runs, so the drained
    /// spans come straight from the records.
    fn window_evict_code_front(&mut self, upto: usize) {
        let window = self.window.as_mut().expect("windowed layout");
        let mark0 = window.marks.front().expect("a first position").clone();
        let upto = upto.clamp(mark0.lines.start, mark0.lines.end);
        let cut = self.code_lines[..mark0.code].partition_point(|c| c.unit < upto);
        if cut > 0 {
            let lo = self.code_lines[0].runs.start;
            let hi = self.code_lines[cut - 1].runs.end;
            self.runs.drain(lo..hi);
            self.code_lines.drain(..cut);
            for record in &mut self.code_lines {
                if record.runs.start >= hi {
                    record.runs = record.runs.start - (hi - lo)..record.runs.end - (hi - lo);
                }
            }
            for mark in window.marks.iter_mut() {
                mark.runs -= hi - lo;
                mark.code -= cut;
            }
        }
        window
            .marks
            .front_mut()
            .expect("a first position")
            .lines
            .start = upto;
        self.index = YIndex::default();
    }

    /// Drops the last position's code lines from `from` on.
    fn window_evict_code_back(&mut self, from: usize) {
        let window = self.window.as_mut().expect("windowed layout");
        let len = window.marks.len();
        let last = window.marks.back().expect("a last position").clone();
        let from = from.clamp(last.lines.start, last.lines.end);
        let prev_code = if len >= 2 {
            window.marks[len - 2].code
        } else {
            0
        };
        let records = &self.code_lines[prev_code..last.code];
        let cut = prev_code + records.partition_point(|c| c.unit < from);
        if cut < last.code {
            let lo = self.code_lines[cut].runs.start;
            self.runs.truncate(lo);
            self.code_lines.truncate(cut);
            let mark = window.marks.back_mut().expect("a last position");
            mark.runs = lo;
            mark.code = cut;
        }
        window.marks.back_mut().expect("a last position").lines.end = from;
        self.index = YIndex::default();
    }

    /// Splices a replayed assembly in front of the window: whole
    /// positions from `new_start`, then the seam extension of the first
    /// surviving position.
    fn window_prepend(
        &mut self,
        mut assembly: Assembly,
        new_start: usize,
        extend: Option<(usize, Range<usize>)>,
    ) {
        let (side_base, family_map) = self.merge_refs(&mut assembly.doc);
        for run in &mut assembly.doc.runs {
            if let TextRef::Side { start, .. } = &mut run.text {
                *start += side_base;
            }
            run.family = family_map[run.family as usize];
        }
        let added = PosMarks::of(&assembly.doc, 0..0);
        for record in &mut self.code_lines {
            record.runs = record.runs.start + added.runs..record.runs.end + added.runs;
        }
        let window = self.window.as_mut().expect("windowed layout");
        for mark in window.marks.iter_mut() {
            mark.runs += added.runs;
            mark.rects += added.rects;
            mark.images += added.images;
            mark.math += added.math;
            mark.rows += added.rows;
            mark.code += added.code;
        }
        if let Some((_, lines)) = extend {
            let mark0 = window.marks.front_mut().expect("a seam position");
            mark0.lines.start = lines.start;
        }
        for mark in assembly.marks.drain(..).rev() {
            window.marks.push_front(mark);
        }
        window.start = new_start;
        self.runs.splice(0..0, assembly.doc.runs.drain(..));
        self.rects.splice(0..0, assembly.doc.rects.drain(..));
        self.images.splice(0..0, assembly.doc.images.drain(..));
        self.math_glyphs
            .splice(0..0, assembly.doc.math_glyphs.drain(..));
        self.table_rows
            .splice(0..0, assembly.doc.table_rows.drain(..));
        self.code_lines
            .splice(0..0, assembly.doc.code_lines.drain(..));
        for tb in assembly.doc.checkboxes.drain(..) {
            self.push_checkbox(tb);
        }
        self.index = YIndex::default();
    }

    /// Appends a replayed assembly behind the window: the seam
    /// extension of the last surviving position, then whole positions.
    fn window_append(&mut self, mut assembly: Assembly, extend: Option<(usize, Range<usize>)>) {
        let (side_base, family_map) = self.merge_refs(&mut assembly.doc);
        for run in &mut assembly.doc.runs {
            if let TextRef::Side { start, .. } = &mut run.text {
                *start += side_base;
            }
            run.family = family_map[run.family as usize];
        }
        let base = PosMarks::of(self, 0..0);
        for record in &mut assembly.doc.code_lines {
            record.runs = record.runs.start + base.runs..record.runs.end + base.runs;
        }
        let window = self.window.as_mut().expect("windowed layout");
        if let Some(seam) = assembly.seam.take() {
            let last = window.marks.back_mut().expect("a seam position");
            last.runs += seam.runs;
            last.rects += seam.rects;
            last.images += seam.images;
            last.math += seam.math;
            last.rows += seam.rows;
            last.code += seam.code;
            if let Some((_, lines)) = &extend {
                last.lines.end = lines.end;
            }
        }
        for mark in assembly.marks.drain(..) {
            window.marks.push_back(PosMarks {
                runs: base.runs + mark.runs,
                rects: base.rects + mark.rects,
                images: base.images + mark.images,
                math: base.math + mark.math,
                rows: base.rows + mark.rows,
                code: base.code + mark.code,
                lines: mark.lines,
            });
        }
        self.runs.append(&mut assembly.doc.runs);
        self.rects.append(&mut assembly.doc.rects);
        self.images.append(&mut assembly.doc.images);
        self.math_glyphs.append(&mut assembly.doc.math_glyphs);
        self.table_rows.append(&mut assembly.doc.table_rows);
        self.code_lines.append(&mut assembly.doc.code_lines);
        for tb in assembly.doc.checkboxes.drain(..) {
            self.push_checkbox(tb);
        }
    }

    /// Drops emitted geometry from the vectors' front: the fused
    /// export's drain behind its pagination cursor. Code line records
    /// fully behind the run frontier go with it, the rest shift. The
    /// caller rebases everything of its own that indexes the vectors;
    /// the answer is the count of code line records that went.
    pub(crate) fn drain_front(
        &mut self,
        runs: usize,
        rects: usize,
        images: usize,
        math: usize,
    ) -> usize {
        debug_assert!(self.window.is_none(), "the drain and the window exclude");
        let code = self.code_lines.partition_point(|c| c.runs.end <= runs);
        self.runs.drain(..runs);
        self.rects.drain(..rects);
        self.images.drain(..images);
        self.math_glyphs.drain(..math);
        self.code_lines.drain(..code);
        // The frontier can fall between the rows of one wrapped line:
        // its record stays, with the runs that remain.
        for record in &mut self.code_lines {
            record.runs = record.runs.start.saturating_sub(runs)..record.runs.end - runs;
        }
        self.index = YIndex::default();
        code
    }

    /// Rebuilds the side buffer over the live references once evictions
    /// have left it mostly garbage. The threshold keeps the walk off
    /// every frame.
    fn compact_side(&mut self) {
        let live: usize = self
            .runs
            .iter()
            .filter_map(|r| match r.text {
                TextRef::Side { len, .. } => {
                    Some(len as usize + usize::from(r.before) + usize::from(r.after))
                }
                TextRef::Model { .. } => None,
            })
            .sum();
        if self.side.len() < 64 * 1024 || self.side.len() < live * 2 {
            return;
        }
        let mut side = String::with_capacity(live);
        for run in &mut self.runs {
            if let TextRef::Side { start, len } = &mut run.text {
                // With the letters of the run's word around it, which a
                // reader takes beside the run's own.
                let (before, after) = (u32::from(run.before), u32::from(run.after));
                let text = &self.side[(*start - before) as usize..(*start + *len + after) as usize];
                *start = side.len() as u32 + before;
                side.push_str(text);
            }
        }
        self.side = side;
    }
}

/// Seeds every fill's shaping through the pool in ascending key order
/// and answers the taker the assemblies consume with. Without a pool
/// the taker answers nothing and the replay shapes serially.
fn seed_fills(
    doc: &Document,
    theme: &Theme,
    cfg: &ViewConfig,
    table: &BlockTable,
    pool: Option<&std::sync::Arc<crate::layout::pool::ShapePool>>,
    first: &FillPlan,
    second: Option<&FillPlan>,
) -> impl Fn(StepKey) -> Option<crate::layout::pool::Shaped> {
    let claimed = pool.map(|pool| {
        let generation = pool.begin();
        let ctx = std::sync::Arc::new(ShapeCtx {
            theme: theme.clone(),
            cfg: cfg.clone(),
            source: std::sync::Arc::clone(&doc.source),
        });
        seed_plan(doc, table, pool, generation, &ctx, first);
        if let Some(second) = second {
            seed_plan(doc, table, pool, generation, &ctx, second);
        }
        (std::sync::Arc::clone(pool), generation)
    });
    move |key| {
        claimed
            .as_ref()
            .and_then(|(pool, generation)| pool.take(*generation, key))
    }
}

fn seed_plan(
    doc: &Document,
    table: &BlockTable,
    pool: &crate::layout::pool::ShapePool,
    generation: u64,
    ctx: &std::sync::Arc<ShapeCtx>,
    plan: &FillPlan,
) {
    let seed_lines = |position: usize, lines: Range<usize>| {
        let entry = &table.entries[position];
        let block = &doc.blocks[entry.block as usize];
        let BlockKind::CodeBlock {
            lines: source_lines,
            highlights,
            ..
        } = &block.kind
        else {
            return;
        };
        let (x_base, avail) = block_geometry(
            block,
            table.margin,
            table.content_width,
            &ctx.cfg,
            &doc.source,
        );
        for unit_index in lines {
            let unit = unit_text(
                table,
                position,
                unit_index,
                source_lines,
                highlights,
                &doc.source,
            );
            if unit.text.is_empty() {
                continue;
            }
            pool.submit(Job {
                generation,
                key: StepKey::step(position, unit_index),
                ctx: std::sync::Arc::clone(ctx),
                work: Work::CodeLine {
                    line: unit.text.to_string(),
                    segments: unit.segments.into_owned(),
                    block_index: entry.block as usize,
                    line_index: unit.line,
                    unit: unit_index,
                    piece: unit.piece,
                    x0: x_base + entry.pad,
                    size: code_face(doc.plain_file, &ctx.cfg).1 * ctx.cfg.zoom,
                    line_height: entry.line_height,
                    wrap_width: (avail - 2.0 * entry.pad).max(40.0),
                    prose: doc.plain_file,
                },
            });
        }
    };
    let seam_first = plan
        .extend
        .as_ref()
        .is_some_and(|(p, _)| *p < plan.positions.start);
    if seam_first {
        if let Some((position, lines)) = &plan.extend {
            seed_lines(*position, lines.clone());
        }
    }
    for position in plan.positions.clone() {
        let entry = &table.entries[position];
        if entry.flags & ENTRY_SILENT != 0 {
            continue;
        }
        let block = &doc.blocks[entry.block as usize];
        if entry.flags & ENTRY_CODE != 0 {
            let total = code_unit_count(doc, table, position);
            seed_lines(position, table.lines_over(position, total, &plan.fill));
            continue;
        }
        if !poolable(block) {
            continue;
        }
        let Some((heading, _, base_size)) = block_metrics(block, &ctx.cfg, doc.plain_file) else {
            continue;
        };
        let (x_base, avail) = block_geometry(
            block,
            table.margin,
            table.content_width,
            &ctx.cfg,
            &doc.source,
        );
        pool.submit(Job {
            generation,
            key: StepKey::step(position, 0),
            ctx: std::sync::Arc::clone(ctx),
            work: Work::Block {
                block: block.clone(),
                block_index: entry.block as usize,
                heading,
                base_size,
                x_base,
                avail,
            },
        });
    }
    if !seam_first {
        if let Some((position, lines)) = &plan.extend {
            seed_lines(*position, lines.clone());
        }
    }
}

/// Replays a fill plan into an assembly, whole positions and the seam
/// extension in document order.
#[allow(clippy::too_many_arguments)]
fn replay_fill(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    table: &BlockTable,
    plan: &FillPlan,
    take: &impl Fn(StepKey) -> Option<crate::layout::pool::Shaped>,
) -> Assembly {
    let mut assembly = Assembly::default();
    let seam_first = plan
        .extend
        .as_ref()
        .is_some_and(|(p, _)| *p < plan.positions.start);
    if seam_first {
        if let Some((position, lines)) = &plan.extend {
            replay_code_lines(
                doc,
                theme,
                fonts,
                cfg,
                table,
                *position,
                lines.clone(),
                take,
                &mut assembly.doc,
            );
            assembly.seam = Some(PosMarks::of(&assembly.doc, 0..0));
        }
    }
    for position in plan.positions.clone() {
        let lines = replay_position(
            doc,
            theme,
            fonts,
            media,
            cfg,
            table,
            position,
            &plan.fill,
            take,
            &mut assembly.doc,
        );
        assembly.marks.push(PosMarks::of(&assembly.doc, lines));
    }
    if !seam_first {
        if let Some((position, lines)) = &plan.extend {
            replay_code_lines(
                doc,
                theme,
                fonts,
                cfg,
                table,
                *position,
                lines.clone(),
                take,
                &mut assembly.doc,
            );
        }
    }
    assembly
}

/// Re-emits one recorded position at its recorded y: the notes rule,
/// the alert title, the kind emission, centering and the quote
/// decoration, exactly as the pass placed them. Answers the line range
/// materialized for a code block.
#[allow(clippy::too_many_arguments)]
fn replay_position(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    table: &BlockTable,
    position: usize,
    fill: &Range<DocY>,
    take: &impl Fn(StepKey) -> Option<crate::layout::pool::Shaped>,
    out: &mut LayoutDoc,
) -> Range<usize> {
    let entry = &table.entries[position];
    if let Some((rule_position, y)) = table.notes_rule {
        if rule_position == position {
            out.rects.push(DecoRect::fill(
                table.margin,
                y,
                table.content_width,
                DocY::from((1.0 * cfg.zoom).max(1.0)),
                theme.blocks.rule,
            ));
        }
    }
    if entry.flags & ENTRY_SILENT != 0 {
        return 0..0;
    }
    let block = &doc.blocks[entry.block as usize];
    let (heading, _, base_size) =
        block_metrics(block, cfg, doc.plain_file).expect("a non-silent entry has metrics");
    let (x_base, avail) =
        block_geometry(block, table.margin, table.content_width, cfg, &doc.source);
    let rect_mark = out.rects.len();
    let mut scratch = LayoutDoc::default();
    if entry.flags & ENTRY_ALERT_TITLE != 0 {
        let kind = block.alert.expect("an alert title has a kind");
        shape_alert_title(
            fonts,
            theme,
            cfg,
            &doc.source,
            kind,
            entry.block as usize,
            x_base,
            avail,
            &mut scratch,
        );
        // The title opens its panel, a pad under the panel's top.
        out.splice(&mut scratch, entry.y + DocY::from(quote_pad(cfg)));
    }
    // The block's own lines start here, after the title of an alert it
    // opens: the alignment moves them and leaves the title.
    let lines_mark = Marks {
        rects: out.rects.len(),
        runs: out.runs.len(),
        images: out.images.len(),
        math: out.math_glyphs.len(),
    };
    let mut lines = 0..0;
    if entry.flags & ENTRY_CODE != 0 {
        if code_framed(doc) {
            for rect in code_panel_rects(theme, cfg, x_base, avail, entry.content_y, entry.height) {
                out.rects.push(rect);
            }
        }
        let total = code_unit_count(doc, table, position);
        lines = table.lines_over(position, total, fill);
        replay_code_lines(
            doc,
            theme,
            fonts,
            cfg,
            table,
            position,
            lines.clone(),
            take,
            out,
        );
        if entry.flags & ENTRY_NOTE != 0 {
            if let BlockKind::CodeBlock { lines, .. } = &block.kind {
                let kept = media.diagrams();
                if let Err(refused) = kept.diagram(fonts, cfg, lines, &doc.source, avail) {
                    let under = entry.content_y + entry.height;
                    let index = entry.block as usize;
                    place_note(
                        fonts, theme, cfg, &refused, index, x_base, under, avail, out,
                    );
                }
            }
        }
    } else {
        match take(StepKey::step(position, 0)) {
            Some(shaped) => {
                let mut ready = shaped.scratch;
                out.splice(&mut ready, entry.content_y);
            }
            None => {
                let summary_open = match &block.kind {
                    BlockKind::Summary { group, .. } => doc.details[*group as usize].open,
                    _ => false,
                };
                shape_kind(
                    fonts,
                    theme,
                    cfg,
                    &doc.source,
                    media,
                    block,
                    entry.block as usize,
                    heading,
                    base_size,
                    x_base,
                    avail,
                    summary_open,
                    &mut scratch,
                );
                out.splice(&mut scratch, entry.content_y);
            }
        }
    }
    if let Some(factor) = block.align_factor() {
        align_lines(
            out,
            lines_mark.runs,
            lines_mark.rects,
            lines_mark.images,
            lines_mark.math,
            x_base,
            avail,
            factor,
        );
    }
    if entry.deco_top.is_finite() {
        let decoration = quote_decoration(
            theme,
            cfg,
            block,
            table.margin,
            table.content_width,
            entry.deco_top,
            entry.bottom(),
            &doc.source,
        );
        out.rects.splice(rect_mark..rect_mark, decoration);
    }
    lines
}

/// Re-shapes a recorded code block's units `lines` at their recorded
/// tops.
#[allow(clippy::too_many_arguments)]
fn replay_code_lines(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    table: &BlockTable,
    position: usize,
    lines: Range<usize>,
    take: &impl Fn(StepKey) -> Option<crate::layout::pool::Shaped>,
    out: &mut LayoutDoc,
) {
    if lines.is_empty() {
        return;
    }
    let entry = &table.entries[position];
    let block = &doc.blocks[entry.block as usize];
    let BlockKind::CodeBlock {
        lines: source_lines,
        highlights,
        ..
    } = &block.kind
    else {
        return;
    };
    let (x_base, avail) =
        block_geometry(block, table.margin, table.content_width, cfg, &doc.source);
    let x0 = x_base + entry.pad;
    let wrap_width = (avail - 2.0 * entry.pad).max(40.0);
    let size = code_face(doc.plain_file, cfg).1 * cfg.zoom;
    let base = entry.content_y + DocY::from(entry.pad);
    let tall = table.tall_of(position);
    let (mut extra, mut next_tall) = table.extra_above(position, lines.start);
    let mut scratch = LayoutDoc::default();
    for line in lines {
        let top = code_line_y(base, line, entry.line_height, extra);
        let unit = unit_text(table, position, line, source_lines, highlights, &doc.source);
        if !unit.text.is_empty() {
            match take(StepKey::step(position, line)) {
                Some(shaped) => {
                    let mut ready = shaped.scratch;
                    out.splice(&mut ready, top);
                }
                None => {
                    shape_code_line_step(
                        fonts,
                        theme,
                        cfg,
                        unit.text,
                        &unit.segments,
                        entry.block as usize,
                        unit.line,
                        line,
                        unit.piece,
                        x0,
                        size,
                        entry.line_height,
                        wrap_width,
                        doc.plain_file,
                        &mut scratch,
                    );
                    out.splice(&mut scratch, top);
                }
            }
        }
        if next_tall < tall.len() && tall[next_tall].1 as usize == line {
            extra += DocY::from(tall[next_tall].2) - DocY::from(entry.line_height);
            next_tall += 1;
        }
    }
}

/// The tail every block runs once its height is known: centering, the
/// quote decoration, and the advance of the carried state.
#[allow(clippy::too_many_arguments)]
fn finish_block(
    theme: &Theme,
    cfg: &ViewConfig,
    block: &Block,
    frame: Frame,
    height: DocY,
    out: &mut LayoutDoc,
    pass: &mut LayoutPass,
    doc: &Document,
) {
    if let Some(factor) = block.align_factor() {
        align_lines(
            out,
            frame.lines.runs,
            frame.lines.rects,
            frame.lines.images,
            frame.lines.math,
            frame.x_base,
            frame.avail,
            factor,
        );
    }

    // Quote decoration wraps the block, extending over the gap when the
    // previous block continues the same region (quote or alert), so
    // consecutive quoted blocks read as one. Inserted at the block's rect
    // mark to paint under the block's own rects (pills, strikes, panels).
    let mut deco_top = DocY::NAN;
    let mut tail = out.table.entries.last().map_or(0.0, |entry| entry.tail);
    let mut panel_pad = None;
    if block.quote_depth > 0 {
        let continues = joins_panel(pass.prev_quote_depth, pass.prev_alert, block);
        // The previous block's trailing space belongs to the region
        // too, plus one pixel of overlap into its panel: rasterization
        // rounds abutting edges independently and a shared fractional
        // edge can otherwise leave an uncovered row.
        let top = if continues {
            pass.cursor - DocY::from(frame.gap) - DocY::from(pass.prev_space_below) - 1.0
        } else {
            frame.region_top
        };
        deco_top = top;
        // The last block of a panel has the panel's pad under its
        // lines: the block the pass places next does not go on with
        // the panel, or the page ends here. The pass's position is
        // already that next block's.
        let goes_on = next_emitting(doc, &pass.order[pass.position..])
            .is_some_and(|next| joins_panel(block.quote_depth, block.alert, next));
        if !goes_on {
            panel_pad = Some(quote_pad(cfg));
            tail += quote_pad(cfg);
        }
        let decoration = quote_decoration(
            theme,
            cfg,
            block,
            pass.margin,
            pass.content_width,
            top,
            pass.cursor + height + DocY::from(tail),
            &doc.source,
        );
        out.rects
            .splice(frame.marks.rects..frame.marks.rects, decoration);
    }
    out.table.finish(height, deco_top, panel_pad);

    let below = if pass.plain {
        0.0
    } else {
        cfg.measures.space_below(frame.base_size)
    };
    pass.cursor += height + DocY::from(tail) + DocY::from(below);
    pass.prev_quote_depth = block.quote_depth;
    pass.prev_alert = block.alert;
    pass.prev_is_list = frame.is_list;
    pass.prev_space_below = below;
}

/// Shapes an alert region's bold title line into the scratch; the runs
/// carry the marker span, decoration outside selection and search.
/// Shared by the pass and the window replay.
#[allow(clippy::too_many_arguments)]
fn shape_alert_title(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    kind: AlertKind,
    block_index: usize,
    x_base: f32,
    avail: f32,
    scratch: &mut LayoutDoc,
) -> DocY {
    let title = [Span::plain(alert_title(kind))];
    let base = BlockStyle {
        size: cfg.body_size * cfg.zoom,
        color: alert_color(theme, kind),
        bold: true,
        block_index,
        justify: false,
        align: None,
    };
    let title_h = shape_block(
        fonts, theme, cfg, source, &title, false, &base, x_base, 0.0, avail, scratch,
    );
    // The title is a decoration with no model home; it takes no part in
    // selection or search.
    for run in &mut scratch.runs {
        run.span = usize::MAX;
    }
    title_h
}

/// The quote region's panel and bars wrapping a block from `top` to
/// `bottom`, in paint order: shared by the pass's tail and the window
/// replay so both produce the same rectangles.
#[allow(clippy::too_many_arguments)]
fn quote_decoration(
    theme: &Theme,
    cfg: &ViewConfig,
    block: &Block,
    margin: f32,
    content_width: f32,
    top: DocY,
    bottom: DocY,
    source: &str,
) -> Vec<DecoRect> {
    let panel_h = bottom - top;
    let rtl = block_rtl(block, source, cfg.direction);
    let mut decoration = vec![DecoRect::fill(
        margin,
        top,
        content_width,
        panel_h,
        theme.blocks.quote_bg,
    )];
    for level in 0..block.quote_depth {
        let bar = match block.alert {
            Some(kind) if level == 0 => alert_color(theme, kind),
            _ => theme.blocks.quote_bar,
        };
        let bar_w = 3.0 * cfg.zoom;
        let step = level as f32 * metrics::INDENT * cfg.zoom;
        let bar_x = if rtl {
            margin + content_width - bar_w - step
        } else {
            margin + step
        };
        decoration.push(DecoRect::fill(bar_x, top, bar_w, panel_h, bar));
    }
    decoration
}

/// Whether code blocks in this document draw the panel frame. A code
/// or text file is a page that is its lines, not a page containing
/// code: the lines draw on the page itself, no panel, no border, no
/// inner pad, the full width to wrap in. A markdown fence always keeps
/// the panel, even when the fence is the whole file.
pub fn code_framed(doc: &Document) -> bool {
    !(doc.code_file || doc.plain_file)
}

/// The face code lines draw in: a plain text file's lines are prose
/// and keep the body face and color; every other code line is code.
/// The face and the zoomed size a file of lines draws its text in, what
/// the line numbers size themselves from before a layout exists.
pub fn line_face<'a>(doc: &Document, cfg: &'a ViewConfig) -> (&'a str, f32) {
    let (family, size) = code_face(doc.plain_file, cfg);
    (family, size * cfg.zoom)
}

fn code_face(plain: bool, cfg: &ViewConfig) -> (&str, f32) {
    if plain {
        (&cfg.body_family, cfg.body_size)
    } else {
        (&cfg.code_family, cfg.code_size)
    }
}

/// Opens a code block: the panel and border take their final index with a
/// provisional height, so later lines only grow them. A frameless block
/// pushes no rects and pads nothing.
#[allow(clippy::too_many_arguments)]
fn open_code(
    theme: &Theme,
    cfg: &ViewConfig,
    block_index: usize,
    frame: Frame,
    counts: ElementCounts,
    framed: bool,
    plain: bool,
    refused: Option<Refused>,
    out: &mut LayoutDoc,
    pass: &LayoutPass,
) -> OpenCode {
    let size = code_face(plain, cfg).1 * cfg.zoom;
    let line_height = cfg.measures.row(size);
    let pad = if framed {
        metrics::CODE_PAD * cfg.zoom
    } else {
        0.0
    };
    // Long lines wrap inside the panel instead of overflowing it, so the
    // panel height follows the shaped lines.
    let wrap_width = (frame.avail - 2.0 * pad).max(40.0);
    let y0 = pass.cursor;
    let panel = out.rects.len();
    let height = DocY::from(2.0 * pad);
    if framed {
        for rect in code_panel_rects(theme, cfg, frame.x_base, frame.avail, y0, height) {
            out.rects.push(rect);
        }
    }
    OpenCode {
        block: block_index,
        // place_block advanced past this block one line above.
        position: pass.position - 1,
        frame,
        panel,
        framed,
        y0,
        pad,
        size,
        line_height,
        wrap_width,
        unit: 0,
        extra: 0.0,
        kept: None,
        counts,
        refused,
    }
}

/// A code panel's background and border, shared by the pass's open and
/// the window replay.
fn code_panel_rects(
    theme: &Theme,
    cfg: &ViewConfig,
    x_base: f32,
    avail: f32,
    y0: DocY,
    height: DocY,
) -> [DecoRect; 2] {
    let radius = metrics::CORNER_RADIUS * cfg.zoom;
    let blocks = &theme.blocks;
    [
        DecoRect::fill(x_base, y0, avail, height, blocks.code_bg).rounded(radius, radius),
        DecoRect::fill(x_base, y0, avail, height, blocks.code_border)
            .rounded(radius, radius)
            .stroked((1.0 * cfg.zoom).max(1.0)),
    ]
}

/// Places one unit of the open code block and grows its panel, or closes
/// the block once its last unit is placed.
fn place_code_line(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    mut open: OpenCode,
    out: &mut LayoutDoc,
    pass: &mut LayoutPass,
) {
    let block = &doc.blocks[open.block];
    let BlockKind::CodeBlock {
        lines, highlights, ..
    } = &block.kind
    else {
        return;
    };
    let units = out.table.unit_of(open.position, lines.len());
    if open.unit >= units {
        let height = open.line_top() - open.y0 + DocY::from(open.pad);
        if let Some(refused) = &open.refused {
            let under = open.y0 + height;
            let Frame { x_base, avail, .. } = open.frame;
            let note = place_note(
                fonts, theme, cfg, refused, open.block, x_base, under, avail, out,
            );
            out.table.push_note(note);
        }
        finish_block(theme, cfg, block, open.frame, height, out, pass, doc);
        // With no unit kept, the place of the empty range still counts: a
        // slide adds the units before it or after it. It is after the
        // units that are above the end of the range, as in a replay.
        let kept = open.kept.unwrap_or_else(|| {
            let end = pass.retain.map_or(0, |(scroll, viewport_h)| {
                let range = retain_range(scroll, viewport_h);
                out.table.lines_over(open.position, units, &range).end
            });
            end..end
        });
        settle_retention(out, pass, &open.counts, kept);
        return;
    }

    let top = open.line_top();
    let unit = unit_text(
        &out.table,
        open.position,
        open.unit,
        lines,
        highlights,
        &doc.source,
    );
    let (runs_mark, code_mark) = (out.runs.len(), out.code_lines.len());
    let x0 = open.frame.x_base + open.pad;
    let mut advance = open.line_height;
    // A unit of plain ASCII past the kept units of a long block: its
    // height by the count, with no shaping.
    let counted = match (&pass.counter, pass.retain) {
        (Some(widths), Some((scroll, viewport_h)))
            if pass.counting == Some(open.position)
                && !unit.text.is_empty()
                && widths.is_for(open.size)
                && super::rows::countable(unit.text)
                && highlights.get(unit.line).is_none_or(|s| regular_face(s)) =>
        {
            let height = widths.height(unit.text, open.wrap_width, open.line_height);
            let range = retain_range(scroll, viewport_h);
            let inside = top <= range.end && top + DocY::from(height) >= range.start;
            let contiguous = open.kept.as_ref().is_none_or(|kept| kept.end == open.unit);
            (!(inside && contiguous)).then_some(height)
        }
        _ => None,
    };
    if let Some(height) = counted {
        #[cfg(debug_assertions)]
        {
            let mut scratch = LayoutDoc::default();
            let shaped = shape_code_line_step(
                fonts,
                theme,
                cfg,
                unit.text,
                &unit.segments,
                open.block,
                unit.line,
                open.unit,
                unit.piece,
                x0,
                open.size,
                open.line_height,
                open.wrap_width,
                doc.plain_file,
                &mut scratch,
            );
            debug_assert_eq!(
                height.to_bits(),
                shaped.to_bits(),
                "unit {} counted {height}, shaped {shaped}",
                open.unit
            );
        }
        advance = height;
        if advance != open.line_height {
            out.table
                .push_tall(open.position, open.unit as u32, advance);
        }
    } else if !unit.text.is_empty() {
        let key = StepKey::step(open.position, open.unit);
        let pooled = pass
            .pool
            .as_ref()
            .and_then(|pool| pool.take(pass.pool_generation, key));
        let shaped = match pooled {
            Some(shaped) => {
                let mut scratch = shaped.scratch;
                out.splice(&mut scratch, top);
                pass.scratch = scratch;
                super::length_f32(shaped.height)
            }
            None => {
                let mut scratch = std::mem::take(&mut pass.scratch);
                let advance = shape_code_line_step(
                    fonts,
                    theme,
                    cfg,
                    unit.text,
                    &unit.segments,
                    open.block,
                    unit.line,
                    open.unit,
                    unit.piece,
                    x0,
                    open.size,
                    open.line_height,
                    open.wrap_width,
                    doc.plain_file,
                    &mut scratch,
                );
                out.splice(&mut scratch, top);
                pass.scratch = scratch;
                advance
            }
        };
        advance = shaped;
        if advance != open.line_height {
            out.table
                .push_tall(open.position, open.unit as u32, advance);
        }
    }
    // A unit outside the retention bound was measured and drops; one
    // that would leave a gap in the kept segment drops too, and the
    // slide materializes it later.
    if let Some((scroll, viewport_h)) = pass.retain {
        let range = retain_range(scroll, viewport_h);
        let inside = top <= range.end && top + DocY::from(advance) >= range.start;
        let contiguous = open.kept.as_ref().is_none_or(|kept| kept.end == open.unit);
        if inside && contiguous {
            match &mut open.kept {
                Some(kept) => kept.end = open.unit + 1,
                None => open.kept = Some(open.unit..open.unit + 1),
            }
        } else {
            out.runs.truncate(runs_mark);
            out.code_lines.truncate(code_mark);
            if out.index.runs.indexed > runs_mark {
                out.index.runs.clear();
            }
            // A unit of a long block was measured and dropped: from
            // here the block's units in the code face are counted where
            // a unit allows it.
            if pass.counting != Some(open.position)
                && !doc.plain_file
                && units - open.unit >= COUNT_FROM
            {
                if !pass.counter.as_ref().is_some_and(|w| w.is_for(open.size)) {
                    let face = code_face(doc.plain_file, cfg).0;
                    pass.counter = super::rows::Widths::of(fonts, face, open.size);
                }
                if pass.counter.is_some() {
                    pass.counting = Some(open.position);
                }
            }
        }
    }
    if advance != open.line_height {
        open.extra += DocY::from(advance) - DocY::from(open.line_height);
    }
    open.unit += 1;

    if open.framed {
        let height = open.line_top() - open.y0 + DocY::from(open.pad);
        out.rects[open.panel].height = height;
        out.rects[open.panel + 1].height = height;
    }
    pass.open = Some(open);
}

struct BlockStyle {
    size: f32,
    color: Rgba,
    bold: bool,
    block_index: usize,
    /// Justify this block's segments; runs then split per word so paint
    /// can re-shape each at its stretched position.
    justify: bool,
    /// The alignment of the block's lines, a table cell's from its
    /// column; `None` leaves each line its natural one.
    align: Option<Align>,
}

/// A column's mark as the alignment of its cells' lines; a column
/// without a mark leaves them to their direction.
fn cell_align(column: ColumnAlign) -> Option<Align> {
    match column {
        ColumnAlign::Auto => None,
        ColumnAlign::Left => Some(Align::Left),
        ColumnAlign::Center => Some(Align::Center),
        ColumnAlign::Right => Some(Align::Right),
    }
}

fn heading_color(theme: &Theme, level: u8) -> Rgba {
    match level {
        1 => theme.headings.h1,
        2 => theme.headings.h2,
        3 => theme.headings.h3,
        4 => theme.headings.h4,
        5 => theme.headings.h5,
        _ => theme.headings.h6,
    }
}

/// Resolved visual properties of one model span.
struct SpanStyle {
    family: String,
    size: f32,
    weight: Weight,
    italic: bool,
    strike: bool,
    underline: bool,
    /// Dotted underline; an abbreviation with an expansion to show.
    abbr: bool,
    color: Rgba,
    /// Background pill color for inline code and mark highlights.
    pill: Option<Rgba>,
    /// Baseline shift: positive raises (superscripts), negative lowers.
    rise: f32,
}

fn span_style(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    base: &BlockStyle,
    span: &Span,
) -> SpanStyle {
    let code = span.code;
    let footnote = span
        .link
        .as_deref()
        .is_some_and(|l| l.starts_with("footnote:"));
    let color = if span.link.is_some() {
        theme.text.link
    } else if span.math {
        theme.text.math
    } else if code {
        theme.text.inline_code
    } else if span.strike {
        theme.text.strike
    } else if base.bold {
        base.color
    } else if span.bold {
        theme.text.bold
    } else if span.italic {
        theme.text.italic
    } else {
        base.color
    };
    let mut size = if code || span.math {
        cfg.code_size * cfg.zoom * (base.size / (cfg.body_size * cfg.zoom))
    } else {
        base.size
    };
    let mut rise = 0.0;
    if footnote {
        size *= 0.7;
        rise = 0.3 * base.size;
    }
    match span.script {
        SpanScript::Sup => {
            size *= 0.7;
            rise = 0.3 * base.size;
        }
        SpanScript::Sub => {
            size *= 0.7;
            rise = -0.12 * base.size;
        }
        SpanScript::Small => size *= 0.85,
        SpanScript::None => {}
    }
    let family = if code || span.math {
        cfg.code_family.clone()
    } else {
        cfg.body_family.clone()
    };
    let weight = if base.bold || span.bold {
        Weight::BOLD
    } else {
        Weight::NORMAL
    };
    SpanStyle {
        weight: fonts.weight_for(&family, weight),
        family,
        size,
        italic: span.italic || span.math,
        strike: span.strike,
        underline: span.underline,
        abbr: span.abbr.is_some(),
        color,
        // A mark highlight outranks the code pill when both apply.
        pill: if span.mark {
            Some(theme.ui.search_match_bg)
        } else {
            code.then_some(theme.text.inline_code_bg)
        },
        rise,
    }
}

/// Shapes one block's spans into positioned runs. Hard-break spans ("\n")
/// split the block into segments whose lines sit flush. Returns the height.
#[allow(clippy::too_many_arguments)]
fn shape_block(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    spans: &[Span],
    model_spans: bool,
    base: &BlockStyle,
    x0: f32,
    y0: DocY,
    content_width: f32,
    out: &mut LayoutDoc,
) -> DocY {
    shape_block_lines(
        fonts,
        theme,
        cfg,
        source,
        spans,
        model_spans,
        base,
        x0,
        y0,
        content_width,
        None,
        out,
    )
}

/// As `shape_block`; with `boxes`, the spans of the stretch are laid
/// out, and a span that is a box is a mark in the text of its line,
/// which the rows place (`LineBoxes`).
#[allow(clippy::too_many_arguments)]
fn shape_block_lines(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    spans: &[Span],
    model_spans: bool,
    base: &BlockStyle,
    x0: f32,
    y0: DocY,
    content_width: f32,
    boxes: Option<&LineBoxes>,
    out: &mut LayoutDoc,
) -> DocY {
    let line_height = cfg.measures.row(base.size);
    // Spans expand into pieces at this point only. Math literals expand
    // into sup/sub script segments with synthesized text (the model
    // keeps the raw TeX, so the pieces are non-model and land in the
    // side buffer). Arabic and Hebrew stretches split into pieces
    // routed to their designated faces; those pieces keep the span's
    // exact text, so they stay model spans and selection maps through
    // the origin. Code spans never route: code is always LTR in the
    // code face.
    let mut shaped: Vec<Span> = Vec::new();
    let mut origins: Vec<usize> = Vec::new();
    let mut styles: Vec<SpanStyle> = Vec::new();
    let mut model: Vec<bool> = Vec::new();
    for (si, span) in spans.iter().enumerate() {
        if boxes.is_some_and(|boxes| !boxes.stretch.contains(&si)) {
            continue;
        }
        if boxes.is_some_and(|boxes| boxes.of_span[si].is_some()) {
            shaped.push(Span::plain(BOX_MARK.to_string()));
            origins.push(si);
            styles.push(SpanStyle {
                weight: fonts.weight_for(BODY_FAMILY, Weight::NORMAL),
                family: BODY_FAMILY.to_string(),
                size: BOX_MARK_SIZE,
                italic: false,
                strike: false,
                underline: false,
                abbr: false,
                color: base.color,
                pill: None,
                rise: 0.0,
            });
            model.push(false);
        } else if span.math && span.text(source) != "\n" {
            for (text, script) in math_scripts(span.text(source)) {
                let mut piece = span.clone();
                piece.set_text(text);
                let mut style = span_style(fonts, theme, cfg, base, &piece);
                if script != Script::Normal {
                    style.rise = match script {
                        Script::Sup => 0.3 * style.size,
                        _ => -0.12 * style.size,
                    };
                    style.size *= 0.7;
                }
                shaped.push(piece);
                origins.push(si);
                styles.push(style);
                model.push(false);
            }
        } else {
            let text = span.text(source);
            let segments = if span.code {
                vec![(0..text.len(), None)]
            } else {
                crate::style::fonts::script_segments(text)
            };
            if let [(_, family)] = segments.as_slice() {
                let mut style = span_style(fonts, theme, cfg, base, span);
                if let Some(face) = family {
                    style.family = face.to_string();
                    style.italic = false;
                }
                styles.push(style);
                shaped.push(span.clone());
                origins.push(si);
                model.push(model_spans);
            } else {
                for (range, family) in segments {
                    let mut piece = span.clone();
                    piece.set_text(text[range].to_string());
                    let mut style = span_style(fonts, theme, cfg, base, &piece);
                    if let Some(face) = family {
                        style.family = face.to_string();
                        style.italic = false;
                    }
                    shaped.push(piece);
                    origins.push(si);
                    styles.push(style);
                    model.push(model_spans);
                }
            }
        }
    }

    // The direction of the paragraph, decided once for its lines after
    // a hard break, for the chunks of a long one and for its stretches
    // around a row of the flow. The flow has read it for a paragraph
    // with boxes. A text with none has the forced one, or that of its
    // first strong character.
    let rtl = match (boxes, cfg.direction) {
        (Some(boxes), _) => boxes.rtl,
        (None, DirectionMode::Rtl) => true,
        (None, DirectionMode::Ltr) => false,
        (None, DirectionMode::Auto) => {
            crate::style::fonts::paragraph_rtl(shaped.iter().map(|piece| piece.text(source)))
        }
    };

    // The first line of a stretch under a row of the flow starts at
    // its first character that is no space.
    let mut under_row = boxes.is_some_and(|boxes| boxes.under_row);
    let mut height: DocY = 0.0;
    let mut segment: Vec<usize> = Vec::new();
    let mut i = 0;
    while i <= shaped.len() {
        let is_break = i == shaped.len() || shaped[i].text(source) == "\n";
        if is_break {
            let skip_spaces = std::mem::take(&mut under_row);
            if !segment.is_empty() {
                height += shape_segment(
                    fonts,
                    cfg,
                    source,
                    &shaped,
                    &model,
                    &styles,
                    &origins,
                    &segment,
                    skip_spaces,
                    rtl,
                    base,
                    x0,
                    y0 + height,
                    content_width,
                    line_height,
                    boxes,
                    out,
                );
                segment.clear();
            } else if i < shaped.len() {
                height += DocY::from(line_height);
            }
        } else if !shaped[i].text(source).is_empty() {
            // A piece with no text joins no segment: alone after a
            // break it would make an empty line.
            segment.push(i);
        }
        i += 1;
    }
    height
}

/// A prose segment with more pieces than this, or more bytes, shapes
/// in chunks, each chunk its own buffer stacked under the previous one.
/// cosmic-text's span list grows quadratic in the piece count: a
/// paragraph of 32,000 inline spans took 6.5s. A buffer also holds
/// about 340 bytes per byte of its text while it is shaped, so a plain
/// paragraph of 3 MB, one piece, took a gigabyte (Task 428).
const LONG_SEGMENT_PIECES: usize = 1000;
const LONG_SEGMENT_BYTES: usize = 8 * LONG_LINE;

/// Where a chunk of a long segment starts and ends inside its pieces:
/// the bytes of its first piece before it, and the bytes of its last
/// piece inside it. A chunk that is not the segment's last leaves its
/// last visual line for the next chunk, which starts at that line's
/// first byte, so the lines are those of the whole segment
/// (`resume_line` has the rule).
struct ChunkCut {
    head: usize,
    tail: usize,
    leave_last: bool,
}

/// Shapes one hard-break segment of a block: the pieces `segment`
/// indexes, as one buffer or as stacked chunks. With `skip_spaces`,
/// the spaces that open the segment are not laid out: it is shaped
/// from its first other character, as a chunk that starts inside a
/// piece is. `rtl` is the direction of the segment's paragraph.
/// Returns the height.
#[allow(clippy::too_many_arguments)]
fn shape_segment(
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    source: &str,
    spans: &[Span],
    model: &[bool],
    styles: &[SpanStyle],
    origins: &[usize],
    segment: &[usize],
    skip_spaces: bool,
    rtl: bool,
    base: &BlockStyle,
    x0: f32,
    y0: DocY,
    content_width: f32,
    line_height: f32,
    boxes: Option<&LineBoxes>,
    out: &mut LayoutDoc,
) -> DocY {
    // Almost every segment is small and shapes whole; it pays one
    // length pass here and builds its own piece table inside the chunk
    // shaper, nothing more.
    let total: usize = segment.iter().map(|&si| spans[si].text(source).len()).sum();
    // The bytes of the spaces that open the segment, when they are left
    // out. The mark of a box is no space.
    let mut head = 0;
    if skip_spaces {
        for &si in segment {
            let text = spans[si].text(source);
            let spaces = text.len() - text.trim_start_matches(' ').len();
            head += spaces;
            if spaces < text.len() {
                break;
            }
        }
    }
    if head == 0 && segment.len() <= LONG_SEGMENT_PIECES && total <= LONG_SEGMENT_BYTES {
        return shape_segment_chunk(
            fonts,
            cfg,
            source,
            spans,
            model,
            styles,
            origins,
            segment,
            0,
            None,
            None,
            rtl,
            base,
            x0,
            y0,
            content_width,
            line_height,
            boxes,
            out,
        )
        .0;
    }
    // Byte offset of each piece inside the whole segment, and of the
    // first piece of each origin span: the pieces of a split span
    // concatenate to the span's text, so a model reference counts from
    // where the origin starts, not where the piece does. Only a
    // segment big enough to shape in chunks, or one laid out from
    // inside its first pieces, needs the tables over the whole of it.
    let mut offsets: Vec<u32> = Vec::with_capacity(segment.len());
    let mut origin_starts: HashMap<usize, u32> = HashMap::new();
    let mut acc = 0u32;
    for &si in segment {
        offsets.push(acc);
        origin_starts.entry(origins[si]).or_insert(acc);
        acc += spans[si].text(source).len() as u32;
    }
    let mut height: DocY = 0.0;
    let mut from = head as u32;
    while from < acc {
        let first = offsets.partition_point(|&at| at <= from) - 1;
        let mut to = (from as usize + LONG_SEGMENT_BYTES).min(acc as usize) as u32;
        if let Some(&cap) = offsets.get(first + LONG_SEGMENT_PIECES) {
            to = to.min(cap);
        }
        // The cut falls on a character boundary of the piece it is in.
        let holder = offsets.partition_point(|&at| at <= to) - 1;
        let text = spans[segment[holder]].text(source);
        let mut inside = (to - offsets[holder]) as usize;
        if inside < text.len() {
            while !text.is_char_boundary(inside) {
                inside -= 1;
            }
            to = offsets[holder] + inside as u32;
        }
        debug_assert!(to > from, "a chunk holds at least a character");
        let last = offsets.partition_point(|&at| at < to) - 1;
        let cut = ChunkCut {
            head: (from - offsets[first]) as usize,
            tail: (to - offsets[last]) as usize,
            leave_last: to < acc,
        };
        let (chunk_height, next) = shape_segment_chunk(
            fonts,
            cfg,
            source,
            spans,
            model,
            styles,
            origins,
            &segment[first..=last],
            from,
            Some(&origin_starts),
            Some(cut),
            rtl,
            base,
            x0,
            y0 + height,
            content_width,
            line_height,
            boxes,
            out,
        );
        height += chunk_height;
        let at = next.unwrap_or(to);
        debug_assert!(at > from, "a chunk of a long segment moves on");
        from = at;
    }
    height
}

/// Shapes the pieces `chunk` indexes as one buffer. `chunk_base` is
/// the chunk's byte offset inside its segment and `origin_starts` the
/// segment offset of each origin span's first piece, both over the
/// whole segment, so a model reference lands on the span's own bytes
/// whichever chunk shaped it. An unchunked segment passes None and the
/// piece table is built here, over the whole segment it was handed.
/// `cut` trims the first and the last piece to the chunk's bytes.
/// `rtl` is the direction of the chunk's paragraph: a chunk that the
/// shaper would read the other way is shaped with it given
/// (`ChunkLines`). Returns the height, and the segment offset the next
/// chunk starts at when the cut leaves the chunk's last lines to it.
#[allow(clippy::too_many_arguments)]
fn shape_segment_chunk(
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    source: &str,
    spans: &[Span],
    model: &[bool],
    styles: &[SpanStyle],
    origins: &[usize],
    segment: &[usize],
    chunk_base: u32,
    origin_starts: Option<&HashMap<usize, u32>>,
    cut: Option<ChunkCut>,
    rtl: bool,
    base: &BlockStyle,
    x0: f32,
    y0: DocY,
    content_width: f32,
    line_height: f32,
    boxes: Option<&LineBoxes>,
    out: &mut LayoutDoc,
) -> (DocY, Option<u32>) {
    let last_piece = segment.len() - 1;
    let box_of = |piece: usize| boxes.and_then(|boxes| boxes.of_span[origins[piece]].as_ref());
    let texts: Vec<std::borrow::Cow<str>> = segment
        .iter()
        .enumerate()
        .map(|(k, &si)| {
            let text = spans[si].text(source);
            let end = match &cut {
                Some(cut) if k == last_piece => cut.tail,
                _ => text.len(),
            };
            let start = match &cut {
                Some(cut) if k == 0 => cut.head,
                _ => 0,
            };
            crate::style::fonts::shapable(&text[start..end])
        })
        .collect();
    let rich: Vec<(&str, Attrs)> = segment
        .iter()
        .zip(&texts)
        .map(|(&si, text)| {
            let st = &styles[si];
            let mut attrs = Attrs::new()
                .family(Family::Name(&st.family))
                .weight(st.weight)
                .metadata(si);
            if st.italic {
                attrs = attrs.style(Style::Italic);
            }
            if (st.size - base.size).abs() > f32::EPSILON {
                attrs = attrs.metrics(Metrics::new(st.size, line_height));
            }
            if let Some(of_box) = box_of(si) {
                // A letter spacing is counted in ems of the mark's size.
                attrs = attrs.letter_spacing(of_box.width() / st.size);
            }
            (&**text, attrs)
        })
        .collect();
    let default_attrs = Attrs::new().family(Family::Name(&cfg.body_family));
    // Book typography: spaces stretch to the content width, the last
    // visual line of each paragraph stays natural.
    let align = if base.justify {
        Some(Align::Justified)
    } else {
        base.align
    };
    let reads_rtl = crate::style::fonts::paragraph_rtl(texts.iter().map(|text| &**text));
    let lines = if reads_rtl == rtl {
        let mut buffer = Buffer::new(&mut fonts.font_system, Metrics::new(base.size, line_height));
        buffer.set_size(&mut fonts.font_system, Some(content_width), None);
        buffer.set_rich_text(
            &mut fonts.font_system,
            rich,
            &default_attrs,
            Shaping::Advanced,
            None,
        );
        if align.is_some() {
            for line in buffer.lines.iter_mut() {
                line.set_align(align);
            }
        }
        buffer.shape_until_scroll(&mut fonts.font_system, false);
        ChunkLines::Shaper(buffer)
    } else {
        // The pieces as a buffer joins them: one text, and the
        // attributes of each piece that are not the default ones.
        let text = texts.concat();
        let mut attrs = AttrsList::new(&default_attrs);
        let mut end = 0;
        for (piece, of_piece) in &rich {
            let start = end;
            end += piece.len();
            if *of_piece != attrs.defaults() {
                attrs.add_span(start..end, of_piece);
            }
        }
        let width = content_width.max(0.0);
        let mut shape = crate::style::fonts::shape_line(fonts, &text, &attrs, rtl);
        crate::style::fonts::open_spans_at_wide_words(&mut shape, base.size, width);
        let rows = shape.layout(
            base.size,
            Some(width),
            Wrap::WordOrGlyph,
            align,
            None,
            Hinting::default(),
        );
        ChunkLines::Given {
            text,
            shape,
            rows,
            line_height,
        }
    };

    // A span text may carry embedded newlines; the buffer splits them
    // into separate lines whose glyph offsets are line-local. Each
    // line's base offset inside the chunk counts the stripped newline
    // back in, one byte, so a model reference lands on the span's own
    // bytes. The buffer splits at every paragraph separator, and
    // `shapable` turns the others (the carriage return, U+0085, U+2029)
    // into blanks, so the newline is the only one it drops here.
    // The unchunked path's piece table: each piece with its offset in
    // the segment, the first of an origin span being where a model
    // reference counts from. A handful of pieces, so a scan answers.
    let local_starts: Vec<(usize, u32)> = if origin_starts.is_none() {
        let mut acc = chunk_base;
        segment
            .iter()
            .map(|&si| {
                let at = (si, acc);
                acc += spans[si].text(source).len() as u32;
                at
            })
            .collect()
    } else {
        Vec::new()
    };
    let origin_start_of = |origin: usize| -> u32 {
        match origin_starts {
            Some(map) => map.get(&origin).copied().unwrap_or(0),
            None => local_starts
                .iter()
                .find(|(si, _)| origins[*si] == origin)
                .map_or(0, |(_, at)| *at),
        }
    };
    let mut line_offsets: Vec<u32> = Vec::with_capacity(lines.count());
    let mut line_acc = chunk_base;
    for line in 0..lines.count() {
        line_offsets.push(line_acc);
        line_acc += lines.text(line).len() as u32 + 1;
    }

    // Inline code is drawn as written: a span is one run across its
    // changes of level. Justification cuts a span at its spaces, so a
    // span that holds one is cut as the text around it.
    let as_written: Vec<bool> = spans
        .iter()
        .map(|s| s.code && (!base.justify || !s.text(source).contains(is_space)))
        .collect();
    let resume = if cut.as_ref().is_some_and(|cut| cut.leave_last) {
        resume_line(lines.rows(), &line_offsets, chunk_base)
    } else {
        None
    };
    // Where each piece ends in the buffer's text, with its index in the
    // spans: a glyph of two pieces is cut there. A text of one piece
    // has no such glyph, and no list.
    let mut piece_end = 0;
    let pieces: Vec<(usize, usize)> = if segment.len() < 2 {
        Vec::new()
    } else {
        segment
            .iter()
            .zip(&texts)
            .map(|(&si, text)| {
                piece_end += text.len();
                (piece_end, si)
            })
            .collect()
    };
    // Two pieces that a reader finds side by side: two pieces of the
    // model that are of one span or of two spans that follow each
    // other, or two pieces of text made here. The shaper shapes them
    // together when their face is the same.
    let beside = |a: usize, b: usize| {
        let (one, two) = (&styles[a], &styles[b]);
        let found = if model[a] && model[b] {
            origins[b] == origins[a] || origins[b] == origins[a] + 1
        } else {
            !model[a] && !model[b]
        };
        found && one.family == two.family && one.weight == two.weight && one.italic == two.italic
    };
    let mut height = 0.0_f32;
    // How far the rows are moved down, for the boxes taller or deeper
    // than their row.
    let mut lowered: DocY = 0.0;
    // Where the row above ends, with what its boxes pass under it.
    let mut floor = y0;
    let under = cfg.measures.small_gap(base.size);
    let mut work = LineWork::default();
    let mut parted = Vec::new();
    let mut cut_at = Vec::new();
    // Where each word of a buffer line starts, read when two runs of
    // the line touch.
    let mut word_starts: (usize, Vec<usize>) = (usize::MAX, Vec::new());
    for (visual_line, run) in lines.rows().enumerate() {
        if resume.is_some_and(|(line, _)| line == visual_line) {
            break;
        }
        height = height.max(run.line_top + line_height);
        let line_text = lines.text(run.line_i);
        let line_base = line_offsets[run.line_i];
        let line_start = (line_base - chunk_base) as usize;
        let glyphs = trim_trailing_spaces(run.glyphs, line_text);
        let glyphs = spans_apart(
            &mut parted,
            &mut cut_at,
            glyphs,
            line_text,
            line_start,
            &pieces,
            run.rtl,
        );
        // The boxes of the row, read before its runs are made. A box
        // stays in its row: what passes above the row moves it down,
        // so that nothing reaches the row above, and what passes under
        // it moves the next row down. A formula on a row of text has
        // `under` below it. A row of formulas alone is a row of its
        // own: it has the baseline and the depth of one, since the
        // mark's size says nothing of a row of text, and the row after
        // it in the paragraph starts `under` lower. A row of pictures
        // alone is a row of text.
        let mut line_y = run.line_y;
        let (mut above, mut below) = (0.0_f32, 0.0_f32);
        if let Some(boxes) = boxes {
            if boxes.after_alone.take() {
                lowered += DocY::from(under);
            }
            let mut row_boxes = glyphs
                .iter()
                .filter_map(|glyph| box_of(glyph.metadata))
                .peekable();
            if row_boxes.peek().is_some() {
                let alone = glyphs
                    .iter()
                    .any(|glyph| matches!(box_of(glyph.metadata), Some(LineBox::Formula(..))))
                    && glyphs.iter().all(|glyph| {
                        box_of(glyph.metadata).is_some()
                            || line_text[glyph.start..glyph.end].trim().is_empty()
                    });
                if alone {
                    line_y = run.line_top + 0.75 * line_height;
                }
                for of_box in row_boxes {
                    let (top, bottom) = of_box.extent(line_y - run.line_top, line_height);
                    let gap = match of_box {
                        LineBox::Formula(..) if !alone => under,
                        _ => 0.0,
                    };
                    above = above.max(-top);
                    below = below.max(bottom + gap - line_height);
                }
                boxes.after_alone.set(alone);
            }
        }
        lowered += DocY::from(above);
        let row_y0 = y0 + lowered;
        debug_assert!(
            boxes.is_none() || row_y0 + DocY::from(run.line_top - above) >= floor - 0.01,
            "a row starts under the boxes of the row above: {} for {floor}",
            row_y0 + DocY::from(run.line_top - above)
        );
        lowered += DocY::from(below);
        floor = row_y0 + DocY::from(run.line_top + line_height + below);
        // The pill open under the previous group of this line, so the
        // words of one phrase share a pill instead of overlapping at
        // their spaces, which doubles a translucent color.
        let mut open_pill: Option<(usize, Rgba)> = None;
        line_runs(
            &mut work,
            glyphs,
            line_text,
            run.rtl,
            base.justify,
            &as_written,
        );
        let runs = join_runs(&mut work, line_text, |a, b, edge| {
            if !beside(a, b) || cut_at.contains(&edge) {
                return None;
            }
            if word_starts.0 != run.line_i {
                word_starts.0 = run.line_i;
                word_starts.1.clear();
                if let Some(shape) = lines.shape(run.line_i) {
                    let words = shape.spans.iter().flat_map(|span| &span.words);
                    word_starts
                        .1
                        .extend(words.filter_map(|word| word.glyphs.iter().map(|g| g.start).min()));
                    word_starts.1.sort_unstable();
                }
            }
            let starts = &word_starts.1;
            let next = starts.binary_search(&edge).err()?;
            let start = *starts.get(next.checked_sub(1)?)?;
            let end = starts.get(next).copied().unwrap_or(line_text.len());
            // The letters after a cut glyph were shaped with the letter
            // before it. Read without it, they can make another glyph
            // with the next run: no run of such a word is joined.
            if cut_at.iter().any(|&cut| start < cut && cut < end) {
                return None;
            }
            Some(start..end)
        });
        for group in runs {
            let span_index = group.meta;
            let (start_byte, end_byte) = (group.bytes.start, group.bytes.end);
            debug_assert!(
                pieces.is_empty() || {
                    let at = pieces.partition_point(|&(end, _)| end <= line_start + start_byte);
                    pieces
                        .get(at)
                        .is_some_and(|&(end, si)| si == span_index && line_start + end_byte <= end)
                },
                "a run holds the bytes of its own piece: {start_byte}..{end_byte} of piece {span_index}"
            );
            if let (Some(of_box), Some(boxes)) = (box_of(span_index), boxes) {
                debug_assert!(
                    of_box.width() < content_width,
                    "a box as wide as its line is a row of the flow: {} in {content_width}",
                    of_box.width()
                );
                let x = x0 + group.x;
                match of_box {
                    LineBox::Formula(formula, literals) => emit_math_layout(
                        fonts,
                        boxes.theme,
                        cfg,
                        formula,
                        literals,
                        x,
                        row_y0 + DocY::from(line_y),
                        base.block_index,
                        out,
                    ),
                    LineBox::Picture {
                        span,
                        image,
                        width,
                        height,
                        loaded,
                    } => {
                        let (top, _) = of_box.extent(line_y - run.line_top, line_height);
                        let top = run.line_top + top;
                        place_image(
                            fonts,
                            cfg,
                            source,
                            out,
                            boxes.theme,
                            span,
                            image,
                            base.block_index,
                            x,
                            row_y0 + DocY::from(top),
                            *width,
                            *height,
                            *loaded,
                        );
                    }
                }
                open_pill = None;
                continue;
            }
            let st = &styles[span_index];
            let x = x0 + group.x;
            let width = group.width;
            let y = row_y0 + DocY::from(run.line_top) - DocY::from(st.rise);
            let baseline = row_y0 + DocY::from(run.line_y) - DocY::from(st.rise);
            match (st.pill, open_pill) {
                (Some(pill), Some((at, color))) if color == pill => {
                    // The runs of a right-to-left paragraph come from
                    // the right: the pill grows on either side.
                    let rect = &mut out.rects[at];
                    let left = rect.x.min(x - 3.0);
                    let right = (rect.x + rect.width).max(x + width + 3.0);
                    rect.x = left;
                    rect.width = right - left;
                }
                (Some(pill), _) => {
                    let radius = metrics::PILL_RADIUS * cfg.zoom;
                    out.rects.push(
                        DecoRect::fill(
                            x - 3.0,
                            y + DocY::from(0.1 * line_height),
                            width + 6.0,
                            DocY::from(0.8 * line_height),
                            pill,
                        )
                        .rounded(radius, radius),
                    );
                    open_pill = Some((out.rects.len() - 1, pill));
                }
                (None, _) => open_pill = None,
            }
            if let Some(label) = spans[span_index]
                .link
                .as_deref()
                .and_then(|l| l.strip_prefix("footnote:"))
            {
                // The way back from the foot: the first reference wins
                // the lookup, later ones only add entries.
                out.anchors.push((format!("fnref:{label}"), y));
            }
            let (before, after) = (usize::from(group.before), usize::from(group.after));
            // A word of the shaper can hold a blank: no line breaks
            // before a comma, so `a ,` is one word.
            debug_assert!(
                line_text.is_char_boundary(start_byte - before)
                    && line_text.is_char_boundary(end_byte + after),
                "the letters around a run are whole: {before} and {after} bytes around {start_byte}..{end_byte} of {line_text:?}"
            );
            let text = if model[span_index] {
                let origin_start = origin_start_of(origins[span_index]);
                TextRef::Model {
                    start: line_base + start_byte as u32 - origin_start,
                    len: (end_byte - start_byte) as u32,
                }
            } else {
                // The letters around a side run are beside it in the
                // side buffer.
                let around = out.side_ref(&line_text[start_byte - before..end_byte + after]);
                match around {
                    TextRef::Side { start, .. } => TextRef::Side {
                        start: start + before as u32,
                        len: (end_byte - start_byte) as u32,
                    },
                    model => model,
                }
            };
            let family = out.family_id(&st.family);
            debug_assert!(
                line_height > 0.0 && st.rise.abs() < line_height,
                "a run sits inside one line: rise {}, line height {line_height}",
                st.rise
            );
            out.runs.push(TextRun {
                text,
                x,
                y,
                baseline,
                width,
                size: st.size,
                rise: st.rise,
                line_height,
                family,
                weight: st.weight.0,
                italic: st.italic,
                color: st.color,
                block: base.block_index,
                span: origins[span_index],
                reading: group.reading,
                line_rtl: run.rtl,
                before: group.before,
                after: group.after,
            });
            if st.strike {
                let line = DecoRect::fill(
                    x,
                    baseline - DocY::from(0.3 * st.size),
                    width,
                    DocY::from((0.06 * st.size).max(1.0)),
                    st.color,
                );
                out.rects.push(line.along_text());
            }
            if st.underline {
                let line = DecoRect::fill(
                    x,
                    baseline + DocY::from(0.1 * st.size),
                    width,
                    DocY::from((0.06 * st.size).max(1.0)),
                    st.color,
                );
                out.rects.push(line.along_text());
            }
            if st.abbr {
                // Square dots a dot apart, the run's own color.
                let dot = (0.08 * st.size).max(1.0);
                let mut dx = x;
                while dx + dot <= x + width {
                    out.rects.push(DecoRect::fill(
                        dx,
                        baseline + DocY::from(0.1 * st.size),
                        dot,
                        DocY::from(dot),
                        st.color,
                    ));
                    dx += 2.0 * dot;
                }
            }
        }
    }
    (DocY::from(height) + lowered, resume.map(|(_, at)| at))
}

/// The lines of a chunk once shaped. The shaper reads the direction of
/// a paragraph in the first strong character of the text it is given,
/// and has no setting for it. A chunk that reads as its paragraph does
/// is shaped in a buffer. One that would read the other way, a line
/// after a hard break, a chunk of a long paragraph or a line under a
/// forced direction, is one line shaped with the direction given
/// (`fonts::shape_line`) and laid out by the shaper's own layout.
enum ChunkLines {
    Shaper(Buffer),
    Given {
        text: String,
        shape: ShapeLine,
        rows: Vec<LayoutLine>,
        line_height: f32,
    },
}

impl ChunkLines {
    /// How many lines of text the chunk has. A buffer starts a line at
    /// each paragraph separator of its text.
    fn count(&self) -> usize {
        match self {
            ChunkLines::Shaper(buffer) => buffer.lines.len(),
            ChunkLines::Given { .. } => 1,
        }
    }

    fn text(&self, line: usize) -> &str {
        match self {
            ChunkLines::Shaper(buffer) => buffer.lines[line].text(),
            ChunkLines::Given { text, .. } => text,
        }
    }

    fn shape(&self, line: usize) -> Option<&ShapeLine> {
        match self {
            ChunkLines::Shaper(buffer) => buffer.lines[line].shape_opt(),
            ChunkLines::Given { shape, .. } => Some(shape),
        }
    }

    /// The visual lines, from the top.
    fn rows(&self) -> ChunkRows<'_> {
        match self {
            ChunkLines::Shaper(buffer) => ChunkRows::Shaper(buffer.layout_runs()),
            ChunkLines::Given {
                text,
                shape,
                rows,
                line_height,
            } => ChunkRows::Given {
                text,
                rtl: shape.rtl,
                rows: rows.iter(),
                line_height: *line_height,
                top: 0.0,
            },
        }
    }
}

/// The visual lines of a chunk (`ChunkLines::rows`).
enum ChunkRows<'a> {
    Shaper(LayoutRunIter<'a>),
    Given {
        text: &'a str,
        rtl: bool,
        rows: std::slice::Iter<'a, LayoutLine>,
        line_height: f32,
        top: f32,
    },
}

impl<'a> Iterator for ChunkRows<'a> {
    type Item = LayoutRun<'a>;

    fn next(&mut self) -> Option<LayoutRun<'a>> {
        match self {
            ChunkRows::Shaper(rows) => rows.next(),
            ChunkRows::Given {
                text,
                rtl,
                rows,
                line_height,
                top,
            } => {
                // The top and the baseline of a row, counted as a
                // buffer counts those of its own (`LayoutRunIter`).
                let row = rows.next()?;
                let line_height = row.line_height_opt.unwrap_or(*line_height);
                let line_top = *top;
                let glyph_height = row.max_ascent + row.max_descent;
                let centering_offset = (line_height - glyph_height) / 2.0;
                let line_y = line_top + centering_offset + row.max_ascent;
                *top += line_height;
                Some(LayoutRun {
                    line_i: 0,
                    text,
                    rtl: *rtl,
                    glyphs: &row.glyphs,
                    line_y,
                    line_top,
                    line_height,
                    line_w: row.w,
                })
            }
        }
    }
}

/// The visual line where a chunk that leaves its end to the next chunk
/// stops, and that line's first byte in the segment. It is the chunk's
/// last line when that line starts on a byte no earlier line holds.
/// The rows of a cluster wider than a line all hold its first byte:
/// when the last line holds the end of such a cluster, the chunk stops
/// at the last line that starts on a byte of its own, and the cluster's
/// rows go to the next chunk together. None when the last line has no
/// glyph, or when no line after the first starts on a byte of its own
/// (one cluster from the first line to the last): the chunk keeps its
/// lines and the next chunk starts at the cut.
fn resume_line(rows: ChunkRows, line_offsets: &[u32], chunk_base: u32) -> Option<(usize, u32)> {
    let mut held = chunk_base;
    let mut resume = None;
    let mut last_has_glyphs = false;
    for (visual_line, run) in rows.enumerate() {
        let base = line_offsets[run.line_i];
        let first = run.glyphs.iter().map(|g| base + g.start as u32).min();
        last_has_glyphs = first.is_some();
        let Some(first) = first else {
            continue;
        };
        if visual_line > 0 && first >= held && first > chunk_base {
            resume = Some((visual_line, first));
        }
        let end = run.glyphs.iter().map(|g| base + g.end as u32).max();
        held = held.max(end.unwrap_or(first));
    }
    resume.filter(|_| last_has_glyphs)
}

/// Lays out a summary row: the fold chevron in the gutter, text
/// indented one step, the list item pattern at depth zero. The chevron
/// points right closed and down open.
#[allow(clippy::too_many_arguments)]
fn layout_summary(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    media: &mut MediaCache,
    spans: &[Span],
    open: bool,
    block_index: usize,
    x0: f32,
    avail: f32,
    scratch: &mut LayoutDoc,
) -> DocY {
    let size = cfg.body_size * cfg.zoom;
    let line_height = cfg.measures.row(size);
    let indent = metrics::INDENT * cfg.zoom;
    let text_x = x0 + indent;
    let text_w = (avail - indent).max(40.0);
    let gutter = 10.0 * cfg.zoom;
    let glyph = if open { "\u{25BE}" } else { "\u{25B8}" };
    let (runs, width) = shape_marker(fonts, cfg, glyph, size, theme.text.body, scratch);
    place_marker(runs, text_x - width - gutter, 0.0, block_index, scratch);
    let base = BlockStyle {
        size,
        color: theme.text.body,
        bold: false,
        block_index,
        justify: false,
        align: None,
    };
    let h = flow_or_shape(
        fonts, theme, cfg, source, media, spans, &base, text_x, 0.0, text_w, scratch,
    );
    h.max(DocY::from(line_height))
}

/// Lays out one list item: marker (bullet, number, or checkbox) in the
/// gutter, item text indented one step per nesting depth.
#[allow(clippy::too_many_arguments)]
fn layout_list_item(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    media: &mut MediaCache,
    marker: &Marker,
    depth: u8,
    spans: &[Span],
    block_index: usize,
    x0: f32,
    y0: DocY,
    avail: f32,
    out: &mut LayoutDoc,
) -> DocY {
    let size = cfg.body_size * cfg.zoom;
    let line_height = cfg.measures.row(size);
    let indent = metrics::INDENT * cfg.zoom * (depth as f32 + 1.0);
    // An RTL item mirrors: the text column keeps the left edge and
    // steps its right edge in, and the marker sits in the right gutter.
    let rtl = paragraph_reads_rtl(spans, source, cfg.direction);
    let text_x = if rtl { x0 } else { x0 + indent };
    let text_w = (avail - indent).max(40.0);
    let gutter = 10.0 * cfg.zoom;

    match marker {
        Marker::Bullet => {
            let (runs, width) = shape_marker(fonts, cfg, "\u{2022}", size, theme.text.body, out);
            let x = if rtl {
                text_x + text_w + gutter
            } else {
                text_x - width - gutter
            };
            place_marker(runs, x, y0, block_index, out);
        }
        Marker::Number(n) => {
            let text = format!("{n}.");
            let (runs, width) = shape_marker(fonts, cfg, &text, size, theme.text.body, out);
            let x = if rtl {
                text_x + text_w + gutter
            } else {
                text_x - width - gutter
            };
            place_marker(runs, x, y0, block_index, out);
        }
        Marker::None => {}
        Marker::Task { checked, .. } => {
            // Above the web's native 0.81, which reads small at 1x; the
            // mark at 0.8 fills the box instead of floating in it.
            let side = 0.9 * size;
            let bx = if rtl {
                text_x + text_w + gutter
            } else {
                text_x - side - gutter
            };
            let by = y0 + DocY::from((line_height - side) / 2.0);
            // The square is the click's hit target, recorded with the
            // same values it is drawn from.
            out.push_checkbox(TaskBox {
                x: bx,
                y: by,
                side,
                block: block_index as u32,
            });
            if *checked {
                let radius = 3.0 * cfg.zoom;
                out.rects.push(
                    DecoRect::fill(bx, by, side, DocY::from(side), theme.text.link)
                        .rounded(radius, radius),
                );
                let (runs, width) = shape_marker(
                    fonts,
                    cfg,
                    "\u{2713}",
                    0.8 * size,
                    theme.surface.background,
                    out,
                );
                // A logical pixel down from the text's own line: the glyph
                // sits high in its em box and reads off-center otherwise.
                let lift = cfg.zoom;
                place_marker(
                    runs,
                    bx + (side - width) / 2.0,
                    y0 + DocY::from(lift),
                    block_index,
                    out,
                );
            } else {
                let t = (1.0 * cfg.zoom).max(1.0);
                let radius = 3.0 * cfg.zoom;
                out.rects.push(
                    DecoRect::fill(bx, by, side, DocY::from(side), theme.blocks.rule)
                        .rounded(radius, radius)
                        .stroked(t),
                );
            }
        }
    }

    let base = BlockStyle {
        size,
        color: theme.text.body,
        bold: false,
        block_index,
        justify: cfg.justify,
        align: None,
    };
    let height = flow_or_shape(
        fonts, theme, cfg, source, media, spans, &base, text_x, y0, text_w, out,
    );
    height.max(DocY::from(line_height))
}

/// Lays out a table: columns sized to their widest cell, capped at
/// 1.5 shares of the available width, header on its own background in
/// bold, alternating body row shading, and a 1px border grid.
#[allow(clippy::too_many_arguments)]
fn layout_table(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    media: &mut MediaCache,
    header: &[Vec<Span>],
    rows: &[Vec<Vec<Span>>],
    aligns: &[ColumnAlign],
    block_index: usize,
    x0: f32,
    y0: DocY,
    avail: f32,
    out: &mut LayoutDoc,
) -> DocY {
    // Cells keep their own natural direction whatever the file forces:
    // tables hold their column order, and forcing a cell's alignment
    // would tear the grid.
    let cell_cfg = ViewConfig {
        direction: DirectionMode::Auto,
        ..cfg.clone()
    };
    let cfg = &cell_cfg;
    let size = cfg.body_size * cfg.zoom;
    let line_height = cfg.measures.row(size);
    let pad = 8.0 * cfg.zoom;
    let vpad = cfg.measures.cell_pad(cfg.zoom);
    let ncols = header
        .len()
        .max(rows.iter().map(|r| r.len()).max().unwrap_or(0));
    if ncols == 0 {
        return 0.0;
    }

    // A cell with a formula goes through the paragraph's flow, which
    // typesets the formula and sets it on the text's line or on a row of
    // its own; a cell without one keeps the plain shaper.
    let has_math = |spans: &[Span]| spans.iter().any(|s| s.math);
    let measure =
        |fonts: &mut FontStore, media: &mut MediaCache, spans: &[Span], bold: bool| -> f32 {
            let mut tmp = LayoutDoc::default();
            let base = BlockStyle {
                size,
                color: theme.text.body,
                bold,
                block_index,
                justify: false,
                align: None,
            };
            if has_math(spans) {
                let spans = cell_without_images(spans);
                layout_flow(
                    fonts, theme, cfg, source, media, &spans, &base, 0.0, 0.0, 100_000.0, &mut tmp,
                );
            } else {
                shape_block(
                    fonts, theme, cfg, source, spans, true, &base, 0.0, 0.0, 100_000.0, &mut tmp,
                );
            }
            cell_right_edge(&tmp)
        };

    let empty_cell: Vec<Span> = Vec::new();
    let mut widths = vec![0.0f32; ncols];
    for (c, w) in widths.iter_mut().enumerate() {
        let mut natural = measure(fonts, media, header.get(c).unwrap_or(&empty_cell), true);
        for row in rows {
            natural = natural.max(measure(
                fonts,
                media,
                row.get(c).unwrap_or(&empty_cell),
                false,
            ));
        }
        // One pixel of slack: the measuring pass shapes the cell without a
        // wrap width and the layout pass shapes it inside the column, and
        // font fallback can resolve differently between the two. Granting
        // exactly the measured width makes a cell wrap on that difference
        // alone, in a table with room to spare.
        *w = natural.ceil() + 2.0 * pad + 1.0;
    }
    let naturals = widths.clone();
    let cap = avail / ncols as f32 * 1.5;
    for w in widths.iter_mut() {
        *w = w.min(cap).max(3.0 * pad);
    }
    let total: f32 = widths.iter().sum();
    if total > avail {
        let scale = avail / total;
        for w in widths.iter_mut() {
            *w *= scale;
        }
    } else {
        // Columns clipped by the cap grow back into the unused width,
        // proportionally to their deficit. Compact tables stay compact;
        // a dominant text column uses the room the table actually has.
        let deficits: Vec<f32> = naturals
            .iter()
            .zip(&widths)
            .map(|(n, w)| (n - w).max(0.0))
            .collect();
        let deficit_sum: f32 = deficits.iter().sum();
        let leftover = avail - total;
        if deficit_sum > 0.0 && leftover > 0.0 {
            let grow = leftover.min(deficit_sum);
            for (w, d) in widths.iter_mut().zip(&deficits) {
                *w += grow * (d / deficit_sum);
            }
        }
    }
    let table_w: f32 = widths.iter().sum();

    let mut col_x = vec![x0];
    for w in &widths {
        col_x.push(col_x.last().unwrap() + w);
    }

    let mut y = y0;
    // An HTML table without a header row is headerless: no band, body
    // rows from the top.
    let header_rows = usize::from(!header.is_empty());
    let all_rows: Vec<(&[Vec<Span>], bool)> = std::iter::once((header, true))
        .take(header_rows)
        .chain(rows.iter().map(|r| (r.as_slice(), false)))
        .collect();
    let mut boundaries = vec![y0];
    // Runs address table spans through the flattened header-then-rows
    // cell chain, which this loop visits in exactly that order.
    let mut span_base = 0usize;
    for (row_index, (cells, is_header)) in all_rows.iter().enumerate() {
        let mut shaped: Vec<LayoutDoc> = Vec::new();
        let mut row_h = DocY::from(line_height);
        for (c, col_width) in widths.iter().enumerate() {
            let spans = cells.get(c).unwrap_or(&empty_cell);
            let mut tmp = LayoutDoc::default();
            let align = aligns.get(c).copied().and_then(cell_align);
            let math = has_math(spans);
            // A cell with a formula goes through the flow, which gets
            // its pictures as their text.
            let flowed = math.then(|| cell_without_images(spans));
            let rtl = flowed
                .as_ref()
                .is_some_and(|flowed| paragraph_reads_rtl(flowed, source, cfg.direction));
            // The flow sets a formula after its text: a centered or
            // right-aligned cell with a formula is laid out at the left
            // and moved as a block afterwards, so the formula moves with
            // its text. A right-to-left cell keeps its mark instead: its
            // text sits at the right by nature, and the flow puts the
            // formula's row at the marked side, the right when unmarked.
            let base = BlockStyle {
                size,
                color: theme.text.body,
                bold: *is_header,
                block_index,
                justify: false,
                align: match align {
                    Some(Align::Center) | Some(Align::Right) if math && !rtl => None,
                    None if rtl => Some(Align::Right),
                    a => a,
                },
            };
            let content_w = (col_width - 2.0 * pad).max(20.0);
            let h = if let Some(flowed) = &flowed {
                let h = layout_flow(
                    fonts, theme, cfg, source, media, flowed, &base, 0.0, 0.0, content_w, &mut tmp,
                );
                let factor = if rtl { 0.0 } else { align_factor(align) };
                // The room is the column's own, not the content floor's,
                // which a very narrow column falls under: the cell never
                // moves past its column.
                let room = (col_width - 2.0 * pad) - cell_right_edge(&tmp);
                if factor > 0.0 && room > 0.0 {
                    shift_cell_right(&mut tmp, room * factor);
                }
                h
            } else {
                shape_block(
                    fonts, theme, cfg, source, spans, true, &base, 0.0, 0.0, content_w, &mut tmp,
                )
            };
            for run in &mut tmp.runs {
                if run.span != usize::MAX {
                    run.span += span_base;
                }
            }
            span_base += spans.len();
            row_h = row_h.max(h);
            shaped.push(tmp);
        }
        let full_h = row_h + DocY::from(2.0 * vpad);
        out.table_rows.push(TableRow {
            block: block_index,
            top: y,
            bottom: y + full_h,
        });
        let stripe = if *is_header {
            Some(theme.blocks.table_header_bg)
        } else if (row_index + 1 - header_rows) % 2 == 0 {
            // Even-numbered body rows stripe, counted from the first body
            // row, wherever the header row leaves it.
            Some(theme.blocks.table_row_alt_bg)
        } else {
            None
        };
        if let Some(color) = stripe {
            // Stripes at the table's corners round to match the outline.
            let radius = metrics::CORNER_RADIUS * cfg.zoom;
            let top_r = if row_index == 0 { radius } else { 0.0 };
            let bottom_r = if row_index + 1 == all_rows.len() {
                radius
            } else {
                0.0
            };
            out.rects
                .push(DecoRect::fill(x0, y, table_w, full_h, color).rounded(top_r, bottom_r));
        }
        for (c, mut tmp) in shaped.into_iter().enumerate() {
            let dx = col_x[c] + pad;
            let dy = y + DocY::from(vpad);
            let (side_base, family_map) = out.merge_refs(&mut tmp);
            for mut run in tmp.runs {
                run.x += dx;
                run.y += dy;
                run.baseline += dy;
                if let TextRef::Side { start, .. } = &mut run.text {
                    *start += side_base;
                }
                run.family = family_map[run.family as usize];
                out.runs.push(run);
            }
            for mut rect in tmp.rects {
                rect.x += dx;
                rect.y += dy;
                out.rects.push(rect);
            }
            for mut g in tmp.math_glyphs {
                g.x += dx;
                g.left += dx;
                g.right += dx;
                g.y += dy;
                g.top += dy;
                g.bottom += dy;
                out.math_glyphs.push(g);
            }
            for mut image in tmp.images {
                image.x += dx;
                image.y += dy;
                out.images.push(image);
            }
            for (name, ay) in tmp.anchors {
                out.anchors.push((name, ay + dy));
            }
        }
        y += full_h;
        boundaries.push(y);
    }

    let border = theme.blocks.table_border;
    let t = (1.0 * cfg.zoom).max(1.0);
    for by in &boundaries[1..boundaries.len().saturating_sub(1)] {
        out.rects
            .push(DecoRect::fill(x0, *by, table_w, DocY::from(t), border));
    }
    for bx in &col_x[1..col_x.len().saturating_sub(1)] {
        out.rects.push(DecoRect::fill(*bx, y0, t, y - y0, border));
    }
    let radius = metrics::CORNER_RADIUS * cfg.zoom;
    out.rects.push(
        DecoRect::fill(x0, y0, table_w, y - y0, border)
            .rounded(radius, radius)
            .stroked(t),
    );
    y - y0
}

/// A cell's spans for the paragraph's flow: an image span becomes its
/// text, as every cell shows an image, and the pool's worker, which
/// shapes tables, has no media cache to look one up in.
fn cell_without_images(spans: &[Span]) -> std::borrow::Cow<'_, [Span]> {
    if spans.iter().all(|s| s.image.is_none()) {
        return std::borrow::Cow::Borrowed(spans);
    }
    std::borrow::Cow::Owned(
        spans
            .iter()
            .map(|s| {
                let mut c = s.clone();
                c.image = None;
                c
            })
            .collect(),
    )
}

/// The right edge of a cell laid out alone: its runs, its formulas' boxes
/// and its images.
fn cell_right_edge(cell: &LayoutDoc) -> f32 {
    let runs = cell.runs.iter().map(|r| r.x + r.width);
    let math = cell.math_glyphs.iter().map(|g| g.right);
    let images = cell.images.iter().map(|i| i.x + i.width);
    runs.chain(math).chain(images).fold(0.0, f32::max)
}

/// Moves a cell laid out alone to the right, as a block.
fn shift_cell_right(cell: &mut LayoutDoc, dx: f32) {
    for run in &mut cell.runs {
        run.x += dx;
    }
    for rect in &mut cell.rects {
        rect.x += dx;
    }
    for g in &mut cell.math_glyphs {
        g.x += dx;
        g.left += dx;
        g.right += dx;
    }
    for image in &mut cell.images {
        image.x += dx;
    }
}

/// How much of its natural size an image is drawn at. Pixels are all an
/// image carries, so they are read as a size for the reference body; a
/// document set smaller scales its images down with its text rather than
/// letting them take a share of the page that the text no longer has.
fn image_scale(cfg: &ViewConfig) -> f32 {
    cfg.body_size * cfg.zoom / metrics::REFERENCE_BODY
}

/// Whether the page shows a diagram in place of the lines of `block`
/// when its source gives one. A code file is its lines, whatever its
/// language.
fn asks_diagram(doc: &Document, block: &Block) -> bool {
    code_framed(doc) && super::diagram::asked(block)
}

/// Places the diagram of a `mermaid` block in the middle of the column.
/// One whose source is refused is placed as code, and has nothing here.
#[allow(clippy::too_many_arguments)]
fn layout_diagram(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    media: &mut MediaCache,
    block: &Block,
    lines: &CodeBody,
    block_index: usize,
    x0: f32,
    avail: f32,
    out: &mut LayoutDoc,
) -> DocY {
    let kept = media.diagrams();
    let Ok(diagram) = kept.diagram(fonts, cfg, lines, source, avail) else {
        return 0.0;
    };
    let ground = if block.quote_depth > 0 {
        quote_ground(theme)
    } else {
        theme.surface.background
    };
    let palette = Table::shipped().palette(diagram.kind, theme, ground);
    let (width, height) = (diagram.width, diagram.height);
    out.images.push(ImagePlace {
        what: Placed::Diagram {
            diagram,
            palette: Arc::new(palette),
            block: block_index,
        },
        x: x0 + ((avail - width) / 2.0).max(0.0),
        y: 0.0,
        width,
        height,
        link: None,
    });
    DocY::from(height)
}

/// Places the line that says why a `mermaid` block has no diagram, a
/// small gap under the panel that ends at `under`. Answers the height
/// of the two. Shared by the pass and the window replay.
#[allow(clippy::too_many_arguments)]
fn place_note(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    refused: &Refused,
    block_index: usize,
    x0: f32,
    under: DocY,
    avail: f32,
    out: &mut LayoutDoc,
) -> f32 {
    let size = NOTE_SIZE * cfg.body_size * cfg.zoom;
    let base = BlockStyle {
        size,
        color: theme.syntax.comment,
        bold: false,
        block_index,
        justify: false,
        align: None,
    };
    let said = [Span::plain(refused.to_string())];
    let mut text = LayoutDoc::default();
    let height = shape_block(
        fonts, theme, cfg, "", &said, false, &base, 0.0, 0.0, avail, &mut text,
    );
    for run in &mut text.runs {
        run.span = usize::MAX;
    }
    let gap = cfg.measures.small_gap(size);
    let height = length_f32(height);
    let ends = text.runs.iter().map(|run| run.x + run.width);
    let width = ends.fold(0.0, f32::max);
    out.images.push(ImagePlace {
        what: Placed::Note {
            note: Arc::new(Note { text }),
            block: block_index,
        },
        x: x0,
        y: under + DocY::from(gap),
        width,
        height,
        link: None,
    });
    gap + height
}

/// Places an image scaled down to fit the available width (never scaled
/// up); an unloadable image becomes a bordered placeholder with alt text.
#[allow(clippy::too_many_arguments)]
fn layout_image(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    media: &mut MediaCache,
    path: &str,
    alt: &str,
    block_index: usize,
    x0: f32,
    y0: DocY,
    avail: f32,
    out: &mut LayoutDoc,
) -> DocY {
    if let Some((iw, ih)) = media.dimensions(path) {
        let width = (iw as f32 * image_scale(cfg)).min(avail);
        let height = ih as f32 * width / iw as f32;
        out.images.push(ImagePlace {
            what: Placed::File(path.to_string()),
            x: x0,
            y: y0,
            width,
            height,
            link: None,
        });
        return DocY::from(height);
    }
    let pad = metrics::PLACEHOLDER_PAD * cfg.zoom;
    let radius = metrics::CORNER_RADIUS * cfg.zoom;
    let alt_span = {
        let mut span = Span::plain(if alt.is_empty() { path } else { alt });
        span.italic = true;
        [span]
    };
    let base = BlockStyle {
        size: cfg.body_size * cfg.zoom,
        color: theme.blocks.frontmatter_fg,
        bold: false,
        block_index,
        justify: false,
        align: None,
    };
    let rects_mark = out.rects.len();
    let text_h = shape_block(
        fonts,
        theme,
        cfg,
        source,
        &alt_span,
        false,
        &base,
        x0 + pad,
        y0 + DocY::from(pad),
        avail - 2.0 * pad,
        out,
    );
    let box_h = text_h + DocY::from(2.0 * pad);
    out.rects.splice(
        rects_mark..rects_mark,
        [
            DecoRect::fill(x0, y0, avail, box_h, theme.blocks.frontmatter_bg)
                .rounded(radius, radius),
            DecoRect::fill(x0, y0, avail, box_h, theme.blocks.code_border)
                .rounded(radius, radius)
                .stroked((1.0 * cfg.zoom).max(1.0)),
        ],
    );
    box_h
}

/// Vertical role of one piece of a math literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    Normal,
    Sup,
    Sub,
}

/// TeX command to Unicode symbol, sorted by name for binary search.
static TEX_SYMBOLS: &[(&str, &str)] = &[
    ("Delta", "\u{0394}"),
    ("Gamma", "\u{0393}"),
    ("Lambda", "\u{039B}"),
    ("Leftarrow", "\u{21D0}"),
    ("Omega", "\u{03A9}"),
    ("Phi", "\u{03A6}"),
    ("Pi", "\u{03A0}"),
    ("Psi", "\u{03A8}"),
    ("Rightarrow", "\u{21D2}"),
    ("Sigma", "\u{03A3}"),
    ("Theta", "\u{0398}"),
    ("Xi", "\u{039E}"),
    ("alpha", "\u{03B1}"),
    ("approx", "\u{2248}"),
    ("beta", "\u{03B2}"),
    ("cap", "\u{2229}"),
    ("cdot", "\u{22C5}"),
    ("cdots", "\u{22EF}"),
    ("chi", "\u{03C7}"),
    ("circ", "\u{2218}"),
    ("cup", "\u{222A}"),
    ("delta", "\u{03B4}"),
    ("div", "\u{00F7}"),
    ("emptyset", "\u{2205}"),
    ("epsilon", "\u{03B5}"),
    ("equiv", "\u{2261}"),
    ("eta", "\u{03B7}"),
    ("exists", "\u{2203}"),
    ("forall", "\u{2200}"),
    ("gamma", "\u{03B3}"),
    ("geq", "\u{2265}"),
    ("in", "\u{2208}"),
    ("infty", "\u{221E}"),
    ("int", "\u{222B}"),
    ("iota", "\u{03B9}"),
    ("kappa", "\u{03BA}"),
    ("lambda", "\u{03BB}"),
    ("langle", "\u{27E8}"),
    ("ldots", "\u{2026}"),
    ("leftarrow", "\u{2190}"),
    ("leftrightarrow", "\u{2194}"),
    ("leq", "\u{2264}"),
    ("mp", "\u{2213}"),
    ("mu", "\u{03BC}"),
    ("nabla", "\u{2207}"),
    ("neg", "\u{00AC}"),
    ("neq", "\u{2260}"),
    ("notin", "\u{2209}"),
    ("nu", "\u{03BD}"),
    ("oint", "\u{222E}"),
    ("omega", "\u{03C9}"),
    ("oplus", "\u{2295}"),
    ("otimes", "\u{2297}"),
    ("partial", "\u{2202}"),
    ("phi", "\u{03C6}"),
    ("pi", "\u{03C0}"),
    ("pm", "\u{00B1}"),
    ("prod", "\u{220F}"),
    ("propto", "\u{221D}"),
    ("psi", "\u{03C8}"),
    ("rangle", "\u{27E9}"),
    ("rho", "\u{03C1}"),
    ("rightarrow", "\u{2192}"),
    ("sigma", "\u{03C3}"),
    ("sim", "\u{223C}"),
    ("sqrt", "\u{221A}"),
    ("subset", "\u{2282}"),
    ("subseteq", "\u{2286}"),
    ("sum", "\u{2211}"),
    ("supset", "\u{2283}"),
    ("supseteq", "\u{2287}"),
    ("tau", "\u{03C4}"),
    ("theta", "\u{03B8}"),
    ("times", "\u{00D7}"),
    ("to", "\u{2192}"),
    ("upsilon", "\u{03C5}"),
    ("vee", "\u{2228}"),
    ("wedge", "\u{2227}"),
    ("xi", "\u{03BE}"),
    ("zeta", "\u{03B6}"),
];

/// The reserved characters of TeX, which show themselves when escaped
/// (`\%`), as noad reads them.
const TEX_RESERVED: &str = "#$%&_{}";

/// The text a TeX literal shows where noad does not typeset it (a table
/// cell, the copy, the search): a command with a known symbol becomes
/// the symbol, an escaped reserved character its character, and the
/// rest stays literal.
fn tex_symbols(tex: &str) -> String {
    let chars: Vec<char> = tex.chars().collect();
    let mut out = String::with_capacity(tex.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' {
            let mut end = i + 1;
            while end < chars.len() && chars[end].is_ascii_alphabetic() {
                end += 1;
            }
            if end > i + 1 {
                let name: String = chars[i + 1..end].iter().collect();
                if let Ok(hit) = TEX_SYMBOLS.binary_search_by_key(&name.as_str(), |(n, _)| n) {
                    out.push_str(TEX_SYMBOLS[hit].1);
                    i = end;
                    continue;
                }
            } else if let Some(&c) = chars.get(i + 1).filter(|c| TEX_RESERVED.contains(**c)) {
                out.push(c);
                i += 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// The display text a math literal renders as, scripts flattened: the
/// text the screen shows, which model copy and search read.
pub fn math_display(tex: &str) -> String {
    math_scripts(tex.trim())
        .into_iter()
        .map(|(text, _)| text)
        .collect()
}

/// Splits a TeX literal into script segments: `^` and `_` bind the next
/// character, a control sequence (`\pi`, `\%`) or a braced group, as in
/// TeX, and a backslash escapes the character after it, so the `_` of
/// `x\_1` is a character. Anything unmatched stays literal. Each
/// segment's text goes through `tex_symbols`.
fn math_scripts(tex: &str) -> Vec<(String, Script)> {
    fn flush(normal: &mut String, out: &mut Vec<(String, Script)>) {
        if !normal.is_empty() {
            out.push((tex_symbols(&std::mem::take(normal)), Script::Normal));
        }
    }
    let chars: Vec<char> = tex.chars().collect();
    let mut out = Vec::new();
    let mut normal = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            normal.push(c);
            if let Some(&next) = chars.get(i + 1) {
                normal.push(next);
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if c == '^' || c == '_' {
            let script = if c == '^' { Script::Sup } else { Script::Sub };
            match chars.get(i + 1) {
                Some('{') => {
                    if let Some(close) = chars[i + 2..].iter().position(|&ch| ch == '}') {
                        flush(&mut normal, &mut out);
                        let group: String = chars[i + 2..i + 2 + close].iter().collect();
                        out.push((tex_symbols(&group), script));
                        i += close + 3;
                        continue;
                    }
                }
                Some('\\') => {
                    // A control sequence is one token, as in TeX: the
                    // backslash with its letters (`\pi`, `\infty`), or
                    // with the one character after it (`\%`). A
                    // backslash that ends the text binds nothing.
                    let letters = chars[i + 2..]
                        .iter()
                        .take_while(|ch| ch.is_ascii_alphabetic())
                        .count();
                    let end = if letters > 0 { i + 2 + letters } else { i + 3 };
                    if end <= chars.len() {
                        flush(&mut normal, &mut out);
                        let word: String = chars[i + 1..end].iter().collect();
                        out.push((tex_symbols(&word), script));
                        i = end;
                        continue;
                    }
                }
                Some(&arg) => {
                    flush(&mut normal, &mut out);
                    out.push((arg.to_string(), script));
                    i += 2;
                    continue;
                }
                None => {}
            }
        }
        normal.push(c);
        i += 1;
    }
    flush(&mut normal, &mut out);
    out
}

pub(crate) fn alert_title(kind: AlertKind) -> &'static str {
    match kind {
        AlertKind::Note => "Note",
        AlertKind::Tip => "Tip",
        AlertKind::Important => "Important",
        AlertKind::Warning => "Warning",
        AlertKind::Caution => "Caution",
    }
}

pub(crate) fn alert_color(theme: &Theme, kind: AlertKind) -> Rgba {
    match kind {
        AlertKind::Note => theme.alerts.note,
        AlertKind::Tip => theme.alerts.tip,
        AlertKind::Important => theme.alerts.important,
        AlertKind::Warning => theme.alerts.warning,
        AlertKind::Caution => theme.alerts.caution,
    }
}

/// The key column of a front matter's table: 40% of the panel at most.
const FRONT_KEY_SHARE: f32 = 0.4;
/// The space between the two columns of the table, in ems of its text.
const FRONT_GAP_EM: f32 = 1.5;
/// How far a nested key is set in from the key it is under, in ems.
const FRONT_INDENT_EM: f32 = 1.25;

/// The front matter's panel on `frontmatter_bg`: a table of the keys
/// and their values, or the lines of the file when the look is the
/// text or when the block is not a list of keys.
#[allow(clippy::too_many_arguments)]
fn layout_frontmatter(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    matter: &FrontMatter,
    block_index: usize,
    x0: f32,
    y0: DocY,
    avail: f32,
    out: &mut LayoutDoc,
) -> DocY {
    let pad = 12.0 * cfg.zoom;
    let radius = metrics::CORNER_RADIUS * cfg.zoom;
    let rects_mark = out.rects.len();
    // The hidden look takes the first block of a file out of the page;
    // a block further down is shown as the table.
    let rows = match cfg.front_matter {
        FrontMatterLook::Text => None,
        FrontMatterLook::Table | FrontMatterLook::Hidden => matter.rows(),
    };
    let (x, y, width) = (x0 + pad, y0 + DocY::from(pad), avail - 2.0 * pad);
    let text_h = match rows {
        Some(rows) => front_table(
            fonts,
            theme,
            cfg,
            source,
            matter,
            rows,
            block_index,
            x,
            y,
            width,
            out,
        ),
        None => front_lines(
            fonts,
            theme,
            cfg,
            source,
            matter,
            block_index,
            x,
            y,
            width,
            out,
        ),
    };
    let box_h = text_h + DocY::from(2.0 * pad);
    out.rects.splice(
        rects_mark..rects_mark,
        [
            DecoRect::fill(x0, y0, avail, box_h, theme.blocks.frontmatter_bg)
                .rounded(radius, radius),
            DecoRect::fill(x0, y0, avail, box_h, theme.blocks.code_border)
                .rounded(radius, radius)
                .stroked((1.0 * cfg.zoom).max(1.0)),
        ],
    );
    box_h
}

/// The style of a front matter's text, in `color`.
fn front_style(cfg: &ViewConfig, color: Rgba, block_index: usize) -> BlockStyle {
    BlockStyle {
        size: 0.85 * cfg.body_size * cfg.zoom,
        color,
        bold: false,
        block_index,
        justify: false,
        align: None,
    }
}

/// The lines of a front matter as the file has them, in the faint
/// color. A run is a slice of its line.
#[allow(clippy::too_many_arguments)]
fn front_lines(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    matter: &FrontMatter,
    block_index: usize,
    x: f32,
    y: DocY,
    width: f32,
    out: &mut LayoutDoc,
) -> DocY {
    let mut spans = Vec::new();
    for index in 0..matter.len() {
        if index > 0 {
            spans.push(Span::plain("\n"));
        }
        spans.push(Span::plain(matter.line(source, index)));
    }
    let base = front_style(cfg, theme.blocks.frontmatter_fg, block_index);
    let mark = out.runs.len();
    let height = shape_block(
        fonts, theme, cfg, source, &spans, true, &base, x, y, width, out,
    );
    // The spans are a line then a break, in turn: a run's line is half
    // the number of its span.
    for run in &mut out.runs[mark..] {
        run.span /= 2;
    }
    height
}

/// A front matter as a table: a row per key, the key in the faint
/// color at the left, its value in the text color at the right, a
/// nested key set in under its key. Returns the height.
#[allow(clippy::too_many_arguments)]
fn front_table(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    matter: &FrontMatter,
    rows: &[FrontRow],
    block_index: usize,
    x: f32,
    y: DocY,
    width: f32,
    out: &mut LayoutDoc,
) -> DocY {
    // The keys are at the left whatever direction the file forces, as
    // the columns of a table keep their order.
    let cell_cfg = ViewConfig {
        direction: DirectionMode::Auto,
        ..cfg.clone()
    };
    let cfg = &cell_cfg;
    let key_style = front_style(cfg, theme.blocks.frontmatter_fg, block_index);
    let value_style = front_style(cfg, theme.text.body, block_index);
    let size = key_style.size;
    let step = FRONT_INDENT_EM * size;
    let inset = |row: &FrontRow| f32::from(row.depth) * step;
    let mut widest = 0.0f32;
    for row in rows {
        let mut alone = LayoutDoc::default();
        front_cell(
            fonts,
            theme,
            cfg,
            source,
            matter,
            std::slice::from_ref(&row.key),
            false,
            false,
            &key_style,
            0.0,
            0.0,
            100_000.0,
            &mut alone,
        );
        widest = widest.max(cell_right_edge(&alone) + inset(row));
    }
    // One pixel of slack, as a table's column has: a key shaped alone
    // and a key shaped in its column can differ by a font's fallback.
    let key_w = (widest.ceil() + 1.0).min(FRONT_KEY_SHARE * width);
    let value_x = key_w + FRONT_GAP_EM * size;
    let value_w = (width - value_x).max(20.0);
    let between = DocY::from(cfg.measures.small_gap(size));
    let line = DocY::from(cfg.measures.row(size));
    let mut top = y;
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            top += between;
        }
        let key_h = front_cell(
            fonts,
            theme,
            cfg,
            source,
            matter,
            std::slice::from_ref(&row.key),
            false,
            false,
            &key_style,
            x + inset(row),
            top,
            (key_w - inset(row)).max(20.0),
            out,
        );
        let value_h = front_cell(
            fonts,
            theme,
            cfg,
            source,
            matter,
            &row.value,
            row.stacked(),
            !row.stacked(),
            &value_style,
            x + value_x,
            top,
            value_w,
            out,
        );
        let height = key_h.max(value_h).max(line);
        // A page break of the export does not cut a row that fits a
        // page, as it does not cut a table's.
        out.table_rows.push(TableRow {
            block: block_index,
            top,
            bottom: top + height,
        });
        top += height;
    }
    top - y
}

/// Shapes pieces of a front matter's lines as one cell at (`x`, `y`):
/// one under the other when `stacked`, else on one line with a comma
/// between two of them. A run of a piece is a slice of its line in the
/// file, addressed as the lines of the block are, so a place in the
/// table is a place in the file. A comma is the layout's own text.
/// With `links`, a piece that is a web address is in the link's color
/// (`LayoutDoc::run_link` answers it). Returns the height.
#[allow(clippy::too_many_arguments)]
fn front_cell(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    matter: &FrontMatter,
    pieces: &[FrontPiece],
    stacked: bool,
    links: bool,
    base: &BlockStyle,
    x: f32,
    y: DocY,
    width: f32,
    out: &mut LayoutDoc,
) -> DocY {
    if pieces.is_empty() {
        return 0.0;
    }
    let mut spans: Vec<Span> = Vec::new();
    // The piece each span shows, none for a break or a comma.
    let mut shown: Vec<Option<&FrontPiece>> = Vec::new();
    for (index, piece) in pieces.iter().enumerate() {
        if index > 0 {
            spans.push(Span::plain(if stacked { "\n" } else { ", " }));
            shown.push(None);
        }
        let text = matter.text(source, piece);
        let mut span = Span::plain(text);
        if links && web_address(text) {
            span.link = Some(text.to_string());
        }
        spans.push(span);
        shown.push(Some(piece));
    }
    let mark = out.runs.len();
    let height = shape_block(
        fonts, theme, cfg, source, &spans, true, base, x, y, width, out,
    );
    for index in mark..out.runs.len() {
        // A run is pointed at its line of the front matter, or at a
        // text of the side buffer: the letters around it are not beside
        // it there, and a reader shapes it alone.
        out.runs[index].before = 0;
        out.runs[index].after = 0;
        let span = out.runs[index].span;
        let TextRef::Model { start, len } = out.runs[index].text else {
            continue;
        };
        match shown.get(span).copied().flatten() {
            Some(piece) => {
                out.runs[index].text = TextRef::Model {
                    start: start + piece.range.start,
                    len,
                };
                out.runs[index].span = piece.line as usize;
            }
            None => {
                let comma = &spans[span].text(source)[start as usize..(start + len) as usize];
                out.runs[index].text = out.side_ref(comma);
                out.runs[index].span = usize::MAX;
            }
        }
    }
    height
}

/// Block math: the literal centered in a flush panel on the code
/// background, scripts rendered like inline math.
#[allow(clippy::too_many_arguments)]
/// noad's font handle: the embedded STIX face answers every metric and
/// glyph question, and the layout's shaper measures the literals the
/// engine renders itself as runs, each in the family of its kind and
/// its script (`literal_family`). A literal so takes the width it is
/// drawn at, whichever face the family or the system gives its
/// characters.
struct OryxMathFont<'a> {
    stix: noad::font::TtfMathFont<'static>,
    fonts: std::cell::RefCell<&'a mut FontStore>,
    cfg: &'a ViewConfig,
    /// The literals as the shaper placed them when they were measured.
    /// `emit_math_layout` makes their runs from these, so a literal is
    /// shaped once: shaping a text of the system's fonts is the cost
    /// of a formula that holds one.
    shaped: std::cell::RefCell<ShapedLiterals>,
}

/// The lines of the literals of one formula, by kind, size and text.
type ShapedLiterals =
    std::collections::HashMap<(noad::font::LiteralKind, u32, String), Vec<SideLine>>;

impl<'a> OryxMathFont<'a> {
    fn new(fonts: &'a mut FontStore, cfg: &'a ViewConfig) -> OryxMathFont<'a> {
        let stix = noad::font::TtfMathFont::from_bytes(crate::style::fonts::MATH_FONT)
            .expect("the embedded math face parses and carries MATH");
        OryxMathFont {
            stix,
            fonts: std::cell::RefCell::new(fonts),
            cfg,
            shaped: std::cell::RefCell::default(),
        }
    }
}

/// Lays out a formula, and answers with it the literals as the shaper
/// placed them, for `emit_math_layout`.
fn layout_formula(
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    tex: &str,
    style: noad::layout::MathStyle,
    size: f32,
) -> (noad::layout::MathLayout, ShapedLiterals) {
    let font = OryxMathFont::new(fonts, cfg);
    let m = noad::layout::layout(tex, style, size, &font);
    (m, font.shaped.into_inner())
}

/// The family a literal of a formula is drawn in. TeX shown as written
/// is in the code family. Text the math font lacks is the formula's own
/// text: Arabic and Hebrew in their designated faces, as on the page,
/// any other text in the body family, the document's font. A literal is
/// one run in one family, so a text that holds both scripts takes the
/// face of the first.
fn literal_family<'a>(cfg: &'a ViewConfig, kind: noad::font::LiteralKind, text: &str) -> &'a str {
    match kind {
        noad::font::LiteralKind::Source => &cfg.code_family,
        noad::font::LiteralKind::Text => {
            crate::style::fonts::script_family(text).unwrap_or(&cfg.body_family)
        }
    }
}

impl noad::MathFont for OryxMathFont<'_> {
    fn units_per_em(&self) -> f32 {
        self.stix.units_per_em()
    }
    fn glyph(&self, c: char) -> Option<noad::font::GlyphId> {
        self.stix.glyph(c)
    }
    fn advance(&self, glyph: noad::font::GlyphId) -> f32 {
        self.stix.advance(glyph)
    }
    fn bounds(&self, glyph: noad::font::GlyphId) -> noad::font::Bounds {
        self.stix.bounds(glyph)
    }
    fn italic_correction(&self, glyph: noad::font::GlyphId) -> f32 {
        self.stix.italic_correction(glyph)
    }
    fn top_accent(&self, glyph: noad::font::GlyphId) -> Option<f32> {
        self.stix.top_accent(glyph)
    }
    fn constants(&self) -> noad::font::MathConstants {
        self.stix.constants()
    }
    fn vertical_variants(&self, glyph: noad::font::GlyphId) -> Vec<noad::font::Variant> {
        self.stix.vertical_variants(glyph)
    }
    fn horizontal_variants(&self, glyph: noad::font::GlyphId) -> Vec<noad::font::Variant> {
        self.stix.horizontal_variants(glyph)
    }
    fn vertical_assembly(&self, glyph: noad::font::GlyphId) -> Option<noad::font::Assembly> {
        self.stix.vertical_assembly(glyph)
    }
    fn horizontal_assembly(&self, glyph: noad::font::GlyphId) -> Option<noad::font::Assembly> {
        self.stix.horizontal_assembly(glyph)
    }
    fn kern(&self, glyph: noad::font::GlyphId, corner: noad::font::Corner, height: f32) -> f32 {
        self.stix.kern(glyph, corner, height)
    }
    fn measure_literal(&self, text: &str, kind: noad::font::LiteralKind, size: f32) -> f32 {
        let mut shaped = self.shaped.borrow_mut();
        let lines = shaped
            .entry((kind, size.to_bits(), text.to_string()))
            .or_insert_with(|| {
                let mut fonts = self.fonts.borrow_mut();
                let family = literal_family(self.cfg, kind, text);
                side_text_lines(&mut fonts, self.cfg, family, text, size)
            });
        widest(lines)
    }
}

/// Emits a laid-out equation into the document at `x` with its baseline
/// at `baseline`: glyphs into the math vector in their color or the
/// foreground ink, rules as filled rects, and literals as runs in their
/// family (`literal_family`). TeX shown as written is in the theme's
/// math color, which is that role's job under rendered math. Text the
/// math font lacks is in the ink, or in the color the formula gave it.
#[allow(clippy::too_many_arguments)]
fn emit_math_layout(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    m: &noad::layout::MathLayout,
    shaped: &ShapedLiterals,
    x: f32,
    baseline: DocY,
    block_index: usize,
    out: &mut LayoutDoc,
) {
    let ink = theme.surface.foreground;
    // A color the formula set (`\color`, `\textcolor`) over the theme's ink.
    let color = |c: Option<[u8; 3]>| {
        c.map_or(ink, |[r, g, b]| crate::style::theme::Rgba {
            r,
            g,
            b,
            a: 255,
        })
    };
    let top = baseline - DocY::from(m.ascent);
    let bottom = baseline + DocY::from(m.descent);
    let right = x + m.width;
    for g in &m.glyphs {
        out.math_glyphs.push(MathGlyph {
            glyph: g.glyph.0,
            x: x + g.x,
            y: baseline + DocY::from(g.y),
            size: g.size,
            ch: g.ch,
            top,
            bottom,
            left: x,
            right,
            color: color(g.color),
            block: block_index,
        });
    }
    for r in &m.rules {
        out.rects.push(
            DecoRect::fill(
                x + r.x,
                baseline + DocY::from(r.y),
                r.width,
                DocY::from(r.height),
                color(r.color),
            )
            .smooth(),
        );
    }
    for lit in &m.literals {
        let ink = match lit.kind {
            noad::font::LiteralKind::Source => theme.text.math,
            noad::font::LiteralKind::Text => color(lit.color),
        };
        let family = literal_family(cfg, lit.kind, &lit.text);
        // The lines the measure shaped. A formula reduced to its column
        // has its literals at another size: those are shaped again.
        let key = (lit.kind, lit.size.to_bits(), lit.text.clone());
        let (runs, _) = match shaped.get(&key) {
            Some(lines) => side_text_runs(lines, cfg, family, &lit.text, lit.size, ink, out),
            None => shape_side_text(fonts, cfg, family, &lit.text, lit.size, ink, out),
        };
        for mut run in runs {
            let dy = (baseline + DocY::from(lit.y)) - run.baseline;
            run.x += x + lit.x;
            run.y += dy;
            run.baseline += dy;
            run.block = block_index;
            out.runs.push(run);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_math_block(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    tex: &str,
    block_index: usize,
    x0: f32,
    y0: DocY,
    avail: f32,
    out: &mut LayoutDoc,
) -> DocY {
    let size = cfg.body_size * cfg.zoom;
    let display = noad::layout::MathStyle::Display;
    let (mut m, shaped) = layout_formula(fonts, cfg, tex.trim(), display, size);
    // A display equation wider than the column shrinks uniformly to fit,
    // down to the half-size floor; past the floor it overflows and the
    // surface edge clips it.
    if m.width > avail {
        let s = (avail / m.width).max(0.5);
        scale_math_layout(&mut m, s);
    }
    let x = x0 + ((avail - m.width) / 2.0).max(0.0);
    let baseline = y0 + DocY::from(m.ascent);
    emit_math_layout(
        fonts,
        theme,
        cfg,
        &m,
        &shaped,
        x,
        baseline,
        block_index,
        out,
    );
    DocY::from((m.ascent + m.descent).max(cfg.measures.row(size)))
}

/// Scales flat math geometry uniformly. Layout is linear in the em size,
/// so scaling the output equals laying out at the scaled size.
fn scale_math_layout(m: &mut noad::layout::MathLayout, s: f32) {
    for g in &mut m.glyphs {
        g.x *= s;
        g.y *= s;
        g.size *= s;
    }
    for r in &mut m.rules {
        r.x *= s;
        r.y *= s;
        r.width *= s;
        r.height *= s;
    }
    for lit in &mut m.literals {
        lit.x *= s;
        lit.y *= s;
        lit.size *= s;
        lit.width *= s;
    }
    m.width *= s;
    m.ascent *= s;
    m.descent *= s;
}

/// One footnote definition: the label as a small raised marker in link
/// color, the note text indented beside it.
/// The number a footnote block sorts by at the foot; the body's blocks
/// never ask.
fn footnote_number(block: &Block) -> u32 {
    match &block.kind {
        BlockKind::FootnoteDef { number, .. } => *number,
        _ => 0,
    }
}

/// Lays out one block of a footnote definition: the number in the link
/// color, linking back to the first reference, the text indented past
/// it. A continued block measures the number to take the same indent
/// and draws none.
#[allow(clippy::too_many_arguments)]
fn layout_footnote_def(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    media: &mut MediaCache,
    label: &str,
    number: u32,
    continued: bool,
    spans: &[Span],
    base_size: f32,
    block_index: usize,
    x0: f32,
    y0: DocY,
    avail: f32,
    out: &mut LayoutDoc,
) -> DocY {
    if !continued && !out.footnote_backs.iter().any(|(b, _)| *b == block_index) {
        out.footnote_backs
            .push((block_index, format!("fnref:{label}")));
    }
    let marker = [Span::plain(format!("{number}."))];
    let marker_base = BlockStyle {
        size: 0.7 * base_size,
        color: theme.text.link,
        bold: true,
        block_index,
        justify: false,
        align: None,
    };
    let runs_mark = out.runs.len();
    shape_block(
        fonts,
        theme,
        cfg,
        source,
        &marker,
        false,
        &marker_base,
        x0,
        y0,
        avail,
        out,
    );
    let marker_w = out.runs[runs_mark..]
        .iter()
        .map(|r| r.x + r.width)
        .fold(x0, f32::max)
        - x0;
    if continued {
        out.runs.truncate(runs_mark);
    }
    // The number is a marker run: outside the selection, its link
    // answered by `footnote_backs`.
    for run in &mut out.runs[runs_mark..] {
        run.span = usize::MAX;
    }
    let indent = (marker_w + 8.0 * cfg.zoom).max(metrics::INDENT * cfg.zoom);
    let base = BlockStyle {
        size: base_size,
        color: theme.text.body,
        bold: false,
        block_index,
        justify: false,
        align: None,
    };
    let width = (avail - indent).max(40.0);
    // A definition with a formula flows as a paragraph does, its
    // pictures as their text, as in a table cell.
    let text_h = if spans.iter().any(|s| s.math) {
        let spans = cell_without_images(spans);
        layout_flow(
            fonts,
            theme,
            cfg,
            source,
            media,
            &spans,
            &base,
            x0 + indent,
            y0,
            width,
            out,
        )
    } else {
        shape_block(
            fonts,
            theme,
            cfg,
            source,
            spans,
            true,
            &base,
            x0 + indent,
            y0,
            width,
            out,
        )
    };
    text_h.max(DocY::from(cfg.measures.row(base_size)))
}

/// Chooses between plain shaping and mixed text-and-image flow.
#[allow(clippy::too_many_arguments)]
fn flow_or_shape(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    media: &mut MediaCache,
    spans: &[Span],
    base: &BlockStyle,
    x0: f32,
    y0: DocY,
    avail: f32,
    out: &mut LayoutDoc,
) -> DocY {
    if spans.iter().any(|s| s.image.is_some() || s.math) {
        layout_flow(
            fonts, theme, cfg, source, media, spans, base, x0, y0, avail, out,
        )
    } else {
        shape_block(
            fonts, theme, cfg, source, spans, true, base, x0, y0, avail, out,
        )
    }
}

/// Where a box alone on its row sits in the room left: at the left, in
/// the middle or at the right, by the block's alignment.
fn align_factor(align: Option<Align>) -> f32 {
    match align {
        Some(Align::Center) => 0.5,
        Some(Align::Right) => 1.0,
        _ => 0.0,
    }
}

/// The character a box of a line is in the text of its paragraph: the
/// object replacement character. The Unicode rules give it the
/// direction of the text around it and break a line before it and
/// after it as around a word, so the shaper wraps, orders and
/// justifies a line with its boxes in it.
const BOX_MARK: &str = "\u{fffc}";

/// The size the mark of a box is shaped at, in `BODY_FAMILY`, the
/// shipped face that has the character, with no width of its own. The
/// face of each glyph counts in the baseline of its row by the glyph's
/// size: at this size the mark's counts under any text, and a row
/// keeps the baseline of its text.
const BOX_MARK_SIZE: f32 = 1.0;

/// A box of a line: a formula laid out, with its literals as the
/// shaper placed them, or a picture with its size. A box as wide as
/// its column, and a picture taller than a row of text and 2 px, are
/// no boxes of a line: the flow sets each on a row (`layout_flow`).
enum LineBox<'a> {
    Formula(noad::layout::MathLayout, ShapedLiterals),
    Picture {
        span: &'a Span,
        image: &'a SpanImage,
        width: f32,
        height: f32,
        /// The picture's pixels are at hand: without them a box holds
        /// its place (`place_image`).
        loaded: bool,
    },
}

impl LineBox<'_> {
    /// The width the box takes in its line.
    fn width(&self) -> f32 {
        match self {
            LineBox::Formula(formula, _) => formula.width.max(1.0),
            LineBox::Picture { width, .. } => width.max(1.0),
        }
    }

    /// Where the box is in its row: its top and its bottom, counted
    /// from the row's top. `baseline` is the row's, counted the same
    /// way, and `line_height` the row's height. A formula is on the
    /// baseline. The foot of a picture is at 0.85 of its row, and a
    /// picture taller than that starts at the top of the row. A box can
    /// pass its row at either end: the rows are moved for it
    /// (`shape_segment_chunk`).
    fn extent(&self, baseline: f32, line_height: f32) -> (f32, f32) {
        match self {
            LineBox::Formula(formula, _) => (baseline - formula.ascent, baseline + formula.descent),
            LineBox::Picture { height, .. } => {
                let top = (0.85 * line_height - height).max(0.0);
                (top, top + height)
            }
        }
    }
}

/// The boxes of a paragraph, for the shaper of its lines
/// (`shape_block_lines`): the box each span of the block is, None for
/// a span of text.
struct LineBoxes<'a> {
    theme: &'a Theme,
    of_span: Vec<Option<LineBox<'a>>>,
    /// The spans the shaper lays out: the whole paragraph, or its
    /// stretch between two rows of the flow.
    stretch: Range<usize>,
    /// The direction of the paragraph, read in its whole text
    /// (`paragraph_reads_rtl`): each stretch is laid out with it.
    rtl: bool,
    /// The stretch is under a row of the flow: the spaces that open it
    /// are not laid out, and its text starts at the margin.
    under_row: bool,
    /// The last row placed was a row of formulas alone: the next row
    /// of the paragraph starts a small gap lower, whichever chunk or
    /// line after a hard break it is of. The rows take it in turn.
    after_alone: std::cell::Cell<bool>,
}

/// Text with formulas or pictures in its lines. A formula or a picture
/// is a character of its paragraph, the mark, as wide as its box: the
/// shaper wraps, orders and justifies the line with it, and the rows
/// set the box where its mark is (`shape_segment_chunk`). Two kinds of
/// box are no character of a line, and the flow sets them on a row
/// itself: a picture taller than a row of text and 2 px, and a box as
/// wide as its column, which shares its row with no word and which the
/// shaper's wrap does not keep alone on one. A row starts at the margin
/// and cuts the paragraph: the text before the row and the text after
/// it are two stretches, each laid out as a paragraph, the second one
/// under the row, from its first character that is no space. Pictures
/// with blanks alone between them are a run. A run that holds a
/// picture of a row has its pictures on rows from that one on, and
/// from its first one when the run opens its line: each joins the open
/// row when it fits, whatever its height, and opens a row when it does
/// not.
#[allow(clippy::too_many_arguments)]
fn layout_flow(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    source: &str,
    media: &mut MediaCache,
    spans: &[Span],
    base: &BlockStyle,
    x0: f32,
    y0: DocY,
    avail: f32,
    out: &mut LayoutDoc,
) -> DocY {
    let line_height = cfg.measures.row(base.size);
    let tall = |height: f32| DocY::from(height) > DocY::from(line_height) + 2.0;
    let mut of_span = Vec::with_capacity(spans.len());
    // The boxes the flow sets on a row.
    let mut of_row = vec![false; spans.len()];
    for (at, span) in spans.iter().enumerate() {
        if let Some(image) = &span.image {
            let (width, height, loaded) = image_size(fonts, media, span, image, cfg, source, avail);
            of_row[at] = tall(height) || width >= avail;
            of_span.push(Some(LineBox::Picture {
                span,
                image,
                width,
                height,
                loaded,
            }));
            continue;
        }
        if !span.math {
            of_span.push(None);
            continue;
        }
        let style = if span.display {
            noad::layout::MathStyle::Display
        } else {
            noad::layout::MathStyle::Text
        };
        let tex = span.text(source).trim();
        let (mut formula, literals) = layout_formula(fonts, cfg, tex, style, base.size);
        // A formula wider than the width at hand (a table cell, a
        // narrow column) shrinks into it, down to the half-size floor,
        // as a display block wider than the column does; past the
        // floor it overflows.
        of_row[at] = formula.width >= avail;
        if formula.width > avail {
            let s = (avail / formula.width).max(0.5);
            scale_math_layout(&mut formula, s);
        }
        of_span.push(Some(LineBox::Formula(formula, literals)));
    }
    // The runs of pictures. `run` is where the open one starts,
    // `opens_line` says that blanks alone are before it in its line,
    // and `on_rows` that it has met a picture of a row.
    let mut run: Option<usize> = None;
    let (mut opens_line, mut run_opens, mut on_rows) = (true, false, false);
    for (at, span) in spans.iter().enumerate() {
        match &of_span[at] {
            Some(LineBox::Picture { .. }) => {
                let start = *run.get_or_insert(at);
                if start == at {
                    (run_opens, on_rows) = (opens_line, false);
                }
                if of_row[at] && !on_rows {
                    on_rows = true;
                    if run_opens {
                        for before in start..at {
                            of_row[before] = of_span[before].is_some();
                        }
                    }
                }
                of_row[at] |= on_rows;
            }
            Some(LineBox::Formula(..)) => (run, opens_line) = (None, false),
            None => match span.text(source) {
                "\n" => (run, opens_line) = (None, true),
                text if !text.trim().is_empty() => (run, opens_line) = (None, false),
                _ => {}
            },
        }
    }
    let mut boxes = LineBoxes {
        theme,
        of_span,
        stretch: 0..spans.len(),
        rtl: paragraph_reads_rtl(spans, source, cfg.direction),
        under_row: false,
        after_alone: std::cell::Cell::new(false),
    };
    if !of_row.contains(&true) {
        let height = shape_block_lines(
            fonts,
            theme,
            cfg,
            source,
            spans,
            true,
            base,
            x0,
            y0,
            avail,
            Some(&boxes),
            out,
        );
        return height.max(DocY::from(line_height));
    }
    let gap = 8.0 * cfg.zoom;
    // The space under a row of the flow.
    let under = DocY::from(cfg.measures.small_gap(base.size));
    let is_break = |span: &Span| span.image.is_none() && !span.math && span.text(source) == "\n";
    // A hard break beside a row of the flow is the flow's: it closes
    // the row, and with no row open it leaves a blank line.
    let break_at = |row: &mut Option<(DocY, f32, f32)>, y: &mut DocY| match row.take() {
        Some((top, height, _)) => *y = top + DocY::from(height) + under,
        None => *y += DocY::from(line_height),
    };
    let fits = |row: Option<(DocY, f32, f32)>, width: f32| {
        row.is_some_and(|(_, _, end)| end + gap + width <= x0 + avail)
    };
    let mut y = y0;
    // The open row, of pictures or of one formula: its top, its height
    // and its right edge.
    let mut row: Option<(DocY, f32, f32)> = None;
    let mut i = 0;
    while i < spans.len() {
        if is_break(&spans[i]) {
            break_at(&mut row, &mut y);
            i += 1;
            continue;
        }
        match &boxes.of_span[i] {
            Some(LineBox::Picture {
                span,
                image,
                width,
                height,
                loaded,
            }) if of_row[i] => {
                let (top, x, row_height) = match row {
                    Some((top, row_height, end)) if fits(row, *width) => {
                        (top, end + gap, row_height.max(*height))
                    }
                    _ => {
                        if let Some((top, row_height, _)) = row {
                            y = top + DocY::from(row_height) + under;
                        }
                        (y, x0, *height)
                    }
                };
                place_image(
                    fonts,
                    cfg,
                    source,
                    out,
                    theme,
                    span,
                    image,
                    base.block_index,
                    x,
                    top,
                    *width,
                    *height,
                    *loaded,
                );
                row = Some((top, row_height, x + width));
                i += 1;
                continue;
            }
            Some(of_box @ LineBox::Formula(formula, literals)) if of_row[i] => {
                // A row of its own, with the baseline and the depth of
                // a row of formulas alone (`shape_segment_chunk`). No
                // picture fits beside it.
                if let Some((top, row_height, _)) = row {
                    y = top + DocY::from(row_height) + under;
                }
                let ascent = formula.ascent.max(0.75 * line_height);
                emit_math_layout(
                    fonts,
                    theme,
                    cfg,
                    formula,
                    literals,
                    x0,
                    y + DocY::from(ascent),
                    base.block_index,
                    out,
                );
                let row_height = ascent + formula.descent.max(0.25 * line_height);
                row = Some((y, row_height, x0 + of_box.width()));
                i += 1;
                continue;
            }
            _ => {}
        }
        // A stretch: the spans up to the next box of a row.
        let start = i;
        let mut blank = true;
        while i < spans.len() {
            match &boxes.of_span[i] {
                Some(_) => {
                    if of_row[i] {
                        break;
                    }
                    blank = false;
                }
                None => blank &= spans[i].text(source).trim().is_empty(),
            }
            i += 1;
        }
        if blank {
            // Blanks between two boxes of rows are no line of text. A
            // hard break among them is the flow's.
            for span in &spans[start..i] {
                if is_break(span) {
                    break_at(&mut row, &mut y);
                }
            }
            continue;
        }
        boxes.under_row = row.is_some();
        if let Some((top, height, _)) = row.take() {
            y = top + DocY::from(height) + under;
        }
        boxes.stretch = start..i;
        boxes.after_alone.set(false);
        y += shape_block_lines(
            fonts,
            theme,
            cfg,
            source,
            spans,
            true,
            base,
            x0,
            y,
            avail,
            Some(&boxes),
            out,
        );
        // A row of pictures under a row of formulas alone starts the
        // small gap lower, as a row of text does.
        if boxes.after_alone.take() && i < spans.len() {
            y += under;
        }
    }
    if let Some((top, height, _)) = row {
        y = top + DocY::from(height);
    }
    (y - y0).max(DocY::from(line_height))
}

/// The text a placeholder shows for an inline image: the span's text,
/// which is the alt, or the file's name when the alt is empty.
fn image_label<'a>(span: &'a Span, image: &'a SpanImage, source: &'a str) -> &'a str {
    let alt = span.text(source).trim();
    if !alt.is_empty() {
        return alt;
    }
    image
        .src
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(&image.src)
}

/// Display size of an inline image: attribute pixels win, the natural size
/// fills in the rest, everything capped to the content width. The flag is
/// false when no pixels are available yet. With neither attributes nor
/// pixels the box is one text line sized to the label it will show.
#[allow(clippy::too_many_arguments)]
fn image_size(
    fonts: &mut FontStore,
    media: &mut MediaCache,
    span: &Span,
    image: &SpanImage,
    cfg: &ViewConfig,
    source: &str,
    avail: f32,
) -> (f32, f32, bool) {
    let natural = media.dimensions(&image.src);
    let scale = image_scale(cfg);
    let aw = image.width.map(|v| v as f32 * scale);
    let ah = image.height.map(|v| v as f32 * scale);
    let (mut w, mut h) = match (aw, ah, natural) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((nw, nh))) => (w, w * nh as f32 / nw as f32),
        (None, Some(h), Some((nw, nh))) => (h * nw as f32 / nh as f32, h),
        (None, None, Some((nw, nh))) => (nw as f32 * scale, nh as f32 * scale),
        (Some(w), None, None) => (w, w * 0.5),
        (None, Some(h), None) => (h * 2.0, h),
        (None, None, None) => {
            let size = cfg.body_size * cfg.zoom;
            let label = image_label(span, image, source);
            let text_w = side_text_width(fonts, cfg, label, size);
            let pad = metrics::PLACEHOLDER_PAD * cfg.zoom;
            (
                (text_w + 2.0 * pad).max(120.0 * scale).min(avail),
                cfg.measures.row(size),
            )
        }
    };
    if w > avail {
        h *= avail / w;
        w = avail;
    }
    (w, h, natural.is_some())
}

/// Places one inline image; without pixels yet a placeholder box holds
/// its spot, in the block placeholder's style, with the alt text on one
/// line inside it: the span's text, or the file's name when the alt is
/// empty, shortened to fit. The box keeps its size either way, so an
/// arrival moves nothing.
#[allow(clippy::too_many_arguments)]
fn place_image(
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    source: &str,
    out: &mut LayoutDoc,
    theme: &Theme,
    span: &Span,
    image: &SpanImage,
    block_index: usize,
    x: f32,
    y: DocY,
    w: f32,
    h: f32,
    loaded: bool,
) {
    out.images.push(ImagePlace {
        what: Placed::File(image.src.clone()),
        x,
        y,
        width: w,
        height: h,
        link: span.link.clone(),
    });
    if loaded {
        return;
    }
    out.rects.push(DecoRect::fill(
        x,
        y,
        w,
        DocY::from(h),
        theme.blocks.frontmatter_bg,
    ));
    out.rects
        .push(DecoRect::fill(x, y, w, DocY::from(h), theme.blocks.code_border).stroked(1.0));
    let label = image_label(span, image, source);
    // The text takes the body size when the box has the height for it,
    // and shrinks to the box otherwise; below a legible size the box
    // stays bare.
    let size = (cfg.body_size * cfg.zoom).min(0.6 * h);
    if size < 6.0 {
        return;
    }
    let pad = (metrics::PLACEHOLDER_PAD * cfg.zoom)
        .min(0.25 * h)
        .min(0.1 * w);
    let inner = w - 2.0 * pad;
    let Some((mut runs, width)) =
        fit_side_text(fonts, cfg, label, size, theme.text.italic, inner, out)
    else {
        return;
    };
    for run in &mut runs {
        run.italic = true;
    }
    let line_height = cfg.measures.row(cfg.body_size) * cfg.zoom;
    let text_x = x + pad + (inner - width).max(0.0) / 2.0;
    let text_y = y + DocY::from((h - line_height) / 2.0);
    place_marker(runs, text_x, text_y, block_index, out);
}

/// Side text shaped to fit `avail` on one line: whole when it fits,
/// else the longest head that fits with an ellipsis after it. None
/// when not even one character fits beside the ellipsis.
fn fit_side_text(
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    text: &str,
    size: f32,
    color: Rgba,
    avail: f32,
    out: &mut LayoutDoc,
) -> Option<(Vec<TextRun>, f32)> {
    let (runs, width) = shape_marker(fonts, cfg, text, size, color, out);
    if width <= avail {
        return Some((runs, width));
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    let mut best = None;
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let head: String = chars[..mid]
            .iter()
            .collect::<String>()
            .trim_end()
            .to_string()
            + "\u{2026}";
        let (runs, width) = shape_marker(fonts, cfg, &head, size, color, out);
        if width <= avail {
            best = Some((runs, width));
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    best
}

/// Shifts every element of an aligned block so each visual line sits at
/// `factor` of the room left in the content width: 0.0 puts it against
/// the left edge, 0.5 centers it, 1.0 puts it against the right edge.
/// A line may move either way, since right-to-left text starts on the
/// right; a line wider than the content stays where it is. Lines are
/// clustered by a vertical overlap of more than half a pixel. A text run
/// counts with its line box, not its own: a raised run and inline code
/// larger than the body would reach the line before or after.
#[allow(clippy::too_many_arguments)]
fn align_lines(
    out: &mut LayoutDoc,
    runs_mark: usize,
    rects_mark: usize,
    images_mark: usize,
    math_mark: usize,
    x0: f32,
    avail: f32,
    factor: f32,
) {
    // (top, bottom, kind, index) per element; kinds: 0 runs, 1 rects,
    // 2 images, 3 math glyphs.
    let mut items: Vec<(DocY, DocY, u8, usize)> = Vec::new();
    for (i, r) in out.runs.iter().enumerate().skip(runs_mark) {
        let top = r.y + DocY::from(r.rise);
        items.push((top, top + DocY::from(r.line_height), 0, i));
    }
    for (i, r) in out.rects.iter().enumerate().skip(rects_mark) {
        items.push((r.y, r.y + r.height, 1, i));
    }
    for (i, im) in out.images.iter().enumerate().skip(images_mark) {
        items.push((im.y, im.y + DocY::from(im.height), 2, i));
    }
    for (i, g) in out.math_glyphs.iter().enumerate().skip(math_mark) {
        items.push((g.top, g.bottom, 3, i));
    }
    // cosmic-text adds up the line tops of a paragraph in f32, so a line
    // can start a rounding above the exact bottom of the line before it.
    const OVERLAP: DocY = 0.5;
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut start = 0;
    while start < items.len() {
        let mut end = start + 1;
        let mut bottom = items[start].1;
        while end < items.len() && items[end].0 < bottom - OVERLAP {
            bottom = bottom.max(items[end].1);
            end += 1;
        }
        let group = &items[start..end];
        let span_x = |item: &(DocY, DocY, u8, usize)| -> (f32, f32) {
            match item.2 {
                0 => (out.runs[item.3].x, out.runs[item.3].width),
                1 => (out.rects[item.3].x, out.rects[item.3].width),
                2 => (out.images[item.3].x, out.images[item.3].width),
                _ => {
                    let g = &out.math_glyphs[item.3];
                    (g.left, g.right - g.left)
                }
            }
        };
        let min_x = group.iter().map(|it| span_x(it).0).fold(f32::MAX, f32::min);
        let max_x = group
            .iter()
            .map(|it| {
                let (x, w) = span_x(it);
                x + w
            })
            .fold(0.0, f32::max);
        let dx = x0 + (avail - (max_x - min_x)) * factor - min_x;
        if dx.abs() > 0.5 && min_x + dx >= x0 - 0.5 {
            for item in group {
                match item.2 {
                    0 => out.runs[item.3].x += dx,
                    1 => out.rects[item.3].x += dx,
                    2 => out.images[item.3].x += dx,
                    _ => {
                        out.math_glyphs[item.3].x += dx;
                        out.math_glyphs[item.3].left += dx;
                        out.math_glyphs[item.3].right += dx;
                    }
                }
            }
        }
        start = end;
    }
}

/// Shapes marker text at origin; the caller places it. Returns total width.
fn shape_marker(
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    text: &str,
    size: f32,
    color: Rgba,
    out: &mut LayoutDoc,
) -> (Vec<TextRun>, f32) {
    let family = cfg.body_family.clone();
    shape_side_text(fonts, cfg, &family, text, size, color, out)
}

/// The width side text takes in the body family at `size`, with no run
/// made: the measure behind a box sized to its label.
fn side_text_width(fonts: &mut FontStore, cfg: &ViewConfig, text: &str, size: f32) -> f32 {
    widest(&side_text_lines(fonts, cfg, &cfg.body_family, text, size))
}

/// A line of side text as the shaper placed it at origin: its top, its
/// baseline and its width.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SideLine {
    top: f32,
    baseline: f32,
    width: f32,
}

/// The width of side text: its widest line.
fn widest(lines: &[SideLine]) -> f32 {
    lines.iter().map(|line| line.width).fold(0.0, f32::max)
}

/// Shapes side text in a given family at `size`, and answers its lines
/// with no run made: the one shaping behind a measure and behind the
/// runs (`side_text_runs`). An empty line is left out.
fn side_text_lines(
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    family_name: &str,
    text: &str,
    size: f32,
) -> Vec<SideLine> {
    let line_height = cfg.measures.row(cfg.body_size) * cfg.zoom;
    let mut buffer = Buffer::new(&mut fonts.font_system, Metrics::new(size, line_height));
    buffer.set_size(&mut fonts.font_system, None, None);
    let attrs = Attrs::new().family(Family::Name(family_name));
    buffer.set_text(
        &mut fonts.font_system,
        &crate::style::fonts::shapable(text),
        &attrs,
        Shaping::Advanced,
        None,
    );
    buffer.shape_until_scroll(&mut fonts.font_system, false);
    buffer
        .layout_runs()
        .filter(|run| !run.glyphs.is_empty())
        .map(|run| SideLine {
            top: run.line_top,
            baseline: run.line_y,
            width: line_width(run.glyphs),
        })
        .collect()
}

/// Shapes synthesized side text in a given family at origin; the caller
/// places the runs. Returns them with the total width.
fn shape_side_text(
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    family_name: &str,
    text: &str,
    size: f32,
    color: Rgba,
    out: &mut LayoutDoc,
) -> (Vec<TextRun>, f32) {
    let lines = side_text_lines(fonts, cfg, family_name, text, size);
    side_text_runs(&lines, cfg, family_name, text, size, color, out)
}

/// The runs of side text from its shaped lines, at origin, with the
/// total width: `lines` is what `side_text_lines` answered for the
/// same family, text and size.
fn side_text_runs(
    lines: &[SideLine],
    cfg: &ViewConfig,
    family_name: &str,
    text: &str,
    size: f32,
    color: Rgba,
    out: &mut LayoutDoc,
) -> (Vec<TextRun>, f32) {
    let mut runs = Vec::new();
    for line in lines {
        let text = out.side_ref(text);
        let family = out.family_id(family_name);
        runs.push(TextRun {
            text,
            x: 0.0,
            y: DocY::from(line.top),
            baseline: DocY::from(line.baseline),
            width: line.width,
            size,
            rise: 0.0,
            line_height: cfg.measures.row(size),
            family,
            weight: Weight::NORMAL.0,
            italic: false,
            color,
            block: 0,
            span: usize::MAX,
            reading: Reading::Alone,
            line_rtl: false,
            before: 0,
            after: 0,
        });
    }
    (runs, widest(lines))
}

/// Marker runs use span `usize::MAX`: synthetic, excluded from selection.
fn place_marker(runs: Vec<TextRun>, x: f32, y: DocY, block_index: usize, out: &mut LayoutDoc) {
    for mut run in runs {
        run.x += x;
        run.y += y;
        run.baseline += y;
        run.block = block_index;
        out.runs.push(run);
    }
}

/// Recolors every patched code line by rebuilding only the touched span
/// of the run vector: untouched stretches inside it move through, patched
/// lines re-shape in place, and everything outside the span moves once,
/// however many drains a wash-in takes. Records shift by the running
/// delta. Geometry is unchanged; run indices shift, so callers drop
/// selection and search positions exactly as they do after a relayout. A
/// record whose model line vanished keeps its old runs; arrivals are
/// trusted only as far as the document reaches. Answers the splice it
/// made, (first run, old end run, length delta), so callers can remap
/// positions they hold instead of dropping them; None means no run
/// moved. `pass` is the pass still placing this layout, when there is
/// one: the run counts it holds for an open code block follow the
/// splice, or the block's drop would cut into the lines above it.
pub fn recolor_batch(
    lay: &mut LayoutDoc,
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    patches: &[(usize, Range<usize>)],
    pass: Option<&mut LayoutPass>,
) -> Option<(usize, usize, isize)> {
    // Records sort by (block, line) and their run ranges rise with it,
    // so the affected list visits the run vector strictly left to right.
    let mut affected: Vec<usize> = Vec::new();
    for (block, lines) in patches {
        let lo = lay
            .code_lines
            .partition_point(|c| (c.block, c.line) < (*block, lines.start));
        let hi = lay
            .code_lines
            .partition_point(|c| (c.block, c.line) < (*block, lines.end));
        affected.extend(lo..hi);
    }
    if affected.is_empty() {
        return None;
    }
    affected.sort_unstable();
    affected.dedup();

    let first = affected[0];
    let last = *affected.last().expect("affected is not empty");
    let run_lo = lay.code_lines[first].runs.start;
    let run_hi = lay.code_lines[last].runs.end;
    // A window mark inside the span ends at its last record's runs, or
    // past them when the span holds two code blocks and the mark is of
    // a block between them, whose runs move through. Its distance to
    // that record's end is read here, before the records move.
    let past_record: Vec<usize> = lay.window.as_ref().map_or_else(Vec::new, |window| {
        window
            .marks
            .iter()
            .map(|mark| {
                if mark.runs <= run_lo || mark.runs >= run_hi {
                    return 0;
                }
                let end = lay.code_lines[mark.code - 1].runs.end;
                debug_assert!(end <= mark.runs, "a mark before its last record's end");
                mark.runs.saturating_sub(end)
            })
            .collect()
    });
    let mut rebuilt: Vec<TextRun> = Vec::with_capacity(run_hi - run_lo);
    let mut copied = run_lo;
    let mut scratch = LayoutDoc::default();
    let mut next = affected.iter().peekable();
    for index in first..lay.code_lines.len() {
        if next.peek() != Some(&&index) {
            let delta = (run_lo + rebuilt.len()) as isize - copied as isize;
            let record = &mut lay.code_lines[index];
            record.runs = record.runs.start.wrapping_add_signed(delta)
                ..record.runs.end.wrapping_add_signed(delta);
            continue;
        }
        next.next();
        let record = lay.code_lines[index].clone();
        rebuilt.extend_from_slice(&lay.runs[copied..record.runs.start]);
        copied = record.runs.start;
        let from = run_lo + rebuilt.len();
        let source = doc.blocks.get(record.block).and_then(|b| match &b.kind {
            BlockKind::CodeBlock {
                lines, highlights, ..
            } => Some((lines, highlights)),
            _ => None,
        });
        let reshaped = source.and_then(|(source_lines, highlights)| {
            if record.line >= source_lines.len() {
                return None;
            }
            let line = source_lines.line(&doc.source, record.line);
            let colors: &[(Range<usize>, SyntaxRole)] =
                highlights.get(record.line).map_or(&[], |s| s);
            // A piece is shaped again from its own bytes. One whose
            // line changed under it keeps its old runs, and so does a
            // line that grew past what one record holds.
            let (text, local) = if record.piece {
                let text = line.get(record.bytes.clone())?;
                (text, Some(segments_within(colors, &record.bytes)))
            } else if line.len() > LONG_LINE {
                return None;
            } else {
                (line, None)
            };
            let whole = [(0..text.len(), SyntaxRole::Plain)];
            let segments = match local.as_deref().unwrap_or(colors) {
                [] => &whole[..],
                segments => segments,
            };
            let base = if record.piece { record.bytes.start } else { 0 };
            let rows = shape_code_chunk(
                fonts,
                theme,
                cfg,
                text,
                base,
                record.line,
                segments,
                record.block,
                record.x0,
                record.y0,
                record.size,
                record.line_height,
                record.wrap_width,
                doc.plain_file,
                &mut scratch,
            )
            .1;
            Some(rows)
        });
        if let Some(rows) = reshaped {
            lay.code_lines[index].rows = rows;
            // The scratch interned its families locally; the rebuilt
            // runs join the layout's table before they join its vector.
            let family_map: Vec<u16> = scratch
                .families
                .iter()
                .map(|name| lay.family_id(name))
                .collect();
            for run in &mut scratch.runs {
                run.family = family_map[run.family as usize];
            }
            scratch.families.clear();
            rebuilt.append(&mut scratch.runs);
        } else {
            rebuilt.extend_from_slice(&lay.runs[copied..record.runs.end]);
        }
        copied = record.runs.end;
        lay.code_lines[index].runs = from..run_lo + rebuilt.len();
    }
    rebuilt.extend_from_slice(&lay.runs[copied..run_hi]);
    let delta = (run_lo + rebuilt.len()) as isize - run_hi as isize;
    // One splice, one tail move, whatever the drain holds.
    lay.runs.splice(run_lo..run_hi, rebuilt);
    // The rebuild moves every later run index, which the bucket spans
    // hold; queries fall back to the linear tail until reindexed.
    lay.index.runs.clear();
    // Window marks follow the moved run ends. A mark inside the rebuilt
    // span keeps its distance to its last record's end, which was just
    // updated: nothing for a code position, the runs of the blocks
    // since that record for a block between two code blocks.
    if let Some(window) = lay.window.as_mut() {
        for (mark, past) in window.marks.iter_mut().zip(past_record) {
            if mark.runs <= run_lo {
                continue;
            }
            if mark.runs >= run_hi {
                mark.runs = mark.runs.wrapping_add_signed(delta);
            } else {
                mark.runs = lay.code_lines[mark.code - 1].runs.end + past;
            }
        }
    }
    if let Some(pass) = pass {
        pass.follow_recolor(lay, run_lo, run_hi, delta);
    }
    Some((run_lo, run_hi, delta))
}

/// The text a key shapes at most to splice its edit into the layout
/// (`edit_code_lines`). Shaping costs 0.25 to 0.5 µs a byte on the
/// window's thread, and up to 0.8 with the frame after it in lines of
/// two or three bytes, so the bound is half a second or a little
/// more. Over it the measure starts again, on the pool: Replace All
/// from the first line of a 194 MB file to its last held the window
/// for 48 s. Under it the key is the cheaper path: a new measure of
/// that file takes 10 s, whatever the edit's size.
pub const KEY_SHAPE_BYTES: usize = 1024 * 1024;

/// What `edit_code_lines` did with an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySplice {
    /// The layout did not take the edit: the caller starts the pass
    /// again.
    Declined,
    /// The table took the edit and the window was cleared: the next
    /// frame's refill shapes the band again from the corrected table.
    Cleared,
    /// The edit moved no row: its lines were shaped again in the
    /// window, where they stood, and no other line was.
    InPlace,
}

/// Splices an edit into a placed code block, the keystroke fast path:
/// the touched lines shape once to learn their heights. When the edit
/// keeps the number of its lines, each a whole line of the height it
/// had, no row moves: the lines are shaped again where they stand, as
/// a recolor shapes them, and the window stays. Any other edit shifts
/// the block's tall exceptions and every height arithmetically, and the
/// window clears so the standing per-frame refill re-materializes the
/// band from the corrected table. Nothing else in the document
/// re-measures: of a line longer than `LONG_LINE`, the pieces the edit
/// changed alone. The document must already carry the edit, and `edit`
/// is the new text's bytes in its source. Declines when the layout is
/// not windowed, when the block is not placed as a code entry, or when
/// the units to shape hold more than `KEY_SHAPE_BYTES`: the caller's
/// cue to restart the pass instead. A declined edit can leave the long
/// lines of the table cut again, and the layout is then to be dropped
/// whole.
#[allow(clippy::too_many_arguments)]
pub fn edit_code_lines(
    lay: &mut LayoutDoc,
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    block: usize,
    old_lines: Range<usize>,
    new_lines: Range<usize>,
    edit: Range<usize>,
) -> KeySplice {
    if lay.window.is_none() {
        return KeySplice::Declined;
    }
    let position = match lay.table.position_of_block.get(block) {
        Some(&p) if p != u32::MAX => p as usize,
        _ => return KeySplice::Declined,
    };
    let entry = &lay.table.entries[position];
    if entry.flags & ENTRY_CODE == 0 {
        return KeySplice::Declined;
    }
    let (line_height, pad) = (entry.line_height, entry.pad);
    let Some(BlockKind::CodeBlock {
        lines, highlights, ..
    }) = doc.blocks.get(block).map(|b| &b.kind)
    else {
        return KeySplice::Declined;
    };

    // The units of the touched lines before the edit and after it,
    // less the pieces of a long line the edit left as they were: their
    // heights stand.
    let old_units =
        lay.table.unit_of(position, old_lines.start)..lay.table.unit_of(position, old_lines.end);
    let (head, tail) =
        lay.table
            .edit_long(lines, &doc.source, position, &old_lines, &new_lines, &edit);
    let new_units =
        lay.table.unit_of(position, new_lines.start)..lay.table.unit_of(position, new_lines.end);
    debug_assert!(
        long_lines_hold(lines, &doc.source, lay.table.long_of(position)),
        "the long lines after the edit are the document's"
    );
    let same = (head + tail).min(old_units.len()).min(new_units.len());
    let (head, tail) = (head.min(same), same - head.min(same));
    let old_units = old_units.start + head..old_units.end - tail;
    let new_units = new_units.start + head..new_units.end - tail;

    // The bytes the key would shape, a unit at a time as the loop
    // below asks them. The walk stops at the budget.
    let mut to_shape = 0;
    for unit in new_units.clone() {
        let place = lay.table.unit_place(position, unit);
        to_shape += match place.piece {
            Some((start, end)) => end - start,
            None => lines.line_len(place.line),
        };
        if to_shape > KEY_SHAPE_BYTES {
            return KeySplice::Declined;
        }
    }

    // What the touched units measured before the edit: the shared
    // advance plus their tall exceptions.
    let mut old_h = old_units.len() as DocY * DocY::from(line_height);
    let tall = lay.table.tall_of(position);
    let first = tall.partition_point(|&(_, l, _)| (l as usize) < old_units.start);
    for &(_, l, h) in &tall[first..] {
        if l as usize >= old_units.end {
            break;
        }
        old_h += DocY::from(h) - DocY::from(line_height);
    }

    // Shape the new touched lines once, for their heights alone; the
    // window refill re-shapes the band from the corrected table.
    let (x_base, avail) = block_geometry(
        &doc.blocks[block],
        lay.table.margin,
        lay.table.content_width,
        cfg,
        &doc.source,
    );
    let x0 = x_base + pad;
    let wrap_width = (avail - 2.0 * pad).max(40.0);
    let size = code_face(doc.plain_file, cfg).1 * cfg.zoom;
    let mut scratch = LayoutDoc::default();
    let mut new_h: DocY = 0.0;
    let mut new_tall: Vec<(u32, u32, f32)> = Vec::new();
    let mut whole = true;
    for line in new_units.clone() {
        let unit = unit_text(&lay.table, position, line, lines, highlights, &doc.source);
        whole &= unit.piece.is_none() && !unit.text.is_empty();
        let advance = if unit.text.is_empty() {
            line_height
        } else {
            scratch.runs.clear();
            scratch.code_lines.clear();
            shape_code_line_step(
                fonts,
                theme,
                cfg,
                unit.text,
                &unit.segments,
                block,
                unit.line,
                line,
                unit.piece,
                x0,
                size,
                line_height,
                wrap_width,
                doc.plain_file,
                &mut scratch,
            )
        };
        if advance != line_height {
            new_tall.push((position as u32, line as u32, advance));
        }
        new_h += DocY::from(advance);
    }
    let dy = new_h - old_h;
    let line_delta = new_units.len() as isize - old_units.len() as isize;

    // The tall exceptions: the touched range's entries swap for the
    // measured ones, the position's later lines re-index.
    let tall = &mut lay.table.tall;
    let p = position as u32;
    let lo =
        tall.partition_point(|&(tp, tl, _)| tp < p || (tp == p && (tl as usize) < old_units.start));
    let hi =
        tall.partition_point(|&(tp, tl, _)| tp < p || (tp == p && (tl as usize) < old_units.end));

    // The same lines, each whole, with text, and of the height it had:
    // the table already says where each row stands, and no row moves.
    // The lines take their new text where they stand, through the
    // recolor's splice of the runs, and the window keeps every other
    // line. Each line must have its record in the window: an empty
    // line has none, nor has a line outside the window, and a record
    // of a line that became empty is one a fill would not make. Those
    // edits clear the window below.
    let same =
        whole && old_lines == new_lines && old_units == new_units && tall[lo..hi] == new_tall[..];
    let first = lay
        .code_lines
        .partition_point(|c| (c.block, c.line) < (block, new_lines.start));
    let last = lay
        .code_lines
        .partition_point(|c| (c.block, c.line) < (block, new_lines.end));
    let held =
        last - first == new_lines.len() && lay.code_lines[first..last].iter().all(|c| !c.piece);
    if same && held {
        recolor_batch(
            lay,
            doc,
            theme,
            fonts,
            cfg,
            &[(block, new_lines.clone())],
            None,
        );
        for record in &mut lay.code_lines[first..last] {
            record.bytes = 0..lines.line_len(record.line);
        }
        return KeySplice::InPlace;
    }
    let tall = &mut lay.table.tall;
    let pos_end = tall.partition_point(|&(tp, _, _)| tp <= p);
    for t in &mut tall[hi..pos_end] {
        t.1 = t.1.wrapping_add_signed(line_delta as i32);
    }
    let added = new_tall.len();
    tall.splice(lo..hi, new_tall);
    lay.table
        .tall_extra
        .splice(lo..hi, std::iter::repeat_n(0.0, added));
    lay.table.resum_tall(lo);
    debug_assert!(lay.table.tall_sums_hold());

    // The heights follow arithmetically: this entry grows, everything
    // recorded below it slides.
    lay.table.entries[position].height += dy;
    for entry in &mut lay.table.entries[position + 1..] {
        entry.y += dy;
        entry.content_y += dy;
        if !entry.deco_top.is_nan() {
            entry.deco_top += dy;
        }
    }
    if let Some((rule_pos, y)) = &mut lay.table.notes_rule {
        if *rule_pos > position {
            *y += dy;
        }
    }
    lay.height += dy;
    lay.window_clear(position);
    KeySplice::Cleared
}

/// Recolors the laid-out lines `lines` of code block `block`: the
/// one-patch batch.
#[allow(clippy::too_many_arguments)]
pub fn recolor_code_lines(
    lay: &mut LayoutDoc,
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    block: usize,
    lines: Range<usize>,
) -> Option<(usize, usize, isize)> {
    recolor_batch(lay, doc, theme, fonts, cfg, &[(block, lines)], None)
}

/// Shapes one unit of a code block into the scratch from zero, record
/// included: what `place_code_line` and a pool worker share. `text` is
/// a line, or the piece of a line longer than `LONG_LINE` that starts
/// `piece` bytes into it; its styled ranges count from its first byte,
/// and its runs keep their byte offsets into the whole line, so
/// selection, copy, search and the editor see one line.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shape_code_line_step(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    text: &str,
    segments: &[(Range<usize>, SyntaxRole)],
    block_index: usize,
    line_index: usize,
    unit: usize,
    piece: Option<usize>,
    x0: f32,
    size: f32,
    line_height: f32,
    wrap_width: f32,
    prose: bool,
    scratch: &mut LayoutDoc,
) -> f32 {
    let (base, piece) = (piece.unwrap_or(0), piece.is_some());
    let whole = [(0..text.len(), SyntaxRole::Plain)];
    let segments: &[(Range<usize>, SyntaxRole)] = if segments.is_empty() {
        &whole
    } else {
        segments
    };
    let (height, rows) = shape_code_chunk(
        fonts,
        theme,
        cfg,
        text,
        base,
        line_index,
        segments,
        block_index,
        x0,
        0.0,
        size,
        line_height,
        wrap_width,
        prose,
        scratch,
    );
    scratch.code_lines.push(CodeLine {
        block: block_index,
        line: line_index,
        bytes: base..base + text.len(),
        unit,
        piece,
        runs: 0..scratch.runs.len(),
        x0,
        y0: 0.0,
        size,
        line_height,
        wrap_width,
        rows,
    });
    height.max(line_height)
}

/// Cuts a long line into pieces of at most `LONG_LINE` bytes, each
/// ending on a character boundary and, when one sits in the last few
/// hundred bytes, after a space, so the cut reads as a wrap. Each piece
/// is shaped in its own buffer, so the cost stays linear in the line's
/// length. A line within the threshold is one piece.
fn long_line_chunks(line: &str) -> Vec<Range<usize>> {
    let mut chunks = Vec::new();
    let mut start = 0;
    while line.len() - start > LONG_LINE {
        let end = piece_end(line, start + LONG_LINE);
        chunks.push(start..end);
        start = end;
    }
    chunks.push(start..line.len());
    chunks
}

/// How far back from where a piece may end a space is looked for.
const LOOK_BACK: usize = 256;

/// A stretch of a long line shorter than this is cut with the piece
/// beside it.
const SHORT_STRETCH: usize = LONG_LINE / 4;

/// Where a piece that may reach byte `target` of `line` ends: after the
/// last space of the `LOOK_BACK` bytes before it, else at `target`,
/// moved back to a character boundary.
fn piece_end(line: &str, target: usize) -> usize {
    let floor = target - LOOK_BACK;
    let mut end = match line.as_bytes()[floor..target]
        .iter()
        .rposition(|&b| b == b' ')
    {
        Some(space) => floor + space + 1,
        None => target,
    };
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// Where the pieces of the bytes `stretch` of a long line end, the
/// pieces an edit touched cut again: one piece when the stretch is
/// within `LONG_LINE`, else equal parts, each ended by `piece_end`.
/// The parts aim under `LONG_LINE` by what `piece_end` can move an end
/// back, so no piece passes it.
fn cut_stretch(line: &str, stretch: Range<usize>) -> Vec<u32> {
    let len = stretch.len();
    if len == 0 {
        return Vec::new();
    }
    let parts = if len <= LONG_LINE {
        1
    } else {
        len.div_ceil(LONG_LINE - LOOK_BACK - 4)
    };
    let mut ends: Vec<u32> = (1..parts)
        .map(|k| piece_end(line, stretch.start + len * k / parts) as u32)
        .collect();
    ends.push(stretch.end as u32);
    ends
}

/// The styled ranges overlapping `chunk`, clipped to it and rebased to
/// its start. The ranges arrive sorted and disjoint, as the
/// highlighter emits them.
fn segments_within(
    segments: &[(Range<usize>, SyntaxRole)],
    chunk: &Range<usize>,
) -> Vec<(Range<usize>, SyntaxRole)> {
    let first = segments.partition_point(|(range, _)| range.end <= chunk.start);
    segments[first..]
        .iter()
        .take_while(|(range, _)| range.start < chunk.end)
        .map(|(range, role)| {
            let lo = range.start.max(chunk.start) - chunk.start;
            let hi = range.end.min(chunk.end) - chunk.start;
            (lo..hi, *role)
        })
        .collect()
}

/// Shapes one chunk of a code line, `text` starting `base` bytes into
/// the line, its styled ranges relative to `text`; the runs' model
/// references count from the line's start. Answers the chunk's height
/// and, when it wraps, its rows.
#[allow(clippy::too_many_arguments)]
fn shape_code_chunk(
    fonts: &mut FontStore,
    theme: &Theme,
    cfg: &ViewConfig,
    text: &str,
    base: usize,
    line_index: usize,
    segments: &[(Range<usize>, SyntaxRole)],
    block_index: usize,
    x0: f32,
    y0: DocY,
    size: f32,
    line_height: f32,
    wrap_width: f32,
    prose: bool,
    out: &mut LayoutDoc,
) -> (f32, Vec<CodeRow>) {
    let face = code_face(prose, cfg).0;
    let bold_weight = fonts.weight_for(face, Weight::BOLD);
    let mut buffer = Buffer::new(&mut fonts.font_system, Metrics::new(size, line_height));
    buffer.set_size(&mut fonts.font_system, Some(wrap_width), None);
    let shaped_text = crate::style::fonts::shapable(text);
    let text = &*shaped_text;
    let rich: Vec<(&str, Attrs)> = segments
        .iter()
        .enumerate()
        .map(|(index, (range, role))| {
            let mut attrs = Attrs::new().family(Family::Name(face)).metadata(index);
            // Only a markdown source asks for a face: a monospace bold
            // and italic keep the regular advance, so the grid holds.
            let (bold, italic) = crate::style::highlight::role_face(*role);
            if bold {
                attrs = attrs.weight(bold_weight);
            }
            if italic {
                attrs = attrs.style(Style::Italic);
            }
            (&text[range.clone()], attrs)
        })
        .collect();
    let default_attrs = Attrs::new().family(Family::Name(face));
    buffer.set_rich_text(
        &mut fonts.font_system,
        rich,
        &default_attrs,
        Shaping::Advanced,
        None,
    );
    buffer.shape_until_scroll(&mut fonts.font_system, false);
    let mut height = 0.0_f32;
    let mut rows: Vec<CodeRow> = Vec::new();
    let mut work = LineWork::default();
    for run in buffer.layout_runs() {
        height = height.max(run.line_top + line_height);
        let line_text = buffer.lines[run.line_i].text();
        let held = run
            .glyphs
            .iter()
            .fold(None, |held: Option<Range<usize>>, glyph| {
                Some(match held {
                    Some(held) => held.start.min(glyph.start)..held.end.max(glyph.end),
                    None => glyph.start..glyph.end,
                })
            });
        let before = rows.last().map_or(base as u32, |row| row.bytes.end);
        rows.push(CodeRow {
            top: run.line_top,
            bytes: match held {
                Some(held) => (base + held.start) as u32..(base + held.end) as u32,
                None => before..before,
            },
        });
        let glyphs = trim_trailing_spaces(run.glyphs, line_text);
        for group in line_runs(&mut work, glyphs, line_text, run.rtl, false, &[]) {
            let segment_index = group.meta;
            let (start_byte, end_byte) = (group.bytes.start, group.bytes.end);
            let role = segments[segment_index].1;
            // The rich pieces cover the chunk contiguously, so an offset
            // into their concatenation is an offset into the chunk.
            let family = out.family_id(face);
            // The face the run was shaped with has to travel with it:
            // paint rasterizes from these fields, not from the buffer.
            let (bold, slanted) = crate::style::highlight::role_face(role);
            out.runs.push(TextRun {
                text: TextRef::Model {
                    start: (base + start_byte) as u32,
                    len: (end_byte - start_byte) as u32,
                },
                x: x0 + group.x,
                y: y0 + DocY::from(run.line_top),
                baseline: y0 + DocY::from(run.line_y),
                width: group.width,
                size,
                rise: 0.0,
                line_height: cfg.measures.row(size),
                family,
                weight: if bold {
                    bold_weight.0
                } else {
                    Weight::NORMAL.0
                },
                italic: slanted,
                color: if prose {
                    theme.text.body
                } else {
                    role_color(theme, role)
                },
                block: block_index,
                span: line_index,
                reading: group.reading,
                line_rtl: run.rtl,
                before: 0,
                after: 0,
            });
        }
    }
    if rows.len() < 2 {
        rows.clear();
    }
    (height, rows)
}

/// The height the shaper gives a code line drawn in one plain range of
/// `face`, for the tests of the count.
#[cfg(test)]
pub(crate) fn shaped_code_line_height(
    fonts: &mut FontStore,
    face: &str,
    line: &str,
    size: f32,
    line_height: f32,
    wrap_width: f32,
) -> f32 {
    let mut scratch = LayoutDoc::default();
    let cfg = ViewConfig {
        code_family: face.to_string(),
        ..ViewConfig::default()
    };
    shape_code_line_step(
        fonts,
        &Theme::default_dark(),
        &cfg,
        line,
        &[],
        0,
        0,
        0,
        None,
        0.0,
        size,
        line_height,
        wrap_width,
        false,
        &mut scratch,
    )
}

pub(crate) fn role_color(theme: &Theme, role: SyntaxRole) -> Rgba {
    let s = &theme.syntax;
    match role {
        SyntaxRole::Keyword => s.keyword,
        SyntaxRole::String => s.string,
        SyntaxRole::Number => s.number,
        SyntaxRole::Function => s.function,
        SyntaxRole::Type => s.type_,
        SyntaxRole::Comment => s.comment,
        SyntaxRole::Operator => s.operator,
        SyntaxRole::Variable => s.variable,
        SyntaxRole::Punctuation => s.punctuation,
        SyntaxRole::Plain => theme.surface.foreground,
        // A diff is read by its green and red. The themes name no such
        // colors among the code ones, but every theme has a green, a
        // red and a blue chosen to read as text on the page: the tip,
        // the caution and the note alerts' own.
        SyntaxRole::Added => theme.alerts.tip,
        SyntaxRole::Removed => theme.alerts.caution,
        SyntaxRole::Range => theme.alerts.note,
        // A markdown source is drawn in the colors its own rendering
        // uses, so the file on screen and the page it becomes agree.
        // The rule's dashes and the quote's `>` are the exception: their
        // rendering is a line in a color chosen for a line, too faint
        // for text, so they take the punctuation color instead.
        SyntaxRole::Heading(level) => {
            let h = &theme.headings;
            match level {
                1 => h.h1,
                2 => h.h2,
                3 => h.h3,
                4 => h.h4,
                5 => h.h5,
                _ => h.h6,
            }
        }
        SyntaxRole::Bold => theme.text.bold,
        SyntaxRole::Italic => theme.text.italic,
        SyntaxRole::InlineCode => theme.text.inline_code,
        SyntaxRole::Link => theme.text.link,
        SyntaxRole::Quote | SyntaxRole::Rule => theme.syntax.punctuation,
    }
}

/// One run of a visual line: the segment its glyphs answer to, their
/// byte span inside the line, its box on the line, and how a reader
/// shapes its text.
pub(super) struct GlyphGroup {
    pub(super) meta: usize,
    pub(super) bytes: std::ops::Range<usize>,
    pub(super) x: f32,
    pub(super) width: f32,
    pub(super) reading: Reading,
    /// The bytes of the run's word before and after its own, in the
    /// runs beside it (`join_runs`). Zero as `line_runs` makes it.
    pub(super) before: u8,
    pub(super) after: u8,
}

/// A run of a line before it has a place: its glyphs, a range of the
/// line's glyphs in the order of the text, its level, and whether a
/// byte is missing between the run before it and this one.
struct Cut {
    meta: usize,
    glyphs: Range<usize>,
    bytes: Range<usize>,
    level: unicode_bidi::Level,
    reading: Reading,
    after_gap: bool,
}

/// The runs of one visual line, the one walk both the prose and the
/// code paths consume. The page orders a line itself, by the Unicode
/// rule, from the level the shaper resolved for each glyph: the
/// shaper's own order sets a mark at the wrong side of a right-to-left
/// word where the style changes inside the word.
///
/// The glyphs are taken in the order of the text. A run ends where the
/// segment changes, and where the level does: a run has the one
/// direction its line gave it, and a reader shapes its text in that
/// direction, which a text with no letter cannot say alone. It ends
/// where a byte is missing too, a space the shaper left out of the
/// line, so that its byte span holds its glyphs and nothing else. The
/// shaper leaves a space out where it meant to end a row and went on,
/// and only a space that opens a part of another level than the text
/// before it. Between two runs of one level, numbers or left-to-right
/// words inside right-to-left text, that space was of the level under
/// theirs, and it still counts in the order: without it the rule
/// would join the two runs it separates. The row of a word wider than
/// the line can lack letters too, which count for nothing.
/// With `cut_spaces`, a run also ends after each space run, since a
/// justified line must hold no stretched space inside a run's text: a
/// reader shapes a run at its natural widths, the word at the start of
/// the run's box and the stretched space after it. A run ends after
/// each tab for the same reason: a reader counts the tab stops from
/// the start of the text it shapes, where the line counted them from
/// the start of its paragraph, so a tab has its width in the run's box
/// alone and no text follows it in its run.
///
/// A span marked in `as_written` (inline code) stays one run across
/// its changes of level and is read alone, so that a reader draws its
/// text as written whatever the line's direction. No rule of Unicode
/// places a span drawn so: it is ordered at the level of its first
/// letter, the direction it is drawn in. The caller leaves the mark
/// off a span that the space cut splits.
///
/// The runs are ordered by rule L2 (`visual_order`) and set side by
/// side from the start edge of the paragraph, the left one or, with
/// `rtl`, the right one, each as wide as its glyphs are in the line.
/// They come in that order, each a neighbor on the screen of the one
/// before. The walk adds the widths a glyph at a time from the place
/// of the line's first glyph, which the shaper laid at the start edge,
/// as the shaper does, so that a line the shaper ordered by the rule
/// keeps its own figures.
///
/// The lists are the caller's (`LineWork`), kept from a line to the
/// next: the layout walks each line of a page, and a line allocates
/// nothing once they have grown.
pub(super) fn line_runs<'w>(
    work: &'w mut LineWork,
    glyphs: &[cosmic_text::LayoutGlyph],
    line_text: &str,
    rtl: bool,
    cut_spaces: bool,
    as_written: &[bool],
) -> &'w [GlyphGroup] {
    let LineWork {
        order,
        cuts,
        levels,
        run_of,
        runs,
        seats,
        ..
    } = work;
    order.clear();
    cuts.clear();
    runs.clear();
    seats.clear();
    // The glyphs of a line of one direction are in the order of the
    // text already. The sort is stable: the glyphs of one cluster keep
    // the order the shaper gave them.
    let in_order = glyphs.windows(2).all(|pair| pair[0].start <= pair[1].start);
    if !in_order {
        order.extend(0..glyphs.len());
        order.sort_by_key(|&at| glyphs[at].start);
    }
    let glyph = |order: &[usize], at: usize| &glyphs[if in_order { at } else { order[at] }];
    // The shaper lays a line from the start edge of its paragraph: its
    // first glyph is at that edge.
    let Some(edge) = glyphs.first() else {
        return runs;
    };

    let mut from = 0;
    while from < glyphs.len() {
        let first = glyph(order, from);
        let meta = first.metadata;
        let whole = as_written.get(meta).copied().unwrap_or(false);
        let mut bytes = first.start..first.end;
        let mut to = from + 1;
        while to < glyphs.len() {
            let (last, next) = (glyph(order, to - 1), glyph(order, to));
            if next.metadata != meta
                || next.start > bytes.end
                || line_text.as_bytes()[last.start] == b'\t'
                || (!whole && next.level != last.level)
                || (cut_spaces
                    && glyph_is_space(line_text, last)
                    && !glyph_is_space(line_text, next))
            {
                break;
            }
            bytes.end = bytes.end.max(next.end);
            to += 1;
        }
        let (level, reading) = if whole {
            let letter = line_text[bytes.clone()]
                .char_indices()
                .find(|(_, c)| crate::style::fonts::strong_rtl(*c).is_some())
                .map(|(at, _)| bytes.start + at);
            let of_letter = (from..to)
                .map(|at| glyph(order, at))
                .find(|gl| letter.is_some_and(|at| gl.start <= at && at < gl.end));
            (of_letter.unwrap_or(first).level, Reading::Alone)
        } else {
            (first.level, Reading::of_line(first.level.is_rtl()))
        };
        let after_gap = cuts
            .last()
            .is_some_and(|before| bytes.start > before.bytes.end);
        cuts.push(Cut {
            meta,
            glyphs: from..to,
            bytes,
            level,
            reading,
            after_gap,
        });
        from = to;
    }

    seats.resize(cuts.len(), 0);
    let mut cursor = if rtl { edge.x + edge.w } else { edge.x };
    let mut started = false;
    let mut place = |at: usize| {
        let cut = &cuts[at];
        seats[at] = runs.len();
        // Inside a run the widths are added in the shaper's order.
        if !in_order {
            order[cut.glyphs.clone()].sort_unstable();
        }
        let (mut left, mut right) = (f32::MAX, f32::MIN);
        for at in cut.glyphs.clone() {
            let glyph = glyph(order, at);
            let place = if rtl {
                // The shaper's place for the glyph at the right edge is
                // exact: the edge less its width, counted back from the
                // glyph's own right end, can differ in its last place.
                if !started && std::ptr::eq(glyph, edge) {
                    cursor = glyph.x;
                } else {
                    cursor -= glyph.w;
                }
                cursor
            } else {
                let place = cursor;
                cursor += glyph.w;
                place
            };
            started = true;
            left = left.min(place);
            right = right.max(place + glyph.w);
        }
        runs.push(GlyphGroup {
            meta: cut.meta,
            bytes: cut.bytes.clone(),
            x: left,
            width: right - left,
            reading: cut.reading,
            before: 0,
            after: 0,
        });
    };

    // A space left out counts between two runs of one level. Right-to-
    // left text is of level 1, and what reads left to right inside it
    // of level 2: no space is of a level under a run of level 1.
    let counts = |at: usize| {
        let (before, cut) = (&cuts[at - 1], &cuts[at]);
        before.level == cut.level
            && cut.level.number() >= 2
            && line_text[before.bytes.end..cut.bytes.start]
                .trim()
                .is_empty()
    };
    let level = cuts[0].level;
    let one_level =
        (0..cuts.len()).all(|at| cuts[at].level == level && !(cuts[at].after_gap && counts(at)));
    if one_level {
        // The common line: its runs follow the text, from the start
        // edge when they read as their paragraph does.
        if level.is_rtl() == rtl {
            (0..cuts.len()).for_each(&mut place);
        } else {
            (0..cuts.len()).rev().for_each(&mut place);
        }
    } else {
        // The levels in the order of the text, and the run of each:
        // none for a space left out, which is of the level under the
        // two runs it separates.
        levels.clear();
        run_of.clear();
        for (at, cut) in cuts.iter().enumerate() {
            if cut.after_gap && counts(at) {
                let mut under = cut.level;
                if under.lower(1).is_ok() {
                    levels.push(under);
                    run_of.push(None);
                }
            }
            levels.push(cut.level);
            run_of.push(Some(at));
        }
        let visual = visual_order(levels);
        let from_left = visual.iter().filter_map(|&at| run_of[at]);
        if rtl {
            from_left.rev().for_each(&mut place);
        } else {
            from_left.for_each(&mut place);
        }
    }
    runs
}

/// The working lists of `line_runs`.
#[derive(Default)]
pub(super) struct LineWork {
    /// The glyphs in the order of the text, for a line that has them
    /// in another.
    order: Vec<usize>,
    cuts: Vec<Cut>,
    levels: Vec<unicode_bidi::Level>,
    run_of: Vec<Option<usize>>,
    runs: Vec<GlyphGroup>,
    /// Where the run of each cut is in `runs`.
    seats: Vec<usize>,
    /// The word that goes across the start of each cut, for the cuts
    /// joined to the one before (`join_runs`).
    words: Vec<Option<Range<usize>>>,
}

/// Gives each run of the line that `line_runs` just cut the bytes of
/// its word that are in the runs beside it, and answers the runs.
///
/// The shaper shapes the letters of a word together where the face
/// does not change, whatever their spans: an Arabic prefix before a
/// link joins the link's first letter, and a reader that shapes the
/// prefix alone draws its form alone, wider than its box. With the
/// counts a reader shapes a run with these letters (`LayoutDoc::
/// run_word`) and has the glyphs of the line.
///
/// Two runs are joined when their bytes touch, they are of two segments
/// and of one level, the line gave each its direction, and `word`
/// answers the word that goes across the place where they touch.
/// `word` takes the two segments and that place, a byte of the line. It
/// answers None for two faces, since the shaper shapes each face alone,
/// where a word starts, and for a word with a cut glyph. The letters a
/// run gets are those of that word, in the runs joined one to the next,
/// 255 bytes at most on each side.
fn join_runs<'w>(
    work: &'w mut LineWork,
    line_text: &str,
    mut word: impl FnMut(usize, usize, usize) -> Option<Range<usize>>,
) -> &'w [GlyphGroup] {
    let LineWork {
        cuts,
        runs,
        seats,
        words,
        ..
    } = work;
    words.clear();
    words.resize(cuts.len(), None);
    let mut joined = false;
    for at in 1..cuts.len() {
        let (before, cut) = (&cuts[at - 1], &cuts[at]);
        if before.bytes.end == cut.bytes.start
            && before.meta != cut.meta
            && before.level == cut.level
            && before.reading != Reading::Alone
            && cut.reading != Reading::Alone
        {
            words[at] = word(before.meta, cut.meta, cut.bytes.start);
            joined |= words[at].is_some();
        }
    }
    if !joined {
        return runs;
    }
    for at in 1..cuts.len() {
        let Some(word) = &words[at] else {
            continue;
        };
        let edge = cuts[at].bytes.start;
        let mut first = at - 1;
        while first > 0 && words[first].is_some() && cuts[first].bytes.start > word.start {
            first -= 1;
        }
        let mut last = at;
        while last + 1 < cuts.len() && words[last + 1].is_some() && cuts[last].bytes.end < word.end
        {
            last += 1;
        }
        let from = word.start.max(cuts[first].bytes.start);
        let to = word.end.min(cuts[last].bytes.end);
        let mut before = (edge - from).min(usize::from(u8::MAX));
        while !line_text.is_char_boundary(edge - before) {
            before -= 1;
        }
        let mut after = (to - edge).min(usize::from(u8::MAX));
        while !line_text.is_char_boundary(edge + after) {
            after -= 1;
        }
        runs[seats[at]].before = before as u8;
        runs[seats[at - 1]].after = after as u8;
    }
    runs
}

/// The order of the parts of a line on the screen, from the left: the
/// index of each part, given the level of each in the order of the
/// text. Rule L2 of the Unicode bidirectional algorithm.
pub(super) fn visual_order(levels: &[unicode_bidi::Level]) -> Vec<usize> {
    unicode_bidi::BidiInfo::reorder_visual(levels)
}

/// Whether a glyph draws only a space, the plain one or a space
/// separator: the characters a justified line can widen. A thin, a
/// hair, an em and an ideographic space are places where a line can
/// break, and cosmic-text stretches each of them.
fn glyph_is_space(line_text: &str, glyph: &cosmic_text::LayoutGlyph) -> bool {
    let mut chars = line_text[glyph.start..glyph.end].chars();
    matches!((chars.next(), chars.next()), (Some(c), None) if is_space(c))
}

/// The plain space or a space separator.
fn is_space(c: char) -> bool {
    c == ' ' || space_separator(c)
}

/// The glyphs of a line, each glyph of several pieces cut at the
/// pieces' boundaries. The shaper makes one glyph of letters of two
/// spans: a ligature where the face does not change (a link, an
/// underline, a strike), a letter and its mark across any two. It gives
/// the whole glyph to the span of its first letter, and a run would
/// count bytes past the text of its span. Each piece gets a part with
/// its own bytes. The glyph's width is shared evenly per letter, a mark
/// taking none, mirrored for a glyph read right to left, as a caret
/// inside a ligature is placed (`selection::boundary_x`). A reader
/// shapes each run alone, so the letters of each span are drawn in its
/// own style, and no ligature joins them.
///
/// `pieces` has the end of each piece in the buffer's text and its
/// index in the spans, in the order of the text, and `line_start` is
/// where the line starts in that text. The parts come as the line's
/// glyphs do, from the start edge of the paragraph. `cut_at` gets the
/// bytes of the line where a glyph was cut: the runs on the two sides
/// of one are read apart (`join_runs`).
fn spans_apart<'a>(
    scratch: &'a mut Vec<cosmic_text::LayoutGlyph>,
    cut_at: &mut Vec<usize>,
    glyphs: &'a [cosmic_text::LayoutGlyph],
    line_text: &str,
    line_start: usize,
    pieces: &[(usize, usize)],
    rtl: bool,
) -> &'a [cosmic_text::LayoutGlyph] {
    cut_at.clear();
    // The piece a glyph starts in, when the glyph ends past it. A glyph
    // of one character is of one piece, and most glyphs are of one byte.
    let first_piece = |glyph: &cosmic_text::LayoutGlyph| {
        let bytes = glyph.end - glyph.start;
        if bytes <= 1 || bytes <= utf8_len(line_text.as_bytes()[glyph.start]) {
            return None;
        }
        let at = pieces.partition_point(|&(end, _)| end <= line_start + glyph.start);
        pieces
            .get(at)
            .is_some_and(|&(end, _)| end < line_start + glyph.end)
            .then_some(at)
    };
    if pieces.is_empty() || !glyphs.iter().any(|glyph| first_piece(glyph).is_some()) {
        return glyphs;
    }
    let letters = |bytes: std::ops::Range<usize>| {
        line_text[bytes]
            .chars()
            .filter(|c| {
                !matches!(
                    unicode_bidi::bidi_class(*c),
                    unicode_bidi::BidiClass::NSM | unicode_bidi::BidiClass::BN
                )
            })
            .count()
    };
    scratch.clear();
    for glyph in glyphs {
        let Some(first) = first_piece(glyph) else {
            scratch.push(glyph.clone());
            continue;
        };
        // A glyph of marks alone gives its width to its first part.
        let total = letters(glyph.start..glyph.end);
        let glyph_rtl = glyph.level.is_rtl();
        let from = scratch.len();
        let (mut start, mut before) = (glyph.start, 0);
        for &(end, meta) in &pieces[first..] {
            let stop = (end - line_start).min(glyph.end);
            if stop <= start {
                continue;
            }
            let count = if total == 0 {
                usize::from(start == glyph.start)
            } else {
                letters(start..stop)
            };
            let all = total.max(1) as f32;
            let after = all - (before + count) as f32;
            let mut part = glyph.clone();
            part.start = start;
            part.end = stop;
            part.metadata = meta;
            part.w = glyph.w * count as f32 / all;
            part.x = glyph.x + glyph.w * if glyph_rtl { after } else { before as f32 } / all;
            scratch.push(part);
            (start, before) = (stop, before + count);
            if stop == glyph.end {
                break;
            }
            cut_at.push(stop);
        }
        // The parts follow the text. On the line they follow it from the
        // glyph's own start edge, which is the paragraph's or not.
        if glyph_rtl != rtl {
            scratch[from..].reverse();
        }
    }
    scratch
}

/// The length of a UTF-8 character, from its first byte.
fn utf8_len(first: u8) -> usize {
    match first {
        0..=0x7f => 1,
        0x80..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

/// The glyphs of a row without the blanks that end its text, so that a
/// run is as wide as what it shows. The end of the list is not always
/// the end of the text: the shaper gives the styles of a right-to-left
/// word in the wrong order, and the last glyph can then be a blank from
/// inside the text, such as a no-break space between two styles. A
/// blank is dropped when the row has nothing but blanks after it.
fn trim_trailing_spaces<'a>(
    glyphs: &'a [cosmic_text::LayoutGlyph],
    line_text: &str,
) -> &'a [cosmic_text::LayoutGlyph] {
    let blank =
        |glyph: &cosmic_text::LayoutGlyph| line_text[glyph.start..glyph.end].trim().is_empty();
    // Most rows end with a letter: no other glyph is read.
    if !glyphs.last().is_some_and(blank) {
        return glyphs;
    }
    let letters = glyphs.iter().filter(|glyph| !blank(glyph));
    let text_end = letters.map(|glyph| glyph.end).max().unwrap_or(0);
    let last = glyphs.iter().rposition(|glyph| glyph.start < text_end);
    &glyphs[..last.map_or(0, |at| at + 1)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::images::MediaCache;
    use crate::doc::{load, markdown};
    use crate::style::fonts::FontStore;
    use crate::style::theme::Theme;
    use std::path::PathBuf;

    /// A side run has the letters of its word around its own in the
    /// side buffer, where a reader takes them. The buffer made again
    /// over its live texts keeps them.
    #[test]
    fn the_side_buffer_keeps_the_letters_around_a_run() {
        let doc = markdown::parse("");
        let mut lay = LayoutDoc::default();
        lay.side.push_str(&"x".repeat(70_000));
        let TextRef::Side { start, .. } = lay.side_ref("abcdef") else {
            panic!("a side reference");
        };
        lay.runs.push(TextRun {
            text: TextRef::Side {
                start: start + 2,
                len: 2,
            },
            x: 0.0,
            y: 0.0,
            baseline: 0.0,
            width: 0.0,
            size: 16.0,
            rise: 0.0,
            line_height: 20.0,
            family: 0,
            weight: 400,
            italic: false,
            color: Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            },
            block: 0,
            span: usize::MAX,
            reading: Reading::LeftToRight,
            line_rtl: false,
            before: 2,
            after: 2,
        });
        let word = |lay: &LayoutDoc| {
            let (text, own) = lay.run_word(&doc, &lay.runs[0]);
            (
                text.into_owned(),
                own,
                lay.run_text(&doc, &lay.runs[0]).to_string(),
            )
        };
        let want = ("abcdef".to_string(), 2..4, "cd".to_string());
        assert_eq!(word(&lay), want);
        lay.compact_side();
        assert_eq!(lay.side, "abcdef", "the buffer holds its live text alone");
        assert_eq!(word(&lay), want);
    }

    /// The first number for which `model_span` does not answer the
    /// span that a walk of the table's cells finds, the header's then
    /// the rows', from the first one. A table is given as the count of
    /// the spans of each cell. The numbers go past the last span, up
    /// to the largest one.
    fn first_span_off_the_walk(header: &[usize], rows: &[Vec<usize>]) -> Option<usize> {
        let mut named = 0;
        let mut cell = |count: &usize| -> Vec<Span> {
            (0..*count)
                .map(|_| {
                    named += 1;
                    Span::plain(named.to_string())
                })
                .collect()
        };
        let header: Vec<Vec<Span>> = header.iter().map(&mut cell).collect();
        let rows: Vec<Vec<Vec<Span>>> = rows
            .iter()
            .map(|row| row.iter().map(&mut cell).collect())
            .collect();
        let doc = Document {
            blocks: vec![Block::plain(BlockKind::Table {
                header,
                rows: crate::doc::model::TableRows::new(rows),
                aligns: Vec::new(),
            })],
            ..Document::default()
        };
        let BlockKind::Table { header, rows, .. } = &doc.blocks[0].kind else {
            unreachable!()
        };
        let walk = |span: usize| {
            header
                .iter()
                .flatten()
                .chain(rows.iter().flatten().flatten())
                .nth(span)
        };
        (0..named + 3)
            .chain([usize::MAX - 1, usize::MAX])
            .find(|&span| match (model_span(&doc, 0, span), walk(span)) {
                (Some(found), Some(walked)) => !std::ptr::eq(found, walked),
                (None, None) => false,
                _ => true,
            })
    }

    /// A span of a table is found by the start of its row. It is the
    /// span that a walk of the cells finds, for each number: in the
    /// header, in a row, where the two meet and past the last span. A
    /// row with no cell and a cell with no span take no number.
    #[test]
    fn a_span_of_a_table_is_the_span_of_a_walk() {
        use proptest::prelude::*;
        let shapes: [(&[usize], &[&[usize]]); 9] = [
            (&[], &[]),
            (&[1, 2], &[]),
            (&[], &[&[1, 1], &[2]]),
            (&[1, 1], &[&[1, 1], &[1, 1]]),
            (&[0, 0], &[&[0], &[1], &[0, 0]]),
            (&[2], &[&[], &[], &[3, 0, 1]]),
            (&[2], &[&[1, 0, 2], &[], &[], &[1]]),
            (&[1], &[&[2], &[0], &[]]),
            (&[0], &[&[], &[0]]),
        ];
        for (header, rows) in shapes {
            let rows: Vec<Vec<usize>> = rows.iter().map(|row| row.to_vec()).collect();
            assert_eq!(
                first_span_off_the_walk(header, &rows),
                None,
                "{header:?} {rows:?}"
            );
        }
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        proptest!(config, |(
            header in prop::collection::vec(0usize..4, 0..5),
            rows in prop::collection::vec(prop::collection::vec(0usize..4, 0..5), 0..40),
        )| {
            prop_assert_eq!(
                first_span_off_the_walk(&header, &rows),
                None,
                "{:?} {:?}",
                header,
                rows
            );
        });
    }

    /// A big page has an entry per block: the pad under a quote's panel
    /// is kept in the room the entry already had, and a page of 200,000
    /// blocks is not a megabyte and a half heavier for it.
    #[test]
    fn an_entry_of_the_block_table_is_56_bytes() {
        assert_eq!(std::mem::size_of::<BlockEntry>(), 56);
    }

    /// A code position of `lines` lines where every other line wrapped
    /// into a row more, as a playlist of long lines does.
    fn table_of_wrapped_lines(lines: u32) -> BlockTable {
        let mut table = BlockTable::default();
        table.push(
            0,
            BlockEntry {
                block: 0,
                y: 0.0,
                content_y: 12.5,
                height: 0.0,
                deco_top: DocY::NAN,
                tail: 0.0,
                line_height: 30.3,
                pad: 14.0,
                x0: 0.0,
                flags: ENTRY_CODE,
            },
        );
        for line in (0..lines).step_by(2) {
            let rows = 2 + (line / 2) % 3;
            table.push_tall(0, line, rows as f32 * 30.3);
        }
        table
    }

    /// The top of a line as the pass adds it up: the extra height of
    /// each wrapped line above, one by one from the first.
    fn top_by_walk(table: &BlockTable, line: usize) -> DocY {
        let entry = &table.entries[0];
        let mut extra: DocY = 0.0;
        for &(_, l, height) in table.tall_of(0) {
            if l as usize >= line {
                break;
            }
            extra += DocY::from(height) - DocY::from(entry.line_height);
        }
        code_line_y(
            entry.content_y + DocY::from(entry.pad),
            line,
            entry.line_height,
            extra,
        )
    }

    /// The table of a code file of plain lines whose rows are
    /// `line_height` tall, under the 44 px of the user's file at code
    /// size 17 (Task 418).
    fn table_of_plain_lines(line_height: f32) -> BlockTable {
        let mut table = BlockTable::default();
        table.push(
            0,
            BlockEntry {
                block: 0,
                y: 0.0,
                content_y: 44.0,
                height: 0.0,
                deco_top: DocY::NAN,
                tail: 0.0,
                line_height,
                pad: 0.0,
                x0: 0.0,
                flags: ENTRY_CODE,
            },
        );
        table
    }

    /// At code size 17 a row is 25.5 px. The lines are those of the
    /// user's report and the heights where an f32 starts to lose pixels.
    #[test]
    fn the_rows_far_down_a_huge_file_are_evenly_spaced() {
        let table = table_of_plain_lines(25.5);
        let first = table.unit_top(0, 0);
        for line in [3, 658_000, 1_300_000, 2_600_000, 3_626_165, 6_912_603] {
            let unit = line - 1;
            let top = table.unit_top(0, unit);
            let gap = top - table.unit_top(0, unit - 1);
            assert_eq!(gap.to_bits(), DocY::from(25.5_f32).to_bits(), "line {line}");
            let exact = first + unit as DocY * 25.5;
            assert_eq!(top.to_bits(), exact.to_bits(), "line {line}");
        }
    }

    /// At zoom 1.1 a row of code size 17 is 28.05 px, which binary
    /// cannot hold: each row far down is still the row's height.
    #[test]
    fn the_rows_far_down_keep_a_height_that_binary_cannot_hold() {
        let row = metrics::LINE_HEIGHT * 17.0 * 1.1;
        let table = table_of_plain_lines(row);
        for unit in [6_900_000, 6_900_001, 6_912_602] {
            let gap = table.unit_top(0, unit) - table.unit_top(0, unit - 1);
            assert_eq!(gap.to_bits(), DocY::from(row).to_bits(), "{unit}: {gap}");
        }
    }

    #[test]
    fn a_line_past_two_to_the_24_has_a_top_of_its_own() {
        let next = code_line_y(0.0, 16_777_217, 1.0, 0.0);
        assert_eq!(next - code_line_y(0.0, 16_777_216, 1.0, 0.0), 1.0);
        assert_eq!(code_line_y(0.0, 17_000_001, 25.5, 0.0), 433_500_025.5);
    }

    /// Ten lines that wrap to three rows, far down: the top of each line
    /// is the walk's, and adds the rows above it exactly.
    #[test]
    fn wrapped_lines_far_down_add_their_rows_exactly() {
        let mut table = table_of_plain_lines(25.5);
        for line in (6_900_000..6_900_040).step_by(4) {
            table.push_tall(0, line, 3.0 * 25.5);
        }
        for unit in 6_900_000..6_900_042 {
            assert_eq!(
                table.unit_top(0, unit).to_bits(),
                top_by_walk(&table, unit).to_bits(),
                "{unit}"
            );
        }
        let gap = table.unit_top(0, 6_900_005) - table.unit_top(0, 6_900_004);
        assert_eq!(gap, 3.0 * 25.5);
        assert_eq!(table.unit_top(0, 6_900_041), 175_951_599.5);
    }

    #[test]
    fn a_line_top_is_the_walk_of_the_wrapped_lines_to_the_bit() {
        let table = table_of_wrapped_lines(20_000);
        for line in (0..20_001)
            .step_by(7)
            .chain([0, 1, 2, 19_998, 19_999, 20_000])
        {
            assert_eq!(
                table.code_line_top(0, line).to_bits(),
                top_by_walk(&table, line).to_bits(),
                "line {line}"
            );
        }
        assert!(table.tall_sums_hold());
    }

    #[test]
    fn a_line_top_far_down_does_not_walk_the_wrapped_lines_above() {
        let lines = 1_400_000;
        let table = table_of_wrapped_lines(lines);
        let start = std::time::Instant::now();
        let mut sum: DocY = 0.0;
        for k in 0..2_000 {
            sum += table.code_line_top(0, lines as usize - 1 - k);
        }
        let spent = start.elapsed();
        assert!(sum > 0.0);
        // 2,000 lookups at the end of 700,000 wrapped lines: a walk is
        // seconds, a lookup microseconds.
        assert!(spent.as_millis() < 100, "2,000 tops took {spent:?}");
    }

    fn seg(text: &str, script: Script) -> (String, Script) {
        (text.to_string(), script)
    }

    /// The glyphs of a right-to-left line come in reading order, placed
    /// from the right: the width of a label is its whole line, not its
    /// last letter.
    #[test]
    fn a_right_to_left_label_measures_its_whole_width() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let word = side_text_width(&mut fonts, &cfg, "مقدمة", 16.0);
        let line = side_text_width(&mut fonts, &cfg, "مقدمة ابن خلدون", 16.0);
        assert!(
            line > 2.0 * word,
            "three words measure more than twice the first: {line} against {word}"
        );
        let mut out = LayoutDoc::default();
        let family = cfg.body_family.clone();
        let white = Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        let (runs, shaped) = shape_side_text(
            &mut fonts,
            &cfg,
            &family,
            "مقدمة ابن خلدون",
            16.0,
            white,
            &mut out,
        );
        assert_eq!(shaped, line, "the shaped runs give the same width");
        assert_eq!(runs[0].width, line);
    }

    /// A literal of a formula is measured before its runs are made: the
    /// two give one width, in each family and at a size with a fraction.
    #[test]
    fn the_width_measured_for_a_literal_is_the_width_of_its_runs() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let white = Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        for kind in [
            noad::font::LiteralKind::Source,
            noad::font::LiteralKind::Text,
        ] {
            for text in [
                "\\foobar",
                "测试 内容",
                "مقدمة ابن خلدون",
                "שלום, עולם",
                "if שלום then 12",
                "x\u{036F}",
            ] {
                let family = literal_family(&cfg, kind, text).to_string();
                for size in [22.0, 15.4, 7.7] {
                    let lines = side_text_lines(&mut fonts, &cfg, &family, text, size);
                    let measured = widest(&lines);
                    let mut out = LayoutDoc::default();
                    let (runs, shaped) =
                        shape_side_text(&mut fonts, &cfg, &family, text, size, white, &mut out);
                    assert_eq!(measured, shaped, "{text:?} in {family} at {size}");
                    assert_eq!(runs.len(), 1, "{text:?} is one run");
                    assert!(measured > 0.0);
                    // The runs made from the measure's lines are the
                    // runs of a shaping of their own.
                    let mut kept = LayoutDoc::default();
                    let (from_lines, _) =
                        side_text_runs(&lines, &cfg, &family, text, size, white, &mut kept);
                    assert_eq!(from_lines, runs, "{text:?} in {family} at {size}");
                }
            }
        }
    }

    /// Arabic and Hebrew in a formula are drawn in the faces the page
    /// gives these scripts, the word in the paragraph and the same word
    /// in the formula in one family. A text with both takes the face of
    /// the first, its Latin words with it. Any other text the math font
    /// lacks stays in the body family, and TeX shown as written in the
    /// code family.
    #[test]
    fn arabic_and_hebrew_in_a_formula_take_the_page_s_faces() {
        use crate::style::fonts::{ARABIC_FAMILY, BODY_FAMILY, CODE_FAMILY, HEBREW_FAMILY};
        let cases = [
            ("مقدمة $\\text{مقدمة}$", "مقدمة", 2, ARABIC_FAMILY),
            ("שלום $\\text{שלום}$", "שלום", 2, HEBREW_FAMILY),
            ("$$\\text{سنة 808 هـ}$$", "سنة 808 هـ", 1, ARABIC_FAMILY),
            (
                "$$\\text{if שלום then مرحبا}$$",
                "if שלום then مرحبا",
                1,
                HEBREW_FAMILY,
            ),
            ("$$x + م$$", "م", 1, ARABIC_FAMILY),
            ("$$\\text{测试}$$", "测试", 1, BODY_FAMILY),
            ("$$\\foobar$$", "\\foobar", 1, CODE_FAMILY),
        ];
        for (source, text, count, family) in cases {
            let doc = markdown::parse(source);
            let lay = lay_of(&doc);
            let runs: Vec<&TextRun> = lay
                .runs
                .iter()
                .filter(|r| lay.run_text(&doc, r).trim() == text)
                .collect();
            assert_eq!(runs.len(), count, "{source:?}");
            for run in runs {
                assert_eq!(lay.run_family(run), family, "{source:?}");
            }
        }
    }

    /// A paragraph separator inside a paragraph's text splits the
    /// shaped line into two bidi paragraphs, whose directions the text
    /// library asserts equal: the page shapes through `shapable`.
    #[test]
    fn a_paragraph_separator_in_the_text_lays_out() {
        let doc = markdown::parse("abc\u{2029}مق and on\n");
        let lay = lay_of(&doc);
        assert!(lay.height > 0.0);
    }

    /// A next line character (U+0085) is a paragraph separator too, and
    /// the shaper drops it between two of its lines, which puts every
    /// offset after it one byte off: the page shapes through
    /// `shapable`, so each run's text is still readable.
    #[test]
    fn a_next_line_character_in_the_text_lays_out() {
        let doc = markdown::parse("abc\u{85}مق and on\n");
        let lay = lay_of(&doc);
        assert!(lay.height > 0.0);
        for run in &lay.runs {
            assert!(!lay.run_text(&doc, run).is_empty());
        }
    }

    /// The label of an image shown without its picture is shaped like
    /// the text: a separator between two directions does not end the
    /// layout, and a control character measures as the space it is
    /// shown as, not as a glyph searched through every font.
    #[test]
    fn an_image_label_is_shaped_through_shapable() {
        for label in ["abc\u{2029}مق", "abc\u{85}مق"] {
            let doc = markdown::parse(format!("See ![{label}](nothing.png) here.\n"));
            let lay = lay_of(&doc);
            assert!(lay.height > 0.0);
        }
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let with_escape = side_text_width(&mut fonts, &cfg, "x\u{1b}y", 15.0);
        let with_space = side_text_width(&mut fonts, &cfg, "x y", 15.0);
        assert!(
            (with_escape - with_space).abs() < 0.01,
            "the escape measures as a space: {with_escape} against {with_space}"
        );
    }

    /// A pass with a retention bound that keeps every line, stepped
    /// until the long line 1 has its first piece and `more` pieces
    /// after it; then `between`, then the rest of the pass.
    fn stepped(
        doc: &Document,
        fonts: &mut FontStore,
        more: usize,
        between: impl FnOnce(&mut LayoutDoc, &mut LayoutPass, &mut FontStore),
    ) -> LayoutDoc {
        let (theme, cfg) = (Theme::default_dark(), ViewConfig::default());
        let mut media = MediaCache::offline(PathBuf::from("."));
        let (mut out, mut pass) = layout_begin(doc, &cfg, 800.0);
        pass.retain_around(0.0, 1.0e9);
        while !out.code_lines.last().is_some_and(|record| record.line == 1) {
            assert!(!layout_step(
                doc, &theme, fonts, &mut media, &cfg, &mut out, &mut pass
            ));
        }
        for _ in 0..more {
            layout_step(doc, &theme, fonts, &mut media, &cfg, &mut out, &mut pass);
        }
        assert!(
            out.code_lines.last().is_some_and(|record| record.line == 1) && !pass.is_complete(),
            "the line is partly placed"
        );
        between(&mut out, &mut pass, fonts);
        layout_more(
            doc, &theme, fonts, &mut media, &cfg, &mut out, &mut pass, None,
        );
        out
    }

    /// A file of `lines` short lines. In a `.rs` file the count answers
    /// each line but every `odd`th, which opens with a tab.
    fn lines_file(name: &str, lines: usize, odd: usize) -> Document {
        let text: String = (0..lines)
            .map(|i| {
                if odd > 0 && i % odd == odd - 1 {
                    format!("\tcall({i});\n")
                } else {
                    format!("let value_{i} = {i};\n")
                }
            })
            .collect();
        let dir = std::env::temp_dir().join("oryx-count-seed-unit");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, &text).unwrap();
        load::open(&path, None).unwrap().document
    }

    /// One slice of a pass, `ms` long. An expired slice (`ms` of zero)
    /// runs the seeding alone.
    fn slice(
        doc: &Document,
        fonts: &mut FontStore,
        lay: &mut LayoutDoc,
        pass: &mut LayoutPass,
        ms: u64,
    ) -> bool {
        let (theme, cfg) = (Theme::default_dark(), ViewConfig::default());
        let mut media = MediaCache::offline(PathBuf::from("."));
        let deadline = Instant::now() + Duration::from_millis(ms);
        layout_more(
            doc,
            &theme,
            fonts,
            &mut media,
            &cfg,
            lay,
            pass,
            Some(deadline),
        )
    }

    /// A pass with a pool of two workers and the window's retention,
    /// sliced until the count is on.
    fn counting_pass(
        doc: &Document,
        fonts: &mut FontStore,
    ) -> (
        LayoutDoc,
        LayoutPass,
        std::sync::Arc<crate::layout::pool::ShapePool>,
    ) {
        let pool = std::sync::Arc::new(crate::layout::pool::ShapePool::new(2, &fonts.seed()));
        let (mut lay, mut pass) = layout_begin(doc, &ViewConfig::default(), 800.0);
        pass.attach_pool(std::sync::Arc::clone(&pool));
        pass.retain_around(0.0, 600.0);
        while pass.counting.is_none() {
            assert!(
                !slice(doc, fonts, &mut lay, &mut pass, 2),
                "the pass ended before the count was on"
            );
        }
        (lay, pass, pool)
    }

    /// A long block in a code face with programming ligatures turns the
    /// count on, as one in the code face does.
    #[test]
    fn a_long_block_in_a_face_with_ligatures_is_counted() {
        use crate::layout::rows::{has_lilex, LILEX};
        let mut fonts = FontStore::new();
        if !has_lilex(&fonts) {
            return;
        }
        let doc = lines_file("joined.rs", 6000, 0);
        let (theme, cfg) = (
            Theme::default_dark(),
            ViewConfig {
                code_family: LILEX.to_string(),
                ..ViewConfig::default()
            },
        );
        let mut media = MediaCache::offline(PathBuf::from("."));
        let (mut lay, mut pass) = layout_begin(&doc, &cfg, 800.0);
        pass.retain_around(0.0, 600.0);
        while pass.counting.is_none() {
            let deadline = Instant::now() + Duration::from_millis(2);
            let done = layout_more(
                &doc,
                &theme,
                &mut fonts,
                &mut media,
                &cfg,
                &mut lay,
                &mut pass,
                Some(deadline),
            );
            assert!(!done, "the pass ended before the count was on");
        }
    }

    /// A pass with no count seeds a window of jobs ahead of the
    /// assembler, four per worker, and no more. A job a worker has in
    /// hand is in neither of the pool's lists, so the seed can be one
    /// unit further per worker.
    #[test]
    fn a_pass_with_no_count_seeds_a_window_of_units() {
        let doc = lines_file("plain.txt", 3000, 0);
        let mut fonts = FontStore::new();
        let pool = std::sync::Arc::new(crate::layout::pool::ShapePool::new(2, &fonts.seed()));
        let (mut lay, mut pass) = layout_begin(&doc, &ViewConfig::default(), 800.0);
        pass.attach_pool(std::sync::Arc::clone(&pool));
        pass.retain_around(0.0, 600.0);
        slice(&doc, &mut fonts, &mut lay, &mut pass, 0);
        assert_eq!(pass.counting, None);
        let window = 4 * pool.width();
        assert_eq!(pass.seed_position, 0);
        assert!(
            (window..=window + pool.width()).contains(&pass.seed_line),
            "the seed is at unit {}",
            pass.seed_line
        );
    }

    /// A wave of coloring puts the seed back at the assembler. Under the
    /// count no unit left may need a job, so the seed stops `SEED_AHEAD`
    /// units ahead and does not walk the rest of the file.
    #[test]
    fn a_reseed_under_the_count_stays_near_the_assembler() {
        let doc = lines_file("counted.rs", 150_000, 0);
        let mut fonts = FontStore::new();
        let (mut lay, mut pass, _pool) = counting_pass(&doc, &mut fonts);
        pass.invalidate_pool();
        slice(&doc, &mut fonts, &mut lay, &mut pass, 0);
        let open = pass.open.as_ref().expect("the assembler is in the block");
        assert_eq!(pass.seed_position, open.position, "the seed left the block");
        assert!(
            pass.seed_line <= open.unit + SEED_AHEAD,
            "the seed is at unit {}, the assembler at {}",
            pass.seed_line,
            open.unit
        );
    }

    /// The seeding runs before each step. A seed at its bound does not
    /// read the pool again for each unit the assembler places: it waits
    /// until the assembler is half the bound nearer.
    #[test]
    fn a_seed_at_its_bound_under_the_count_waits() {
        let doc = lines_file("waits.rs", 150_000, 0);
        let mut fonts = FontStore::new();
        let (mut lay, mut pass, _pool) = counting_pass(&doc, &mut fonts);
        pass.invalidate_pool();
        slice(&doc, &mut fonts, &mut lay, &mut pass, 0);
        let (seed, unit) = (pass.seed_line, pass.open.as_ref().unwrap().unit);
        assert_eq!(seed, unit + SEED_AHEAD);
        // Slices of a millisecond until the assembler has moved: a few
        // units in the debug build, a few thousand in a release one,
        // under half the bound in both.
        while pass.open.as_ref().unwrap().unit == unit {
            slice(&doc, &mut fonts, &mut lay, &mut pass, 1);
        }
        let now = pass.open.as_ref().unwrap().unit;
        assert!(now < unit + SEED_AHEAD / 2, "{unit} then {now}");
        assert_eq!(pass.seed_line, seed);
    }

    /// Under the count the assembler takes no result for a counted unit,
    /// so the pool stays full and the seed stops while the assembler
    /// goes on. The seed starts again at the assembler's place, not
    /// behind it.
    #[test]
    fn the_seed_under_the_count_starts_at_the_assembler() {
        let doc = lines_file("behind.rs", 150_000, 0);
        let mut fonts = FontStore::new();
        let (mut lay, mut pass, _pool) = counting_pass(&doc, &mut fonts);
        for _ in 0..5 {
            slice(&doc, &mut fonts, &mut lay, &mut pass, 2);
        }
        let unit = pass
            .open
            .as_ref()
            .expect("the assembler is in the block")
            .unit;
        assert!(
            pass.seed_position == 0 && pass.seed_line < unit,
            "the test needs the seed behind the assembler: {} and {unit}",
            pass.seed_line
        );
        pool_top_up(&doc, &mut lay, &mut pass);
        assert_eq!(pass.seed_position, 0, "the seed left the block");
        assert!(pass.seed_line >= unit, "{} and {unit}", pass.seed_line);
    }

    /// The pool changes when a unit is shaped, not what the pass places:
    /// a counted file longer than the seed's bound, with lines the count
    /// does not answer and the seed put back every few slices, stands
    /// where the same file laid out with no pool does.
    #[test]
    fn a_counted_file_seeded_under_waves_stands_where_the_serial_one_does() {
        let doc = lines_file("waves.rs", 70_000, 97);
        let mut fonts = FontStore::new();
        let (mut serial, mut pass) = layout_begin(&doc, &ViewConfig::default(), 800.0);
        pass.retain_around(0.0, 600.0);
        while !slice(&doc, &mut fonts, &mut serial, &mut pass, 50) {}
        let (mut lay, mut pass, _pool) = counting_pass(&doc, &mut fonts);
        let mut slices = 0;
        while !slice(&doc, &mut fonts, &mut lay, &mut pass, 10) {
            slices += 1;
            if slices % 4 == 0 {
                pass.invalidate_pool();
            }
        }
        assert_eq!(lay.height.to_bits(), serial.height.to_bits());
        assert_eq!(lay.runs.len(), serial.runs.len());
        assert_eq!(lay.code_lines.len(), serial.code_lines.len());
        for line in [0, 96, 97, 5000, 66_000, 69_999] {
            assert_eq!(
                lay.table.code_line_top(0, line).to_bits(),
                serial.table.code_line_top(0, line).to_bits(),
                "line {line}"
            );
        }
    }

    /// A batch that recolors two code blocks rebuilds the runs from the
    /// first to the second, and what is between them moves through. The
    /// window's mark of a paragraph between the two still ends at the
    /// paragraph's last run.
    #[test]
    fn a_recolor_of_two_code_blocks_keeps_the_mark_of_a_paragraph_between_them() {
        let mut doc = markdown::parse(
            "intro\n\n```rust\nfn a() {}\n```\n\nbetween the two\n\n```rust\nfn b() {}\n```\n\ntail\n",
        );
        let code: Vec<usize> = (0..doc.blocks.len())
            .filter(|&i| matches!(doc.blocks[i].kind, BlockKind::CodeBlock { .. }))
            .collect();
        assert_eq!(code.len(), 2);
        let (theme, cfg) = (Theme::default_dark(), ViewConfig::default());
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let (mut lay, mut pass) = layout_begin(&doc, &cfg, 800.0);
        pass.retain_around(0.0, 600.0);
        layout_more(
            &doc, &theme, &mut fonts, &mut media, &cfg, &mut lay, &mut pass, None,
        );
        // The mark of each position, and where the runs of each block
        // end: the two lists are the same in a layout that holds each
        // block of the page.
        let marks = |lay: &LayoutDoc| -> Vec<usize> {
            let window = lay.window.as_ref().expect("a windowed layout");
            window.marks.iter().map(|mark| mark.runs).collect()
        };
        let blocks = doc.blocks.len();
        let ends = |lay: &LayoutDoc| -> Vec<usize> {
            let mut end = 0;
            (0..blocks)
                .map(|block| {
                    if let Some(last) = lay.runs.iter().rposition(|run| run.block == block) {
                        end = last + 1;
                    }
                    end
                })
                .collect()
        };
        assert_eq!(marks(&lay), ends(&lay));
        // The same colors: no run end moves.
        let patches = [(code[0], 0..1), (code[1], 0..1)];
        recolor_batch(&mut lay, &doc, &theme, &mut fonts, &cfg, &patches, None);
        assert_eq!(
            marks(&lay),
            ends(&lay),
            "after a recolor with the same colors"
        );
        // New colors cut each code line into more runs.
        let before = lay.runs.len();
        let source = std::sync::Arc::clone(&doc.source);
        for &block in &code {
            let BlockKind::CodeBlock {
                language,
                lines,
                highlights,
                ..
            } = &mut doc.blocks[block].kind
            else {
                unreachable!()
            };
            *highlights = crate::style::highlight::spans(&source, lines, language.as_deref());
        }
        recolor_batch(&mut lay, &doc, &theme, &mut fonts, &cfg, &patches, None);
        assert!(lay.runs.len() > before, "the colors cut the lines");
        assert_eq!(marks(&lay), ends(&lay), "after a recolor with new colors");
    }

    fn long_line_file(name: &str) -> (Document, String) {
        let long: String = (0..9000).map(|i| format!("\"key{i}\": {i}, ")).collect();
        let text = format!("first\n{long}\nlast\n");
        let dir = std::env::temp_dir().join("oryx-long-line-unit");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, &text).unwrap();
        (crate::doc::load::open(&path, None).unwrap().document, long)
    }

    #[test]
    fn a_recolor_of_a_long_line_partly_placed_changes_no_run() {
        let (doc, _) = long_line_file("recolor.json");
        let once = lay_of(&doc);
        let mut fonts = FontStore::new();
        for patch in [0..1, 1..2, 0..3] {
            let out = stepped(&doc, &mut fonts, 2, |out, pass, fonts| {
                recolor_batch(
                    out,
                    &doc,
                    &Theme::default_dark(),
                    fonts,
                    &ViewConfig::default(),
                    &[(0, patch.clone())],
                    Some(pass),
                );
            });
            assert_eq!(out.runs.len(), once.runs.len(), "recolor of {patch:?}");
            assert!(
                out.runs == once.runs,
                "recolor of {patch:?}: the runs differ"
            );
            assert_eq!(out.height.to_bits(), once.height.to_bits());
        }
    }

    /// A line longer than `LONG_LINE` is placed a piece at a step, each
    /// piece a unit of the table. Its runs are those of its chunks
    /// shaped one under the other: the same text, the same rows, the
    /// same `x`. A row's `y` is the piece's top plus the row's place in
    /// the piece, where it was the line's top plus the row's place in
    /// the line: the two sums can differ in their last bit.
    #[test]
    fn the_pieces_of_a_long_line_are_its_chunks_stacked() {
        let (doc, long) = long_line_file("long.json");
        assert!(long.len() > 10 * LONG_LINE);
        let lay = stepped(&doc, &mut FontStore::new(), 2, |_, _, _| {});
        lay.records_consistent().unwrap();
        let records: Vec<&CodeLine> = lay.code_lines.iter().filter(|r| r.line == 1).collect();
        let chunks = long_line_chunks(&long);
        assert_eq!(records.len(), chunks.len(), "a record a piece");
        let first = records[0];
        let mut fonts = FontStore::new();
        let mut whole = LayoutDoc::default();
        let mut height = 0.0_f32;
        let plain = |len: usize| [(0..len, SyntaxRole::Plain)];
        for (record, chunk) in records.iter().zip(&chunks) {
            assert_eq!(record.bytes, *chunk);
            assert!(record.piece);
            height += shape_code_chunk(
                &mut fonts,
                &Theme::default_dark(),
                &ViewConfig::default(),
                &long[chunk.clone()],
                chunk.start,
                1,
                &plain(chunk.len()),
                0,
                first.x0,
                DocY::from(height),
                first.size,
                first.line_height,
                first.wrap_width,
                false,
                &mut whole,
            )
            .0;
        }
        let top = lay.approx_top(0, 1).unwrap();
        assert_eq!(first.y0.to_bits(), top.to_bits());
        let near = |a: DocY, b: DocY| {
            (a - b).abs() <= 4.0 * DocY::from(f32::EPSILON) * a.abs().max(b.abs())
        };
        let placed_height = lay.approx_top(0, 2).unwrap() - top;
        assert!(
            near(placed_height + top, DocY::from(height) + top),
            "the line's height: {placed_height} against {height}"
        );
        let last = records[records.len() - 1];
        let placed = &lay.runs[first.runs.start..last.runs.end];
        assert_eq!(placed.len(), whole.runs.len());
        for (step, once) in placed.iter().zip(&whole.runs) {
            assert_eq!(step.text, once.text);
            assert_eq!(step.x.to_bits(), once.x.to_bits());
            assert_eq!(step.width.to_bits(), once.width.to_bits());
            assert_eq!(
                (step.baseline - step.y).round(),
                (once.baseline - once.y).round()
            );
            assert!(
                near(step.y, once.y + top),
                "{} against {}",
                step.y,
                once.y + top
            );
        }
        // The lines around it are units as before, and the table
        // answers in lines.
        assert_eq!(lay.code_line_at(0, 3, top + 1.0), Some(1));
        assert_eq!(
            lay.code_line_at(0, 3, top + DocY::from(height) - 1.0),
            Some(1)
        );
        assert_eq!(
            lay.code_line_at(0, 3, top + DocY::from(height) + 1.0),
            Some(2)
        );
        assert_eq!(lay.code_line_at(0, 3, top - 1.0), Some(0));
        let middle = &records[chunks.len() / 2];
        for byte in [middle.bytes.start, middle.bytes.end - 1] {
            let piece_top = lay.approx_top_at(0, 1, byte).unwrap();
            assert_eq!(piece_top.to_bits(), middle.y0.to_bits());
            let span = lay.code_span_at(0, 1, byte).unwrap();
            assert_eq!(span.start.to_bits(), middle.y0.to_bits());
            assert_eq!(
                lay.code_place_at(0, 3, span.start + 1.0),
                Some((1, middle.bytes.start))
            );
            assert_eq!(
                lay.code_place_at(0, 3, span.end - 1.0),
                Some((1, middle.bytes.start))
            );
        }
        assert_eq!(lay.approx_top_at(0, 2, 0), lay.approx_top(0, 2));
        assert_eq!(lay.approx_top_at(0, 1, long.len()), Some(last.y0));
        assert_eq!(lay.code_place_at(0, 3, top - 1.0), Some((0, 0)));
        assert_eq!(
            lay.code_place_at(0, 3, top + DocY::from(height) + 1.0),
            Some((2, 0))
        );
    }

    /// An edit inside a long line cuts again the pieces it touches.
    /// The pieces before and after keep their bytes: their heights are
    /// not measured again.
    #[test]
    fn an_edit_in_a_long_line_cuts_again_the_pieces_it_touches() {
        let (mut doc, long) = long_line_file("edit.json");
        let pieces = long_line_chunks(&long);
        let n = pieces.len();
        assert!(n > 10);
        let (theme, cfg) = (Theme::default_dark(), ViewConfig::default());
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let (mut lay, mut pass) = layout_begin(&doc, &cfg, 800.0);
        pass.retain_around(0.0, 600.0);
        layout_more(
            &doc, &theme, &mut fonts, &mut media, &cfg, &mut lay, &mut pass, None,
        );
        let line_start = "first\n".len();
        let edit = |doc: &mut Document, lay: &mut LayoutDoc, range: Range<usize>, text: &str| {
            let removed = doc.source[range.clone()].matches('\n').count();
            let line = doc.source[..range.start].matches('\n').count();
            let touched = line..line + text.matches('\n').count() + 1;
            let mut current = doc.source.to_string();
            current.replace_range(range.clone(), text);
            let (old, new) =
                crate::edit::splice_document(doc, &current, range.clone(), touched).unwrap();
            assert_eq!(old.len(), removed + 1);
            let BlockKind::CodeBlock { lines, .. } = &doc.blocks[0].kind else {
                panic!("a code file");
            };
            let inserted = range.start..range.start + text.len();
            let same = lay
                .table
                .edit_long(lines, &doc.source, 0, &old, &new, &inserted);
            assert!(long_lines_hold(lines, &doc.source, lay.table.long_of(0)));
            same
        };
        let ends = |lay: &LayoutDoc, line: usize| -> Vec<usize> {
            lay.table
                .long_of(0)
                .iter()
                .find(|p| p.line as usize == line)
                .map(|p| p.ends.iter().map(|&end| end as usize).collect())
                .unwrap_or_default()
        };
        // A letter inside the fourth piece: the piece is one byte
        // longer, the others stand.
        let at = line_start + pieces[3].start + 100;
        assert_eq!(edit(&mut doc, &mut lay, at..at, "x"), (3, n - 4));
        assert_eq!(ends(&lay, 1)[3], pieces[3].end + 1);
        assert_eq!(edit(&mut doc, &mut lay, at..at + 1, ""), (3, n - 4));
        assert_eq!(edit(&mut doc, &mut lay, at..at + 1, "y"), (3, n - 4));
        // A letter typed where a piece ends touches no piece: it is cut
        // with the piece before it.
        let at = line_start + pieces[5].start;
        assert_eq!(edit(&mut doc, &mut lay, at..at, "z"), (4, n - 5));
        assert_eq!(ends(&lay, 1)[4], pieces[4].end + 1);
        // A space typed where the fourth piece ended after a space
        // moves no piece: the end is kept, not looked for again.
        let at = line_start + pieces[3].end - 1;
        assert_eq!(edit(&mut doc, &mut lay, at..at, " "), (3, n - 4));
        assert_eq!(edit(&mut doc, &mut lay, at..at + 1, ""), (3, n - 4));
        // A line break 199 bytes into the sixth piece. The first line
        // keeps four pieces: the 199 bytes are cut with the fifth, in
        // two parts, the two being over 8 KB. The second line keeps
        // the pieces after the sixth.
        let at = line_start + pieces[5].start + 200;
        assert_eq!(edit(&mut doc, &mut lay, at..at, "\n"), (4, n - 6));
        assert_eq!(ends(&lay, 1).len(), 6);
        assert_eq!(ends(&lay, 2).len(), n - 5);
        // The break removed: the pieces of both lines, none measured.
        assert_eq!(edit(&mut doc, &mut lay, at..at + 1, ""), (6, n - 5));
        let count = ends(&lay, 1).len();
        assert_eq!(count, n + 1);
        // 9,000 bytes written in the third piece: it is cut in three.
        let at = line_start + pieces[2].start + 100;
        let written = "w".repeat(9_000);
        assert_eq!(edit(&mut doc, &mut lay, at..at, &written), (2, count - 3));
        assert_eq!(ends(&lay, 1).len(), count + 2);
        // All but 50 bytes of those three pieces removed: what is left
        // is cut with the piece before, in two parts here.
        let from = line_start + pieces[2].start + 25;
        let to = line_start + ends(&lay, 1)[4] - 25;
        assert_eq!(edit(&mut doc, &mut lay, from..to, ""), (1, count - 3));
        assert_eq!(ends(&lay, 1).len(), count);
        // The line cut down to 5,000 bytes is a line as another.
        let end = line_start + *ends(&lay, 1).last().unwrap();
        assert_eq!(
            edit(&mut doc, &mut lay, line_start + 5_000..end, ""),
            (0, 0)
        );
        assert!(lay.table.long_of(0).is_empty());
        // 20,000 bytes written in it: cut from the line's start, as a
        // fresh pass cuts it.
        let at = line_start + 2_000;
        let written = "word ".repeat(4_000);
        assert_eq!(edit(&mut doc, &mut lay, at..at, &written), (0, 0));
        let BlockKind::CodeBlock { lines, .. } = &doc.blocks[0].kind else {
            panic!("a code file");
        };
        assert_eq!(lay.table.long_of(0), long_lines_of(lines, &doc.source));
    }

    /// A stretch of at most `LONG_LINE` bytes is one piece. A longer
    /// one is cut in equal parts, each ending after a space when one
    /// is near, on a character boundary, none over `LONG_LINE`.
    #[test]
    fn a_stretch_is_cut_in_equal_parts() {
        let plain = "x".repeat(40_000);
        assert_eq!(cut_stretch(&plain, 500..500), Vec::<u32>::new());
        assert_eq!(cut_stretch(&plain, 500..501), [501]);
        assert_eq!(cut_stretch(&plain, 100..100 + LONG_LINE), [8_292]);
        assert_eq!(cut_stretch(&plain, 100..101 + LONG_LINE), [4_196, 8_293]);
        assert_eq!(cut_stretch(&plain, 0..10_000), [5_000, 10_000]);
        assert_eq!(cut_stretch(&plain, 0..16_384), [5_461, 10_922, 16_384]);
        // After the last space of the 256 bytes before the middle.
        let mut spaced = plain.clone();
        spaced.replace_range(4_900..4_901, " ");
        spaced.replace_range(4_700..4_701, " ");
        assert_eq!(cut_stretch(&spaced, 0..10_000), [4_901, 10_000]);
        // Not inside a character of two bytes.
        let mut accent = "x".repeat(4_999);
        accent.push('\u{e9}');
        accent.push_str(&"x".repeat(5_000));
        assert_eq!(cut_stretch(&accent, 0..10_000), [4_999, 10_000]);
        // The parts of a stretch of any length are within `LONG_LINE`.
        let words = "word ".repeat(12_000);
        for len in (LONG_LINE + 1..60_000).step_by(997) {
            let mut start = 3;
            for end in cut_stretch(&words, 3..3 + len) {
                let end = end as usize;
                assert!(end > start && end - start <= LONG_LINE, "{start}..{end}");
                start = end;
            }
            assert_eq!(start, 3 + len);
        }
    }

    /// The line table and the map of the long lines of a plain text,
    /// for the tests of `edit_long` alone.
    mod pieces_of_text {
        use super::*;
        pub fn body(text: &str) -> CodeBody {
            let mut start = 0;
            let mut lines = Vec::new();
            for line in text.split('\n') {
                lines.push(start as u32..(start + line.len()) as u32);
                start += line.len() + 1;
            }
            CodeBody::verbatim(lines)
        }
        pub fn table(lines: &CodeBody, text: &str) -> BlockTable {
            let mut table = BlockTable::default();
            table.long.push(LongLines {
                position: 0,
                lines: long_lines_of(lines, text),
            });
            table
        }
    }

    /// A short stretch that takes the one kept piece of its line is
    /// cut with it in equal parts: no piece of a few hundred bytes is
    /// left beside a full one.
    #[test]
    fn a_short_stretch_with_the_one_kept_piece_is_cut_in_equal_parts() {
        use pieces_of_text::{body, table};
        let text = "x".repeat(20_000);
        let lines = body(&text);
        let mut map = table(&lines, &text);
        assert_eq!(map.long_of(0)[0].ends, [8_192, 16_384, 20_000]);
        // A line break 200 bytes into the second piece.
        let mut after = text.clone();
        after.insert(8_392, '\n');
        let after_lines = body(&after);
        let same = map.edit_long(&after_lines, &after, 0, &(0..1), &(0..2), &(8_392..8_393));
        assert!(long_lines_hold(&after_lines, &after, map.long_of(0)));
        assert_eq!(map.long_of(0)[0].ends, [4_196, 8_392]);
        assert_eq!(map.long_of(0)[1].ends, [7_992, 11_608]);
        assert_eq!(same, (0, 1));
    }

    /// A line break written at the very end of a file that had none:
    /// the line table has no row after a final break, so the edit ends
    /// one byte past the last line. The pieces before it are kept.
    #[test]
    fn a_line_break_at_the_end_of_the_last_line_keeps_its_pieces() {
        use pieces_of_text::{body, table};
        let text = "x ".repeat(10_000);
        let len = text.len();
        let lines = body(&text);
        let n = table(&lines, &text).long_of(0)[0].ends.len();
        assert_eq!(n, 3);
        let one_line = |len: usize| CodeBody::verbatim(std::iter::once(0..len as u32).collect());
        // Enter at the end.
        let mut map = table(&lines, &text);
        let after = format!("{text}\n");
        let same = map.edit_long(&one_line(len), &after, 0, &(0..1), &(0..1), &(len..len + 1));
        assert!(long_lines_hold(&one_line(len), &after, map.long_of(0)));
        assert_eq!(same, (n, 0));
        // A paste that ends with a line break: its three letters are
        // cut with the last piece.
        let mut map = table(&lines, &text);
        let after = format!("{text}abc\n");
        let same = map.edit_long(
            &one_line(len + 3),
            &after,
            0,
            &(0..1),
            &(0..1),
            &(len..len + 4),
        );
        assert!(long_lines_hold(&one_line(len + 3), &after, map.long_of(0)));
        assert_eq!(same, (n - 1, 0));
        // The last ten bytes replaced by a line break.
        let mut map = table(&lines, &text);
        let after = format!("{}\n", &text[..len - 10]);
        let same = map.edit_long(
            &one_line(len - 10),
            &after,
            0,
            &(0..1),
            &(0..1),
            &(len - 10..len - 9),
        );
        assert!(long_lines_hold(&one_line(len - 10), &after, map.long_of(0)));
        assert_eq!(same, (n - 1, 0));
    }

    /// The map of the long lines through random edits: lines of up to
    /// five pieces, with spaces often, seldom or never, and a letter
    /// of two bytes; an edit that removes and writes a few bytes, a
    /// line break or a piece's worth. After each edit the map holds
    /// (`long_lines_hold`), the units it says the edit left have the
    /// bytes they had, the units it cut again are those the edit
    /// touched or one beside them, and the units of a line are the
    /// line.
    #[test]
    #[ignore]
    fn fuzz_pieces() {
        use pieces_of_text::{body, table};
        use proptest::prelude::*;
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        let line = (
            0usize..40_000,
            prop::sample::select(vec![0usize, 7, 60, 400]),
        );
        let written = prop::sample::select(vec![
            String::new(),
            "x".to_string(),
            " ".to_string(),
            "\n".to_string(),
            "\u{e9}".to_string(),
            "a b\n\nc".to_string(),
            "y".repeat(9_000),
            "w ".repeat(5_000),
        ]);
        let edit = (
            0.0f64..1.0,
            prop::sample::select(vec![0usize, 0, 1, 3, 300, 20_000]),
            written,
        );
        proptest!(config, |(
            lines in prop::collection::vec(line, 1..5),
            edits in prop::collection::vec(edit, 1..6),
        )| {
            let mut text = String::new();
            for (index, (len, space)) in lines.iter().enumerate() {
                if index > 0 {
                    text.push('\n');
                }
                let start = text.len();
                while text.len() - start < *len {
                    let at = text.len() - start;
                    text.push(match at {
                        _ if *space > 0 && at % space == space - 1 => ' ',
                        _ if at.is_multiple_of(997) => '\u{e9}',
                        _ => (b'a' + (at % 23) as u8) as char,
                    });
                }
            }
            let mut lines = body(&text);
            let mut map = table(&lines, &text);
            for (place, removed, written) in edits {
                let mut start = (place * text.len() as f64) as usize;
                while !text.is_char_boundary(start) {
                    start -= 1;
                }
                let mut end = (start + removed).min(text.len());
                while !text.is_char_boundary(end) {
                    end += 1;
                }
                let first = text[..start].matches('\n').count();
                let old = first..first + text[start..end].matches('\n').count() + 1;
                let new = first..first + written.matches('\n').count() + 1;
                let mut after = text.clone();
                after.replace_range(start..end, &written);
                let after_lines = body(&after);
                let mut was = BlockTable::default();
                was.long.clone_from(&map.long);
                let (head, tail) = map.edit_long(
                    &after_lines,
                    &after,
                    0,
                    &old,
                    &new,
                    &(start..start + written.len()),
                );
                prop_assert!(long_lines_hold(&after_lines, &after, map.long_of(0)));
                let old_units = was.unit_of(0, old.start)..was.unit_of(0, old.end);
                let new_units = map.unit_of(0, new.start)..map.unit_of(0, new.end);
                prop_assert!(head + tail <= old_units.len().min(new_units.len()));
                // An edit inside a line that stays long measures the
                // pieces it touches and at most one beside them.
                if old.len() == 1 && new.len() == 1 && old_units.len() > 1 && new_units.len() > 1 {
                    let line_start = lines.line_range(first).unwrap().start;
                    let (from, to) = (start - line_start, end - line_start);
                    let untouched = old_units
                        .clone()
                        .filter(|&unit| {
                            let (a, b) = was.unit_place(0, unit).piece.unwrap();
                            b <= from || a >= to
                        })
                        .count();
                    prop_assert!(
                        head + tail + 1 >= untouched,
                        "{} kept of {} untouched", head + tail, untouched
                    );
                }
                let unit = |table: &BlockTable, lines: &CodeBody, text: &str, unit: usize| {
                    unit_text(table, 0, unit, lines, &[], text).text.to_string()
                };
                for k in 0..head {
                    prop_assert_eq!(
                        unit(&was, &lines, &text, old_units.start + k),
                        unit(&map, &after_lines, &after, new_units.start + k)
                    );
                }
                for k in 1..=tail {
                    prop_assert_eq!(
                        unit(&was, &lines, &text, old_units.end - k),
                        unit(&map, &after_lines, &after, new_units.end - k)
                    );
                }
                // The units of each line, in order, are the line.
                let units = map.unit_of(0, after_lines.len());
                let mut joined = vec![String::new(); after_lines.len()];
                let mut last = 0;
                for index in 0..units {
                    let place = map.unit_place(0, index);
                    prop_assert!(place.line >= last && place.line < after_lines.len());
                    last = place.line;
                    if joined[place.line].is_empty() {
                        prop_assert_eq!(map.unit_of(0, place.line), index);
                    }
                    let piece = unit(&map, &after_lines, &after, index);
                    prop_assert!(piece.len() <= LONG_LINE);
                    if let Some((from, _)) = place.piece {
                        prop_assert_eq!(map.unit_of_byte(0, place.line, from), index);
                        prop_assert_eq!(from, joined[place.line].len());
                    }
                    joined[place.line].push_str(&piece);
                }
                for (index, line) in joined.iter().enumerate() {
                    prop_assert_eq!(line.as_str(), after_lines.line(&after, index));
                }
                text = after;
                lines = after_lines;
            }
        });
    }

    fn lay_of(doc: &Document) -> LayoutDoc {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        layout(
            doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            800.0,
        )
    }

    fn run_y(l: &LayoutDoc, doc: &Document, text: &str) -> DocY {
        l.runs
            .iter()
            .find(|r| l.run_text(doc, r) == text)
            .unwrap_or_else(|| panic!("no run shows {text:?}"))
            .y
    }

    #[test]
    fn an_abbreviation_draws_dots_and_answers_at_the_cursor() {
        let doc = markdown::parse("The HTML spec.\n\n*[HTML]: Hyper Text Markup Language\n");
        let l = lay_of(&doc);
        let word = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r) == "HTML")
            .expect("the word placed");
        let dots: Vec<&DecoRect> = l
            .rects
            .iter()
            .filter(|r| {
                r.x >= word.x - 0.5
                    && r.x + r.width <= word.x + word.width + 0.5
                    && r.y > word.y
                    && (DocY::from(r.width) - r.height).abs() < 0.01
                    && r.color == word.color
            })
            .collect();
        assert!(
            dots.len() >= 4,
            "a dotted line under the word, {} dots",
            dots.len()
        );
        let gap = dots[1].x - dots[0].x;
        assert!(gap > dots[0].width, "dots stand apart");
        let mid_y = word.y + DocY::from(metrics::LINE_HEIGHT * word.size / 2.0);
        assert_eq!(
            l.abbr_at(&doc, word.x + word.width / 2.0, mid_y),
            Some("Hyper Text Markup Language")
        );
        let plain = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r).starts_with("The"))
            .expect("the text placed");
        assert_eq!(l.abbr_at(&doc, plain.x + 2.0, mid_y), None);
        assert!(
            l.rects.iter().all(|r| r.width > 0.01 || r.height > 0.01),
            "no empty rect"
        );
    }

    #[test]
    fn the_foot_orders_notes_by_number_and_continues_under_one_marker() {
        let doc = markdown::parse(
            "A[^b] B[^a]\n\n[^a]: first defined.\n\n[^b]: second defined.\n\n    more of b.\n",
        );
        let l = lay_of(&doc);
        let first = run_y(&l, &doc, "first defined.");
        let second = run_y(&l, &doc, "second defined.");
        assert!(second < first, "b is number 1 and comes first at the foot");
        let markers: Vec<&TextRun> = l
            .runs
            .iter()
            .filter(|r| matches!(l.run_text(&doc, r), "1." | "2."))
            .collect();
        assert_eq!(
            markers.len(),
            2,
            "one marker per note, none on a continued block"
        );
        let head = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r) == "second defined.")
            .unwrap();
        let more = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r) == "more of b.")
            .unwrap();
        assert!(
            (head.x - more.x).abs() < 0.01,
            "the continued block takes the same indent"
        );
        assert!(more.y > head.y);
        assert_eq!(
            l.anchors.iter().filter(|(a, _)| a == "footnote:b").count(),
            1,
            "one anchor per note"
        );
    }

    #[test]
    fn a_highlight_over_several_words_is_one_pill() {
        let doc =
            markdown::parse("Some ==highlighted with equal signs== here and more words to fill.\n");
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let theme = Theme::default_dark();
        for justify in [false, true] {
            let cfg = ViewConfig {
                justify,
                ..ViewConfig::default()
            };
            let l = layout(&doc, &theme, &mut fonts, &mut media, &cfg, 800.0);
            let pills = l
                .rects
                .iter()
                .filter(|r| r.color == theme.ui.search_match_bg)
                .count();
            assert_eq!(pills, 1, "one pill under the phrase, justify {justify}");
        }
    }

    #[test]
    fn a_footnote_number_at_the_foot_links_back_to_its_reference() {
        let doc = markdown::parse("Alpha[^n] beta.\n\nGamma.\n\n[^n]: The note.\n");
        let l = lay_of(&doc);
        let reference = l
            .runs
            .iter()
            .find(|r| l.run_link(&doc, r) == Some("footnote:n"))
            .expect("the reference run");
        let back = l.anchor_y("fnref:n").expect("an anchor at the reference");
        assert!(
            (back - reference.y).abs() < DocY::from(reference.size),
            "the anchor sits on the reference's line: {back} against {}",
            reference.y
        );
        let marker = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r) == "1.")
            .expect("the marker run");
        assert_eq!(l.run_link(&doc, marker), Some("fnref:n"));
    }

    /// A reference inside a table cell shapes into the cell's own
    /// scratch layout; its back anchor must reach the page's list with
    /// the cell's offset, like the cell's runs do.
    #[test]
    fn a_footnote_cited_in_a_table_cell_has_its_back_anchor() {
        let doc = markdown::parse("| a | b |\n|---|---|\n| one[^n] | two |\n\n[^n]: The note.\n");
        let l = lay_of(&doc);
        let reference = l
            .runs
            .iter()
            .find(|r| l.run_link(&doc, r) == Some("footnote:n"))
            .expect("the reference run in the cell");
        let back = l
            .anchor_y("fnref:n")
            .expect("an anchor at the cell's reference");
        assert!(
            (back - reference.y).abs() < DocY::from(reference.size),
            "the anchor sits on the cell's line: {back} against {}",
            reference.y
        );
    }

    #[test]
    fn a_plain_file_shows_blank_lines_as_rows() {
        let doc = load::plain_document("alpha\nbeta\n");
        let l = lay_of(&doc);
        let one = run_y(&l, &doc, "beta") - run_y(&l, &doc, "alpha");
        let doc = load::plain_document("alpha\n\n\nbeta\n");
        let l = lay_of(&doc);
        let three = run_y(&l, &doc, "beta") - run_y(&l, &doc, "alpha");
        assert!(
            (three - 3.0 * one).abs() < 0.5,
            "two blank lines are two rows: single advance {one}, with blanks {three}"
        );
    }

    #[test]
    fn a_text_file_draws_prose_lines_in_the_body_face() {
        let doc = load::text_document("alpha\n\nbeta\n");
        let l = lay_of(&doc);
        let cfg = ViewConfig::default();
        let alpha = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r) == "alpha")
            .expect("alpha placed");
        assert_eq!(
            l.run_family(alpha),
            cfg.body_family,
            "prose lines keep the body face"
        );
        assert_eq!(alpha.size, cfg.body_size, "prose lines keep the body size");
        let blocks = &Theme::default_dark().blocks;
        assert!(
            l.rects
                .iter()
                .all(|r| r.color != blocks.code_bg && r.color != blocks.code_border),
            "a text file carries no panel"
        );
        let advance = run_y(&l, &doc, "beta") - run_y(&l, &doc, "alpha");
        let line = metrics::LINE_HEIGHT * cfg.body_size;
        assert!(
            (advance - DocY::from(2.0 * line)).abs() < 0.5,
            "the blank line is one row: {advance} vs {line}"
        );
    }

    #[test]
    fn a_whole_file_code_document_draws_frameless_at_the_page_margin() {
        let doc = load::code_document(Some("rust"), "fn main() {}\nlet x = 1;\n");
        let lay = lay_of(&doc);
        let blocks = &Theme::default_dark().blocks;
        assert!(
            lay.rects
                .iter()
                .all(|r| r.color != blocks.code_bg && r.color != blocks.code_border),
            "a page that is code carries no panel"
        );
        let plain = load::plain_document("hello\n");
        let plain_lay = lay_of(&plain);
        assert_eq!(
            lay.runs[0].x, plain_lay.runs[0].x,
            "code lines start where body text starts"
        );
    }

    #[test]
    fn fenced_code_inside_markdown_keeps_its_panel() {
        let doc = markdown::parse("text\n\n```rust\nlet x = 1;\n```\n");
        let lay = lay_of(&doc);
        let blocks = &Theme::default_dark().blocks;
        assert!(
            lay.rects.iter().any(|r| r.color == blocks.code_bg),
            "embedded code keeps the panel"
        );
    }

    #[test]
    fn math_scripts_split_sup_and_sub() {
        assert_eq!(
            math_scripts("x^2"),
            [seg("x", Script::Normal), seg("2", Script::Sup)]
        );
        assert_eq!(
            math_scripts("a_i"),
            [seg("a", Script::Normal), seg("i", Script::Sub)]
        );
        assert_eq!(
            math_scripts("x^{10}+y"),
            [
                seg("x", Script::Normal),
                seg("10", Script::Sup),
                seg("+y", Script::Normal)
            ]
        );
        assert_eq!(
            math_scripts("E=mc^2"),
            [seg("E=mc", Script::Normal), seg("2", Script::Sup)]
        );
    }

    #[test]
    fn tex_symbols_replace_known_commands() {
        assert_eq!(tex_symbols(r"\sum_{i=1}^{n}"), "\u{2211}_{i=1}^{n}");
        assert_eq!(tex_symbols(r"\alpha + \beta"), "\u{03B1} + \u{03B2}");
        assert_eq!(tex_symbols(r"\pi r^2"), "\u{03C0} r^2");
        assert_eq!(tex_symbols(r"x \to \infty"), "x \u{2192} \u{221E}");
        assert_eq!(tex_symbols(r"a \leq b \neq c"), "a \u{2264} b \u{2260} c");
    }

    #[test]
    fn tex_symbols_keep_unknown_commands_literal() {
        assert_eq!(tex_symbols(r"\foo{x}"), r"\foo{x}");
        assert_eq!(tex_symbols("no commands"), "no commands");
        assert_eq!(tex_symbols(r"trailing \"), r"trailing \");
    }

    /// An escaped reserved character shows its character in the text
    /// fallback, as noad shows it on the page (Task 280): the `_` of
    /// `x\_1` is a character, not a subscript.
    #[test]
    fn escaped_reserved_characters_show_their_character() {
        assert_eq!(tex_symbols(r"15\%"), "15%");
        assert_eq!(tex_symbols(r"a \# b \& c \$5 \{x\}"), "a # b & c $5 {x}");
        assert_eq!(math_display(r"x\_1"), "x_1");
        assert_eq!(math_display(r"15\%"), "15%");
        assert_eq!(math_scripts(r"x\_1"), [seg("x_1", Script::Normal)]);
        assert_eq!(
            math_scripts(r"a_\%"),
            [seg("a", Script::Normal), seg("%", Script::Sub)],
            "an escaped character as a script's argument"
        );
        assert_eq!(
            math_scripts(r"\sum_{i=1}^{n}"),
            [
                seg("\u{2211}", Script::Normal),
                seg("i=1", Script::Sub),
                seg("n", Script::Sup)
            ]
        );
    }

    /// A control word as a bare script's argument (`e^\pi`,
    /// `\int_0^\infty`) is the whole word, as in TeX, where a control
    /// sequence is one token (claim 10 of the hunt of Task 328). Before,
    /// the script took two characters and cut the word after its first
    /// letter.
    #[test]
    fn a_control_word_as_a_script_is_taken_whole() {
        assert_eq!(
            math_scripts(r"x^\alpha"),
            [seg("x", Script::Normal), seg("\u{03B1}", Script::Sup)]
        );
        assert_eq!(math_display(r"e^\pi"), "e\u{03C0}");
        assert_eq!(
            math_scripts(r"\int_0^\infty e^{-x}"),
            [
                seg("\u{222B}", Script::Normal),
                seg("0", Script::Sub),
                seg("\u{221E}", Script::Sup),
                seg(" e", Script::Normal),
                seg("-x", Script::Sup)
            ]
        );
        assert_eq!(
            math_scripts(r"e^\pi r"),
            [
                seg("e", Script::Normal),
                seg("\u{03C0}", Script::Sup),
                seg(" r", Script::Normal)
            ],
            "the word ends at the first character that is not a letter"
        );
        assert_eq!(
            math_scripts(r"x^\foo+1"),
            [
                seg("x", Script::Normal),
                seg(r"\foo", Script::Sup),
                seg("+1", Script::Normal)
            ],
            "an unknown word stays literal, whole"
        );
        assert_eq!(
            math_scripts(r"a^\"),
            [seg(r"a^\", Script::Normal)],
            "a backslash with nothing after it stays literal"
        );
    }

    #[test]
    fn math_scripts_keep_unmatched_literal() {
        assert_eq!(math_scripts("plain"), [seg("plain", Script::Normal)]);
        assert_eq!(math_scripts("a^"), [seg("a^", Script::Normal)]);
        assert_eq!(math_scripts("a^{open"), [seg("a^{open", Script::Normal)]);
        assert_eq!(math_scripts(""), Vec::<(String, Script)>::new());
    }

    #[test]
    fn a_heading_and_a_bold_word_in_a_one_face_body_font_keep_it_at_its_own_weight() {
        use crate::style::fonts::MATH_FAMILY;
        let doc = markdown::parse("# Title\n\nSome **bold** text.\n");
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig {
            body_family: MATH_FAMILY.to_string(),
            ..ViewConfig::default()
        };
        let l = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            800.0,
        );
        for text in ["Title", "bold"] {
            let run = l
                .runs
                .iter()
                .find(|r| l.run_text(&doc, r) == text)
                .unwrap_or_else(|| panic!("no run shows {text:?}"));
            assert_eq!(l.run_family(run), MATH_FAMILY);
            assert_eq!(
                run.weight,
                Weight::NORMAL.0,
                "{text} asks for the weight the family has"
            );
        }
    }

    #[test]
    fn rule_and_quote_markers_take_the_punctuation_color() {
        let theme = Theme::default_dark();
        assert_eq!(
            role_color(&theme, SyntaxRole::Rule),
            theme.syntax.punctuation
        );
        assert_eq!(
            role_color(&theme, SyntaxRole::Quote),
            theme.syntax.punctuation
        );
    }

    #[test]
    fn a_page_break_draws_a_dashed_line_on_screen_only() {
        let doc = markdown::parse("one\n\n\\newpage\n\ntwo\n");
        let l = lay_of(&doc);
        assert!(
            l.rects.len() >= 8,
            "a dashed line is a row of short rects, got {}",
            l.rects.len()
        );
        let y = l.rects[0].y;
        assert!(l.rects.iter().all(|r| (r.y - y).abs() < 0.01), "one row");
        assert!(
            l.rects.iter().all(|r| r.height >= 1.0 && r.width < 20.0),
            "short dashes"
        );
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig {
            print: true,
            ..ViewConfig::default()
        };
        let printed = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            800.0,
        );
        assert!(printed.rects.is_empty(), "the export draws no dashes");
        assert_eq!(printed.runs.len(), l.runs.len(), "the text is the same");
    }

    /// Justified lines of one piece: right-to-left text with marks
    /// between spaces, with Latin words and with numbers, and the mirror.
    const JUSTIFIED_LINES: [(&str, &str); 13] = [
        ("a dash and a slash", "هذا نص عربي — طويل يستخدم لاختبار محاذاة / الفقرات في الكتاب عند ضبط السطور هذا نص عربي — طويل يستخدم لاختبار محاذاة / الفقرات في الكتاب عند ضبط السطور"),
        ("a dash between thin spaces", "هذا نص عربي\u{2009}—\u{2009}طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور هذا نص عربي\u{2009}—\u{2009}طويل يستخدم لاختبار محاذاة"),
        ("brackets and marks", "هذا نص عربي ( طويل ) يستخدم ?! لاختبار … محاذاة « الفقرات » في الكتاب عند ضبط السطور هذا نص عربي ( طويل ) يستخدم لاختبار محاذاة"),
        ("Hebrew", "זהו טקסט עברי — ארוך המשמש לבדיקת יישור / הפסקאות בספר בעת 2024 יישור השורות זהו טקסט עברי — ארוך המשמש לבדיקת יישור הפסקאות"),
        ("Latin words", "هذا نص عربي hello big world طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور هذا نص عربي hello big world طويل يستخدم لاختبار"),
        ("Latin words and a dash", "هذا نص عربي hello - world طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور هذا نص عربي hello - world طويل يستخدم لاختبار"),
        ("Arabic words in a Latin line", "This is a long line of text with عربي — طويل and نص 2024 عربي words inside it, to see where the dash goes when the line is justified here."),
        ("numbers", "هذا نص عربي عام 2024 طويل يستخدم لاختبار ١٥ محاذاة الفقرات في الكتاب عند ضبط السطور هذا نص عربي عام ٢٠٢٤ طويل يستخدم لاختبار محاذاة الفقرات"),
        ("Latin alone", "The quick brown fox jumps over the lazy dog and runs 12 miles - or more - before it stops, then it sleeps for a day ( or two ) and starts again."),
        ("a lone Arabic-Indic digit", "هذا نص عربي ٣ طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور هذا نص عربي ٥ طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور"),
        ("a lone Persian digit", "هذا نص عربي ۳ طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور هذا نص عربي ۵ طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور"),
        ("Arabic marks alone", "هذا نص عربي ، طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور هذا نص عربي ؟ طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور"),
        ("an Arabic mark and a digit in a Latin line", "This is a long line of text with a mark ؟ alone and a digit ٣ alone inside it, to see where each goes when the line is justified here."),
    ];

    /// The text size of the justified line tests.
    const JUSTIFIED_SIZE: f32 = 16.0;

    /// A paragraph justified at a width and a text size: the text, the
    /// paragraph's direction and the glyphs of each of its visual lines.
    fn justified_lines(
        fonts: &mut FontStore,
        text: &str,
        width: f32,
        size: f32,
    ) -> Vec<(String, bool, Vec<cosmic_text::LayoutGlyph>)> {
        let mut buffer = Buffer::new(
            &mut fonts.font_system,
            Metrics::new(size, metrics::LINE_HEIGHT * size),
        );
        buffer.set_size(&mut fonts.font_system, Some(width), None);
        let attrs = Attrs::new().family(Family::Name(BODY_FAMILY)).metadata(0);
        buffer.set_text(
            &mut fonts.font_system,
            text,
            &attrs,
            Shaping::Advanced,
            None,
        );
        for line in buffer.lines.iter_mut() {
            line.set_align(Some(Align::Justified));
        }
        buffer.shape_until_scroll(&mut fonts.font_system, false);
        buffer
            .layout_runs()
            .map(|run| {
                (
                    buffer.lines[run.line_i].text().to_string(),
                    run.rtl,
                    run.glyphs.to_vec(),
                )
            })
            .collect()
    }

    /// The left and right edges of the glyphs that draw something, the
    /// spaces left out. None when there is none.
    fn ink_extent<'g>(
        glyphs: impl Iterator<Item = &'g cosmic_text::LayoutGlyph>,
        text: &str,
    ) -> Option<(f32, f32)> {
        glyphs
            .filter(|gl| !glyph_is_space(text, gl))
            .fold(None, |edges, gl| {
                let (left, right) = edges.unwrap_or((f32::MAX, f32::MIN));
                Some((left.min(gl.x), right.max(gl.x + gl.w)))
            })
    }

    /// The runs of a justified paragraph of one piece that a reader of
    /// the runs draws otherwise than the line: away from where the line
    /// put them in the run's box, each with its distance, or in other
    /// glyphs. A reader shapes a run's text again by the run's reading
    /// and places it in the run's box: from the left edge when it reads
    /// left to right, up to the right edge otherwise (`draw_run` in
    /// paint, `boundary` in the selection, `x_of` for the caret, the
    /// pool for the export). The box is measured from the left edge of
    /// the run's glyphs in the shaper's line, not from the run's place:
    /// the place of a run on its line is the order's (`order_off`), and
    /// the shaper's own order is wrong on a row that lacks a space. A
    /// row with a space of a width under zero is passed over: the
    /// shaper squeezes some justified rows so, and their words overlap.
    fn runs_drawn_off(fonts: &mut FontStore, text: &str, width: f32) -> Vec<String> {
        let size = JUSTIFIED_SIZE;
        let lines = justified_lines(fonts, text, width, size);
        let mut off = Vec::new();
        for (line_text, rtl, glyphs) in &lines {
            let glyphs = trim_trailing_spaces(glyphs, line_text);
            if glyphs.iter().any(|gl| gl.w < 0.0) {
                continue;
            }
            let mut work = LineWork::default();
            for group in line_runs(&mut work, glyphs, line_text, *rtl, true, &[]) {
                let own = || {
                    glyphs
                        .iter()
                        .filter(|gl| gl.start >= group.bytes.start && gl.end <= group.bytes.end)
                };
                let Some(placed) = ink_extent(own(), line_text) else {
                    continue;
                };
                let group_text = &line_text[group.bytes.clone()];
                let read = crate::style::fonts::shape(
                    fonts,
                    group_text,
                    BODY_FAMILY,
                    size,
                    Weight::NORMAL.0,
                    false,
                    group.reading,
                );
                let anchor = read.anchor(group.width);
                let drawn = ink_extent(read.glyphs.iter(), group_text).expect("the same ink");
                let left = own().map(|gl| gl.x).fold(f32::MAX, f32::min);
                let distance = (left + anchor + drawn.0 - placed.0)
                    .abs()
                    .max((left + anchor + drawn.1 - placed.1).abs());
                if distance > 0.5 {
                    off.push(format!("{group_text:?} is {distance} px off"));
                }
                // The glyph of each byte, in the order of the text.
                let mut of_line: Vec<(usize, u16)> = own()
                    .map(|gl| (gl.start - group.bytes.start, gl.glyph_id))
                    .collect();
                let mut of_reader: Vec<(usize, u16)> = read
                    .glyphs
                    .iter()
                    .map(|gl| (gl.start, gl.glyph_id))
                    .collect();
                of_line.sort_unstable();
                of_reader.sort_unstable();
                if of_line != of_reader {
                    off.push(format!("{group_text:?} is drawn in other glyphs"));
                }
            }
        }
        off
    }

    #[test]
    fn a_justified_run_is_drawn_where_the_line_put_it() {
        // A dash and its space in a right-to-left line have no letter
        // to read a direction from: a reader takes the direction the
        // line gave the run. Read alone, the dash is drawn from the
        // box's left edge, against the next word, and a bracket is not
        // mirrored.
        let mut fonts = FontStore::new();
        for (name, text) in JUSTIFIED_LINES {
            for width in [560.0, 640.0, 700.0] {
                let off = runs_drawn_off(&mut fonts, text, width);
                assert!(off.is_empty(), "{name}, {width} wide: {off:?}");
            }
        }
    }

    /// A word and the space after it are one run, at each width: a
    /// justified line is cut after its spaces and nowhere else in a
    /// text of one style and one direction.
    #[test]
    fn a_word_is_not_cut_from_the_space_after_it() {
        let mut fonts = FontStore::new();
        let text = "هذا نص عربي طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور هذا نص عربي طويل يستخدم لاختبار محاذاة الفقرات في الكتاب";
        let words = text.split_whitespace().count();
        let mut cut = Vec::new();
        for size in [16.0, 22.0] {
            for width in 300..=900 {
                let groups: usize = justified_lines(&mut fonts, text, width as f32, size)
                    .iter()
                    .map(|(line_text, rtl, glyphs)| {
                        let glyphs = trim_trailing_spaces(glyphs, line_text);
                        line_runs(&mut LineWork::default(), glyphs, line_text, *rtl, true, &[])
                            .len()
                    })
                    .sum();
                if groups != words {
                    cut.push((size, width, groups));
                }
            }
        }
        assert!(
            cut.is_empty(),
            "{words} words, the size, the width and the groups: {cut:?}"
        );
    }

    /// Random justified paragraphs of one piece: the words of one
    /// right-to-left script, Arabic or Hebrew, mixed with Latin words,
    /// numbers, marks with no letter, lone digits and marks of the Arabic
    /// blocks and several kinds of space, under either direction. Each run is drawn where the line put it
    /// (`runs_drawn_off`). Arabic and Hebrew are not mixed: the shaper
    /// gives an Arabic word other letter forms after a Hebrew word and
    /// a thin space than a reader gets from the word alone.
    #[test]
    #[ignore]
    fn fuzz_justified_runs() {
        use proptest::prelude::*;
        const ARABIC: [&str; 8] = [
            "هذا",
            "نص",
            "عربي",
            "طويل",
            "يستخدم",
            "الفقرات",
            "في",
            "الكتاب",
        ];
        const HEBREW: [&str; 8] = [
            "זהו",
            "טקסט",
            "עברי",
            "ארוך",
            "המשמש",
            "לבדיקת",
            "יישור",
            "בספר",
        ];
        const LATIN: [&str; 8] = ["hello", "big", "world", "of", "text", "a", "This", "lines"];
        const NUMBERS: [&str; 8] = ["2024", "15", "٢٠٢٤", "3.5", "10%", "1/2", "7", "1,000"];
        const MARKS: [&str; 8] = ["—", "/", "-", "(", ")", "?!", "…", "«"];
        // Digits and marks of the Arabic blocks, each alone between two
        // spaces: none is a letter, and two of the marks read right to
        // left all the same.
        const ALONE: [&str; 8] = ["٣", "۳", "،", "؟", "٥", "۵", "؛", "٪"];
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        // Half of the words in the right-to-left script, the rest shared.
        let kind = prop::sample::select(vec![0usize, 0, 0, 0, 1, 1, 2, 3, 4]);
        let space = prop::sample::select(vec![
            " ", " ", " ", " ", " ", "  ", "\u{2009}", "\u{200a}", "\u{a0}", "\u{2003}", "\u{3000}",
        ]);
        let fonts = std::cell::RefCell::new(FontStore::new());
        proptest!(config, |(
            hebrew in any::<bool>(),
            latin_first in any::<bool>(),
            words in prop::collection::vec((space, kind, 0usize..8), 15..50),
            width in 380.0f32..820.0,
        )| {
            let script = if hebrew { HEBREW } else { ARABIC };
            let mut text = if latin_first { "This" } else { script[0] }.to_string();
            for (space, kind, at) in &words {
                text.push_str(space);
                text.push_str(match kind {
                    0 => script[*at],
                    1 => LATIN[*at],
                    2 => NUMBERS[*at],
                    3 => MARKS[*at],
                    // With Hebrew words they would mix two scripts.
                    _ if hebrew => MARKS[*at],
                    _ => ALONE[*at],
                });
            }
            let off = runs_drawn_off(&mut fonts.borrow_mut(), &text, width);
            prop_assert!(off.is_empty(), "{width} wide, {text:?}: {off:?}");
        });
    }

    /// A piece of a line of several styles: its text, whether it is
    /// bold, whether it is italic.
    type Styled<'a> = (&'a str, bool, bool);

    /// The lines of the study of the two directions (Task 598), a line
    /// of one piece or of several styles each.
    const MIXED_LINES: &[(&str, &[Styled])] = &[
        ("a bracket alone", &[("\u{5e9}\u{5dc}\u{5d5}\u{5dd} ( \u{5e2}\u{5d5}\u{5dc}\u{5dd}", false, false)]),
        ("a bold bracket", &[("\u{5e9}\u{5dc}\u{5d5}\u{5dd} ", false, false), ("(", true, false), (" \u{5e2}\u{5d5}\u{5dc}\u{5dd}", false, false)]),
        ("a bold word and a digit", &[("\u{5e9}\u{5dc}\u{5d1}", true, false), (" 5", false, false)]),
        ("a bold word and a letter", &[("\u{5d2}\u{5e8}\u{5e3}", true, false), (" A", false, false)]),
        ("a bold word, a comma, an italic word", &[("\u{5e9}\u{5dc}\u{5d5}\u{5dd}", true, false), (", ", false, false), ("\u{5e2}\u{5d5}\u{5dc}\u{5dd}", false, true)]),
        ("a bold word, a colon, a number", &[("\u{5e9}\u{5dd}", true, false), (": 12", false, false)]),
        ("a bold Latin word, then numbers among Hebrew", &[("Note:", true, false), (" \u{5e9}\u{5dc}\u{5d5}\u{5dd} 10, 20 \u{5e2}\u{5d5}\u{5dc}\u{5dd}", false, false)]),
        ("a letter between two names", &[("Tom", true, false), (" \u{5d5} Jerry", false, false)]),
        ("two marks", &[("\u{5e9}\u{5dc}\u{5d5}\u{5dd} ?! \u{5e2}\u{5d5}\u{5dc}\u{5dd}", false, false)]),
        ("a dash alone", &[("\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{2014} \u{5e2}\u{5d5}\u{5dc}\u{5dd}", false, false)]),
        ("Hebrew in a Latin line", &[("abc \u{5e2}\u{5d1}\u{5e8}\u{5d9}\u{5ea} def", false, false)]),
        ("Hebrew, Latin, digits", &[("\u{5e2}\u{5d1}\u{5e8}\u{5d9}\u{5ea} abc 123 \u{5e2}\u{5d5}\u{5d3}", false, false)]),
        ("Arabic, a bold word, a year", &[("\u{645}\u{631}\u{62d}\u{628}\u{627} ", false, false), ("\u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}", true, false), (" 2024 \u{633}\u{646}\u{629}", false, false)]),
        ("Arabic digits in brackets", &[("\u{641}\u{64a} (\u{662}\u{660}\u{662}\u{664}) \u{633}\u{646}\u{629}", false, false)]),
        ("a price, then Hebrew", &[("price: 12.50$ \u{5e9}\u{5dc}\u{5d5}\u{5dd}", false, false)]),
        ("guillemets and brackets", &[("\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{ab}\u{5e2}\u{5d5}\u{5dc}\u{5dd}\u{bb} (\u{5d8}\u{5d5}\u{5d1})", false, false)]),
        ("Latin first, then Hebrew", &[("C++ \u{5d5}-Rust \u{5d4}\u{5df} \u{5e9}\u{5e4}\u{5d5}\u{5ea}", false, false)]),
        ("Hebrew, a thin space, Arabic", &[("\u{5e2}\u{5d1}\u{5e8}\u{5d9}\u{5ea}\u{2009}\u{639}\u{631}\u{628}\u{64a}", false, false)]),
        ("a style inside a word", &[("\u{622}\u{6cc}\u{641}\u{648}", false, false), ("\u{646}", true, false)]),
        ("an italic mark among Hebrew", &[("\u{5d0} ", false, false), ("<", false, true), (" \u{5d1}", false, false)]),
        ("a no-break space, a bold word", &[("\u{5e9}\u{5dc}\u{5d5}\u{5dd}\u{a0}", false, false), ("\u{5e2}\u{5d5}\u{5dc}\u{5dd}", true, false)]),
        ("a space, a bold mark", &[("\u{5e9}\u{5dc}\u{5d5}\u{5dd} ", false, false), ("!", true, false)]),
        ("a no-break space that opens the line", &[("\u{a0}", false, false), ("\u{5e2}\u{5d5}\u{5dc}\u{5dd}", true, false)]),
        ("a bold word, a no-break space, in a Latin line", &[("hello ", false, false), ("\u{5e9}\u{5dc}\u{5d5}\u{5dd}", true, false), ("\u{a0}\u{5e2}\u{5d5}\u{5dc}\u{5dd}", false, false)]),
    ];

    /// A paragraph of both directions and three styles, for lines that
    /// wrap: the shaper leaves a space out of some of them.
    const MIXED_PARAGRAPH: &[Styled] = &[
        ("\u{5d6}\u{5d4} ", false, false),
        ("\u{5d7}\u{5e9}\u{5d5}\u{5d1}", true, false),
        (", \u{5de}\u{5d0}\u{5d5}\u{5d3}. Oryx 1.6 ", false, false),
        ("\u{5e9}\u{5dc}\u{5d5}\u{5dd}", false, true),
        (
            ": 12 (\u{5e2}\u{5d5}\u{5dc}\u{5dd}) abc def 2024 ",
            false,
            false,
        ),
        ("\u{645}\u{647}\u{645}", true, false),
        (
            "\u{60c} \u{62c}\u{62f}\u{627}. \u{5e2}\u{5d5}\u{5d3} \u{5de}\u{5d9}\u{5dc}\u{5d4} ",
            false,
            false,
        ),
        ("Rust", true, false),
        (
            " \u{5d5}-C++ \u{5d4}\u{5df} \u{5e9}\u{5e4}\u{5d5}\u{5ea}.",
            false,
            false,
        ),
    ];

    /// A paragraph of several pieces at a width, each piece a segment:
    /// its text, then the paragraph's direction and the glyphs of each
    /// of its visual lines.
    fn styled_lines(
        fonts: &mut FontStore,
        pieces: &[Styled],
        width: Option<f32>,
        justify: bool,
    ) -> (String, Vec<(bool, Vec<cosmic_text::LayoutGlyph>)>) {
        let size = JUSTIFIED_SIZE;
        let bold = fonts.weight_for(BODY_FAMILY, Weight::BOLD);
        let mut buffer = Buffer::new(
            &mut fonts.font_system,
            Metrics::new(size, metrics::LINE_HEIGHT * size),
        );
        buffer.set_size(&mut fonts.font_system, width, None);
        let rich: Vec<(&str, Attrs)> = pieces
            .iter()
            .enumerate()
            .map(|(index, (text, is_bold, italic))| {
                let mut attrs = Attrs::new()
                    .family(Family::Name(BODY_FAMILY))
                    .metadata(index);
                if *is_bold {
                    attrs = attrs.weight(bold);
                }
                if *italic {
                    attrs = attrs.style(Style::Italic);
                }
                (*text, attrs)
            })
            .collect();
        let plain = Attrs::new().family(Family::Name(BODY_FAMILY));
        buffer.set_rich_text(
            &mut fonts.font_system,
            rich,
            &plain,
            Shaping::Advanced,
            None,
        );
        if justify {
            for line in buffer.lines.iter_mut() {
                line.set_align(Some(Align::Justified));
            }
        }
        buffer.shape_until_scroll(&mut fonts.font_system, false);
        let text = buffer.lines[0].text().to_string();
        let lines = buffer
            .layout_runs()
            .map(|run| (run.rtl, run.glyphs.to_vec()))
            .collect();
        (text, lines)
    }

    /// The lines `order_off` does not judge whole.
    #[derive(Default)]
    struct Unjudged {
        /// The lines that lack a space inside. Their order is judged.
        holes: usize,
        /// The justified rows with a space of a width under zero.
        squeezed: usize,
        /// The lines whose text ends with a blank the shaper kept and
        /// set inside the line.
        blank_ends: usize,
    }

    /// What the runs of a paragraph of several styles show otherwise
    /// than the Unicode rule, a line per fault. The reference is
    /// unicode-bidi on the whole paragraph: the levels of a line's
    /// bytes and its level runs in the order of the screen (rules L1
    /// and L2). The runs of a line show its characters in that order.
    /// They follow each other from the start edge of the paragraph, as
    /// wide together as their glyphs, and each holds the bytes of its
    /// glyphs and no other. A line that lacks a space inside, one the
    /// shaper left out, shows the others in the order the rule gives
    /// them with it. The order of a line has no reference where the
    /// shaper kept a blank at the end of the line's text and set it
    /// inside the line: the rule has that blank at the line's end. The
    /// places of a justified row past the margin are not judged: the
    /// shaper gives its spaces a width under zero. `unjudged` counts
    /// both, and the lines that lack a space. The blanks trimmed from a
    /// line are those that end its text, and no other.
    fn order_off(
        fonts: &mut FontStore,
        pieces: &[Styled],
        width: Option<f32>,
        justify: bool,
        unjudged: &mut Unjudged,
    ) -> Vec<String> {
        let (text, lines) = styled_lines(fonts, pieces, width, justify);
        let bidi = unicode_bidi::BidiInfo::new(&text, None);
        let Some(para) = bidi.paragraphs.first() else {
            return Vec::new();
        };
        // The stretches of bytes some glyphs cover, in the order of the text.
        let stretches = |glyphs: &mut dyn Iterator<Item = &cosmic_text::LayoutGlyph>| {
            let mut spans: Vec<Range<usize>> = glyphs.map(|gl| gl.start..gl.end).collect();
            spans.sort_by_key(|span| span.start);
            let mut joined: Vec<Range<usize>> = Vec::new();
            for span in spans {
                match joined.last_mut() {
                    Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
                    _ => joined.push(span),
                }
            }
            joined
        };
        let starts_of = |bytes: Range<usize>, reversed: bool| {
            let mut starts: Vec<usize> = text[bytes.clone()]
                .char_indices()
                .map(|(at, _)| bytes.start + at)
                .collect();
            if reversed {
                starts.reverse();
            }
            starts
        };
        let mut off = Vec::new();
        for (rtl, laid) in &lines {
            let glyphs = trim_trailing_spaces(laid, &text);
            // The glyphs in the order of the text.
            let mut kept: Vec<&cosmic_text::LayoutGlyph> = glyphs.iter().collect();
            kept.sort_by_key(|gl| gl.start);
            let Some(last) = kept.last() else {
                continue;
            };
            let blank_end = text[last.start..last.end].trim().is_empty();
            let held = stretches(&mut kept.iter().copied());
            let line = held[0].start..held[held.len() - 1].end;
            for gl in laid[glyphs.len()..].iter().filter(|gl| gl.start < line.end) {
                off.push(format!(
                    "the blank at {} is trimmed, and {:?} goes on after it",
                    gl.start,
                    &text[line.clone()]
                ));
            }
            if blank_end && glyphs.last().is_some_and(|gl| gl.start == last.start) {
                off.push(format!("{:?} ends with a blank", &text[line.clone()]));
            }
            let mut work = LineWork::default();
            let runs = line_runs(&mut work, glyphs, &text, *rtl, justify, &[]);
            // The start edge, and the way the runs go from it.
            let (edge, way) = if *rtl {
                let right = kept.iter().map(|gl| gl.x + gl.w).fold(f32::MIN, f32::max);
                (right, -1.0)
            } else {
                (kept.iter().map(|gl| gl.x).fold(f32::MAX, f32::min), 1.0)
            };
            let placed = kept.iter().all(|gl| gl.w >= 0.0);
            if !placed {
                unjudged.squeezed += 1;
            }
            let mut at = edge;
            for run in runs {
                let run_text = &text[run.bytes.clone()];
                let own = || {
                    kept.iter()
                        .copied()
                        .filter(|gl| gl.start >= run.bytes.start && gl.end <= run.bytes.end)
                };
                if stretches(&mut own()) != [run.bytes.clone()] {
                    off.push(format!("{run_text:?} holds other bytes than its glyphs"));
                }
                let width: f32 = own().map(|gl| gl.w).sum();
                let start = if *rtl { run.x + run.width } else { run.x };
                if placed && ((start - at).abs() > 0.01 || (run.width - width).abs() > 0.01) {
                    off.push(format!(
                        "{run_text:?} is at {} and {} wide, not at {at} and {width} wide",
                        run.x, run.width
                    ));
                }
                at += way * width;
            }
            let mut shown: Vec<usize> = Vec::new();
            let mut from_left: Vec<&GlyphGroup> = runs.iter().collect();
            if *rtl {
                from_left.reverse();
            }
            for run in from_left {
                shown.extend(starts_of(
                    run.bytes.clone(),
                    run.reading == Reading::RightToLeft,
                ));
            }
            if blank_end {
                unjudged.blank_ends += 1;
                continue;
            }
            let (levels, level_runs) = bidi.visual_runs(para, line.clone());
            let missing = |at: usize| !held.iter().any(|span| span.contains(&at));
            if held.len() > 1 {
                unjudged.holes += 1;
            }
            let mut ruled: Vec<usize> = Vec::new();
            for level_run in level_runs {
                let reversed = levels[level_run.start].is_rtl();
                ruled.extend(starts_of(level_run, reversed));
            }
            ruled.retain(|at| !missing(*at));
            if shown != ruled {
                off.push(format!(
                    "{:?} shows its bytes as {shown:?}, the rule as {ruled:?}",
                    &text[line.clone()]
                ));
            }
        }
        off
    }

    #[test]
    fn the_runs_of_a_line_are_in_the_order_of_the_unicode_rule() {
        // The shaper's own order sets the comma of a bold word at its
        // wrong side: the page orders the runs itself, from the levels.
        let mut fonts = FontStore::new();
        let mut unjudged = Unjudged::default();
        for (name, pieces) in MIXED_LINES {
            for justify in [false, true] {
                let off = order_off(&mut fonts, pieces, None, justify, &mut unjudged);
                assert!(off.is_empty(), "{name}, justified {justify}: {off:?}");
            }
        }
        assert_eq!(
            unjudged.holes + unjudged.squeezed + unjudged.blank_ends,
            0,
            "a line that does not wrap is judged whole and lacks no space"
        );
        for width in [80.0, 120.0, 160.0, 200.0, 260.0, 320.0, 400.0, 500.0, 700.0] {
            for justify in [false, true] {
                let off = order_off(
                    &mut fonts,
                    MIXED_PARAGRAPH,
                    Some(width),
                    justify,
                    &mut unjudged,
                );
                assert!(off.is_empty(), "{width} wide, justified {justify}: {off:?}");
            }
        }
        assert!(unjudged.holes > 0, "some of these rows lack a space");
    }

    #[test]
    fn a_space_the_shaper_left_out_counts_in_the_order() {
        // Three rows the fuzzers found. A row past the margin lacks the
        // space between an Arabic number and a Latin word, both of
        // level 2 in a right-to-left paragraph: the rule orders them
        // apart, the number at the right. A row lacks the space before
        // a Hebrew word that follows a number: the word is of the level
        // under the number's, and the space changes nothing. The row of
        // a word wider than the line lacks letters, which count for
        // nothing.
        let mut fonts = FontStore::new();
        let rows: [(&[Styled], f32, bool); 3] = [
            (
                &[(
                    "هذا يستخدم نص 2024\u{2003}2024 a في في of of هذا هذا عربي هذا\u{2003}of هذا عربي ٢٠٢٤ hello",
                    false,
                    false,
                )],
                568.0041,
                true,
            ),
            (
                &[(
                    "This טקסט זהו טקסט\u{2003}hello זהו זהו\u{2003}המשמש 15 זהו המשמש זהו\u{2003}המשמש זהו טקסט המשמש זהו טקסט\u{2003}טקסט המשמש  ٢٠٢٤ זהו",
                    false,
                    false,
                )],
                457.41437,
                true,
            ),
            (
                &[
                    ("טקסטזהוהמשמש", false, false),
                    ("זהו", true, false),
                    ("טקסטيستخدمطويلהמשמשטקסטהמשמשטקסט", false, false),
                ],
                120.0,
                false,
            ),
        ];
        for (pieces, width, justify) in rows {
            let mut unjudged = Unjudged::default();
            let off = order_off(&mut fonts, pieces, Some(width), justify, &mut unjudged);
            assert!(off.is_empty(), "{width} wide: {off:?}");
            assert!(unjudged.holes > 0, "{width} wide: no row lacks a byte");
        }
    }

    /// The runs of a line of one piece once the glyphs of `out`, the
    /// text that follows the first of the two `parts`, are taken out of
    /// it: the left edge of the run that holds each part.
    fn left_edges(fonts: &mut FontStore, line: &str, out: &str, parts: [&str; 2]) -> [f32; 2] {
        let (text, lines) = styled_lines(fonts, &[(line, false, false)], None, false);
        let (rtl, glyphs) = &lines[0];
        let gone = text.find(parts[0]).expect("the first part") + parts[0].len();
        let gone = gone..gone + out.len();
        assert_eq!(&text[gone.clone()], out, "what follows {:?}", parts[0]);
        let kept: Vec<cosmic_text::LayoutGlyph> = glyphs
            .iter()
            .filter(|gl| !(gl.start >= gone.start && gl.end <= gone.end))
            .cloned()
            .collect();
        assert!(kept.len() < glyphs.len(), "{out:?} has glyphs in {line:?}");
        let mut work = LineWork::default();
        let runs = line_runs(&mut work, &kept, &text, *rtl, false, &[]);
        parts.map(|part| {
            let at = text.find(part).expect("the part");
            runs.iter()
                .find(|run| run.bytes.contains(&at))
                .unwrap_or_else(|| panic!("no run holds {part:?} in {line:?}"))
                .x
        })
    }

    #[test]
    fn a_gap_counts_in_the_order_as_a_space_under_two_runs_of_one_level() {
        // The lines the shaper does not give, each made by hand: a line
        // with some glyphs taken out.
        let mut fonts = FontStore::new();
        // The space between a number and a Latin word of a Hebrew line
        // is of the line's level, under theirs: they stay apart, the
        // number at the right.
        let [number, word] = left_edges(&mut fonts, "אבג ٢٠٢٤ hello", " ", ["٢٠٢٤", "hello"]);
        assert!(word < number, "the word at {word}, the number at {number}");
        // The space between two Hebrew words of a Latin line is of
        // their level: with or without it, the second is at the left.
        let [first, second] = left_edges(&mut fonts, "abc אבג דהו", " ", ["אבג", "דהו"]);
        assert!(
            second < first,
            "the second word at {second}, the first at {first}"
        );
        // Letters taken out of a Latin word of a Hebrew line separate
        // nothing: the word's end stays at the right of its start.
        let [start, end] = left_edges(&mut fonts, "אבג abcdef", "cd", ["ab", "ef"]);
        assert!(start < end, "the start at {start}, the end at {end}");
    }

    /// Random paragraphs of several styles, of Hebrew, Arabic and Latin
    /// words, numbers and marks, where a style can change inside a
    /// word, wrapped or not, justified or not: the runs of each line
    /// are in the order of the Unicode rule (`order_off`).
    #[test]
    #[ignore]
    fn fuzz_line_order() {
        use proptest::prelude::*;
        const ATOMS: [[&str; 8]; 6] = [
            [
                "זהו",
                "טקסט",
                "עברי",
                "ארוך",
                "המשמש",
                "לבדיקת",
                "יישור",
                "בספר",
            ],
            [
                "هذا",
                "نص",
                "عربي",
                "طويل",
                "يستخدم",
                "الفقرات",
                "في",
                "الكتاب",
            ],
            ["hello", "big", "world", "of", "text", "a", "This", "lines"],
            ["2024", "15", "٢٠٢٤", "3.5", "10%", "1/2", "7", "1,000"],
            [" ", " ", " ", " ", " ", "\u{2009}", "\u{a0}", "  "],
            [", ", ". ", ": ", " - ", " (", ") ", "?!", "«"],
        ];
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        // A blank after most atoms, so that most are words.
        let kind = prop::sample::select(vec![0usize, 0, 0, 1, 1, 2, 2, 3, 4, 4, 4, 4, 4, 4, 5]);
        let style = prop::sample::select(vec![0u8, 0, 0, 0, 0, 0, 1, 2]);
        let fonts = std::cell::RefCell::new(FontStore::new());
        proptest!(config, |(
            atoms in prop::collection::vec((kind, 0usize..8, style), 3..60),
            width in prop::option::weighted(0.7, 120.0f32..800.0),
            justify in any::<bool>(),
        )| {
            // Atoms of one style in a row are one piece.
            let mut pieces: Vec<(String, u8)> = Vec::new();
            for (kind, at, style) in &atoms {
                let atom = ATOMS[*kind][*at];
                match pieces.last_mut() {
                    Some((text, last)) if last == style => text.push_str(atom),
                    _ => pieces.push((atom.to_string(), *style)),
                }
            }
            let styled: Vec<Styled> = pieces
                .iter()
                .map(|(text, style)| (text.as_str(), *style == 1, *style == 2))
                .collect();
            let mut unjudged = Unjudged::default();
            let off = order_off(&mut fonts.borrow_mut(), &styled, width, justify, &mut unjudged);
            prop_assert!(off.is_empty(), "{width:?} wide, justified {justify}, {styled:?}: {off:?}");
        });
    }

    /// The left margin and the width of the text as `layout_begin`
    /// computed them before the cap: what `column_geometry` answers
    /// where no cap applies.
    fn margins_with_no_cap(lines: bool, gutter: f32, viewport_width: f32) -> (f32, f32) {
        let right = metrics::MARGIN_RATIO * viewport_width;
        let margin = if lines { right.max(gutter) } else { right };
        (margin, (viewport_width - margin - right).max(50.0))
    }

    #[test]
    fn with_no_cap_the_margins_are_those_of_before_to_the_bit() {
        let bits = |(margin, width): (f32, f32)| (margin.to_bits(), width.to_bits());
        let widths = (0..=4000).map(|w| w as f32).chain([333.3, 1037.5, 7680.0]);
        for viewport in widths {
            for gutter in [0.0, 12.5, 60.0, 83.0, 400.0] {
                for lines in [false, true] {
                    let before = margins_with_no_cap(lines, gutter, viewport);
                    let at = format!("{viewport} wide, a room of {gutter}, lines {lines}");
                    assert_eq!(
                        bits(column_geometry(lines, gutter, None, viewport)),
                        bits(before),
                        "{at}"
                    );
                    // A cap that the text already fits changes nothing.
                    for cap in [before.1, before.1 + 0.5, 1e9] {
                        assert_eq!(
                            bits(column_geometry(lines, gutter, Some(cap), viewport)),
                            bits(before),
                            "{at}, a cap of {cap}"
                        );
                    }
                    if !lines {
                        assert_eq!(
                            bits(column_geometry(false, gutter, Some(60.0), viewport)),
                            bits(before),
                            "{at}: a rendered page has no cap"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_cap_narrower_than_the_text_centers_it() {
        // A page 1000 wide has margins of 80 and a text of 840.
        assert_eq!(
            column_geometry(true, 0.0, Some(600.0), 1000.0),
            (200.0, 600.0)
        );
        // Line numbers that need 120: the text is 800, and each side
        // takes half of the 200 the cap leaves.
        assert_eq!(
            column_geometry(true, 120.0, Some(600.0), 1000.0),
            (220.0, 600.0)
        );
        // The text is never under the 50 pixels of a page with no cap.
        assert_eq!(
            column_geometry(true, 0.0, Some(10.0), 1000.0),
            (475.0, 50.0)
        );
    }

    /// The rows each line of a file of lines takes, from the tops of the
    /// lines: the last line is left out, having no line under it.
    fn rows_of_lines(lay: &LayoutDoc, lines: usize) -> Vec<usize> {
        let seats: Vec<LineSeat> = (0..lines)
            .map(|line| lay.code_line_seat(0, line).unwrap())
            .collect();
        seats
            .windows(2)
            .map(|pair| {
                (crate::layout::length_f32(pair[1].y - pair[0].y) / pair[0].height).round() as usize
            })
            .collect()
    }

    #[test]
    fn a_column_of_n_characters_holds_n_characters_on_a_row() {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::new(PathBuf::from("."));
        let theme = Theme::default();
        let faces = [
            (Some("md"), false, "x"),
            (None, true, "x"),
            (Some("md"), false, "W"),
        ];
        for (size, zoom) in [
            (20.0, 1.0),
            (17.0, 1.25),
            (17.0, 1.1),
            (13.0, 0.9),
            (20.0, 2.3),
        ] {
            for chars in [40_usize, 70, 85, 120] {
                for (language, plain, letter) in faces {
                    let text = format!(
                        "{}\n{}\n{}\nend\n",
                        letter.repeat(chars),
                        letter.repeat(chars + 1),
                        "word ".repeat(chars),
                    );
                    let doc = if plain {
                        load::text_document(&text)
                    } else {
                        load::code_document(language, &text)
                    };
                    let mut cfg = ViewConfig {
                        body_family: CODE_FAMILY.to_string(),
                        body_size: size,
                        code_size: size,
                        zoom,
                        ..ViewConfig::default()
                    };
                    let (face, face_size) = line_face(&doc, &cfg);
                    let character = crate::layout::average_char(&mut fonts, face, face_size);
                    let cap = chars as f32 * character + crate::layout::COLUMN_SLACK;
                    cfg.column = Some(cap);
                    let viewport = 6000.0;
                    let lay = layout(&doc, &theme, &mut fonts, &mut media, &cfg, viewport);
                    let at = format!("{chars} characters at {size} and {zoom}, {letter}");
                    assert_eq!(
                        rows_of_lines(&lay, 4)[..2],
                        [1, 2],
                        "{at}: a line of the column's width is one row, a character more is two"
                    );
                    // Five characters a word: the words of a row hold
                    // the column's count at most.
                    let widest = lay
                        .runs
                        .iter()
                        .map(|run| run.x + run.width)
                        .fold(0.0, f32::max);
                    let left = lay.code_line_seat(0, 0).unwrap().x;
                    assert!(widest <= left + cap, "{at}: a row ends at {widest}");
                    assert!(
                        (viewport - left - cap - left).abs() < 0.01,
                        "{at}: the text starts at {left}, as far from the left as it ends from the right"
                    );
                }
            }
        }
    }

    #[test]
    fn a_rendered_page_keeps_its_width_whatever_the_cap() {
        let doc = markdown::parse("# Title\n\nSome text of a page.\n\n```rust\nlet a = 1;\n```\n");
        let mut fonts = FontStore::new();
        let mut media = MediaCache::new(PathBuf::from("."));
        let theme = Theme::default();
        let without = layout(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            1000.0,
        );
        let cfg = ViewConfig {
            column: Some(300.0),
            ..ViewConfig::default()
        };
        let with = layout(&doc, &theme, &mut fonts, &mut media, &cfg, 1000.0);
        assert_eq!(without.runs, with.runs);
        assert_eq!(without.rects, with.rects);
    }

    /// Measures other than the standard ones: a row twice as high as
    /// its text, and each gap doubled.
    const LOOSE: metrics::Measures = metrics::Measures {
        line: 2.0,
        gap: 2.0,
    };

    fn loose() -> ViewConfig {
        ViewConfig {
            measures: LOOSE,
            ..ViewConfig::default()
        }
    }

    fn lay_with(doc: &Document, cfg: &ViewConfig) -> LayoutDoc {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let mut lay = layout(
            doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            cfg,
            800.0,
        );
        lay.index_more();
        lay
    }

    fn near(found: DocY, expected: f32, what: &str) {
        assert!(
            (found - DocY::from(expected)).abs() < 0.01,
            "{what}: {found} against {expected}"
        );
    }

    #[test]
    fn a_layout_follows_the_measures_of_its_settings() {
        let cfg = loose();
        let size = cfg.body_size;

        // The rows of a paragraph, and the space between two blocks.
        let text = format!("{}\n\nSecond.\n\n# Title\n", "word ".repeat(80));
        let doc = markdown::parse(text.as_str());
        let l = lay_with(&doc, &cfg);
        assert_eq!(l.measures(), LOOSE);
        let mut rows: Vec<DocY> = l
            .runs
            .iter()
            .filter(|r| r.block == 0)
            .map(|r| r.y)
            .collect();
        rows.dedup();
        assert!(rows.len() > 2, "the paragraph wraps");
        for pair in rows.windows(2) {
            near(pair[1] - pair[0], 2.0 * size, "a row of a paragraph");
        }
        let second = run_y(&l, &doc, "Second.");
        near(
            second - rows[rows.len() - 1],
            (2.0 + 2.0 * 0.35 + 2.0 * 0.75) * size,
            "from a paragraph to the next",
        );
        near(
            run_y(&l, &doc, "Title") - second,
            (2.0 + 2.0 * 0.35) * size + 2.0 * 1.5 * (2.0 * size),
            "from a paragraph to a first level heading",
        );

        // A block as high as one row, and the box of a missing picture.
        let doc = markdown::parse(
            "$$\nx\n$$\n\n<div style=\"page-break-after: always\"></div>\n\nText ![gone](gone.png) after.\n",
        );
        let l = lay_with(&doc, &cfg);
        let mut one_row = 0;
        for (index, block) in doc.blocks.iter().enumerate() {
            if matches!(
                block.kind,
                BlockKind::MathBlock { .. } | BlockKind::PageBreak
            ) {
                let span = l.block_span(index).expect("a placed block");
                near(span.end - span.start, 2.0 * size, "a block of one row");
                one_row += 1;
            }
        }
        assert_eq!(one_row, 2, "a formula and a page break");
        let image = &l.images[0];
        near(
            DocY::from(image.height),
            2.0 * size,
            "the box of a missing picture",
        );
        let label = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r) == "gone")
            .expect("the label of the box");
        near(label.y - image.y, 0.0, "the label in its box");
        near(
            DocY::from(label.line_height),
            2.0 * size,
            "the line box of a side text",
        );

        // The box of a task, in the middle of its row.
        let doc = markdown::parse("- [ ] A task\n");
        let l = lay_with(&doc, &cfg);
        let top = run_y(&l, &doc, "A task");
        let hit = |y: f32| (0..400).any(|x| l.checkbox_at(x as f32, top + DocY::from(y)).is_some());
        assert!(
            hit(1.4 * size),
            "the box reaches low in a row of twice the size"
        );
        assert!(!hit(0.3 * size), "and starts lower than in a standard row");

        // The rule above the notes.
        let doc = markdown::parse("Body[^a].\n\n[^a]: The note.\n");
        let l = lay_with(&doc, &cfg);
        let body = l
            .runs
            .iter()
            .find(|r| r.block == 0 && r.rise == 0.0)
            .expect("the body's text")
            .y;
        let rule = l
            .rects
            .iter()
            .find(|r| r.height == 1.0)
            .expect("the rule above the notes");
        near(
            rule.y - body,
            (2.0 + 2.0 * 0.35 + 2.0 * 0.75) * size,
            "from the text to the rule above the notes",
        );

        // The rows of a file of lines.
        let doc = lines_file("measures.rs", 30, 0);
        let l = lay_with(&doc, &cfg);
        let code = cfg.code_size;
        let first = l.code_line_seat(0, 0).expect("the first line");
        let second = l.code_line_seat(0, 1).expect("the second line");
        near(second.y - first.y, 2.0 * code, "a row of a code file");
        near(
            DocY::from(first.height),
            2.0 * code,
            "the height of a line's seat",
        );
        assert!(
            l.runs.iter().all(|r| r.line_height == 2.0 * r.size),
            "the line box of each run of a code file"
        );
    }

    /// The small spaces of a page follow the factor of the gaps, as the
    /// space around a block does: between two list items, under the
    /// title of an alert, under a row of a formula or of a picture
    /// inside a paragraph, and above and under the text of a table's
    /// row.
    #[test]
    fn the_small_gaps_and_the_rows_of_a_table_follow_the_gap() {
        let cfg = loose();
        let size = cfg.body_size;

        // From a list item to the next: a row, the space under a block
        // and the small gap.
        let doc = markdown::parse("- First\n- Second\n");
        let l = lay_with(&doc, &cfg);
        near(
            run_y(&l, &doc, "Second") - run_y(&l, &doc, "First"),
            (2.0 + 2.0 * 0.35 + 2.0 * 0.25) * size,
            "from a list item to the next",
        );

        // From the title of an alert to its text: a row and the small
        // gap.
        let doc = markdown::parse("> [!NOTE]\n> Inside.\n");
        let l = lay_with(&doc, &cfg);
        near(
            run_y(&l, &doc, "Inside.") - run_y(&l, &doc, "Note"),
            (2.0 + 2.0 * 0.25) * size,
            "from the title of an alert to its text",
        );

        // A row of a table: a row of text, with its pad above and
        // under it.
        let doc = markdown::parse("| a | b |\n|---|---|\n| c | d |\n");
        let l = lay_with(&doc, &cfg);
        assert_eq!(l.table_rows.len(), 2, "a header and a row");
        for row in &l.table_rows {
            near(
                row.bottom - row.top,
                2.0 * size + 2.0 * (2.0 * 6.0),
                "a row of a table",
            );
        }
        near(
            run_y(&l, &doc, "c") - l.table_rows[1].top,
            2.0 * 6.0,
            "the text of a row under its pad",
        );

        // Inside a paragraph, what follows a row of a formula or of a
        // picture is one small gap lower when the factor is 2 than
        // when it is 1, the rows being the same.
        let firm = ViewConfig {
            measures: metrics::Measures {
                line: 2.0,
                gap: 1.0,
            },
            ..ViewConfig::default()
        };
        let lowest = |l: &LayoutDoc| {
            let runs = l.runs.iter().map(|r| r.y);
            let images = l.images.iter().map(|i| i.y);
            runs.chain(images).fold(DocY::MIN, DocY::max)
        };
        // A formula too wide for the line it follows takes a row of
        // its own, as wide as the column, and the text after it goes
        // under it.
        let formula = format!("Sum ${}c$ and more.\n", "a+b+".repeat(20));
        for (what, text) in [
            ("the text after a formula's row", formula.as_str()),
            (
                "the text after a picture's row",
                "<img src=\"gone.png\" width=\"700\"> and more.\n",
            ),
            (
                "a picture's row after a picture's row",
                "<img src=\"gone.png\" width=\"700\"> <img src=\"lost.png\" width=\"700\">\n",
            ),
        ] {
            let doc = markdown::parse(text);
            let one = lowest(&lay_with(&doc, &firm));
            let two = lowest(&lay_with(&doc, &cfg));
            near(two - one, 0.25 * size, what);
        }
    }

    /// The first lines of a pass are shaped by the pool's workers, which
    /// are given the row's height with each line.
    #[test]
    fn the_pool_s_workers_shape_in_the_rows_of_the_settings() {
        let cfg = loose();
        let doc = lines_file("measures-pool.rs", 200, 0);
        let serial = lay_with(&doc, &cfg);
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let pool = std::sync::Arc::new(crate::layout::pool::ShapePool::new(2, &fonts.seed()));
        let (mut pooled, mut pass) = layout_begin(&doc, &cfg, 800.0);
        pass.attach_pool(std::sync::Arc::clone(&pool));
        // A slice that has ended seeds the workers and places nothing.
        layout_more(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &cfg,
            &mut pooled,
            &mut pass,
            Some(Instant::now()),
        );
        let seeded = 4 * pool.width();
        let waited = Instant::now();
        while pool.completed() < seeded {
            assert!(
                waited.elapsed() < Duration::from_secs(30),
                "the workers shape"
            );
            std::thread::yield_now();
        }
        layout_more(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &cfg,
            &mut pooled,
            &mut pass,
            None,
        );
        assert_eq!(serial.runs, pooled.runs);
        assert_eq!(serial.height, pooled.height);
    }

    #[test]
    fn the_pointer_reads_a_row_at_the_layout_s_height() {
        let cfg = loose();
        let doc = markdown::parse(
            "A [link](https://example.com) and HTML.\n\n*[HTML]: Hyper Text Markup Language\n\n<details>\n<summary>More</summary>\n\nHidden.\n\n</details>\n",
        );
        let l = lay_with(&doc, &cfg);
        let run_of = |text: &str| {
            l.runs
                .iter()
                .find(|r| l.run_text(&doc, r) == text)
                .unwrap_or_else(|| panic!("no run shows {text:?}"))
        };
        // Low in the row, under where a standard row ends.
        let low = DocY::from(1.8 * cfg.body_size);
        let link = run_of("link");
        assert_eq!(
            l.link_at(&doc, link.x + 2.0, link.y + low),
            Some("https://example.com")
        );
        let word = run_of("HTML");
        assert_eq!(
            l.abbr_at(&doc, word.x + 2.0, word.y + low),
            Some("Hyper Text Markup Language")
        );
        let summary = run_of("More");
        assert!(l
            .summary_at(&doc, summary.x + 2.0, summary.y + low)
            .is_some());
    }

    #[test]
    fn the_index_holds_a_run_over_the_whole_of_its_row() {
        let doc = lines_file("measures-index.rs", 600, 0);
        let l = lay_with(&doc, &loose());
        for (index, run) in l.runs.iter().enumerate() {
            let y = run.y + DocY::from(1.9 * run.size);
            let (head, tail) = l.runs_in(y, y);
            assert!(
                head.contains(&index) || tail.contains(&index),
                "the run at {} is not found at {y}",
                run.y
            );
        }
    }

    /// A buffer that shapes one line to read its advances and its
    /// direction is given the standard row, whatever the measures of the
    /// layout (`shape_text_data` in the pool, `shape_text` in the
    /// selection, `reserve` in the line numbers): the height of a row
    /// changes none of what such a buffer answers.
    #[test]
    fn the_height_of_a_row_changes_no_advance() {
        let mut fonts = FontStore::new();
        let texts = [
            "A plain line, with a tab\tin it.",
            "مرحبا بالعالم 123 abc",
            "שלום עולם and English",
            "fi ffi é \u{1F469}\u{200D}\u{1F469}\u{200D}\u{1F467} 12.5",
        ];
        for family in [BODY_FAMILY, CODE_FAMILY] {
            for text in texts {
                for size in [9.0_f32, 20.0, 27.5] {
                    let mut shaped = |row: f32| {
                        let mut buffer =
                            Buffer::new(&mut fonts.font_system, Metrics::new(size, row));
                        buffer.set_size(&mut fonts.font_system, None, None);
                        let attrs = Attrs::new().family(Family::Name(family));
                        buffer.set_text(
                            &mut fonts.font_system,
                            &crate::style::fonts::shapable(text),
                            &attrs,
                            Shaping::Advanced,
                            None,
                        );
                        buffer.shape_until_scroll(&mut fonts.font_system, false);
                        buffer
                            .layout_runs()
                            .map(|line| {
                                let glyphs: Vec<_> = line
                                    .glyphs
                                    .iter()
                                    .map(|g| {
                                        (
                                            g.glyph_id,
                                            g.font_id,
                                            g.x.to_bits(),
                                            g.w.to_bits(),
                                            g.start,
                                            g.end,
                                            g.level,
                                        )
                                    })
                                    .collect();
                                (line.rtl, line.line_w.to_bits(), glyphs)
                            })
                            .collect::<Vec<_>>()
                    };
                    let standard = shaped(metrics::Measures::STANDARD.row(size));
                    assert!(!standard.is_empty(), "{text:?} is shaped");
                    for line in [0.8, 2.0, 3.0] {
                        assert_eq!(
                            standard,
                            shaped(line * size),
                            "{text:?} in {family} at {size}, in a row of {line}"
                        );
                    }
                }
            }
        }
    }
}
