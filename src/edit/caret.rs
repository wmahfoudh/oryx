//! The caret: a source offset walked through the laid-out runs.
//!
//! The caret is a position in rendered text and steps only characters
//! that are on the page: a tab is one step, a multi-byte character is
//! one step, a line ending is crossed in one press. Milestone 1 covers
//! text and code files, where display bytes equal source bytes.

use crate::doc::model::{BlockKind, Document, Span};
use crate::layout::{length_f32, CodeRow, DocY, LayoutDoc, TextRef, TextRun};
use crate::style::fonts::FontStore;
use crate::style::highlight::LONG_LINE;
use crate::ui::selection::{self, ModelPos, Selection, MARKER_SPAN};
use std::ops::Range;

/// A caret anchored to a source byte offset. `goal` remembers the
/// preferred x while stepping vertically through shorter lines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Caret {
    pub offset: usize,
    pub goal: Option<f32>,
    /// Where a line wraps, one offset ends a row and starts the next
    /// one. True puts the caret on the row that ends there, where
    /// `End`, a vertical step or a click left it. False puts it on the
    /// row that starts there, and is the value at any other offset.
    pub row_end: bool,
}

/// The motion set: the bare keys, plus the document and word jumps
/// every editor puts on the Ctrl chords.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    DocStart,
    DocEnd,
    WordLeft,
    WordRight,
}

/// A character of a word: a letter, a digit, an underscore, a
/// combining mark, which belongs to the letter before it, or a zero
/// width joiner or non-joiner, which Persian, Kurdish, Urdu and the
/// Indic scripts write inside a word to shape its letters.
pub(crate) fn word_char(c: char) -> bool {
    use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
    c.is_alphanumeric()
        || c == '_'
        || matches!(c, '\u{200c}' | '\u{200d}')
        || c.general_category_group() == GeneralCategoryGroup::Mark
}

/// The last position a caret may stand on: the text's end, or the byte
/// before the final newline, which is a terminator and not a line.
fn last_offset(doc: &Document) -> usize {
    let len = doc.source.len();
    if doc.source.ends_with('\n') {
        len - 1
    } else {
        len
    }
}

/// The file's final newline is a terminator, not a line: stepping past
/// it would land on a row that does not exist, so the step holds.
fn clamp_final(doc: &Document, from: usize, target: usize) -> usize {
    if target == doc.source.len() && doc.source.ends_with('\n') {
        from
    } else {
        target
    }
}

/// An offset held inside the text: past the last position it becomes
/// the last position, inside a multi-byte character it steps back to
/// the character's start. An offset already on a boundary inside the
/// text is unchanged. Remembered offsets go through here, since the
/// file may have shrunk on disk since they were taken.
pub fn clamp(doc: &Document, offset: usize) -> usize {
    let mut at = offset.min(last_offset(doc));
    while !doc.source.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// A character that joins the run of the character before it rather
/// than starting one of its own: the zero width joiner and non-joiner,
/// and the combining marks (an accent, a variation selector, a keycap).
/// It takes the class of what it follows, so a joined emoji is one
/// symbol run and a Persian word with a non-joiner one word run. After
/// whitespace, or at the text's start, it stands on its own class.
pub(crate) fn attaches(c: char) -> bool {
    use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
    matches!(c, '\u{200c}' | '\u{200d}') || c.general_category_group() == GeneralCategoryGroup::Mark
}

/// The character an attaching one standing at `at` belongs to: the
/// last character before it that attaches to nothing, unless that is
/// whitespace. None when it stands on its own.
fn owner(text: &str, at: usize) -> Option<char> {
    text[..at]
        .chars()
        .rev()
        .find(|c| !attaches(*c))
        .filter(|c| !c.is_whitespace())
}

/// The class of the character at `at`, an attaching one answering its
/// owner's. None at the text's end.
pub(crate) fn class_at<C>(text: &str, at: usize, class: impl Fn(char) -> C) -> Option<C> {
    let c = text[at..].chars().next()?;
    Some(if attaches(c) {
        class(owner(text, at).unwrap_or(c))
    } else {
        class(c)
    })
}

/// The class of the character before `at`, an attaching one answering
/// its owner's. None at the text's start.
pub(crate) fn class_before<C>(text: &str, at: usize, class: impl Fn(char) -> C) -> Option<C> {
    let c = text[..at].chars().next_back()?;
    Some(if attaches(c) {
        class(owner(text, at - c.len_utf8()).unwrap_or(c))
    } else {
        class(c)
    })
}

/// The end of the run of class `run` that goes on at `at`: the
/// characters of that class, and the attaching ones, which belong to
/// the character before them.
pub(crate) fn class_run_end<C: PartialEq>(
    text: &str,
    at: usize,
    run: &C,
    class: impl Fn(char) -> C,
) -> usize {
    let mut pos = at;
    let mut after_space = text[..at]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    for c in text[at..].chars() {
        let own = !attaches(c) || after_space;
        if own && class(c) != *run {
            break;
        }
        after_space = c.is_whitespace();
        pos += c.len_utf8();
    }
    pos
}

/// The start of the run of class `run` that ends at `at`, the mirror
/// of `class_run_end`: attaching characters met on the way back join the run
/// with the character they belong to, or on their own class when that
/// is whitespace or the text's start.
pub(crate) fn class_run_start<C: PartialEq>(
    text: &str,
    at: usize,
    run: &C,
    class: impl Fn(char) -> C,
) -> usize {
    let mut pos = at;
    let mut pending = 0;
    let mut pending_first: Option<char> = None;
    for c in text[..at].chars().rev() {
        if attaches(c) {
            pending += c.len_utf8();
            pending_first = Some(c);
            continue;
        }
        if pending > 0 {
            let theirs = if c.is_whitespace() {
                pending_first.map(&class)
            } else {
                Some(class(c))
            };
            if theirs.is_some_and(|k| k == *run) {
                pos -= pending;
                pending = 0;
            } else {
                return pos;
            }
        }
        if class(c) != *run {
            return pos;
        }
        pos -= c.len_utf8();
    }
    if pending_first.is_some_and(|c| class(c) == *run) {
        pos -= pending;
    }
    pos
}

/// The symbol at `at`, or the one owning the attaching character at
/// `at` (`forward`), or the one before `at` (not `forward`), with the
/// characters attached to it, and through a zero width joiner the
/// symbol joined after it, again and again: the unit a double click on
/// a symbol selects, a joined emoji whole.
pub(crate) fn cluster(text: &str, at: usize, forward: bool) -> std::ops::Range<usize> {
    let owner_before = |at: usize| {
        text[..at]
            .char_indices()
            .rev()
            .find(|(_, c)| !attaches(*c))
            .map_or(0, |(i, _)| i)
    };
    let mut start = if forward && !text[at..].chars().next().is_some_and(attaches) {
        at
    } else {
        owner_before(at)
    };
    // Back through each joiner to the symbol it joins.
    loop {
        let attached: usize = text[..start]
            .chars()
            .rev()
            .take_while(|c| attaches(*c))
            .map(char::len_utf8)
            .sum();
        let joined = text[start - attached..start].contains('\u{200d}');
        if attached > 0 && joined && start > attached {
            start = owner_before(start - attached);
        } else {
            break;
        }
    }
    let mut end = start;
    let mut joined = true;
    for c in text[start..].chars() {
        if !attaches(c) && !joined {
            break;
        }
        joined = c == '\u{200d}';
        end += c.len_utf8();
    }
    start..end
}

/// The classes the word keys move by: a word character, whitespace,
/// a symbol.
fn word_kind(c: char) -> u8 {
    if c.is_whitespace() {
        1
    } else if word_char(c) {
        0
    } else {
        2
    }
}

/// The next word boundary to the right: whitespace is skipped, then one
/// run of word characters or one run of symbols, newlines crossed like
/// any other whitespace.
pub fn word_right(text: &str, at: usize) -> usize {
    let mut pos = at;
    for c in text[at..].chars() {
        if !c.is_whitespace() {
            break;
        }
        pos += c.len_utf8();
    }
    match class_at(text, pos, word_kind) {
        Some(run) => class_run_end(text, pos, &run, word_kind),
        None => pos,
    }
}

/// The mirror boundary to the left.
pub fn word_left(text: &str, at: usize) -> usize {
    let mut pos = at;
    for c in text[..at].chars().rev() {
        if !c.is_whitespace() {
            break;
        }
        pos -= c.len_utf8();
    }
    match class_before(text, pos, word_kind) {
        Some(run) => class_run_start(text, pos, &run, word_kind),
        None => pos,
    }
}

/// The caret's bar on the page, in document space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaretBox {
    pub x: f32,
    pub y: DocY,
    pub h: f32,
}

/// The face of the text at the caret: what a text drawn beside the
/// caret is set in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face<'a> {
    pub family: &'a str,
    pub size: f32,
    pub weight: u16,
}

/// One mappable run on a visual line: laid-out text whose display
/// bytes slice the source directly.
struct MappedRun {
    x: f32,
    width: f32,
    start: usize,
    len: usize,
    /// Index into `lay.runs`, for shaping.
    index: usize,
}

/// A visual line: the mappable runs sharing a y, in x order. A row of
/// a block of lines that holds blanks alone has no run.
struct Line {
    y: DocY,
    h: f32,
    start: usize,
    end: usize,
    runs: Vec<MappedRun>,
    /// The column of a row of a block of lines. None on a page.
    column: Option<Column>,
}

/// The column the rows of a code line are set in: its left edge, the
/// width they wrap at, and whether the line reads right to left.
#[derive(Clone, Copy)]
struct Column {
    x0: f32,
    width: f32,
    rtl: bool,
}

fn block_spans(kind: &BlockKind) -> Option<&[Span]> {
    match kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. }
        | BlockKind::FootnoteDef { spans, .. }
        | BlockKind::Summary { spans, .. } => Some(spans),
        _ => None,
    }
}

/// The source offset a span's display text starts at, when display
/// bytes equal source bytes: a code line's range start, or a sealed
/// span's range start. None for markers and transformed spans.
fn span_base(doc: &Document, block: usize, span: usize) -> Option<usize> {
    if span == MARKER_SPAN {
        return None;
    }
    let block = doc.blocks.get(block)?;
    match &block.kind {
        BlockKind::CodeBlock { lines, .. } => Some(lines.line_range(span)?.start),
        kind => {
            let span = block_spans(kind)?.get(span)?;
            if !span.is_verbatim() || span.range.is_empty() {
                return None;
            }
            Some(span.range.start as usize)
        }
    }
}

/// The source range a run displays; None for synthesized text.
fn run_source(doc: &Document, run: &TextRun) -> Option<(usize, usize)> {
    let TextRef::Model { start, len } = run.text else {
        return None;
    };
    let base = span_base(doc, run.block, run.span)?;
    Some((base + start as usize, len as usize))
}

/// A model position's source byte offset, for verbatim content.
pub fn model_offset(doc: &Document, pos: &ModelPos) -> Option<usize> {
    Some(span_base(doc, pos.block, pos.span)? + pos.byte)
}

/// The model position a source offset stands at, for verbatim content;
/// the inverse of `model_offset`.
pub fn model_pos(doc: &Document, offset: usize) -> Option<ModelPos> {
    for (bi, block) in doc.blocks.iter().enumerate() {
        match &block.kind {
            BlockKind::CodeBlock { lines, .. } => {
                // The lines stand sorted and contiguous, so the first
                // whose end reaches the offset is the one holding it: a
                // binary search, since a code file is one block of every
                // line it has and this runs per keystroke and per frame.
                let (mut lo, mut hi) = (0, lines.len());
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    if lines.line_range(mid)?.end < offset {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                if lo < lines.len() {
                    let range = lines.line_range(lo)?;
                    if range.start <= offset && offset <= range.end {
                        return Some(ModelPos {
                            block: bi,
                            span: lo,
                            byte: offset - range.start,
                        });
                    }
                }
                // The final newline ends the last line and opens none,
                // so the offset after it has no line of its own; it
                // stands at the last line's end, and a selection
                // reaching the end of the file still covers every line.
                // The last block alone stands in: a later block's
                // offsets are its own.
                let last_block = bi + 1 == doc.blocks.len();
                if let Some(last) = lines.len().checked_sub(1).filter(|_| last_block) {
                    let range = lines.line_range(last)?;
                    if offset > range.end && offset <= doc.source.len() {
                        return Some(ModelPos {
                            block: bi,
                            span: last,
                            byte: range.end - range.start,
                        });
                    }
                }
            }
            kind => {
                for (si, span) in block_spans(kind)?.iter().enumerate() {
                    if !span.is_verbatim() || span.range.is_empty() {
                        continue;
                    }
                    let (start, end) = (span.range.start as usize, span.range.end as usize);
                    if start <= offset && offset <= end {
                        return Some(ModelPos {
                            block: bi,
                            span: si,
                            byte: offset - start,
                        });
                    }
                }
            }
        }
    }
    None
}

/// A selection between two source offsets, `caret` as the active end,
/// speaking the model so the rects and both copies work unchanged.
pub fn span_selection(doc: &Document, anchor: usize, caret: usize) -> Option<Selection> {
    Some(Selection {
        start: model_pos(doc, anchor)?,
        end: model_pos(doc, caret)?,
    })
}

/// The ordered source range a selection covers.
pub fn selection_range(doc: &Document, sel: &Selection) -> Option<std::ops::Range<usize>> {
    let (start, end) = sel.ordered();
    let a = model_offset(doc, &start)?;
    let b = model_offset(doc, &end)?;
    Some(a.min(b)..a.max(b))
}

/// The visual lines of every mappable run, in reading order.
fn lines_of(lay: &LayoutDoc, doc: &Document) -> Vec<Line> {
    let measures = lay.measures();
    let mut flat: Vec<(DocY, f32, MappedRun)> = Vec::new();
    for (index, run) in lay.runs.iter().enumerate() {
        let Some((start, len)) = run_source(doc, run) else {
            continue;
        };
        flat.push((
            run.y,
            measures.row(run.size),
            MappedRun {
                x: run.x,
                width: run.width,
                start,
                len,
                index,
            },
        ));
    }
    flat.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.x.total_cmp(&b.2.x)));
    let mut lines: Vec<Line> = Vec::new();
    for (y, h, run) in flat {
        match lines.last_mut() {
            Some(line) if (line.y - y).abs() < 0.5 => {
                line.h = line.h.max(h);
                // The runs come in screen order, which on a right-to-left
                // line is not the order of the text: the line's bytes
                // are the smallest start and the largest end.
                line.start = line.start.min(run.start);
                line.end = line.end.max(run.start + run.len);
                line.runs.push(run);
            }
            _ => lines.push(Line {
                y,
                h,
                start: run.start,
                end: run.start + run.len,
                runs: vec![run],
                column: None,
            }),
        }
    }
    // Layout trims trailing space glyphs, but their bytes are real and
    // the caret must stand after them: each line's end extends over the
    // whitespace up to its ending.
    for line in &mut lines {
        let tail = doc.source[line.end..]
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        line.end += tail;
    }
    rows_of_records(lay, doc, &mut lines);
    lines
}

/// Gives the rows of each code line the bytes the shaper gave them,
/// and adds the rows that hold blanks alone, which have no run.
///
/// A row ends where the next one starts: the blanks that end it are
/// its own, and so is a blank the shaper wrapped at and gave no glyph.
/// The blanks after those are on the next rows, where the layout made
/// room for them.
///
/// A stretch that reads against its line is wrapped from its last
/// word, so the rows of such a line are not in the order of its bytes.
/// Its rows keep the bytes of their runs, and end at the first row of
/// blanks after their text. A row of blanks there ends at the next
/// one, or where its blanks do.
fn rows_of_records(lay: &LayoutDoc, doc: &Document, lines: &mut Vec<Line>) {
    let measures = lay.measures();
    let source = &doc.source;
    let mut blank: Vec<Line> = Vec::new();
    for record in &lay.code_lines {
        let Some(base) = span_base(doc, record.block, record.line) else {
            continue;
        };
        let first_run = record.runs.clone().next().and_then(|run| lay.runs.get(run));
        let column = Column {
            x0: record.x0,
            width: record.wrap_width,
            rtl: first_run.is_some_and(|run| run.line_rtl),
        };
        let whole = [CodeRow {
            top: 0.0,
            bytes: record.bytes.start as u32..record.bytes.end as u32,
        }];
        let rows = if record.rows.is_empty() {
            &whole[..]
        } else {
            &record.rows[..]
        };
        let ordered = rows
            .windows(2)
            .all(|pair| pair[0].bytes.end <= pair[1].bytes.start);
        let bytes = |row: &CodeRow| base + row.bytes.start as usize..base + row.bytes.end as usize;
        // The line a row's runs made, by its top.
        let drawn = |lines: &[Line], row: &CodeRow| {
            let y = record.y0 + DocY::from(row.top);
            let at = lines.partition_point(|line| line.y < y - 0.5);
            lines
                .get(at)
                .is_some_and(|line| {
                    (line.y - y).abs() < 0.5
                        && line.runs.first().is_some_and(|run| {
                            let run = &lay.runs[run.index];
                            run.block == record.block && run.span == record.line
                        })
                })
                .then_some(at)
        };
        // A row with no run holds blanks alone, as the layout trims
        // them. A row of text whose runs the layout does not hold is
        // not such a row.
        let blanks_alone = |lines: &[Line], row: &CodeRow| {
            drawn(lines, row).is_none()
                && !row.bytes.is_empty()
                && source
                    .get(bytes(row))
                    .is_some_and(|held| held.trim().is_empty())
        };
        let blank_starts: Vec<usize> = rows
            .iter()
            .filter(|row| blanks_alone(lines, row))
            .map(|row| bytes(row).start)
            .collect();
        let record_end = base + record.bytes.end;
        for (index, row) in rows.iter().enumerate() {
            let held = bytes(row);
            let next = rows[index + 1..]
                .iter()
                .find(|next| !next.bytes.is_empty())
                .map_or(record_end, |next| bytes(next).start);
            if let Some(at) = drawn(lines, row) {
                let line = &mut lines[at];
                line.column = Some(column);
                if ordered {
                    line.start = line.start.min(held.start);
                    line.end = next;
                } else {
                    let text_end = line.runs.iter().map(|run| run.start + run.len).max();
                    let cap = blank_starts
                        .iter()
                        .filter(|start| Some(**start) >= text_end)
                        .min();
                    if let Some(cap) = cap {
                        line.end = line.end.min(*cap);
                    }
                }
            } else if blanks_alone(lines, row) {
                let end = if ordered {
                    next
                } else {
                    let tail = source[held.end..record_end]
                        .bytes()
                        .take_while(|b| *b == b' ' || *b == b'\t')
                        .count();
                    let later = blank_starts
                        .iter()
                        .filter(|start| **start > held.start)
                        .min();
                    later.map_or(held.end + tail, |later| (*later).min(held.end + tail))
                };
                blank.push(Line {
                    y: record.y0 + DocY::from(row.top),
                    h: measures.row(record.size),
                    start: held.start,
                    end,
                    runs: Vec::new(),
                    column: Some(column),
                });
            }
        }
    }
    if !blank.is_empty() {
        lines.append(&mut blank);
        lines.sort_by(|a, b| a.y.total_cmp(&b.y));
    }
}

/// The left edge of a line: of its column in a block of lines, of its
/// first run on a page.
fn left_edge(line: &Line) -> f32 {
    match line.column {
        Some(column) => column.x0,
        None => line.runs.first().map_or(0.0, |run| run.x),
    }
}

/// The top of the row an offset stands on. Leaving the editor seats
/// the page here, so a reader returns to the line they were editing
/// rather than to the one they came in from. None when the layout has
/// not placed that far, which the pending target answers instead.
pub fn row_top(lay: &LayoutDoc, doc: &Document, offset: usize) -> Option<DocY> {
    let lines = lines_of(lay, doc);
    locate(&lines, offset).map(|i| lines[i].y)
}

/// The top of the first row the page draws for the source line holding
/// `offset`, the row a line of a table, a list or a hard-wrapped
/// paragraph starts on, whatever markup opens it. None for a line that
/// draws no text, an image, a rule or a blank line, and for a row
/// outside what the layout holds right now.
pub fn line_top(lay: &LayoutDoc, doc: &Document, offset: usize) -> Option<DocY> {
    line_run(lay, doc, offset).map(|run| run.y)
}

/// The highest run the page draws for the source line holding `offset`.
fn line_run<'l>(lay: &'l LayoutDoc, doc: &Document, offset: usize) -> Option<&'l TextRun> {
    // A code block has no span for a run to answer by, so its lines
    // have no run here. Said before the search for the line's ends,
    // which would read a file of one line whole.
    if doc.is_one_code_block() {
        return None;
    }
    let source = &doc.source;
    // A remembered offset may fall inside a character after an edit.
    let mut offset = offset.min(source.len());
    while !source.is_char_boundary(offset) {
        offset -= 1;
    }
    let start = source[..offset].rfind('\n').map_or(0, |at| at + 1);
    let end = source[offset..]
        .find('\n')
        .map_or(source.len(), |at| offset + at);
    // A block's range starts after the markup opening its first line
    // (`#`, `-`, `|`); the line's end lies inside the block it belongs to.
    let block = doc.block_at_offset(end)?;
    let spans = run_spans(&doc.blocks[block].kind);
    let mut top: Option<&TextRun> = None;
    for run in lay.runs.iter().filter(|run| run.block == block) {
        let TextRef::Model { start: at, len } = run.text else {
            continue;
        };
        let Some(span) = spans.get(run.span) else {
            continue;
        };
        let shown = shown_source(span, source, at as usize, len as usize);
        if shown.start < end && start < shown.end && top.is_none_or(|top| run.y < top.y) {
            top = Some(run);
        }
    }
    top
}

/// The row the page draws for the source line holding `offset`, as a
/// top and a height, for a row whose bytes are not the source's own, so
/// that `lines_of` does not hold it: a line of a code block that keeps a
/// copy of its text, placed by the block table, or a row of a table.
fn copied_row(lay: &LayoutDoc, doc: &Document, offset: usize) -> Option<(DocY, f32)> {
    let source = &doc.source;
    let offset = clamp(doc, offset);
    // The line's end lies inside the block the line belongs to, where
    // its start may stand in the indent before the block.
    let end = source[offset..]
        .find('\n')
        .map_or(source.len(), |at| offset + at);
    let block = doc.block_at_offset(end)?;
    if let BlockKind::CodeBlock { lines, .. } = &doc.blocks[block].kind {
        if lines.is_verbatim() || lines.is_empty() {
            return None;
        }
        let row = lines.row_at(source, offset)?.min(lines.len() - 1);
        let seat = lay.code_line_seat(block, row)?;
        return Some((seat.y, seat.height));
    }
    let run = line_run(lay, doc, offset)?;
    Some((run.y, lay.measures().row(run.size)))
}

