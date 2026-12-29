//! Document model: the visual-free representation every later stage consumes.

use std::num::NonZeroU32;
use std::ops::Range;
use std::sync::Arc;

use crate::doc::frontmatter::FrontMatter;
use crate::style::highlight::SyntaxRole;

#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub blocks: Vec<Block>,
    /// The text the document was parsed from; block and span ranges index
    /// into it. Markdown copy slices it directly. Shared with the parse
    /// and highlight workers, which clone the `Arc`, never the text.
    /// For a book this is the synthetic source: the chapters' text in
    /// spine order, built by the walker, no markup in it.
    pub source: Arc<str>,
    /// The `<details>` regions, indexed by the group id blocks carry.
    pub details: Vec<DetailsGroup>,
    /// The expansions of the document's abbreviations, in the order the
    /// spans index them.
    pub abbreviations: Vec<String>,
    /// A book's `dc:title`, shown in the window title; None for files.
    pub title: Option<String>,
    /// A book's anchor map: `path` and `path#id` to source offsets, the
    /// chapters and every element id. Links and the TOC resolve through
    /// it; a delivery replaces it whole. Empty for files.
    pub anchors: std::collections::HashMap<String, usize>,
    /// The key position memory files a book under: `dc:identifier`, or
    /// the canonical path when the metadata has none. None for files.
    pub book_id: Option<String>,
    /// True for code and unknown files, whose single block is the whole
    /// source. Layout shows such a page as code, not as a page
    /// containing code: the block draws without its panel.
    pub code_file: bool,
    /// True for plain text files. Their rows are uniform: blank lines
    /// are real rows inside the blocks, and layout adds no gap between
    /// blocks.
    pub plain_file: bool,
    /// True for comic books, whose blocks are all page images; layout
    /// places them by the comic display state instead of the text flow.
    pub comic_file: bool,
}

impl Default for Document {
    fn default() -> Document {
        Document {
            blocks: Vec::new(),
            source: Arc::from(""),
            details: Vec::new(),
            abbreviations: Vec::new(),
            title: None,
            anchors: std::collections::HashMap::new(),
            book_id: None,
            code_file: false,
            plain_file: false,
            comic_file: false,
        }
    }
}

/// One `<details>` region. Blocks name their innermost group; nesting
/// nests through `parent`.
#[derive(Debug, Clone, PartialEq)]
pub struct DetailsGroup {
    pub parent: Option<u16>,
    pub open: bool,
}

impl Document {
    /// Whether layout shows this block: every enclosing details group
    /// open. A summary row carries its enclosing group, not its own, so
    /// the toggle of a closed group stays visible.
    pub fn block_visible(&self, index: usize) -> bool {
        let mut chain = self.blocks[index].details;
        while let Some(g) = chain {
            let group = &self.details[g as usize];
            if !group.open {
                return false;
            }
            chain = group.parent;
        }
        true
    }

    /// Flips one group's fold state.
    pub fn toggle_details(&mut self, group: u16) {
        let g = &mut self.details[group as usize];
        g.open = !g.open;
    }

    /// Flips a task checkbox in place, the rendered page's one
    /// permitted edit: one byte of source, space for x, and the
    /// marker's flag. Length-preserving, so no offset in the model
    /// moves. Answers the splice applied, for the ledger and the undo
    /// stack; None when the block is not a task item or the source
    /// under the marker is not a box.
    pub fn flip_task(&mut self, block: usize) -> Option<(Range<usize>, &'static str)> {
        let BlockKind::ListItem {
            marker: Marker::Task { checked, marker },
            ..
        } = &mut self.blocks.get_mut(block)?.kind
        else {
            return None;
        };
        let seat = *marker;
        if !matches!(self.source.get(seat..seat + 3), Some("[ ]" | "[x]" | "[X]")) {
            return None;
        }
        let text = if *checked { " " } else { "x" };
        *checked = !*checked;
        let mut source = String::with_capacity(self.source.len());
        source.push_str(&self.source[..seat + 1]);
        source.push_str(text);
        source.push_str(&self.source[seat + 2..]);
        self.source = source.into();
        Some((seat + 1..seat + 2, text))
    }

