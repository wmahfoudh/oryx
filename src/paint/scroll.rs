//! Scroll clamping and the band cache. Scrolling inside the band is a
//! memcpy slice; the band repaints recentered only near its edges.

use std::ops::Range;
use std::time::{Duration, Instant};

use crate::doc::images::MediaCache;
use crate::doc::model::{BlockKind, Document};
use crate::layout::{DecoRect, DocY, LayoutDoc};
use crate::style::fonts::FontStore;
use crate::style::theme::Theme;

pub fn clamp(y: DocY, doc_height: DocY, viewport_h: f32) -> DocY {
    y.clamp(0.0, (doc_height - DocY::from(viewport_h)).max(0.0))
}

/// How often the edge scroll of a selection drag advances the view: the
/// frame, as the fling's tick. A move during a drag costs about a
/// millisecond on the window's thread at every tier (Task 347).
pub const EDGE_SCROLL_TICK: Duration = Duration::from_millis(16);

/// The bounds of the three bands of `edge_speed`, in rows past the
/// edge: near, up to a row and a half; middle, up to three; far beyond.
const EDGE_NEAR: f32 = 1.5;
const EDGE_FAR: f32 = 3.0;

/// The edge of the view a held pointer is at or past.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edge {
    Top,
    Bottom,
}

/// The edge a pointer's y (the window's pixels) is at or past, with the
/// pixels past it: 0 on the edge's own pixel row, which counts so that a
/// maximized window, where the pointer cannot leave, scrolls too. None
/// inside the view.
pub fn edge_of(y: f32, view_h: f32) -> Option<(Edge, f32)> {
    let bottom = view_h - 1.0;
    if y <= 0.0 {
        Some((Edge::Top, -y))
    } else if y >= bottom {
        Some((Edge::Bottom, y - bottom))
    } else {
        None
    }
}

/// The speed of the edge scroll in rows a second, for a pointer
/// `rows_past` the edge on a view of `rows_in_view` rows. VS Code's
/// curve: a view a second on the edge, growing with the distance, ten
/// views a second and more far out; the floors keep a short view
/// moving.
pub fn edge_speed(rows_past: f32, rows_in_view: f32) -> f32 {
    let (views_added, floor) = if rows_past <= EDGE_NEAR {
        (1.0, 30.0)
    } else if rows_past <= EDGE_FAR {
        (2.0, 60.0)
    } else {
        (7.0, 200.0)
    };
    (rows_in_view * (views_added + rows_past)).max(floor)
}

/// The y the selection's end is placed at during a drag: the pointer's
/// y clamped to the view's pixel rows, so the end is never above or
/// below the view.
pub fn edge_clamp(y: f32, view_h: f32) -> f32 {
    y.clamp(0.0, (view_h - 1.0).max(0.0))
}

/// The edge scroll of a selection drag: the edge the pointer is at or
/// past with the pixels past it, and the instant the view last stepped
/// (the pointer's arrival at the edge, before the first tick). Idle
/// while the pointer is inside the view or no drag is live.
#[derive(Debug, Default)]
pub struct EdgeScroll {
    edge: Option<(Edge, f32)>,
    last: Option<Instant>,
}

impl EdgeScroll {
    /// The pointer moved to `y` during a live drag: at or past an edge
    /// the scroll runs, its clock started now when it was idle; inside,
    /// it stops.
    pub fn moved(&mut self, y: f32, view_h: f32, now: Instant) {
        self.edge = edge_of(y, view_h);
        self.last = self.edge.map(|_| self.last.unwrap_or(now));
    }

    /// The drag ended: the scroll stops.
    pub fn stop(&mut self) {
        self.edge = None;
        self.last = None;
    }

    pub fn running(&self) -> bool {
        self.edge.is_some()
    }

    /// The next tick while the scroll runs, `EDGE_SCROLL_TICK` after the
    /// last: the loop's wake.
    pub fn due(&self) -> Option<Instant> {
        self.edge.and(self.last).map(|last| last + EDGE_SCROLL_TICK)
    }

    /// A pass of the loop: the step in pixels toward the edge when the
    /// tick is due, the speed times the time since the last tick,
    /// negative upward. None while idle, and before the tick is due: the
    /// frame a tick asks for brings a pass of its own, which must not
    /// tick again at once, or the loop spins at the frame's pace.
    pub fn tick(&mut self, now: Instant, row_h: f32, view_h: f32) -> Option<f32> {
        let (edge, past) = self.edge?;
        let last = self.last?;
        if now < last + EDGE_SCROLL_TICK {
            return None;
        }
        self.last = Some(now);
        let elapsed = now.duration_since(last).as_secs_f32();
        let step = edge_speed(past / row_h, view_h / row_h) * elapsed * row_h;
        Some(match edge {
            Edge::Top => -step,
            Edge::Bottom => step,
        })
    }
}

/// The source offset of what stands at the top of the view: the start
/// of the block there, and inside a code block whose lines are the
/// source's own, the start of the line there, or of the piece there in
/// a line longer than `LONG_LINE`. A code or text file is one such
/// block, so its place is a line, not the top of the file.
/// The block is looked up on the page, not in the order of the source:
/// a footnote definition stands at the end of the page, and the blocks
/// of a closed details group are not on it.
pub fn top_offset(lay: &LayoutDoc, doc: &Document, scroll_y: DocY) -> usize {
    let at = lay
        .block_at(scroll_y + 1.0)
        .filter(|&index| index < doc.blocks.len());
    let Some(index) = at else {
        return 0;
    };
    let block = &doc.blocks[index];
    if let BlockKind::CodeBlock { lines, .. } = &block.kind {
        let place = lay
            .code_place_at(index, lines.len(), scroll_y + 1.0)
            .and_then(|(line, byte)| Some(lines.line_range(line)?.start + byte));
        if let Some(offset) = place {
            return offset;
        }
    }
    block.range.start
}

/// The line of a code block an offset stands on and the offset's byte
/// in it, for a block whose lines are the source's own.
fn line_place(doc: &Document, block: usize, offset: usize) -> Option<(usize, usize)> {
    let BlockKind::CodeBlock { lines, .. } = &doc.blocks[block].kind else {
        return None;
    };
    let line = lines
        .row_at(&doc.source, offset)?
        .min(lines.len().checked_sub(1)?);
    let start = lines.line_range(line)?.start;
    Some((line, offset.saturating_sub(start)))
}

/// Where a source offset stands on the page, the inverse of
/// `top_offset`: the top of its block, or of its line inside a code
/// block whose lines answer for a source offset, or of its piece in a
/// line longer than `LONG_LINE`. None before the pass places the
/// block.
pub fn offset_top(lay: &LayoutDoc, doc: &Document, offset: usize) -> Option<DocY> {
    let block = doc.block_at_offset(offset)?;
    if let Some((line, byte)) = line_place(doc, block, offset) {
        return lay.approx_top_at(block, line, byte);
    }
    let line = match &doc.blocks[block].kind {
        BlockKind::CodeBlock { lines, .. } if !lines.is_empty() => lines
            .row_at(&doc.source, offset)
            .map_or(0, |row| row.min(lines.len() - 1)),
        _ => 0,
    };
    lay.approx_top(block, line)
}

/// The top and the bottom of what `offset_top` answers for: the block
/// of a source offset, or its line inside a code block whose lines
/// answer for a source offset, or its piece in a line longer than
/// `LONG_LINE`. None before the pass places the block.
pub fn offset_span(lay: &LayoutDoc, doc: &Document, offset: usize) -> Option<Range<DocY>> {
    let block = doc.block_at_offset(offset)?;
    if lay.draws(block) {
        return lay.block_span(block);
    }
    if let Some((line, byte)) = line_place(doc, block, offset) {
        return lay.code_span_at(block, line, byte);
    }
    if let BlockKind::CodeBlock { lines, .. } = &doc.blocks[block].kind {
        if let Some(row) = lines.row_at(&doc.source, offset) {
            let line = row.min(lines.len().saturating_sub(1));
            // The lines tile the block, so a line ends where the next
            // one starts.
            let top = lay.approx_top(block, line)?;
            let bottom = lay.approx_top(block, line + 1)?;
            return Some(top..bottom.max(top));
        }
    }
    lay.block_span(block)
}

/// The source bytes of the piece holding `offset`, in a code line
/// longer than `LONG_LINE`. None for any other place.
pub fn offset_piece(lay: &LayoutDoc, doc: &Document, offset: usize) -> Option<(usize, usize)> {
    let block = doc.block_at_offset(offset)?;
    let (line, byte) = line_place(doc, block, offset)?;
    let piece = lay.code_piece_at(block, line, byte)?;
    let start = offset - byte;
    Some((start + piece.start, start + piece.end))
}

/// The source bytes of the pieces around `offset` in a code line longer
/// than `LONG_LINE`: the piece holding it, `before` pieces above and
/// `after` below, within the line. None for any other place.
pub fn pieces_around(
    lay: &LayoutDoc,
    doc: &Document,
    offset: usize,
    before: usize,
    after: usize,
) -> Option<Range<usize>> {
    let block = doc.block_at_offset(offset)?;
    let (line, byte) = line_place(doc, block, offset)?;
    let start = offset - byte;
    let mut piece = lay.code_piece_at(block, line, byte)?;
    for _ in 0..before {
        if piece.start == 0 {
            break;
        }
        piece.start = lay.code_piece_at(block, line, piece.start - 1)?.start;
    }
    for _ in 0..after {
        let next = lay.code_piece_at(block, line, piece.end)?;
        if next.end <= piece.end {
            break;
        }
        piece.end = next.end;
    }
    Some(start + piece.start..start + piece.end)
}

/// The source offset at `share` of a file of one block of lines, from 0
/// at its start to 1 at its end: the start of the line there, or of
/// the piece there in a line longer than `LONG_LINE`. While such a file
/// is measured, the scrollbar's thumb stands for a share of its bytes,
/// since the height of the page is not known yet. Zero for any other
/// document.
pub fn offset_at_share(lay: &LayoutDoc, doc: &Document, share: f32) -> usize {
    let Some(BlockKind::CodeBlock { lines, .. }) = doc.blocks.first().map(|b| &b.kind) else {
        return 0;
    };
    let len = doc.source.len();
    let at = ((len as f64 * f64::from(share.clamp(0.0, 1.0))) as usize).min(len);
    let Some(row) = lines.row_at(&doc.source, at) else {
        return 0;
    };
    let row = row.min(lines.len().saturating_sub(1));
    let Some(line) = lines.line_range(row) else {
        return 0;
    };
    let byte = at.clamp(line.start, line.end) - line.start;
    match lay.code_piece_at(0, row, byte) {
        Some(piece) => line.start + piece.start,
        None => line.start,
    }
}