/// The first row whole in the view whose bytes are not the source's
/// own, as its top and a source offset on its line: a row of a table,
/// or a line of a code block that keeps a copy of its text. `lines_of`
/// holds no such row, so a view inside one would land on the start of
/// its block.
fn first_copied_row(
    lay: &LayoutDoc,
    doc: &Document,
    view_top: DocY,
    bottom: DocY,
) -> Option<(DocY, usize)> {
    let measures = lay.measures();
    let mut first: Option<(DocY, f32, usize)> = None;
    // The spans of the block of the last run looked at: a table's cells
    // are collected once, not once per run.
    let mut spans: Option<(usize, Vec<&Span>)> = None;
    for run in &lay.runs {
        let TextRef::Model { start: at, .. } = run.text else {
            continue;
        };
        if run.y < view_top || run.y + DocY::from(measures.row(run.size)) > bottom {
            continue;
        }
        if first.is_some_and(|(y, x, _)| (y, x) <= (run.y, run.x)) {
            continue;
        }
        if run_source(doc, run).is_some() {
            continue;
        }
        let Some(block) = doc.blocks.get(run.block) else {
            continue;
        };
        let offset = match &block.kind {
            BlockKind::CodeBlock { lines, .. } => lines.line_start(run.span),
            kind => {
                if spans.as_ref().is_none_or(|(index, _)| *index != run.block) {
                    spans = Some((run.block, run_spans(kind)));
                }
                spans
                    .as_ref()
                    .and_then(|(_, spans)| spans.get(run.span))
                    .filter(|span| !span.range.is_empty())
                    .map(|span| shown_source(span, &doc.source, at as usize, 0).start)
            }
        };
        if let Some(offset) = offset {
            first = Some((run.y, run.x, offset));
        }
    }
    first.map(|(y, _, offset)| (y, clamp(doc, offset)))
}

/// The source bytes a run of a span shows. A verbatim span slices the
/// source. A span with text of its own maps by proportion: exact when
/// soft line breaks turned into spaces kept its length, the common
/// case, and within a row when an entity or a code mark shortened it.
fn shown_source(span: &Span, source: &str, at: usize, len: usize) -> Range<usize> {
    let range = span.range.start as usize..span.range.end as usize;
    if span.is_verbatim() {
        return range.start + at..range.start + at + len;
    }
    let text = span.text(source).len().max(1);
    let scale = |byte: usize| range.start + byte * range.len() / text;
    scale(at)..scale(at + len)
}

/// A block's spans in the order its runs index them: a table's header
/// cells, then its rows' cells.
fn run_spans(kind: &BlockKind) -> Vec<&Span> {
    match kind {
        BlockKind::Table { header, rows, .. } => header
            .iter()
            .flatten()
            .chain(rows.iter().flatten().flatten())
            .collect(),
        kind => block_spans(kind).map_or_else(Vec::new, |spans| spans.iter().collect()),
    }
}

/// Where a line that follows its block stands, a blank line, when the
/// block is taller than the view: the bottom of the block. Such a block
/// cannot show whole, and its end is where the line is. None for a block
/// that fits in the view, which shows whole, for a line of the block's
/// own, and for a code block whose lines are placed by themselves, which
/// places its last line. Asked only for a line that draws no row.
pub fn tall_block_end(lay: &LayoutDoc, doc: &Document, offset: usize, view_h: f32) -> Option<DocY> {
    let index = doc.block_at_offset(offset)?;
    let block = &doc.blocks[index];
    if offset < block.range.end {
        return None;
    }
    if lay.places_lines(doc, index) {
        return None;
    }
    let span = lay.block_span(index)?;
    (span.end - span.start > DocY::from(view_h)).then_some(span.end)
}

/// The bottom of a tall image whose top the page is scrolled past, for
/// the line of that image: the editor seats the image's line so that
/// its row ends there, and the text under the image keeps its place on
/// the screen across the crossing. None while the image's top is in
/// view or below it, where the top is the place, and for any other
/// line.
pub fn image_bottom(
    lay: &LayoutDoc,
    doc: &Document,
    offset: usize,
    scroll_y: DocY,
) -> Option<DocY> {
    let index = doc.block_at_offset(offset)?;
    let block = &doc.blocks[index];
    if offset >= block.range.end || !matches!(block.kind, BlockKind::Image { .. }) {
        return None;
    }
    let span = lay.block_span(index)?;
    (span.start < scroll_y).then_some(span.end)
}

/// Where an offset stands on the page, as a top and a height: its row
/// when the page shows one, else the top of its block with no height.
/// An image line, a rule and a fence have a block and no row; a blank
/// line belongs to the block above it, and stands at the bottom of a
/// block taller than the view.
pub fn place_box(
    lay: &LayoutDoc,
    doc: &Document,
    offset: usize,
    view_h: f32,
) -> Option<(DocY, f32)> {
    let lines = lines_of(lay, doc);
    if let Some(i) = locate(&lines, offset) {
        return Some((lines[i].y, lines[i].h));
    }
    if let Some(row) = copied_row(lay, doc, offset) {
        return Some(row);
    }
    match rowless(lay, doc, offset, view_h)? {
        Rowless::Line(span) => Some((span.start, length_f32(span.end - span.start))),
        Rowless::Block(span) => Some((span.start, 0.0)),
        Rowless::End(y) => Some((y, 0.0)),
    }
}

/// Where an offset without a row stands.
enum Rowless {
    /// An empty line of a file that is one block of lines, by its index.
    Line(Range<DocY>),
    /// The whole block the offset belongs to.
    Block(Range<DocY>),
    /// The bottom of a block taller than the view, for a line after it.
    End(DocY),
}

impl Rowless {
    /// A line shows when it is whole inside the view, as a row does; a
    /// block shows when any part of it is.
    fn shows(&self, view_top: DocY, bottom: DocY) -> bool {
        match self {
            Rowless::Line(span) => span.start >= view_top && span.end <= bottom,
            Rowless::Block(span) => span.end >= view_top && span.start < bottom,
            Rowless::End(y) => *y >= view_top && *y <= bottom,
        }
    }
}

fn rowless(lay: &LayoutDoc, doc: &Document, offset: usize, view_h: f32) -> Option<Rowless> {
    let block = doc.block_at_offset(offset)?;
    if doc.code_file || doc.plain_file {
        // The line table answers by a binary search; a count of the
        // newlines from the top grew with the file on every crossing.
        // A place inside a line of more than `LONG_LINE` bytes is
        // seated on the first row of its piece.
        let place = match &doc.blocks[block].kind {
            BlockKind::CodeBlock { lines, .. } => lines.row_at(&doc.source, offset).map(|line| {
                let start = lines.line_range(line).map_or(offset, |range| range.start);
                (line, offset.saturating_sub(start))
            }),
            _ => None,
        };
        if let Some(seat) = place.and_then(|(line, byte)| lay.code_seat_at(block, line, byte)) {
            return Some(Rowless::Line(seat.y..seat.y + DocY::from(seat.height)));
        }
    }
    if let Some(end) = tall_block_end(lay, doc, offset, view_h) {
        return Some(Rowless::End(end));
    }
    lay.block_span(block).map(Rowless::Block)
}

/// How far under the top of the view a row stands, carried across a
/// crossing so the line keeps its place on the screen. A row the
/// reader scrolled away from answers with the nearest edge, so it
/// comes back whole inside the view.
pub fn held(row_y: DocY, row_h: f32, scroll_y: DocY, view_h: f32) -> DocY {
    (row_y - scroll_y).clamp(0.0, bottom_row(view_h, row_h))
}

/// How far under the top of a view a row is when its bottom is at the
/// view's bottom. Zero in a view shorter than the row. Counted in
/// `DocY`, as `snap` counts: subtracted in `f32`, the answer is a hair
/// off for a row height with a fraction, and a row that `snap` put at
/// the bottom reads as cut, or a row seated there ends a hair under
/// the view.
pub fn bottom_row(view_h: f32, row_h: f32) -> DocY {
    (DocY::from(view_h) - DocY::from(row_h)).max(0.0)
}

/// The scroll that stands a line `below` the top of the view.
pub fn seated(row_y: DocY, below: DocY) -> DocY {
    row_y - below
}

/// How far under the top of a view the caret's row is in typewriter
/// mode: half of what the view has beside one row, on a whole pixel.
/// A frame is painted at the floor of the scroll, so a row seated
/// there is on the same pixel row of the view whatever the fraction of
/// its height. Zero in a view shorter than a row.
pub fn middle(view_h: f32, row_h: f32) -> DocY {
    (bottom_row(view_h, row_h) / 2.0).floor()
}

/// The empty space typewriter mode lets a view show under the end of
/// the page: what the view has under a row at its middle. A row that
/// ends where the page ends can then be seated at the middle.
pub fn tail(view_h: f32, row_h: f32) -> DocY {
    bottom_row(view_h, row_h) - middle(view_h, row_h)
}

/// The scroll that puts the caret's row at the middle of the view
/// (`middle`): typewriter mode's answer where `snap` makes the
/// smallest move.
pub fn centered(view_h: f32, caret: CaretBox) -> DocY {
    seated(caret.y, middle(view_h, caret.h))
}

/// The line holding an offset. A wrap boundary belongs to the later
/// line; a line's own end position belongs to it. The rows of a line
/// of two directions can hold the same bytes, between the first and
/// the last of their runs: the row whose run has the offset is the one.
fn locate(lines: &[Line], offset: usize) -> Option<usize> {
    let holds = |l: &Line| offset >= l.start && offset < l.end;
    let in_a_run = |l: &Line| {
        l.runs
            .iter()
            .any(|r| offset >= r.start && offset < r.start + r.len)
    };
    lines
        .iter()
        .position(|l| holds(l) && in_a_run(l))
        .or_else(|| lines.iter().position(holds))
        .or_else(|| {
            lines
                .iter()
                .rposition(|l| offset >= l.start && offset <= l.end)
        })
}

/// Whether row `row` ends at `offset` and its line wraps there: the
/// next row starts at that offset.
fn wraps_at(lines: &[Line], row: usize, offset: usize) -> bool {
    lines[row].end == offset
        && lines[row].start < offset
        && lines.get(row + 1).is_some_and(|next| next.start == offset)
}

/// The line a caret is on: the row that ends at its offset when the
/// caret is at a row's end and the line wraps there, the line of its
/// offset otherwise.
fn locate_caret(lines: &[Line], caret: Caret) -> Option<usize> {
    let ended = (0..lines.len()).find(|&row| caret.row_end && wraps_at(lines, row, caret.offset));
    ended.or_else(|| locate(lines, caret.offset))
}

/// The caret that lands at `offset` on row `row`. At the end of a row
/// that wraps it stays on that row.
fn landed(lines: &[Line], row: usize, offset: usize, goal: Option<f32>) -> Caret {
    Caret {
        offset,
        goal,
        row_end: wraps_at(lines, row, offset),
    }
}

fn run_at(line: &Line, offset: usize) -> Option<&MappedRun> {
    line.runs
        .iter()
        .find(|r| offset >= r.start && offset < r.start + r.len)
        .or_else(|| line.runs.iter().rev().find(|r| offset == r.start + r.len))
        // Among blanks that no run has: the run that ends before them.
        // In the blanks that end the line it is the run that holds the
        // line's last bytes, which on a line read right to left is not
        // the rightmost one. Between two runs it is not that run: its
        // text starts after the offset.
        .or_else(|| {
            line.runs
                .iter()
                .filter(|r| r.start + r.len < offset)
                .max_by_key(|r| r.start + r.len)
        })
}

/// The left and right edges of a line's text: of the boxes of its runs.
fn text_edges(line: &Line) -> (f32, f32) {
    let left = line.runs.iter().map(|r| r.x).fold(f32::MAX, f32::min);
    let right = line
        .runs
        .iter()
        .map(|r| r.x + r.width)
        .fold(f32::MIN, f32::max);
    (left, right)
}

/// The x of an offset on its line.
///
/// Where two directions meet, the caret is beside the text that reads
/// as the line, where a letter of the line's direction would be drawn:
/// after the character before it when that one reads as the line and
/// the next one does not, before the next character otherwise. The
/// start of a line and its end count as characters that read as the
/// line, and they are the line's two edges: a number that starts or
/// ends a row inside a stretch of the other direction is not at an
/// edge. After `שלום 5` the caret is at the line's end, left of the 5,
/// and before the 5 it is after the space, right of the 5. Pango calls
/// it the strong caret. Its rule also reads the levels of the two
/// characters, which a run does not have.
///
/// The blanks that end a line are at the end of the line by its
/// paragraph's direction, whatever the run before them reads (the
/// Unicode rule L1), and the layout trims them. The caret among them is
/// past the line's edge on that side by their width: the right edge of
/// a line read left to right, the left edge of the other. After
/// `1. שלום ` it is left of the text, not right of the number.
///
/// On a line of one direction each of these places is the one `x_of`
/// answers from the run alone, and `x_of` answers it.
///
/// `caret_x` keeps the answer in the column of a row of lines.
fn drawn_x(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    line: &Line,
    offset: usize,
) -> Option<f32> {
    let Some(run) = run_at(line, offset) else {
        return blank_x(fonts, lay, doc, line, offset);
    };
    let end = run.start + run.len;
    if offset > run.start && offset < end {
        return Some(run.x + x_of(fonts, lay, doc, run, offset));
    }
    let rtl = line_reads_rtl(lay, line);
    let run_rtl = run_reads_rtl(fonts, lay, doc, run);
    let (left, right) = text_edges(line);
    if offset < end {
        // Before the run's first character.
        if offset == line.start {
            let edge = if rtl { right } else { left };
            let run_edge = if run_rtl { run.x + run.width } else { run.x };
            if run_rtl != rtl || run_edge != edge {
                return Some(edge);
            }
        } else if run_rtl != rtl {
            let before = line
                .runs
                .iter()
                .find(|r| r.start < offset && offset <= r.start + r.len);
            if let Some(before) = before {
                if run_reads_rtl(fonts, lay, doc, before) == rtl {
                    return Some(if rtl {
                        before.x
                    } else {
                        before.x + before.width
                    });
                }
            }
        }
    } else if line.runs.iter().all(|r| r.start + r.len <= end) {
        // At the end of the line's text, or in the blanks after it.
        if let Some(blanks) = doc.source.get(end..offset) {
            let edge = if rtl { left } else { right };
            let run_edge = if run_rtl { run.x } else { run.x + run.width };
            if run_rtl != rtl || run_edge != edge {
                let width = if blanks.is_empty() {
                    0.0
                } else {
                    let text_run = &lay.runs[run.index];
                    let family = lay.run_family(text_run);
                    let shaped = selection::shape_run(fonts, text_run, blanks, family);
                    crate::style::fonts::line_width(&shaped.glyphs)
                };
                return Some(if rtl { edge - width } else { edge + width });
            }
        }
    }
    Some(run.x + x_of(fonts, lay, doc, run, offset))
}

/// The x of an offset on its line (`drawn_x`), kept in its column among
/// the blanks that end a row of a block of lines. The shaper draws no
/// blank past the column: it wraps them, and the one or two it wraps at
/// have no glyph. Their caret is at the edge of the column, or of the
/// row's text where the text passes it.
fn caret_x(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    line: &Line,
    offset: usize,
) -> Option<f32> {
    let x = drawn_x(fonts, lay, doc, line, offset)?;
    let Some(column) = line.column else {
        return Some(x);
    };
    let text_end = line.runs.iter().map(|r| r.start + r.len).max();
    if text_end.is_some_and(|end| offset <= end) {
        return Some(x);
    }
    let (mut left, mut right) = (column.x0, column.x0 + column.width);
    if !line.runs.is_empty() {
        let (text_left, text_right) = text_edges(line);
        (left, right) = (left.min(text_left), right.max(text_right));
    }
    Some(x.clamp(left, right))
}

/// The x of an offset among blanks that no run is before: on a row
/// that holds blanks alone, from the row's start, the left edge of its
/// column or the right one on a line read right to left, by the width
/// of the blanks before the offset.
fn blank_x(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    line: &Line,
    offset: usize,
) -> Option<f32> {
    let column = line.column?;
    let width = whitespace_advance(fonts, lay, doc.source.get(line.start..offset)?);
    Some(if column.rtl {
        column.x0 + column.width - width
    } else {
        column.x0 + width
    })
}

/// The offset whose caret is drawn nearest `x` among the blanks of a
/// row from `from` to the row's end: the blanks that end the row after
/// its text, or each blank of a row that holds blanks alone. The row's
/// end is the answer for a stretch too long to try, which a row of a
/// block of lines does not hold.
fn nearest_blank(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    line: &Line,
    from: usize,
    x: f32,
) -> usize {
    const MOST: usize = 512;
    let Some(blanks) = doc
        .source
        .get(from..line.end)
        .filter(|blanks| blanks.len() <= MOST)
    else {
        return line.end;
    };
    let after = blanks
        .char_indices()
        .map(|(at, c)| from + at + c.len_utf8());
    let mut best = (f32::MAX, line.end);
    for offset in std::iter::once(from).chain(after) {
        if let Some(drawn) = caret_x(fonts, lay, doc, line, offset) {
            let far = (x - drawn).abs();
            if far < best.0 {
                best = (far, offset);
            }
        }
    }
    best.1
}

/// Advance x of an offset inside a run, shaped as paint shapes: the
/// boundary of the byte among the glyphs, which for a run reading right
/// to left puts the first byte at the right edge and the end at the
/// left. The glyphs are where paint draws them in the run's box
/// (`Shaped::anchor`): the box of a justified group holds a stretched
/// space. In the trailing whitespace the layout trimmed, the caret
/// stands past the run's end in its reading direction, by the width of
/// the spaces: right of a run reading left to right, left of the other.
fn x_of(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    run: &MappedRun,
    offset: usize,
) -> f32 {
    let text_run = &lay.runs[run.index];
    let text = lay.run_text(doc, text_run);
    let byte = offset - run.start;
    let family = lay.run_family(text_run);
    if byte > text.len() {
        if let Some(slice) = doc.source.get(run.start..offset) {
            let line = match slice.strip_prefix(text) {
                Some(tail) => selection::read_run(fonts, lay, doc, text_run, tail),
                None => selection::shape_run(fonts, text_run, slice, family),
            };
            let advance = crate::style::fonts::line_width(&line.glyphs);
            return if line.rtl {
                text_run.width - advance
            } else {
                advance
            };
        }
        return text_run.width;
    }
    let line = selection::read_run(fonts, lay, doc, text_run, "");
    if byte == text.len() {
        return if line.rtl { 0.0 } else { text_run.width };
    }
    selection::boundary_x(&line.glyphs, text, byte)
        .map_or(text_run.width, |x| line.anchor(text_run.width) + x)
}

/// The character boundary nearest an absolute x on a line. Beside the
/// line the answer is the line's end on that side by the line's
/// direction, whatever the reading of the run at that side, as a click
/// past the end of a line reaches the line's logical end: left of a
/// line reading left to right its start and right of it its end, the
/// reverse for a line reading right to left. In a gap between two runs
/// the answer is the edge of the run on the right of the gap, by that
/// run's reading. The line's end extends over the trailing whitespace
/// the layout trimmed, the place End reaches. On a line of two
/// directions an answer at a run's edge is the offset whose caret is
/// drawn nearest (`drawn_nearest`).
fn offset_at_x(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    line: &Line,
    x: f32,
) -> usize {
    if line.runs.is_empty() {
        return nearest_blank(fonts, lay, doc, line, line.start, x);
    }
    let rtl = line_reads_rtl(lay, line);
    // Past the end of the row's text, among the blanks that end it.
    let text_end = line
        .runs
        .iter()
        .map(|r| r.start + r.len)
        .max()
        .unwrap_or(line.end);
    let Some(run) = line.runs.iter().find(|r| x < r.x + r.width) else {
        return if rtl {
            line.start
        } else {
            nearest_blank(fonts, lay, doc, line, text_end, x)
        };
    };
    if x <= run.x {
        if run.start == line.runs[0].start {
            return if rtl {
                nearest_blank(fonts, lay, doc, line, text_end, x)
            } else {
                line.start
            };
        }
        let edge = if run_reads_rtl(fonts, lay, doc, run) {
            run_end(line, run)
        } else {
            run.start
        };
        return drawn_nearest(fonts, lay, doc, line, x, edge);
    }
    let text_run = &lay.runs[run.index];
    let text = lay.run_text(doc, text_run);
    let ch = selection::char_index_at(fonts, lay, doc, text_run, x - run.x);
    let offset = run.start + selection::byte_of_char(text, ch);
    if offset == run.start || offset == run.start + run.len {
        return drawn_nearest(fonts, lay, doc, line, x, offset);
    }
    offset
}

/// The offset whose caret is drawn nearest a click that falls at a
/// run's edge, on a line of two directions. There the caret of a run's
/// first or last offset can be drawn at another edge (`caret_x`), the
/// offset drawn at this edge can belong to another run, and an edge
/// between a number and the stretch it is drawn in has no offset. The
/// candidates are the ends of each run of the line and the offsets one
/// character inside them. `first`, the answer of the run's own
/// boundaries, stays unless another is nearer, and it is the answer on
/// a line of one direction.
fn drawn_nearest(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    line: &Line,
    x: f32,
    first: usize,
) -> usize {
    let rtl = line_reads_rtl(lay, line);
    if line
        .runs
        .iter()
        .all(|r| run_reads_rtl(fonts, lay, doc, r) == rtl)
    {
        return first;
    }
    let mut candidates = vec![first];
    for run in &line.runs {
        let Some(text) = doc.source.get(run.start..run.start + run.len) else {
            continue;
        };
        let head = text.chars().next().map_or(0, char::len_utf8);
        let tail = text.chars().next_back().map_or(0, char::len_utf8);
        candidates.extend([
            run.start,
            run.start + head,
            run.start + run.len - tail,
            run.start + run.len,
        ]);
    }
    candidates[1..].sort_unstable();
    candidates.dedup();
    let mut best = (f32::MAX, first);
    for offset in candidates {
        if let Some(drawn) = caret_x(fonts, lay, doc, line, offset) {
            let far = (x - drawn).abs();
            if far < best.0 {
                best = (far, offset);
            }
        }
    }
    best.1
}

/// The byte after a run's last: the line's end for the run that holds
/// the line's last bytes, the run's own end for the others.
fn run_end(line: &Line, run: &MappedRun) -> usize {
    let end = run.start + run.len;
    if line.runs.iter().all(|r| r.start + r.len <= end) {
        line.end
    } else {
        end
    }
}

/// Whether a run's text reads right to left: the direction its line
/// gave it, or its shaping for a run read alone.
fn run_reads_rtl(fonts: &mut FontStore, lay: &LayoutDoc, doc: &Document, run: &MappedRun) -> bool {
    let text_run = &lay.runs[run.index];
    text_run.reading.rtl().unwrap_or_else(|| {
        let text = lay.run_text(doc, text_run);
        let family = lay.run_family(text_run);
        selection::shape_run(fonts, text_run, text, family).rtl
    })
}

/// Whether a line reads right to left: the direction of its paragraph,
/// which the run that holds the line's first byte recorded, whatever
/// that run's own reading. A line that ends an Arabic paragraph with a
/// Latin word alone reads right to left.
fn line_reads_rtl(lay: &LayoutDoc, line: &Line) -> bool {
    match line.runs.iter().min_by_key(|run| run.start) {
        Some(run) => lay.runs[run.index].line_rtl,
        // A row of blanks alone: the direction of its line.
        None => line.column.is_some_and(|column| column.rtl),
    }
}