    /// The block holding a source offset: the last one starting at or
    /// before it. Book anchors resolve to blocks through this.
    pub fn block_at_offset(&self, offset: usize) -> Option<usize> {
        let after = self.blocks.partition_point(|b| b.range.start <= offset);
        match after.checked_sub(1) {
            Some(block) => Some(block),
            // An offset before the first block's content (a heading
            // marker, front matter) belongs to the document head; a
            // saved top position must land at the top, not nowhere.
            None if !self.blocks.is_empty() => Some(0),
            None => None,
        }
    }

    /// Whether the document is one code block: a code file, a text
    /// file, a preview of some of their rows, or a page that is one
    /// fence. Such a document can hold one line of hundreds of megabytes,
    /// so what the page asks at each frame must not read a line of it
    /// to its ends.
    pub fn is_one_code_block(&self) -> bool {
        matches!(
            &self.blocks[..],
            [Block {
                kind: BlockKind::CodeBlock { .. },
                ..
            }]
        )
    }

    /// Whether justification applies: prose documents, markdown and
    /// books. Code and text files are line-oriented and ignore the
    /// setting everywhere it is read.
    pub fn justifiable(&self) -> bool {
        !self.code_file && !self.plain_file
    }

    /// Every image address in the document, block images and the ones
    /// spans carry, in document order, repeats included.
    pub fn image_sources(&self) -> Vec<&str> {
        fn from_spans(spans: &[Span]) -> impl Iterator<Item = &str> {
            spans
                .iter()
                .filter_map(|span| span.image.as_ref().map(|image| image.src.as_str()))
        }
        let mut sources = Vec::new();
        for block in &self.blocks {
            match &block.kind {
                BlockKind::Heading { spans, .. }
                | BlockKind::Paragraph { spans }
                | BlockKind::ListItem { spans, .. }
                | BlockKind::FootnoteDef { spans, .. }
                | BlockKind::Summary { spans, .. } => sources.extend(from_spans(spans)),
                BlockKind::Table { header, rows, .. } => {
                    for cell in header.iter().chain(rows.iter().flatten()) {
                        sources.extend(from_spans(cell));
                    }
                }
                BlockKind::Image { path, .. } => sources.push(path.as_str()),
                _ => {}
            }
        }
        sources
    }

    /// Opens every closed group enclosing a block, answering whether
    /// anything changed. Navigation into a folded region calls this
    /// before scrolling there.
    pub fn reveal(&mut self, block: usize) -> bool {
        let mut chain = self.blocks[block].details;
        let mut changed = false;
        while let Some(g) = chain {
            let group = &mut self.details[g as usize];
            if !group.open {
                group.open = true;
                changed = true;
            }
            chain = group.parent;
        }
        changed
    }
}

/// Slices a model range out of the source. Model offsets are `u32` bytes
/// created at shaper cluster boundaries or newline splits; the asserts
/// catch any seam that lets one land inside a multi-byte character.
pub(crate) fn slice<'a>(source: &'a str, range: &Range<u32>) -> &'a str {
    let (start, end) = (range.start as usize, range.end as usize);
    debug_assert!(
        source.is_char_boundary(start) && source.is_char_boundary(end),
        "model range {start}..{end} off a char boundary"
    );
    &source[start..end]
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// 0 when the block is not inside a blockquote.
    pub quote_depth: u8,
    /// Set when the enclosing quote is a GitHub alert.
    pub alert: Option<AlertKind>,
    /// Byte range of the block's content in `Document::source`. Line-prefix
    /// markers (`#`, `>`, list bullets) may sit before `start` on the same
    /// line; empty when the block has no source form.
    pub range: Range<usize>,
    /// Set inside `<p align="center">` or `<div align="center">`.
    pub centered: bool,
    /// Set inside `<p align="right">` or `<div align="right">`: the
    /// block's lines end at the content's right edge.
    pub right: bool,
    /// Set inside `<p align="left">` or `<div align="left">`: the
    /// block's lines start at the content's left edge, whatever the
    /// direction of the text. At most one of the three is set, the word
    /// of the innermost block that carries one.
    pub left: bool,
    /// Innermost enclosing `<details>` group; a summary row carries the
    /// group enclosing its own, being the toggle.
    pub details: Option<u16>,
    pub kind: BlockKind,
}

impl Block {
    pub fn plain(kind: BlockKind) -> Self {
        Block {
            quote_depth: 0,
            alert: None,
            range: 0..0,
            centered: false,
            right: false,
            left: false,
            details: None,
            kind,
        }
    }