/// The share of the file's bytes that stand before `offset`.
pub fn share_of_offset(doc: &Document, offset: usize) -> f32 {
    let len = doc.source.len().max(1);
    (offset.min(len) as f64 / len as f64) as f32
}

/// What stands at the top of a view, kept so that a new layout of the
/// same text shows it there again: after a zoom step, a new width or a
/// new font, the page above the view has another height, and the
/// scroll as a distance in pixels would show other lines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TopPlace {
    /// The source offset `top_offset` answers for the view: a block,
    /// or a line of a code or text file.
    pub offset: usize,
    /// How far under the top of that block or line the top edge of the
    /// view stood.
    above: DocY,
    /// The height of that block or line in the layout the place was
    /// taken from.
    height: DocY,
    /// The heights are those of the whole block, since its line did
    /// not hold the top edge.
    whole: bool,
    /// The source bytes of the piece at `offset`, in a line longer than
    /// `LONG_LINE`. An edit cuts again the pieces it touches, and a new
    /// pass cuts the line from its start: the new layout can hold
    /// other pieces of the same text.
    piece: Option<(usize, usize)>,
}

impl TopPlace {
    /// The place at the top of the view at `scroll_y`. None at the top
    /// of the file and inside the margin above the first block, where
    /// the distance itself is the place, and before the pass has placed
    /// a block.
    pub fn of(lay: &LayoutDoc, doc: &Document, scroll_y: DocY) -> Option<TopPlace> {
        let offset = top_offset(lay, doc, scroll_y);
        let block = doc.block_at_offset(offset)?;
        let holds = |span: &Range<DocY>| span.start <= scroll_y + 1.0 && scroll_y <= span.end;
        let (span, whole) = match offset_span(lay, doc, offset).filter(holds) {
            Some(span) => (span, false),
            None => (lay.block_span(block)?, true),
        };
        if scroll_y + 1.0 < span.start {
            return None;
        }
        Some(TopPlace {
            offset,
            above: (scroll_y - span.start).max(0.0),
            height: span.end - span.start,
            whole,
            piece: offset_piece(lay, doc, offset).filter(|_| !whole),
        })
    }

    /// The scroll that shows the place again on a layout of the same
    /// text: the same share of the block or the line stands above the
    /// top edge. A layout that left the block as it was answers the
    /// scroll the place was taken at. None before the pass places the
    /// block.
    ///
    /// In a long line whose pieces are not those the place was taken
    /// from, the byte that stood at the top edge is placed again: the
    /// same share of the piece's bytes as of its height, in the old
    /// piece and in the new one.
    pub fn scroll(&self, lay: &LayoutDoc, doc: &Document) -> Option<DocY> {
        if let Some((from, to)) = self.piece.filter(|_| self.height > 0.0) {
            let share = (self.above / self.height).clamp(0.0, 1.0);
            let byte = (from + ((to - from) as DocY * share) as usize).min(to.saturating_sub(1));
            match offset_piece(lay, doc, byte) {
                Some(piece) if piece != (from, to) => {
                    let span = offset_span(lay, doc, byte)?;
                    let share = (byte - piece.0) as DocY / (piece.1 - piece.0).max(1) as DocY;
                    return Some(span.start + (span.end - span.start) * share);
                }
                _ => {}
            }
        }
        let span = if self.whole {
            lay.block_span(doc.block_at_offset(self.offset)?)?
        } else {
            offset_span(lay, doc, self.offset)?
        };
        let height = span.end - span.start;
        let above = if height == self.height || self.height <= 0.0 {
            self.above
        } else {
            self.above * height / self.height
        };
        Some(span.start + above)
    }
}

/// The line of its block an offset stands on, counted as the editor
/// counts rows: a line's break belongs to the line, and past the final
/// break stands the row the caret opens there. A code block's line
/// table answers by a binary search, where a count of the breaks from
/// the block's start grew with the file on every call; a body with text
/// of its own whose source lines are not recorded still counts them.
pub fn source_row(doc: &Document, block: usize, offset: usize) -> usize {
    let Some(block) = doc.blocks.get(block) else {
        return 0;
    };
    if let BlockKind::CodeBlock { lines, .. } = &block.kind {
        if let Some(row) = lines.row_at(&doc.source, offset) {
            return row;
        }
    }
    let start = block.range.start;
    let end = offset.min(doc.source.len()).max(start);
    doc.source[start..end].matches('\n').count()
}

/// The top of the row `source_row` answers for an offset, from the
/// block table: its line's, or its piece's in a line longer than
/// `LONG_LINE`.
pub fn table_row_top(lay: &LayoutDoc, doc: &Document, block: usize, offset: usize) -> Option<DocY> {
    let row = source_row(doc, block, offset);
    match line_place(doc, block, offset) {
        Some((line, byte)) if line == row => lay.approx_top_at(block, line, byte),
        _ => lay.approx_top(block, row),
    }
}

/// How far under the top of the view a landing stands its block, when
/// `below` was asked for a line inside it that draws no row of its own,
/// an image's, a rule's or a diagram's. A block that would run past the bottom edge
/// is lifted until it shows whole, and one taller than the view stands
/// at the top edge, so the reader sees where it starts. A line that is
/// placed by itself (`LayoutDoc::places_lines`) keeps `below`.
pub fn fitted_below(
    lay: &LayoutDoc,
    doc: &Document,
    offset: usize,
    below: DocY,
    view_h: f32,
) -> DocY {
    let Some(block) = doc.block_at_offset(offset) else {
        return below;
    };
    if lay.places_lines(doc, block) {
        return below;
    }
    match lay.block_span(block) {
        Some(span) => fit(below, span.end - span.start, view_h),
        None => below,
    }
}

/// Where the row of the source line holding `offset` stands before the
/// page has drawn it: its block's top plus the line's share of the
/// block's height, counted in bytes. Only for a line with text in a
/// block drawn as rows of text, whose exact row the frame finds once
/// the slide draws it (`caret::line_top`); None for a blank line, for
/// the other blocks, and before the pass places the block.
pub fn line_estimate(lay: &LayoutDoc, doc: &Document, offset: usize) -> Option<DocY> {
    // A code block is none of the blocks estimated below. Said before
    // the search for the line's ends, which would read a file of one
    // line whole.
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
    if source[start..end].trim().is_empty() {
        return None;
    }
    let index = doc.block_at_offset(end)?;
    let block = &doc.blocks[index];
    let rows = matches!(
        block.kind,
        BlockKind::Heading { .. }
            | BlockKind::Paragraph { .. }
            | BlockKind::ListItem { .. }
            | BlockKind::Table { .. }
            | BlockKind::FootnoteDef { .. }
            | BlockKind::Summary { .. }
    );
    if !rows {
        return None;
    }
    let span = lay.block_span(index)?;
    let share = start.saturating_sub(block.range.start) as DocY / block.range.len().max(1) as DocY;
    Some(span.start + share.min(1.0) * (span.end - span.start))
}

/// A top the edge already cut keeps its height.
fn fit(below: DocY, block_h: DocY, view_h: f32) -> DocY {
    if below <= 0.0 {
        return below;
    }
    below.min((DocY::from(view_h) - block_h).max(0.0))
}

/// The offset a frame paints the page at: the scroll position floored
/// to a whole device pixel. The position itself keeps its fraction,
/// since a touchpad delivers fractions of a pixel per event and a slow
/// scroll accumulates them; the frame reads this once and hands it to
/// every path, the direct paint, the band, its slice and the overlays,
/// so no two frames of one position land a pixel apart.
pub fn frame_offset(scroll_y: DocY) -> DocY {
    scroll_y.floor()
}

/// How long a window size holds still before a deferred relayout runs.
pub const SETTLE: Duration = Duration::from_millis(150);

/// A scroll position held while the pass streams is restorable once the
/// placed document is tall enough to show it, which is exactly when
/// clamping leaves it alone.
pub fn reached(target: DocY, doc_height: DocY, viewport_h: f32) -> bool {
    clamp(target, doc_height, viewport_h) >= target
}

/// A jump to the bottom of a document the pass is still placing. The
/// placed height is the whole height Oryx knows, so such a jump lands
/// short of the file's end; the intent is held instead of being spent
/// on the spot, and the completing pass seats the view where the
/// reader asked to go. The view holds still while the document grows,
/// since a page moving on its own reads as a fault, and a reader who
/// scrolls away in the meantime releases the hold rather than being
/// pulled to the end later.
#[derive(Debug, Default, Clone, Copy)]
pub struct BottomHold {
    held: bool,
    /// Where the jump left the view. Nothing moves it while the hold
    /// stands, so a different position means the reader took over.
    seated: DocY,
}

impl BottomHold {
    /// Records a jump that landed at `seated`. Against a complete pass
    /// the bottom is the document's own and nothing is held.
    pub fn take(&mut self, seated: DocY, pass_complete: bool) {
        self.held = !pass_complete;
        self.seated = seated;
    }

    pub fn clear(&mut self) {
        self.held = false;
    }

    /// Whether a jump to the bottom waits for the pass to end with the
    /// view still where the jump left it: the hold `settle` would spend.
    pub fn held_at(&self, scroll_y: DocY) -> bool {
        self.held && scroll_y == self.seated
    }

    /// Whether this slice must seat the view on the completed
    /// document's bottom, which spends the hold. A view that has moved
    /// since the jump belongs to the reader again and releases the
    /// hold unspent.
    pub fn settle(&mut self, scroll_y: DocY, pass_complete: bool) -> bool {
        if !self.held {
            return false;
        }
        if scroll_y != self.seated {
            self.held = false;
            return false;
        }
        if !pass_complete {
            return false;
        }
        self.held = false;
        true
    }
}

/// A resize drag delivers a new width per frame. Restarting a pass that
/// cannot finish inside one slice would strand the reader at the top for
/// the whole drag, so the current layout is kept until the size settles.
pub fn defer_relayout(last_pass: Duration, slice: Duration) -> bool {
    last_pass > slice
}

/// Whether a resize that has held still lays the page out again, for
/// a layout made at `laid_width` and a page that is now `avail` wide.
/// A layout is made for a width, so a new height alone lays nothing
/// out; a comic's page states carry the height and drop their own
/// layout. `avail` is None for a window with no size, which no frame
/// draws.
pub fn relayout_after_resize(laid_width: f32, avail: Option<f32>) -> bool {
    avail.is_some_and(|avail| avail != laid_width)
}