impl Caret {
    pub fn at(offset: usize) -> Caret {
        Caret {
            offset,
            goal: None,
            row_end: false,
        }
    }

    /// One motion through the runs. `page_h` sizes PageUp and PageDown;
    /// motions past an edge hold still. Horizontal motions clear the
    /// goal column, vertical motions carry it.
    pub fn step(
        self,
        motion: Motion,
        lay: &LayoutDoc,
        doc: &Document,
        fonts: &mut FontStore,
        page_h: f32,
    ) -> Caret {
        // The document and word jumps are pure text rules: they need no
        // layout, and they reach blank lines the layout has no runs for.
        match motion {
            Motion::DocStart => return Caret::at(0),
            Motion::DocEnd => return Caret::at(last_offset(doc)),
            Motion::WordLeft => return Caret::at(word_left(&doc.source, self.offset)),
            Motion::WordRight => return Caret::at(word_right(&doc.source, self.offset)),
            _ => {}
        }
        let lines = lines_of(lay, doc);
        let Some(li) = locate_caret(&lines, self) else {
            // Between lines, on a blank row: arrows step by source
            // character so blank lines stay reachable and leavable.
            return match motion {
                Motion::Left if self.offset > 0 => {
                    let prev = doc.source[..self.offset]
                        .chars()
                        .next_back()
                        .map_or(self.offset, |c| self.offset - c.len_utf8());
                    Caret::at(prev)
                }
                Motion::Right if self.offset < doc.source.len() => {
                    let step = doc.source[self.offset..]
                        .chars()
                        .next()
                        .map_or(0, |c| c.len_utf8());
                    Caret::at(clamp_final(doc, self.offset, self.offset + step))
                }
                Motion::Up => {
                    let Some(p) = doc.source[..self.offset].rfind('\n') else {
                        return self;
                    };
                    // The row above ends at p; locating its end lands a
                    // wrapped paragraph on its last visual line.
                    let q = doc.source[..p].rfind('\n').map_or(0, |i| i + 1);
                    let goal = self.goal.unwrap_or(0.0);
                    match locate(&lines, p) {
                        Some(above) => {
                            let offset = offset_at_x(fonts, lay, doc, &lines[above], goal);
                            landed(&lines, above, offset, Some(goal))
                        }
                        None => Caret {
                            goal: Some(goal),
                            ..Caret::at(q)
                        },
                    }
                }
                Motion::Down => {
                    let Some(n) = doc.source[self.offset..].find('\n') else {
                        return self;
                    };
                    let r = self.offset + n + 1;
                    if r == doc.source.len() && doc.source.ends_with('\n') {
                        return self;
                    }
                    let goal = self.goal.unwrap_or(0.0);
                    match locate(&lines, r) {
                        Some(below) => {
                            let offset = offset_at_x(fonts, lay, doc, &lines[below], goal);
                            landed(&lines, below, offset, Some(goal))
                        }
                        None => Caret {
                            goal: Some(goal),
                            ..Caret::at(r)
                        },
                    }
                }
                _ => self,
            };
        };
        let line = &lines[li];
        match motion {
            // Horizontal steps are source characters: inside the line
            // they walk its glyphs, at its edges they cross the line
            // ending onto the neighboring line or a blank row.
            Motion::Left => {
                if self.offset > 0 {
                    let prev = doc.source[..self.offset]
                        .chars()
                        .next_back()
                        .map_or(self.offset, |c| self.offset - c.len_utf8());
                    Caret::at(prev)
                } else {
                    Caret::at(self.offset)
                }
            }
            Motion::Right => {
                if self.offset < doc.source.len() {
                    let step = doc.source[self.offset..]
                        .chars()
                        .next()
                        .map_or(0, |c| c.len_utf8());
                    Caret::at(clamp_final(doc, self.offset, self.offset + step))
                } else {
                    Caret::at(self.offset)
                }
            }
            Motion::Home => Caret::at(line.start),
            Motion::End => landed(&lines, li, line.end, None),
            Motion::DocStart | Motion::DocEnd | Motion::WordLeft | Motion::WordRight => {
                unreachable!("returned before the line lookup")
            }
            Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown => {
                let x = match self.goal {
                    Some(x) => x,
                    None => match caret_x(fonts, lay, doc, line, self.offset) {
                        Some(x) => x,
                        None => return self,
                    },
                };
                let beside = |offset: usize| Caret {
                    goal: Some(x),
                    ..Caret::at(offset)
                };
                let target = match motion {
                    // A blank row between this line and its neighbor is
                    // a stop of its own; the goal column rides along.
                    Motion::Up => {
                        if li == 0 {
                            if line.start > 0 {
                                return beside(line.start - 1);
                            }
                            // No line above the first: its start, the
                            // file's, as editors do.
                            return Caret::at(line.start);
                        }
                        let prev = &lines[li - 1];
                        let sep = doc.source.get(prev.end.min(line.start)..line.start);
                        if sep.is_some_and(|s| s.matches('\n').count() >= 2) {
                            return beside(line.start - 1);
                        }
                        li - 1
                    }
                    Motion::Down => {
                        let below = lines.get(li + 1).map_or(doc.source.len(), |l| l.start);
                        let blanks = doc
                            .source
                            .get(line.end..below.max(line.end))
                            .map_or(0, |s| s.matches('\n').count());
                        if blanks >= 2 {
                            return beside(line.end + 1);
                        }
                        // No line below the last: its end, the file's.
                        if li + 1 >= lines.len() {
                            return Caret::at(line.end);
                        }
                        li + 1
                    }
                    _ => {
                        let goal_y = if motion == Motion::PageUp {
                            line.y - DocY::from(page_h)
                        } else {
                            line.y + DocY::from(page_h)
                        };
                        lines
                            .iter()
                            .enumerate()
                            .min_by(|a, b| {
                                (a.1.y - goal_y).abs().total_cmp(&(b.1.y - goal_y).abs())
                            })
                            .map_or(li, |(i, _)| i)
                    }
                };
                let offset = offset_at_x(fonts, lay, doc, &lines[target], x);
                landed(&lines, target, offset, Some(x))
            }
        }
    }

    /// The face of the text the caret is in: its run's, on the line
    /// `geometry` finds. On a blank line after text it is the first
    /// run's of the text line before it, the face the caret's advance
    /// there is measured in (`line_prefix_advance`). On a page with no
    /// row, and on a blank row above the first text line, it is the
    /// code face. It is asked where `geometry` placed the caret.
    pub fn face<'a>(self, lay: &'a LayoutDoc, doc: &Document) -> Face<'a> {
        let offset = self.offset;
        let lines = lines_of(lay, doc);
        let run = match locate_caret(&lines, self) {
            Some(li) => run_at(&lines[li], offset),
            None => lines
                .iter()
                .rfind(|l| l.end < offset)
                .and_then(|line| line.runs.first()),
        };
        match run {
            Some(run) => {
                let text_run = &lay.runs[run.index];
                Face {
                    family: lay.run_family(text_run),
                    size: text_run.size,
                    weight: text_run.weight,
                }
            }
            None => Face {
                family: &lay.code_family,
                size: lay.code_size,
                weight: 400,
            },
        }
    }

    /// Where the caret stands, when its offset is on a placed line.
    /// The offset after the file's final newline, where Enter at the
    /// end of the file leaves the caret, stands on a row of its own
    /// below the last line, the blank-row seat below, as every editor
    /// draws it; the selection's `model_pos` folds that offset onto
    /// the last line for its own reasons, and the caret does not.
    /// None for a caret on a line the layout does not hold: a large
    /// file is laid out around the view only, and a caret moved far
    /// across it, as with Ctrl+End, has no row to read. The block table
    /// answers for its line (`LayoutDoc::approx_top`).
    pub fn geometry(
        self,
        lay: &LayoutDoc,
        doc: &Document,
        fonts: &mut FontStore,
    ) -> Option<CaretBox> {
        let offset = self.offset;
        let lines = lines_of(lay, doc);
        if lines.is_empty() {
            return seat_without_rows(fonts, lay, doc, offset);
        }
        if let Some(li) = locate_caret(&lines, self) {
            let line = &lines[li];
            let x = caret_x(fonts, lay, doc, line, offset)?;
            return Some(CaretBox {
                x,
                y: line.y,
                h: line.h,
            });
        }
        // A line with no glyphs, just opened by Enter or blank between
        // paragraphs: the caret stands at the line start, advanced
        // over any whitespace the split carried, anchored to the
        // nearest text line, one advance per blank row between.
        if let Some(li) = lines.iter().rposition(|l| l.end < offset) {
            let line = &lines[li];
            let between = doc.source.get(line.end..offset)?;
            if !one_row_a_line(lay, doc, between, offset) {
                return None;
            }
            let gap = between.matches('\n').count();
            if gap == 0 {
                return None;
            }
            let x = left_edge(line) + line_prefix_advance(fonts, lay, doc, line, offset)?;
            return Some(CaretBox {
                x,
                y: line.y + DocY::from(line.h) * gap as DocY,
                h: line.h,
            });
        }
        // Nothing above: blank rows at the top of the file anchor to
        // the first text line below instead.
        let below = lines.iter().find(|l| l.start > offset)?;
        let between = doc.source.get(offset..below.start)?;
        if !one_row_a_line(lay, doc, between, offset) {
            return None;
        }
        let gap = between.matches('\n').count();
        if gap == 0 {
            return None;
        }
        let x = left_edge(below) + line_prefix_advance(fonts, lay, doc, below, offset)?;
        Some(CaretBox {
            x,
            y: below.y - DocY::from(below.h) * gap as DocY,
            h: below.h,
        })
    }
}

/// Whether one row stands for each line of `between`, the source from
/// the caret to the nearest row the layout holds. Blank lines take a
/// row each. Text there means lines the layout does not hold, and they
/// may wrap: a large file is laid out around the view only, and the
/// caret was moved far across it. The caret's own line is left to the
/// count when the layout holds it and it draws no glyph for the caret.
fn one_row_a_line(lay: &LayoutDoc, doc: &Document, between: &str, offset: usize) -> bool {
    between.bytes().all(|byte| byte.is_ascii_whitespace()) || line_held(lay, doc, offset)
}

/// Whether the layout holds the source line an offset stands on. A file
/// of lines is one block with a record for each line that is laid out
/// and not empty. The row after the final newline goes with the last
/// line. A document that is not a block of lines answers true: its
/// blocks are held whole.
fn line_held(lay: &LayoutDoc, doc: &Document, offset: usize) -> bool {
    let Some(block) = doc.block_at_offset(offset) else {
        return true;
    };
    let BlockKind::CodeBlock { lines, .. } = &doc.blocks[block].kind else {
        return true;
    };
    let Some(row) = lines.row_at(&doc.source, offset) else {
        return true;
    };
    let line = row.min(lines.len().saturating_sub(1));
    let at = lay
        .code_lines
        .partition_point(|record| (record.block, record.line) < (block, line));
    lay.code_lines
        .get(at)
        .is_some_and(|record| record.block == block && record.line == line)
}

/// The caret's seat on a page the layout holds no glyphs for, an empty
/// file or one of blank lines: where the first glyph of its line would
/// stand, from the block table, advanced over the whitespace before it.
/// The line counts newlines from the block's start, so the offset
/// after the final newline stands one row below the last line.
/// The layout of a big file also holds no row for a moment after an
/// edit: the text before the caret is advanced over as the whitespace
/// is. None when that text is not to be shaped (`shaped_start`).
fn seat_without_rows(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    offset: usize,
) -> Option<CaretBox> {
    let offset = offset.min(doc.source.len());
    let prefix = &doc.source[shaped_start(&doc.source, offset)?..offset];
    let block = model_pos(doc, offset).map_or(0, |pos| pos.block);
    let base = match doc.blocks.get(block).map(|b| &b.kind) {
        Some(BlockKind::CodeBlock { lines, .. }) if !lines.is_empty() => {
            lines.line_range(0).map_or(0, |r| r.start)
        }
        _ => 0,
    };
    let line = doc.source[base.min(offset)..offset].matches('\n').count();
    let seat = lay.code_line_seat(block, line)?;
    Some(CaretBox {
        x: seat.x + whitespace_advance(fonts, lay, prefix),
        y: seat.y,
        h: seat.height,
    })
}

/// The start of the line `offset` is on. None for a line longer than
/// `LONG_LINE`, which the layout places in pieces: such a line can be
/// as long as the file, and shaping it to seat a caret takes more
/// memory than the machine has.
fn short_line_start(source: &str, offset: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let head = bytes.get(..offset)?;
    // One byte more than the bound, for the line break before a line
    // of exactly `LONG_LINE` bytes.
    let from = offset.saturating_sub(LONG_LINE + 1);
    let start = match head[from..].iter().rposition(|&byte| byte == b'\n') {
        Some(at) => from + at + 1,
        None if offset <= LONG_LINE => 0,
        None => return None,
    };
    let room = LONG_LINE - (offset - start);
    let tail = &bytes[offset..];
    let ends = tail.len() <= room || tail[..=room].contains(&b'\n');
    ends.then_some(start)
}

/// The most whitespace shaped to advance a caret over it. A blank line
/// longer than that gives no seat.
const BLANK_SHAPED: usize = 1 << 20;

/// The start of the line `offset` is on, when only whitespace stands
/// between the two, at most `BLANK_SHAPED` bytes of it. A line of
/// spaces draws no row whatever its length, so its caret is seated by
/// the whitespace before it.
fn blank_start(source: &str, offset: usize) -> Option<usize> {
    let head = source.get(..offset)?;
    let mut start = offset;
    for c in head.chars().rev() {
        if c == '\n' {
            break;
        }
        if !c.is_whitespace() || offset - start >= BLANK_SHAPED {
            return None;
        }
        start -= c.len_utf8();
    }
    Some(start)
}

/// The start of the line `offset` is on, when the text from there to
/// `offset` can be shaped to advance a caret over it: any text of a
/// line of at most `LONG_LINE` bytes, and whitespace alone in a longer
/// line. None for the text of a longer line.
fn shaped_start(source: &str, offset: usize) -> Option<usize> {
    short_line_start(source, offset).or_else(|| blank_start(source, offset))
}

/// A click on a page the layout holds no glyphs for: the line whose
/// row is under y, the first above them all and the last below, at
/// its start, or at its end when x is past the whitespace it holds.
/// None on a line whose text is not to be shaped (`shaped_start`).
fn blank_page_at(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    x: f32,
    y: DocY,
) -> Option<usize> {
    let source = &doc.source;
    let first = lay.code_line_seat(0, 0)?;
    let row = ((y - first.y) / DocY::from(first.height)).floor().max(0.0) as usize;
    let line = row.min(source.matches('\n').count());
    let mut start = 0;
    for _ in 0..line {
        start = source[start..].find('\n').map(|i| start + i + 1)?;
    }
    let end = source[start..]
        .find('\n')
        .map_or(source.len(), |i| start + i);
    let seat = lay.code_line_seat(0, line)?;
    let text = &source[shaped_start(source, end)?..end];
    if !text.is_empty() && x > seat.x + whitespace_advance(fonts, lay, text) {
        Some(end)
    } else {
        Some(start)
    }
}

/// The advance of `text`, whitespace as a rule, set in the code face.
fn whitespace_advance(fonts: &mut FontStore, lay: &LayoutDoc, text: &str) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    selection::shape_text(fonts, lay.code_size, 400, false, text, &lay.code_family)
        .glyphs
        .last()
        .map_or(0.0, |g| g.x + g.w)
}

/// The advance of the caret line's own prefix on a line the layout
/// holds no glyphs for: the whitespace Enter carried onto it, shaped
/// in the face of the anchor line's first run so a tab advances as a
/// tab. Zero with nothing before the caret on its line. None when the
/// text before the offset is not to be shaped (`shaped_start`): the
/// text of a line longer than `LONG_LINE`, of which the layout holds
/// only some pieces, is not a blank line to advance over.
fn line_prefix_advance(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    anchor: &Line,
    offset: usize,
) -> Option<f32> {
    let prefix = &doc.source[shaped_start(&doc.source, offset)?..offset];
    if prefix.is_empty() {
        return Some(0.0);
    }
    let Some(run) = anchor.runs.first() else {
        return Some(whitespace_advance(fonts, lay, prefix));
    };
    let text_run = &lay.runs[run.index];
    let family = lay.run_family(text_run);
    // The blanks are shaped by the reading of the anchor's run. Read
    // right to left, the last glyph is the leftmost one: the advance
    // is the farthest right edge, not the last glyph's.
    let shaped = selection::shape_run(fonts, text_run, prefix, family);
    Some(crate::style::fonts::line_width(&shaped.glyphs))
}

/// Places the caret from a click, in document coordinates. A click on
/// a text row lands on its nearest character; a click between rows,
/// above the first or below the last lands on the blank line standing
/// there, one row each as `geometry` seats them; with no blank line to
/// take it, the nearest row answers.
pub fn place(
    lay: &LayoutDoc,
    doc: &Document,
    fonts: &mut FontStore,
    x: f32,
    y: DocY,
) -> Option<Caret> {
    let lines = lines_of(lay, doc);
    if lines.is_empty() {
        return blank_page_at(fonts, lay, doc, x, y).map(Caret::at);
    }
    if let Some(li) = lines
        .iter()
        .position(|l| y >= l.y && y < l.y + DocY::from(l.h))
    {
        let offset = offset_at_x(fonts, lay, doc, &lines[li], x);
        return Some(landed(&lines, li, offset, None));
    }
    if let Some(offset) = blank_line_at(fonts, lay, doc, &lines, x, y) {
        return Some(Caret::at(offset));
    }
    let li = lines
        .iter()
        .enumerate()
        .min_by(|a, b| {
            (a.1.y + DocY::from(a.1.h / 2.0) - y)
                .abs()
                .total_cmp(&(b.1.y + DocY::from(b.1.h / 2.0) - y).abs())
        })
        .map(|(i, _)| i)?;
    let offset = offset_at_x(fonts, lay, doc, &lines[li], x);
    Some(landed(&lines, li, offset, None))
}

/// The blank source line a y between rows falls on, as an offset: the
/// line's start, or its end past any whitespace when x is beyond it.
/// The blank lines after a row stand one row height each below it;
/// those before the first row stand above it the same way. A y past
/// the last blank line of a gap takes that line, so a click anywhere
/// in a gap lands inside it.
fn blank_line_at(
    fonts: &mut FontStore,
    lay: &LayoutDoc,
    doc: &Document,
    lines: &[Line],
    x: f32,
    y: DocY,
) -> Option<usize> {
    let source = &doc.source;
    // The starts of the source lines in `range` that own no row.
    let starts = |range: std::ops::Range<usize>| -> Vec<usize> {
        let mut out = Vec::new();
        let mut i = range.start;
        while i < range.end {
            let start = if i == 0 || source.as_bytes()[i - 1] == b'\n' {
                Some(i)
            } else {
                None
            };
            if let Some(start) = start {
                out.push(start);
            }
            i = match source[i..].find('\n') {
                Some(n) => i + n + 1,
                None => range.end,
            };
        }
        out
    };
    // None for the text of a line longer than `LONG_LINE`, which is
    // not a blank line.
    let seat = |anchor: &Line, start: usize, fonts: &mut FontStore| -> Option<usize> {
        let end = start + source[start..].find('\n').unwrap_or(source.len() - start);
        let x0 = left_edge(anchor);
        let advance = line_prefix_advance(fonts, lay, doc, anchor, end)?;
        Some(if end > start && x > x0 + advance {
            end
        } else {
            start
        })
    };
    if let Some(li) = lines.iter().rposition(|l| l.y + DocY::from(l.h) <= y) {
        let line = &lines[li];
        let until = lines.get(li + 1).map_or(source.len(), |next| next.start);
        // The row's own newline first, then one start per blank line.
        let after = line.end + source[line.end..until].find('\n').map_or(0, |n| n + 1);
        let blanks = starts(after..until);
        if blanks.is_empty() {
            return None;
        }
        let row = ((y - line.y) / DocY::from(line.h)).floor() as usize;
        let j = row.saturating_sub(1).min(blanks.len() - 1);
        return seat(line, blanks[j], fonts);
    }
    let below = lines.first()?;
    let blanks = starts(0..below.start);
    if blanks.is_empty() {
        return None;
    }
    let gap = ((below.y - y) / DocY::from(below.h)).floor() as usize + 1;
    let j = blanks.len().saturating_sub(gap);
    seat(below, blanks[j], fonts)
}

/// The landing offset on entering edit mode, in precedence order: the
/// selection's start when one exists, else the remembered offset while
/// its line is visible, else the first text position in the viewport,
/// a row of a table or of a copied code body included. A remembered
/// line the page shows no row for (an image, a rule, a blank line)
/// counts as visible while its block is. The remembered offset is
/// clamped first, since the file may have shrunk since it was taken.
pub fn landing(
    lay: &LayoutDoc,
    doc: &Document,
    selection: Option<&Selection>,
    remembered: Option<usize>,
    view_top: DocY,
    view_h: f32,
) -> usize {
    if let Some(sel) = selection {
        let (start, _) = sel.ordered();
        if let Some(offset) = model_offset(doc, &start) {
            return offset;
        }
    }
    let lines = lines_of(lay, doc);
    let bottom = view_top + DocY::from(view_h);
    if let Some(offset) = remembered.map(|offset| clamp(doc, offset)) {
        let whole = |y: DocY, h: f32| y >= view_top && y + DocY::from(h) <= bottom;
        let shows = match locate(&lines, offset) {
            Some(li) => whole(lines[li].y, lines[li].h),
            None => match copied_row(lay, doc, offset) {
                Some((y, h)) => whole(y, h),
                // An image line, a rule, a blank line: no row to test,
                // so the place it belongs to answers.
                None => rowless(lay, doc, offset, view_h)
                    .is_some_and(|place| place.shows(view_top, bottom)),
            },
        };
        if shows {
            return offset;
        }
    }
    // The highest row whole in the view, among the rows that show the
    // source's own bytes and the others.
    // A row of blanks alone is no text to land on.
    let whole = lines
        .iter()
        .filter(|l| !l.runs.is_empty())
        .find(|l| l.y >= view_top && l.y + DocY::from(l.h) <= bottom);
    let copied = first_copied_row(lay, doc, view_top, bottom);
    match (whole, copied) {
        (Some(line), Some((y, offset))) => return if y < line.y { offset } else { line.start },
        (Some(line), None) => return line.start,
        (None, Some((_, offset))) => return offset,
        (None, None) => {}
    }
    let cut = lines
        .iter()
        .filter(|l| !l.runs.is_empty())
        .find(|l| l.y + DocY::from(l.h) > view_top && l.y < bottom);
    if let Some(line) = cut {
        return line.start;
    }
    // A view with no text in it, a tall image for one: the block that
    // fills it, before the first line of the file.
    let filling = (0..doc.blocks.len()).find(|&block| {
        lay.block_span(block)
            .is_some_and(|span| span.end > view_top && span.start < bottom)
    });
    match filling {
        Some(block) => doc.blocks[block].range.start,
        None => lines.first().map_or(0, |l| l.start),
    }
}