    /// Where the block's lines go in the room the content width leaves
    /// them: 0.0 the left edge, 0.5 the middle, 1.0 the right edge.
    /// `None` leaves every line where its direction put it.
    pub fn align_factor(&self) -> Option<f32> {
        if self.centered {
            Some(0.5)
        } else if self.right {
            Some(1.0)
        } else if self.left {
            Some(0.0)
        } else {
            None
        }
    }
}

/// Whether a character is a space a text writes on purpose: one of
/// Unicode's space separators other than the plain space. They are the
/// no-break spaces, the spaces of a fixed width from the en quad to the
/// hair space, and the ideographic space. HTML does not fold them into
/// its blanks, and the search of a page takes each for a space.
pub fn space_separator(c: char) -> bool {
    matches!(
        c,
        '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// The alignment of a table column, from the marks of the separator
/// row: `:---` left, `:---:` center, `---:` right, `---` none.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ColumnAlign {
    Auto,
    Left,
    Center,
    Right,
}

/// The rows of a table, with where the spans of each row start among
/// the spans of the rows. A run of a table names its span by its place
/// in that chain, and each reader of the run asks for the span: the
/// start of a row finds it without a walk from the first cell.
///
/// The starts are made with the rows. The rows are read as a slice,
/// and no row or cell is added, removed or resized after, so the
/// starts are those of the rows. Two boxed slices: a block is no
/// bigger for the starts.
#[derive(Debug, Clone, PartialEq)]
pub struct TableRows {
    rows: Box<[Vec<Vec<Span>>]>,
    /// The count of the spans in the rows before each row.
    starts: Box<[usize]>,
}

impl TableRows {
    pub fn new(rows: Vec<Vec<Vec<Span>>>) -> TableRows {
        let mut count = 0;
        let starts = rows
            .iter()
            .map(|row| {
                let start = count;
                count += row.iter().map(Vec::len).sum::<usize>();
                start
            })
            .collect();
        TableRows {
            rows: rows.into_boxed_slice(),
            starts,
        }
    }

    /// The span at a place in the chain of the rows' spans, None past
    /// the last one.
    pub fn span(&self, at: usize) -> Option<&Span> {
        // A row with no span starts where the next row does, so the row
        // of a span is the last one that starts at or before its place.
        let row = self
            .starts
            .partition_point(|&start| start <= at)
            .checked_sub(1)?;
        self.rows[row].iter().flatten().nth(at - self.starts[row])
    }

    /// Each span of the rows, for a change of its text.
    pub(crate) fn spans_mut(&mut self) -> impl Iterator<Item = &mut Span> {
        self.rows.iter_mut().flatten().flatten()
    }
}

impl std::ops::Deref for TableRows {
    type Target = [Vec<Vec<Span>>];

    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BlockKind {
    Heading {
        level: u8,
        spans: Vec<Span>,
        anchor: String,
    },
    Paragraph {
        spans: Vec<Span>,
    },
    CodeBlock {
        language: Option<String>,
        lines: CodeBody,
        /// One vector of styled ranges per line, computed at load.
        highlights: Vec<Vec<(Range<usize>, SyntaxRole)>>,
        /// The exact sweep's contiguous verified progress in lines.
        /// Speculative folds grow `highlights` without moving it, so
        /// row count is not a progress measure; this is.
        exact: usize,
    },
    ListItem {
        marker: Marker,
        depth: u8,
        spans: Vec<Span>,
    },
    Table {
        header: Vec<Vec<Span>>,
        rows: TableRows,
        /// One per column, from the marks of the separator row; empty for
        /// a table without marks, such as an HTML table.
        aligns: Vec<ColumnAlign>,
    },
    Rule,
    Image {
        path: String,
        alt: String,
    },
    FootnoteDef {
        /// The label as written, `[^label]`; the link and anchor target.
        label: String,
        /// The number shown, in order of first use in the document.
        number: u32,
        /// A paragraph after the definition's first: it indents under the
        /// number and draws no marker of its own.
        continued: bool,
        spans: Vec<Span>,
    },
    MathBlock {
        tex: String,
    },
    /// The front matter of a markdown file. A place in it is a line of
    /// the block and a byte in that line, whatever the page shows.
    Frontmatter(FrontMatter),
    /// The visible toggle row of a `<details>` region.
    Summary {
        spans: Vec<Span>,
        group: u16,
    },
    /// The seam before a book chapter: extra space in layout, a forced
    /// page break in export. `spine` is the index of the chapter that
    /// follows; the first chapter carries no marker.
    ChapterBreak {
        spine: usize,
    },
    /// A page break the writer asked for: the PDF export starts a new
    /// page here, the screen shows a dashed line. Written as an HTML
    /// block whose style carries a page break, or as `\newpage`,
    /// `\pagebreak` or `\clearpage` alone on a line.
    PageBreak,
}

/// A code block's lines as byte ranges. The ranges index the document
/// source when the body survived parsing verbatim, which code files and
/// fenced blocks at the margin always do. An indented block strips its
/// indent, and a fenced block inside a list item or a quote strips the
/// indent or the mark of each line, so the normalized body is owned and
/// the ranges index it instead.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CodeBody {
    // Boxed whole, so that a block is no bigger for the source lines an
    // owned body keeps.
    owned: Option<Box<OwnedBody>>,
    lines: Vec<Range<u32>>,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct OwnedBody {
    text: Box<str>,
    /// Where the source line of each line starts, when the parser could
    /// tell: a start per line, or empty.
    source_lines: Vec<u32>,
}

impl CodeBody {
    /// Lines slicing the source directly.
    pub(crate) fn verbatim(lines: Vec<Range<u32>>) -> CodeBody {
        CodeBody { owned: None, lines }
    }

    /// Lines over an owned body; ranges index the body.
    pub fn from_text(text: &str) -> CodeBody {
        let base = text.as_ptr() as usize;
        let mut lines: Vec<Range<u32>> = text
            .lines()
            .map(|line| {
                let start = (line.as_ptr() as usize - base) as u32;
                start..start + line.len() as u32
            })
            .collect();
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        CodeBody {
            owned: Some(Box::new(OwnedBody {
                text: text.into(),
                source_lines: Vec::new(),
            })),
            lines,
        }
    }

    /// Records where the source line of each line of an owned body
    /// starts, so that `row_at` answers for it. Kept only with a start
    /// per line.
    pub(crate) fn placed(mut self, source_lines: Vec<u32>) -> CodeBody {
        if let Some(owned) = self.owned.as_mut() {
            if source_lines.len() == self.lines.len() {
                owned.source_lines = source_lines;
            }
        }
        self
    }

    /// Whether `row_at` can answer for an offset inside the body: always
    /// for a verbatim body, and for an owned one whose source lines the
    /// parser recorded.
    pub fn has_rows(&self) -> bool {
        self.owned
            .as_ref()
            .is_none_or(|owned| !owned.source_lines.is_empty())
    }

    fn owned_text(&self) -> Option<&str> {
        self.owned.as_ref().map(|owned| &*owned.text)
    }

    /// The lines of `range` as a body of their own, line 0 the range's
    /// first: what a job off the window's thread carries when it reads
    /// a few lines of a big file, in place of the whole line table.
    pub fn window(&self, range: Range<usize>) -> CodeBody {
        let range = range.start.min(self.lines.len())..range.end.min(self.lines.len());
        let owned = self.owned.as_ref().map(|owned| {
            Box::new(OwnedBody {
                text: owned.text.clone(),
                source_lines: if owned.source_lines.is_empty() {
                    Vec::new()
                } else {
                    owned.source_lines[range.clone()].to_vec()
                },
            })
        });
        CodeBody {
            owned,
            lines: self.lines[range].to_vec(),
        }
    }

    /// A body of one line, the source bytes `bytes`: some pieces of a
    /// very long line, for a preview of them. The body reads its lines
    /// in the source.
    pub fn part(&self, bytes: Range<usize>) -> CodeBody {
        debug_assert!(self.is_verbatim());
        CodeBody::verbatim(std::iter::once(bytes.start as u32..bytes.end as u32).collect())
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn is_verbatim(&self) -> bool {
        self.owned.is_none()
    }

    pub fn line<'a>(&'a self, source: &'a str, index: usize) -> &'a str {
        let base = self.owned_text().unwrap_or(source);
        slice(base, &self.lines[index])
    }

    /// The length of a line in bytes.
    pub fn line_len(&self, index: usize) -> usize {
        self.lines[index].len()
    }

    /// The line an offset falls on: the last line starting at or before
    /// it, its line break included, and the last line past the end;
    /// None for a body without lines. The offset is a source offset for
    /// a verbatim body, an offset into its own text for an owned one.
    pub fn line_at(&self, offset: usize) -> Option<usize> {
        self.lines
            .partition_point(|range| range.start as usize <= offset)
            .checked_sub(1)
    }

    /// The source byte range of a line, only when the body slices the
    /// source directly; the ranges of an owned body index its own text.
    pub fn line_range(&self, index: usize) -> Option<Range<usize>> {
        if self.owned.is_some() {
            return None;
        }
        let range = self.lines.get(index)?;
        Some(range.start as usize..range.end as usize)
    }

    /// Where the source line of a line starts: the line itself for a
    /// verbatim body, and for an owned one the source line the parser
    /// recorded, with the indent or the mark it stripped.
    pub fn line_start(&self, index: usize) -> Option<usize> {
        match &self.owned {
            None => self.lines.get(index).map(|range| range.start as usize),
            Some(owned) => owned.source_lines.get(index).map(|start| *start as usize),
        }
    }

    /// The row holding source offset `offset`: the last line starting
    /// at or before it, so an offset on a line's break belongs to that
    /// line; past the final newline, the row the caret opens there,
    /// one after the last line, which an empty file is too. An owned
    /// body answers by the source lines the parser recorded, and None
    /// without them.
    pub fn row_at(&self, source: &str, offset: usize) -> Option<usize> {
        if let Some(owned) = &self.owned {
            return owned
                .source_lines
                .partition_point(|start| *start as usize <= offset)
                .checked_sub(1);
        }
        let after_last = match self.lines.last() {
            None => true,
            Some(last) => offset > last.end as usize && source.ends_with('\n'),
        };
        if after_last {
            return Some(self.lines.len());
        }
        self.lines
            .partition_point(|line| line.start as usize <= offset)
            .checked_sub(1)
    }

    pub fn iter<'a>(&'a self, source: &'a str) -> impl Iterator<Item = &'a str> {
        let base = self.owned_text().unwrap_or(source);
        self.lines.iter().map(move |range| slice(base, range))
    }

    /// Splices a verbatim body after an edit: `old_lines` of the body
    /// were replaced by `new_lines` of the already-edited `source`, and
    /// the bytes past the touched region shifted by `delta`. Touched
    /// entries rebuild from the source, entries after shift; an edit
    /// reaching past the last entry rebuilds the suffix from the first
    /// touched line, trailing blank lines staying rows, since every line
    /// of a file is one. Declines on an owned body, whose ranges have no
    /// source coordinates to splice.
    pub fn splice(
        &mut self,
        source: &str,
        old_lines: Range<usize>,
        new_lines: Range<usize>,
        delta: isize,
    ) -> bool {
        if self.owned.is_some() {
            return false;
        }
        let len = self.lines.len();
        // Bytes before the first touched line are untouched by the
        // edit, so its recorded start still holds: one byte past the
        // previous entry's terminator.
        let from = old_lines.start.min(len);
        let start = if from == 0 {
            0
        } else {
            self.lines[from - 1].end as usize + 1
        };
        let start = start.min(source.len());
        // The pieces between terminators from `start`: `split` keeps
        // empty lines as real entries, which the region form needs.
        let scan = |region: &str| -> Vec<Range<u32>> {
            let mut at = start as u32;
            region
                .split('\n')
                .map(|piece| {
                    let range = at..at + piece.len() as u32;
                    at = range.end + 1;
                    range
                })
                .collect()
        };
        if old_lines.end >= len {
            // The edit reaches the last entry or past it (the phantom
            // line after a trailing terminator): rebuild the suffix.
            // The final piece after a closing terminator is that
            // phantom, never a row.
            let mut tail = scan(&source[start..]);
            if source.ends_with('\n') || start == source.len() {
                tail.pop();
            }
            self.lines.truncate(from);
            self.lines.append(&mut tail);
            return true;
        }
        // Mid-file: the touched region ends one terminator before the
        // next preserved entry's shifted start, so its pieces are
        // exactly the new touched lines.
        let next = (self.lines[old_lines.end].start as isize + delta) as usize;
        let pieces = scan(&source[start..next - 1]);
        debug_assert_eq!(
            pieces.len(),
            new_lines.len(),
            "the region holds the touched lines"
        );
        for range in &mut self.lines[old_lines.end..] {
            range.start = range.start.wrapping_add_signed(delta as i32);
            range.end = range.end.wrapping_add_signed(delta as i32);
        }
        self.lines.splice(old_lines, pieces);
        true
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Marker {
    Bullet,
    Number(u64),
    Task {
        checked: bool,
        /// Source offset of the three marker bytes, `[x]` or `[ ]`,
        /// which the rendered page's checkbox click flips.
        marker: usize,
    },
    /// Indented like an item but drawing no marker; definition bodies.
    None,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

/// Inline image carried by a span; the span text is the alt fallback.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct SpanImage {
    pub src: String,
    /// Pixel size from HTML attributes; None uses the natural size.
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Vertical script position of a span.
#[derive(Debug, PartialEq, Eq, Clone, Copy, Default)]
pub enum SpanScript {
    #[default]
    None,
    Sub,
    Sup,
    /// Reduced size on the unmoved baseline; `<small>`.
    Small,
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Span {
    /// Owned text when parsing transformed it away from the source slice
    /// (smart punctuation, entities, emoji shortcodes, stripped HTML,
    /// merges over gaps) and for synthesized spans; `None` when `range`
    /// slices the text out of the source, decided once by `seal`. Read
    /// through `text`.
    owned: Option<String>,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    /// Drawn under the baseline; `<u>` and `<ins>`.
    pub underline: bool,
    /// Highlight background behind the run; `<mark>`.
    pub mark: bool,
    pub code: bool,
    pub math: bool,
    /// A formula written as `$$...$$` where no block can stand (a table
    /// cell): set in display style.
    pub display: bool,
    pub script: SpanScript,
    /// Link target: a URL, a `#anchor`, or `footnote:<label>`.
    pub link: Option<String>,
    /// One past the index in `Document::abbreviations` of the expansion
    /// this text stands for, from a `*[label]: expansion` line; drawn
    /// with a dotted underline, the expansion shown on hover. An index
    /// and not the text: a span is the model's most numerous piece, and
    /// one expansion serves every occurrence of its word.
    pub abbr: Option<NonZeroU32>,
    /// Set when the span is an inline image flowing with the text. Boxed:
    /// a span is the model's most numerous piece and few carry an image.
    pub image: Option<Box<SpanImage>>,
    /// Byte range of the span's origin in `Document::source`. The slice may
    /// differ from the text when parsing transformed it; empty for
    /// synthesized spans.
    pub range: Range<u32>,
}

impl Default for Span {
    fn default() -> Span {
        Span {
            owned: Some(String::new()),
            bold: false,
            italic: false,
            strike: false,
            underline: false,
            mark: false,
            code: false,
            math: false,
            display: false,
            script: SpanScript::None,
            link: None,
            abbr: None,
            image: None,
            range: 0..0,
        }
    }
}

impl Span {
    pub fn plain(text: impl Into<String>) -> Self {
        Span {
            owned: Some(text.into()),
            ..Span::default()
        }
    }

    /// The display text: the source slice for a verbatim span, the owned
    /// text otherwise.
    pub fn text<'a>(&'a self, source: &'a str) -> &'a str {
        match &self.owned {
            Some(text) => text,
            None => slice(source, &self.range),
        }
    }

    /// True when `range` slices the display text out of the source.
    pub fn is_verbatim(&self) -> bool {
        self.owned.is_none()
    }

    /// The expansion of the abbreviation this span stands for, if any.
    pub fn abbr<'a>(&self, doc: &'a Document) -> Option<&'a str> {
        doc.abbreviations
            .get(self.abbr?.get() as usize - 1)
            .map(String::as_str)
    }

    pub(crate) fn set_text(&mut self, text: impl Into<String>) {
        self.owned = Some(text.into());
    }

    pub(crate) fn clear_text(&mut self) {
        self.owned = Some(String::new());
    }

    /// The text before `seal` decided ownership; the builder reads and
    /// merges through this, and every span still owns its text then.
    pub(crate) fn raw_text(&self) -> &str {
        self.owned.as_deref().unwrap_or_default()
    }

    pub(crate) fn raw_text_mut(&mut self) -> &mut String {
        self.owned.get_or_insert_with(String::new)
    }

    /// Drops the owned text when the source slice already carries it.
    /// One byte compare per span, once, when the document is complete.
    pub(crate) fn seal(&mut self, source: &str) {
        let sealed = self.owned.as_ref().is_some_and(|text| {
            !self.range.is_empty()
                && source
                    .get(self.range.start as usize..self.range.end as usize)
                    .is_some_and(|slice| slice == text.as_str())
        });
        if sealed {
            self.owned = None;
        }
    }
}

/// Seals every span of every block against the source.
pub(crate) fn seal_blocks(blocks: &mut [Block], source: &str) {
    for block in blocks {
        match &mut block.kind {
            BlockKind::Heading { spans, .. }
            | BlockKind::Paragraph { spans }
            | BlockKind::ListItem { spans, .. }
            | BlockKind::FootnoteDef { spans, .. }
            | BlockKind::Summary { spans, .. } => {
                for span in spans {
                    span.seal(source);
                }
            }
            BlockKind::Table { header, rows, .. } => {
                for span in header.iter_mut().flatten().chain(rows.spans_mut()) {
                    span.seal(source);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line an offset falls on: the last line starting at or before
    /// it, the line break included, and the last line past the end.
    #[test]
    fn the_line_of_an_offset_is_the_last_starting_at_or_before_it() {
        let body = CodeBody::from_text("ab\ncd");
        assert_eq!(body.line_at(0), Some(0));
        assert_eq!(
            body.line_at(2),
            Some(0),
            "the line break belongs to its line"
        );
        assert_eq!(body.line_at(3), Some(1));
        assert_eq!(body.line_at(4), Some(1));
        assert_eq!(body.line_at(99), Some(1), "past the end, the last line");
        assert_eq!(
            CodeBody::from_text("").line_at(0).is_some(),
            !CodeBody::from_text("").is_empty()
        );
    }

    /// The loader's construction over the edited source, the splice's
    /// referee: the text between line breaks, every line a row, and no
    /// row after a final line break.
    fn fresh(source: &str) -> Vec<Range<u32>> {
        let mut at = 0;
        let mut lines: Vec<Range<u32>> = source
            .split('\n')
            .map(|line| {
                let range = at..at + line.len() as u32;
                at = range.end + 1;
                range
            })
            .collect();
        if source.is_empty() || source.ends_with('\n') {
            lines.pop();
        }
        lines
    }

    fn body(source: &str) -> CodeBody {
        CodeBody::verbatim(fresh(source))
    }

    #[test]
    fn row_at_finds_the_row_of_an_offset_the_one_after_the_final_newline_too() {
        let source = "ab\n\ncd\n";
        let b = body(source);
        assert_eq!(b.row_at(source, 0), Some(0));
        assert_eq!(
            b.row_at(source, 2),
            Some(0),
            "the break belongs to its line"
        );
        assert_eq!(b.row_at(source, 3), Some(1), "a blank line is a line");
        assert_eq!(b.row_at(source, 4), Some(2));
        assert_eq!(b.row_at(source, 6), Some(2), "the end of the last line");
        assert_eq!(
            b.row_at(source, 7),
            Some(3),
            "after the final newline: the row the caret opens there"
        );
        let open = "ab";
        assert_eq!(
            body(open).row_at(open, 2),
            Some(0),
            "no final newline, no extra row"
        );
        assert_eq!(
            body("").row_at("", 0),
            Some(0),
            "an empty file is its first row"
        );
        assert_eq!(CodeBody::from_text("ab\n").row_at("ab\n", 0), None);
    }

    #[test]
    fn image_sources_come_from_blocks_and_from_spans_of_every_kind() {
        let doc = crate::doc::markdown::parse(
            "# Title ![h](https://x.tld/h.png)\n\n\
             Para ![p](https://x.tld/p.png) and ![l](local.png)\n\n\
             - item ![i](https://x.tld/i.png)\n\n\
             | a | b |\n|---|---|\n| ![c](https://x.tld/c.png) | d |\n\n\
             ![block](https://x.tld/b.png)\n\n\
             Note[^1]\n\n[^1]: foot ![f](https://x.tld/f.png)\n",
        );
        let mut sources = doc.image_sources();
        sources.sort_unstable();
        assert_eq!(
            sources,
            [
                "https://x.tld/b.png",
                "https://x.tld/c.png",
                "https://x.tld/f.png",
                "https://x.tld/h.png",
                "https://x.tld/i.png",
                "https://x.tld/p.png",
                "local.png",
            ]
        );
    }

    fn ranges(body: &CodeBody, source: &str) -> Vec<Range<u32>> {
        (0..body.len())
            .map(|i| {
                let r = body.line_range(i).expect("verbatim body");
                assert!(r.end <= source.len(), "range within the source");
                r.start as u32..r.end as u32
            })
            .collect()
    }

    #[test]
    fn justification_applies_to_prose_documents() {
        let md = crate::doc::markdown::parse("a paragraph of prose\n");
        assert!(md.justifiable(), "markdown prose justifies");
        let book = Document {
            book_id: Some("book".into()),
            ..Document::default()
        };
        assert!(book.justifiable(), "book prose justifies");
        let code = crate::doc::load::code_document(Some("rust"), "let a = 1;\n");
        assert!(!code.justifiable(), "a code file ignores the setting");
        let text = crate::doc::load::text_document("plain lines\n");
        assert!(!text.justifiable(), "a text file ignores the setting");
    }

    #[test]
    fn a_mid_line_edit_rebuilds_its_line_and_shifts_the_tail() {
        let mut b = body("aaa\nbbb\nccc\n");
        let edited = "aaa\nbxxbb\nccc\n";
        assert!(b.splice(edited, 1..2, 1..2, 2));
        assert_eq!(ranges(&b, edited), fresh(edited));
    }

    #[test]
    fn a_split_adds_a_line_in_place() {
        let mut b = body("aaa\nbbb\nccc\n");
        let edited = "aaa\nb\nbb\nccc\n";
        assert!(b.splice(edited, 1..2, 1..3, 1));
        assert_eq!(ranges(&b, edited), fresh(edited));
    }

    #[test]
    fn a_join_removes_a_line_in_place() {
        let mut b = body("aaa\nbbb\nccc\n");
        let edited = "aaabbb\nccc\n";
        assert!(b.splice(edited, 0..2, 0..1, -1));
        assert_eq!(ranges(&b, edited), fresh(edited));
    }

    #[test]
    fn an_edit_on_the_last_line_rebuilds_the_suffix() {
        let mut b = body("aaa\nbbb");
        let edited = "aaa\nbbbxx";
        assert!(b.splice(edited, 1..2, 1..2, 2));
        assert_eq!(ranges(&b, edited), fresh(edited));
    }

    #[test]
    fn typing_past_the_terminator_grows_a_row() {
        // The caret after a trailing newline stands on a line no entry
        // holds yet; the edit reaches past the vector and the suffix
        // rebuild adds the row.
        let mut b = body("aaa\n");
        let edited = "aaa\nbbb";
        assert!(b.splice(edited, 1..2, 1..2, 3));
        assert_eq!(ranges(&b, edited), fresh(edited));
    }

    #[test]
    fn a_trailing_blank_stays_a_row() {
        let mut b = body("aaa\n");
        let edited = "aaa\n\n";
        assert!(b.splice(edited, 1..2, 1..3, 1));
        assert_eq!(ranges(&b, edited), fresh(edited));
        assert_eq!(b.len(), 2, "the Enter at the end opened a row");
    }

    #[test]
    fn blank_rows_shift_through_an_edit_above_them() {
        let mut b = body("aaa\n\n\nccc\n\n");
        let edited = "aaaxx\n\n\nccc\n\n";
        assert!(b.splice(edited, 0..1, 0..1, 2));
        assert_eq!(ranges(&b, edited), fresh(edited));
    }

    #[test]
    fn an_edit_on_a_trailing_blank_line_rebuilds_the_suffix() {
        let mut b = body("aaa\n\n\n");
        assert_eq!(b.len(), 3, "the two blank lines are rows");
        let edited = "aaa\n\nx\n";
        assert!(b.splice(edited, 2..3, 2..3, 1));
        assert_eq!(ranges(&b, edited), fresh(edited));
    }

    #[test]
    fn an_owned_body_answers_rows_by_its_source_lines() {
        let body = CodeBody::from_text("a\nb\nc\n").placed(vec![10, 20, 30]);
        assert!(body.has_rows());
        assert_eq!(body.row_at("", 9), None, "before the first line");
        assert_eq!(body.row_at("", 10), Some(0));
        assert_eq!(body.row_at("", 19), Some(0), "anywhere on the line");
        assert_eq!(body.row_at("", 20), Some(1));
        assert_eq!(body.row_at("", 99), Some(2), "past the body, its last line");
        let short = CodeBody::from_text("a\nb\n").placed(vec![10]);
        assert!(!short.has_rows(), "a start per line, or none");
        assert_eq!(short.row_at("", 10), None);
        assert!(CodeBody::verbatim(vec![0..1, 2..3]).has_rows());
    }

    #[test]
    fn an_owned_body_declines_the_splice() {
        let mut b = CodeBody::from_text("aaa\nbbb\n");
        assert!(!b.splice("aaa\nbxbb\n", 1..2, 1..2, 1));
    }
}