/// How far outside its rows the ink of a line can stand, for a patch
/// of `rows`: `reach`, the tallest line of the view, on a page. In a
/// file of lines each row has one height and no line is a heading, so
/// the ink of a line stands within one row of it. One row is then the
/// bound, and the strip of a key is half as tall.
fn patch_reach(layout: &LayoutDoc, doc: &Document, rows: &Range<DocY>, reach: f32) -> f32 {
    if !super::gutter::numbered(doc) {
        return reach;
    }
    crate::layout::code_lines_in(layout, doc, rows.clone())
        .into_iter()
        .find_map(|(block, lines)| layout.code_line_seat(block, lines.start))
        .map_or(reach, |seat| reach.min(seat.height))
}

/// Painted pixels for `[y_top, y_top + height)` at full window width,
/// covering the viewport plus two viewport heights above and below.
pub struct BandCache {
    pub pixels: Vec<u32>,
    pub y_top: DocY,
    pub width: u32,
    pub height: u32,
    pub doc_height: DocY,
    /// Painted while the layout could not slide its window: the pass
    /// was inside a code block, so lines of the band may be missing,
    /// and the line numbers under the top of the block are.
    pub partial: bool,
    /// Painted with no rectangle over the document, a selection's or a
    /// search's. `patch` paints the document alone, so it leaves a band
    /// that holds such rectangles to be painted whole.
    pub plain: bool,
}

impl BandCache {
    /// Paints a band recentered on `scroll_y`: five viewport heights,
    /// clamped so it never starts above the document top. `numbers` is
    /// the line numbers' color, None when they are off. `tail` is the
    /// empty space the view can show under the end of the page, zero
    /// but in typewriter mode: the band reaches that far down, so that
    /// it holds a view there.
    #[allow(clippy::too_many_arguments)]
    pub fn repaint(
        layout: &LayoutDoc,
        doc: &crate::doc::model::Document,
        theme: &Theme,
        fonts: &mut FontStore,
        media: &mut MediaCache,
        extra: &[DecoRect],
        numbers: Option<crate::style::theme::Rgba>,
        scroll_y: DocY,
        width: u32,
        viewport_h: u32,
        tail: DocY,
    ) -> BandCache {
        let height = viewport_h * 5;
        let doc_height = layout.height;
        let y_top = BandCache::top(scroll_y, viewport_h, doc_height + tail);
        let pixels = super::band_numbered(
            layout, doc, theme, fonts, media, extra, numbers, y_top, width, height,
        );
        BandCache {
            pixels,
            y_top,
            width,
            height,
            doc_height,
            partial: !layout.slides(),
            plain: extra.is_empty(),
        }
    }

    /// Paints the rows `rows` of the document again, in place: what a
    /// key or a recolor changed when no row moved. `reach` is how far
    /// the ink of a line can stand outside its rows, the tallest line
    /// of the view. The rows are copied a reach wider than asked, and
    /// painted a reach wider than copied, so that the ink of the lines
    /// around them is in the copy as a whole paint has it. Answers
    /// false when the band cannot take it, and the band is then to be
    /// dropped: a band with rectangles over the document, one painted
    /// in part, a document whose height changed, a layout that holds
    /// its window and cannot slide it.
    #[allow(clippy::too_many_arguments)]
    pub fn patch(
        &mut self,
        layout: &LayoutDoc,
        doc: &crate::doc::model::Document,
        theme: &Theme,
        fonts: &mut FontStore,
        media: &mut MediaCache,
        numbers: Option<crate::style::theme::Rgba>,
        rows: Range<DocY>,
        reach: f32,
    ) -> bool {
        // `partial` says something of a layout that holds a window
        // only: one that keeps each row cannot slide, and misses none.
        let windowed = layout.window_span().is_some();
        if !self.plain
            || layout.height != self.doc_height
            || (windowed && (self.partial || !layout.slides()))
        {
            return false;
        }
        let reach = DocY::from(patch_reach(layout, doc, &rows, reach).max(0.0).ceil());
        let band_bottom = self.y_top + DocY::from(self.height);
        let first = (rows.start.floor() - reach).max(self.y_top);
        let last = (rows.end.ceil() + reach).min(band_bottom);
        if first >= last {
            // The rows are outside the band.
            return true;
        }
        // Whole pixels from the band's own top, which is whole: the
        // strip is drawn on the pixels a whole paint gives its rows.
        // That holds for a line the band's top cuts, since the painter
        // takes the floor of a place.
        let top = (first - reach).max(0.0);
        let height = (last + reach - top) as u32;
        let strip = super::band_numbered(
            layout,
            doc,
            theme,
            fonts,
            media,
            &[],
            numbers,
            top,
            self.width,
            height,
        );
        let width = self.width as usize;
        let from = (first - top) as usize * width;
        let to = (first - self.y_top) as usize * width;
        let len = (last - first) as usize * width;
        match (
            strip.get(from..from + len),
            self.pixels.get_mut(to..to + len),
        ) {
            (Some(new), Some(old)) => {
                old.copy_from_slice(new);
                true
            }
            _ => false,
        }
    }

    /// The top of a band painted for a view at `scroll_y`: two views
    /// above it, and never above the document's top nor less than five
    /// views above its end.
    pub fn top(scroll_y: DocY, viewport_h: u32, doc_height: DocY) -> DocY {
        let max_top = (doc_height - (viewport_h * 5) as DocY).max(0.0);
        (scroll_y - (2 * viewport_h) as DocY)
            .clamp(0.0, max_top)
            .floor()
    }

    /// True when the viewport nears a band edge that is not a document edge.
    pub fn needs_repaint(&self, scroll_y: DocY, viewport_h: f32) -> bool {
        let bottom = self.y_top + self.height as DocY;
        let view_bottom = scroll_y + DocY::from(viewport_h);
        if scroll_y < self.y_top || view_bottom > bottom {
            return true;
        }
        let margin = DocY::from(viewport_h) * 0.5;
        (scroll_y - self.y_top < margin && self.y_top > 0.0)
            || (bottom - view_bottom < margin && bottom < self.doc_height)
    }

    /// True when the band was painted while the layout could not slide
    /// its window, and the layout can slide it now. The layout then
    /// has the lines and the line numbers that the band lacks, so the
    /// band is painted again, though the view did not move.
    pub fn outdated(&self, layout: &LayoutDoc) -> bool {
        self.partial && layout.slides()
    }