/// The scroll that keeps the caret in view: unchanged while the caret
/// is visible, otherwise the minimal move that reveals it.
pub fn snap(scroll_y: DocY, view_h: f32, caret: CaretBox) -> DocY {
    if caret.y < scroll_y {
        caret.y
    } else if caret.y + DocY::from(caret.h) > scroll_y + DocY::from(view_h) {
        caret.y + DocY::from(caret.h) - DocY::from(view_h)
    } else {
        scroll_y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::images::MediaCache;
    use crate::doc::load;
    use crate::layout::{layout, metrics, TextRun, ViewConfig};
    use crate::style::theme::Theme;
    use crate::ui::selection::pos_at;
    use std::path::PathBuf;

    fn lay_of(doc: &Document) -> (LayoutDoc, FontStore) {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let l = layout(
            doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            2000.0,
        );
        (l, fonts)
    }

    fn text_doc(source: &str) -> Document {
        load::text_document(source)
    }

    fn md_doc(source: &str) -> Document {
        crate::doc::markdown::parse(source)
    }

    /// A rendered page with enough blocks to scroll through.
    fn page() -> Document {
        let mut src = String::new();
        for i in 0..40 {
            src.push_str(&format!("## Section {i}\n\nA paragraph of prose for section {i}, long enough to wrap once or twice across the width the tests lay out at.\n\n"));
        }
        md_doc(&src)
    }

    /// A file laid out as the app does it: a pass that keeps the rows
    /// around a view at the top of the file, and drops the others.
    fn lay_around_the_top(doc: &Document, width: f32, view_h: f32) -> (LayoutDoc, FontStore) {
        use crate::layout::{layout_begin, layout_more};
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig::default();
        let (mut out, mut pass) = layout_begin(doc, &cfg, width);
        pass.retain_around(0.0, view_h);
        let done = layout_more(
            doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            &mut out,
            &mut pass,
            None,
        );
        assert!(done);
        (out, fonts)
    }

    #[test]
    fn a_caret_on_a_line_the_layout_does_not_hold_has_no_box() {
        // Each paragraph is one line of the file and wraps to several
        // rows, with a blank line after it.
        let source: String = (1..=300)
            .map(|i| {
                format!(
                    "Paragraph {i}: {}\n\n",
                    "the reader follows this text across the page ".repeat(5)
                )
            })
            .collect();
        let doc = text_doc(&source);
        let (l, mut fonts) = lay_around_the_top(&doc, 700.0, 600.0);
        assert!(
            Caret::at(3).geometry(&l, &doc, &mut fonts).is_some(),
            "a caret in the laid out part has its box"
        );
        let blank = source.find("\n\n").unwrap() + 1;
        assert!(
            Caret::at(blank).geometry(&l, &doc, &mut fonts).is_some(),
            "a blank row of the laid out part too"
        );
        // Ctrl+End: the caret stands far under the rows the layout
        // holds. One row for each line between them would stop short
        // of it, since the lines wrap.
        let rows = source.matches('\n').count();
        let seat = l.code_line_seat(0, rows).expect("the table has the row");
        assert!(seat.y > 20.0 * 600.0, "the end is far under the view");
        assert!(
            Caret::at(source.len())
                .geometry(&l, &doc, &mut fonts)
                .is_none(),
            "the row after the last line is not laid out"
        );
        let far = source.find("Paragraph 250:").unwrap() + 5;
        assert!(
            Caret::at(far).geometry(&l, &doc, &mut fonts).is_none(),
            "a line of text far under the view is not laid out"
        );
    }

    #[test]
    fn entering_lands_on_the_first_visible_line() {
        let doc = page();
        let (l, _) = lay_of(&doc);
        let lines = lines_of(&l, &doc);
        for probe in [0usize, 7, 23, 61] {
            let view_top = lines[probe].y;
            let offset = landing(&l, &doc, None, None, view_top, 400.0);
            assert_eq!(
                offset, lines[probe].start,
                "a view resting on row {probe} enters at that row's first character"
            );
        }
    }

    #[test]
    fn the_crossing_returns_to_the_row_it_left() {
        let doc = page();
        let (l, _) = lay_of(&doc);
        let lines = lines_of(&l, &doc);
        for probe in [0usize, 7, 23, 61] {
            let view_top = lines[probe].y;
            let offset = landing(&l, &doc, None, None, view_top, 400.0);
            assert_eq!(
                row_top(&l, &doc, offset),
                Some(view_top),
                "leaving from row {probe} seats the page back on it"
            );
        }
    }

    #[test]
    fn a_caret_moved_while_editing_seats_its_own_row() {
        let doc = page();
        let (l, _) = lay_of(&doc);
        let lines = lines_of(&l, &doc);
        let moved = lines[30].start + 2;
        assert_eq!(
            row_top(&l, &doc, moved),
            Some(lines[30].y),
            "the row the caret ended on, not the one the crossing began at"
        );
    }

    /// Code lines shape in the monospace face, so columns align exactly
    /// across lines and the goal-column assertions hold to the pixel.
    fn code_doc(source: &str) -> Document {
        load::code_document(Some("rust"), source)
    }

    fn run<'l>(l: &'l LayoutDoc, doc: &Document, text: &str) -> &'l TextRun {
        l.runs
            .iter()
            .find(|r| l.run_text(doc, r) == text)
            .unwrap_or_else(|| panic!("no run shows {text:?}"))
    }

    fn at(doc: &Document, needle: &str) -> usize {
        doc.source
            .find(needle)
            .unwrap_or_else(|| panic!("source lacks {needle:?}"))
    }

    fn lines(n: usize) -> String {
        (0..n).map(|i| format!("line {i:02}\n")).collect()
    }

    fn step(c: Caret, m: Motion, l: &LayoutDoc, doc: &Document, fonts: &mut FontStore) -> Caret {
        c.step(m, l, doc, fonts, 0.0)
    }

    #[test]
    fn the_caret_steps_by_character_and_crosses_line_ends() {
        let doc = code_doc("alpha alpha\nx\nbeta beta\n");
        let (l, mut fonts) = lay_of(&doc);
        let c = step(Caret::at(0), Motion::Right, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 1);
        let end = at(&doc, "alpha alpha") + "alpha alpha".len();
        let c = step(Caret::at(end), Motion::Right, &l, &doc, &mut fonts);
        assert_eq!(
            c.offset,
            at(&doc, "x"),
            "right at a line end lands on the next line start"
        );
        let c = step(Caret::at(at(&doc, "x")), Motion::Left, &l, &doc, &mut fonts);
        assert_eq!(
            c.offset, end,
            "left at a line start lands on the previous line end"
        );
    }

    #[test]
    fn motions_clamp_at_the_document_edges() {
        let doc = code_doc("alpha alpha\nx\nbeta beta\n");
        let (l, mut fonts) = lay_of(&doc);
        assert_eq!(
            step(Caret::at(0), Motion::Left, &l, &doc, &mut fonts).offset,
            0
        );
        let end = at(&doc, "beta beta") + "beta beta".len();
        assert_eq!(
            step(Caret::at(end), Motion::Right, &l, &doc, &mut fonts).offset,
            end
        );
        // No line above the first or below the last: the caret goes to
        // the line's own edge, the file's start or end, as editors do.
        let up = step(Caret::at(5), Motion::Up, &l, &doc, &mut fonts);
        assert_eq!(up.offset, 0, "up on the first line reaches its start");
        assert_eq!(
            step(up, Motion::Up, &l, &doc, &mut fonts).offset,
            0,
            "and holds there"
        );
        let down = step(Caret::at(end - 2), Motion::Down, &l, &doc, &mut fonts);
        assert_eq!(down.offset, end, "down on the last line reaches its end");
        assert_eq!(
            step(down, Motion::Down, &l, &doc, &mut fonts).offset,
            end,
            "and holds there"
        );
    }

    #[test]
    fn down_on_the_last_line_stops_before_a_final_newline() {
        let doc = code_doc("one\ntwo\n");
        let (l, mut fonts) = lay_of(&doc);
        let c = step(Caret::at(5), Motion::Down, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 7, "the end of the last line, where Ctrl+End goes");
        assert_eq!(c.offset, last_offset(&doc));
        // A last line wrapped over several rows: a row in its middle
        // still steps to the row below.
        let up = step(Caret::at(1), Motion::Up, &l, &doc, &mut fonts);
        assert_eq!(up.offset, 0);
    }

    #[test]
    fn a_tab_and_a_two_byte_character_are_one_step_each() {
        let doc = code_doc("\tcafé x\n");
        let (l, mut fonts) = lay_of(&doc);
        let c = step(Caret::at(0), Motion::Right, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 1, "the tab is one step");
        let e = at(&doc, "é");
        let c = step(Caret::at(e), Motion::Right, &l, &doc, &mut fonts);
        assert_eq!(c.offset, e + "é".len(), "a two-byte character is one step");
        let c = step(Caret::at(e + "é".len()), Motion::Left, &l, &doc, &mut fonts);
        assert_eq!(c.offset, e);
    }

    #[test]
    fn up_and_down_keep_the_goal_column_through_a_short_line() {
        let doc = code_doc("alpha alpha\nx\nbeta beta\n");
        let (l, mut fonts) = lay_of(&doc);
        let short_end = at(&doc, "x") + 1;
        let c = step(Caret::at(8), Motion::Down, &l, &doc, &mut fonts);
        assert_eq!(c.offset, short_end, "the short line clamps to its end");
        let c = step(c, Motion::Down, &l, &doc, &mut fonts);
        assert_eq!(
            c.offset,
            at(&doc, "beta beta") + 8,
            "the goal column returns past the short line"
        );
        let c = step(c, Motion::Up, &l, &doc, &mut fonts);
        assert_eq!(c.offset, short_end);
        let c = step(c, Motion::Up, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 8, "the goal column survives the round trip");
    }

    #[test]
    fn the_caret_stands_on_a_just_opened_empty_line() {
        let doc = code_doc("a\n\nb\n");
        let (l, mut fonts) = lay_of(&doc);
        let a = run(&l, &doc, "a");
        let b = run(&l, &doc, "b");
        let void = Caret::at(2)
            .geometry(&l, &doc, &mut fonts)
            .expect("an empty line still seats the caret");
        assert_eq!(void.x, a.x, "the empty line starts where lines start");
        let advance = b.y - a.y;
        assert_eq!(
            void.y,
            a.y + advance / 2.0,
            "the empty line sits between its neighbors"
        );
        let doc = text_doc("alpha\n\n");
        let (l, mut fonts) = lay_of(&doc);
        let alpha = run(&l, &doc, "alpha");
        let tail = Caret::at(6)
            .geometry(&l, &doc, &mut fonts)
            .expect("the line opened past the text seats the caret");
        assert_eq!(tail.x, alpha.x);
        assert!(tail.y > alpha.y, "the new line stands below the last text");
    }

    /// Enter at the end of a file: the caret moves to a new row below
    /// the last line, where the next letter will land, as every editor
    /// shows it. The row has no line of its own until text arrives.
    #[test]
    fn enter_at_the_end_of_a_file_puts_the_caret_on_a_new_row() {
        let doc = code_doc("abc\n");
        let (l, mut fonts) = lay_of(&doc);
        let abc = run(&l, &doc, "abc");
        let h = metrics::LINE_HEIGHT * abc.size;
        let after = Caret::at(4)
            .geometry(&l, &doc, &mut fonts)
            .expect("the row after the final newline");
        assert!(
            (after.y - (abc.y + DocY::from(h))).abs() < 0.5,
            "one row below the last line: {} vs {}",
            after.y,
            abc.y + DocY::from(h)
        );
        assert!((after.x - abc.x).abs() < 0.5, "at the line's start");
        let two = code_doc("abc\n\n");
        let (l2, mut f2) = lay_of(&two);
        let third = Caret::at(5)
            .geometry(&l2, &two, &mut f2)
            .expect("the row after two newlines");
        assert!(
            (third.y - (abc.y + DocY::from(2.0 * h))).abs() < 0.5,
            "two rows below: {} vs {}",
            third.y,
            abc.y + DocY::from(2.0 * h)
        );
    }

    /// The composing text of an input method is drawn in the face of
    /// the text at the caret: the run's own, a heading's larger size
    /// included.
    #[test]
    fn the_face_at_the_caret_is_its_runs() {
        let doc = md_doc("# Title\n\nbody text\n");
        let (l, _) = lay_of(&doc);
        let (title, body) = (run(&l, &doc, "Title"), run(&l, &doc, "body text"));
        assert!(title.size > body.size, "a heading is larger");
        for (needle, run) in [("itle", title), ("ody", body)] {
            let face = Caret::at(at(&doc, needle)).face(&l, &doc);
            assert_eq!(face.family, l.run_family(run), "{needle}");
            assert_eq!((face.size, face.weight), (run.size, run.weight), "{needle}");
        }
    }

    /// The blank line after a line that ends in bold: the face is the
    /// one of that line's first run, which the caret's own advance on
    /// the blank line is measured in, not the bold of its end.
    #[test]
    fn the_face_on_a_blank_line_is_the_first_runs_of_the_line_before() {
        let doc = md_doc("plain **bold**\n\nnext\n");
        let (l, _) = lay_of(&doc);
        let bold = run(&l, &doc, "bold");
        assert_eq!(bold.weight, 700, "the line ends in bold");
        let blank = at(&doc, "\n\nnext") + 1;
        let face = Caret::at(blank).face(&l, &doc);
        assert_eq!(face.weight, 400, "the first run of the line before");
    }

    /// On a blank line the face is the one of the text line before it,
    /// as the caret's own advance there. With no row at all it is the
    /// code face.
    #[test]
    fn the_face_on_a_blank_line_and_on_an_empty_page() {
        let doc = code_doc("alpha\n\nbeta\n");
        let (l, _) = lay_of(&doc);
        let alpha = run(&l, &doc, "alpha");
        let face = Caret::at(6).face(&l, &doc);
        assert_eq!(face.family, l.run_family(alpha));
        assert_eq!((face.size, face.weight), (alpha.size, alpha.weight));

        let empty = code_doc("");
        let (le, _) = lay_of(&empty);
        let face = Caret::at(0).face(&le, &empty);
        assert_eq!(face.family, le.code_family.as_str());
        assert_eq!((face.size, face.weight), (le.code_size, 400));
    }

    /// A page with no text at all, the untitled note as it opens or a
    /// file of blank lines: the caret stands where the first glyph
    /// would, one row down per line, advanced over the spaces typed.
    #[test]
    fn the_caret_stands_on_an_empty_page() {
        let doc = code_doc("a\n");
        let (l, _) = lay_of(&doc);
        let a = run(&l, &doc, "a");
        let h = metrics::LINE_HEIGHT * a.size;

        let empty = code_doc("");
        let (le, mut fe) = lay_of(&empty);
        let seat = Caret::at(0)
            .geometry(&le, &empty, &mut fe)
            .expect("an empty page seats the caret");
        assert!(
            (seat.x - a.x).abs() < 0.5 && (seat.y - a.y).abs() < 0.5,
            "where the first glyph would stand: {} {} vs {} {}",
            seat.x,
            seat.y,
            a.x,
            a.y
        );
        assert!((seat.h - h).abs() < 0.5, "a row high: {} vs {h}", seat.h);

        let blank = code_doc("\n\n");
        let (lb, mut fb) = lay_of(&blank);
        let second = Caret::at(1)
            .geometry(&lb, &blank, &mut fb)
            .expect("the second blank line");
        assert!(
            (second.y - (a.y + DocY::from(h))).abs() < 0.5,
            "one row per line: {} vs {}",
            second.y,
            a.y + DocY::from(h)
        );
        let after = Caret::at(2)
            .geometry(&lb, &blank, &mut fb)
            .expect("after the final newline");
        assert!(
            (after.y - (second.y + DocY::from(h))).abs() < 0.5,
            "after the final newline the caret stands on a row of its own: {} vs {}",
            after.y,
            second.y + DocY::from(h)
        );

        let spaced = code_doc("   ");
        let (ls, mut fs) = lay_of(&spaced);
        let after = Caret::at(3)
            .geometry(&ls, &spaced, &mut fs)
            .expect("after the spaces");
        let text = code_doc("   b");
        let (lt, mut ft) = lay_of(&text);
        let b = Caret::at(3)
            .geometry(&lt, &text, &mut ft)
            .expect("before b");
        assert!(
            (after.x - b.x).abs() < 0.5,
            "the spaces advance the caret as before a glyph: {} vs {}",
            after.x,
            b.x
        );
    }

    /// A click anywhere on an empty page lands on the line under it,
    /// the first above them all and the last below.
    #[test]
    fn a_click_on_an_empty_page_seats_the_caret() {
        let doc = code_doc("a\n");
        let (l, _) = lay_of(&doc);
        let a = run(&l, &doc, "a");
        let h = metrics::LINE_HEIGHT * a.size;
        let blank = code_doc("\n\n");
        let (lb, mut fb) = lay_of(&blank);
        let mut click = |y: DocY| place(&lb, &blank, &mut fb, a.x + 3.0, y).map(|c| c.offset);
        assert_eq!(click(a.y + DocY::from(h * 0.5)), Some(0));
        assert_eq!(click(a.y + DocY::from(h * 1.5)), Some(1));
        assert_eq!(click(a.y + DocY::from(h * 2.5)), Some(2));
        assert_eq!(
            click(a.y + DocY::from(h * 9.0)),
            Some(2),
            "below everything: the last line"
        );
        assert_eq!(
            click(a.y - DocY::from(h * 9.0)),
            Some(0),
            "above everything: the first line"
        );
        let empty = code_doc("");
        let (le, mut fe) = lay_of(&empty);
        assert_eq!(
            place(&le, &empty, &mut fe, a.x + 3.0, a.y + DocY::from(h * 0.5)).map(|c| c.offset),
            Some(0),
            "the empty page itself"
        );
    }

    // The line Enter just opened holds nothing but the carried
    // indentation; the layout trims it to no glyphs at all, and the
    // caret must still stand at its column, not at the line start.
    #[test]
    fn the_caret_advances_over_a_whitespace_only_line() {
        let doc = code_doc("    deep\n    \nnext\n");
        let (l, mut fonts) = lay_of(&doc);
        let column = Caret::at(at(&doc, "deep"))
            .geometry(&l, &doc, &mut fonts)
            .expect("the indented text seats the caret");
        let held = Caret::at(13)
            .geometry(&l, &doc, &mut fonts)
            .expect("the whitespace line seats the caret");
        assert!(
            (held.x - column.x).abs() < 0.5,
            "four carried spaces stand the caret under the line above: {} vs {}",
            held.x,
            column.x
        );

        let doc = code_doc("\tdeep\n\t\nnext\n");
        let (l, mut fonts) = lay_of(&doc);
        let column = Caret::at(at(&doc, "deep"))
            .geometry(&l, &doc, &mut fonts)
            .expect("the tabbed text seats the caret");
        let held = Caret::at(7)
            .geometry(&l, &doc, &mut fonts)
            .expect("the tab-only line seats the caret");
        assert!(
            (held.x - column.x).abs() < 0.5,
            "a carried tab advances the caret: {} vs {}",
            held.x,
            column.x
        );
    }

    #[test]
    fn offsets_round_trip_through_model_positions() {
        let doc = text_doc("alpha\n\nbeta é x\n");
        for offset in [0, 3, 5, 6, 7, 12, 16] {
            let pos = model_pos(&doc, offset)
                .unwrap_or_else(|| panic!("offset {offset} has a model position"));
            assert_eq!(
                model_offset(&doc, &pos),
                Some(offset),
                "offset {offset} survives the round trip"
            );
        }
    }

    #[test]
    fn a_selection_spans_source_offsets_in_either_direction() {
        let doc = text_doc("alpha\nbeta\n");
        let back = span_selection(&doc, 8, 2).expect("a selection");
        assert_eq!(selection_range(&doc, &back), Some(2..8));
        assert_eq!(
            model_offset(&doc, &back.end),
            Some(2),
            "the caret side stays the active end"
        );
        let fwd = span_selection(&doc, 2, 8).expect("a selection");
        assert_eq!(selection_range(&doc, &fwd), Some(2..8));
        assert_eq!(
            selection::plain_text(&fwd, &doc),
            "pha\nbe",
            "the existing copy machinery reads it character-exact"
        );
    }

    #[test]
    fn select_all_covers_the_text_and_keeps_the_terminator() {
        let doc = text_doc("alpha\nbeta\n");
        let sel = selection::all(&doc).expect("selectable content");
        assert_eq!(selection_range(&doc, &sel), Some(0..10));
    }

    #[test]
    fn the_caret_stands_after_a_trailing_space() {
        for doc in [code_doc("word \nnext\n"), text_doc("word \nnext\n")] {
            let (l, mut fonts) = lay_of(&doc);
            let before = Caret::at(4)
                .geometry(&l, &doc, &mut fonts)
                .expect("the word end seats the caret");
            let after = Caret::at(5)
                .geometry(&l, &doc, &mut fonts)
                .expect("the position after a trailing space seats the caret");
            assert!(
                after.x > before.x,
                "the space advances the caret: {} then {}",
                before.x,
                after.x
            );
        }
    }

    #[test]
    fn the_caret_shows_on_a_blank_first_line() {
        let doc = text_doc("\nalpha\n");
        let (l, mut fonts) = lay_of(&doc);
        let alpha = run(&l, &doc, "alpha");
        let first = Caret::at(0)
            .geometry(&l, &doc, &mut fonts)
            .expect("a blank first line seats the caret");
        assert_eq!(first.x, alpha.x);
        assert!(first.y < alpha.y, "the blank line stands above the text");
    }

    #[test]
    fn the_document_jumps_include_leading_and_trailing_blanks() {
        let doc = text_doc("\nalpha\n");
        let (l, mut fonts) = lay_of(&doc);
        let c = Caret::at(3).step(Motion::DocStart, &l, &doc, &mut fonts, 0.0);
        assert_eq!(c.offset, 0, "the jump reaches the blank first line");
        let doc = text_doc("alpha\n\n\n");
        let (l, mut fonts) = lay_of(&doc);
        let c = Caret::at(2).step(Motion::DocEnd, &l, &doc, &mut fonts, 0.0);
        assert_eq!(c.offset, 7, "the jump reaches the last blank line");
    }

    #[test]
    fn up_and_down_work_on_a_blank_line() {
        let doc = code_doc("a\n\nb\n");
        let (l, mut fonts) = lay_of(&doc);
        let c = step(Caret::at(2), Motion::Up, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 0, "up from the blank line reaches the line above");
        let c = step(Caret::at(2), Motion::Down, &l, &doc, &mut fonts);
        assert_eq!(
            c.offset, 3,
            "down from the blank line reaches the line below"
        );
    }

    #[test]
    fn vertical_motion_stops_at_blank_lines_and_keeps_the_goal() {
        let doc = code_doc("alpha\n\nbeta\n");
        let (l, mut fonts) = lay_of(&doc);
        let c = step(Caret::at(2), Motion::Down, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 6, "down lands on the blank row, not past it");
        let c = step(c, Motion::Down, &l, &doc, &mut fonts);
        assert_eq!(
            c.offset,
            at(&doc, "beta") + 2,
            "the goal column survives the blank row"
        );
        let c = step(c, Motion::Up, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 6);
        let c = step(c, Motion::Up, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 2, "the round trip lands home");
    }

    #[test]
    fn arrows_walk_through_blank_lines() {
        let doc = code_doc("a\n\nb\n");
        let (l, mut fonts) = lay_of(&doc);
        let c = step(Caret::at(1), Motion::Right, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 2, "right from a line end enters the blank line");
        let c = step(c, Motion::Right, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 3, "right from the blank line reaches the next");
        let c = step(c, Motion::Left, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 2);
        let c = step(c, Motion::Left, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 1);
    }

    #[test]
    fn word_jumps_hop_words_symbols_and_lines() {
        let text = "let x = a1_b;\n";
        assert_eq!(word_right(text, 0), 3, "a word run is one hop");
        assert_eq!(word_right(text, 3), 5, "the space before x is skipped");
        assert_eq!(word_right(text, 5), 7, "a symbol run is one hop");
        assert_eq!(word_right(text, 7), 12);
        assert_eq!(word_right(text, 12), 13);
        assert_eq!(word_right(text, 13), 14, "the jump clamps at the end");
        assert_eq!(word_left(text, 12), 8, "back to the word start");
        assert_eq!(word_left(text, 8), 6, "back over the symbol");
        assert_eq!(word_left(text, 4), 0);
        assert_eq!(word_left(text, 0), 0);
    }

    /// The zero width joiner and non-joiner stand inside a Persian,
    /// Kurdish, Urdu or Indic word, so a word is whole across them.
    #[test]
    fn the_joiners_belong_to_the_word() {
        assert!(word_char('\u{200c}'), "the zero width non-joiner");
        assert!(word_char('\u{200d}'), "the zero width joiner");
        let text = "\u{645}\u{6cc}\u{200c}\u{631}\u{648}\u{645} x";
        assert_eq!(word_right(text, 0), 13, "the Persian word is one hop");
        assert_eq!(word_left(text, 13), 0);
        assert_eq!(word_left(text, 9), 0, "from inside the second half");
    }

    /// A joined emoji is one hop: the joiner takes the class of the
    /// emoji before it, as a combining mark takes its letter's. A
    /// Persian word stays whole across its non-joiner; a keycap and an
    /// emoji with its variation selector are one hop each.
    #[test]
    fn a_joined_emoji_is_one_hop_and_a_joined_word_stays_whole() {
        let text = "x \u{1f469}\u{200d}\u{1f4bb}";
        assert_eq!(word_left(text, 13), 2);
        assert_eq!(word_right(text, 1), 13);
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} y";
        assert_eq!(word_right(family, 0), 18);
        assert_eq!(word_left(family, 18), 0);
        let persian = "\u{645}\u{6cc}\u{200c}\u{631}\u{648}\u{645} x";
        assert_eq!(word_right(persian, 0), 13);
        assert_eq!(word_left(persian, 13), 0);
        let keycap = "a 1\u{fe0f}\u{20e3} b";
        assert_eq!(word_right(keycap, 2), 9, "a keycap is one hop");
        assert_eq!(word_left(keycap, 9), 2);
        let heart = "\u{2764}\u{fe0f} z";
        assert_eq!(word_right(heart, 0), 6, "an emoji with its selector");
        assert_eq!(word_left(heart, 6), 0);
    }

    #[test]
    fn the_document_jumps_reach_both_ends() {
        let doc = code_doc("alpha alpha\nx\nbeta beta\n");
        let (l, mut fonts) = lay_of(&doc);
        let mid = at(&doc, "x");
        let c = step(Caret::at(mid), Motion::DocStart, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 0, "the jump lands on the first text position");
        let end = at(&doc, "beta beta") + "beta beta".len();
        let c = step(Caret::at(mid), Motion::DocEnd, &l, &doc, &mut fonts);
        assert_eq!(c.offset, end, "the jump lands past the last character");
    }

    #[test]
    fn home_and_end_bound_the_line() {
        let doc = code_doc("alpha alpha\nx\nbeta beta\n");
        let (l, mut fonts) = lay_of(&doc);
        let start = at(&doc, "beta beta");
        let c = step(Caret::at(start + 5), Motion::Home, &l, &doc, &mut fonts);
        assert_eq!(c.offset, start);
        let c = step(Caret::at(start + 5), Motion::End, &l, &doc, &mut fonts);
        assert_eq!(c.offset, start + "beta beta".len());
    }

    #[test]
    fn page_motions_stride_the_viewport_and_clamp() {
        let source = lines(30);
        let doc = code_doc(&source);
        let (l, mut fonts) = lay_of(&doc);
        let advance = run(&l, &doc, "line 01").y - run(&l, &doc, "line 00").y;
        let page = (advance * 10.0) as f32;
        let c =
            Caret::at(at(&doc, "line 02") + 3).step(Motion::PageDown, &l, &doc, &mut fonts, page);
        assert_eq!(c.offset, at(&doc, "line 12") + 3);
        let c = Caret::at(at(&doc, "line 12") + 3).step(Motion::PageUp, &l, &doc, &mut fonts, page);
        assert_eq!(c.offset, at(&doc, "line 02") + 3);
        let c =
            Caret::at(at(&doc, "line 25") + 3).step(Motion::PageDown, &l, &doc, &mut fonts, page);
        assert_eq!(
            c.offset,
            at(&doc, "line 29") + 3,
            "a page past the end clamps to the last line"
        );
    }

    #[test]
    fn a_click_places_the_caret_at_the_character() {
        let source = lines(8);
        let doc = text_doc(&source);
        let (l, mut fonts) = lay_of(&doc);
        let r = run(&l, &doc, "line 05");
        let c = place(&l, &doc, &mut fonts, r.x + 0.5, r.y + 1.0).expect("a line answers a click");
        assert_eq!(c.offset, at(&doc, "line 05"));
        let c = place(&l, &doc, &mut fonts, r.x + r.width + 40.0, r.y + 1.0).unwrap();
        assert_eq!(
            c.offset,
            at(&doc, "line 05") + "line 05".len(),
            "past the line's end is the line end"
        );
    }

    /// Layout trims trailing spaces, but a click or a goal column past
    /// the visible end means the end of the line, spaces included, the
    /// same place End reaches.
    #[test]
    fn past_the_visible_end_lands_after_the_trailing_spaces() {
        let doc = text_doc("a much longer line above\nshort   \nafter\n");
        let (l, mut fonts) = lay_of(&doc);
        let r = run(&l, &doc, "short");
        let end = at(&doc, "short") + "short   ".len();
        let c = place(&l, &doc, &mut fonts, r.x + r.width + 60.0, r.y + 1.0).unwrap();
        assert_eq!(c.offset, end, "a click past the end");
        let c = place(&l, &doc, &mut fonts, r.x + r.width - 0.5, r.y + 1.0).unwrap();
        assert_eq!(
            c.offset,
            at(&doc, "short") + "short".len(),
            "a click on the last glyph still lands before the spaces"
        );
        let above = at(&doc, "a much longer line above") + "a much longer line above".len();
        let c = step(Caret::at(above), Motion::Down, &l, &doc, &mut fonts);
        assert_eq!(c.offset, end, "down from a longer line");
        let below = at(&doc, "after") + "after".len();
        let c = Caret {
            goal: Some(r.x + r.width + 200.0),
            ..Caret::at(below)
        };
        let c = step(c, Motion::Up, &l, &doc, &mut fonts);
        assert_eq!(c.offset, end, "up with a goal past the end");
    }

    /// A click between two text rows lands on the blank line that
    /// stands there, one row each as `geometry` seats them; the same
    /// above the first row, below the last, and on a line of spaces.
    #[test]
    fn a_click_lands_on_a_blank_line() {
        let doc = code_doc("alpha\n\n\nbeta\n");
        let (l, mut fonts) = lay_of(&doc);
        let a = run(&l, &doc, "alpha");
        let h = metrics::LINE_HEIGHT * a.size;
        let mid = |rows: f32| a.y + DocY::from(h * rows) + DocY::from(h / 2.0);
        let click =
            |x: f32, y: DocY, fonts: &mut FontStore| place(&l, &doc, fonts, x, y).unwrap().offset;
        assert_eq!(
            click(a.x + 3.0, mid(1.0), &mut fonts),
            6,
            "the first blank line"
        );
        assert_eq!(
            click(a.x + 3.0, mid(2.0), &mut fonts),
            7,
            "the second blank line"
        );
        assert_eq!(click(0.0, mid(1.0), &mut fonts), 6, "the left margin");
        assert_eq!(
            click(a.x + 900.0, mid(2.0), &mut fonts),
            7,
            "far to the right"
        );
        assert_eq!(
            click(a.x + 3.0, mid(3.0), &mut fonts),
            at(&doc, "beta"),
            "the text row below still answers itself"
        );

        let doc = code_doc("alpha\n   \nbeta\n");
        let (l, mut fonts) = lay_of(&doc);
        let a = run(&l, &doc, "alpha");
        let h = metrics::LINE_HEIGHT * a.size;
        let c = place(&l, &doc, &mut fonts, 0.0, a.y + DocY::from(h * 1.5)).unwrap();
        assert_eq!(
            c.offset, 6,
            "a line of spaces, clicked at the margin: its start"
        );
        let c = place(&l, &doc, &mut fonts, a.x + 900.0, a.y + DocY::from(h * 1.5)).unwrap();
        assert_eq!(c.offset, 9, "clicked past its spaces: its end");

        let doc = code_doc("\n\nalpha\n");
        let (l, mut fonts) = lay_of(&doc);
        let a = run(&l, &doc, "alpha");
        let h = metrics::LINE_HEIGHT * a.size;
        let c = place(&l, &doc, &mut fonts, a.x, a.y - DocY::from(h * 0.5)).unwrap();
        assert_eq!(c.offset, 1, "the blank line just above the first row");
        let c = place(&l, &doc, &mut fonts, a.x, a.y - DocY::from(h * 1.5)).unwrap();
        assert_eq!(c.offset, 0, "the blank first line");
        let c = place(&l, &doc, &mut fonts, a.x, a.y - DocY::from(h * 9.0)).unwrap();
        assert_eq!(c.offset, 0, "above everything: the first line");

        let doc = code_doc("alpha\n\n\n");
        let (l, mut fonts) = lay_of(&doc);
        let a = run(&l, &doc, "alpha");
        let h = metrics::LINE_HEIGHT * a.size;
        let c = place(&l, &doc, &mut fonts, a.x, a.y + DocY::from(h * 1.5)).unwrap();
        assert_eq!(c.offset, 6, "the blank line after the last row");
        let c = place(&l, &doc, &mut fonts, a.x, a.y + DocY::from(h * 2.5)).unwrap();
        assert_eq!(c.offset, 7, "the last blank line");
        let c = place(&l, &doc, &mut fonts, a.x, a.y + DocY::from(h * 9.0)).unwrap();
        assert_eq!(
            c.offset, 7,
            "below everything: the last line, not the row after the final newline"
        );

        let doc = code_doc("alpha\n");
        let (l, mut fonts) = lay_of(&doc);
        let a = run(&l, &doc, "alpha");
        let h = metrics::LINE_HEIGHT * a.size;
        let c = place(&l, &doc, &mut fonts, a.x + 900.0, a.y + DocY::from(h * 9.0)).unwrap();
        assert_eq!(
            c.offset, 5,
            "no blank line below: the last row's end as before"
        );
    }

    /// The load drops a file's trailing empty lines from the model, so
    /// the caret can stand past the last modeled line; a selection
    /// reaching there speaks the last line's end.
    /// Ledger probe: the caret's geometry at the end of a huge code
    /// file, the cost a frame pays while the caret blinks there. Run
    /// with `cargo test --release --lib caret_geometry_measured -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn caret_geometry_measured() {
        let text: String = (0..300_000).map(|i| format!("let v{i} = {i};\n")).collect();
        let doc = code_doc(&text);
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let (mut l, mut pass) = crate::layout::layout_begin(&doc, &ViewConfig::default(), 2000.0);
        pass.retain_around(0.0, 600.0);
        crate::layout::layout_more(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            &mut l,
            &mut pass,
            None,
        );
        // The window sits at the end, where the app keeps it while the
        // caret types there.
        let end_scroll = l.height - 600.0;
        crate::layout::window_to(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            &mut l,
            None,
            end_scroll,
            600.0,
            true,
        );
        l.index_more();
        let end = doc.source.len();
        let started = std::time::Instant::now();
        for _ in 0..100 {
            let _ = Caret::at(end).geometry(&l, &doc, &mut fonts);
        }
        println!(
            "caret geometry at the end of 300k lines: {:?} per call",
            started.elapsed() / 100
        );
    }

    #[test]
    fn model_pos_finds_every_offset_of_a_long_file() {
        let text: String = (0..1000).map(|i| format!("line {i}\n")).collect();
        let doc = code_doc(&text);
        let BlockKind::CodeBlock { lines, .. } = &doc.blocks[0].kind else {
            panic!("a code file");
        };
        // The reference: the first line whose range holds the offset.
        let reference = |offset: usize| {
            (0..lines.len()).find_map(|li| {
                let r = lines.line_range(li).unwrap();
                (r.start <= offset && offset <= r.end).then_some((li, offset - r.start))
            })
        };
        for offset in 0..text.len() {
            let got = model_pos(&doc, offset).map(|p| (p.span, p.byte));
            assert_eq!(got, reference(offset), "offset {offset}");
        }
        assert_eq!(
            model_pos(&doc, text.len()).map(|p| (p.span, p.byte)),
            Some((999, 8)),
            "after the final newline, the last line's end"
        );
    }

    #[test]
    fn the_offset_after_the_final_newline_stands_on_the_last_row() {
        let doc = code_doc("a\nb\n\n");
        let b_end = ModelPos {
            block: 0,
            span: 1,
            byte: 1,
        };
        let empty = ModelPos {
            block: 0,
            span: 2,
            byte: 0,
        };
        assert_eq!(model_pos(&doc, 3), Some(b_end), "the end of b itself");
        assert_eq!(
            model_pos(&doc, 4),
            Some(empty),
            "the empty line has its own row"
        );
        assert_eq!(
            model_pos(&doc, 5),
            Some(empty),
            "after the final newline, the last row's end"
        );
        assert_eq!(
            selection_range(&doc, &span_selection(&doc, 0, 4).unwrap()),
            Some(0..4),
            "a selection to the empty line covers the break before it"
        );
        let (l, mut f) = lay_of(&doc);
        let b = run(&l, &doc, "b");
        let h = metrics::LINE_HEIGHT * b.size;
        // The selection folds the offset after the final newline onto
        // the last row; the caret stands one row further, where Enter
        // at the end of the file leaves it.
        for (offset, rows) in [(4, 1.0), (5, 2.0)] {
            let seat = Caret::at(offset)
                .geometry(&l, &doc, &mut f)
                .expect("a seat on the empty row");
            assert!(
                (seat.y - (b.y + DocY::from(rows * h))).abs() < 0.5 && (seat.x - b.x).abs() < 0.5,
                "offset {offset} {rows} rows below b: {} {} vs {} {}",
                seat.x,
                seat.y,
                b.x,
                b.y + DocY::from(rows * h)
            );
        }
    }

    /// The stand-in for an offset past the last line belongs to the
    /// last block alone: an offset inside a later code block of a
    /// rendered page finds its own line, and the round trip through
    /// `model_offset` holds.
    #[test]
    fn an_offset_in_a_later_code_block_finds_its_own_line() {
        let source = "```\na\n```\n\ntext\n\n```\nb\n```\n";
        let doc = md_doc(source);
        let at_b = source.find("\nb\n").unwrap() + 1;
        let pos = model_pos(&doc, at_b).expect("a position");
        assert_eq!(model_offset(&doc, &pos), Some(at_b), "the round trip");
        assert_ne!(pos.block, 0, "not the first block's end");
    }

    #[test]
    fn the_caret_stands_where_its_line_starts() {
        let source = lines(8);
        let doc = text_doc(&source);
        let (l, mut fonts) = lay_of(&doc);
        let r = run(&l, &doc, "line 05");
        let b = Caret::at(at(&doc, "line 05"))
            .geometry(&l, &doc, &mut fonts)
            .expect("a placed offset has a box");
        assert_eq!(b.x, r.x);
        assert_eq!(b.y, r.y);
        assert!(b.h > 0.0);
        let mid = Caret::at(at(&doc, "line 05") + 3)
            .geometry(&l, &doc, &mut fonts)
            .unwrap();
        assert!(mid.x > r.x, "a mid-line caret stands past the line start");
    }

    #[test]
    fn landing_prefers_the_selection_start() {
        let source = lines(30);
        let doc = text_doc(&source);
        let (l, mut fonts) = lay_of(&doc);
        let r = run(&l, &doc, "line 11");
        let start = pos_at(&l, &doc, &mut fonts, r.x + 0.5, r.y + 1.0).unwrap();
        let end = pos_at(&l, &doc, &mut fonts, r.x + r.width + 40.0, r.y + 1.0).unwrap();
        let sel = Selection { start, end };
        let view_top = run(&l, &doc, "line 20").y;
        let got = landing(
            &l,
            &doc,
            Some(&sel),
            Some(at(&doc, "line 22")),
            view_top,
            2000.0,
        );
        assert_eq!(
            got,
            at(&doc, "line 11"),
            "the selection start wins even off screen"
        );
    }

    #[test]
    fn landing_recalls_the_remembered_offset_while_visible() {
        let source = lines(30);
        let doc = text_doc(&source);
        let (l, _fonts) = lay_of(&doc);
        let advance = run(&l, &doc, "line 01").y - run(&l, &doc, "line 00").y;
        let view_top = run(&l, &doc, "line 10").y - 0.4 * advance;
        let got = landing(
            &l,
            &doc,
            None,
            Some(at(&doc, "line 12")),
            view_top,
            (advance * 6.0) as f32,
        );
        assert_eq!(got, at(&doc, "line 12"));
    }

    #[test]
    fn an_off_screen_memory_falls_to_the_first_visible_position() {
        let source = lines(30);
        let doc = text_doc(&source);
        let (l, _fonts) = lay_of(&doc);
        let advance = run(&l, &doc, "line 01").y - run(&l, &doc, "line 00").y;
        let view_top = run(&l, &doc, "line 10").y - 0.4 * advance;
        let got = landing(
            &l,
            &doc,
            None,
            Some(at(&doc, "line 25")),
            view_top,
            (advance * 6.0) as f32,
        );
        assert_eq!(
            got,
            at(&doc, "line 10"),
            "the first visible line answers when the memory is off screen"
        );
    }

    #[test]
    fn a_blank_page_lands_at_the_origin() {
        let doc = text_doc("");
        let (l, _fonts) = lay_of(&doc);
        assert_eq!(landing(&l, &doc, None, None, 0.0, 500.0), 0);
    }

    /// A layout that holds no row of a file with text, as right after
    /// an edit of a big file starts a new pass.
    fn no_rows_yet(doc: &Document) -> (LayoutDoc, FontStore) {
        let (mut l, fonts) = lay_of(doc);
        l.runs.clear();
        (l, fonts)
    }

    /// A line of words longer than `LONG_LINE`, with a short line
    /// before it and one after it.
    fn around_a_long_line() -> String {
        format!("short\n{}\nlast", "word ".repeat(LONG_LINE / 5 + 1))
    }

    #[test]
    fn a_caret_in_a_long_line_has_no_seat_while_the_layout_holds_no_row() {
        let source = around_a_long_line();
        let doc = text_doc(&source);
        let (l, mut fonts) = no_rows_yet(&doc);
        let long_end = source.len() - "\nlast".len();
        for offset in [long_end, long_end - 7, "short\n".len() + 3] {
            assert_eq!(
                Caret::at(offset).geometry(&l, &doc, &mut fonts),
                None,
                "the line at {offset} is not shaped to seat a caret"
            );
        }
    }

    #[test]
    fn a_caret_in_a_short_line_is_seated_while_the_layout_holds_no_row() {
        let source = around_a_long_line();
        let doc = text_doc(&source);
        let (l, mut fonts) = no_rows_yet(&doc);
        let first = l.code_line_seat(0, 0).expect("the table has the block");
        let seat = Caret::at("short".len())
            .geometry(&l, &doc, &mut fonts)
            .expect("a short line is advanced over");
        assert!(seat.x > first.x, "advanced over the word");
        assert_eq!(seat.y, first.y, "on the first row");
        assert!(
            Caret::at(source.len())
                .geometry(&l, &doc, &mut fonts)
                .is_some(),
            "the short line after the long one"
        );
    }

    /// A layout that holds the rows of one short line only, as when
    /// the pieces of a long line around the caret are not placed yet.
    fn only_the_row_of(doc: &Document, text: &str) -> (LayoutDoc, FontStore) {
        let (mut l, fonts) = lay_of(doc);
        let kept: Vec<bool> = l.runs.iter().map(|r| l.run_text(doc, r) == text).collect();
        let mut kept = kept.into_iter();
        l.runs.retain(|_| kept.next().unwrap_or(false));
        assert_eq!(l.runs.len(), 1, "one run shows {text:?}");
        (l, fonts)
    }

    #[test]
    fn a_caret_in_a_long_line_has_no_seat_under_the_row_of_another_line() {
        let source = format!("short\n{}", "word ".repeat(LONG_LINE / 5 + 1));
        let doc = text_doc(&source);
        let (l, mut fonts) = only_the_row_of(&doc, "short");
        assert_eq!(
            Caret::at(source.len()).geometry(&l, &doc, &mut fonts),
            None,
            "the long line is not a blank line under the row"
        );
    }

    #[test]
    fn a_click_above_the_rows_does_not_take_a_long_line_for_a_blank_one() {
        let source = format!("{}\nlast", "word ".repeat(LONG_LINE / 5 + 1));
        let doc = text_doc(&source);
        let (l, mut fonts) = only_the_row_of(&doc, "last");
        let row = l.runs[0].clone();
        let placed = place(&l, &doc, &mut fonts, row.x + 2000.0, row.y - 5.0);
        assert_eq!(
            placed,
            Some(Caret::at(source.len())),
            "the nearest row answers, at its end"
        );
    }

    /// A line of spaces longer than `LONG_LINE` between two lines.
    fn around_a_line_of_spaces() -> String {
        format!("first line\n{}\nlast line\n", " ".repeat(LONG_LINE + 808))
    }

    #[test]
    fn a_caret_on_a_long_line_of_spaces_is_seated() {
        let source = around_a_line_of_spaces();
        let doc = text_doc(&source);
        let (l, mut fonts) = lay_of(&doc);
        let first = run(&l, &doc, "first line");
        let (start, end) = ("first line\n".len(), source.len() - "\nlast line\n".len());
        for offset in [start, start + 400, end] {
            let seat = Caret::at(offset)
                .geometry(&l, &doc, &mut fonts)
                .unwrap_or_else(|| panic!("a blank line seats its caret at {offset}"));
            assert!(seat.y > first.y, "under the first line, at {offset}");
        }
    }

    #[test]
    fn a_click_on_a_long_line_of_spaces_lands_on_it() {
        let source = around_a_line_of_spaces();
        let doc = text_doc(&source);
        let (l, mut fonts) = lay_of(&doc);
        let (first, last) = (run(&l, &doc, "first line"), run(&l, &doc, "last line"));
        let (start, end) = ("first line\n".len(), source.len() - "\nlast line\n".len());
        let between = (first.y + last.y) / 2.0 + 2.0;
        let placed = place(&l, &doc, &mut fonts, first.x + 300.0, between)
            .expect("a click between two rows is placed");
        assert!(
            (start..=end).contains(&placed.offset),
            "on the line of spaces, not on {:?}",
            &source[placed.offset.saturating_sub(10)..placed.offset]
        );
    }

    /// A page of spaces has the rows the layout made of them, with no
    /// run. The caret is seated on them, and a click lands on one.
    #[test]
    fn a_page_of_spaces_seats_its_caret_and_takes_a_click() {
        let source = " ".repeat(LONG_LINE + 808);
        let doc = text_doc(&source);
        let (l, mut fonts) = lay_of(&doc);
        let lines = lines_of(&l, &doc);
        assert!(
            !lines.is_empty() && lines.iter().all(|line| line.runs.is_empty()),
            "the fixture draws no text: its rows are rows of blanks"
        );
        let first = Caret::at(0).geometry(&l, &doc, &mut fonts).expect("a seat");
        let last = Caret::at(source.len())
            .geometry(&l, &doc, &mut fonts)
            .expect("a seat");
        assert!(last.y > first.y, "the last space is on a lower row");
        let seat = l.code_line_seat(0, 0).expect("the table has the block");
        assert!(place(&l, &doc, &mut fonts, seat.x + 300.0, seat.y + 2.0).is_some());
    }

    #[test]
    fn whitespace_alone_is_shaped_past_the_long_line_bound() {
        let spaces = " ".repeat(LONG_LINE + 1);
        let source = format!("ab\n{spaces}\n{spaces}x{spaces}\n\u{3000}\u{a0}\t");
        let second = "ab\n".len();
        let third = second + spaces.len() + 1;
        assert_eq!(shaped_start(&source, second + spaces.len()), Some(second));
        assert_eq!(shaped_start(&source, second + 5), Some(second));
        assert_eq!(
            shaped_start(&source, third + 5),
            Some(third),
            "the whitespace that opens a long line with text"
        );
        assert_eq!(
            shaped_start(&source, third + spaces.len() + 1),
            None,
            "text before the offset in a long line"
        );
        assert_eq!(
            shaped_start(&source, third + 2 * spaces.len() + 1),
            None,
            "whitespace after the text of a long line"
        );
        let last = third + 2 * spaces.len() + 2;
        assert_eq!(
            blank_start(&source, source.len()),
            Some(last),
            "whitespace of several bytes is walked by character"
        );
        let giant = " ".repeat(BLANK_SHAPED + 1);
        assert_eq!(blank_start(&giant, giant.len()), None);
        assert_eq!(blank_start(&giant, BLANK_SHAPED), Some(0));
    }

    #[test]
    fn the_start_of_a_line_is_found_up_to_the_long_line_bound() {
        let at_bound = "x".repeat(LONG_LINE);
        let source = format!("ab\n{at_bound}\n{at_bound}y\ncd");
        let second = "ab\n".len();
        let third = second + LONG_LINE + 1;
        assert_eq!(short_line_start(&source, 1), Some(0));
        assert_eq!(short_line_start(&source, second), Some(second));
        assert_eq!(short_line_start(&source, second + LONG_LINE), Some(second));
        assert_eq!(short_line_start(&source, third), None);
        assert_eq!(short_line_start(&source, third + LONG_LINE + 1), None);
        assert_eq!(
            short_line_start(&source, source.len()),
            Some(source.len() - 2)
        );
    }

    #[test]
    fn a_click_on_a_long_line_is_not_placed_while_the_layout_holds_no_row() {
        let source = "word ".repeat(LONG_LINE / 5 + 1);
        let doc = text_doc(&source);
        let (l, mut fonts) = no_rows_yet(&doc);
        let first = l.code_line_seat(0, 0).expect("the table has the block");
        assert_eq!(
            place(&l, &doc, &mut fonts, first.x + 500.0, first.y + 1.0),
            None,
            "the line under the click is not shaped to place a caret"
        );
    }

    #[test]
    fn a_click_on_a_short_line_is_placed_while_the_layout_holds_no_row() {
        let doc = text_doc("one two three");
        let (l, mut fonts) = no_rows_yet(&doc);
        let first = l.code_line_seat(0, 0).expect("the table has the block");
        assert_eq!(
            place(&l, &doc, &mut fonts, first.x + 2000.0, first.y + 1.0),
            Some(Caret::at(doc.source.len())),
            "past the text of a short line, its end"
        );
    }

    #[test]
    fn a_visible_caret_leaves_the_scroll_alone() {
        let caret = CaretBox {
            x: 0.0,
            y: 300.0,
            h: 20.0,
        };
        assert_eq!(snap(100.0, 500.0, caret), 100.0);
    }

    #[test]
    fn an_off_screen_caret_snaps_the_view_minimally() {
        let above = CaretBox {
            x: 0.0,
            y: 50.0,
            h: 20.0,
        };
        assert_eq!(
            snap(100.0, 500.0, above),
            50.0,
            "above the view, the caret line tops it"
        );
        let below = CaretBox {
            x: 0.0,
            y: 620.0,
            h: 20.0,
        };
        assert_eq!(
            snap(100.0, 500.0, below),
            140.0,
            "below the view, the caret line closes it"
        );
    }

    #[test]
    fn a_memory_past_the_end_clamps_to_the_last_position() {
        let doc = text_doc("abc\ndef\n");
        assert_eq!(clamp(&doc, 100), 7, "before the final newline");
        assert_eq!(clamp(&doc, 5), 5, "an offset inside the text is unchanged");
        assert_eq!(clamp(&doc, 0), 0);
        let bare = text_doc("abc");
        assert_eq!(
            clamp(&bare, 100),
            3,
            "at the end when no newline terminates the file"
        );
        assert_eq!(clamp(&text_doc(""), 3), 0);
    }

    #[test]
    fn a_memory_inside_a_character_lands_on_its_boundary() {
        let doc = text_doc("h\u{e9}llo\n");
        assert_eq!(clamp(&doc, 2), 1);
        assert_eq!(clamp(&doc, 3), 3);
    }

    #[test]
    fn landing_clamps_a_memory_past_the_end() {
        let source = lines(30);
        let doc = text_doc(&source);
        let (l, _fonts) = lay_of(&doc);
        let advance = run(&l, &doc, "line 01").y - run(&l, &doc, "line 00").y;
        let view_top = run(&l, &doc, "line 25").y - 0.4 * advance;
        let got = landing(
            &l,
            &doc,
            None,
            Some(source.len() + 500),
            view_top,
            (advance * 6.0) as f32,
        );
        assert_eq!(
            got,
            source.len() - 1,
            "the last position, before the final newline"
        );
    }

    /// A page with an image between two runs of paragraphs, laid out
    /// beside the image's file so the image takes its own height.
    fn image_page() -> (Document, LayoutDoc) {
        let mut src = String::new();
        for i in 0..6 {
            src.push_str(&format!("Before {i}.\n\n"));
        }
        src.push_str("![oryx](oryx-test.png)\n\n");
        for i in 0..6 {
            src.push_str(&format!("After {i}.\n\n"));
        }
        let doc = md_doc(&src);
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("examples"));
        let l = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            2000.0,
        );
        (doc, l)
    }

    /// The top of the first run whose text starts with `text`.
    fn run_top(l: &LayoutDoc, doc: &Document, text: &str) -> DocY {
        l.runs
            .iter()
            .find(|run| l.run_text(doc, run).starts_with(text))
            .unwrap_or_else(|| panic!("no run starts with {text:?}"))
            .y
    }

    /// `line_top` as it read every document before a document of one
    /// code block answered without the search: the reference of the
    /// test below.
    fn top_by_search(lay: &LayoutDoc, doc: &Document, offset: usize) -> Option<DocY> {
        let source = &doc.source;
        let mut offset = offset.min(source.len());
        while !source.is_char_boundary(offset) {
            offset -= 1;
        }
        let start = source[..offset].rfind('\n').map_or(0, |at| at + 1);
        let end = source[offset..]
            .find('\n')
            .map_or(source.len(), |at| offset + at);
        let block = doc.block_at_offset(end)?;
        let spans = run_spans(&doc.blocks[block].kind);
        let mut top: Option<&TextRun> = None;
        for run in lay.runs.iter().filter(|run| run.block == block) {
            let TextRef::Model { start: at, len } = run.text else {
                continue;
            };
            let Some(span) = spans.get(run.span) else {
                continue;
            };
            let shown = shown_source(span, source, at as usize, len as usize);
            if shown.start < end && start < shown.end && top.is_none_or(|top| run.y < top.y) {
                top = Some(run);
            }
        }
        top.map(|run| run.y)
    }

    #[test]
    fn the_top_of_a_line_is_the_one_the_search_gave() {
        let code = "fn a() {}\n\n  \nlet é = 1;\nlast";
        let docs = [
            load::code_document(Some("rust"), code),
            load::code_document(None, ""),
            load::text_document(code),
            load::text_document("one line and no break"),
            load::text_document("a\n\n\n"),
            md_doc("```rust\nlet a = 1;\n\nlet b = 2;\n```\n"),
            md_doc(
                "# Title\n\nA paragraph\nof two lines.\n\n```\ncode\n```\n\n- item\n\n| a |\n|---|\n| b |\n",
            ),
        ];
        for doc in &docs {
            let (l, _) = lay_of(doc);
            for offset in 0..=doc.source.len() + 1 {
                assert_eq!(
                    line_top(&l, doc, offset),
                    top_by_search(&l, doc, offset),
                    "offset {offset} of {:?}",
                    &doc.source[..]
                );
            }
        }
    }

    #[test]
    fn the_top_of_a_line_in_a_file_of_one_line_does_not_read_the_line() {
        let text = "word ".repeat(1 << 20);
        let doc = load::text_document(&text);
        let l = LayoutDoc::default();
        let at = text.len() / 2;
        // The cost of reading the line once, the measure of the bound.
        let clock = std::time::Instant::now();
        for _ in 0..4 {
            assert_eq!(std::hint::black_box(&text[..]).rfind('\n'), None);
        }
        let once = clock.elapsed() / 4;
        let clock = std::time::Instant::now();
        for _ in 0..100 {
            assert_eq!(line_top(&l, &doc, std::hint::black_box(at)), None);
        }
        let asked = clock.elapsed();
        assert!(
            asked < once * 10,
            "a hundred tops cost {asked:?}, and reading the line once {once:?}"
        );
    }

    #[test]
    fn a_table_line_answers_its_own_row() {
        let mut src = String::from("Before.\n\n| n | name |\n|---|---|\n");
        for i in 1..=80 {
            src.push_str(&format!("| {i} | item {i} |\n"));
        }
        src.push_str("\nAfter.\n");
        let doc = md_doc(&src);
        let (l, _) = lay_of(&doc);
        let row = at(&doc, "| 74 |");
        assert_eq!(line_top(&l, &doc, row), Some(run_top(&l, &doc, "item 74")));
        let header = at(&doc, "| n |");
        assert_eq!(line_top(&l, &doc, header), Some(run_top(&l, &doc, "name")));
        assert!(
            line_top(&l, &doc, row + 8).is_some(),
            "anywhere on the line"
        );
    }

    #[test]
    fn a_hard_wrapped_line_answers_the_row_it_starts_on() {
        let mut src = String::from("Before.\n\n");
        for i in 1..=40 {
            src.push_str(&format!(
                "Line {i} of the long paragraph, hard wrapped in the source.\n"
            ));
        }
        let doc = md_doc(&src);
        let (l, _) = lay_of(&doc);
        let line = at(&doc, "Line 20 ");
        let top = line_top(&l, &doc, line).expect("the line is drawn");
        let holder = l
            .runs
            .iter()
            .filter(|run| run.y == top)
            .any(|run| l.run_text(&doc, run).contains("Line 20 "));
        assert!(holder, "the row at {top} shows where line 20 starts");
        assert!(top > line_top(&l, &doc, at(&doc, "Line 2 ")).unwrap());
    }

    #[test]
    fn a_list_line_answers_from_its_marker() {
        let doc = md_doc("Intro.\n\n- first\n- second\n- third\n");
        let (l, _) = lay_of(&doc);
        let marker = at(&doc, "- second");
        assert_eq!(
            line_top(&l, &doc, marker),
            Some(run_top(&l, &doc, "second"))
        );
    }

    #[test]
    fn an_offset_inside_a_character_answers_the_row_of_its_line() {
        let doc = md_doc("Before.\n\néé and words\n\nAfter.\n");
        let (l, _) = lay_of(&doc);
        let line = at(&doc, "éé");
        let top = line_top(&l, &doc, line);
        assert_eq!(top, Some(run_top(&l, &doc, "éé")));
        assert_eq!(line_top(&l, &doc, line + 1), top, "inside the first é");
        assert_eq!(line_top(&l, &doc, line + 3), top, "inside the second é");
    }

    /// The index of the source line holding `offset`.
    fn line_of(doc: &Document, offset: usize) -> usize {
        doc.source[..offset].matches('\n').count()
    }

    fn table_page() -> Document {
        let mut src = String::from("Before.\n\n| n | name |\n|---|---|\n");
        for i in 1..=80 {
            src.push_str(&format!("| {i} | item {i} |\n"));
        }
        src.push_str("\nAfter.\n");
        md_doc(&src)
    }

    #[test]
    fn a_view_inside_a_table_lands_on_its_first_row_in_view() {
        let doc = table_page();
        let (l, _) = lay_of(&doc);
        let row = run_top(&l, &doc, "item 40");
        let got = landing(&l, &doc, None, None, row, 300.0);
        assert_eq!(
            line_of(&doc, got),
            line_of(&doc, at(&doc, "| 40 |")),
            "the row at the top of the view, not the start of the table"
        );
        let (y, h) = place_box(&l, &doc, got, 300.0).expect("the row has a place");
        assert_eq!(y, row, "the row answers its own top on the page");
        assert!(h > 0.0);
    }

    #[test]
    fn a_view_inside_a_copied_code_body_lands_on_its_first_line_in_view() {
        let mut src = String::from("Before.\n\n1. Run:\n\n   ```sh\n");
        for i in 0..150 {
            src.push_str(&format!("   echo step {i:03}\n"));
        }
        src.push_str("   ```\n\nAfter.\n");
        let doc = md_doc(&src);
        let (l, _) = lay_of(&doc);
        let line = at(&doc, "echo step 100");
        let block = doc.block_at_offset(line).unwrap();
        let top = l.approx_top(block, 100).unwrap();
        let got = landing(&l, &doc, None, None, top, 300.0);
        assert_eq!(line_of(&doc, got), line_of(&doc, line));
        let (y, h) = place_box(&l, &doc, got, 300.0).expect("the line has a place");
        assert_eq!(y, top, "the line answers its own top on the page");
        assert!(h > 0.0);
    }

    #[test]
    fn a_remembered_table_row_is_kept_only_while_its_row_shows() {
        let doc = table_page();
        let (l, _) = lay_of(&doc);
        let row = run_top(&l, &doc, "item 40");
        let seen = at(&doc, "| 44 |");
        assert_eq!(
            landing(&l, &doc, None, Some(seen), row, 300.0),
            seen,
            "a row in view keeps the caret"
        );
        let away = at(&doc, "| 5 |");
        let got = landing(&l, &doc, None, Some(away), row, 300.0);
        assert_eq!(
            line_of(&doc, got),
            line_of(&doc, at(&doc, "| 40 |")),
            "a row scrolled away falls to the view"
        );
    }

    #[test]
    fn a_blank_line_after_a_tall_table_stands_at_its_end() {
        let doc = table_page();
        let (l, _) = lay_of(&doc);
        let blank = at(&doc, "\n\nAfter.") + 1;
        let table = doc.block_at_offset(blank).unwrap();
        assert!(matches!(doc.blocks[table].kind, BlockKind::Table { .. }));
        let span = l.block_span(table).unwrap();
        assert!(
            span.end - span.start > 600.0,
            "the table is taller than the view"
        );
        assert_eq!(tall_block_end(&l, &doc, blank, 600.0), Some(span.end));
        assert_eq!(place_box(&l, &doc, blank, 600.0), Some((span.end, 0.0)));
        assert_eq!(
            tall_block_end(&l, &doc, blank, (span.end - span.start + 1.0) as f32),
            None,
            "a table that fits in the view shows whole"
        );
        assert_eq!(
            tall_block_end(&l, &doc, at(&doc, "| 40 |"), 600.0),
            None,
            "a line of the table is not after it"
        );
    }

    #[test]
    fn a_remembered_blank_line_after_a_tall_table_is_kept_only_at_its_end() {
        let doc = table_page();
        let (l, _) = lay_of(&doc);
        let blank = at(&doc, "\n\nAfter.") + 1;
        let table = doc.block_at_offset(blank).unwrap();
        let span = l.block_span(table).unwrap();
        assert_eq!(
            landing(&l, &doc, None, Some(blank), span.end - 300.0, 600.0),
            blank,
            "the end of the table is in view"
        );
        let top = run_top(&l, &doc, "item 5");
        let got = landing(&l, &doc, None, Some(blank), top, 600.0);
        assert_eq!(
            line_of(&doc, got),
            line_of(&doc, at(&doc, "| 5 |")),
            "the top of the table is in view and its end is not"
        );
    }

    /// The page has no row for a line of a diagram's source: the caret of
    /// such a line goes to the diagram, and the blank line after one that
    /// is higher than the view goes to its end.
    #[test]
    fn a_line_of_a_diagram_has_the_place_of_its_diagram() {
        let doc = md_doc(
            "Before.\n\n```mermaid\npie\n\n\"A\" : 1\n\"B\" : 2\n```\n\nAfter.\n\nThe end.\n",
        );
        let (l, _) = lay_of(&doc);
        assert!(l.draws(1));
        let span = l.block_span(1).unwrap();
        let height = (span.end - span.start) as f32;
        let fence = at(&doc, "```mermaid");
        let end = at(&doc, "```\n\nAfter") + 3;
        for offset in fence..end {
            assert_eq!(line_top(&l, &doc, offset), None, "{offset}");
            let place = place_box(&l, &doc, offset, height + 100.0);
            assert_eq!(place, Some((span.start, 0.0)), "{offset}");
            let seen = landing(&l, &doc, None, Some(offset), span.start + 40.0, 200.0);
            assert_eq!(seen, offset, "a view inside the diagram keeps the caret");
        }
        let blank = end + 1;
        assert_eq!(tall_block_end(&l, &doc, blank, 200.0), Some(span.end));
        assert_eq!(tall_block_end(&l, &doc, blank, height + 1.0), None);
        assert_eq!(tall_block_end(&l, &doc, fence, 200.0), None);
    }

    #[test]
    fn an_image_line_answers_no_row() {
        let (doc, l) = image_page();
        assert_eq!(line_top(&l, &doc, at(&doc, "![oryx]")), None);
    }

    #[test]
    fn landing_keeps_a_remembered_image_line() {
        let (doc, l) = image_page();
        let image = at(&doc, "![oryx]");
        let place = l.images.first().expect("the image is placed");
        assert!(place.height > 150.0, "the image takes its own height");
        assert_eq!(row_top(&l, &doc, image), None, "the page shows no row");
        let got = landing(&l, &doc, None, Some(image), place.y + 40.0, 100.0);
        assert_eq!(got, image, "a view inside the image keeps the caret's line");
        let whole = landing(&l, &doc, None, Some(image), place.y - 60.0, 600.0);
        assert_eq!(whole, image, "and so does a view with text around it");
    }

    /// The page scrolled past the top of a tall image: the editor's
    /// image line takes a row of the editor's height ending at the
    /// image's bottom, so the text under the image keeps its place on
    /// the screen. With the image's top in view, the top is the place.
    #[test]
    fn an_image_scrolled_past_its_top_holds_its_bottom() {
        let (doc, l) = image_page();
        let image = at(&doc, "![oryx]");
        let place = l.images.first().expect("the image is placed");
        let bottom = place.y + DocY::from(place.height);
        assert_eq!(
            image_bottom(&l, &doc, image, place.y + 40.0),
            Some(bottom),
            "the top above the view"
        );
        assert_eq!(
            image_bottom(&l, &doc, image, place.y - 60.0),
            None,
            "the top in view"
        );
        assert_eq!(
            image_bottom(&l, &doc, at(&doc, "After 2."), place.y + 40.0),
            None,
            "a text line"
        );
        let row_h = 30.0_f32;
        assert_eq!(
            held(bottom - DocY::from(row_h), row_h, place.y + 40.0, 2000.0),
            DocY::from(place.height - 70.0),
            "the row ending at the bottom, held at its height"
        );
    }

    #[test]
    fn landing_keeps_a_remembered_blank_line() {
        let (doc, l) = image_page();
        let blank = at(&doc, "Before 3.") + "Before 3.\n".len();
        assert_eq!(&doc.source[blank..blank + 1], "\n");
        let view_top = run(&l, &doc, "Before 2.").y;
        let got = landing(&l, &doc, None, Some(blank), view_top, 300.0);
        assert_eq!(got, blank, "the blank line under a visible paragraph");
    }

    #[test]
    fn a_remembered_line_off_screen_still_falls_to_the_view() {
        let (doc, l) = image_page();
        let image = at(&doc, "![oryx]");
        let first = run(&l, &doc, "Before 0.");
        let got = landing(&l, &doc, None, Some(image), first.y, 60.0);
        assert_eq!(got, at(&doc, "Before 0."));
    }

    #[test]
    fn a_view_filled_by_an_image_lands_on_the_image_line() {
        let (doc, l) = image_page();
        let place = l.images.first().expect("the image is placed");
        let got = landing(&l, &doc, None, None, place.y + 40.0, 100.0);
        assert_eq!(
            got,
            at(&doc, "![oryx]"),
            "the block in view, not the first line of the file"
        );
    }

    #[test]
    fn a_place_without_a_row_answers_by_its_block() {
        let (doc, l) = image_page();
        let place = l.images.first().expect("the image is placed");
        let image = at(&doc, "![oryx]");
        assert_eq!(place_box(&l, &doc, image, 600.0), Some((place.y, 0.0)));
        let text = run(&l, &doc, "After 2.");
        let (y, h) = place_box(&l, &doc, at(&doc, "After 2.") + 3, 600.0).unwrap();
        assert_eq!(y, text.y);
        assert!(h > 0.0, "a row answers with its own height");
    }

    #[test]
    fn the_height_on_screen_stays_inside_the_view() {
        assert_eq!(held(500.0, 20.0, 440.0, 600.0), 60.0);
        assert_eq!(held(500.0, 20.0, 500.0, 600.0), 0.0);
        assert_eq!(held(300.0, 20.0, 440.0, 600.0), 0.0, "a row above the view");
        assert_eq!(
            held(1500.0, 20.0, 440.0, 600.0),
            580.0,
            "a row below the view comes back whole at the bottom"
        );
        assert_eq!(
            held(500.0, 20.0, 440.0, 10.0),
            0.0,
            "a view shorter than a row"
        );
    }

    /// A row that `snap` brings up to the bottom of the view is held
    /// where it is, whatever its height: both count the edge in `DocY`.
    /// Counted in `f32`, the edge was a hair lower for some heights
    /// with a fraction, and such a row read as cut (Task 511).
    #[test]
    fn a_row_that_snap_brings_to_the_bottom_is_held_where_it_is() {
        for size in [15.0f32, 17.0, 22.0] {
            for tenth in 5u16..=30 {
                for percent in (40u32..=200).step_by(10) {
                    let zoomed = size * f32::from(tenth) / 10.0;
                    let row_h = metrics::Measures::spaced(percent).row(zoomed);
                    for pixels in (200u16..=1400).step_by(7) {
                        let view_h = f32::from(pixels);
                        let y: DocY = 44.0 + 317.0 * DocY::from(row_h);
                        let row = CaretBox {
                            x: 0.0,
                            y,
                            h: row_h,
                        };
                        let scroll = snap(0.0, view_h, row);
                        assert_eq!(
                            held(y, row_h, scroll, view_h),
                            y - scroll,
                            "a row of {row_h} in a view of {view_h}"
                        );
                        assert_eq!(y - scroll, bottom_row(view_h, row_h));
                    }
                }
            }
        }
    }

    #[test]
    fn a_held_line_returns_to_its_height() {
        assert_eq!(seated(500.0, 60.0), 440.0);
        assert_eq!(seated(500.0, 0.0), 500.0, "a jump lands at the top");
    }

    #[test]
    fn a_caret_at_the_clamped_end_steps_and_edits() {
        let doc = text_doc("abc\n");
        let (l, mut fonts) = lay_of(&doc);
        let caret = Caret::at(clamp(&doc, 9));
        assert_eq!(caret.offset, 3);
        assert_eq!(step(caret, Motion::Left, &l, &doc, &mut fonts).offset, 2);
        assert_eq!(
            step(caret, Motion::WordLeft, &l, &doc, &mut fonts).offset,
            0
        );
        assert_eq!(step(caret, Motion::Right, &l, &doc, &mut fonts).offset, 3);
        let mut ledger =
            crate::edit::splice::Ledger::new(std::sync::Arc::clone(&doc.source), Vec::new());
        ledger.edit(caret.offset..caret.offset, "x");
        assert_eq!(ledger.current(), "abcx\n");
        ledger.edit(caret.offset - 1..caret.offset + 1, "");
        assert_eq!(ledger.current(), "ab\n");
    }

    #[test]
    fn home_and_end_on_a_right_to_left_line_with_a_number() {
        // The runs of the line stand on the screen in bidi order: the
        // number and the Latin words are runs of their own, and the
        // leftmost run holds the last text. The line still starts at
        // its first byte and ends at its last.
        let doc = text_doc("كتبت 25 صفحة و abc def هنا\nسطر ثان\n");
        let (l, mut fonts) = lay_of(&doc);
        let end = doc.source.find('\n').unwrap();
        let c = step(Caret::at(9), Motion::Home, &l, &doc, &mut fonts);
        assert_eq!(c.offset, 0, "Home from the middle of the line");
        let c = step(Caret::at(9), Motion::End, &l, &doc, &mut fonts);
        assert_eq!(c.offset, end, "End from the middle of the line");
    }

    #[test]
    fn a_click_beside_a_right_to_left_line_lands_at_its_ends() {
        // The leftmost run holds the last words, read right to left, so
        // its left edge is the line's end; the rightmost run holds the
        // first word, so its right edge is the line's start.
        let doc = text_doc("كتبت 25 صفحة و abc def هنا\nسطر ثان\n");
        let (l, mut fonts) = lay_of(&doc);
        let end = doc.source.find('\n').unwrap();
        let row = |l: &LayoutDoc, doc: &Document| {
            l.runs
                .iter()
                .find(|r| l.run_text(doc, r).contains("abc"))
                .expect("the Latin run")
                .y
                + 1.0
        };
        let y = row(&l, &doc);
        let c = place(&l, &doc, &mut fonts, -10.0, y).unwrap();
        assert_eq!(c.offset, end, "left of the line");
        let c = place(&l, &doc, &mut fonts, 10_000.0, y).unwrap();
        assert_eq!(c.offset, 0, "right of the line");
        let doc = text_doc("abc def\nmore\n");
        let (l, mut fonts) = lay_of(&doc);
        let y = row(&l, &doc);
        let c = place(&l, &doc, &mut fonts, -10.0, y).unwrap();
        assert_eq!(c.offset, 0, "left of a left-to-right line");
        let c = place(&l, &doc, &mut fonts, 10_000.0, y).unwrap();
        assert_eq!(c.offset, 7, "right of a left-to-right line");
    }

    /// Beside a line, the click lands at the line's ends by the line's
    /// direction, not by the reading of the run at that side: a
    /// left-to-right line that ends in Arabic, a right-to-left line
    /// that starts or ends with a number.
    #[test]
    fn a_click_beside_a_mixed_line_lands_at_the_line_s_ends() {
        let cases = [
            ("Translation: كتاب\nnext\n", "Translation", false),
            ("25 صفحة\nnext\n", "25", true),
            ("صفحة 25\nnext\n", "25", true),
        ];
        for (source, word, rtl) in cases {
            let doc = text_doc(source);
            let (l, mut fonts) = lay_of(&doc);
            let end = doc.source.find('\n').unwrap();
            let y = l
                .runs
                .iter()
                .find(|r| l.run_text(&doc, r).contains(word))
                .expect("the run")
                .y
                + 1.0;
            let left = place(&l, &doc, &mut fonts, -10.0, y).unwrap().offset;
            let right = place(&l, &doc, &mut fonts, 10_000.0, y).unwrap().offset;
            if rtl {
                assert_eq!(
                    (left, right),
                    (end, 0),
                    "{source:?}: left the end, right the start"
                );
            } else {
                assert_eq!(
                    (left, right),
                    (0, end),
                    "{source:?}: left the start, right the end"
                );
            }
        }
    }

    /// The caret at the ends of a right-to-left run stands at the run's
    /// right edge for its first byte and at its left edge for its end,
    /// and past the left edge in the line's trailing spaces.
    #[test]
    fn the_caret_at_the_ends_of_a_right_to_left_run_stands_at_the_right_edges() {
        let doc = text_doc("سطر  \nnext\n");
        let (l, mut fonts) = lay_of(&doc);
        let run = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r).starts_with("سطر"))
            .expect("the Arabic run");
        let (left, right) = (run.x, run.x + run.width);
        let at = |offset: usize, fonts: &mut FontStore| {
            Caret::at(offset)
                .geometry(&l, &doc, fonts)
                .expect("a box")
                .x
        };
        assert!(
            (at(0, &mut fonts) - right).abs() < 1.0,
            "the first byte at the right edge"
        );
        assert!(
            (at(6, &mut fonts) - left).abs() < 1.0,
            "the end at the left edge"
        );
        assert!(
            at(8, &mut fonts) < left - 1.0,
            "after the trailing spaces, left of the run"
        );
    }

    /// The caret takes the height of a row from the layout. Under
    /// measures other than the standard ones, a line of text and a row
    /// of a table are as high as the layout made them, and a view that
    /// ends inside a row does not hold it whole.
    #[test]
    fn the_caret_reads_a_row_at_the_layout_s_height() {
        let cfg = ViewConfig {
            measures: metrics::Measures {
                line: 2.0,
                gap: 2.0,
            },
            ..ViewConfig::default()
        };
        let lay = |doc: &Document| {
            let mut fonts = FontStore::new();
            let mut media = MediaCache::offline(PathBuf::from("."));
            layout(
                doc,
                &Theme::default_dark(),
                &mut fonts,
                &mut media,
                &cfg,
                2000.0,
            )
        };
        let row = 2.0 * cfg.body_size;

        let doc = text_doc("first\nsecond\n");
        let l = lay(&doc);
        let (_, h) = place_box(&l, &doc, 0, 300.0).expect("the first line");
        assert_eq!(h, row, "a line of text");

        let doc = table_page();
        let l = lay(&doc);
        let (_, h) = place_box(&l, &doc, at(&doc, "| 40 |"), 300.0).expect("the row");
        assert_eq!(h, row, "a row of a table");

        // A view that begins at a row's top and ends under where a
        // standard row would end, above where this one does.
        let top = run_top(&l, &doc, "item 40");
        let got = landing(&l, &doc, None, None, top, 1.7 * cfg.body_size);
        assert_eq!(
            line_of(&doc, got),
            line_of(&doc, at(&doc, "| n |")),
            "no row is whole in the view, so the table answers"
        );
    }

    /// A document laid out at a width, justified or not.
    fn lay_at(doc: &Document, width: f32, justify: bool) -> (LayoutDoc, FontStore) {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig {
            justify,
            ..ViewConfig::default()
        };
        let l = layout(
            doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            width,
        );
        (l, fonts)
    }

    /// A dash between two spaces of a right-to-left line has no letter.
    /// The caret before it is at its right, as before a letter of the
    /// line, in a justified line too, whose spaces are stretched.
    #[test]
    fn the_caret_before_a_dash_alone_in_a_right_to_left_line_is_at_its_right() {
        let sentence = "هذا نص عربي — طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور ";
        let doc = md_doc(&format!("{}\n", sentence.repeat(3)));
        let (l, mut fonts) = lay_at(&doc, 700.0, true);
        let dash = doc.source.find('—').expect("a dash");
        let run = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r).starts_with('—'))
            .expect("the run of the dash");
        // The dash is at the right end of its run, alone or with the
        // space after it.
        let right = run.x + run.width;
        let caret = Caret::at(dash)
            .geometry(&l, &doc, &mut fonts)
            .expect("a box")
            .x;
        assert!(
            (caret - right).abs() < 0.5,
            "the caret at {caret}, the right of the dash at {right}"
        );
    }

    /// A word of a justified right-to-left line is at the right of its
    /// run, the stretched space at its left. The caret before the word
    /// is at the run's right edge.
    #[test]
    fn the_caret_before_a_word_of_a_justified_right_to_left_line_is_at_its_right() {
        let sentence = "هذا نص عربي طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور ";
        let doc = md_doc(&format!("{}\n", sentence.repeat(3)));
        let (l, mut fonts) = lay_at(&doc, 700.0, true);
        let word = doc.source.find("عربي").expect("the word");
        let run = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r).starts_with("عربي"))
            .expect("the run of the word");
        let right = run.x + run.width;
        let caret = Caret::at(word)
            .geometry(&l, &doc, &mut fonts)
            .expect("a box")
            .x;
        assert!(
            (caret - right).abs() < 0.5,
            "the caret at {caret}, the right of the word at {right}"
        );
    }

    /// Beside a line of one run, the click lands at the line's ends by
    /// the direction of the paragraph, as beside a line of several
    /// runs: a Latin word alone on the last row of an Arabic paragraph.
    /// The word is the second of two: the shaper keeps the first word
    /// of another direction on the row of the words before it.
    #[test]
    fn a_click_beside_a_line_of_one_run_lands_by_the_paragraph_s_direction() {
        let source =
            "هذا نص عربي طويل يستخدم لاختبار محاذاة الفقرات في الكتاب abc wonderfully\nnext\n";
        let doc = text_doc(source);
        let word = source.find("wonderfully").expect("the word");
        let end = source.find('\n').expect("the line's end");
        // A width that leaves the word alone on the last row.
        let found = (300..900).step_by(10).find_map(|width| {
            let (l, fonts) = lay_at(&doc, width as f32, false);
            let lines = lines_of(&l, &doc);
            let row = lines.iter().find(|line| line.start == word)?;
            (row.runs.len() == 1 && row.end == end).then_some((row.y + 1.0, l, fonts))
        });
        let (y, l, mut fonts) = found.expect("a width with the word alone on its row");
        let left = place(&l, &doc, &mut fonts, -10.0, y).unwrap().offset;
        let right = place(&l, &doc, &mut fonts, 10_000.0, y).unwrap().offset;
        assert_eq!(
            (left, right),
            (end, word),
            "left the end of the line, right its start"
        );
    }

    /// Under a forced direction a line reads in that direction, and a
    /// click beside it lands by it: left of a Latin line forced right
    /// to left is the line's end.
    #[test]
    fn a_click_beside_a_line_under_a_forced_direction_lands_by_that_direction() {
        let source = "Hello world\n";
        let doc = md_doc(source);
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig {
            direction: crate::layout::DirectionMode::Rtl,
            ..ViewConfig::default()
        };
        let l = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            600.0,
        );
        let y = l.runs[0].y + 1.0;
        let left = place(&l, &doc, &mut fonts, -10.0, y).unwrap().offset;
        let right = place(&l, &doc, &mut fonts, 10_000.0, y).unwrap().offset;
        assert_eq!(
            (left, right),
            (source.len() - 1, 0),
            "left the end of the line, right its start"
        );
    }

    /// Two blanks between two words of two scripts: the offset between
    /// the blanks is in no run and ends none. Its caret is after the
    /// run that ends before it, on that run's row.
    #[test]
    fn an_offset_between_two_blanks_that_no_run_has_is_after_the_run_before_it() {
        let source =
            "חיובי a  see see a عربي  be iota. שלום  נניח, see  שלום eta-theta שלום be שלום\n";
        let doc = load::code_document(Some("md"), source);
        let (l, mut fonts) = lay_at(&doc, 590.0, false);
        let lines = lines_of(&l, &doc);
        let mut gaps = 0;
        for offset in (0..source.len()).filter(|at| source.is_char_boundary(*at)) {
            let in_a_run = lines
                .iter()
                .flat_map(|line| &line.runs)
                .any(|run| offset >= run.start && offset <= run.start + run.len);
            if in_a_run {
                continue;
            }
            gaps += 1;
            let before = lines
                .iter()
                .flat_map(|line| line.runs.iter().map(move |run| (line.y, run)))
                .filter(|(_, run)| run.start + run.len < offset)
                .max_by_key(|(_, run)| run.start + run.len)
                .expect("a run before the gap");
            let seat = Caret::at(offset)
                .geometry(&l, &doc, &mut fonts)
                .expect("a seat between the blanks");
            assert_eq!(seat.y, before.0, "offset {offset} is on the row of its run");
        }
        assert!(gaps > 0, "the line has an offset that no run has");
    }

    /// A line of the editor that wraps into several rows.
    fn wrapped(source: &str) -> (Document, LayoutDoc, FontStore) {
        let doc = load::code_document(Some("md"), source);
        let (l, fonts) = lay_at(&doc, 400.0, false);
        assert!(lines_of(&l, &doc).len() >= 3, "the line wraps twice");
        (doc, l, fonts)
    }

    const WORDS: &str = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega\n";
    const HEBREW: &str = "שלום עולם אז נניח חיובי שלום עולם אז נניח חיובי שלום עולם אז נניח חיובי שלום עולם אז נניח חיובי שלום עולם אז נניח חיובי\n";

    /// Where a line wraps, one offset ends a row and starts the next.
    /// `End` leaves the caret on its row, after the blank that ends it,
    /// and after the hyphen of a row that ends with no blank. `Home`
    /// from there is that row's start, and a step to the left is a
    /// caret like any other.
    #[test]
    fn end_on_a_row_that_wraps_stays_on_its_row() {
        let hyphens = "alpha-beta-gamma-delta-epsilon-zeta-eta-theta-iota-kappa-lambda-mu-nu-xi-omicron-pi-rho-sigma-tau-upsilon\n";
        for (source, blank, rtl) in [
            (WORDS, true, false),
            (hyphens, false, false),
            (HEBREW, true, true),
        ] {
            let (doc, l, mut fonts) = wrapped(source);
            let lines = lines_of(&l, &doc);
            let (first, second) = (&lines[0], &lines[1]);
            assert_eq!(first.end, second.start, "one offset for two rows");
            let end = step(
                Caret::at(first.start + 2),
                Motion::End,
                &l,
                &doc,
                &mut fonts,
            );
            assert_eq!((end.offset, end.row_end), (first.end, true));
            let seat = end.geometry(&l, &doc, &mut fonts).unwrap();
            assert_eq!(seat.y, first.y, "the caret is on the row it was on");
            let ink = first.runs.iter().map(|r| r.x + r.width).fold(0.0, f32::max);
            let left = first.runs.iter().map(|r| r.x).fold(f32::MAX, f32::min);
            if rtl {
                assert!(
                    seat.x < left - 1.0,
                    "left of the row: {} and {left}",
                    seat.x
                );
            } else if blank {
                assert!(seat.x > ink + 1.0, "after the blank: {} and {ink}", seat.x);
            } else {
                assert!(
                    (seat.x - ink).abs() < 0.5,
                    "after the hyphen: {} and {ink}",
                    seat.x
                );
            }
            let unmarked = Caret::at(first.end).geometry(&l, &doc, &mut fonts).unwrap();
            assert_eq!(
                unmarked.y, second.y,
                "the same offset is the next row's start"
            );
            assert_eq!(step(end, Motion::End, &l, &doc, &mut fonts), end);
            assert_eq!(
                step(end, Motion::Home, &l, &doc, &mut fonts),
                Caret::at(first.start)
            );
            assert!(!step(end, Motion::Left, &l, &doc, &mut fonts).row_end);
            assert!(!step(end, Motion::Right, &l, &doc, &mut fonts).row_end);
        }
    }

    /// `Up` and `Down` with a column past the end of the rows land at
    /// the end of each row in turn, and skip none.
    #[test]
    fn up_and_down_past_the_end_of_a_row_that_wraps_take_each_row() {
        for (source, past) in [(WORDS, 5000.0), (HEBREW, -5000.0)] {
            up_and_down_take_each_row(source, past);
        }
    }

    fn up_and_down_take_each_row(source: &str, past: f32) {
        let (doc, l, mut fonts) = wrapped(source);
        let lines = lines_of(&l, &doc);
        let last = lines.len() - 1;
        let mut caret = Caret {
            goal: Some(past),
            ..Caret::at(lines[last].end)
        };
        for (row, line) in lines[..last].iter().enumerate().rev() {
            caret = step(caret, Motion::Up, &l, &doc, &mut fonts);
            let seat = caret.geometry(&l, &doc, &mut fonts).unwrap();
            assert_eq!(seat.y, line.y, "Up reaches row {row}");
            assert_eq!(caret.offset, line.end, "at its end");
        }
        for (row, line) in lines.iter().enumerate().skip(1) {
            caret = step(caret, Motion::Down, &l, &doc, &mut fonts);
            let seat = caret.geometry(&l, &doc, &mut fonts).unwrap();
            assert_eq!(seat.y, line.y, "Down reaches row {row}");
        }
    }

    /// A click past the end of a row that wraps lands at the end of
    /// that row.
    #[test]
    fn a_click_past_the_end_of_a_row_that_wraps_lands_on_that_row() {
        for (source, past) in [(WORDS, 5000.0), (HEBREW, -5000.0)] {
            let (doc, l, mut fonts) = wrapped(source);
            let lines = lines_of(&l, &doc);
            let row = &lines[1];
            let placed = place(&l, &doc, &mut fonts, past, row.y + 1.0).unwrap();
            assert_eq!((placed.offset, placed.row_end), (row.end, true));
            let seat = placed.geometry(&l, &doc, &mut fonts).unwrap();
            assert_eq!(seat.y, row.y);
        }
    }

    /// A line of blanks under a right-to-left line starts at the left
    /// edge of its column, and each blank moves the caret on by its
    /// width, as under a left-to-right line. A click among the blanks
    /// lands at the nearest one.
    #[test]
    fn each_blank_of_a_blank_line_under_a_right_to_left_line_moves_the_caret() {
        for blanks in ["    ", "\t\t"] {
            let advances = |first: &str| {
                let source = format!("{first}\n{blanks}\nabc\n");
                let doc = text_doc(&source);
                let (l, mut fonts) = lay_at(&doc, 600.0, false);
                let start = first.len() + 1;
                let mut x = |offset: usize| {
                    Caret::at(offset)
                        .geometry(&l, &doc, &mut fonts)
                        .expect("a seat on the blank line")
                        .x
                };
                let from = x(start);
                let advances: Vec<f32> = (1..=blanks.len()).map(|n| x(start + n) - from).collect();
                (advances, from, start, doc, l, fonts)
            };
            let (under_ltr, from_ltr, ..) = advances("hello");
            let (under_rtl, from, start, doc, l, mut fonts) = advances("שלום");
            assert!(
                (from - from_ltr).abs() < 0.5,
                "{blanks:?} starts at {from} under the right-to-left line, {from_ltr} under the other"
            );
            for (n, (rtl, ltr)) in under_rtl.iter().zip(&under_ltr).enumerate() {
                assert!(
                    (rtl - ltr).abs() < 0.5,
                    "{blanks:?}, blank {n}: {rtl} under the right-to-left line, {ltr} under the other"
                );
            }
            if blanks == "    " {
                let row = &lines_of(&l, &doc)[0];
                let y = row.y + DocY::from(row.h) * 1.5;
                let space = under_ltr[0];
                let inside = place(&l, &doc, &mut fonts, from + 2.2 * space, y).unwrap();
                let past = place(&l, &doc, &mut fonts, from + 4.5 * space, y).unwrap();
                assert_eq!(
                    (inside.offset, past.offset),
                    (start + 2, start + 4),
                    "a click inside the blanks, then past them"
                );
            }
        }
    }

    /// A blank that ends a line is at the end of the line by its
    /// paragraph's direction, whatever the run before it reads (the
    /// Unicode rule L1): the caret after it is past the right edge of
    /// a line read left to right and past the left edge of the other,
    /// by the blank's width. A second blank moves it further.
    #[test]
    fn the_caret_after_a_blank_that_ends_a_line_is_past_the_line_s_end() {
        let lines = [
            ("hello world", false),
            ("hello 5", false),
            ("abc שלום", false),
            ("abc שלום 5", false),
            ("שלום עולם", true),
            ("1. שלום לכולם", true),
            ("12:30 مرحبا", true),
            ("abc. שלום", false),
            ("שלום abc", true),
            ("שלום 5", true),
            ("שלום 55", true),
        ];
        for (line, rtl) in lines {
            let source = format!("{line}  \nnext\n");
            for doc in [
                text_doc(&source),
                load::code_document(Some("md"), source.as_str()),
            ] {
                let (l, mut fonts) = lay_at(&doc, 600.0, false);
                let row = &lines_of(&l, &doc)[0];
                let left = row.runs.iter().map(|r| r.x).fold(f32::MAX, f32::min);
                let right = row
                    .runs
                    .iter()
                    .map(|r| r.x + r.width)
                    .fold(f32::MIN, f32::max);
                let mut x =
                    |offset: usize| Caret::at(offset).geometry(&l, &doc, &mut fonts).unwrap().x;
                let (one, two) = (x(line.len() + 1), x(line.len() + 2));
                let past = if rtl {
                    [left - one, one - two]
                } else {
                    [one - right, two - one]
                };
                assert!(
                    past.iter().all(|step| (2.0..16.0).contains(step)),
                    "{line:?}: the text from {left} to {right}, the caret at {one} then {two}"
                );
            }
        }
    }

    /// A line of one direction read left to right is untouched by the
    /// rule of a line's last blanks: the caret is where the run that
    /// ends the line puts it, bit for bit.
    #[test]
    fn the_caret_in_the_last_blanks_of_a_left_to_right_line_is_its_run_s() {
        for blanks in [" ", "   ", "\t", " \t ", "\t\t "] {
            let line = "let x = hello(world);";
            let source = format!("{line}{blanks}\nnext\n");
            for doc in [text_doc(&source), code_doc(&source)] {
                let (l, mut fonts) = lay_at(&doc, 600.0, false);
                let row = &lines_of(&l, &doc)[0];
                let run = row.runs.last().expect("a run");
                for offset in line.len()..=line.len() + blanks.len() {
                    let by_run = run.x + x_of(&mut fonts, &l, &doc, run, offset);
                    let caret = Caret::at(offset).geometry(&l, &doc, &mut fonts).unwrap().x;
                    assert_eq!(caret, by_run, "{blanks:?} at {offset}");
                }
            }
        }
    }

    /// Lines of two directions, each with a stretch that is drawn as
    /// one box in the other direction. A number after a Hebrew word is
    /// drawn with the word.
    const MEETINGS: [(&str, &str); 12] = [
        ("שלום 5", "5"),
        ("שלום 55", "55"),
        ("שלום abc", "abc"),
        ("שלום abc 55", "abc 55"),
        ("שלום 55 עולם", "55"),
        ("שלום 55.", "55"),
        ("55 שלום", "55"),
        ("مرحبا 55", "55"),
        ("hello שלום", "שלום"),
        ("hello שלום!", "שלום"),
        ("abc אבג def", "אבג"),
        ("hello שלום 55", "שלום 55"),
    ];

    /// A line of the meetings as a text file, a markdown source and a
    /// code file.
    fn meeting_docs(line: &str) -> [Document; 3] {
        let source = format!("{line}\nnext\n");
        [
            text_doc(&source),
            load::code_document(Some("md"), source.as_str()),
            code_doc(&source),
        ]
    }

    /// Where two directions meet, the caret is beside the text that
    /// reads as the line. A stretch of the other direction is passed as
    /// one box: the caret before it is on the side where the line
    /// starts, the caret after it on the side where the line ends, at
    /// the ends of the line too.
    #[test]
    fn the_caret_beside_a_stretch_of_the_other_direction_is_at_the_edge_of_the_line_s_text() {
        for (line, stretch) in MEETINGS {
            let from = line.find(stretch).expect("the stretch");
            let to = from + stretch.len();
            for doc in meeting_docs(line) {
                let (l, mut fonts) = lay_at(&doc, 600.0, false);
                let row = &lines_of(&l, &doc)[0];
                let inside: Vec<&MappedRun> = row
                    .runs
                    .iter()
                    .filter(|r| r.start >= from && r.start + r.len <= to)
                    .collect();
                assert_eq!(
                    (
                        inside.iter().map(|r| r.start).min(),
                        inside.iter().map(|r| r.start + r.len).max()
                    ),
                    (Some(from), Some(to)),
                    "{line:?}: the stretch is whole runs"
                );
                let left = inside.iter().map(|r| r.x).fold(f32::MAX, f32::min);
                let right = inside
                    .iter()
                    .map(|r| r.x + r.width)
                    .fold(f32::MIN, f32::max);
                let (start_side, end_side) = if line_reads_rtl(&l, row) {
                    (right, left)
                } else {
                    (left, right)
                };
                let mut x =
                    |offset: usize| Caret::at(offset).geometry(&l, &doc, &mut fonts).unwrap().x;
                let (before, after) = (x(from), x(to));
                assert!(
                    (before - start_side).abs() < 0.5 && (after - end_side).abs() < 0.5,
                    "{line:?}: the stretch from {left} to {right}, the caret before it at {before} and after it at {after}"
                );
            }
        }
    }

    /// A click on a line of two directions lands on the offset whose
    /// caret is drawn nearest, at each pixel of the line and beside it.
    #[test]
    fn a_click_on_a_line_of_two_directions_lands_where_its_caret_is_drawn() {
        for (line, _) in MEETINGS {
            for doc in meeting_docs(line) {
                let (l, mut fonts) = lay_at(&doc, 600.0, false);
                let row = &lines_of(&l, &doc)[0];
                let y = row.y + 1.0;
                let left = row.runs.iter().map(|r| r.x).fold(f32::MAX, f32::min);
                let right = row
                    .runs
                    .iter()
                    .map(|r| r.x + r.width)
                    .fold(f32::MIN, f32::max);
                let drawn = |offset: usize, fonts: &mut FontStore| {
                    Caret::at(offset).geometry(&l, &doc, fonts).unwrap().x
                };
                let carets: Vec<f32> = line
                    .char_indices()
                    .map(|(byte, _)| byte)
                    .chain([line.len()])
                    .map(|offset| drawn(offset, &mut fonts))
                    .collect();
                let mut x = left - 4.0;
                while x <= right + 4.0 {
                    let offset = place(&l, &doc, &mut fonts, x, y).unwrap().offset;
                    let nearest = carets
                        .iter()
                        .map(|caret| (caret - x).abs())
                        .fold(f32::MAX, f32::min);
                    let at = drawn(offset, &mut fonts);
                    assert!(
                        (at - x).abs() <= nearest + 0.5,
                        "{line:?}: a click at {x} gives {offset}, drawn at {at}, and a caret is {nearest} from the click"
                    );
                    x += 1.0;
                }
            }
        }
    }

    /// A document in the editor with its colors, as the highlighter gives
    /// them: a word in bold or in italics is then of another face than
    /// the text around it.
    fn colored(mut doc: Document) -> Document {
        let source = std::sync::Arc::clone(&doc.source);
        let BlockKind::CodeBlock {
            language, lines, ..
        } = &doc.blocks[0].kind
        else {
            unreachable!("a file in the editor is a block of lines");
        };
        let spans = crate::style::highlight::spans(&source, lines, language.as_deref());
        crate::style::seams::Table::default().fold(
            &mut doc,
            &crate::style::highlight::Arrival {
                block: 0,
                start_line: 0,
                spans,
                seam: None,
                converged: false,
                reach: 0,
                speculative: false,
                slow: Vec::new(),
            },
        );
        doc
    }

    /// In a right-to-left text, a no-break space before or after a word
    /// in bold has its width, and the caret goes past it.
    #[test]
    fn the_caret_goes_past_a_no_break_space_beside_a_word_in_bold() {
        for source in ["שלום\u{a0}**עולם**\n", "hello **שלום**\u{a0}עולם\n"] {
            let doc = colored(load::code_document(Some("md"), source));
            let (l, mut fonts) = lay_at(&doc, 700.0, false);
            let space = at(&doc, "\u{a0}");
            let mut x = |offset| Caret::at(offset).geometry(&l, &doc, &mut fonts).unwrap().x;
            let (before, after) = (x(space), x(space + '\u{a0}'.len_utf8()));
            let wide = whitespace_advance(&mut fonts, &l, "\u{a0}");
            assert!(
                wide > 1.0 && (before - after - wide).abs() < 0.5,
                "{source:?}: the caret is at {before} before the space and at {after} after it, \
                 {wide} px wide"
            );
        }
    }

    /// A line of one direction has no such place: the caret at each of
    /// its offsets is where its run puts it, bit for bit.
    #[test]
    fn the_caret_on_a_line_of_one_direction_is_its_run_s() {
        for line in [
            "hello world, 55 times",
            "let x = hello(world);",
            "שלום עולם",
            "هذا نص عربي",
        ] {
            for doc in meeting_docs(line) {
                let (l, mut fonts) = lay_at(&doc, 600.0, false);
                let row = &lines_of(&l, &doc)[0];
                for offset in line
                    .char_indices()
                    .map(|(byte, _)| byte)
                    .chain([line.len()])
                {
                    let run = run_at(row, offset).expect("a run");
                    let by_run = run.x + x_of(&mut fonts, &l, &doc, run, offset);
                    let caret = Caret::at(offset).geometry(&l, &doc, &mut fonts).unwrap().x;
                    assert_eq!(caret, by_run, "{line:?} at {offset}");
                }
            }
        }
    }

    /// The rows of a file in the editor, as the caret walks them: lines
    /// of Latin, Hebrew and Arabic words, some with vowel marks, with
    /// blanks between the words, at the ends of a line and alone on a
    /// line, wrapped at a width a window can have, as a markdown source
    /// in its colors and as a text file.
    ///
    /// - Each offset has a seat. The rows of the seats of a line are
    ///   the rows the layout gave the line.
    /// - `Home` and `End` stay on their row.
    /// - A caret is in the column of its line or on the ink of its row,
    ///   unless it is among blanks that the shaper left out of the row
    ///   (`left_out`).
    /// - A no-break space has its width: the caret goes past it, up to
    ///   the edge of the column.
    /// - `Down` goes to the next row and `Up` to the row before, to a
    ///   seat near their column: 12 px from the nearest one, or a tab
    ///   in a text with tabs, since a tab is measured in its run alone
    ///   and can be wider there than in its line.
    /// - A click on a seat lands at it, and a click beside a row lands
    ///   on that row.
    /// - What finds a row from an offset alone, `row_top` and the
    ///   landing in the editor, finds the row of that offset's caret.
    ///
    /// A line of two directions is left out of four of them: the rows
    /// of its seats, the width of a no-break space, the seat nearest a
    /// column and the click on a seat.
    /// The shaper fills a row from the last word of a stretch that
    /// reads against its line, so the rows of such a line are not in
    /// the order of its bytes, and a click where two directions meet
    /// can land a few pixels from the caret it aimed at. A text with
    /// right-to-left words has no tab: the stop of a tab there is
    /// counted from its run, not from its line, and its caret can be
    /// a tab's width off. `internal/known.md` has both.
    #[test]
    #[ignore]
    fn fuzz_caret_rows() {
        use proptest::prelude::*;
        use proptest::test_runner::TestCaseError;

        const LATIN: &[&str] = &[
            "a",
            "be",
            "see",
            "delta,",
            "epsilon",
            "(zeta)",
            "eta-theta",
            "iota.",
            "a_word_that_is_longer_than_most_of_the_columns_of_the_measure_and_then_some",
        ];
        const RTL: &[&str] = &[
            "שלום",
            "עולם",
            "אז",
            "נניח,",
            "חיובי",
            "نص",
            "عربي",
            "طويل.",
            "يعتمد",
            "الدورة",
            "\u{5d5}\u{5b0}\u{5d0}\u{5b8}\u{5d4}",
            "\u{25cc}\u{5b8}",
            "**עולם**",
            "*نص*",
            "!",
        ];
        const OTHER: &[&str] = &[
            "5",
            "2026",
            "$x^2$",
            "**b**",
            "`code`",
            "-",
            "#",
            "1.",
            "e\u{301}",
            "\u{25cc}\u{5b8}",
            "-\u{650}",
        ];

        /// 0 for Latin words with numbers and marks, 1 for Hebrew and
        /// Arabic words alone, 2 for those with numbers and marks, 3
        /// for the two scripts. A line of 2 or 3 has two directions.
        fn word(script: u8, pick: usize) -> &'static str {
            let lists: &[&[&str]] = match script {
                0 => &[LATIN, LATIN, LATIN, OTHER],
                1 => &[RTL],
                2 => &[RTL, RTL, RTL, OTHER],
                _ => &[LATIN, RTL, RTL, OTHER],
            };
            let list = lists[pick % lists.len()];
            list[(pick / lists.len()) % list.len()]
        }

        fn near(a: DocY, b: DocY) -> bool {
            (a - b).abs() < 0.5
        }

        /// Whether an offset is among blanks that the shaper left out
        /// inside a row: it adds a word to a full row, past the column
        /// (`from` to `to`), without the blanks before it. Their caret
        /// has no place, and can be past the column when they are many
        /// (`internal/known.md`).
        fn left_out(lines: &[Line], offset: usize, from: f32, to: f32) -> bool {
            lines.iter().any(|line| {
                let before = line.runs.iter().any(|run| run.start + run.len < offset);
                let after = line.runs.iter().any(|run| run.start > offset);
                let on = |run: &MappedRun| run.start <= offset && offset <= run.start + run.len;
                let past = |run: &MappedRun| run.x < from - 0.5 || run.x + run.width > to + 0.5;
                before && after && !line.runs.iter().any(on) && line.runs.iter().any(past)
            })
        }

        fn check(
            fonts: &mut FontStore,
            text: &str,
            width: f32,
            plain: bool,
            one_direction: bool,
        ) -> Result<(), TestCaseError> {
            let doc = if plain {
                load::text_document(text)
            } else {
                colored(load::code_document(Some("md"), text))
            };
            let mut media = MediaCache::offline(PathBuf::from("."));
            let lay = layout(
                &doc,
                &Theme::default_dark(),
                fonts,
                &mut media,
                &ViewConfig::default(),
                width,
            );
            let case = format!("in {text:?} at {width}, plain {plain}");
            let BlockKind::CodeBlock { lines: body, .. } = &doc.blocks[0].kind else {
                unreachable!("a file in the editor is a block of lines");
            };
            let Some((x0, wrap)) = lay
                .code_lines
                .first()
                .map(|record| (record.x0, record.wrap_width))
            else {
                return Ok(());
            };

            // The seats: each offset, and what `Home` and `End` add.
            let mut seats: Vec<(Caret, CaretBox)> = Vec::new();
            for offset in (0..=text.len()).filter(|at| text.is_char_boundary(*at)) {
                let caret = Caret::at(offset);
                let seat = caret.geometry(&lay, &doc, fonts);
                prop_assert!(seat.is_some(), "no seat at {} {}", offset, case);
                seats.push((caret, seat.unwrap()));
            }
            for index in 0..seats.len() {
                let (caret, seat) = seats[index];
                let home = caret.step(Motion::Home, &lay, &doc, fonts, 0.0);
                let end = caret.step(Motion::End, &lay, &doc, fonts, 0.0);
                for (name, moved) in [("Home", home), ("End", end)] {
                    let at = moved.geometry(&lay, &doc, fonts);
                    prop_assert!(
                        at.is_some_and(|at| near(at.y, seat.y)),
                        "{} leaves its row from {} to {} {}",
                        name,
                        caret.offset,
                        moved.offset,
                        case
                    );
                    if !seats.iter().any(|(known, _)| *known == moved) {
                        seats.push((moved, at.unwrap()));
                    }
                }
            }

            let row_h = DocY::from(seats[0].1.h);
            let count = body.len();
            for line in 0..count {
                let (Some(range), Some(span)) = (
                    body.line_range(line),
                    lay.code_rows(0, line..line + 1, count),
                ) else {
                    continue;
                };
                let rows = ((span.end - span.start) / row_h).round() as usize;
                let mut seen: Vec<DocY> = seats
                    .iter()
                    .filter(|(caret, _)| caret.offset >= range.start && caret.offset <= range.end)
                    .map(|(_, at)| at.y)
                    .collect();
                seen.sort_by(|a, b| a.total_cmp(b));
                seen.dedup_by(|a, b| near(*a, *b));
                let on_rows = seen.iter().all(|y| {
                    let row = ((y - span.start) / row_h).round();
                    row >= 0.0 && (row as usize) < rows && near(span.start + row * row_h, *y)
                });
                prop_assert!(
                    on_rows,
                    "a seat of line {} is off the rows of its line, {:?}: seats at {:?} {}",
                    line,
                    span,
                    seen,
                    case
                );
                prop_assert!(
                    seen.len() == rows || !one_direction,
                    "line {} has {} rows and seats on {} {}",
                    line,
                    rows,
                    seen.len(),
                    case
                );
            }

            for (caret, at) in seats.iter().filter(|(caret, _)| !caret.row_end) {
                // An empty line has no row for `row_top`.
                let top = row_top(&lay, &doc, caret.offset);
                prop_assert!(
                    top.is_none_or(|top| near(top, at.y)),
                    "the row of {} is at {:?} and its caret at {} {}",
                    caret.offset,
                    top,
                    at.y,
                    case
                );
                let kept = landing(&lay, &doc, None, Some(caret.offset), at.y, at.h);
                prop_assert!(
                    kept == caret.offset,
                    "the editor opens at {} where {} was in view {}",
                    kept,
                    caret.offset,
                    case
                );
            }

            let mut blank = whitespace_advance(fonts, &lay, " ");
            if text.contains('\t') {
                blank = blank.max(whitespace_advance(fonts, &lay, "\t"));
            }
            let slack = 1.0;
            let lines = lines_of(&lay, &doc);
            for (caret, at) in &seats {
                if left_out(&lines, caret.offset, x0, x0 + wrap) {
                    continue;
                }
                let ink = lay.runs.iter().filter(|run| near(run.y, at.y));
                let left = ink.clone().map(|run| run.x).fold(x0, f32::min);
                let right = ink.map(|run| run.x + run.width).fold(x0 + wrap, f32::max);
                prop_assert!(
                    at.x >= left - slack && at.x <= right + slack,
                    "the caret at {} is at {}, out of {} to {} {}",
                    caret.offset,
                    at.x,
                    left,
                    right,
                    case
                );
            }

            for (space, wide) in text.match_indices('\u{a0}') {
                let seat = |offset: usize| {
                    let of = |(caret, _): &&(Caret, CaretBox)| *caret == Caret::at(offset);
                    seats.iter().find(of).map(|(_, at)| *at).unwrap()
                };
                let (before, after) = (seat(space), seat(space + wide.len()));
                let at_edge = (after.x - x0).abs() < slack || (after.x - x0 - wrap).abs() < slack;
                prop_assert!(
                    (after.x - before.x).abs() > 1.0
                        || at_edge
                        || !near(before.y, after.y)
                        || !one_direction,
                    "the no-break space at {} has no width, the caret is at {} on its two sides {}",
                    space,
                    after.x,
                    case
                );
            }

            let mut rows: Vec<DocY> = seats.iter().map(|(_, at)| at.y).collect();
            rows.sort_by(|a, b| a.total_cmp(b));
            rows.dedup_by(|a, b| near(*a, *b));
            let nearest = |row: DocY, goal: f32| {
                seats
                    .iter()
                    .filter(|(_, at)| near(at.y, row))
                    .map(|(_, at)| (at.x - goal).abs())
                    .fold(f32::MAX, f32::min)
            };
            for goal in [x0, x0 + wrap / 2.0, x0 + wrap] {
                for (motion, name) in [(Motion::Down, "Down"), (Motion::Up, "Up")] {
                    let mut order = rows.clone();
                    if motion == Motion::Up {
                        order.reverse();
                    }
                    let start = seats
                        .iter()
                        .filter(|(_, at)| near(at.y, order[0]))
                        .min_by(|a, b| (a.1.x - goal).abs().total_cmp(&(b.1.x - goal).abs()))
                        .map(|(caret, _)| *caret)
                        .unwrap();
                    let mut caret = Caret {
                        goal: Some(goal),
                        ..start
                    };
                    for pair in order.windows(2) {
                        let next = caret.step(motion, &lay, &doc, fonts, 0.0);
                        let at = next.geometry(&lay, &doc, fonts);
                        prop_assert!(
                            at.is_some_and(|at| near(at.y, pair[1])),
                            "{} from {} lands at {} on {:?}, not on the row at {} {}",
                            name,
                            caret.offset,
                            next.offset,
                            at.map(|at| at.y),
                            pair[1],
                            case
                        );
                        let far = (at.unwrap().x - goal).abs();
                        let best = nearest(pair[1], goal);
                        prop_assert!(
                            far <= best + blank.max(12.0) || !one_direction,
                            "{} from {} lands at {}, {} from its column {} where a seat is {} from it {}",
                            name,
                            caret.offset,
                            next.offset,
                            far,
                            goal,
                            best,
                            case
                        );
                        caret = next;
                    }
                }
            }

            for (caret, at) in &seats {
                let y = at.y + DocY::from(at.h) / 2.0;
                let placed = place(&lay, &doc, fonts, at.x, y);
                let found = placed.and_then(|placed| placed.geometry(&lay, &doc, fonts));
                prop_assert!(
                    !one_direction
                        || found.is_some_and(|found| {
                            near(found.y, at.y) && (found.x - at.x).abs() <= 1.0
                        }),
                    "a click on the caret of {} at {} lands at {:?}, {:?} {}",
                    caret.offset,
                    at.x,
                    placed.map(|placed| placed.offset),
                    found.map(|found| (found.x, found.y)),
                    case
                );
            }
            for row in &rows {
                for x in [x0 - 40.0, x0 + wrap + slack + 40.0] {
                    let placed = place(&lay, &doc, fonts, x, row + row_h / 2.0);
                    let found = placed.and_then(|placed| placed.geometry(&lay, &doc, fonts));
                    prop_assert!(
                        found.is_some_and(|found| near(found.y, *row)),
                        "a click beside the row at {} lands at {:?} on {:?} {}",
                        row,
                        placed.map(|placed| placed.offset),
                        found.map(|found| found.y),
                        case
                    );
                }
            }
            Ok(())
        }

        let fonts = std::cell::RefCell::new(FontStore::new());
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        let blank = prop_oneof![
            12 => Just(" ".to_string()),
            2 => Just("  ".to_string()),
            2 => Just("\u{a0}".to_string()),
            1 => (3usize..40).prop_map(|n| " ".repeat(n)),
            1 => (1usize..6).prop_map(|n| "\t".repeat(n)),
            1 => Just(String::new()),
        ]
        .boxed();
        // Before and after the words of a line: nothing, spaces, the
        // four spaces Tab types in a markdown file, tabs.
        let edge = prop_oneof![
            6 => Just(String::new()),
            1 => (1usize..30).prop_map(|n| " ".repeat(n)),
            1 => (1usize..5).prop_map(|n| "    ".repeat(n)),
            1 => (1usize..8).prop_map(|n| "\t".repeat(n)),
        ]
        .boxed();
        let line = (
            edge.clone(),
            prop::collection::vec((0usize..1000, blank), 0..14),
            edge,
        );
        proptest!(config, |(
            lines in prop::collection::vec(line, 1..5),
            script in 0u8..4,
            width in 240.0_f32..900.0,
            plain in any::<bool>(),
        )| {
            let mut text = String::new();
            for (lead, words, tail) in &lines {
                text.push_str(lead);
                for (pick, blank) in words {
                    text.push_str(word(script, *pick));
                    text.push_str(blank);
                }
                text.push_str(tail);
                text.push('\n');
            }
            text.push_str("end");
            if script > 0 {
                text = text.replace('\t', " ");
            }
            check(&mut fonts.borrow_mut(), &text, width, plain, script < 2)?;
        });
    }
}