    /// The viewport slice at `scroll_y`, without repainting.
    pub fn view(&self, scroll_y: DocY, viewport_h: u32) -> &[u32] {
        let offset_rows =
            (((scroll_y - self.y_top).max(0.0)) as u32).min(self.height.saturating_sub(viewport_h));
        let start = (offset_rows * self.width) as usize;
        let end = start + (viewport_h * self.width) as usize;
        &self.pixels[start..end.min(self.pixels.len())]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::load;
    use crate::layout::{layout, ViewConfig};
    use std::path::PathBuf;

    fn lay_of(doc: &Document) -> LayoutDoc {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        layout(
            doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            2000.0,
        )
    }

    fn code_lines(count: usize) -> String {
        (1..=count)
            .map(|i| format!("let line_{i} = {i};\n"))
            .collect()
    }

    fn lay_at(doc: &Document, zoom: f32, width: f32) -> LayoutDoc {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig {
            zoom,
            ..ViewConfig::default()
        };
        layout(
            doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            width,
        )
    }

    /// Paragraphs of several rows, each naming itself.
    fn paragraphs(count: usize) -> String {
        (1..=count)
            .map(|i| {
                format!(
                    "Paragraph {i}: the reader follows this text across the page, and each \
                     paragraph is long enough to take several rows at the width of the \
                     window, so a change of size moves the breaks of its lines.\n\n"
                )
            })
            .collect()
    }

    /// The share of a file and its offset: the start of the line at
    /// that share of the bytes, the start of the piece in a very long
    /// line, and back within a line's or a piece's worth.
    #[test]
    fn a_share_of_a_file_is_an_offset_and_back() {
        use crate::doc::load;
        let dir = std::env::temp_dir().join("oryx-share");
        std::fs::create_dir_all(&dir).unwrap();
        let long: String = (0..20_000).map(|i| format!("word{i} ")).collect();
        let text = format!(
            "{}{long}\n{}",
            "a short line\n".repeat(2_000),
            "the end\n".repeat(500)
        );
        let path = dir.join("share.txt");
        std::fs::write(&path, &text).unwrap();
        let doc = load::open(&path, None).unwrap().document;
        let mut fonts = crate::style::fonts::FontStore::new();
        let mut media = crate::doc::images::MediaCache::offline(std::path::PathBuf::from("."));
        let lay = crate::layout::layout(
            &doc,
            &crate::style::theme::Theme::default_dark(),
            &mut fonts,
            &mut media,
            &crate::layout::ViewConfig::default(),
            800.0,
        );
        assert_eq!(offset_at_share(&lay, &doc, 0.0), 0);
        assert_eq!(offset_at_share(&lay, &doc, -1.0), 0);
        // The end: the last line's start.
        let last = offset_at_share(&lay, &doc, 1.0);
        assert!(
            text[last..].starts_with("the end") && text.len() - last <= 8,
            "{last}"
        );
        // Among the short lines: a line's start.
        let at = offset_at_share(&lay, &doc, 0.05);
        assert!(at > 0 && text[at..].starts_with("a short line") && &text[at - 1..at] == "\n");
        // Inside the long line: a piece's start, within 8 KB.
        let line_start = "a short line\n".len() * 2_000;
        for share in [0.3_f32, 0.5, 0.7] {
            let at = offset_at_share(&lay, &doc, share);
            let aimed = (text.len() as f32 * share) as usize;
            assert!(
                at > line_start && at <= aimed && aimed - at <= 8192,
                "{share}: {at}"
            );
            assert_eq!(pieces_around(&lay, &doc, at, 0, 0).unwrap().start, at);
            let back = share_of_offset(&doc, at);
            assert!(
                (back - share).abs() < 8192.0 / text.len() as f32 + 1e-4,
                "{share} {back}"
            );
        }
        assert_eq!(share_of_offset(&doc, text.len() + 5), 1.0);
    }

    #[test]
    fn the_block_at_the_top_of_the_view_stays_there_at_another_text_size() {
        let source = paragraphs(120);
        let doc = crate::doc::markdown::parse(source.as_str());
        let start = source.find("Paragraph 90:").unwrap();
        let before = lay_at(&doc, 1.0, 700.0);
        let span = offset_span(&before, &doc, start).expect("the paragraph is placed");
        // The top edge of the view cuts the paragraph in its middle.
        let scroll = span.start + (span.end - span.start) / 2.0;
        let place = TopPlace::of(&before, &doc, scroll).expect("a block stands at the top");
        assert_eq!(place.offset, start);
        for (zoom, width) in [(1.6, 700.0), (0.7, 700.0), (1.0, 450.0)] {
            let after = lay_at(&doc, zoom, width);
            let kept = place.scroll(&after, &doc).expect("the paragraph is placed");
            assert_eq!(
                top_offset(&after, &doc, kept),
                start,
                "the same paragraph at the top, zoom {zoom}, width {width}"
            );
            let span = offset_span(&after, &doc, start).unwrap();
            let share = (kept - span.start) / (span.end - span.start);
            assert!(
                (share - 0.5).abs() < 0.01,
                "the same share of it above the edge: {share}"
            );
        }
        // What the page did before: the distance times the zoom ratio.
        let after = lay_at(&doc, 1.6, 700.0);
        assert_ne!(
            top_offset(&after, &doc, scroll * 1.6),
            start,
            "the scaled distance shows another paragraph"
        );
    }

    #[test]
    fn the_line_at_the_top_of_the_view_stays_there_in_a_file_of_lines() {
        // Every third line is long enough to wrap at the larger size.
        let source: String = (1..=600)
            .map(|i| {
                let tail = if i % 3 == 0 {
                    "value ".repeat(14)
                } else {
                    String::new()
                };
                format!("let line_{i} = {i}; // {tail}\n")
            })
            .collect();
        let doc = load::code_document(Some("rust"), &source);
        let start = source.find("let line_500 ").unwrap();
        let before = lay_at(&doc, 1.0, 1000.0);
        let top = offset_top(&before, &doc, start).unwrap();
        let place = TopPlace::of(&before, &doc, top + 3.0).expect("a line stands at the top");
        assert_eq!(place.offset, start);
        let after = lay_at(&doc, 1.6, 1000.0);
        let kept = place.scroll(&after, &doc).expect("the line is placed");
        assert_eq!(top_offset(&after, &doc, kept), start, "the same line");
        assert_ne!(
            top_offset(&after, &doc, (top + 3.0) * 1.6),
            start,
            "the scaled distance shows another line"
        );
    }

    #[test]
    fn a_layout_that_did_not_change_brings_the_same_view_back() {
        let source = paragraphs(60);
        let doc = crate::doc::markdown::parse(source.as_str());
        let lay = lay_at(&doc, 1.0, 700.0);
        for scroll in [120.0, 1234.5, 3000.25, lay.height - 600.0] {
            let place = TopPlace::of(&lay, &doc, scroll).expect("a block stands at the top");
            assert_eq!(place.scroll(&lay, &doc), Some(scroll));
        }
    }

    #[test]
    fn a_view_at_the_top_of_the_file_names_no_place() {
        let source = paragraphs(10);
        let doc = crate::doc::markdown::parse(source.as_str());
        let lay = lay_at(&doc, 1.0, 700.0);
        assert_eq!(
            TopPlace::of(&lay, &doc, 0.0),
            None,
            "the view stays at the top"
        );
    }

    /// The top of the view at paragraph 60 of a page whose first
    /// paragraph is followed by `between`: the place found there, and
    /// brought back at another text size.
    fn top_of_view_under(between: &str) {
        let source = format!(
            "Paragraph 0 cites a note[^1].\n\n{between}{}",
            paragraphs(80)
        );
        let doc = crate::doc::markdown::parse(source.as_str());
        let start = source.find("Paragraph 60:").unwrap();
        let lay = lay_at(&doc, 1.0, 700.0);
        let top = offset_top(&lay, &doc, start).expect("the paragraph is placed");
        assert_eq!(
            top_offset(&lay, &doc, top + 3.0),
            start,
            "the paragraph at the top of the view"
        );
        let place = TopPlace::of(&lay, &doc, top + 3.0).expect("a block stands at the top");
        assert_eq!(place.offset, start);
        let after = lay_at(&doc, 1.6, 700.0);
        let kept = place.scroll(&after, &doc).expect("the paragraph is placed");
        assert_eq!(
            top_offset(&after, &doc, kept),
            start,
            "the same paragraph at another text size"
        );
    }

    #[test]
    fn the_top_of_the_view_is_found_under_a_footnote_definition() {
        // The definition is written under its paragraph, and the page
        // places it at its end, after the last paragraph.
        top_of_view_under("[^1]: The note.\n\n");
    }

    #[test]
    fn the_top_of_the_view_is_found_under_a_closed_details_section() {
        // The blocks of a closed section have no place on the page.
        top_of_view_under("<details>\n<summary>More</summary>\n\nHidden text.\n\n</details>\n\n");
    }

    #[test]
    fn a_view_on_the_notes_at_the_end_of_the_page_names_the_definition() {
        let source = format!(
            "Paragraph 0 cites a note[^1].\n\n[^1]: The note.\n\n{}",
            paragraphs(80)
        );
        let doc = crate::doc::markdown::parse(source.as_str());
        let note = doc
            .blocks
            .iter()
            .find(|block| matches!(block.kind, BlockKind::FootnoteDef { .. }))
            .expect("the definition is a block")
            .range
            .start;
        let last = source.find("Paragraph 80:").unwrap();
        let lay = lay_at(&doc, 1.0, 700.0);
        let top = offset_top(&lay, &doc, note).expect("the note is placed");
        assert!(
            top > offset_top(&lay, &doc, last).unwrap(),
            "the note stands under the last paragraph"
        );
        assert_eq!(top_offset(&lay, &doc, top), note);
    }

    #[test]
    fn a_code_file_keeps_its_place_by_the_line() {
        let source = code_lines(400);
        let doc = load::code_document(Some("rust"), &source);
        let lay = lay_of(&doc);
        for line in [0usize, 1, 64, 399] {
            let start = source
                .match_indices('\n')
                .nth(line.wrapping_sub(1))
                .map_or(0, |(at, _)| at + 1);
            let start = if line == 0 { 0 } else { start };
            let y = offset_top(&lay, &doc, start).expect("the block is placed");
            assert_eq!(
                top_offset(&lay, &doc, y),
                start,
                "line {line} at the top of the view answers with its own start"
            );
            assert_eq!(
                top_offset(&lay, &doc, y + 3.0),
                start,
                "and still does a few pixels into the line"
            );
        }
        let first = offset_top(&lay, &doc, 0).unwrap();
        let later = offset_top(&lay, &doc, source.find("line_65").unwrap()).unwrap();
        assert!(
            later > first + 600.0,
            "line 65 stands far under line 1: {first} {later}"
        );
    }

    #[test]
    fn a_text_file_keeps_its_place_by_the_line() {
        let source: String = (1..=300).map(|i| format!("text line {i}\n")).collect();
        let doc = load::text_document(&source);
        let lay = lay_of(&doc);
        let start = source.find("text line 200").unwrap();
        let y = offset_top(&lay, &doc, start).unwrap();
        assert!(y > 1000.0);
        assert_eq!(top_offset(&lay, &doc, y), start);
    }

    #[test]
    fn a_page_keeps_its_place_by_the_block() {
        let mut source = String::new();
        for i in 0..40 {
            source.push_str(&format!(
                "## Section {i}\n\nA paragraph for section {i}.\n\n"
            ));
        }
        let doc = crate::doc::markdown::parse(source.as_str());
        let lay = lay_of(&doc);
        let block = 21;
        let start = doc.blocks[block].range.start;
        let y = offset_top(&lay, &doc, start).unwrap();
        assert_eq!(y, lay.approx_top(block, 0).unwrap());
        assert_eq!(top_offset(&lay, &doc, y), start);
    }

    #[test]
    fn a_code_block_inside_a_page_keeps_its_line() {
        let mut source = String::from("# Title\n\n```rust\n");
        source.push_str(&code_lines(200));
        source.push_str("```\n\nThe end.\n");
        let doc = crate::doc::markdown::parse(source.as_str());
        let lay = lay_of(&doc);
        let start = source.find("let line_120 ").unwrap();
        let y = offset_top(&lay, &doc, start).unwrap();
        assert_eq!(top_offset(&lay, &doc, y), start);
        let end = source.find("The end").unwrap();
        assert_eq!(
            top_offset(&lay, &doc, offset_top(&lay, &doc, end).unwrap()),
            end
        );
    }

    #[test]
    fn a_landing_block_shows_whole_or_from_its_top() {
        let view_h = 600.0;
        assert_eq!(
            fit(290.0, 40.0, view_h),
            290.0,
            "a short block keeps the middle"
        );
        assert_eq!(
            fit(290.0, 450.0, view_h),
            150.0,
            "a block that fits is lifted until its bottom shows"
        );
        assert_eq!(
            fit(290.0, 2000.0, view_h),
            0.0,
            "a taller one stands at the top"
        );
        assert_eq!(fit(0.0, 2000.0, view_h), 0.0);
        assert_eq!(
            fit(-12.0, 450.0, view_h),
            -12.0,
            "a top the edge cut keeps its cut"
        );
    }

    /// A diagram is one thing on the page, as a picture is: each line of
    /// its source is placed with the whole of it.
    #[test]
    fn a_line_of_a_diagram_is_placed_with_its_diagram() {
        // The second line is a comment longer than `LONG_LINE`.
        let long = "a comment ".repeat(1_000);
        let fence = format!("```mermaid\npie\n%% {long}\n\"A\" : 1\n\"B\" : 2\n```");
        let source = format!("Before.\n\n{fence}\n\nAfter.\n");
        let doc = crate::doc::markdown::parse(source.as_str());
        let lay = lay_of(&doc);
        assert!(lay.draws(1));
        let span = lay.block_span(1).expect("a placed block");
        let height = span.end - span.start;
        let start = source.find("```mermaid").unwrap();
        for needle in [
            "```mermaid",
            "pie",
            "%% a",
            "\"A\"",
            "\"B\"",
            "```\n\nAfter",
        ] {
            let at = source.find(needle).unwrap();
            assert_eq!(offset_top(&lay, &doc, at), Some(span.start), "{needle}");
            assert_eq!(offset_span(&lay, &doc, at), Some(span.clone()), "{needle}");
            // It is lifted until it shows whole, and starts at the top of
            // a view that is too short for it.
            let view_h = height as f32 + 100.0;
            let below = fitted_below(&lay, &doc, at, 290.0, view_h);
            assert!((below - 100.0).abs() < 0.01, "{needle}: {below}");
            assert_eq!(fitted_below(&lay, &doc, at, 290.0, 200.0), 0.0, "{needle}");
        }
        for share in [0.0, 0.5, 0.9] {
            let inside = span.start + height * share;
            assert_eq!(top_offset(&lay, &doc, inside), start);
        }
    }

    #[test]
    fn a_tall_block_stands_from_its_top_and_a_code_line_by_itself() {
        let mut source = String::from("Before the table.\n\n| a | b |\n|---|---|\n");
        for i in 0..80 {
            source.push_str(&format!("| row {i} | cell {i} |\n"));
        }
        source.push_str("\nA short paragraph.\n\n```rust\n");
        source.push_str(&code_lines(200));
        source.push_str("```\n");
        let doc = crate::doc::markdown::parse(source.as_str());
        let lay = lay_of(&doc);
        let view_h = 600.0;
        let row = source.find("| row 40 ").unwrap();
        assert_eq!(fitted_below(&lay, &doc, row, 290.0, view_h), 0.0);
        let short = source.find("A short").unwrap();
        assert_eq!(fitted_below(&lay, &doc, short, 290.0, view_h), 290.0);
        let code = source.find("let line_120 ").unwrap();
        assert_eq!(
            fitted_below(&lay, &doc, code, 290.0, view_h),
            290.0,
            "a code line stands itself in the middle, not its block"
        );
    }

    #[test]
    fn a_line_not_drawn_yet_stands_near_its_row() {
        let mut source = String::from("Before the table.\n\n| a | b |\n|---|---|\n");
        for i in 0..80 {
            source.push_str(&format!("| row {i} | cell {i} |\n"));
        }
        source.push_str("\n---\n\n```rust\n");
        source.push_str(&code_lines(20));
        source.push_str("```\n");
        let doc = crate::doc::markdown::parse(source.as_str());
        let lay = lay_of(&doc);
        for row in [5, 40, 74] {
            let at = source.find(&format!("| row {row} ")).unwrap();
            let exact = crate::edit::caret::line_top(&lay, &doc, at).unwrap();
            let guess = line_estimate(&lay, &doc, at).unwrap();
            assert!(
                (guess - exact).abs() < 90.0,
                "row {row}: the guess {guess} stands within two rows of {exact}"
            );
        }
        assert_eq!(
            line_estimate(&lay, &doc, source.find("---\n\n```").unwrap()),
            None
        );
        let blank = source.find("\n\n---").unwrap() + 1;
        assert_eq!(
            line_estimate(&lay, &doc, blank),
            None,
            "a blank line draws no row"
        );
        assert_eq!(
            line_estimate(&lay, &doc, source.find("let line_5 ").unwrap()),
            None
        );
    }

    #[test]
    fn a_line_of_a_code_body_of_its_own_is_placed_by_itself() {
        let shapes = [
            ("1. Run:\n\n   ```sh\n", "   ", "   ```\n\n"),
            ("Run:\n\n", "    ", "\n"),
            ("> Run:\n>\n> ```sh\n", "> ", "> ```\n\n"),
        ];
        for (open, indent, close) in shapes {
            let mut source = format!("Before the code.\n\n{open}");
            for i in 0..150 {
                source.push_str(&format!("{indent}echo step {i:03}\n"));
            }
            source.push_str(close);
            source.push_str("After.\n");
            let doc = crate::doc::markdown::parse(source.as_str());
            let lay = lay_of(&doc);
            let at = source.find("echo step 100").unwrap();
            let block = doc.block_at_offset(at).unwrap();
            assert!(lay.approx_top(block, 100) > lay.approx_top(block, 0));
            assert_eq!(
                offset_top(&lay, &doc, at),
                lay.approx_top(block, 100),
                "{open:?}: the line answers its own row"
            );
            assert_eq!(
                fitted_below(&lay, &doc, at, 290.0, 600.0),
                290.0,
                "{open:?}: and stands itself in the middle"
            );
        }
    }

    #[test]
    fn a_code_body_with_no_place_in_the_source_stands_from_its_top() {
        let mut source = String::from("Before the code.\n\n<pre>\n");
        for i in 0..150 {
            source.push_str(&format!("echo step {i:03}\n"));
        }
        source.push_str("</pre>\n\nAfter.\n");
        let doc = crate::doc::markdown::parse(source.as_str());
        let lay = lay_of(&doc);
        // The lines of a pre block are a copy with no place in the source.
        let block = doc
            .blocks
            .iter()
            .position(|block| {
                matches!(&block.kind, BlockKind::CodeBlock { lines, .. } if !lines.has_rows())
            })
            .expect("a code block whose lines do not answer");
        let at = doc.blocks[block].range.start;
        assert_eq!(doc.block_at_offset(at), Some(block));
        assert_eq!(offset_top(&lay, &doc, at), lay.approx_top(block, 0));
        assert_eq!(
            fitted_below(&lay, &doc, at, 290.0, 600.0),
            0.0,
            "the block is taller than the view and no line of it answers"
        );
    }

    /// `line_estimate` as it read every document before a document of
    /// one code block answered without the search: the reference of
    /// the test below.
    fn estimate_by_search(lay: &LayoutDoc, doc: &Document, offset: usize) -> Option<DocY> {
        let source = &doc.source;
        let mut offset = offset.min(source.len());
        while !source.is_char_boundary(offset) {
            offset -= 1;
        }
        let start = source[..offset].rfind('\n').map_or(0, |at| at + 1);
        let end = source[offset..]
            .find('\n')
            .map_or(source.len(), |at| offset + at);
        if source[start..end].trim().is_empty() {
            return None;
        }
        let index = doc.block_at_offset(end)?;
        let block = &doc.blocks[index];
        let rows = matches!(
            block.kind,
            BlockKind::Heading { .. }
                | BlockKind::Paragraph { .. }
                | BlockKind::ListItem { .. }
                | BlockKind::Table { .. }
                | BlockKind::FootnoteDef { .. }
                | BlockKind::Summary { .. }
        );
        if !rows {
            return None;
        }
        let span = lay.block_span(index)?;
        let share =
            start.saturating_sub(block.range.start) as DocY / block.range.len().max(1) as DocY;
        Some(span.start + share.min(1.0) * (span.end - span.start))
    }

    #[test]
    fn the_estimate_of_a_line_is_the_one_the_search_gave() {
        let code = "fn a() {}\n\n  \nlet é = 1;\nlast";
        let docs = [
            load::code_document(Some("rust"), code),
            load::code_document(None, ""),
            load::text_document(code),
            load::text_document("one line and no break"),
            load::text_document("a\n\n\n"),
            crate::doc::markdown::parse("```rust\nlet a = 1;\n\nlet b = 2;\n```\n"),
            crate::doc::markdown::parse(
                "# Title\n\nA paragraph\nof two lines.\n\n```\ncode\n```\n\n- item\n\n| a |\n|---|\n| b |\n",
            ),
        ];
        for doc in &docs {
            let lay = lay_of(doc);
            for offset in 0..=doc.source.len() + 1 {
                assert_eq!(
                    line_estimate(&lay, doc, offset),
                    estimate_by_search(&lay, doc, offset),
                    "offset {offset} of {:?}",
                    &doc.source[..]
                );
            }
        }
    }

    #[test]
    fn the_estimate_in_a_file_of_one_line_does_not_read_the_line() {
        let text = "word ".repeat(1 << 20);
        let doc = load::text_document(&text);
        let lay = LayoutDoc::default();
        let at = text.len() / 2;
        // The cost of reading the line once, the measure of the bound.
        let clock = std::time::Instant::now();
        for _ in 0..4 {
            assert_eq!(std::hint::black_box(&text[..]).rfind('\n'), None);
        }
        let once = clock.elapsed() / 4;
        let clock = std::time::Instant::now();
        for _ in 0..100 {
            assert_eq!(line_estimate(&lay, &doc, std::hint::black_box(at)), None);
        }
        let asked = clock.elapsed();
        assert!(
            asked < once * 10,
            "a hundred estimates cost {asked:?}, and reading the line once {once:?}"
        );
    }

    #[test]
    fn an_offset_inside_a_character_answers_the_estimate_of_its_line() {
        let source = "Before.\n\néé and words\n\nAfter.\n";
        let doc = crate::doc::markdown::parse(source);
        let lay = lay_of(&doc);
        let line = source.find("éé").unwrap();
        let whole = line_estimate(&lay, &doc, line);
        assert!(whole.is_some(), "the line has a row");
        assert_eq!(
            line_estimate(&lay, &doc, line + 1),
            whole,
            "inside the first é"
        );
        assert_eq!(
            line_estimate(&lay, &doc, line + 3),
            whole,
            "inside the second é"
        );
    }

    #[test]
    fn a_line_counts_by_the_table_as_by_the_breaks() {
        let sources = [
            code_lines(30) + "\n\nlast",
            code_lines(12),
            "\n\n\n".to_string(),
            "one line".to_string(),
        ];
        for source in &sources {
            for doc in [
                load::code_document(Some("rust"), source),
                load::text_document(source),
            ] {
                if let Some(BlockKind::CodeBlock { lines, .. }) =
                    doc.blocks.first().map(|b| &b.kind)
                {
                    assert!(lines.row_at(&doc.source, 0).is_some(), "the table answers");
                }
                for offset in 0..=source.len() {
                    let Some(block) = doc.block_at_offset(offset) else {
                        continue;
                    };
                    let start = doc.blocks[block].range.start;
                    let counted = source[start..offset.max(start)].matches('\n').count();
                    assert_eq!(
                        source_row(&doc, block, offset),
                        counted,
                        "offset {offset} of {source:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn clamp_bounds() {
        assert_eq!(clamp(-10.0, 1000.0, 300.0), 0.0);
        assert_eq!(clamp(2000.0, 1000.0, 300.0), 700.0);
        assert_eq!(clamp(100.0, 200.0, 300.0), 0.0);
    }

    #[test]
    fn the_frame_offset_floors_and_the_state_keeps_its_fraction() {
        assert_eq!(frame_offset(50.6), 50.0);
        assert_eq!(frame_offset(50.0), 50.0);
        assert_eq!(
            frame_offset(clamp(1000.0, 700.5, 300.0)),
            400.0,
            "a clamp to a fractional maximum floors under it"
        );
        let mut y = 0.0;
        for _ in 0..4 {
            y = clamp(y + 0.3, 1000.0, 300.0);
        }
        assert!((y - 1.2).abs() < 1e-6, "four touchpad steps add up: {y}");
        assert_eq!(frame_offset(y), 1.0);
    }

    #[test]
    fn a_target_is_reached_once_the_placed_document_shows_it() {
        // 700px of placed document under a 300px viewport scrolls to 400.
        assert!(!reached(500.0, 700.0, 300.0));
        assert!(reached(400.0, 700.0, 300.0));
        assert!(reached(500.0, 800.0, 300.0));
        // The top is always reachable, including in an empty document.
        assert!(reached(0.0, 0.0, 300.0));
    }

    #[test]
    fn a_bottom_jump_lands_again_when_the_pass_completes() {
        let (viewport, mut placed) = (300.0, 1000.0);
        let mut hold = BottomHold::default();
        let mut at = clamp(placed, placed, viewport);
        assert_eq!(at, 700.0);
        hold.take(at, false);
        // Slices land under the reader; the view holds still until the
        // document is whole.
        for grown in [4000.0, 9000.0] {
            assert!(
                !hold.settle(at, false),
                "a growing document never moves the view under the reader"
            );
            placed = grown;
        }
        assert!(hold.settle(at, true));
        at = clamp(placed, placed, viewport);
        assert_eq!(at, 8700.0, "the completed pass seats the view at the end");
        assert!(!hold.settle(at, true), "the hold is spent");
    }

    #[test]
    fn reading_elsewhere_releases_the_bottom_jump() {
        let mut hold = BottomHold::default();
        hold.take(700.0, false);
        // The reader scrolls back up before the pass completes; the
        // document must not jump out from under them later.
        assert!(!hold.settle(120.0, false));
        assert!(!hold.settle(120.0, true));
    }

    #[test]
    fn a_jump_against_a_complete_pass_holds_nothing() {
        let mut hold = BottomHold::default();
        hold.take(700.0, true);
        assert!(!hold.settle(700.0, true));
    }

    #[test]
    fn relayout_defers_only_when_a_pass_outlasts_a_slice() {
        let slice = Duration::from_millis(16);
        assert!(!defer_relayout(Duration::from_millis(5), slice));
        assert!(!defer_relayout(slice, slice));
        assert!(defer_relayout(Duration::from_millis(17), slice));
        assert!(defer_relayout(Duration::from_secs(5), slice));
    }

    #[test]
    fn a_settled_resize_lays_the_page_out_again_for_a_new_width_alone() {
        assert!(relayout_after_resize(800.0, Some(640.0)));
        assert!(!relayout_after_resize(800.0, Some(800.0)), "a new height");
        assert!(!relayout_after_resize(800.0, None), "a window with no size");
    }

    fn band(y_top: DocY, height: u32, doc_height: DocY) -> BandCache {
        BandCache {
            pixels: Vec::new(),
            y_top,
            width: 1,
            height,
            doc_height,
            partial: false,
            plain: true,
        }
    }

    #[test]
    fn no_repaint_at_band_center() {
        let b = band(1000.0, 1500, 10000.0);
        assert!(!b.needs_repaint(1600.0, 300.0));
    }

    #[test]
    fn repaint_near_inner_edges() {
        let b = band(1000.0, 1500, 10000.0);
        assert!(b.needs_repaint(1100.0, 300.0));
        assert!(b.needs_repaint(2150.0, 300.0));
    }

    #[test]
    fn no_repaint_at_document_edges() {
        let top = band(0.0, 1500, 10000.0);
        assert!(!top.needs_repaint(0.0, 300.0));
        let bottom = band(8500.0, 1500, 10000.0);
        assert!(!bottom.needs_repaint(9700.0, 300.0));
    }

    #[test]
    fn view_slices_exact_rows() {
        let width = 4u32;
        let rows = 10u32;
        let mut pixels = Vec::new();
        for row in 0..rows {
            pixels.extend(std::iter::repeat_n(row, width as usize));
        }
        let b = BandCache {
            pixels,
            y_top: 100.0,
            width,
            height: rows,
            doc_height: 1000.0,
            partial: false,
            plain: true,
        };
        let view = b.view(103.0, 2);
        assert_eq!(view.len(), 8);
        assert_eq!(view[0], 3);
        assert_eq!(view[7], 4);
    }

    /// The edge a pointer is at or past, and the pixels past it: the
    /// edge's own pixel row counts, so a maximized window scrolls too;
    /// a row inside does not.
    /// A file of lines with its colors, as the editor holds it.
    fn colored(token: &str, text: &str) -> Document {
        let mut doc = load::code_document(Some(token), text);
        let source = std::sync::Arc::clone(&doc.source);
        if let BlockKind::CodeBlock {
            language,
            lines,
            highlights,
            exact,
        } = &mut doc.blocks[0].kind
        {
            *highlights = crate::style::highlight::spans(&source, lines, language.as_deref());
            *exact = highlights.len();
        }
        doc
    }

    /// The two paints of an edit, each beside the band painted whole:
    /// the key, where the rows of `lines` are painted again with their
    /// new text and colors while the other lines keep the colors they
    /// had, then the recolor, where the worker's colors for the lines
    /// below arrive and their rows are painted again. None when the
    /// edit moved a row or changed the count of lines, which a patch
    /// does not take. The second pair is left out when the new colors
    /// move a row.
    #[allow(clippy::too_many_arguments)]
    fn patched_and_whole(
        token: &str,
        before: &str,
        after: &str,
        lines: std::ops::Range<usize>,
        zoom: f32,
        numbers: bool,
        scroll: DocY,
        size: (u32, u32),
        windowed: bool,
        fonts: &mut FontStore,
    ) -> Option<Vec<(Vec<u32>, Vec<u32>)>> {
        let theme = Theme::default_dark();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig {
            zoom,
            ..ViewConfig::default()
        };
        let numbers = numbers.then_some(theme.syntax.comment);
        let (width, viewport) = size;
        let count = after.lines().count();
        if before.lines().count() != count {
            return None;
        }
        let rows_of = |doc: &Document| match &doc.blocks[0].kind {
            BlockKind::CodeBlock { highlights, .. } => highlights.clone(),
            _ => Vec::new(),
        };
        let (old, full) = (colored(token, before), colored(token, after));
        // At the key the edit's lines have their colors, the others
        // the colors of before.
        let mut new = full.clone();
        let (old_rows, full_rows) = (rows_of(&old), rows_of(&full));
        if let BlockKind::CodeBlock { highlights, .. } = &mut new.blocks[0].kind {
            for (line, row) in highlights.iter_mut().enumerate() {
                if !lines.contains(&line) {
                    // A row of before covers its own line's bytes: it
                    // fits a line of the same text.
                    row.clone_from(&old_rows[line]);
                }
            }
        }
        let mut lay = |doc: &Document| {
            if !windowed {
                return layout(doc, &theme, fonts, &mut media, &cfg, width as f32);
            }
            held_around(
                doc,
                &theme,
                fonts,
                &mut media,
                &cfg,
                width as f32,
                scroll,
                viewport as f32,
            )
        };
        let (lay_old, lay_new, lay_full) = (lay(&old), lay(&new), lay(&full));
        let rows = lay_new.code_rows(0, lines.clone(), count)?;
        if lay_old.height != lay_new.height || lay_old.code_rows(0, lines.clone(), count)? != rows {
            return None;
        }
        let mut band = BandCache::repaint(
            &lay_old,
            &old,
            &theme,
            fonts,
            &mut media,
            &[],
            numbers,
            scroll,
            width,
            viewport,
            0.0,
        );
        let reach = cfg
            .measures
            .tallest_line(cfg.body_size, cfg.code_size, cfg.zoom);
        if !band.patch(
            &lay_new, &new, &theme, fonts, &mut media, numbers, rows, reach,
        ) {
            // Rows at the band's top: the band would be painted whole.
            return None;
        }
        let whole = BandCache::repaint(
            &lay_new,
            &new,
            &theme,
            fonts,
            &mut media,
            &[],
            numbers,
            scroll,
            width,
            viewport,
            0.0,
        );
        let mut pairs = vec![(band.pixels.clone(), whole.pixels)];
        // The recolor: each line whose colors changed, its rows.
        let same_rows = lay_full.height == lay_new.height
            && (0..count).all(|l| lay_full.code_line_seat(0, l) == lay_new.code_line_seat(0, l));
        if same_rows {
            let mut taken = true;
            for line in (0..count).filter(|l| !lines.contains(l) && old_rows[*l] != full_rows[*l]) {
                let rows = lay_full.code_rows(0, line..line + 1, count)?;
                taken &= band.patch(
                    &lay_full, &full, &theme, fonts, &mut media, numbers, rows, reach,
                );
            }
            if taken {
                let whole = BandCache::repaint(
                    &lay_full,
                    &full,
                    &theme,
                    fonts,
                    &mut media,
                    &[],
                    numbers,
                    scroll,
                    width,
                    viewport,
                    0.0,
                );
                pairs.push((band.pixels, whole.pixels));
            }
        }
        Some(pairs)
    }

    /// The layout as the window holds it: measured whole, its rows kept
    /// around the view alone, the band's rows brought in.
    #[allow(clippy::too_many_arguments)]
    fn held_around(
        doc: &Document,
        theme: &Theme,
        fonts: &mut FontStore,
        media: &mut MediaCache,
        cfg: &ViewConfig,
        width: f32,
        scroll: DocY,
        viewport: f32,
    ) -> LayoutDoc {
        use crate::layout::{layout_begin, layout_more, window_to};
        let (mut lay, mut pass) = layout_begin(doc, cfg, width);
        pass.retain_around(0.0, viewport);
        layout_more(doc, theme, fonts, media, cfg, &mut lay, &mut pass, None);
        let scroll = scroll.min((lay.height - DocY::from(viewport)).max(0.0));
        window_to(
            doc, theme, fonts, media, cfg, &mut lay, None, scroll, viewport, true,
        );
        lay.index_more();
        lay
    }

    /// Lines of Rust, some long enough to take several rows.
    fn rust_lines(count: usize) -> Vec<String> {
        (0..count)
            .map(|i| match i % 5 {
                0 => format!("fn item_{i}(value: usize) -> Option<usize> {{"),
                1 => format!("    let text_{i} = \"a string with words, long enough to wrap in a narrow window {i}\"; // and a comment after it"),
                2 => format!("    // gÿ Ålpha {i}: a comment with tall and deep letters"),
                3 => format!("    Some(value + {i})"),
                _ => "}".to_string(),
            })
            .collect()
    }

    #[test]
    fn a_patched_band_equals_a_band_painted_whole() {
        let lines = rust_lines(120);
        let before = lines.join("\n") + "\n";
        let mut fonts = FontStore::new();
        // A letter typed in a line of each kind, at the band's top, in
        // its middle and at its end; the view is 100 pixels, the band 500.
        for (line, zoom, numbers, scroll) in [
            (0usize, 1.0f32, false, 0.0),
            (1, 1.0, true, 0.0),
            (2, 1.25, false, 0.0),
            (22, 1.0, false, 300.0),
            (31, 1.25, true, 430.6),
            (33, 1.5, true, 500.0),
            (118, 1.0, true, 100_000.0),
            (119, 1.25, false, 100_000.0),
        ] {
            let mut edited = lines.clone();
            // A letter for another, so that no row moves: a keyword
            // that comes or goes, a tall letter, another bracket.
            edited[line] = match line % 5 {
                0 => edited[line].replacen("fn item", "if item", 1),
                1 => edited[line].replacen("a string", "Å string", 1),
                2 => edited[line].replacen("comment", "cÉmment", 1),
                3 => edited[line].replacen("Some", "None", 1),
                _ => edited[line].replacen('}', ")", 1),
            };
            assert_ne!(edited[line], lines[line]);
            let after = edited.join("\n") + "\n";
            for windowed in [true, false] {
                let Some(pairs) = patched_and_whole(
                    "rust",
                    &before,
                    &after,
                    line..line + 1,
                    zoom,
                    numbers,
                    scroll,
                    (420, 100),
                    windowed,
                    &mut fonts,
                ) else {
                    panic!("the edit of line {line} moved a row: the case tests nothing");
                };
                for (step, (patched, whole)) in pairs.iter().enumerate() {
                    let differing = patched.iter().zip(whole).filter(|(a, b)| a != b).count();
                    assert_eq!(
                        differing, 0,
                        "line {line}, zoom {zoom}, numbers {numbers}, scroll {scroll}, windowed {windowed}, step {step}: pixels differ"
                    );
                }
            }
        }
    }

    #[test]
    fn a_patched_band_of_markdown_source_equals_a_band_painted_whole() {
        let lines: Vec<String> = (0..80)
            .map(|i| match i % 4 {
                0 => format!("## Heading {i}"),
                1 => format!("A paragraph with **bold words {i}**, *italic ones* and `code`, long enough to take more than one row of the window."),
                2 => format!("- an item with a [link {i}](https://example.com/{i})"),
                _ => String::new(),
            })
            .collect();
        let before = lines.join("\n") + "\n";
        let mut fonts = FontStore::new();
        let mut compared = 0;
        for (line, zoom, scroll) in [
            (0usize, 1.0f32, 0.0),
            (1, 1.25, 0.0),
            (41, 1.0, 600.0),
            (42, 1.25, 610.4),
        ] {
            let mut edited = lines.clone();
            // The line becomes bold, or stops being a heading: the face changes.
            edited[line] = match line % 4 {
                0 => edited[line].replacen("## ", "#x ", 1),
                1 => edited[line].replacen("bold words", "bold wordz", 1),
                _ => edited[line].replacen("an item", "an **it**", 1),
            };
            let after = edited.join("\n") + "\n";
            let Some(pairs) = patched_and_whole(
                "md",
                &before,
                &after,
                line..line + 1,
                zoom,
                true,
                scroll,
                (460, 120),
                true,
                &mut fonts,
            ) else {
                continue;
            };
            compared += 1;
            for (step, (patched, whole)) in pairs.iter().enumerate() {
                assert!(
                    patched == whole,
                    "line {line}, zoom {zoom}, scroll {scroll}, step {step}: pixels differ"
                );
            }
        }
        assert!(
            compared >= 3,
            "{compared} cases moved no row: the test compares too few"
        );
    }

    /// Random lines of code or of markdown source, one line replaced
    /// by another: where no row moves, the band with that line's rows
    /// painted again is the band painted whole, at any zoom, width and
    /// place of the view, with the line numbers or without.
    #[test]
    #[ignore]
    fn fuzz_band_patch() {
        use proptest::prelude::*;
        const WORDS: [&str; 24] = [
            "fn", "let", "if", "value", "Ålpha", "gÿp", "\"text\"", "// note", "42", "0x1F", "{",
            "}", "(", ")", "**bold**", "*it*", "`code`", "# Head", "- item", "[a](b)", "\t", "=>",
            "É", "",
        ];
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        let word = || prop::sample::select(WORDS.to_vec());
        let line = || prop::collection::vec(word(), 0..14);
        let fonts = std::cell::RefCell::new(FontStore::new());
        let compared = std::cell::Cell::new(0usize);
        proptest!(config, |(
            lines in prop::collection::vec(line(), 12..70),
            at in any::<prop::sample::Index>(),
            swap in any::<prop::sample::Index>(),
            with in word(),
            whole_line in prop::option::weighted(0.25, line()),
            markdown in any::<bool>(),
            zoom in prop::sample::select(vec![1.0f32, 1.1, 1.25, 1.5, 2.0]),
            numbers in any::<bool>(),
            scroll in 0.0f64..4000.0,
            width in 260u32..700,
            viewport in 60u32..180,
            windowed in any::<bool>(),
        )| {
            let at = at.index(lines.len());
            let mut edited = lines.clone();
            match whole_line {
                Some(other) => edited[at] = other,
                None if edited[at].is_empty() => edited[at].push(with),
                None => {
                    let which = swap.index(edited[at].len());
                    edited[at][which] = with;
                }
            }
            let text = |lines: &[Vec<&str>]| {
                lines.iter().map(|l| l.join(" ")).collect::<Vec<_>>().join("\n") + "\n"
            };
            let (before, after) = (text(&lines), text(&edited));
            let token = if markdown { "md" } else { "rust" };
            let got = patched_and_whole(
                token, &before, &after, at..at + 1, zoom, numbers, scroll, (width, viewport), windowed,
                &mut fonts.borrow_mut(),
            );
            if let Some(pairs) = got {
                compared.set(compared.get() + 1);
                for (step, (patched, whole)) in pairs.iter().enumerate() {
                    let differing = patched.iter().zip(whole).filter(|(a, b)| a != b).count();
                    prop_assert_eq!(
                        differing, 0,
                        "step {} line {} of {:?}\nbecame {:?}\n{} zoom {} numbers {} scroll {} width {} viewport {} windowed {}",
                        step, at, before, edited[at], token, zoom, numbers, scroll, width, viewport, windowed
                    );
                }
            }
        });
        assert!(
            compared.get() >= 60,
            "{} cases moved no row: the fuzz compares too few",
            compared.get()
        );
    }

    #[test]
    fn a_band_with_rectangles_over_it_or_painted_in_part_refuses_a_patch() {
        let text = rust_lines(40).join("\n") + "\n";
        let doc = colored("rust", &text);
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let lay = layout(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            420.0,
        );
        let rows = lay.code_rows(0, 3..4, 40).expect("a placed line");
        let mark = DecoRect::fill(10.0, 10.0, 50.0, 12.0, theme.ui.selection_bg);
        let mut marked = BandCache::repaint(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[mark],
            None,
            0.0,
            420,
            100,
            0.0,
        );
        assert!(!marked.patch(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            None,
            rows.clone(),
            20.0
        ));
        // A band painted in part, of a layout that holds a window.
        let cfg = ViewConfig::default();
        let held = held_around(
            &doc, &theme, &mut fonts, &mut media, &cfg, 420.0, 0.0, 100.0,
        );
        let mut plain = BandCache::repaint(
            &held,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[],
            None,
            0.0,
            420,
            100,
            0.0,
        );
        assert!(!plain.partial, "the pass has ended: the band has each row");
        assert!(plain.patch(
            &held,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            None,
            rows.clone(),
            20.0
        ));
        plain.partial = true;
        assert!(!plain.patch(
            &held,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            None,
            rows.clone(),
            20.0
        ));
        plain.partial = false;
        plain.doc_height += 1.0;
        assert!(
            !plain.patch(&held, &doc, &theme, &mut fonts, &mut media, None, rows, 20.0),
            "a document that changed its height has moved rows"
        );
    }

    /// A line that the top of a band cuts, the band beginning inside
    /// the document: its rows are painted again as any others, and the
    /// band equals the band painted whole. The band's top is put above
    /// the line, inside it and under it, at zooms where a row is not a
    /// whole number of pixels. `fuzz_band_patch` does it at random.
    #[test]
    fn a_patch_at_the_band_s_top_equals_a_band_painted_whole() {
        let lines = rust_lines(120);
        let before = lines.join("\n") + "\n";
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let mut compared = 0;
        for (line, zoom, numbers) in [(22usize, 1.1f32, false), (23, 1.25, true), (27, 1.5, false)]
        {
            let mut edited = lines.clone();
            edited[line] = match line % 5 {
                2 => edited[line].replacen("comment", "cÉmment", 1),
                3 => edited[line].replacen("Some", "None", 1),
                _ => edited[line].replacen('}', ")", 1),
            };
            assert_ne!(edited[line], lines[line]);
            let after = edited.join("\n") + "\n";
            let cfg = ViewConfig {
                zoom,
                ..ViewConfig::default()
            };
            let doc = colored("rust", &before);
            let lay = layout(&doc, &theme, &mut fonts, &mut media, &cfg, 420.0);
            let rows = lay
                .code_rows(0, line..line + 1, 120)
                .expect("a placed line");
            // The view is 100 pixels: the band begins two views above it.
            let (first, last) = (rows.start.floor(), rows.end.floor());
            let tops = [
                first - 3.0,
                first + 1.0,
                ((first + last) / 2.0).floor(),
                last - 1.0,
                last + 2.0,
            ];
            for (index, top) in tops.into_iter().enumerate() {
                let windowed = index % 2 == 0;
                let Some(pairs) = patched_and_whole(
                    "rust",
                    &before,
                    &after,
                    line..line + 1,
                    zoom,
                    numbers,
                    top + 200.0,
                    (420, 100),
                    windowed,
                    &mut fonts,
                ) else {
                    panic!("line {line}, zoom {zoom}, the band's top at {top}: the patch was not taken");
                };
                for (step, (patched, whole)) in pairs.iter().enumerate() {
                    assert!(
                        patched == whole,
                        "line {line}, zoom {zoom}, numbers {numbers}, the band's top at {top}, windowed {windowed}, step {step}: pixels differ"
                    );
                }
                compared += 1;
            }
        }
        assert_eq!(compared, 15, "each case compared");
    }

    /// The reach of a patch: one row in a file of lines, where the
    /// view's tallest line is a heading's on a page, and never more
    /// than the reach given.
    #[test]
    fn the_reach_of_a_patch_is_one_row_in_a_file_of_lines() {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let code = colored("rust", &(rust_lines(40).join("\n") + "\n"));
        let text = load::text_document(&"A line of a text file.\n".repeat(40));
        let mut page = String::from("# Title\n\n```rust\n");
        for i in 0..40 {
            page.push_str(&format!("let value_{i} = {i};\n"));
        }
        page.push_str("```\n");
        let page = crate::doc::markdown::parse(page);
        let block = page
            .blocks
            .iter()
            .position(|b| matches!(b.kind, BlockKind::CodeBlock { .. }))
            .expect("a code block");
        for zoom in [1.0f32, 1.5] {
            let cfg = ViewConfig {
                zoom,
                ..ViewConfig::default()
            };
            let tallest = cfg
                .measures
                .tallest_line(cfg.body_size, cfg.code_size, zoom);
            for (name, doc) in [("a code file", &code), ("a text file", &text)] {
                let lay = layout(doc, &theme, &mut fonts, &mut media, &cfg, 420.0);
                let rows = lay.code_rows(0, 3..4, 40).expect("a placed line");
                let row = lay.code_line_seat(0, 3).expect("a placed line").height;
                assert!(row < tallest, "{name}, zoom {zoom}: a row is {row}");
                assert_eq!(patch_reach(&lay, doc, &rows, tallest), row, "{name}");
                assert_eq!(patch_reach(&lay, doc, &rows, 5.0), 5.0, "{name}");
            }
            let lay = layout(&page, &theme, &mut fonts, &mut media, &cfg, 420.0);
            let rows = lay.code_rows(block, 3..4, 40).expect("a placed line");
            assert_eq!(
                patch_reach(&lay, &page, &rows, tallest),
                tallest,
                "a page, zoom {zoom}"
            );
        }
    }

    /// On a page, the strip of a patch can begin under the top of a
    /// plain box: the last lines of a long code block inside a quote,
    /// under the top of the quote's panel and of its bar. The panel
    /// and the bar end on the rows a whole paint gives them. The round
    /// corners of the code panel can differ by a few levels of a
    /// channel between a strip and a whole paint, never by a pixel.
    #[test]
    fn a_patch_under_the_top_of_a_quote_equals_a_band_painted_whole() {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let mut page = String::from("Intro.\n\n> Quote.\n>\n> ```rust\n");
        for i in 0..30 {
            page.push_str(&format!("> let value_{i} = {i};\n"));
        }
        page.push_str("> ```\n\nAfter.\n");
        let doc = crate::doc::markdown::parse(page);
        let block = doc
            .blocks
            .iter()
            .position(|b| matches!(b.kind, BlockKind::CodeBlock { .. }))
            .expect("a code block");
        for zoom in [1.0f32, 1.1, 1.25, 1.5, 2.0] {
            let cfg = ViewConfig {
                zoom,
                ..ViewConfig::default()
            };
            let lay = layout(&doc, &theme, &mut fonts, &mut media, &cfg, 600.0);
            let rows = lay.code_rows(block, 28..30, 30).expect("placed lines");
            let reach = cfg
                .measures
                .tallest_line(cfg.body_size, cfg.code_size, zoom);
            let bar = lay
                .rects
                .iter()
                .find(|r| {
                    r.color == theme.blocks.quote_bar
                        && r.y < rows.start
                        && r.y + r.height > rows.start
                })
                .expect("the bar of the quote around the code block");
            assert!(
                bar.y < rows.start - 3.0 * DocY::from(reach),
                "zoom {zoom}: the strip begins under the bar's top"
            );
            let mut band = BandCache::repaint(
                &lay,
                &doc,
                &theme,
                &mut fonts,
                &mut media,
                &[],
                None,
                0.0,
                600,
                400,
                0.0,
            );
            let whole = band.pixels.clone();
            assert!(
                band.patch(&lay, &doc, &theme, &mut fonts, &mut media, None, rows, reach),
                "zoom {zoom}: the patch was not taken"
            );
            let widest = band
                .pixels
                .iter()
                .zip(&whole)
                .flat_map(|(a, b)| {
                    [0, 8, 16].map(|shift| ((a >> shift) & 0xFF).abs_diff((b >> shift) & 0xFF))
                })
                .max()
                .unwrap_or(0);
            assert!(
                widest <= 9,
                "zoom {zoom}: a pixel of the patched band is {widest} levels from the whole paint"
            );
        }
    }

    #[test]
    fn the_rows_of_lines_follow_each_other_to_the_block_s_end() {
        let lines = rust_lines(30);
        let doc = colored("rust", &(lines.join("\n") + "\n"));
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let lay = layout(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            420.0,
        );
        let rows = |lines: std::ops::Range<usize>| lay.code_rows(0, lines, 30);
        let (first, second) = (rows(0..1).unwrap(), rows(1..2).unwrap());
        assert_eq!(first.end, second.start, "a line ends where the next begins");
        assert!(
            second.end - second.start > first.end - first.start,
            "a long line takes more rows"
        );
        assert_eq!(rows(0..2).unwrap(), first.start..second.end);
        let last = rows(29..30).unwrap();
        assert_eq!(
            last.end,
            lay.block_span(0).unwrap().end,
            "the last line ends with its block"
        );
        assert_eq!(
            rows(28..40).unwrap().end,
            last.end,
            "lines past the last are not counted"
        );
        assert_eq!(rows(5..5), None, "no line, no rows");
        assert_eq!(rows(30..31), None, "a line the block does not have");
        assert_eq!(
            lay.code_rows(7, 0..1, 30),
            None,
            "a block the document does not have"
        );
    }

    #[test]
    fn rows_outside_the_band_change_nothing() {
        let text = rust_lines(400).join("\n") + "\n";
        let doc = colored("rust", &text);
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let lay = layout(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            420.0,
        );
        let mut band = BandCache::repaint(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[],
            None,
            0.0,
            420,
            100,
            0.0,
        );
        let before = band.pixels.clone();
        let far = lay.code_rows(0, 300..301, 400).expect("a placed line");
        assert!(band.patch(&lay, &doc, &theme, &mut fonts, &mut media, None, far, 20.0));
        assert!(band.pixels == before);
    }

    #[test]
    fn a_pointer_at_or_past_an_edge_names_the_edge_and_the_pixels_past_it() {
        assert_eq!(edge_of(599.0, 600.0), Some((Edge::Bottom, 0.0)));
        assert_eq!(edge_of(650.0, 600.0), Some((Edge::Bottom, 51.0)));
        assert_eq!(edge_of(0.0, 600.0), Some((Edge::Top, 0.0)));
        assert_eq!(edge_of(-24.0, 600.0), Some((Edge::Top, 24.0)));
        assert_eq!(edge_of(1.0, 600.0), None);
        assert_eq!(edge_of(598.0, 600.0), None);
        assert_eq!(edge_of(300.0, 600.0), None);
    }

    /// The speed in rows a second: a view a second on the edge, more
    /// with the distance past it, never under the floors.
    #[test]
    fn the_edge_speed_grows_with_the_distance_past_the_edge() {
        assert_eq!(
            edge_speed(0.0, 25.0),
            30.0,
            "25 rows in view: the floor of 30"
        );
        assert_eq!(
            edge_speed(0.0, 40.0),
            40.0,
            "40 rows in view: a view a second"
        );
        assert_eq!(edge_speed(1.0, 25.0), 50.0);
        assert_eq!(edge_speed(1.5, 25.0), 62.5);
        assert_eq!(edge_speed(2.0, 25.0), 100.0);
        assert_eq!(edge_speed(3.0, 25.0), 125.0);
        assert_eq!(edge_speed(4.0, 25.0), 275.0);
        assert_eq!(
            edge_speed(5.0, 10.0),
            200.0,
            "far out on a short view: the floor of 200"
        );
    }

    /// A tick steps the view toward the edge by the speed times the
    /// time since the last tick, in pixels: a pointer on the bottom row
    /// of a 600 px view of 24 px rows (30 rows a second) steps 72 px in
    /// 100 ms, and on the top row the same upward.
    #[test]
    fn a_tick_steps_toward_the_edge_by_the_speed_times_the_elapsed_time() {
        let t0 = Instant::now();
        let mut edge = EdgeScroll::default();
        edge.moved(599.0, 600.0, t0);
        assert!(edge.running());
        let step = edge
            .tick(t0 + Duration::from_millis(100), 24.0, 600.0)
            .expect("a step");
        assert!((step - 72.0).abs() < 0.01, "{step}");
        let mut edge = EdgeScroll::default();
        edge.moved(0.0, 600.0, t0);
        let step = edge
            .tick(t0 + Duration::from_millis(100), 24.0, 600.0)
            .expect("a step");
        assert!((step + 72.0).abs() < 0.01, "{step}");
    }

    /// A tick counts from the last tick, and a return to the edge after
    /// a stay inside starts the clock again at the return.
    #[test]
    fn a_tick_counts_from_the_last_tick_or_from_the_return_to_the_edge() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut edge = EdgeScroll::default();
        edge.moved(599.0, 600.0, t0);
        edge.tick(t0 + ms(100), 24.0, 600.0);
        let step = edge.tick(t0 + ms(200), 24.0, 600.0).expect("a step");
        assert!((step - 72.0).abs() < 0.01, "{step}");
        edge.moved(300.0, 600.0, t0 + ms(250));
        edge.moved(599.0, 600.0, t0 + ms(1000));
        let step = edge.tick(t0 + ms(1100), 24.0, 600.0).expect("a step");
        assert!((step - 72.0).abs() < 0.01, "{step}, not the 800 ms inside");
    }

    /// The scroll stops when the pointer comes back inside and when the
    /// drag ends: a tick then steps nothing.
    #[test]
    fn the_edge_scroll_stops_inside_the_view_and_at_the_drag_s_end() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut edge = EdgeScroll::default();
        edge.moved(650.0, 600.0, t0);
        edge.moved(300.0, 600.0, t0 + ms(50));
        assert!(!edge.running());
        assert_eq!(edge.tick(t0 + ms(100), 24.0, 600.0), None);
        edge.moved(650.0, 600.0, t0 + ms(150));
        edge.stop();
        assert!(!edge.running());
        assert_eq!(edge.tick(t0 + ms(200), 24.0, 600.0), None);
    }

    /// A pass of the loop before the tick is due steps nothing and names
    /// the tick's time for the wake; a frame the tick asks for must not
    /// run the next tick at once. At the tick, the step counts the whole
    /// 16 ms, and the next tick is due 16 ms later.
    #[test]
    fn a_pass_before_the_tick_is_due_steps_nothing() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut edge = EdgeScroll::default();
        assert_eq!(edge.due(), None, "idle: no tick due");
        edge.moved(599.0, 600.0, t0);
        assert_eq!(edge.due(), Some(t0 + EDGE_SCROLL_TICK));
        assert_eq!(edge.tick(t0 + ms(5), 24.0, 600.0), None, "5 ms: not due");
        assert_eq!(
            edge.due(),
            Some(t0 + EDGE_SCROLL_TICK),
            "the deadline stands"
        );
        let step = edge
            .tick(t0 + EDGE_SCROLL_TICK, 24.0, 600.0)
            .expect("due: a step");
        assert!(
            (step - 11.52).abs() < 0.01,
            "{step}: 30 rows a second for 16 ms"
        );
        assert_eq!(edge.due(), Some(t0 + EDGE_SCROLL_TICK + EDGE_SCROLL_TICK));
        edge.stop();
        assert_eq!(edge.due(), None);
    }

    /// The selection's end is placed on a row of the view: the pointer's
    /// y clamped to the view's pixel rows.
    #[test]
    fn the_selection_s_end_stays_within_the_view() {
        assert_eq!(edge_clamp(-10.0, 600.0), 0.0);
        assert_eq!(edge_clamp(650.0, 600.0), 599.0);
        assert_eq!(edge_clamp(300.0, 600.0), 300.0);
    }
}
