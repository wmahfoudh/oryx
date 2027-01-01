//! The waiting view: where the view is, and what it still waits for
//! while the layout has not reached a place the reader asked for.

use oryx::doc::images::MediaCache;
use oryx::doc::model::{BlockKind, Document};
use oryx::edit::caret::{self, Caret, CaretBox};
use oryx::layout::{DocY, LayoutDoc, LayoutPass, TextRef, ViewConfig};
use oryx::paint;
use oryx::paint::preview::Preview;
use oryx::paint::scroll;
use oryx::style::fonts::FontStore;
use oryx::style::highlight::LONG_LINE;
use oryx::style::theme::Theme;
use oryx::ui::selection::{self, ModelPos, Selection};

use super::row_height;

/// What a rule of the waiting view reads of the page: the document,
/// its layout and the pass that still measures it, what shapes a row
/// the layout does not hold, and the state of the window the rules
/// depend on. `App::page` builds one around each rule. A test builds
/// one over a layout pass that it steps itself, with no window.
pub(super) struct Page<'a> {
    pub(super) doc: &'a Document,
    pub(super) lay: Option<&'a LayoutDoc>,
    pub(super) pass: Option<&'a LayoutPass>,
    pub(super) theme: &'a Theme,
    pub(super) fonts: &'a mut FontStore,
    pub(super) media: &'a mut MediaCache,
    pub(super) cfg: &'a ViewConfig,
    /// The width the layout was made for.
    pub(super) width: f32,
    /// The height of the view.
    pub(super) view_h: f32,
    /// The editor is open.
    pub(super) editing: bool,
    pub(super) caret: Option<Caret>,
    /// The parse worker still owes a document.
    pub(super) parse_pending: bool,
    /// An export runs.
    pub(super) exporting: bool,
    /// The search bar is open.
    pub(super) searching: bool,
    /// A gesture of the pointer that the view follows: a drag that is
    /// not the scrollbar's thumb, a selection, the mouse on a dialog.
    pub(super) gesture: bool,
    /// The gesture is the mouse on a dialog.
    pub(super) on_dialog: bool,
    /// The setting "Typewriter mode" is on.
    pub(super) typewriter: bool,
}

/// What moved the caret, for the view that follows it (`View::show_caret`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    /// A key that moves the caret.
    Key,
    /// A selection made with the mouse, whose end the caret takes.
    Mouse,
}

impl Page<'_> {
    /// The height the pass has placed.
    pub(super) fn height(&self) -> DocY {
        self.lay.map(|l| l.height).unwrap_or(0.0)
    }

    /// Whether typewriter mode rules the view: the setting is on and
    /// the editor is open. A key that types or moves the caret then
    /// puts the caret's row at the middle of the view
    /// (`caret::middle`), and the mouse moves no view.
    pub(super) fn centers(&self) -> bool {
        self.typewriter && self.editing
    }

    /// The empty space the view can show under the end of the page: in
    /// typewriter mode, what lets the last row reach the middle
    /// (`caret::tail`). Zero in any other case, and while the layout
    /// still owes places: the placed height is then not the page's
    /// end, and a view past it would show a hole in the file.
    pub(super) fn tail(&self) -> DocY {
        if self.centers() && self.whole() {
            caret::tail(self.view_h, self.row_h())
        } else {
            0.0
        }
    }

    /// The height the scroll is held against (`scroll::clamp`,
    /// `scroll::reached`): what the pass has placed, and the tail
    /// under it.
    pub(super) fn limit(&self) -> DocY {
        self.height() + self.tail()
    }

    /// Where a jump to a line seats its line: the middle of the view
    /// (`Place::centered`). In typewriter mode it is the mode's own
    /// middle, a whole pixel row (`caret::middle`): the jump put the
    /// caret on the line, and the next key then moves nothing.
    pub(super) fn jump_place(&self, offset: usize) -> Place {
        if self.centers() {
            Place {
                offset,
                below: caret::middle(self.view_h, self.row_h()),
                line: false,
            }
        } else {
            Place::centered(offset, self.view_h, self.row_h())
        }
    }

    /// Whether a look of the front matter can change the page: one of
    /// its blocks is a front matter, or the rest of its text has not
    /// arrived yet.
    pub(super) fn has_front_matter(&self) -> bool {
        self.parse_pending
            || self
                .doc
                .blocks
                .iter()
                .any(|block| matches!(block.kind, BlockKind::Frontmatter(_)))
    }

    pub(super) fn row_h(&self) -> f32 {
        row_height(self.doc, self.cfg)
    }

    /// Whether a pass exists with blocks still to place.
    pub(super) fn pass_active(&self) -> bool {
        self.pass.is_some_and(|p| !p.is_complete())
    }

    /// Whether the layout still owes places: the pass has blocks left, or
    /// the parse worker owes a document that will grow it.
    pub(super) fn pending(&self) -> bool {
        self.pass_active() || self.parse_pending
    }

    /// Whether the layout is there and owes nothing more: each place
    /// of the document can be read in it.
    pub(super) fn whole(&self) -> bool {
        self.lay.is_some() && !self.pending()
    }

    /// Whether the document is a code or text file of one block whose
    /// pass still measures it: the case the preview shows a place for
    /// (`View::wanted`).
    pub(super) fn measured(&self) -> bool {
        let doc = self.doc;
        self.pass_active()
            && !self.parse_pending
            && !self.exporting
            && (doc.code_file || doc.plain_file)
            && matches!(&doc.blocks[..], [block] if matches!(&block.kind, BlockKind::CodeBlock { lines, .. } if !lines.is_empty()))
    }

    /// The y of the row an offset stands on in the editor. Placed runs
    /// answer exactly, which covers a caret near the view. Beyond the
    /// layout window there are no runs to read, and a jump across a
    /// whole file is that case, so the block table answers by line
    /// index, which is how a source view is indexed. Inside a line
    /// longer than `LONG_LINE` that answer is the top of the place's
    /// piece. It is enough to judge whether a row is in view, and
    /// which edge it is beyond (`seat_caret_line`, `keep_view_with`,
    /// `edit_view`): once the pass has ended and the window has slid
    /// to the view, a piece that crosses the view is held whole, so a
    /// row in view answers exactly. The height of a row out of view is
    /// read with `row_y_in_piece`.
    pub(super) fn editor_row_y(&self, offset: usize) -> Option<DocY> {
        row_y(self.lay?, self.doc, offset)
    }

    /// The offset of the caret while editing.
    pub(super) fn editor_caret(&self) -> Option<usize> {
        self.caret
            .filter(|_| self.editing)
            .map(|caret| caret.offset)
    }

    /// The y of the row an offset stands on in the editor, wherever
    /// the view is. As `editor_row_y`, and inside a line longer than
    /// `LONG_LINE` whose rows the layout does not hold, the row
    /// itself: the block table answers the top of the place's piece,
    /// and the row can be a hundred rows under it
    /// (`preview::row_in_piece`). The distance the history files for a
    /// caret out of view is counted from this row (`View::standing`),
    /// since `row_landing` brings it back to this row.
    pub(super) fn row_y_in_piece(&mut self, offset: usize) -> Option<DocY> {
        let lay = self.lay?;
        let doc = self.doc;
        if let Some(y) = caret::row_top(lay, doc, offset) {
            return Some(y);
        }
        let block = doc.block_at_offset(offset)?;
        let top = scroll::table_row_top(lay, doc, block, offset)?;
        Some(top + self.piece_depth(offset))
    }

    /// How far the row holding `offset` is under the top of its piece
    /// of a line longer than `LONG_LINE`. Zero anywhere else.
    pub(super) fn piece_depth(&mut self, offset: usize) -> DocY {
        let Some(lay) = self.lay else {
            return 0.0;
        };
        paint::preview::row_in_piece(
            self.doc, lay, self.theme, self.fonts, self.media, self.cfg, self.width, offset,
        )
        .unwrap_or(0.0)
    }

    /// The scroll of a landing that stands the editor row holding
    /// `offset` `below` the top of the view (`row_y_in_piece`). The
    /// piece of a very long line is laid out to read the row only once
    /// the pass has placed the table's answer: until then the landing
    /// waits whatever the row is, and each frame of the wait would lay
    /// the piece out again.
    pub(super) fn row_landing(&mut self, offset: usize, below: DocY) -> Option<DocY> {
        self.row_landing_under(offset, below, 0.0)
    }

    /// As `row_landing`, for a row known to stand `depth` under the
    /// first row of its line: a lower row of a wrapped line that a
    /// click found on the picture of the wait (`ClickMark`). The block
    /// table answers the first row of a line, and the depth makes it
    /// the row. A row the layout holds answers by itself.
    pub(super) fn row_landing_under(
        &mut self,
        offset: usize,
        below: DocY,
        depth: DocY,
    ) -> Option<DocY> {
        let pending = self.pending();
        let view_h = self.view_h;
        let lay = self.lay?;
        let doc = self.doc;
        if let Some(y) = caret::row_top(lay, doc, offset) {
            return Some(caret::seated(y, below));
        }
        let block = doc.block_at_offset(offset)?;
        let top = scroll::table_row_top(lay, doc, block, offset)? + depth;
        let waits = caret::seated(top, below);
        if pending && !scroll::reached(waits, lay.height, view_h) {
            return Some(waits);
        }
        Some(caret::seated(top + self.piece_depth(offset), below))
    }

    /// The scroll that shows the source line at `offset` with its row
    /// `below` the top of the view. The row the page drew answers
    /// exactly. A row not drawn yet stands at its share of its block,
    /// and `settle_landing` puts the exact row there once the frame's
    /// slide draws it. A line of code is placed by the block table, and
    /// a line that draws no row, an image's, stands its block whole in
    /// the view, or from its top when taller. A blank line after a
    /// block taller than the view stands at the end of that block. In
    /// a code or text file, a place inside a line longer than
    /// `LONG_LINE` is a row of the editor, which the page draws the
    /// same: it lands as in the editor (`row_landing`).
    pub(super) fn line_landing(&mut self, offset: usize, below: DocY) -> Option<DocY> {
        let lay = self.lay?;
        if in_source_piece(lay, self.doc, offset) {
            return self.row_landing(offset, below);
        }
        line_landing(lay, self.doc, offset, below, self.view_h)
    }
}

/// The scroll of the page and the landings that wait for the layout.
/// Its rules are its methods: what an action of the reader asks of the
/// view, and what a frame brings back once the pass has placed it.
/// `App` keeps the event, the history, the document and the paint.
/// A frame calls the rules in a fixed order, written in `App::redraw`
/// and again in the frame of the bench of the tests below: a change
/// of one is a change of the other.
#[derive(Default)]
pub(super) struct View {
    /// A rule scrolled the page (`scroll_to`): `App` owes the hover
    /// under the pointer and a frame (`App::after_scroll`).
    pub(super) moved: bool,
    /// The scroll of the page: how far its top is above the top of the
    /// view, in pixels.
    pub(super) scroll_y: DocY,
    /// What the running pass brings back of the view once it places it:
    /// the place taken before a new layout of the same text, or the
    /// scroll of a reload.
    pub(super) kept_view: Option<Kept>,
    /// The place a reload read under the scroll it gives back
    /// (`Reload::Scroll`), with that scroll and the caret's offset in
    /// the editor. It waits for the pass of the file opened again:
    /// `pass_starts` takes it, and keeps the place beside the distance
    /// when the scroll is still the one of the reload, and the caret
    /// too, or the editor was left since (`Stood::read`).
    pub(super) reload_stood: Option<(DocY, Option<usize>, Stood)>,
    /// Anchor target clicked before its heading was placed.
    pub(super) pending_anchor: Option<String>,
    /// A book source offset to land on once delivered and placed: a
    /// restored reading position or an internal link's target.
    pub(super) pending_offset: Option<Place>,
    /// The scroll the page was left at by a drop of the scrollbar's
    /// thumb whose place the measure has not reached (`drag_to`), while
    /// `pending_offset` holds that place. A view that has moved since
    /// is the reader's: the landing is released, as a held `Ctrl+End`
    /// is.
    pub(super) thumb_landing: Option<DocY>,
    /// The scroll of the view when a seat of the editor was left
    /// waiting for the measure of the file (`seat_editor_on`), while
    /// `pending_row` holds that place. The preview shows the place
    /// meanwhile, over the view. A view that has moved since is the
    /// reader's: the seat is released, as a drop of the thumb is.
    pub(super) row_parked: Option<DocY>,
    /// A line landing made this frame, whose exact row `settle_landing`
    /// finds once the slide has drawn the rows around it.
    pub(super) landing_settle: Option<Place>,
    /// The seat of a click on the picture of the wait, while it waits
    /// (`ClickMark`).
    pub(super) click_mark: Option<ClickMark>,
    /// A jump to the bottom of a document the pass had not finished
    /// placing, waiting for the whole document to seat it.
    pub(super) bottom_hold: scroll::BottomHold,
    /// A row to seat in the editor once the layout places it, the
    /// source view's counterpart to `pending_offset`.
    pub(super) pending_row: Option<Place>,
    /// A typing edit or caret motion moved content under a stale
    /// layout, or the caret moved to a line the layout does not hold;
    /// the next placed frame snaps the view to the caret.
    pub(super) caret_snap: bool,
    /// The seat made for the line of a caret that the layout did not
    /// hold, while its row is still owed (`caret_snap`).
    pub(super) caret_seat: Option<CaretSeat>,
    /// The steps of the history asked while the layout still owed
    /// places, a step back as minus one and a step forward as plus
    /// one. They are made once the layout owes nothing (`take_steps`).
    pub(super) steps_held: i32,
}

/// A place in the source the view shows once the layout reaches it.
/// `below` is how far under the top of the view its line stands: zero
/// for a jump, and for a crossing between the page and the editor the
/// height the line had on the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Place {
    pub(super) offset: usize,
    pub(super) below: DocY,
    /// The offset names a line to show, a caret's or a jump's, rather
    /// than what stood at the top of the page: on a rendered page the
    /// line's own row stands at `below`, not its block's top (`line_landing`).
    /// Never set for a place the page itself recorded, which comes back
    /// pixel for pixel through its block.
    pub(super) line: bool,
}

/// The mark a click on the picture of the wait leaves beside its seat
/// (`View::caret_clicked_on_picture`). A seat lands by the block
/// table, which knows the first row of a line, and the click can be on
/// a lower row of a wrapped line: the landing adds `depth` to the
/// table's answer (`Page::row_landing_under`), and the row is where
/// the click found it from the landing on. The layout holds the row
/// only at the end of the measure, so nothing waits for it.
///
/// The mark is there only while `pending_row` is its place. It goes
/// when the seat lands or is dropped (`land`, `drop_waits`,
/// `caret_takes_over`, `drop_parked_row`, another file opened), and
/// at a new pass, whose rows are not the ones the depth was read in:
/// the seat then lands as any seat does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ClickMark {
    /// The seat: the caret's offset and the height the click found its
    /// row at.
    pub(super) place: Place,
    /// How far that row is under the first row of its line.
    pub(super) depth: DocY,
}

impl Place {
    pub(super) fn top(offset: usize) -> Place {
        Place {
            offset,
            below: 0.0,
            line: false,
        }
    }

    pub(super) fn by_line(self, line: bool) -> Place {
        Place { line, ..self }
    }

    /// A jump to a line: the line stands in the middle of the view,
    /// with as much of the file above it as below. The scroll's clamp
    /// keeps a line near the file's start or end as close to the
    /// middle as the file allows.
    pub(super) fn centered(offset: usize, view_h: f32, row_h: f32) -> Place {
        Place {
            offset,
            below: DocY::from(((view_h - row_h) / 2.0).max(0.0)),
            line: false,
        }
    }

    /// A step of the history: the line comes back at the height it
    /// stood at, kept inside the view when the window shrank since.
    /// While editing the caret's row comes back whole; while reading, a
    /// line the top edge cut keeps its cut, so the view is the one left.
    /// In the editor, a caret the reader had scrolled away from (`away`)
    /// comes back at its true distance from the view, outside it again.
    /// On the page that distance measures nothing, since it counts rows
    /// of the editor. The page cannot bring that view back, so the step
    /// is a jump to the line of the caret, which stands in the middle. A
    /// caret row that an edge only cut shows whole at that edge.
    pub(super) fn returned(
        offset: usize,
        below: DocY,
        away: bool,
        view_h: f32,
        row_h: f32,
        editing: bool,
    ) -> Place {
        if away && editing {
            return Place {
                offset,
                below,
                line: false,
            };
        }
        let outside = below + DocY::from(row_h) <= 0.0 || below >= DocY::from(view_h);
        if away && outside {
            return Place::centered(offset, view_h, row_h);
        }
        let floor = if editing || away { 0.0 } else { DocY::MIN };
        Place {
            offset,
            below: below.min(caret::bottom_row(view_h, row_h)).max(floor),
            line: false,
        }
    }
}

/// The place a landing still waiting for the layout will show, which is
/// where the reader stands for the history. While a landing waits the
/// view has not moved, so a measure of the screen would file the place
/// left a second time, or the distance of a caret the view has not
/// followed yet. In the editor only a landing on the caret counts, since
/// the caret may have moved since. While reading, the landing of a page
/// is applied after the landing of a row, so it is the one that stays.
pub(super) fn waiting_place(
    row: Option<Place>,
    page: Option<Place>,
    caret: Option<usize>,
) -> Option<Place> {
    match caret {
        Some(caret) => row.filter(|place| place.offset == caret),
        None => page.or(row),
    }
}

/// Whether a new layout pass with no kept place keeps the scroll of the
/// view as a distance, to bring it back once the layout reaches that
/// height again. Not while a landing waits: the landing says where the
/// view goes, and on a large file the kept distance would be applied
/// after it. After a crossing between the page and the editor the kept
/// distance would even be the other document's.
pub(super) fn keeps_scroll(scroll_y: DocY, landing_waits: bool) -> bool {
    scroll_y > 0.0 && !landing_waits
}

/// The source offset the last view of a code or text file starts at,
/// read in the picture of its end (`paint::preview`), for a view
/// `view_h` tall: the least offset in the first row whose top is at
/// the top of that view or under it. The picture shapes the last rows
/// as the layout will, and a measured file takes the first match whose
/// top is at the top of the view or under it
/// (`selection::first_match_from`): a search typed while the end waits
/// starts here and finds the same match. A last view with no text, the
/// blank lines at the end of a file, starts at the end of the text.
/// None when the picture does not hold the end of `doc`.
pub(super) fn end_top(picture: &Preview, doc: &Document, view_h: f32) -> Option<usize> {
    let lines = match doc.blocks.first().map(|block| &block.kind) {
        Some(BlockKind::CodeBlock { lines, .. }) if doc.blocks.len() == 1 => lines,
        _ => return None,
    };
    let end = lines.line_range(lines.len().checked_sub(1)?)?.end;
    let holds_end = picture.rows.end == lines.len()
        && picture.piece.as_ref().is_none_or(|piece| piece.end == end);
    if !holds_end {
        return None;
    }
    let (lay, shown) = (&picture.lay, &picture.doc);
    let top = scroll::clamp(lay.height, lay.height, view_h);
    let first = lay
        .runs
        .iter()
        .filter(|run| run.span != selection::MARKER_SPAN && run.y >= top)
        .filter_map(|run| match run.text {
            TextRef::Model { start, .. } => {
                let pos = ModelPos {
                    block: run.block,
                    span: run.span,
                    byte: start as usize,
                };
                Some((run.y, caret::model_offset(shown, &pos)?))
            }
            TextRef::Side { .. } => None,
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    Some(first.map_or(doc.source.len(), |(_, at)| at))
}

/// Where the last `rows` lines of `source` start: an estimate of the
/// top of the last view of a text, for a search typed while the end of
/// the text waits and no picture of the end says it (`end_top`). A
/// line that wraps takes several rows, so the view starts at this line
/// or under it.
pub(super) fn tail_start(source: &str, rows: usize) -> usize {
    let body = source.strip_suffix('\n').unwrap_or(source);
    body.rmatch_indices('\n')
        .nth(rows.saturating_sub(1))
        .map_or(0, |(at, _)| at + 1)
}

/// A place of the text by its line, kept through a reload. An offset
/// counts the bytes of the text it was taken from, and the text read
/// again can have other lines before the place, or fewer lines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LinePlace {
    /// The line, from zero.
    line: usize,
    /// The bytes from the start of the line to the place.
    column: usize,
    below: DocY,
    by_line: bool,
}

impl LinePlace {
    pub(super) fn of(source: &str, place: Place) -> LinePlace {
        let offset = place.offset.min(source.len());
        let before = &source.as_bytes()[..offset];
        let start = memchr::memrchr(b'\n', before).map_or(0, |at| at + 1);
        LinePlace {
            line: memchr::memchr_iter(b'\n', &before[..start]).count(),
            column: offset - start,
            below: place.below,
            by_line: place.line,
        }
    }

    /// The place in `source`: the same line, or the last one in a text
    /// with fewer lines, as the go to field answers a number past the
    /// end; the same bytes into the line, or its end in a shorter one.
    pub(super) fn place(self, source: &str) -> Place {
        let bytes = source.as_bytes();
        let start = match self.line.checked_sub(1) {
            None => 0,
            Some(breaks) => match memchr::memchr_iter(b'\n', bytes).nth(breaks) {
                Some(at) => at + 1,
                None => memchr::memrchr(b'\n', bytes).map_or(0, |at| at + 1),
            },
        };
        let end = memchr::memchr(b'\n', &bytes[start..]).map_or(bytes.len(), |at| start + at);
        let mut offset = (start + self.column).min(end);
        while !source.is_char_boundary(offset) {
            offset -= 1;
        }
        Place {
            offset,
            below: self.below,
            line: self.by_line,
        }
    }
}

/// What a reload keeps of the view: the request that waited for the
/// layout, else the scroll. A reload is not another document, and the
/// request is still the reader's. Read before the file is opened again
/// (`View::before_reload`) and given back after (`View::after_reload`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Reload {
    /// Nothing waited: the scroll, and the place the layout shows
    /// there, when it shows one (`View::place_shown`).
    Scroll(DocY, Option<Stood>),
    /// A view kept through a new pass, with the scroll of the moment,
    /// and whether the snap to the caret is owed beside it: the view
    /// of an edit does not show the caret's row after a line break on
    /// its last row, and the snap brings the row in.
    Kept(Kept, DocY, bool),
    /// The row of a code or text file, or of the editor, and whether
    /// the snap to the caret is owed beside it. A letter keeps the row
    /// that waits, whatever asked it: the seat of the caret's line, a
    /// go to line, a click, a step of the history. A seat shows the
    /// first row of its line, and the snap the caret's own.
    Row(LinePlace, bool),
    /// A landing on the page: a link, a step of the history, a go to
    /// line, a drop of the thumb.
    Offset(LinePlace),
    /// A jump to the end.
    End,
    /// The view owed to the caret.
    Caret,
}

/// What a new layout pass keeps of the view, brought back once the
/// layout reaches it. A new size or a new width changes the height of
/// the page above the view, so a distance in pixels would show other
/// lines: the pass keeps a place in the text where it can.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Kept {
    /// The scroll as a distance from the top of the page, when no
    /// layout was there to read a place from: a reload. A pass of the
    /// same rows lands it to the pixel. Beside it, the place a reload
    /// read in the layout of before (`View::before_reload`): a new
    /// layout that comes while the distance waits keeps that place,
    /// since the distance is counted in the rows of before.
    Distance(DocY, Option<Stood>),
    /// In the editor, how far under the top of the view the caret's row
    /// stood. The caret is where the reader works, so its row keeps its
    /// height on the screen.
    Caret(DocY),
    /// The block or the line at the top of the view.
    Top(scroll::TopPlace),
    /// The scroll, for the new pass an edit starts in a file that is
    /// still measured, when the edit is in view: the lines above an
    /// edit keep their heights, so the same distance shows the same
    /// lines, and the view does not move under the hand that types.
    /// It lives until the caret moves by a key or a click. Beside it,
    /// the place the view shows, read before the edit
    /// (`View::edit_view`): a new layout that comes while the distance
    /// waits keeps that place, as beside the distance of a reload.
    Edit(DocY, Option<Stood>),
}

/// The place a view kept as a distance showed in the layout the
/// distance is counted in, before a reload or an edit: one of the two
/// places a new layout keeps (`Kept::of`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Stood {
    /// `Kept::Caret`, and the top place of the same view: a caret's
    /// height lands by the caret, and the top place is the place once
    /// the editor is left (`Stood::read`). None at the top of the
    /// file.
    Caret(DocY, Option<scroll::TopPlace>),
    /// `Kept::Top`.
    Top(scroll::TopPlace),
}

impl Stood {
    /// The place of a kept view, with the top place that `top` reads
    /// beside a caret's height. None for a distance.
    fn of(kept: Kept, top: impl FnOnce() -> Option<scroll::TopPlace>) -> Option<Stood> {
        match kept {
            Kept::Caret(below) => Some(Stood::Caret(below, top())),
            Kept::Top(place) => Some(Stood::Top(place)),
            Kept::Distance(..) | Kept::Edit(..) => None,
        }
    }

    /// The view a new layout keeps for this place.
    pub(super) fn kept(self) -> Kept {
        match self {
            Stood::Caret(below, _) => Kept::Caret(below),
            Stood::Top(place) => Kept::Top(place),
        }
    }

    /// The place on a page with no editor's caret: the top of the
    /// view, which a step keeps while reading. None for a caret's
    /// height read at the top of the file, where the distance is the
    /// place.
    fn read(self) -> Option<Stood> {
        match self {
            Stood::Caret(_, top) => top.map(Stood::Top),
            Stood::Top(place) => Some(Stood::Top(place)),
        }
    }

    /// The offset in the text of the place. A caret's height is at
    /// `caret`, the editor's caret, and once the editor is left at the
    /// top of the view read beside it (`read`).
    fn offset(self, caret: Option<usize>) -> Option<usize> {
        match self {
            Stood::Caret(_, top) => caret.or(top.map(|top| top.offset)),
            Stood::Top(top) => Some(top.offset),
        }
    }
}

impl Kept {
    /// What the view keeps. `caret_row` is the top of the caret's row
    /// while editing. A caret in view is kept at its height. A caret
    /// the reader scrolled away from, or whose row an edge cuts, is
    /// left where it is: the view is kept by its top, as on the page.
    /// None at the top of the file, where the view stays.
    pub(super) fn of(
        caret_row: Option<DocY>,
        row_h: f32,
        scroll_y: DocY,
        view_h: f32,
        top: impl FnOnce() -> Option<scroll::TopPlace>,
    ) -> Option<Kept> {
        let in_view = caret_row
            .map(|row_y| filed_height(row_y, row_h, scroll_y, view_h))
            .filter(|(_, away)| !away);
        match in_view {
            Some((below, _)) => Some(Kept::Caret(below)),
            None => top().map(Kept::Top),
        }
    }

    /// What an edit keeps of a view no kept place or landing answers
    /// for: the scroll, when the row of the edit stands whole in the
    /// view. `row` is the top of that row, read before the edit drops
    /// the layout, and `place` answers the place the view shows, from
    /// the height of that row under the top of the view. None for an
    /// edit out of view, whose caret the view goes to, and at the top
    /// of the file, where the view stays.
    pub(super) fn of_edit(
        row: Option<DocY>,
        row_h: f32,
        scroll_y: DocY,
        view_h: f32,
        place: impl FnOnce(DocY) -> Stood,
    ) -> Option<Kept> {
        let (below, away) = filed_height(row?, row_h, scroll_y, view_h);
        (!away && scroll_y > 0.0).then(|| Kept::Edit(scroll_y, Some(place(below))))
    }

    /// Whether the kept view, once it is back, brings the row `b` of
    /// the caret into the view. A caret's height does, whatever the
    /// row: it lands by the caret's own row. The view of an edit does
    /// when the row stands whole in it. None for a top and for a
    /// distance, which are not the caret's view.
    pub(super) fn brings_row(self, b: CaretBox, view_h: f32) -> Option<bool> {
        match self {
            Kept::Caret(_) => Some(true),
            Kept::Edit(scroll_y, _) => Some(caret_line_in_view(b.y, b.h, scroll_y, view_h)),
            Kept::Top(_) | Kept::Distance(..) => None,
        }
    }

    /// Whether the kept view shows the caret: its row at its height, or
    /// the view of an edit made in view.
    pub(super) fn shows_caret(self) -> bool {
        matches!(self, Kept::Caret(_) | Kept::Edit(..))
    }

    /// What stays of a kept view when an edit owes the view to its
    /// caret. A view that shows the caret agrees with the edit. A top
    /// or a distance is the view the edit leaves: in a big file the
    /// view goes to the caret first, and the kept place would take it
    /// back seconds later, when the measure reaches it.
    pub(super) fn under_snap(self, snap_owed: bool) -> Option<Kept> {
        match self {
            kept if kept.shows_caret() => Some(kept),
            _ if snap_owed => None,
            other => Some(other),
        }
    }

    /// A zoom step made while the kept view still waits for the layout.
    /// A place holds, so several steps in a row return to the place of
    /// the first one. A distance with a place beside it, a reload's or
    /// the view of an edit, becomes that place: `View::zoom_step` has
    /// turned before this a caret's height that has no caret into the
    /// top of the view (`caret_place_needs_caret`). A distance alone
    /// grows with the text.
    pub(super) fn zoomed(self, ratio: f32) -> Kept {
        match self {
            Kept::Distance(_, Some(stood)) | Kept::Edit(_, Some(stood)) => stood.kept(),
            Kept::Distance(y, None) => Kept::Distance(y * DocY::from(ratio), None),
            Kept::Edit(y, None) => Kept::Edit(y * DocY::from(ratio), None),
            place => place,
        }
    }
}

/// The height a kept caret row comes back at: where it stood, moved up
/// when its rows grew taller and the bottom edge would cut it.
pub(super) fn kept_caret_height(below: DocY, view_h: f32, row_h: f32) -> DocY {
    below.min(caret::bottom_row(view_h, row_h)).max(0.0)
}

/// What a preview shows: the landing that waits, as `View::land`
/// will spend it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Wanted {
    /// A line of the editor, `pending_row`.
    Row(Place),
    /// An offset, `pending_offset`.
    Offset(Place),
    /// The line at the top of the view, kept across a new layout or
    /// read from the scroll.
    Top(scroll::TopPlace),
    /// The caret's row at its height in the window.
    Caret(usize, DocY),
    /// The end of the file, a held `Ctrl+End`.
    Bottom,
}

/// The top of the editor row holding `offset`: the row the layout drew,
/// else the line's place in the block table.
pub(super) fn row_y(lay: &LayoutDoc, doc: &Document, offset: usize) -> Option<DocY> {
    if let Some(y) = caret::row_top(lay, doc, offset) {
        return Some(y);
    }
    let block = doc.block_at_offset(offset)?;
    scroll::table_row_top(lay, doc, block, offset)
}

/// Whether `offset` is inside a piece of a line longer than
/// `LONG_LINE`, on a page that draws the rows of its editor: a code or
/// text file. A fenced block of a rendered page is placed in pieces
/// too, and its lines land as the other lines of the page do.
pub(super) fn in_source_piece(lay: &LayoutDoc, doc: &Document, offset: usize) -> bool {
    (doc.code_file || doc.plain_file)
        && doc.is_one_code_block()
        && scroll::offset_piece(lay, doc, offset).is_some()
}

/// Where the view lands for a match of the search inside a closed
/// details group that a step has opened: the layout has no place for
/// the match yet. The top of its block, or of its line in a block of
/// code, comes to the middle of the view. A match lower in a tall
/// paragraph is then centered once its rows are drawn
/// (`App::settle_search_anchor`).
pub(super) fn match_place(doc: &Document, found: &Selection, view_h: f32, row_h: f32) -> Place {
    let start = found.ordered().0;
    let offset =
        caret::model_offset(doc, &start).unwrap_or_else(|| doc.blocks[start.block].range.start);
    Place::centered(offset, view_h, row_h)
}

/// The scroll that shows the source line at `offset` with its row
/// `below` the top of a view `view_h` tall (`Page::line_landing`).
pub(super) fn line_landing(
    lay: &LayoutDoc,
    doc: &Document,
    offset: usize,
    below: DocY,
    view_h: f32,
) -> Option<DocY> {
    // Inside a line longer than `LONG_LINE` the block table places the
    // piece, and the row can be a hundred rows under its top: the row
    // the layout holds answers, as in the editor.
    if in_source_piece(lay, doc, offset) {
        return row_y(lay, doc, offset).map(|y| caret::seated(y, below));
    }
    let row = caret::line_top(lay, doc, offset).or_else(|| scroll::line_estimate(lay, doc, offset));
    if let Some(y) = row {
        return Some(caret::seated(y, below));
    }
    if let Some(end) = caret::tall_block_end(lay, doc, offset, view_h) {
        return Some(caret::seated(end, below));
    }
    let below = scroll::fitted_below(lay, doc, offset, below, view_h);
    scroll::offset_top(lay, doc, offset).map(|y| caret::seated(y, below))
}

/// The scroll that shows `wanted` in the layout `lay` of its lines, in
/// a view `view_h` tall whose rows are `row_h` tall: where the landing
/// that waits will put them. A picture is painted at this scroll of
/// its own layout, and the file measured whole answers the same place.
pub(super) fn wanted_scroll(
    wanted: &Wanted,
    lay: &LayoutDoc,
    doc: &Document,
    view_h: f32,
    row_h: f32,
) -> Option<DocY> {
    let y = match *wanted {
        Wanted::Row(place) => row_y(lay, doc, place.offset).map(|y| caret::seated(y, place.below)),
        Wanted::Offset(place) if place.line => {
            line_landing(lay, doc, place.offset, place.below, view_h)
        }
        Wanted::Offset(place) => {
            scroll::offset_top(lay, doc, place.offset).map(|y| caret::seated(y, place.below))
        }
        Wanted::Top(place) => place.scroll(lay, doc),
        Wanted::Caret(offset, below) => row_y(lay, doc, offset)
            .map(|y| caret::seated(y, kept_caret_height(below, view_h, row_h))),
        Wanted::Bottom => Some(lay.height),
    }?;
    Some(scroll::frame_offset(scroll::clamp(y, lay.height, view_h)))
}

/// The source bytes a picture holds: its pieces of a line longer than
/// `LONG_LINE`, else its rows.
fn picture_bytes(picture: &Preview) -> Option<std::ops::Range<usize>> {
    if let Some(piece) = &picture.piece {
        return Some(piece.clone());
    }
    let BlockKind::CodeBlock { lines, .. } = &picture.doc.blocks.first()?.kind else {
        return None;
    };
    let last = lines.len().checked_sub(1)?;
    Some(lines.line_range(0)?.start..lines.line_range(last)?.end)
}

/// The start of the line of a picture whose row holds the height `y`
/// of its layout, each line taken as one row: the answer for a picture
/// of blank lines, which has no row of text to read a click on.
fn picture_line_at(picture: &Preview, y: DocY) -> Option<usize> {
    let BlockKind::CodeBlock { lines, .. } = &picture.doc.blocks.first()?.kind else {
        return None;
    };
    let first = picture.lay.code_line_seat(0, 0)?;
    // The distance between two rows, which is more than the height of
    // a seat.
    let pitch = picture
        .lay
        .code_line_seat(0, 1)
        .map_or(DocY::from(first.height), |second| second.y - first.y);
    let row = ((y - first.y) / pitch.max(1.0)).floor().max(0.0) as usize;
    let line = row.min(lines.len().checked_sub(1)?);
    lines.line_range(line).map(|range| range.start)
}

/// A click at `x`, `y` of a view that shows `picture`, painted at the
/// scroll `top` of its own layout: the caret at the character of the
/// picture under the pointer, and the seat of its row, at the height
/// the picture shows it. The file's layout does not hold these rows
/// yet, and a click read there lands on a row it does hold, somewhere
/// else in the file. Offsets mean in a picture what they mean in the
/// file, and the caret is among the bytes the picture holds: a picture
/// with no row of text, blank lines alone, answers by its lines.
pub(super) fn click_on_picture(
    picture: &Preview,
    fonts: &mut FontStore,
    top: DocY,
    x: f32,
    y: f32,
) -> Option<(Caret, ClickMark)> {
    let held = picture_bytes(picture)?;
    let offset = caret::place(&picture.lay, &picture.doc, fonts, x, DocY::from(y) + top)
        .map(|placed| placed.offset)
        .filter(|offset| held.start <= *offset && *offset <= held.end)
        .or_else(|| picture_line_at(picture, DocY::from(y) + top))?;
    debug_assert!(
        held.start <= offset && offset <= held.end,
        "a click on a picture of bytes {held:?} put the caret at {offset}"
    );
    seat_in_picture(picture, top, offset)
}

/// The editor opened on a view `view_h` tall that shows `picture`,
/// painted at the scroll `top` of its own layout: the caret where
/// `caret::landing` puts it in the picture, as it does in a file
/// measured whole, and the seat of its row, at the height the picture
/// shows it. `remembered` is the caret the file was left with. None
/// when the picture holds no row for a caret, a view of blank lines
/// alone: the editor then opens as it does with no picture.
pub(super) fn open_on_picture(
    picture: &Preview,
    remembered: Option<usize>,
    top: DocY,
    view_h: f32,
) -> Option<(Caret, ClickMark)> {
    let held = picture_bytes(picture)?;
    let holds = |offset: &usize| held.start <= *offset && *offset <= held.end;
    // A caret left among bytes the picture does not hold has no row
    // in it.
    let remembered = remembered.filter(holds);
    let offset = caret::landing(&picture.lay, &picture.doc, None, remembered, top, view_h);
    Some(offset)
        .filter(holds)
        .and_then(|offset| seat_in_picture(picture, top, offset))
}

/// The caret at `offset` of a picture painted at the scroll `top` of
/// its own layout, and the seat of its row at the height the picture
/// shows it, with how far the row is under the first row of its line.
fn seat_in_picture(picture: &Preview, top: DocY, offset: usize) -> Option<(Caret, ClickMark)> {
    let row = row_y(&picture.lay, &picture.doc, offset)?;
    let place = Place {
        offset,
        below: row - top,
        line: false,
    };
    let depth = row_depth(picture, offset, row);
    Some((Caret::at(offset), ClickMark { place, depth }))
}

/// What a press in the text of the editor is read on
/// (`View::press_reads`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PressReads {
    /// The picture of the wait the last frame painted.
    Picture,
    /// The file's layout.
    Page,
    /// Nothing: the frame is blank under the pointer.
    Nothing,
}

/// Whether the layout holds the row at height `y` of the page, in a
/// file of one block of `lines` lines: the line there is in the stretch
/// the pass kept, and in a line longer than `LONG_LINE` the piece there
/// is. None when the layout has no code block or no block is open.
fn holds_row(lay: &LayoutDoc, pass: &LayoutPass, lines: usize, y: DocY) -> Option<bool> {
    let (line, byte) = lay.code_place_at(0, lines, y)?;
    pass.keeps(lay, line, byte)
}

/// How far `row`, the top of the row of `offset` in a picture, is
/// under the first row of its line. A picture by rows holds whole
/// lines. Zero for a line longer than `LONG_LINE`, in a picture of its
/// pieces or by rows: the file's layout cuts it into pieces, the block
/// table answers the piece, and `Page::piece_depth` the row in it.
fn row_depth(picture: &Preview, offset: usize, row: DocY) -> DocY {
    if picture.piece.is_some() {
        return 0.0;
    }
    let Some(BlockKind::CodeBlock { lines, .. }) = picture.doc.blocks.first().map(|b| &b.kind)
    else {
        return 0.0;
    };
    let line = scroll::source_row(&picture.doc, 0, offset);
    lines
        .line_range(line)
        .filter(|range| range.len() <= LONG_LINE)
        .and_then(|range| row_y(&picture.lay, &picture.doc, range.start))
        .map_or(0.0, |first| (row - first).max(0.0))
}

/// Whether the first row of a caret's line stands whole in the view.
pub(super) fn caret_line_in_view(row_y: DocY, row_h: f32, scroll_y: DocY, view_h: f32) -> bool {
    row_y >= scroll_y && row_y + DocY::from(row_h) <= scroll_y + DocY::from(view_h)
}

/// The height the line of a far caret is seated at: the top edge of the
/// view when the line is above it, else the bottom edge, as the view
/// follows a caret that walks out of it.
pub(super) fn caret_line_edge(row_y: DocY, row_h: f32, scroll_y: DocY, view_h: f32) -> DocY {
    if row_y < scroll_y {
        0.0
    } else {
        caret::bottom_row(view_h, row_h)
    }
}

/// Whether the next frame still owes the view to the caret after a
/// caret key showed it. `settled` says that the row of the caret
/// answered, or that its line is seated with nothing left to wait for.
/// What an edit owed stays owed: until the frame lays the rows out
/// again, the box of the caret is the first row of its line, so a key
/// read before that frame cannot bring the caret's own row into view.
pub(super) fn snap_still_owed(owed: bool, settled: bool) -> bool {
    owed || !settled
}

/// Whether the frame shows the search's current match again, after
/// the caret's view. A replace of one match left the caret at the
/// replaced place (`next`), and the view the caret was owed is paid
/// in this frame (`paid`): the next match is shown again, so that
/// the next Enter replaces what the window shows. Not while the
/// layout owes places: the rows of a far match are then not placed,
/// the scroll would stop at the end of the measured part, on lines
/// that are neither the replaced place nor the match, and the caret
/// keeps the view.
pub(super) fn match_after_caret(page: &Page, next: bool, paid: bool) -> bool {
    next && paid && !page.pending()
}

/// Whether the view can show the caret's row at the middle, for the
/// scroll `target` that puts it there (`caret::centered`). While a
/// pass runs, the scroll is held inside what is placed: a row near the
/// end of the placed part is shown as near the middle as that allows,
/// and the middle stays owed to it until the pass has placed enough
/// under it, or has ended (`caret_snap`).
fn middle_reached(page: &Page, target: DocY) -> bool {
    !page.pending() || scroll::reached(target, page.limit(), page.view_h)
}

/// The view as the seat of a far caret's line left it. While the view
/// stays there, the caret's own row is still owed. A view that moved
/// since, by the wheel or the scrollbar, owes the caret nothing. The
/// seat is for one layout: a step that keeps the view across a new
/// one ends it (`View::keep_view_with`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct CaretSeat {
    /// The offset of the caret when its line was seated.
    pub(super) offset: usize,
    /// The scroll that the seat left.
    pub(super) scroll: DocY,
}

/// What the box of a caret (`Caret::geometry`) is worth to the code
/// that brings the view to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum CaretRow {
    /// A row the layout has placed.
    Placed(CaretBox),
    /// The block table's seat for a line the pass has not reached. On
    /// a page with no row yet, right after an edit of a big file
    /// started a new pass, the table counts one row for each line it
    /// has not placed, so the seat is short of the line's real place,
    /// and a snap to it stops at the end of the placed part.
    Guess,
    /// No box.
    Unknown,
}

/// Reads a caret's box against the height the pass has placed.
/// `pending` says that the pass still runs: once it has ended, the
/// table is whole and each box is a row.
pub(super) fn caret_row(found: Option<CaretBox>, placed: DocY, pending: bool) -> CaretRow {
    match found {
        Some(b) if pending && b.y + DocY::from(b.h) > placed => CaretRow::Guess,
        Some(b) => CaretRow::Placed(b),
        None => CaretRow::Unknown,
    }
}

/// What a frame does for a caret that is still owed its view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum CaretDue {
    /// The layout holds the row of the caret: the view snaps to it.
    Snap,
    /// No row to read and no seat made yet: the line is seated with the
    /// block table.
    Seat,
    /// The line is seated and the layout pass still runs: the row
    /// waits, and the view stays where it is.
    Wait,
    /// Nothing more is owed.
    Drop,
}

/// What the frame owes a caret at `offset`. `has_box` says that the
/// layout holds its row, `seat` is the seat made for its line, and
/// `pending` says that the layout pass still runs. A line is seated
/// once: while the pass of a file of lines runs, the layout cannot
/// take the rows of a far line, and a seat made again at each frame
/// would hold the view against the wheel.
pub(super) fn caret_due(
    has_box: bool,
    seat: Option<CaretSeat>,
    offset: usize,
    scroll_y: DocY,
    pending: bool,
) -> CaretDue {
    match seat.filter(|seat| seat.offset == offset) {
        Some(seat) if seat.scroll != scroll_y => CaretDue::Drop,
        Some(_) if has_box => CaretDue::Snap,
        Some(_) if pending => CaretDue::Wait,
        Some(_) => CaretDue::Drop,
        None if has_box => CaretDue::Snap,
        None => CaretDue::Seat,
    }
}

/// The height the history files for the caret's row, and whether the
/// row stood outside the view or cut by one of its edges. A row in view
/// files the height a step keeps inside the view. A row the reader
/// scrolled away from files its true distance from the top of the view,
/// so the step brings back the view that was left, not the caret.
pub(super) fn filed_height(row_y: DocY, row_h: f32, scroll_y: DocY, view_h: f32) -> (DocY, bool) {
    let below = row_y - scroll_y;
    let held = caret::held(row_y, row_h, scroll_y, view_h);
    (below, below != held)
}

/// What the history files for a caret whose landing still waits for
/// the layout: the height the landing will stand its row at, and whether
/// that height is outside the view or cut by one of its edges, the case
/// of a step back to a caret the reader had scrolled away from.
pub(super) fn waiting_height(place: Place, row_h: f32, view_h: f32) -> (DocY, bool) {
    // The height is counted from the top of the view the landing will
    // show, so that view starts at zero.
    filed_height(place.below, row_h, 0.0, view_h)
}

/// What `View::wanted` answers: the place, its row, the file's line
/// count, the source bytes of the pieces around a place inside a line
/// longer than `LONG_LINE`, and the offset the preview is built around.
pub(super) type WantedPlace = (Wanted, usize, usize, Option<std::ops::Range<usize>>, usize);

impl View {
    /// Scrolls to `y`, clamped to the page. A scroll that moved is
    /// marked for `App` (`moved`).
    pub(super) fn scroll_to(&mut self, page: &Page, y: DocY) {
        let clamped = scroll::clamp(y, page.limit(), page.view_h);
        if clamped != self.scroll_y {
            self.scroll_y = clamped;
            self.moved = true;
        }
    }

    /// The wheel, a page key, a pan: the view moves by `delta` from
    /// where it is, and stays where the hand leaves it.
    pub(super) fn scroll_by(&mut self, page: &Page, delta: f32) {
        // A step the clamp leaves in place, the wheel turned up at the
        // top, is still the reader's hand: the scroll alone would not
        // say so to what waits.
        if delta != 0.0 {
            self.drop_waits();
        }
        self.scroll_to(page, self.scroll_y + DocY::from(delta));
    }

    /// A movement to a height of the page that the layout holds: a
    /// step of the search, a link to a heading, the scrollbar of a
    /// page that is not measured.
    pub(super) fn jump_to(&mut self, page: &Page, y: DocY) {
        self.drop_waits();
        self.scroll_to(page, y);
    }

    /// The Top command: the start of the page.
    pub(super) fn go_top(&mut self, page: &Page) {
        self.jump_to(page, 0.0);
    }

    /// The Bottom command: the end of the page.
    pub(super) fn go_bottom(&mut self, page: &Page) {
        self.drop_waits();
        self.scroll_to(page, page.height());
        // The placed height is all Oryx knows, so on a document
        // still streaming this lands short of the file's end;
        // the intent is held and the completing pass spends it.
        self.bottom_hold.take(self.scroll_y, !page.pending());
    }

    /// Whether a landing waits for the layout: it says where the view
    /// goes.
    fn landing_waits(&self) -> bool {
        self.pending_row.is_some() || self.pending_offset.is_some() || self.pending_anchor.is_some()
    }

    /// Whether a kept view or a landing waits for the layout.
    pub(super) fn waits(&self) -> bool {
        self.kept_view.is_some() || self.landing_waits()
    }

    /// Puts the row holding the place's offset at its height in the
    /// editor: at the top the way an outline jump lands, in the middle
    /// for a jump to a line, or where a crossing found the line on the
    /// page, never the way a typed caret is kept in view. A placed row
    /// answers exactly; past the placed height the block table answers
    /// by line index, which is what a source view is indexed by, and
    /// inside a very long line the row is read in its piece
    /// (`Page::row_landing`).
    pub(super) fn seat_editor_on(&mut self, page: &mut Page, place: Place) {
        // A row the block table knows may still lie below the height the
        // pass has placed; scrolling now would stop short, so the target
        // is held until the document is tall enough to show it.
        let (height, vh) = (page.limit(), page.view_h);
        let target = page.row_landing_under(place.offset, place.below, self.click_depth(place));
        match target {
            Some(y) if scroll::reached(y, height, vh) || !page.pending() => {
                self.pending_row = None;
                self.scroll_to(page, y);
            }
            _ => {
                self.pending_row = Some(place);
                // In the editor, while the file is measured, the
                // preview shows the place over the view, which stays
                // where it is (`wanted`). The request that seats the
                // row dropped what waited before it, a jump to the end
                // among it.
                debug_assert!(!self.end_waits(), "a seat beside a held end");
                self.row_parked = None;
                if page.editing && page.measured() {
                    self.row_parked = Some(self.scroll_y);
                }
            }
        }
    }

    /// Releases the seat of the editor that waits for the measure of
    /// the file, once the view is no longer where the seat found it:
    /// the wheel, the scrollbar or a key has moved it since. The
    /// caret's view is no longer owed either, or the next frame would
    /// seat its line again.
    pub(super) fn release_parked_row(&mut self) {
        let Some(parked) = self.row_parked else {
            return;
        };
        if self.pending_row.is_some() && self.scroll_y != parked {
            self.drop_parked_row();
        }
        if self.pending_row.is_none() {
            self.row_parked = None;
        }
    }

    /// Drops a seat of the editor that waits for the measure of the
    /// file, with the caret's owed view and the mark of a click, which
    /// is the seat's. Nothing for any other seat.
    pub(super) fn drop_parked_row(&mut self) {
        if self.row_parked.take().is_some() && self.pending_row.take().is_some() {
            self.caret_snap = false;
            self.caret_seat = None;
            self.click_mark = None;
        }
    }

    /// The depth a seat lands by: that of the mark a click left, when
    /// the seat is the click's. Zero for any other seat.
    fn click_depth(&self, place: Place) -> DocY {
        self.click_mark
            .filter(|mark| mark.place == place)
            .map_or(0.0, |mark| mark.depth)
    }

    /// Shows again a seat of the editor that still waits after a new
    /// pass started, at an edit or a zoom step: the new pass clamped
    /// the view, so the seat is counted from where the view is now.
    /// Asked by the frame once the scroll is clamped.
    pub(super) fn show_waiting_row(&mut self, page: &Page) {
        if self.pending_row.is_some()
            && self.row_parked.is_none()
            && page.editing
            && page.measured()
        {
            self.row_parked = Some(self.scroll_y);
        }
        // The last rule of a frame: the mark of a wait stands only
        // beside the landing it waits for.
        debug_assert!(
            self.row_parked.is_none() || self.pending_row.is_some(),
            "a parked row with no row that waits"
        );
        debug_assert!(
            self.thumb_landing.is_none() || self.pending_offset.is_some(),
            "a landing of the thumb with no offset that waits"
        );
        debug_assert!(
            self.click_mark
                .is_none_or(|mark| self.pending_row == Some(mark.place)),
            "the mark {:?} of a click beside the seat {:?}",
            self.click_mark,
            self.pending_row
        );
        debug_assert!(
            !matches!(self.kept_view, Some(Kept::Caret(_))) || page.caret.is_some(),
            "a caret's height waits with no caret to land it"
        );
        debug_assert!(
            self.waiting() <= 1,
            "more than one request waits: kept {:?}, row {:?}, offset {:?}, anchor {:?}",
            self.kept_view,
            self.pending_row,
            self.pending_offset,
            self.pending_anchor
        );
    }

    /// Brings the view to the caret after it moved. A row the layout
    /// holds answers exactly. A caret on a line the layout does not
    /// hold has no row to read, the case of Ctrl+End in a long file:
    /// its line is seated like a jump, and the frame that lays its rows
    /// out finishes on the caret's own row (`caret_snap`). A snap that
    /// an edit still owes the frame stays owed (`snap_still_owed`).
    /// While a caret's row kept at its height waits (`Kept::Caret`),
    /// that landing is the caret's: the view stays owed until it has
    /// landed.
    ///
    /// In typewriter mode a key puts the caret's row at the middle of
    /// the view, and seats a far line there (`Page::centers`). A caret
    /// that takes the end of a selection made with the mouse
    /// (`By::Mouse`) keeps the smallest move: the mouse moves no view.
    pub(super) fn show_caret(&mut self, page: &mut Page, by: By) {
        let view_h = page.view_h;
        let centers = page.centers() && by == By::Key;
        // The caret moved on, so a seat still owed to the place it left
        // would move the view after this one.
        let owed = self.caret_snap;
        // So would a seat made for another place than the caret's, the
        // line of a jump the caret has left since.
        let left = match (self.pending_row, page.caret) {
            (Some(place), Some(caret)) => place.offset != caret.offset,
            _ => false,
        };
        if owed || left {
            self.pending_row = None;
        }
        self.caret_seat = None;
        self.leave_edit_view();
        self.caret_takes_over();
        let (Some(caret), Some(lay)) = (page.caret, page.lay) else {
            return;
        };
        let found = caret.geometry(lay, page.doc, page.fonts);
        let settled = match caret_row(found, lay.height, page.pending()) {
            // The kept caret brings the caret's row back at its
            // height, and that is the caret's landing: no view is
            // taken and no seat is made ahead of it, whether the
            // layout holds the row or the table guesses it. The view
            // stays owed, and the frame pays it once the kept row has
            // landed (`settle_caret`).
            CaretRow::Placed(_) | CaretRow::Guess if self.keeps_caret_row() => false,
            CaretRow::Placed(b) => {
                let target = if centers {
                    caret::centered(view_h, b)
                } else {
                    caret::snap(self.scroll_y, view_h, b)
                };
                if target != self.scroll_y {
                    self.scroll_to(page, target);
                }
                !centers || middle_reached(page, target)
            }
            // The seat of the caret's line is the request that waits:
            // a row kept at its height was the place the caret left.
            CaretRow::Guess | CaretRow::Unknown => {
                self.kept_view = None;
                self.seat_caret_line(page, centers)
            }
        };
        self.caret_snap = snap_still_owed(owed, settled);
    }

    /// Seats the line of a caret whose row the layout does not hold. The
    /// block table answers for the line, as for a jump, and the line
    /// comes to the edge of the view it was beyond. A line that stands
    /// in the view stays where it is. True when nothing is left to wait
    /// for: the line stands in the view and no pass runs, or the layout
    /// has no answer and no pass that could bring one. While the pass
    /// runs, the row of the caret is still owed, and `caret_seat` keeps
    /// the view that the seat left. With `centers`, typewriter mode's
    /// rule, a line beyond the view comes to the middle, not to an
    /// edge.
    fn seat_caret_line(&mut self, page: &mut Page, centers: bool) -> bool {
        let view_h = page.view_h;
        let Some(caret) = page.caret else {
            return true;
        };
        let row_h = page.row_h();
        let pending = page.pending();
        match page.editor_row_y(caret.offset) {
            Some(y) if caret_line_in_view(y, row_h, self.scroll_y, view_h) => {
                if pending {
                    self.caret_seat = Some(CaretSeat {
                        offset: caret.offset,
                        scroll: self.scroll_y,
                    });
                }
                !pending
            }
            Some(y) => {
                // While the pass runs, the table is short of the lines
                // it has not placed: the seat waits for them in
                // `pending_row`, as a jump does. A seat that was spent
                // is kept, so that no frame makes it again.
                let below = if centers {
                    caret::middle(view_h, row_h)
                } else {
                    caret_line_edge(y, row_h, self.scroll_y, view_h)
                };
                self.seat_editor_on(
                    page,
                    Place {
                        offset: caret.offset,
                        below,
                        line: false,
                    },
                );
                self.caret_seat = self.pending_row.is_none().then_some(CaretSeat {
                    offset: caret.offset,
                    scroll: self.scroll_y,
                });
                false
            }
            None => !pending,
        }
    }

    /// The frame's part of bringing the view to the caret (`caret_snap`):
    /// the exact row once the layout holds it, and until then the seat
    /// of its line, made once (`caret_due`). A kept view that shows
    /// the caret comes back first (`Kept::brings_row`). True once the
    /// view is settled, the reader moved it, or nothing more can come. In
    /// typewriter mode the row comes to the middle of the view, unless
    /// the search bar is open: the keys are then the bar's, the edit
    /// is a replace, and the search has shown the next match. The
    /// smallest move keeps that match in the view when both fit.
    pub(super) fn settle_caret(&mut self, page: &mut Page) -> bool {
        let view_h = page.view_h;
        let centers = page.centers() && !page.searching;
        let (Some(caret), Some(lay)) = (page.caret, page.lay) else {
            return page.caret.is_none();
        };
        // `land` ran earlier in the frame, and a settled layout leaves
        // it no kept view. One that shows the caret, left here, would
        // hold the snap back with no pass to bring it.
        debug_assert!(
            page.pending() || !self.keeps_caret_row(),
            "a kept view that shows the caret outlived its pass"
        );
        let found = caret.geometry(lay, page.doc, page.fonts);
        let height = lay.height;
        let found = match caret_row(found, height, page.pending()) {
            CaretRow::Placed(b) => match self.kept_view.and_then(|kept| kept.brings_row(b, view_h))
            {
                // The kept view shows the caret's row, at its kept
                // height or in the view of the edit: it comes back
                // first, and the snap finds the row in it. Paid before
                // a kept caret has landed, the snap is spent on a view
                // the landing replaces: in typewriter mode the row
                // would rest at its kept height, off the middle.
                Some(true) => return false,
                // The caret ended elsewhere than the edit, as after
                // Replace All: the kept view would take the view from
                // it once the snap has shown it.
                Some(false) => {
                    self.kept_view = None;
                    Some(b)
                }
                None => Some(b),
            },
            // The kept view brings the caret back where it stood, and
            // that is the caret's landing: no seat is made beside it,
            // or the seat would land the caret's line at an edge of
            // the view. The snap stays owed, and finds the caret in
            // view once the kept view is back.
            CaretRow::Guess | CaretRow::Unknown if self.keeps_caret_row() => return false,
            // A guess is not snapped to: the caret's line is seated as
            // a far caret's is, and lands when the pass reaches it.
            CaretRow::Guess | CaretRow::Unknown => None,
        };
        let due = caret_due(
            found.is_some(),
            self.caret_seat,
            caret.offset,
            self.scroll_y,
            page.pending(),
        );
        match (due, found) {
            (CaretDue::Snap, Some(b)) => {
                let target = if centers {
                    caret::centered(view_h, b)
                } else {
                    caret::snap(self.scroll_y, view_h, b)
                };
                self.scroll_y = scroll::clamp(target, page.limit(), view_h);
                self.caret_seat = None;
                !centers || middle_reached(page, target)
            }
            (CaretDue::Seat, _) => self.seat_caret_line(page, centers),
            (CaretDue::Wait, _) => false,
            _ => {
                self.caret_seat = None;
                true
            }
        }
    }

    /// The caret was seated after an edit or an undo step: the next
    /// placed frame snaps the view to it.
    pub(super) fn owe_caret(&mut self) {
        self.caret_snap = true;
        self.caret_seat = None;
        self.caret_takes_over();
    }

    /// The view goes to the caret, after an edit or a caret key: what
    /// waits for another place is dropped. That is the place of a drop
    /// of the thumb, a link's, a jump to the end, and a view kept by
    /// its top or its distance, which is the view the caret leaves: in
    /// a big file it would take the view back seconds later. The
    /// caret's own view stays: its row kept at its height, the view of
    /// an edit, the seat of its line.
    fn caret_takes_over(&mut self) {
        self.pending_anchor = None;
        self.pending_offset = None;
        self.thumb_landing = None;
        self.landing_settle = None;
        self.click_mark = None;
        self.bottom_hold.clear();
        self.steps_held = 0;
        self.kept_view = self.kept_view.filter(|kept| kept.shows_caret());
    }

    /// The editor is left with no page to return to: Escape or
    /// `Ctrl+E` in a code or text file, and another file or a reload
    /// from any editor. `page` is the page once the caret is gone, and
    /// `left_at` the offset the caret had. The view owed to the caret
    /// ends with the caret: left set, the seat would make a reload
    /// while reading ask for the caret, with the view at the top of
    /// the file. A row that waits for a place of the file stays, and
    /// lands while reading.
    ///
    /// A caret's row kept at its height (`Kept::Caret`) lands by the
    /// caret, and none is left to land it: the row the caret was on
    /// is seated at that height, a row that waits like another, and
    /// the view ends where it ends with the editor open. A caret's
    /// height beside a distance has its rule where the place is used
    /// (`caret_place_needs_caret`).
    pub(super) fn caret_left(&mut self, page: &mut Page, left_at: Option<usize>) {
        debug_assert!(page.editor_caret().is_none(), "the caret is gone");
        self.caret_snap = false;
        self.caret_seat = None;
        if let (Some(Kept::Caret(below)), Some(offset)) = (self.kept_view, left_at) {
            self.kept_view = None;
            let below = kept_caret_height(below, page.view_h, page.row_h());
            self.seat_editor_on(
                page,
                Place {
                    offset,
                    below,
                    line: false,
                },
            );
        }
    }

    /// A click placed the caret, and the view stays where the click
    /// found it.
    pub(super) fn caret_clicked(&mut self) {
        self.drop_waits();
    }

    /// A click placed the caret on the picture of the wait, on the row
    /// `mark` names (`click_on_picture`). What waited is dropped, as
    /// for any click, and the editor is seated on the caret's row at
    /// the height the picture shows it, as a go to line seats it: the
    /// picture stays, the view lands there when the measure reaches
    /// the row, and what reads a seat that waits reads this one, the
    /// history, the leave of the editor and the search bar among them.
    ///
    /// This seat alone lands by the depth of its row in its line
    /// (`ClickMark`), at once here or later in `land`: the mark stays
    /// while the seat waits.
    pub(super) fn caret_clicked_on_picture(&mut self, page: &mut Page, mark: ClickMark) {
        debug_assert!(
            page.caret
                .is_some_and(|caret| caret.offset == mark.place.offset),
            "the seat of a click is the caret's"
        );
        self.drop_waits();
        self.seat_on_picture(page, mark);
    }

    /// The editor was opened on the picture of the wait, its caret on
    /// the row `mark` names (`open_on_picture`): the seat of a click
    /// there. What waited is dropped by the caller, which keeps the
    /// steps of the history.
    pub(super) fn opened_on_picture(&mut self, page: &mut Page, mark: ClickMark) {
        debug_assert!(
            page.caret
                .is_some_and(|caret| caret.offset == mark.place.offset),
            "the seat of the editor opened on a picture is the caret's"
        );
        self.seat_on_picture(page, mark);
    }

    fn seat_on_picture(&mut self, page: &mut Page, mark: ClickMark) {
        self.click_mark = Some(mark);
        self.seat_editor_on(page, mark.place);
        if self.pending_row.is_none() {
            self.click_mark = None;
        }
    }

    /// Releases the landing a drop of the thumb left waiting, once the
    /// view is no longer where the drop left it: a wheel step, a key,
    /// a jump of the search or a caret's seat has moved it since.
    pub(super) fn release_thumb_landing(&mut self) {
        let Some(parked) = self.thumb_landing else {
            return;
        };
        if self.pending_offset.is_some() && self.scroll_y != parked {
            self.pending_offset = None;
        }
        if self.pending_offset.is_none() {
            self.thumb_landing = None;
        }
    }

    /// The thumb of the scrollbar names `offset` in a file that is
    /// still measured: the view lands there when the measure reaches
    /// it.
    pub(super) fn thumb_names(&mut self, offset: usize) {
        self.land_at(Place::top(offset));
    }

    /// The view lands on `place` of the source once the layout reaches
    /// it: a link, an entry of the outline, a step of the history
    /// while reading, the thumb of the scrollbar.
    pub(super) fn land_at(&mut self, place: Place) {
        self.drop_waits();
        self.pending_offset = Some(place);
    }

    /// The view lands on the heading `anchor` names once the layout
    /// places it.
    pub(super) fn land_at_anchor(&mut self, anchor: String) {
        self.drop_waits();
        self.pending_anchor = Some(anchor);
    }

    /// The place the thumb named still waits after `land`: the page
    /// goes to the end of the measured part, which the layout does not
    /// hold, so that the preview stands on an empty page.
    pub(super) fn thumb_waits(&mut self, page: &Page) {
        if self.pending_offset.is_some() {
            self.scroll_to(page, page.height());
            self.thumb_landing = Some(self.scroll_y);
        }
    }

    /// Drops what waits for the layout: a landing, a kept view, a
    /// jump to the end, the view owed to the caret. One request waits,
    /// the last one. A movement of the reader drops what waited before
    /// it, then asks for its own place: an older request would move the
    /// view after it, seconds later in a big file.
    pub(super) fn drop_waits(&mut self) {
        self.kept_view = None;
        self.reload_stood = None;
        self.pending_anchor = None;
        self.pending_offset = None;
        self.thumb_landing = None;
        self.pending_row = None;
        self.row_parked = None;
        self.landing_settle = None;
        self.click_mark = None;
        self.bottom_hold.clear();
        self.caret_snap = false;
        self.caret_seat = None;
        self.steps_held = 0;
    }

    /// As `drop_waits`, for a request that is neither a movement nor a
    /// letter: the editor opened or left. The steps of the history
    /// that wait are places of the file, the same in both, and are
    /// still asked for.
    pub(super) fn drop_waits_keep_steps(&mut self) {
        let steps = self.steps_held;
        self.drop_waits();
        self.steps_held = steps;
    }

    /// A page of the help takes the document's place, at its top.
    /// What waited is a place of the document set aside: a seat left
    /// here would land on the help page, at its end for an offset past
    /// its text.
    pub(super) fn other_document(&mut self) {
        self.scroll_y = 0.0;
        self.drop_waits();
    }

    /// What a reload keeps of the view, read in the text and the
    /// layout on screen before the file is opened again.
    pub(super) fn before_reload(&self, page: &Page) -> Reload {
        let source = &page.doc.source;
        if let Some(place) = self.pending_row {
            Reload::Row(LinePlace::of(source, place), self.caret_snap)
        } else if let Some(place) = self.pending_offset {
            Reload::Offset(LinePlace::of(source, place))
        } else if self.end_waits() {
            Reload::End
        } else if let Some(kept) = self.kept_view {
            Reload::Kept(kept, self.scroll_y, self.caret_snap)
        } else if self.caret_snap || self.caret_seat.is_some() {
            Reload::Caret
        } else {
            let top = || {
                page.lay
                    .and_then(|lay| scroll::TopPlace::of(lay, page.doc, self.scroll_y))
            };
            let stood = self
                .place_shown(page, page.row_h())
                .and_then(|kept| Stood::of(kept, top));
            Reload::Scroll(self.scroll_y, stood)
        }
    }

    /// Gives the view back after a reload opened the file again. The
    /// file opened again asked for a place of its own, the caret's line
    /// in the editor, as a file the reader comes back to does. A reload
    /// is not a return: that request is dropped, and the one that
    /// waited before the reload is asked again in the text read from
    /// disk.
    pub(super) fn after_reload(&mut self, page: &mut Page, reload: Reload) {
        self.drop_waits_keep_steps();
        match reload {
            // The reload keeps its exact scroll; the place the file
            // remembers would land it on the block's top. The place
            // read beside the scroll waits for the pass to start. A
            // caret's height is a place only while the editor has its
            // caret: a file that comes back read has none to land,
            // and its place is the top of the view.
            Reload::Scroll(scroll, stood) => {
                self.scroll_y = scroll;
                let caret = page.editor_caret();
                self.reload_stood = stood
                    .and_then(|stood| match caret {
                        Some(_) => Some(stood),
                        None => stood.read(),
                    })
                    .map(|stood| (scroll, caret, stood));
            }
            Reload::Kept(kept, scroll, snap) => {
                self.scroll_y = scroll;
                self.kept_view = Some(kept);
                self.caret_snap = snap;
            }
            Reload::Row(line, snap) => {
                let place = line.place(&page.doc.source);
                self.seat_editor_on(page, place);
                self.caret_snap = snap;
            }
            Reload::Offset(line) => self.pending_offset = Some(line.place(&page.doc.source)),
            Reload::End => self.hold_end(),
            Reload::Caret => self.caret_snap = true,
        }
    }

    /// A step of the history asked while the layout still owes
    /// places: it waits for the end of the measure. The place the step
    /// leaves is read from the layout, and so is the place it lands
    /// on: both are exact only in a layout that is whole. What waits
    /// already stays and lands first, and steps add up. A movement or
    /// a letter made meanwhile is the last request, and drops them
    /// (`drop_waits`, `caret_takes_over`).
    pub(super) fn hold_step(&mut self, forward: bool) {
        self.steps_held += if forward { 1 } else { -1 };
    }

    /// The steps of the history to make now, positive forward: the
    /// ones that waited, once the layout owes nothing more. None
    /// while it does.
    pub(super) fn take_steps(&mut self, page: &Page) -> Option<i32> {
        if self.steps_held == 0 || !page.whole() {
            return None;
        }
        Some(std::mem::take(&mut self.steps_held))
    }

    /// Whether a jump to the end waits for the measure to end.
    pub(super) fn end_waits(&self) -> bool {
        self.bottom_hold.held_at(self.scroll_y)
    }

    /// Holds the end again from where the view is, after something
    /// that is not a movement of the reader changed the scroll or
    /// dropped what waited (`end_waits`, read before it): a zoom step,
    /// the clamp of a new pass, the editor opened on a selection.
    pub(super) fn hold_end(&mut self) {
        self.bottom_hold.take(self.scroll_y, false);
    }

    /// The offset in the text of the place a request that waits for the
    /// layout names: a landing's, the top of a kept view, the caret a
    /// kept view holds in the editor, the place beside a distance, a
    /// reload's or the view of an edit (`Stood::offset`), and for a
    /// jump to the end the top of the last view, read in `picture`,
    /// the picture of the wait (`end_top`), else taken as the start of
    /// the last lines that fill a view (`tail_start`). None when
    /// nothing waits, and for a distance with no place beside it.
    pub(super) fn waiting_offset(&self, page: &Page, picture: Option<&Preview>) -> Option<usize> {
        if let Some(place) = self.pending_offset.or(self.pending_row) {
            return Some(place.offset);
        }
        if self.end_waits() {
            let view_h = page.view_h;
            let rows = (view_h / page.row_h().max(1.0)) as usize;
            let top = picture.and_then(|picture| end_top(picture, page.doc, view_h));
            return Some(top.unwrap_or_else(|| tail_start(&page.doc.source, rows)));
        }
        let caret = page.editor_caret();
        match self.kept_view? {
            Kept::Top(top) => Some(top.offset),
            Kept::Caret(_) => caret,
            // The view of an edit shows the caret while the editor has
            // it, whatever place is beside it.
            Kept::Edit(_, stood) => caret.or_else(|| stood?.offset(None)),
            Kept::Distance(_, stood) => stood?.offset(caret),
        }
    }

    /// The search bar shows its current match, whose line is `line_h`
    /// tall with its top at `top`: the view goes to it when it is not
    /// in view. A diagram higher than the view is shown from its top.
    /// `asked` says the reader asked for it, by a query typed
    /// or a step of the search. It is then their last request, and what
    /// waited before it is dropped. While a request or a step of the
    /// history still waits, a match the measure has not reached cannot
    /// show, since the scroll would stop at the end of the measured
    /// part: nothing moves, what waits stays, and the answer is false.
    pub(super) fn show_match(&mut self, page: &Page, top: DocY, line_h: f32, asked: bool) -> bool {
        let view_h = page.view_h;
        let line_h = line_h.min(view_h);
        let target = top - DocY::from((view_h - line_h) / 2.0);
        let waits = self.waiting() > 0 || self.steps_held != 0;
        if asked && waits && !scroll::reached(target, page.limit(), view_h) {
            return false;
        }
        if top < self.scroll_y || top + DocY::from(line_h) > self.scroll_y + DocY::from(view_h) {
            self.scroll_to(page, target);
        }
        if asked {
            self.drop_waits();
        }
        true
    }

    /// How many requests wait for the layout. The caret's owed view is
    /// not counted: it follows the request that put the caret there.
    fn waiting(&self) -> usize {
        [
            self.kept_view.is_some(),
            self.pending_row.is_some(),
            self.pending_offset.is_some(),
            self.pending_anchor.is_some(),
            self.bottom_hold.held_at(self.scroll_y),
        ]
        .into_iter()
        .filter(|waits| *waits)
        .count()
    }

    /// Where the reader stands, as the history files it: the offset,
    /// the height of its line under the top of the view, whether it is
    /// a caret's, and whether the caret's row is away from the view.
    /// The caret while editing, else what shows at the top of the
    /// view. A landing that still waits for the layout answers before
    /// the screen, which has not moved yet (`waiting_place`).
    pub(super) fn standing(&self, page: &mut Page) -> Option<(usize, DocY, bool, bool)> {
        let editing = page.editing && page.caret.is_some();
        let caret = page.caret.filter(|_| editing).map(|caret| caret.offset);
        let waiting = waiting_place(self.pending_row, self.pending_offset, caret);
        let stands = match (caret, waiting) {
            (Some(caret), Some(place)) => {
                let (below, away) = waiting_height(place, page.row_h(), page.view_h);
                (caret, below, true, away)
            }
            (None, Some(place)) => (place.offset, place.below, place.line, false),
            (Some(caret), None) => {
                let row = page.row_y_in_piece(caret);
                let (below, away) = row.map_or((0.0, false), |y| {
                    filed_height(y, page.row_h(), self.scroll_y, page.view_h)
                });
                (caret, below, true, away)
            }
            (None, None) => {
                let lay = page.lay?;
                let offset = scroll::top_offset(lay, page.doc, self.scroll_y);
                let below =
                    scroll::offset_top(lay, page.doc, offset).map_or(0.0, |y| y - self.scroll_y);
                (offset, below, false, false)
            }
        };
        Some(stands)
    }

    /// A caret's height beside a distance (`Stood::Caret`), a reload's
    /// or the view of an edit, is a place only while the editor has
    /// its caret. The editor left while the distance waits leaves no
    /// row to land that height: kept as `Kept::Caret`, it would wait
    /// for the end of the pass and leave the view where the pass
    /// began. The place is then the top of the view, read with the
    /// caret's height (`Stood::read`): a step keeps it as it does
    /// while reading. This runs before each use of the place:
    /// `keep_view_with`, and through it `zoom_step`, which calls it
    /// before `Kept::zoomed`.
    fn caret_place_needs_caret(&mut self, page: &Page) {
        if page.editor_caret().is_some() {
            return;
        }
        self.kept_view = self.kept_view.map(|kept| match kept {
            Kept::Distance(y, Some(stood @ Stood::Caret(..))) => Kept::Distance(y, stood.read()),
            Kept::Edit(y, Some(stood @ Stood::Caret(..))) => Kept::Edit(y, stood.read()),
            other => other,
        });
    }

    /// The place the view shows in the layout of the page, as a new
    /// layout of the same text keeps it (`Kept::of`), for a layout made
    /// with rows of `row_h`. None with no layout, and at the top of the
    /// file.
    fn place_shown(&self, page: &Page, row_h: f32) -> Option<Kept> {
        let lay = page.lay?;
        let caret_row = match (page.editing, page.caret) {
            (true, Some(caret)) => page.editor_row_y(caret.offset),
            _ => None,
        };
        Kept::of(caret_row, row_h, self.scroll_y, page.view_h, || {
            scroll::TopPlace::of(lay, page.doc, self.scroll_y)
        })
    }

    /// Keeps the place of the view across a new layout of the same
    /// text, for a layout made with rows of `row_h`. Nothing is taken
    /// while a landing waits, which says where the view goes, or while
    /// an earlier kept view waits, which is still the place of the
    /// reader. A distance that waits beside a place, the one a reload
    /// read or the one of the view of an edit, becomes that place: the
    /// new layout has other rows than the ones the distance is counted
    /// in.
    ///
    /// With no layout in the page the distance stays. That is the pass
    /// of a file opened again, or the pass an edit starts, whose rows
    /// are those of the distance: a second reload leaves the distance
    /// as it is.
    ///
    /// The seat of the caret's line ends here (`CaretSeat`): its scroll
    /// is counted in the rows of the layout that goes. The view is
    /// still owed to the caret, as after an edit, and the frame seats
    /// the line again in the new rows once the kept view is back.
    /// Left set, the seat would read the scroll of the new layout as
    /// the reader's hand, and what is owed would be dropped. A seat
    /// the view has already left stays, and drops it as before.
    pub(super) fn keep_view_with(&mut self, page: &Page, row_h: f32) {
        self.caret_place_needs_caret(page);
        if self.landing_waits() || self.end_waits() || page.lay.is_none() {
            return;
        }
        let kept = match self.kept_view {
            Some(Kept::Distance(_, Some(stood)) | Kept::Edit(_, Some(stood))) => Some(stood.kept()),
            Some(_) => return,
            None => self.place_shown(page, row_h),
        };
        self.kept_view = kept.and_then(|kept| kept.under_snap(self.snap_owed(page)));
        if self
            .caret_seat
            .is_some_and(|seat| seat.scroll == self.scroll_y)
        {
            self.caret_seat = None;
        }
    }

    /// As `keep_view_with`, with the rows of the page as it is.
    pub(super) fn keep_view(&mut self, page: &Page) {
        self.keep_view_with(page, page.row_h());
    }

    /// What the view keeps across a new look of the front matter, and
    /// whether the page changes with the look. A document with no
    /// front matter looks the same under each look: nothing is kept,
    /// the answer is false, and its layout stays. On a page with one,
    /// the panel that opens the page gets taller or shorter, or leaves
    /// the page. A view whose top is in that panel, in the space under
    /// it or above the first block of the page goes to the top of the
    /// page, where the panel is or comes back. Any other view keeps
    /// the block at its top.
    pub(super) fn keep_across_front_matter(&mut self, page: &Page) -> bool {
        if !page.has_front_matter() {
            return false;
        }
        let Some(lay) = page.lay else {
            return true;
        };
        let opens_with_panel = page.doc.blocks.first().is_some_and(
            |block| matches!(&block.kind, BlockKind::Frontmatter(matter) if matter.hides()),
        );
        // `block_at` answers a block down to the top of the next one:
        // the space under the panel is the panel's.
        let at_head = match lay.block_at(self.scroll_y) {
            Some(block) => block == 0 && opens_with_panel,
            None => true,
        };
        if at_head {
            self.scroll_to(page, 0.0);
        } else {
            self.keep_view(page);
        }
        true
    }

    /// Whether an edit still owes the view to its caret (`caret_snap`).
    pub(super) fn snap_owed(&self, page: &Page) -> bool {
        self.caret_snap && page.editing
    }

    /// Whether the view a new pass keeps shows the caret
    /// (`Kept::shows_caret`): `land` brings it back, and
    /// that is the caret's landing.
    fn keeps_caret_row(&self) -> bool {
        self.kept_view.is_some_and(Kept::shows_caret)
    }

    /// Drops the view an edit kept (`Kept::Edit`) once the caret has
    /// moved by a key or a click: that view showed the caret where the
    /// edit was, and the caret has left it.
    pub(super) fn leave_edit_view(&mut self) {
        if matches!(self.kept_view, Some(Kept::Edit(..))) {
            self.kept_view = None;
        }
    }

    /// What an edit at `offset` keeps of the view if it has to drop
    /// the layout, read while the layout and the text still agree
    /// (`Kept::of_edit`). None while a kept place or a landing waits:
    /// the scroll is then not the view the reader sees.
    ///
    /// Beside the scroll, the place the view shows, for a new layout
    /// that comes while the scroll waits: the height of the caret's
    /// row after the edit, held inside the view, and the top of the
    /// view. The caret ends at `caret`, an offset of the text after
    /// the edit: on the row of `offset`, a row lower for each line
    /// break that `inserted`, the text the edit puts there, has before
    /// the caret. A line break the edit puts after the caret moves no
    /// row of the caret's: a line moved up, lines an undo brings back
    /// under the caret. A caret the edit leaves outside its own text
    /// is taken at the nearest end of it.
    pub(super) fn edit_view(
        &self,
        page: &Page,
        offset: usize,
        inserted: &str,
        caret: usize,
    ) -> Option<Kept> {
        let waits = self.kept_view.is_some() || self.landing_waits();
        if waits || !page.editing {
            return None;
        }
        let (row_h, view_h) = (page.row_h(), page.view_h);
        let place = |below: DocY| {
            let before = caret.saturating_sub(offset).min(inserted.len());
            let breaks = inserted.as_bytes()[..before]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count();
            let below = below + DocY::from(row_h) * breaks as DocY;
            let top = page
                .lay
                .and_then(|lay| scroll::TopPlace::of(lay, page.doc, self.scroll_y));
            Stood::Caret(kept_caret_height(below, view_h, row_h), top)
        };
        Kept::of_edit(
            page.editor_row_y(offset),
            row_h,
            self.scroll_y,
            view_h,
            place,
        )
    }

    /// The edit dropped the layout, as in a file still measured: the
    /// new pass brings back the view of an edit made in view
    /// (`edit_view`, read before the edit).
    pub(super) fn keep_edit_view(&mut self, edit_view: Option<Kept>) {
        if self.kept_view.is_none() {
            self.kept_view = edit_view;
        }
    }

    /// Whether a step of the line spacing waits (`App::sync_measures`):
    /// the view is kept as a distance, which is counted in the rows of
    /// the layout that was dropped. The pass under way lands it in
    /// those rows, and the step then keeps a place. No ratio of the
    /// two rows is exact for a distance: the margin above a file of
    /// lines does not follow it, and on a page no height does.
    pub(super) fn step_waits(&self) -> bool {
        matches!(self.kept_view, Some(Kept::Distance(..) | Kept::Edit(..)))
    }

    /// A zoom step, before the layout is dropped. The view keeps its
    /// place: the caret's row in the editor, the top of the view on
    /// the page. A step of the line spacing is the same step, with the
    /// ratio of the two heights of a row (`App::sync_measures`).
    pub(super) fn zoom_step(&mut self, page: &Page, ratio: f32) {
        let end_waits = self.end_waits();
        self.keep_view(page);
        self.kept_view = self.kept_view.map(|kept| kept.zoomed(ratio));
        // What the view shows while the pass runs, until the kept
        // place is reached.
        self.scroll_y *= DocY::from(ratio);
        // A jump to the end that waits is told from a movement of the
        // reader by the scroll it left, which the step has just
        // changed: the end still waits.
        if end_waits {
            self.hold_end();
        }
    }

    /// A new pass is about to start, with the layout of the old one
    /// still in the page when there is one.
    pub(super) fn pass_starts(&mut self, page: &Page) {
        // A new pass clamps the scroll to what it has placed: a place a
        // drop of the thumb waits for stays, as a landing like another.
        self.thumb_landing = None;
        self.row_parked = None;
        // The depth a click read is counted in the rows of the pass
        // that ends here.
        self.click_mark = None;
        // The place a reload read is for the pass that starts here,
        // and for the view and the caret the reload gave back: a
        // movement or a key made since has another place. The editor
        // left since has taken the caret alone: the place is the one
        // of a page that is read (`Stood::read`).
        let caret = page.editor_caret();
        let stood = self
            .reload_stood
            .take()
            .filter(|&(scroll, ..)| scroll == self.scroll_y)
            .and_then(|(_, at, stood)| match (at, caret) {
                _ if at == caret => Some(stood),
                (Some(_), None) => stood.read(),
                _ => None,
            });
        // A new width, of the window or of the sidebar, with the layout
        // of the old one still here: the view keeps its place.
        self.keep_view(page);
        // A jump to the end that waits says where the view goes, as a
        // landing does, and no view is kept beside either.
        let landing_waits = self.landing_waits() || self.end_waits();
        debug_assert!(
            !landing_waits || self.kept_view.is_none(),
            "a kept view beside a landing"
        );
        if self.kept_view.is_none()
            && keeps_scroll(self.scroll_y, landing_waits)
            && !self.snap_owed(page)
        {
            self.kept_view = Some(Kept::Distance(self.scroll_y, stood));
        }
    }

    /// A slice of the pass has run. A jump to the bottom taken while
    /// the document was still being placed is spent here, on the whole
    /// document.
    pub(super) fn pass_sliced(&mut self, page: &Page) {
        if self.bottom_hold.settle(self.scroll_y, !page.pending()) {
            self.scroll_to(page, page.height());
        }
    }

    /// Finishes a line landing on the frame that made it: the slide has
    /// drawn the rows around the landing, so the line's own row now
    /// answers and stands at its height. A row that still does not
    /// answer leaves the landing as it was.
    pub(super) fn settle_landing(&mut self, page: &Page) {
        let Some(place) = self.landing_settle.take() else {
            return;
        };
        let row = page
            .lay
            .and_then(|lay| caret::line_top(lay, page.doc, place.offset));
        if let Some(y) = row {
            self.scroll_to(page, caret::seated(y, place.below));
        }
    }

    /// Applies a scroll position or an anchor asked for before the pass
    /// had placed it: the kept view, the row, the offset, then the
    /// anchor.
    pub(super) fn land(&mut self, page: &mut Page) {
        if !self.waits() {
            return;
        }
        // One request waits: a kept view or one landing, never a kept
        // view that would move the page after a landing.
        debug_assert!(
            self.kept_view.is_none() || !self.landing_waits(),
            "a kept view beside a landing"
        );
        let height = page.limit();
        let vh = page.view_h;
        if let Some(kept) = self.kept_view {
            let target = match kept {
                Kept::Distance(y, _) | Kept::Edit(y, _) => Some(y),
                Kept::Caret(below) => {
                    let below = kept_caret_height(below, vh, page.row_h());
                    page.caret
                        .and_then(|caret| page.row_landing(caret.offset, below))
                }
                Kept::Top(place) => page.lay.and_then(|lay| place.scroll(lay, page.doc)),
            };
            let settled = !page.pending();
            match target {
                // The pass has reached the kept view, or has ended
                // short of it: after a zoom out near the end of the
                // file, a reload of a file that is shorter now, an
                // edit that made the text shorter, or an edit whose
                // view showed the empty space under the end
                // (`Page::tail`), gone since with the editor or the
                // mode. The view then shows the end, as it does in a
                // file measured in one frame, where the clamp of the
                // frame answers.
                Some(y) if settled || scroll::reached(y, height, vh) => {
                    self.kept_view = None;
                    self.scroll_y = scroll::clamp(y, height, vh);
                }
                _ if settled => self.kept_view = None,
                _ => {}
            }
        }
        // A row asked for before the layout reached it: the same
        // pending discipline as the offset target below, resolved
        // against rows rather than blocks, since the editor is indexed
        // by lines and a source view is one block.
        if let Some(place) = self.pending_row {
            let depth = self.click_depth(place);
            let target = page.row_landing_under(place.offset, place.below, depth);
            match target {
                Some(y) if scroll::reached(y, height, vh) || !page.pending() => {
                    self.pending_row = None;
                    self.click_mark = None;
                    self.scroll_to(page, y);
                }
                None if page.lay.is_some() && !page.pending() => {
                    self.pending_row = None;
                    self.click_mark = None;
                }
                _ => {}
            }
        }
        if let Some(place) = self.pending_offset {
            let Place { offset, below, .. } = place;
            // Held while the offset lies past the delivered source; the
            // worker's delivery brings the rest.
            let covered = offset < page.doc.source.len() || !page.parse_pending;
            if covered {
                let placed = if place.line {
                    page.line_landing(offset, below)
                } else {
                    page.lay.and_then(|lay| {
                        scroll::offset_top(lay, page.doc, offset).map(|y| caret::seated(y, below))
                    })
                };
                match placed {
                    Some(y) if scroll::reached(y, height, vh) || !page.pending() => {
                        self.pending_offset = None;
                        self.landing_settle = Some(place).filter(|place| place.line);
                        self.scroll_to(page, y);
                    }
                    // With no layout nothing says the place has none:
                    // a go to line that opened a folded section dropped
                    // it, and the frame is about to lay the page out.
                    None if page.lay.is_some() && !page.pending() && !page.parse_pending => {
                        self.pending_offset = None;
                    }
                    _ => {}
                }
            }
        }
        let Some(name) = self.pending_anchor.clone() else {
            return;
        };
        match page.lay.and_then(|l| l.anchor_y(&name)) {
            Some(y) if scroll::reached(y, height, vh) || !page.pending() => {
                self.pending_anchor = None;
                self.scroll_to(page, y);
            }
            // The pass ended without ever placing that heading.
            None if !page.pending() => self.pending_anchor = None,
            _ => {}
        }
    }

    /// Holds the scroll within what the pass has placed, before the
    /// window of the layout slides to it.
    pub(super) fn clamp(&mut self, page: &Page) {
        if let Some(lay) = page.lay {
            // The clamp of a new pass is not the reader's hand: a jump
            // to the end that waits is held from where the clamp
            // leaves the view.
            let end_waits = self.end_waits();
            self.scroll_y = scroll::clamp(self.scroll_y, page.limit(), page.view_h);
            if end_waits {
                self.hold_end();
            }
            debug_assert!(
                self.scroll_y >= 0.0 && self.scroll_y <= lay.height.max(0.0),
                "the scroll {} is out of a page {} tall",
                self.scroll_y,
                lay.height
            );
        }
    }

    /// What a preview would show, in a view `page.view_h` tall: the
    /// place, its row, the file's line count and, for a place inside a
    /// line longer than `LONG_LINE`, the source bytes of the pieces
    /// around it. None when the layout shows the view and no seat of
    /// the editor waits, when no pass runs, and for a document that is
    /// not one block of lines.
    pub(super) fn wanted(&self, page: &Page) -> Option<WantedPlace> {
        let view_h = page.view_h;
        if !page.pass_active() || page.exporting || page.parse_pending {
            return None;
        }
        let doc = page.doc;
        let lines = match doc.blocks.first().map(|block| &block.kind) {
            Some(BlockKind::CodeBlock { lines, .. }) if doc.blocks.len() == 1 => lines,
            _ => return None,
        };
        let total = lines.len();
        if total == 0 || !(doc.code_file || doc.plain_file) {
            return None;
        }
        let lay = page.lay?;
        let pass = page.pass?;
        // A view that reaches past what is placed is the pass's own
        // first frames.
        if lay.height < self.scroll_y + DocY::from(view_h) {
            return None;
        }
        let row_of = |offset: usize| scroll::source_row(doc, 0, offset).min(total - 1);
        // The first and the last line of the view, which the block
        // table answers exactly: the lines above them are measured.
        // `top_offset` reads one pixel under what it is given.
        // In a very long line the place is a piece of the line: the
        // layout holds the pieces around the view, not the line.
        let held = |y: DocY| holds_row(lay, pass, total, y + 1.0);
        let top = row_of(scroll::top_offset(lay, doc, self.scroll_y));
        // A drag of the scrollbar's thumb names its own landing
        // (`thumb_names`): the view follows the hand to it.
        let gesture = page.gesture;
        // A seat of the editor that waits is shown over a view the
        // layout holds too: the keys go to the caret, which is at that
        // place, not in the view. A press of the pointer brings the
        // page back, since a click reads the page.
        // With the search bar open the page shows too, with its
        // matches.
        let seat = !gesture
            && page.editing
            && !page.searching
            && self.pending_row.is_some()
            && self.row_parked.is_some();
        if !seat && held(self.scroll_y)? && held(self.scroll_y + DocY::from(view_h) - 2.0)? {
            return None;
        }
        let landing = if gesture {
            None
        } else if let Some(place) = self.pending_row {
            Some((Wanted::Row(place), row_of(place.offset)))
        } else if let Some(place) = self.pending_offset {
            Some((Wanted::Offset(place), row_of(place.offset)))
        } else if let Some(Kept::Top(place)) = self.kept_view {
            Some((Wanted::Top(place), row_of(place.offset)))
        } else if let (Some(Kept::Caret(below)), Some(caret)) = (self.kept_view, page.caret) {
            Some((Wanted::Caret(caret.offset, below), row_of(caret.offset)))
        } else if self.bottom_hold.held_at(self.scroll_y) {
            Some((Wanted::Bottom, total - 1))
        } else {
            None
        };
        let (wanted, row) = landing.or_else(|| {
            let place = scroll::TopPlace::of(lay, doc, self.scroll_y)?;
            Some((Wanted::Top(place), top))
        })?;
        // The offset the preview is built around.
        let anchor = match &wanted {
            Wanted::Row(place) | Wanted::Offset(place) => place.offset,
            Wanted::Top(place) => place.offset,
            Wanted::Caret(offset, _) => *offset,
            Wanted::Bottom => lines.line_range(total - 1)?.end,
        };
        let (before, after) = paint::preview::pieces_for(view_h, page.row_h(), page.width);
        let piece = scroll::pieces_around(lay, doc, anchor, before, after);
        Some((wanted, row, total, piece, anchor))
    }

    /// What the picture of a page shows (`paint::preview::build_page`):
    /// the place the view keeps across a new layout of a page that is
    /// read (`Kept::Top`), while the pass has not reached it. Until
    /// then the scroll is held inside what the pass has placed, and the
    /// layout shows another place of the page. A file of lines has its
    /// own rule (`wanted`).
    ///
    /// None while the parse or an export runs. None with the search
    /// bar open, where the page shows its matches, and during a
    /// selection or a drag, where the view follows the hand. The mouse
    /// on a dialog does not stop it: a press on the arrow of a row of
    /// the settings is the step itself.
    pub(super) fn wanted_page(&self, page: &Page) -> Option<scroll::TopPlace> {
        let doc = page.doc;
        let read = !page.editing && !(doc.code_file || doc.plain_file || doc.comic_file);
        let hand = page.gesture && !page.on_dialog;
        if !read
            || !page.pass_active()
            || page.parse_pending
            || page.exporting
            || page.searching
            || hand
        {
            return None;
        }
        match self.kept_view? {
            Kept::Top(place) => Some(place),
            _ => None,
        }
    }

    /// Whether the frame shows the picture of a place of a page:
    /// `painted` says the last frame painted one, and the view still
    /// asks for it. The frame is then not the layout's. A press read
    /// in the layout would follow a link, tick a box or start a
    /// selection at the place the layout holds, somewhere else on the
    /// page: a press and the pointer read nothing.
    pub(super) fn page_pictured(&self, page: &Page, painted: bool) -> bool {
        painted && self.wanted_page(page).is_some()
    }

    /// Whether `Ctrl+E`, while reading, puts the caret on the picture
    /// of the wait: `pictured` says the last frame painted it, and the
    /// picture shows the top of a view, the scroll's own on lines the
    /// measure has passed, or the top a step keeps. The layout does
    /// not hold those rows, and `caret::landing` read there answers a
    /// row it does hold, far from the view. A picture of a place that
    /// waits by its name, a landing or the end of the file, is not
    /// read: the editor opens on that place.
    pub(super) fn opens_on_picture(&self, page: &Page, pictured: bool) -> bool {
        pictured && !page.editing && matches!(self.wanted(page), Some((Wanted::Top(_), ..)))
    }

    /// What a press in the text of the editor at height `y` of the view
    /// is read on: what the frame shows there. `pictured` says that the
    /// last frame painted the picture of the wait. When the view asks
    /// for a picture and none could be built or placed, the frame is
    /// the layout's, blank where the layout does not hold the rows. A
    /// reading of the layout there would answer the nearest row it
    /// holds, far from the pointer, so the press is read on nothing.
    pub(super) fn press_reads(&self, page: &Page, pictured: bool, y: f32) -> PressReads {
        if self.wanted(page).is_none() {
            return PressReads::Page;
        }
        if pictured {
            return PressReads::Picture;
        }
        let lines = match page.doc.blocks.first().map(|block| &block.kind) {
            Some(BlockKind::CodeBlock { lines, .. }) => lines.len(),
            _ => return PressReads::Page,
        };
        let blank = match (page.lay, page.pass) {
            (Some(lay), Some(pass)) => {
                holds_row(lay, pass, lines, self.scroll_y + DocY::from(y)) == Some(false)
            }
            _ => false,
        };
        if blank {
            PressReads::Nothing
        } else {
            PressReads::Page
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Instant;

    use oryx::doc::images::MediaCache;
    use oryx::doc::load::FileKind;
    use oryx::doc::model::Document;
    use oryx::edit;
    use oryx::edit::caret::{self, Caret, Motion};
    use oryx::layout::{
        layout_begin, layout_more, layout_step, metrics, window_to, DocY, LayoutDoc, LayoutPass,
        ViewConfig,
    };
    use oryx::paint::preview::{self, Preview};
    use oryx::paint::scroll;
    use oryx::style::fonts::FontStore;
    use oryx::style::theme::Theme;
    use oryx::ui::history::{Entry, History};
    use oryx::ui::search;
    use oryx::ui::selection::{self, Selection};
    use proptest::prelude::*;

    use super::super::waiting_caret;
    use super::{
        click_on_picture, match_after_caret, match_place, open_on_picture, row_y, tail_start,
        waiting_place, wanted_scroll, By, ClickMark, Kept, LinePlace, Page, Place, PressReads,
        Reload, Stood, View, Wanted, WantedPlace,
    };

    /// A text file in the window's place, with no window: the document,
    /// a real layout pass stepped a few lines a frame, the view, and
    /// the parts of `App` an action of the reader goes through before
    /// it reaches a rule of the view. `frame` calls the steps of a
    /// frame in the order of `App::redraw`, and each action is written
    /// as its function of `App` is: when one of them changes there, it
    /// changes here.
    struct Bench {
        text: String,
        doc: Document,
        lay: Option<LayoutDoc>,
        pass: Option<LayoutPass>,
        theme: Theme,
        fonts: FontStore,
        media: MediaCache,
        cfg: ViewConfig,
        /// The width of the window.
        width: f32,
        /// The width the layout was made for.
        laid_width: f32,
        view_h: f32,
        editing: bool,
        caret: Option<Caret>,
        view: View,
        history: History,
        /// How many steps of the pass a frame runs: a step places one
        /// line of the file.
        pace: usize,
        /// A place of the history in a folded section: the step that
        /// goes there opens the section, and the page is laid out
        /// again.
        folded: Option<usize>,
        /// The search bar is open, with the matches of its query and
        /// the current one.
        searching: bool,
        matches: Vec<Selection>,
        current: usize,
        /// The place a replace left the search to go on from: a frame
        /// takes it (`App::sync_search`).
        seek: Option<search::Seek>,
        /// What the picture of the wait showed in the last frame: its
        /// row, the count of rows and the pieces of a very long line.
        /// `App::preview` keeps the picture; the bench builds it when
        /// a test reads it (`picture`).
        shown: Option<(usize, usize, Option<std::ops::Range<usize>>)>,
        /// The place that picture showed.
        wanted: Option<Wanted>,
        /// The place the picture of a page showed in the last frame
        /// (`App::page_frame`), built when a test reads it
        /// (`page_picture`).
        page_wanted: Option<scroll::TopPlace>,
        /// The measures the settings ask for (`App::wanted_measures`):
        /// a frame gives them to the layout (`sync_measures`).
        asked: metrics::Measures,
        /// The setting "Typewriter mode".
        typewriter: bool,
        /// The offset the editor opens on while its line is in view
        /// (`App::edit_marks`): the caret's when the editor was left,
        /// the line of a go to line made while reading, a caret's
        /// place a step of the history showed while reading.
        remembered: Option<usize>,
    }

    /// What a test compares of the view between two frames.
    type Snapshot = (
        DocY,
        Option<Kept>,
        Option<Place>,
        Option<Place>,
        Option<String>,
        (Option<DocY>, Option<DocY>, Option<Place>),
        (bool, bool, bool),
        Option<usize>,
    );

    /// Far down a huge file a small step of the wheel or a pan still
    /// moves the view (Task 418). The layout's height is set to stand for
    /// a file of 6,900,000 lines at code size 17.
    #[test]
    fn a_small_step_far_down_a_huge_file_moves_the_view() {
        let mut b = Bench::new("a\nb\n".to_string(), false, 1000);
        b.settle(10);
        let far: DocY = 44.0 + 6_900_000.0 * 25.5;
        b.lay.as_mut().expect("a layout").height = far + 10_000.0;
        let (view, page) = b.page();
        view.scroll_to(&page, far);
        assert_eq!(view.scroll_y, far);
        view.scroll_by(&page, 1.0);
        assert_eq!(view.scroll_y - far, 1.0);
        for _ in 0..4 {
            view.scroll_by(&page, 0.25);
        }
        assert_eq!(view.scroll_y - far, 2.0);
    }

    impl Bench {
        fn new(text: String, editing: bool, pace: usize) -> Bench {
            let doc = edit::rendered_document(FileKind::Text, &text);
            Bench {
                text,
                doc,
                lay: None,
                pass: None,
                theme: Theme::default_dark(),
                fonts: FontStore::new(),
                media: MediaCache::offline(PathBuf::from(".")),
                cfg: ViewConfig::default(),
                width: 600.0,
                laid_width: 0.0,
                view_h: 200.0,
                editing,
                caret: editing.then(|| Caret::at(0)),
                view: View::default(),
                history: History::default(),
                pace,
                folded: None,
                searching: false,
                matches: Vec::new(),
                current: 0,
                seek: None,
                shown: None,
                wanted: None,
                page_wanted: None,
                asked: ViewConfig::default().measures,
                typewriter: false,
                remembered: None,
            }
        }

        /// `App::page`.
        fn page(&mut self) -> (&mut View, Page<'_>) {
            (
                &mut self.view,
                Page {
                    doc: &self.doc,
                    lay: self.lay.as_ref(),
                    pass: self.pass.as_ref(),
                    theme: &self.theme,
                    fonts: &mut self.fonts,
                    media: &mut self.media,
                    cfg: &self.cfg,
                    width: self.laid_width,
                    view_h: self.view_h,
                    editing: self.editing,
                    caret: self.caret,
                    parse_pending: false,
                    exporting: false,
                    searching: self.searching,
                    gesture: false,
                    on_dialog: false,
                    typewriter: self.typewriter,
                },
            )
        }

        fn pass_active(&self) -> bool {
            self.pass.as_ref().is_some_and(|pass| !pass.is_complete())
        }

        fn row_h(&mut self) -> f32 {
            self.page().1.row_h()
        }

        /// The slide of the layout's window to the view, in `redraw`.
        fn slide(&mut self) {
            if let Some(lay) = self.lay.as_mut() {
                window_to(
                    &self.doc,
                    &self.theme,
                    &mut self.fonts,
                    &mut self.media,
                    &self.cfg,
                    lay,
                    None,
                    self.view.scroll_y,
                    self.view_h,
                    true,
                );
                lay.index_more();
            }
        }

        /// `App::resolve_pending`, with no go to line that waits for a
        /// parse.
        fn resolve_pending(&mut self) {
            self.view.release_thumb_landing();
            self.view.release_parked_row();
            if !self.view.waits() {
                return;
            }
            let (view, mut page) = self.page();
            view.land(&mut page);
        }

        /// `App::make_held_steps`, in one file with no dialog.
        fn make_held_steps(&mut self) {
            let steps = {
                let (view, page) = self.page();
                view.take_steps(&page)
            };
            let count = steps.map_or(0, i32::abs);
            for made in 0..count {
                if !self.page().1.whole() {
                    self.view.steps_held = made - count;
                    break;
                }
                self.back();
            }
        }

        /// One frame, in the order of `App::redraw`: the start of a
        /// pass, a slice, the landings, the clamp and the slide, the
        /// landing's row, the caret, the releases, the picture. Answers
        /// what the picture of the wait would show.
        fn frame(&mut self) -> Option<WantedPlace> {
            // The event loop between two frames, `App::about_to_wait`.
            self.make_held_steps();
            self.sync_measures();
            // `start_pass`.
            if self.lay.is_none() || self.laid_width != self.width {
                let (view, page) = self.page();
                view.pass_starts(&page);
                let (out, pass) = layout_begin(&self.doc, &self.cfg, self.width);
                self.lay = Some(out);
                self.pass = Some(pass);
                self.laid_width = self.width;
            }
            // `slice`: the steps, then the end of `layout_more`, which
            // an expired deadline keeps from placing anything more.
            if self.pass_active() {
                let lay = self.lay.as_mut().expect("a pass has a layout");
                let pass = self.pass.as_mut().expect("a pass is running");
                pass.retain_around(self.view.scroll_y, self.view_h);
                for _ in 0..self.pace {
                    let done = layout_step(
                        &self.doc,
                        &self.theme,
                        &mut self.fonts,
                        &mut self.media,
                        &self.cfg,
                        lay,
                        pass,
                    );
                    if done {
                        break;
                    }
                }
                layout_more(
                    &self.doc,
                    &self.theme,
                    &mut self.fonts,
                    &mut self.media,
                    &self.cfg,
                    lay,
                    pass,
                    Some(Instant::now()),
                );
                let (view, page) = self.page();
                view.pass_sliced(&page);
            }
            self.resolve_pending();
            {
                let (view, page) = self.page();
                view.clamp(&page);
            }
            self.slide();
            let before = self.view.scroll_y;
            // `App::sync_search` for the place a replace left: the
            // first match at that place or after it is the current
            // one, shown in the view before the caret is paid the
            // view it is owed.
            let mut next_match = false;
            if let (Some(seek), Some(lay)) = (self.seek, self.lay.as_ref()) {
                self.seek = None;
                next_match = seek.next;
                self.current =
                    search::first_from_offset(lay, &self.doc, &self.matches, seek.offset)
                        .unwrap_or(0);
                if let Some((top, line_h)) = self.match_top() {
                    let (view, page) = self.page();
                    view.show_match(&page, top, line_h, false);
                }
            }
            {
                let (view, page) = self.page();
                view.settle_landing(&page);
            }
            if self.view.caret_snap && self.view.pending_row.is_none() {
                let (view, mut page) = self.page();
                let paid = view.settle_caret(&mut page);
                view.caret_snap = !paid;
                let match_again = match_after_caret(&page, next_match, paid);
                if let (true, Some((top, line_h))) = (match_again, self.match_top()) {
                    let (view, page) = self.page();
                    view.show_match(&page, top, line_h, false);
                }
            }
            if self.view.scroll_y != before {
                self.slide();
            }
            self.view.release_thumb_landing();
            self.view.release_parked_row();
            let (view, page) = self.page();
            view.show_waiting_row(&page);
            let shown = view.wanted(&page);
            let page_wanted = view.wanted_page(&page);
            view.moved = false;
            self.page_wanted = page_wanted;
            self.shown = shown
                .as_ref()
                .map(|(_, row, total, piece, _)| (*row, *total, piece.clone()));
            self.wanted = shown.as_ref().map(|(wanted, ..)| *wanted);
            shown
        }

        /// The preview `App::preview_frame` builds for what the last
        /// frame showed: the rows around the place, else the pieces of
        /// its very long line.
        fn picture(&mut self) -> Option<Preview> {
            let (row, total, piece) = self.shown.clone()?;
            let rows = preview::rows_around(total, row, self.view_h, self.row_h());
            let by_rows = preview::build(
                &self.doc,
                &self.theme,
                &mut self.fonts,
                &mut self.media,
                &self.cfg,
                self.laid_width,
                rows,
            );
            by_rows.or_else(|| {
                preview::build_pieces(
                    &self.doc,
                    &self.theme,
                    &mut self.fonts,
                    &mut self.media,
                    &self.cfg,
                    self.laid_width,
                    row,
                    piece?,
                )
            })
        }

        /// The part `App::page_frame` builds for what the last frame
        /// showed of a page.
        fn page_picture(&mut self) -> Option<preview::PagePart> {
            let place = self.page_wanted?;
            let order = self.pass.as_ref()?.order().to_vec();
            preview::build_page(
                &self.doc,
                &self.theme,
                &mut self.fonts,
                &mut self.media,
                &self.cfg,
                self.laid_width,
                &order,
                &place,
                self.view_h,
            )
        }

        /// A press on a page that is read, at height `y` of the view,
        /// as `App::left_press` reads it: the block under the pointer
        /// in the layout. None when the frame shows the picture of a
        /// place, where the press reads nothing.
        fn press(&mut self, y: f32) -> Option<usize> {
            let painted = self.page_picture().is_some();
            let (view, page) = self.page();
            if view.page_pictured(&page, painted) {
                return None;
            }
            let lay = self.lay.as_ref()?;
            lay.block_at(self.view.scroll_y + DocY::from(y))
        }

        /// Frames until the pass has ended and no step of the spacing
        /// is owed, then `more` frames.
        fn settle(&mut self, more: usize) {
            let mut frames = 0;
            while self.lay.is_none()
                || self.laid_width != self.width
                || self.pass_active()
                || self.asked != self.cfg.measures
            {
                self.frame();
                frames += 1;
                assert!(frames < 100_000, "the pass does not end");
            }
            for _ in 0..more {
                self.frame();
            }
        }

        fn snapshot(&self) -> Snapshot {
            let view = &self.view;
            (
                view.scroll_y,
                view.kept_view,
                view.pending_row,
                view.pending_offset,
                view.pending_anchor.clone(),
                (view.thumb_landing, view.row_parked, view.landing_settle),
                (
                    view.caret_snap,
                    view.caret_seat.is_some(),
                    view.bottom_hold.held_at(view.scroll_y),
                ),
                self.caret.map(|caret| caret.offset),
            )
        }

        /// The offset of the start of line `line`, the last line for a
        /// number past the end.
        fn line_start(&self, line: usize) -> usize {
            let starts: Vec<usize> = std::iter::once(0)
                .chain(self.text.match_indices('\n').map(|(at, _)| at + 1))
                .filter(|&at| at < self.text.len())
                .collect();
            starts[line.clamp(1, starts.len()) - 1]
        }

        /// `App::here`, in a file with a name.
        fn here(&mut self) -> Option<Entry> {
            let (view, mut page) = self.page();
            let (offset, below, editing, away) = view.standing(&mut page)?;
            Some(Entry {
                file: None,
                offset,
                below,
                editing,
                away,
            })
        }

        /// `App::push_jump`.
        fn push_jump(&mut self) {
            if let Some(here) = self.here() {
                self.history.jump(here);
            }
        }

        /// The wheel, `notches` down: `App::scroll_by`.
        fn wheel(&mut self, notches: f32) {
            let delta = notches * 3.0 * self.row_h();
            let (view, page) = self.page();
            view.scroll_by(&page, delta);
        }

        /// `App::go_to` in a code or text file.
        fn go_to(&mut self, line: usize) {
            let offset = self.line_start(line);
            self.push_jump();
            self.view.drop_waits();
            if self.editing {
                self.caret = Some(Caret::at(offset));
            } else {
                // The editor opened after the jump puts its caret on
                // the line of the jump, while that line is in view.
                self.remembered = Some(offset);
            }
            let (view, mut page) = self.page();
            let place = page.jump_place(offset);
            view.seat_editor_on(&mut page, place);
        }

        /// A caret key: `App::step_caret`. `Ctrl+End` is `DocEnd`.
        fn key(&mut self, motion: Motion) -> bool {
            let step = (self.view_h - self.row_h()).max(self.row_h());
            let (Some(caret), Some(lay)) = (self.caret, self.lay.as_ref()) else {
                return false;
            };
            self.caret = Some(caret.step(motion, lay, &self.doc, &mut self.fonts, step));
            let (view, mut page) = self.page();
            view.show_caret(&mut page, By::Key);
            true
        }

        /// The Top and Bottom commands of reading mode.
        fn go_edge(&mut self, bottom: bool) {
            self.push_jump();
            let (view, page) = self.page();
            if bottom {
                view.go_bottom(&page);
            } else {
                view.go_top(&page);
            }
        }

        /// A letter typed at the caret, by the path of `App::apply_edit`
        /// that drops the layout, then `App::seat_caret_after_edit`.
        fn letter(&mut self) -> bool {
            self.typed('x')
        }

        /// The editor of a code or text file is left:
        /// `App::leave_edit`.
        fn leave(&mut self) {
            let left_at = self.caret.map(|caret| caret.offset);
            self.remembered = left_at;
            self.editing = false;
            self.caret = None;
            let (view, mut page) = self.page();
            view.caret_left(&mut page, left_at);
        }

        /// The editor of a code or text file is opened, with no
        /// selection: `App::enter_edit`.
        fn enter(&mut self) {
            let waiting = waiting_place(self.view.pending_row, self.view.pending_offset, None);
            let end_waits = self.view.end_waits();
            let pictured = self.caret_on_picture();
            self.view.drop_waits_keep_steps();
            let (offset, below) = match (pictured, waiting, self.lay.as_ref()) {
                (Some((caret, mark)), ..) => (caret.offset, mark.place.below),
                (None, Some(place), _) => {
                    let caret = waiting_caret(&self.doc.source, place, self.remembered);
                    (caret::clamp(&self.doc, caret), place.below)
                }
                (None, None, Some(lay)) => {
                    let (scroll, view_h) = (self.view.scroll_y, self.view_h);
                    let offset =
                        caret::landing(lay, &self.doc, None, self.remembered, scroll, view_h);
                    let below = caret::place_box(lay, &self.doc, offset, view_h)
                        .map_or(0.0, |(y, h)| caret::held(y, h, scroll, view_h));
                    (offset, below)
                }
                (None, None, None) => (caret::clamp(&self.doc, self.remembered.unwrap_or(0)), 0.0),
            };
            self.editing = true;
            self.caret = Some(Caret::at(offset));
            if let Some((_, mark)) = pictured {
                let (view, mut page) = self.page();
                view.opened_on_picture(&mut page, mark);
            } else if waiting.is_some() {
                let (view, mut page) = self.page();
                view.seat_editor_on(
                    &mut page,
                    Place {
                        offset,
                        below,
                        line: false,
                    },
                );
            } else if end_waits {
                let steps = self.view.steps_held;
                self.key(Motion::DocEnd);
                self.view.steps_held = steps;
            }
        }

        /// The picture the last frame painted, and the scroll of its
        /// own layout it was painted at: `PreviewFrame::painted`.
        fn painted(&mut self) -> Option<(Preview, DocY)> {
            let wanted = self.wanted?;
            let picture = self.picture()?;
            let row_h = self.row_h();
            let top = wanted_scroll(&wanted, &picture.lay, &picture.doc, self.view_h, row_h)?;
            Some((picture, top))
        }

        /// `App::caret_on_picture`: the caret and its seat when
        /// `Ctrl+E` is read on the picture of the wait.
        fn caret_on_picture(&mut self) -> Option<(Caret, ClickMark)> {
            let painted = self.painted();
            let opens = {
                let (view, page) = self.page();
                view.opens_on_picture(&page, painted.is_some())
            };
            let (picture, top) = painted.filter(|_| opens)?;
            open_on_picture(&picture, self.remembered, top, self.view_h)
        }

        /// A character typed at the caret, a line break among them.
        fn typed(&mut self, ch: char) -> bool {
            let Some(caret) = self.caret else {
                return false;
            };
            let at = caret.offset;
            let edit_view = {
                let (view, page) = self.page();
                view.edit_view(&page, at, ch.encode_utf8(&mut [0; 4]), at + ch.len_utf8())
            };
            self.text.insert(at, ch);
            self.doc = edit::rendered_document(FileKind::Text, &self.text);
            self.lay = None;
            self.view.keep_edit_view(edit_view);
            self.caret = Some(Caret::at(at + ch.len_utf8()));
            self.view.owe_caret();
            true
        }

        /// The text of `range` removed, by the path of
        /// `App::apply_edit` that drops the layout: the caret is seated
        /// where the text was and owed its view.
        fn cut(&mut self, range: std::ops::Range<usize>) {
            let at = range.start;
            let edit_view = {
                let (view, page) = self.page();
                view.edit_view(&page, at, "", at)
            };
            self.text.replace_range(range, "");
            self.doc = edit::rendered_document(FileKind::Text, &self.text);
            self.lay = None;
            self.view.keep_edit_view(edit_view);
            self.caret = Some(Caret::at(at));
            self.view.owe_caret();
        }

        /// `Alt+Up` on the caret's line: `App::move_lines`, by the
        /// path of `App::apply_edit` that drops the layout. The line
        /// goes above the one before it, and the caret with it.
        fn moved_up(&mut self) -> bool {
            let Some(caret) = self.caret else {
                return false;
            };
            let at = caret.offset;
            let start = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
            let end = self.text[at..]
                .find('\n')
                .map_or(self.text.len(), |i| at + i);
            let Some((range, text, delta)) =
                edit::manners::move_lines(&self.text, start..end, true)
            else {
                return false;
            };
            let after = (at as i64 + delta) as usize;
            let edit_view = {
                let (view, page) = self.page();
                view.edit_view(&page, range.start, &text, after)
            };
            self.text.replace_range(range, &text);
            self.doc = edit::rendered_document(FileKind::Text, &self.text);
            self.lay = None;
            self.view.keep_edit_view(edit_view);
            self.caret = Some(Caret::at(after));
            self.view.owe_caret();
            true
        }

        /// A click in the text, at `x` and `y` of the view:
        /// `App::place_caret`.
        fn click(&mut self, x: f32, y: f32) -> bool {
            // `App::press_on_picture`: the picture the last frame
            // painted, and what the frame shows under the pointer.
            if self.editing {
                let painted = self.painted();
                let reads = {
                    let (view, page) = self.page();
                    view.press_reads(&page, painted.is_some(), y)
                };
                match (reads, painted) {
                    (PressReads::Nothing, _) => return false,
                    (PressReads::Picture, Some((picture, top))) => {
                        let placed = click_on_picture(&picture, &mut self.fonts, top, x, y);
                        let Some((placed, mark)) = placed else {
                            return false;
                        };
                        self.caret = Some(placed);
                        let (view, mut page) = self.page();
                        view.caret_clicked_on_picture(&mut page, mark);
                        return true;
                    }
                    _ => {}
                }
            }
            let Some(lay) = self.lay.as_ref() else {
                return false;
            };
            let y = DocY::from(y) + self.view.scroll_y;
            let Some(placed) = caret::place(lay, &self.doc, &mut self.fonts, x, y) else {
                return false;
            };
            self.caret = Some(placed);
            self.view.caret_clicked();
            true
        }

        /// A zoom step: `App::set_zoom`.
        fn zoom(&mut self, zoom: f32) {
            if (zoom - self.cfg.zoom).abs() < f32::EPSILON {
                return;
            }
            let ratio = zoom / self.cfg.zoom;
            let (view, page) = self.page();
            view.zoom_step(&page, ratio);
            self.cfg.zoom = zoom;
            self.lay = None;
        }

        /// A step of a spacing row of the settings: the next frame
        /// gives the layout its rows (`sync_measures`).
        fn spacing(&mut self, percent: u32) {
            self.asked = metrics::Measures::spaced(percent);
        }

        /// `App::sync_measures`.
        fn sync_measures(&mut self) {
            let wanted = self.asked;
            if wanted == self.cfg.measures || self.view.step_waits() {
                return;
            }
            if self.lay.is_some() {
                let ratio = wanted.line / self.cfg.measures.line;
                let (view, page) = self.page();
                view.zoom_step(&page, ratio);
                self.lay = None;
            }
            self.cfg.measures = wanted;
        }

        /// A drop of the scrollbar's thumb at `share` of its track:
        /// `App::drag_to`.
        fn thumb(&mut self, share: f32) {
            let measured = self.page().1.measured();
            if measured {
                let Some(lay) = self.lay.as_ref() else {
                    return;
                };
                let offset = scroll::offset_at_share(lay, &self.doc, share);
                self.view.thumb_names(offset);
                self.resolve_pending();
                let (view, page) = self.page();
                view.thumb_waits(&page);
                return;
            }
            let (view, page) = self.page();
            let target = DocY::from(share) * (page.height() - DocY::from(page.view_h)).max(0.0);
            view.jump_to(&page, target);
        }

        /// `App::match_top`: the top of the current match and the
        /// height of its line.
        fn match_top(&self) -> Option<(DocY, f32)> {
            let lay = self.lay.as_ref()?;
            let m = self.matches.get(self.current)?;
            selection::match_anchor(lay, &self.doc, m).or_else(|| {
                let pos = m.ordered().0;
                let top = lay.approx_top_at(pos.block, pos.span, pos.byte)?;
                let size = self.cfg.body_size * self.cfg.zoom;
                Some((top, self.cfg.measures.row(size)))
            })
        }

        /// `App::scroll_match_into_view` for a match the reader asked
        /// for.
        fn scroll_match_into_view(&mut self) {
            let Some((top, line_h)) = self.match_top() else {
                return;
            };
            let (view, page) = self.page();
            view.show_match(&page, top, line_h, true);
        }

        /// A query typed in the search bar: `App::sync_search` for a
        /// query of the reader.
        fn query(&mut self, text: &str) {
            self.searching = true;
            self.matches = search::matches(&self.doc, text);
            let picture = self.picture();
            let waiting = {
                let (view, page) = self.page();
                view.waiting_offset(&page, picture.as_ref())
            };
            let Some(lay) = self.lay.as_ref() else {
                return;
            };
            self.current = match waiting {
                Some(offset) => self.matches.iter().position(|sel| {
                    caret::model_offset(&self.doc, &sel.ordered().0).is_some_and(|at| at >= offset)
                }),
                None => search::first_from_view(lay, &self.doc, &self.matches, self.view.scroll_y),
            }
            .unwrap_or(0);
            self.scroll_match_into_view();
        }

        /// Enter in the search bar: `App::step_search`.
        fn search_step(&mut self) {
            if self.matches.is_empty() {
                return;
            }
            self.current = search::step(self.current, self.matches.len(), true);
            let found = self.matches[self.current];
            if self.doc.reveal(found.ordered().0.block) {
                let row_h = self.row_h();
                let place = match_place(&self.doc, &found, self.view_h, row_h);
                self.lay = None;
                self.view.land_at(place);
            } else {
                self.scroll_match_into_view();
            }
        }

        /// Enter in the replace row: `App::replace_current`. The
        /// current match is replaced by the path of `App::apply_edit`
        /// that drops the layout, the caret is seated after it and owed
        /// its view, and the search is left the place to go on from.
        fn replace(&mut self, query: &str, with: &str) -> bool {
            let Some(found) = self.matches.get(self.current) else {
                return false;
            };
            let (from, to) = found.ordered();
            let (Some(start), Some(end)) = (
                caret::model_offset(&self.doc, &from),
                caret::model_offset(&self.doc, &to),
            ) else {
                return false;
            };
            self.spliced(start..end, with, query, true);
            true
        }

        /// Replace All in the replace row: `App::replace_all`. The
        /// matches are replaced as one edit, from the first to the
        /// last, and the caret is seated after the last.
        fn replace_all(&mut self, query: &str, with: &str) -> bool {
            let ranges: Vec<std::ops::Range<usize>> = self
                .matches
                .iter()
                .filter_map(|found| {
                    let (from, to) = found.ordered();
                    let start = caret::model_offset(&self.doc, &from)?;
                    Some(start..caret::model_offset(&self.doc, &to)?)
                })
                .collect();
            let (Some(first), Some(last)) = (ranges.first(), ranges.last()) else {
                return false;
            };
            let (start, end) = (first.start, last.end);
            let mut text = String::new();
            let mut at = start;
            for range in &ranges {
                text.push_str(&self.text[at..range.start]);
                text.push_str(with);
                at = range.end;
            }
            self.spliced(start..end, &text, query, false);
            true
        }

        /// `App::apply_replacements`: the text of `range` becomes
        /// `with`, the caret is seated after it and owed its view, and
        /// the search is left the place to go on from. `next` says one
        /// match was replaced.
        fn spliced(&mut self, range: std::ops::Range<usize>, with: &str, query: &str, next: bool) {
            let start = range.start;
            let edit_view = {
                let (view, page) = self.page();
                view.edit_view(&page, start, with, start + with.len())
            };
            self.text.replace_range(range, with);
            self.doc = edit::rendered_document(FileKind::Text, &self.text);
            self.lay = None;
            self.view.keep_edit_view(edit_view);
            let after = start + with.len();
            self.caret = Some(Caret::at(after));
            self.view.owe_caret();
            self.matches = search::matches(&self.doc, query);
            self.seek = Some(search::Seek {
                offset: after,
                next,
            });
        }

        /// The line the current match is on, counted from one.
        fn match_line(&self) -> Option<usize> {
            let m = self.matches.get(self.current)?;
            let at = caret::model_offset(&self.doc, &m.ordered().0)?;
            Some(scroll::source_row(&self.doc, 0, at) + 1)
        }

        /// `App::reload_now` on a text read again from disk.
        fn reload(&mut self, text: String) {
            let reload = {
                let (view, page) = self.page();
                view.before_reload(&page)
            };
            let steps = self.view.steps_held;
            self.open_file(text);
            self.view.steps_held = steps;
            let (view, mut page) = self.page();
            view.after_reload(&mut page, reload);
        }

        /// What `App::open_file` does to the view for a file opened
        /// again in the mode it was left in: the layout and what waits
        /// are dropped, and the editor seats its caret's line.
        fn open_file(&mut self, text: String) {
            self.doc = edit::rendered_document(FileKind::Text, &text);
            self.text = text;
            self.lay = None;
            self.pass = None;
            self.laid_width = 0.0;
            self.cfg.measures = self.asked;
            self.view.scroll_y = 0.0;
            self.view.kept_view = None;
            self.view.pending_anchor = None;
            self.view.pending_row = None;
            self.view.click_mark = None;
            self.view.bottom_hold.clear();
            self.view.steps_held = 0;
            self.view.pending_offset = None;
            if let Some(caret) = self.caret.filter(|_| self.editing) {
                let offset = caret::clamp(&self.doc, caret.offset);
                self.caret = Some(Caret::at(offset));
                self.view.drop_waits_keep_steps();
                let (view, mut page) = self.page();
                view.seat_editor_on(&mut page, Place::top(offset));
            }
        }

        /// `Alt+Left`: `App::step_history` and `App::land_on`, in one
        /// file.
        fn back(&mut self) -> bool {
            if !self.page().1.whole() {
                let waits = self.view.steps_held != 0 || {
                    let here = self.here();
                    self.history
                        .peek(false, here.as_ref())
                        .or_else(|| self.history.peek(false, None))
                        .is_some()
                };
                if waits {
                    self.view.hold_step(false);
                }
                return false;
            }
            let here = self.here();
            let Some(target) = self.history.peek(false, here.as_ref()).cloned() else {
                return false;
            };
            self.history.step(false, here);
            self.view.drop_waits();
            let (view_h, row_h) = (self.view_h, self.row_h());
            if self.editing {
                let offset = caret::clamp(&self.doc, target.offset);
                self.caret = Some(Caret::at(offset));
                let place = Place::returned(offset, target.below, target.away, view_h, row_h, true);
                let (view, mut page) = self.page();
                view.seat_editor_on(&mut page, place);
            } else {
                if self.folded.take_if(|at| *at == target.offset).is_some() {
                    // `restart_layout`.
                    self.lay = None;
                    self.pass = None;
                }
                // `step_mark`: a place taken in the editor is a
                // caret's, and the editor opens on it.
                if target.editing {
                    self.remembered = Some(target.offset);
                }
                self.view.pending_offset = Some(
                    Place::returned(
                        target.offset,
                        target.below,
                        target.away,
                        view_h,
                        row_h,
                        false,
                    )
                    .by_line(target.editing),
                );
            }
            true
        }
    }

    /// A text file of `lines` numbered lines, one in seven long enough
    /// to wrap in the window of the bench.
    fn numbered(lines: usize) -> String {
        (1..=lines)
            .map(|n| {
                if n % 7 == 0 {
                    format!("line {n} {}\n", "wraps and goes on ".repeat(8))
                } else {
                    format!("line {n}\n")
                }
            })
            .collect()
    }

    #[test]
    fn a_jump_in_a_measured_file_lands_where_it_lands_in_a_measured_one() {
        // The same jump in the editor of a file measured twelve lines a
        // frame, and of the file measured whole in its first frame.
        let lands = |pace: usize| {
            let mut bench = Bench::new(numbered(400), true, pace);
            bench.frame();
            bench.go_to(300);
            bench.settle(3);
            (bench.view.scroll_y, bench.snapshot())
        };
        let (slow, state) = lands(12);
        let (whole, _) = lands(usize::MAX);
        assert!(slow > 1000.0, "the view went down the file, to {slow}");
        assert_eq!(slow, whole, "the wait changes where the jump lands");
        assert_eq!(state.2, None, "no row waits once the measure has ended");
    }

    /// The editor of a file measured three lines a frame, the caret
    /// put on line 200 by a jump and a click in the view, the measure
    /// ended.
    fn editor_at_200() -> Bench {
        let mut bench = Bench::new(numbered(LINES), true, 3);
        bench.frame();
        bench.go_to(200);
        bench.settle(REST);
        bench.click(40.0, 100.0);
        bench.frame();
        bench
    }

    #[test]
    fn the_wheel_after_a_letter_is_not_undone_by_the_measure() {
        let mut bench = editor_at_200();
        bench.letter();
        for _ in 0..4 {
            bench.frame();
        }
        bench.wheel(2.0);
        bench.frame();
        let left = bench.view.scroll_y;
        bench.settle(REST);
        assert_eq!(
            bench.view.scroll_y, left,
            "the wheel left the view at {left}, and the measure moved it"
        );
    }

    #[test]
    fn the_wheel_after_a_jump_while_reading_is_not_undone() {
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.frame();
        bench.go_to(300);
        for _ in 0..10 {
            bench.frame();
        }
        bench.wheel(2.0);
        bench.frame();
        let left = bench.view.scroll_y;
        assert!(left > 0.0, "the wheel moved the view");
        bench.settle(REST);
        assert_eq!(
            bench.view.scroll_y, left,
            "the wheel left the view at {left}, and the jump that waited moved it"
        );
    }

    #[test]
    fn the_wheel_after_a_drop_of_the_thumb_and_a_zoom_step_is_not_undone() {
        let mut bench = Bench::new(numbered(LINES), true, 3);
        bench.frame();
        bench.thumb(0.5);
        bench.frame();
        bench.zoom(1.25);
        for _ in 0..10 {
            bench.frame();
        }
        bench.wheel(2.0);
        bench.frame();
        let left = bench.view.scroll_y;
        bench.settle(REST);
        assert_eq!(
            bench.view.scroll_y, left,
            "the wheel left the view at {left}, and the place of the drop took it"
        );
    }

    #[test]
    fn the_end_asked_after_a_jump_that_waits_is_where_the_view_ends() {
        // G1 of Task 408.
        let ends = |pace: usize| {
            let mut bench = Bench::new(numbered(LINES), false, pace);
            bench.frame();
            bench.go_to(17);
            bench.frame();
            bench.go_edge(true);
            bench.settle(REST);
            bench.view.scroll_y
        };
        assert_eq!(
            ends(3),
            ends(usize::MAX),
            "the jump that waited landed after the end"
        );
    }

    #[test]
    fn the_top_asked_after_a_jump_that_waits_is_where_the_view_ends() {
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.frame();
        bench.go_to(300);
        bench.frame();
        bench.go_edge(false);
        bench.settle(REST);
        assert_eq!(
            bench.view.scroll_y, 0.0,
            "the jump that waited landed after the top"
        );
    }

    #[test]
    fn a_letter_after_a_drop_of_the_thumb_stays_in_view() {
        // G2 of Task 408.
        let mut bench = Bench::new(numbered(LINES), true, 3);
        bench.frame();
        bench.thumb(0.14);
        bench.frame();
        bench.letter();
        bench.settle(REST);
        assert_eq!(bench.caret_row_shown(true), Ok(()));
    }

    #[test]
    fn a_caret_key_after_a_drop_of_the_thumb_stays_in_view() {
        let mut bench = Bench::new(numbered(LINES), true, 3);
        bench.frame();
        bench.thumb(0.5);
        bench.frame();
        bench.key(Motion::Down);
        bench.settle(REST);
        assert_eq!(bench.caret_row_shown(true), Ok(()));
    }

    #[test]
    fn the_wheel_at_the_top_releases_a_jump_to_the_end_that_waits() {
        // G5 of Task 408: the clamp leaves the step in place.
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.frame();
        bench.go_edge(true);
        bench.frame();
        bench.wheel(-1.0);
        bench.settle(REST);
        assert_eq!(
            bench.view.scroll_y, 0.0,
            "the view went to the end after the wheel"
        );
    }

    #[test]
    fn a_jump_to_a_height_after_a_letter_is_not_undone_by_the_measure() {
        let mut bench = editor_at_200();
        bench.letter();
        for _ in 0..4 {
            bench.frame();
        }
        let (view, page) = bench.page();
        view.jump_to(&page, 40.0);
        bench.frame();
        let left = bench.view.scroll_y;
        bench.settle(REST);
        assert_eq!(
            bench.view.scroll_y, left,
            "the jump left the view at {left}, and the measure moved it"
        );
    }

    /// A step of the line spacing in the editor: the rows take their
    /// new height, and the caret's row keeps its height on the screen,
    /// as at a zoom step. The same in a file measured a few lines a
    /// frame and in one measured whole.
    #[test]
    fn a_step_of_the_spacing_keeps_the_caret_s_row_where_it_is() {
        for pace in [3, usize::MAX] {
            for percent in [40, 200] {
                let mut bench = Bench::new(numbered(LINES), true, pace);
                bench.frame();
                bench.go_to(200);
                bench.settle(REST);
                bench.click(40.0, 100.0);
                bench.frame();
                let caret = bench.caret.expect("a caret").offset;
                let below = |bench: &mut Bench| {
                    let scroll = bench.view.scroll_y;
                    let (_, page) = bench.page();
                    page.editor_row_y(caret).expect("the caret's row") - scroll
                };
                let (before, row) = (below(&mut bench), bench.row_h());
                bench.spacing(percent);
                bench.frame();
                bench.settle(REST);
                let what = format!("pace {pace}, {percent}%");
                assert_eq!(bench.caret.expect("a caret").offset, caret, "{what}");
                assert_ne!(bench.row_h(), row, "{what}: the rows moved");
                assert_eq!(
                    bench.row_h(),
                    metrics::Measures::spaced(percent).row(row / 1.5),
                    "{what}: the rows have their new height"
                );
                assert_eq!(below(&mut bench), before, "{what}");
                assert!(!bench.view.waits(), "{what}: nothing waits");
                assert_eq!(bench.bounds(), Ok(()), "{what}");
            }
        }
    }

    /// A step of the line spacing while reading: the line at the top
    /// of the view stays there, where the same distance in pixels
    /// would show other lines.
    #[test]
    fn a_step_of_the_spacing_keeps_the_top_line_while_reading() {
        for pace in [3, usize::MAX] {
            for percent in [40, 200] {
                let mut bench = Bench::new(numbered(LINES), false, pace);
                bench.settle(REST);
                bench.wheel(40.0);
                bench.frame();
                let (top, scroll) = (bench.top_row(), bench.view.scroll_y);
                assert!(top > 50, "the wheel went down the file, to row {top}");
                bench.spacing(percent);
                bench.frame();
                bench.settle(REST);
                let what = format!("pace {pace}, {percent}%");
                assert_eq!(bench.top_row(), top, "{what}");
                assert_ne!(bench.view.scroll_y, scroll, "{what}: the rows moved");
                assert!(!bench.view.waits(), "{what}: nothing waits");
                // Back at 100% the view is the one the reader had.
                bench.spacing(100);
                bench.frame();
                bench.settle(REST);
                assert_eq!(bench.top_row(), top, "{what}, back");
            }
        }
    }

    /// A step of the line spacing on a page that is read: the block at
    /// the top of the view stays there. The rows and the gaps of a
    /// page do not move by one ratio, so the same distance in pixels
    /// would show another block.
    #[test]
    fn a_step_of_the_spacing_keeps_the_top_block_of_a_page() {
        for pace in [3, usize::MAX] {
            for percent in [40, 200] {
                let mut bench = Bench::new(numbered(LINES), false, pace);
                bench.help();
                bench.settle(REST);
                bench.wheel(8.0);
                bench.frame();
                let top = |bench: &Bench| {
                    let lay = bench.lay.as_ref().expect("a layout");
                    scroll::top_offset(lay, &bench.doc, bench.view.scroll_y)
                };
                let (before, scroll) = (top(&bench), bench.view.scroll_y);
                assert!(before > 0, "the wheel went down the page");
                // Far from the end of the page, where a tighter page
                // shows more blocks and the top one cannot stay.
                let height = bench.lay.as_ref().expect("a layout").height;
                assert!(
                    scroll * 3.0 < height,
                    "the view is in the first third: {scroll} of {height}"
                );
                bench.spacing(percent);
                bench.frame();
                bench.settle(REST);
                let what = format!("pace {pace}, {percent}%");
                assert_eq!(top(&bench), before, "{what}");
                assert_ne!(bench.view.scroll_y, scroll, "{what}: the page moved");
                assert!(!bench.view.waits(), "{what}: nothing waits");
                // Back at 100% the view shows the same block.
                bench.spacing(100);
                bench.frame();
                bench.settle(REST);
                assert_eq!(top(&bench), before, "{what}, back");
            }
        }
    }

    impl Bench {
        /// The layout is dropped with no place kept, as a summary
        /// opened drops it (`App::restart_layout`): the new pass keeps
        /// the scroll as a distance.
        fn restart(&mut self) {
            self.lay = None;
            self.pass = None;
            self.laid_width = 0.0;
        }

        /// The offset of what stands at the top of the view.
        fn top(&self) -> usize {
            let lay = self.lay.as_ref().expect("a layout");
            scroll::top_offset(lay, &self.doc, self.view.scroll_y)
        }
    }

    /// A step of the line spacing in a file of lines whose view is kept
    /// as a distance, after a reload: the step waits for the distance
    /// to land, and the view ends where it ends in the file measured
    /// whole at each frame. A distance multiplied by the ratio of the
    /// rows ended some rows away.
    #[test]
    fn a_step_of_the_spacing_waits_for_a_kept_distance_in_a_file_of_lines() {
        for percent in [40, 200] {
            let ends = |pace: usize| {
                let mut bench = Bench::new(numbered(LINES), false, pace);
                bench.frame();
                for act in [Act::GoTo(60), Act::Frames(5), Act::Reload] {
                    bench.act(act);
                    bench.frame();
                }
                let kept = bench.view.kept_view;
                bench.spacing(percent);
                bench.frame();
                bench.settle(REST);
                assert!(
                    !bench.view.waits(),
                    "{percent}%, pace {pace}: nothing waits"
                );
                assert_eq!(bench.cfg.measures, bench.asked, "{percent}%, pace {pace}");
                (bench.view.scroll_y, bench.top_row(), kept)
            };
            let (whole, row, _) = ends(usize::MAX);
            assert!(
                row > 20,
                "{percent}%: the view went down the file, to row {row}"
            );
            // At a slower pace the go to line still waits at the
            // reload, and no distance is kept.
            for pace in [15, 31] {
                let (scroll, _, kept) = ends(pace);
                assert!(
                    matches!(kept, Some(Kept::Distance(..))),
                    "{percent}%, pace {pace}: a distance is kept, {kept:?}"
                );
                assert_eq!(scroll, whole, "{percent}%, pace {pace}");
            }
        }
    }

    /// The same on a page that is read, its layout dropped with no
    /// place kept: the block at the top of the view stays there.
    #[test]
    fn a_step_of_the_spacing_waits_for_a_kept_distance_on_a_page() {
        for pace in [3, usize::MAX] {
            for percent in [40, 200] {
                let mut bench = Bench::new(numbered(LINES), false, pace);
                bench.help();
                bench.settle(REST);
                bench.wheel(8.0);
                bench.frame();
                let before = bench.top();
                assert!(before > 0, "the wheel went down the page");
                bench.restart();
                bench.frame();
                let what = format!("pace {pace}, {percent}%");
                if pace == 3 {
                    assert!(
                        matches!(bench.view.kept_view, Some(Kept::Distance(..))),
                        "{what}: a distance is kept, {:?}",
                        bench.view.kept_view
                    );
                }
                bench.spacing(percent);
                bench.frame();
                bench.settle(REST);
                assert_eq!(bench.top(), before, "{what}");
                assert_eq!(bench.cfg.measures, bench.asked, "{what}");
                assert!(!bench.view.waits(), "{what}: nothing waits");
            }
        }
    }

    /// A step of the spacing taken back while it waits lays nothing
    /// out: the pass under way goes on with the rows it has.
    #[test]
    fn a_step_taken_back_while_it_waits_lays_nothing_out() {
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.help();
        bench.settle(REST);
        bench.wheel(8.0);
        bench.frame();
        let (before, scroll) = (bench.top(), bench.view.scroll_y);
        bench.restart();
        bench.frame();
        let mut placed = bench.lay.as_ref().expect("a layout").height;
        bench.spacing(200);
        bench.frame();
        bench.spacing(100);
        while bench.pass_active() {
            bench.frame();
            let height = bench.lay.as_ref().expect("a layout").height;
            assert!(height >= placed, "the pass went on: {placed} then {height}");
            placed = height;
        }
        bench.settle(REST);
        assert_eq!(bench.cfg.measures, metrics::Measures::spaced(100));
        assert_eq!((bench.top(), bench.view.scroll_y), (before, scroll));
    }

    /// A zoom step while a step of the spacing waits: the distance
    /// takes the zoom, the step goes on waiting, and the view ends
    /// where it ends when the step comes after the landing.
    #[test]
    fn a_zoom_step_leaves_a_step_of_the_spacing_waiting() {
        let ends = |early: bool| {
            let mut bench = Bench::new(numbered(LINES), false, 3);
            bench.help();
            bench.settle(REST);
            bench.wheel(8.0);
            bench.frame();
            bench.restart();
            bench.frame();
            if early {
                bench.spacing(200);
                bench.frame();
                assert!(bench.view.step_waits(), "the step waits");
                assert_ne!(bench.cfg.measures, bench.asked, "the rows are the old ones");
            }
            bench.zoom(1.25);
            bench.frame();
            if early {
                assert!(bench.view.step_waits(), "the step still waits");
            } else {
                bench.settle(REST);
                bench.spacing(200);
                bench.frame();
            }
            bench.settle(REST);
            assert_eq!(bench.cfg.measures, bench.asked);
            assert!(!bench.view.waits(), "nothing waits");
            (bench.top(), bench.view.scroll_y)
        };
        assert_eq!(ends(true), ends(false));
    }

    /// What lays a page out again and keeps the place of the view.
    #[derive(Debug, Clone, Copy)]
    enum Step {
        Zoom(f32),
        Spacing(u32),
        Width(f32),
    }

    impl Bench {
        fn step(&mut self, step: Step) {
            match step {
                Step::Zoom(zoom) => self.zoom(zoom),
                Step::Spacing(percent) => self.spacing(percent),
                Step::Width(width) => self.width = width,
            }
        }

        /// The help page of the bench, read from its middle: far from
        /// its end, where a shorter page cannot keep the top block.
        fn page_from_the_middle(pace: usize) -> Bench {
            let mut bench = Bench::new(numbered(LINES), false, pace);
            bench.help();
            bench.settle(REST);
            bench.wheel(14.0);
            bench.frame();
            bench
        }

        /// How far the top edge of the view is under the top of the
        /// block of `offset`, in a layout of the page or of a part of
        /// it painted at `scroll`.
        fn depth(lay: &LayoutDoc, doc: &Document, offset: usize, scroll: DocY) -> DocY {
            scroll - scroll::offset_top(lay, doc, offset).expect("a placed block")
        }
    }

    /// A step that lays a page out again far down the page: while the
    /// pass has not reached the kept place, the scroll is held inside
    /// what is placed, and the view asks for the picture of the place.
    /// At each frame of the wait the picture shows the kept block at
    /// the top of the view, as far under the edge as the landing then
    /// puts it. A page laid out in one frame asks for none.
    #[test]
    fn the_picture_of_a_page_shows_the_kept_place_while_the_pass_runs() {
        let steps = [
            Step::Zoom(1.25),
            Step::Zoom(0.8),
            Step::Spacing(40),
            Step::Spacing(200),
            Step::Width(480.0),
        ];
        for step in steps {
            for pace in [3, usize::MAX] {
                let what = format!("{step:?}, pace {pace}");
                let mut bench = Bench::page_from_the_middle(pace);
                let before = bench.top();
                assert!(before > 0, "{what}: the wheel went down the page");
                assert_eq!(bench.page_wanted, None, "{what}: no picture at rest");
                bench.step(step);
                let mut shown = Vec::new();
                loop {
                    bench.frame();
                    let Some(place) = bench.page_wanted else {
                        break;
                    };
                    assert_eq!(place.offset, before, "{what}: the kept place");
                    let lay = bench.lay.as_ref().expect("a layout");
                    assert_ne!(
                        scroll::top_offset(lay, &bench.doc, bench.view.scroll_y),
                        before,
                        "{what}: the layout shows another place"
                    );
                    let (view_h, row_h) = (bench.view_h, bench.row_h());
                    let part = bench.page_picture().expect("a picture");
                    let at =
                        wanted_scroll(&Wanted::Top(place), &part.lay, &part.doc, view_h, row_h)
                            .expect("the picture answers the place");
                    assert_eq!(
                        scroll::top_offset(&part.lay, &part.doc, at),
                        before,
                        "{what}: the kept block at the top of the picture"
                    );
                    shown.push(Bench::depth(&part.lay, &part.doc, before, at));
                    assert!(shown.len() < 1000, "{what}: the pass does not end");
                }
                bench.settle(REST);
                assert_eq!(bench.top(), before, "{what}: the landing");
                assert!(!bench.view.waits(), "{what}: nothing waits");
                if pace == usize::MAX {
                    assert!(shown.is_empty(), "{what}: a page laid out in one frame");
                    continue;
                }
                assert!(
                    shown.len() >= 3,
                    "{what}: the wait lasts, {} frames",
                    shown.len()
                );
                // The picture is painted at a whole pixel.
                let lay = bench.lay.as_ref().expect("a layout");
                let landed = Bench::depth(lay, &bench.doc, before, bench.view.scroll_y);
                for depth in shown {
                    assert!(
                        (depth - landed).abs() < 1.0,
                        "{what}: the picture {depth} under the top of the block, the landing {landed}"
                    );
                }
            }
        }
    }

    /// While the picture of a place shows, a press reads nothing: the
    /// layout holds another place of the page under the pointer. After
    /// the landing a press reads the page again.
    #[test]
    fn a_press_on_the_picture_of_a_page_reads_nothing() {
        let mut bench = Bench::page_from_the_middle(3);
        let before = bench.top();
        let at_rest = bench.press(20.0);
        assert!(at_rest.is_some(), "a press at rest reads the page");
        bench.zoom(1.25);
        let mut frames = 0;
        loop {
            bench.frame();
            if bench.page_wanted.is_none() {
                break;
            }
            frames += 1;
            assert_eq!(bench.press(20.0), None, "frame {frames} of the wait");
        }
        assert!(frames >= 3, "the wait lasts, {frames} frames");
        bench.settle(REST);
        assert_eq!(bench.top(), before);
        assert_eq!(bench.press(20.0), at_rest, "after the landing");
    }

    /// The picture of a page is for a page that is read, with the
    /// search bar closed and no selection or drag held: in the other
    /// cases the frame is the layout's, as before. The mouse on a
    /// dialog does not stop it. A step of the wheel during the wait
    /// drops the kept place, and the picture with it.
    #[test]
    fn the_picture_of_a_page_is_for_a_page_that_is_read_alone() {
        // A file of lines has the picture of its rows.
        let mut lines = Bench::new(numbered(LINES), false, 3);
        lines.settle(REST);
        lines.wheel(40.0);
        lines.frame();
        lines.zoom(1.25);
        lines.frame();
        assert!(lines.shown.is_some(), "a file of lines has its picture");
        assert_eq!(lines.page_wanted, None, "a file of lines");

        let waiting = || {
            let mut bench = Bench::page_from_the_middle(3);
            bench.zoom(1.25);
            bench.frame();
            assert!(bench.page_wanted.is_some(), "the picture is asked");
            bench
        };
        let mut bench = waiting();
        {
            let (view, mut page) = bench.page();
            page.searching = true;
            assert_eq!(view.wanted_page(&page), None, "the search bar open");
            page.searching = false;
            page.gesture = true;
            assert_eq!(view.wanted_page(&page), None, "a selection or a drag");
            page.on_dialog = true;
            assert!(view.wanted_page(&page).is_some(), "the mouse on a dialog");
            page.gesture = false;
            page.on_dialog = false;
            page.exporting = true;
            assert_eq!(view.wanted_page(&page), None, "an export");
            page.exporting = false;
            page.parse_pending = true;
            assert_eq!(view.wanted_page(&page), None, "a parse still owed");
        }
        let mut bench = waiting();
        bench.wheel(1.0);
        bench.frame();
        assert_eq!(bench.page_wanted, None, "the wheel drops the kept place");
    }

    /// What starts the measure again under a request that waits: a
    /// zoom step, or a new width of the window, which the sidebar and
    /// a resize give.
    #[derive(Debug, Clone, Copy)]
    enum Again {
        Zoom,
        Width,
    }

    const AGAIN: [Again; 2] = [Again::Zoom, Again::Width];

    impl Bench {
        fn again(&mut self, how: Again) {
            match how {
                Again::Zoom => self.zoom(1.25),
                Again::Width => self.width = 480.0,
            }
        }

        /// The source row at the top of the view.
        fn top_row(&self) -> usize {
            let lay = self.lay.as_ref().expect("a layout");
            scroll::source_row(
                &self.doc,
                0,
                scroll::top_offset(lay, &self.doc, self.view.scroll_y),
            )
        }

        /// Whether the row holding `offset` is whole in the view.
        fn row_in_view(&mut self, offset: usize) -> bool {
            let (row_h, view_h, scroll) = (self.row_h(), self.view_h, self.view.scroll_y);
            let (_, page) = self.page();
            page.editor_row_y(offset).is_some_and(|y| {
                y >= scroll && y + DocY::from(row_h) <= scroll + DocY::from(view_h)
            })
        }

        /// The scroll that shows the end of the file.
        fn end_scroll(&self) -> DocY {
            let height = self.lay.as_ref().expect("a layout").height;
            (height - DocY::from(self.view_h)).max(0.0)
        }
    }

    impl Bench {
        /// A markdown page that opens with a front matter, read in
        /// place of the file as the help page is.
        fn page_with_front_matter(&mut self) {
            self.help();
            let paragraphs: String = (1..=60)
                .map(|n| format!("Paragraph {n} of the page.\n\n"))
                .collect();
            self.text = format!(
                "---\ntitle: A page\ntags: [a, b]\nauthor:\n  name: W\n  site: https://example.org\n---\n\n{paragraphs}"
            );
            self.doc = oryx::doc::markdown::parse(self.text.clone());
        }

        /// The row "Front matter" of the settings: the arm of
        /// `Action::SetFrontMatter` in `App::apply_overlay`.
        fn front_matter(&mut self, look: oryx::layout::FrontMatterLook) {
            if look == self.cfg.front_matter {
                return;
            }
            let (view, page) = self.page();
            let changes = view.keep_across_front_matter(&page);
            self.cfg.front_matter = look;
            if changes {
                self.lay = None;
            }
        }
    }

    /// A new look of the front matter makes the panel taller, shorter
    /// or takes it out of the page: the block at the top of the view
    /// stays there.
    #[test]
    fn a_look_of_the_front_matter_keeps_the_top_block_of_a_page() {
        use oryx::layout::FrontMatterLook;
        for pace in [3, usize::MAX] {
            let mut bench = Bench::new(numbered(LINES), false, pace);
            bench.page_with_front_matter();
            bench.settle(REST);
            bench.wheel(8.0);
            bench.frame();
            let top = |bench: &Bench| {
                let lay = bench.lay.as_ref().expect("a layout");
                scroll::top_offset(lay, &bench.doc, bench.view.scroll_y)
            };
            let before = top(&bench);
            assert!(before > 0, "the wheel went down the page");
            let mut scrolls = vec![bench.view.scroll_y];
            for look in [
                FrontMatterLook::Text,
                FrontMatterLook::Hidden,
                FrontMatterLook::Table,
            ] {
                bench.front_matter(look);
                bench.frame();
                bench.settle(REST);
                let what = format!("pace {pace}, {look:?}");
                assert_eq!(top(&bench), before, "{what}");
                assert!(!bench.view.waits(), "{what}: nothing waits");
                scrolls.push(bench.view.scroll_y);
            }
            assert!(
                scrolls[2] < scrolls[1] && scrolls[2] < scrolls[3],
                "pace {pace}: with the panel out the page is shorter above the view: {scrolls:?}"
            );
            assert_eq!(scrolls[3], scrolls[0], "pace {pace}: back at the table");
        }
    }

    /// At the top of the page the view stays at the top across a look,
    /// so the panel that comes back is in the view. A view that starts
    /// inside the panel lands at the top when the panel leaves.
    #[test]
    fn a_look_of_the_front_matter_at_the_top_of_the_page_stays_at_the_top() {
        use oryx::layout::FrontMatterLook;
        for pace in [3, usize::MAX] {
            let mut bench = Bench::new(numbered(LINES), false, pace);
            bench.page_with_front_matter();
            bench.settle(REST);
            for look in [
                FrontMatterLook::Hidden,
                FrontMatterLook::Table,
                FrontMatterLook::Text,
            ] {
                bench.front_matter(look);
                bench.frame();
                bench.settle(REST);
                assert_eq!(bench.view.scroll_y, 0.0, "pace {pace}, {look:?}");
                assert!(!bench.view.waits(), "pace {pace}, {look:?}: nothing waits");
            }
            // A few pixels down, still inside the panel.
            bench.front_matter(FrontMatterLook::Table);
            bench.frame();
            bench.settle(REST);
            let (view, page) = bench.page();
            view.scroll_to(&page, 20.0);
            bench.frame();
            assert_eq!(bench.view.scroll_y, 20.0, "pace {pace}");
            bench.front_matter(FrontMatterLook::Hidden);
            bench.frame();
            bench.settle(REST);
            assert_eq!(bench.view.scroll_y, 0.0, "pace {pace}: the panel left");
            assert!(!bench.view.waits(), "pace {pace}: nothing waits");
        }
    }

    /// The space under the panel is the head of the page too: a view
    /// whose top is there is at the top of the page once the panel has
    /// left, with the block that was under the panel in view.
    #[test]
    fn a_view_just_under_the_panel_goes_to_the_top_when_the_panel_leaves() {
        use oryx::layout::FrontMatterLook;
        for pace in [3, usize::MAX] {
            let mut bench = Bench::new(numbered(LINES), false, pace);
            bench.page_with_front_matter();
            bench.settle(REST);
            let lay = bench.lay.as_ref().expect("a layout");
            let panel = lay.block_span(0).expect("the panel");
            let next = lay.block_span(1).expect("the block under it");
            assert!(next.start > panel.end, "a space under the panel");
            let under = panel.end + (next.start - panel.end) / 2.0;
            let (view, page) = bench.page();
            view.scroll_to(&page, under);
            bench.frame();
            assert_eq!(bench.view.scroll_y, under, "pace {pace}");
            bench.front_matter(FrontMatterLook::Hidden);
            bench.frame();
            bench.settle(REST);
            assert_eq!(bench.view.scroll_y, 0.0, "pace {pace}: the panel left");
            assert!(!bench.view.waits(), "pace {pace}: nothing waits");
        }
    }

    /// A page with no front matter looks the same under each look: a
    /// step of the row leaves its layout and its view as they are. A
    /// file of lines too.
    #[test]
    fn a_look_of_the_front_matter_lays_out_no_document_without_one() {
        use oryx::layout::FrontMatterLook;
        let mut bench = Bench::new(numbered(LINES), false, usize::MAX);
        bench.help();
        bench.settle(REST);
        bench.wheel(8.0);
        bench.frame();
        let scroll = bench.view.scroll_y;
        assert!(scroll > 0.0, "the wheel went down the page");
        for look in [
            FrontMatterLook::Text,
            FrontMatterLook::Hidden,
            FrontMatterLook::Table,
        ] {
            bench.front_matter(look);
            assert!(bench.lay.is_some(), "{look:?}: the layout stays");
            assert_eq!(bench.cfg.front_matter, look);
            bench.frame();
            assert_eq!(bench.view.scroll_y, scroll, "{look:?}");
            assert!(!bench.view.waits(), "{look:?}: nothing waits");
        }
        let mut lines = Bench::new(numbered(LINES), false, usize::MAX);
        lines.settle(REST);
        lines.front_matter(FrontMatterLook::Hidden);
        assert!(lines.lay.is_some(), "a file of lines");
    }

    /// With the front matter out of the page, a query typed in the
    /// search bar starts from the view: the match of the hidden block
    /// is not the current one, and a match in view moves nothing.
    #[test]
    fn a_query_starts_from_the_view_when_the_front_matter_is_hidden() {
        use oryx::layout::FrontMatterLook;
        let mut bench = Bench::new(numbered(LINES), false, usize::MAX);
        bench.page_with_front_matter();
        bench.front_matter(FrontMatterLook::Hidden);
        bench.frame();
        bench.settle(REST);
        bench.wheel(8.0);
        bench.frame();
        let scroll = bench.view.scroll_y;
        assert!(scroll > 0.0, "the wheel went down the page");
        // "page" is in the title of the front matter and in each
        // paragraph.
        bench.query("page");
        assert_eq!(bench.matches.len(), 61);
        assert_eq!(bench.matches[0].ordered().0.block, 0);
        let current = bench.matches[bench.current];
        assert_ne!(current.ordered().0.block, 0, "a match the page shows");
        let (top, _) = bench.match_top().expect("the match has a place");
        assert!(top >= scroll, "at the top of the view or under it");
        assert_eq!(bench.view.scroll_y, scroll, "a match in view");
    }

    impl Bench {
        /// F1: `App::toggle_help` then `App::show_help_document`. The
        /// file is set aside with its layout and its held steps, and a
        /// page shorter than the file is read in its place.
        fn help(&mut self) {
            self.editing = false;
            self.caret = None;
            self.view.steps_held = 0;
            self.lay = None;
            self.pass = None;
            self.text = (1..=60)
                .map(|n| format!("Paragraph {n} of the help page.\n\n"))
                .collect();
            self.doc = oryx::doc::markdown::parse(self.text.clone());
            self.cfg.measures = self.asked;
            self.view.other_document();
        }
    }

    #[test]
    fn the_help_page_opens_at_its_top_whatever_waited_in_the_file() {
        // What the reader asked of the file before F1, while it was
        // measured three lines a frame.
        type Ask = fn(&mut Bench);
        let asks: [(&str, bool, Ask); 5] = [
            ("a jump in the editor", true, |bench| bench.go_to(300)),
            ("the end in the editor", true, |bench| {
                bench.key(Motion::DocEnd);
            }),
            ("a jump while reading", false, |bench| bench.go_to(300)),
            ("the end while reading", false, |bench| bench.go_edge(true)),
            ("a letter far from the view", true, |bench| {
                bench.go_to(300);
                bench.settle(REST);
                bench.wheel(-40.0);
                bench.letter();
            }),
        ];
        for (what, editing, ask) in asks {
            let mut bench = Bench::new(numbered(LINES), editing, 3);
            bench.frame();
            ask(&mut bench);
            bench.frame();
            bench.help();
            let mut frames = 0;
            while frames < REST || bench.lay.is_none() || bench.pass_active() {
                bench.frame();
                frames += 1;
                assert_eq!(bench.view.scroll_y, 0.0, "{what}, frame {frames}");
                assert!(frames < 1000, "the help page is not laid out");
            }
            assert!(!bench.view.waits(), "{what}: a request of the file waits");
            assert!(!bench.view.caret_snap, "{what}: a view owed to a caret");
            assert_eq!(bench.view.caret_seat, None, "{what}");
        }
    }

    #[test]
    fn a_line_asked_while_the_layout_is_dropped_waits_for_the_next_one() {
        // A go to line of a page into a folded section, made inside
        // `App::resolve_pending`: the section opens, the layout is
        // dropped and its pass, which has ended, is still there
        // (`App::restart_layout`). The landing runs at once.
        let lands = |dropped: bool| {
            let mut bench = Bench::new(numbered(LINES), false, usize::MAX);
            bench.settle(1);
            let (view_h, row_h) = (bench.view_h, bench.row_h());
            let place = Place::centered(bench.line_start(300), view_h, row_h).by_line(true);
            if dropped {
                bench.lay = None;
            }
            bench.view.land_at(place);
            bench.resolve_pending();
            if dropped {
                assert_eq!(bench.view.pending_offset, Some(place), "the line waits");
            }
            bench.settle(REST);
            assert!(!bench.view.waits());
            bench.view.scroll_y
        };
        let whole = lands(false);
        assert!(whole > 1000.0, "the view went down the file, to {whole}");
        assert_eq!(lands(true), whole);
    }

    #[test]
    fn a_jump_of_the_editor_that_waits_lands_after_a_new_measure() {
        for how in AGAIN {
            for end in [false, true] {
                let mut bench = Bench::new(numbered(LINES), true, 3);
                bench.frame();
                if end {
                    bench.key(Motion::DocEnd);
                } else {
                    bench.go_to(300);
                }
                let caret = bench.caret.expect("a caret").offset;
                bench.frame();
                bench.again(how);
                bench.settle(REST);
                assert_eq!(
                    bench.caret.map(|caret| caret.offset),
                    Some(caret),
                    "{how:?}, end {end}"
                );
                assert_eq!(bench.caret_row_shown(true), Ok(()), "{how:?}, end {end}");
            }
        }
    }

    #[test]
    fn a_jump_while_reading_that_waits_lands_after_a_new_measure() {
        for how in AGAIN {
            let mut bench = Bench::new(numbered(LINES), false, 3);
            bench.frame();
            bench.go_to(300);
            bench.frame();
            bench.again(how);
            bench.settle(REST);
            let line = bench.line_start(300);
            assert!(
                bench.row_in_view(line),
                "{how:?}: line 300 is not in the view at {}",
                bench.view.scroll_y
            );
        }
    }

    #[test]
    fn a_drop_of_the_thumb_that_waits_lands_after_a_new_measure() {
        for how in AGAIN {
            for editing in [false, true] {
                let mut bench = Bench::new(numbered(LINES), editing, 3);
                bench.frame();
                bench.thumb(0.5);
                let place = bench.view.pending_offset.expect("the drop waits").offset;
                let row = scroll::source_row(&bench.doc, 0, place);
                bench.frame();
                bench.again(how);
                bench.settle(REST);
                assert_eq!(bench.top_row(), row, "{how:?}, editing {editing}");
            }
        }
    }

    #[test]
    fn the_end_that_waits_while_reading_is_reached_after_a_new_measure() {
        // Where the view ends, and the scroll of the end, for a zoom
        // step then for a new width.
        let ends = AGAIN.map(|how| {
            let mut bench = Bench::new(numbered(LINES), false, 3);
            bench.frame();
            for _ in 0..10 {
                bench.frame();
            }
            bench.go_edge(true);
            bench.frame();
            bench.again(how);
            bench.settle(REST);
            (bench.view.scroll_y, bench.end_scroll())
        });
        for (how, (scroll, end)) in AGAIN.iter().zip(ends) {
            assert_eq!(
                scroll, end,
                "{how:?}: the view is not at the end, of {ends:?}"
            );
        }
    }

    #[test]
    fn a_kept_view_that_waits_comes_back_after_a_second_new_measure() {
        for how in AGAIN {
            // While reading, the line at the top of the view.
            let mut bench = Bench::new(numbered(LINES), false, 3);
            bench.settle(REST);
            bench.wheel(40.0);
            bench.frame();
            let top = bench.top_row();
            assert!(top > 50, "the wheel went down the file, to row {top}");
            bench.zoom(1.5);
            bench.frame();
            bench.again(how);
            bench.settle(REST);
            assert_eq!(bench.top_row(), top, "{how:?}, reading");
            // In the editor, the caret's row.
            let mut bench = editor_at_200();
            bench.zoom(1.5);
            bench.frame();
            bench.again(how);
            bench.settle(REST);
            assert_eq!(bench.caret_row_shown(true), Ok(()), "{how:?}, editing");
        }
    }

    #[test]
    fn a_reload_keeps_the_view() {
        // While reading, then in the editor with the caret on line 200
        // and the view moved away from it by the wheel.
        for editing in [false, true] {
            let mut bench = if editing {
                editor_at_200()
            } else {
                let mut bench = Bench::new(numbered(LINES), false, 3);
                bench.settle(REST);
                bench
            };
            bench.wheel(30.0);
            bench.frame();
            let top = bench.top_row();
            assert!(top > 50, "the wheel went down the file, to row {top}");
            bench.reload(numbered(LINES));
            bench.settle(REST);
            assert_eq!(bench.top_row(), top, "editing {editing}");
        }
    }

    #[test]
    fn a_reload_keeps_a_drop_of_the_thumb_that_waits() {
        for editing in [false, true] {
            let mut bench = Bench::new(numbered(LINES), editing, 3);
            bench.frame();
            bench.thumb(0.5);
            let place = bench.view.pending_offset.expect("the drop waits").offset;
            let row = scroll::source_row(&bench.doc, 0, place);
            bench.frame();
            bench.reload(numbered(LINES));
            bench.settle(REST);
            assert_eq!(bench.top_row(), row, "editing {editing}");
        }
    }

    /// The text of the bench with a line more, as a log grows.
    fn grown() -> String {
        numbered(LINES) + "a line more\n"
    }

    #[test]
    fn a_jump_that_waits_lands_on_its_line_after_a_reload() {
        for editing in [false, true] {
            let mut bench = Bench::new(numbered(LINES), editing, 3);
            bench.frame();
            bench.go_to(300);
            bench.frame();
            assert!(bench.view.pending_row.is_some(), "the jump waits");
            bench.reload(grown());
            bench.settle(REST);
            let line = bench.line_start(300);
            assert!(
                bench.row_in_view(line),
                "editing {editing}: line 300 is not in the view at {}",
                bench.view.scroll_y
            );
        }
    }

    #[test]
    fn a_jump_that_waits_lands_on_its_line_in_a_text_with_lines_written_above() {
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.frame();
        bench.go_to(300);
        bench.frame();
        bench.reload("new\n".repeat(50) + &numbered(LINES));
        bench.settle(REST);
        // Line 300 of the new text is the old line 250.
        let line = bench.line_start(300);
        assert!(bench.text[line..].starts_with("line 250\n"));
        assert!(
            bench.row_in_view(line),
            "line 300 of the new text is not in the view at {}",
            bench.view.scroll_y
        );
    }

    #[test]
    fn a_jump_that_waits_lands_on_the_last_line_of_a_text_cut_short() {
        for editing in [false, true] {
            let mut bench = Bench::new(numbered(LINES), editing, 3);
            bench.frame();
            bench.go_to(300);
            bench.frame();
            bench.reload(numbered(100));
            bench.settle(REST);
            assert_eq!(
                bench.view.scroll_y,
                bench.end_scroll(),
                "editing {editing}: the view is not at the end of the shorter text"
            );
            assert_eq!(bench.bounds(), Ok(()), "editing {editing}");
        }
    }

    #[test]
    fn the_end_that_waits_is_the_end_of_the_text_read_again() {
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.frame();
        for _ in 0..10 {
            bench.frame();
        }
        bench.go_edge(true);
        bench.frame();
        assert!(bench.view.end_waits(), "the end waits");
        bench.reload(grown());
        bench.settle(REST);
        assert_eq!(bench.view.scroll_y, bench.end_scroll());
    }

    #[test]
    fn the_end_asked_in_the_editor_is_in_view_after_a_reload() {
        let mut bench = Bench::new(numbered(LINES), true, 3);
        bench.frame();
        bench.key(Motion::DocEnd);
        bench.frame();
        bench.reload(grown());
        bench.settle(REST);
        assert_eq!(bench.caret_row_shown(true), Ok(()));
    }

    /// A case the fuzzer found. A letter is typed at a caret whose
    /// line the measure has not reached, on a lower row of a line that
    /// wraps, the view elsewhere. The seat of the caret's line waits,
    /// and the snap is owed with it: the seat shows the line's first
    /// row, the snap the caret's own. A reload keeps both, and the
    /// view ends where it ends without the reload.
    #[test]
    fn a_reload_keeps_the_snap_owed_with_the_seat_of_the_carets_line() {
        let mut ends = Vec::new();
        for reloaded in [false, true] {
            let mut bench = Bench::new(numbered(LINES), true, 3);
            bench.frame();
            bench.go_to(92);
            bench.frame();
            // A click on the picture of the place the jump waits for,
            // on a lower row of line 91.
            assert!(bench.click(0.0, 0.0));
            bench.frame();
            bench.wheel(1.0);
            bench.frame();
            assert!(bench.letter());
            bench.frame();
            assert!(
                bench.view.pending_row.is_some() && bench.view.caret_snap,
                "the seat waits and the snap is owed"
            );
            if reloaded {
                bench.reload(bench.text.clone());
                assert!(
                    bench.view.pending_row.is_some() && bench.view.caret_snap,
                    "the reload keeps both"
                );
            }
            bench.settle(REST);
            assert_eq!(bench.caret_row_shown(true), Ok(()), "reloaded {reloaded}");
            ends.push(bench.view.scroll_y);
        }
        assert_eq!(ends[0], ends[1], "the reload changes nothing");
    }

    /// A character typed in the measured part of a file still
    /// measured: the view of the edit is kept, and the snap is owed
    /// beside it. After a letter the kept view shows the caret's row.
    /// After a line break on the last row of the view it does not, and
    /// the snap brings the row in. A reload keeps both, and the view
    /// ends where it ends without the reload.
    #[test]
    fn a_reload_keeps_the_snap_owed_beside_the_view_of_an_edit() {
        // Each click is at the end of a short line: the letter in the
        // middle of the view, the line break on its last whole row.
        for (ch, y) in [('x', 100.0), ('\n', 175.0)] {
            let mut ends = Vec::new();
            for reloaded in [false, true] {
                let mut bench = Bench::new(numbered(LINES), true, 3);
                for _ in 0..60 {
                    bench.frame();
                }
                bench.wheel(4.0);
                bench.frame();
                assert!(bench.click(300.0, y));
                bench.frame();
                assert!(bench.typed(ch));
                assert!(
                    matches!(bench.view.kept_view, Some(Kept::Edit(..))) && bench.view.caret_snap,
                    "the view of the edit is kept and the snap is owed"
                );
                if reloaded {
                    bench.reload(bench.text.clone());
                    assert!(
                        matches!(bench.view.kept_view, Some(Kept::Edit(..)))
                            && bench.view.caret_snap,
                        "{ch:?}: the reload keeps both"
                    );
                }
                bench.settle(REST);
                assert_eq!(
                    bench.caret_row_shown(true),
                    Ok(()),
                    "{ch:?}, reloaded {reloaded}"
                );
                ends.push(bench.view.scroll_y);
            }
            assert_eq!(ends[0], ends[1], "{ch:?}: the reload changes nothing");
        }
    }

    /// The seat of the caret's line has landed and the snap waits for
    /// the end of the measure, nothing beside it: after a reload the
    /// snap is still owed, and the caret's row is in the view at rest.
    #[test]
    fn a_reload_keeps_the_snap_owed_alone() {
        let mut bench = Bench::new(numbered(LINES), true, 3);
        bench.frame();
        bench.go_to(300);
        bench.frame();
        assert!(bench.letter());
        let mut frames = 0;
        while bench.view.pending_row.is_some() || bench.view.caret_seat.is_none() {
            bench.frame();
            frames += 1;
            assert!(frames < 1000, "the seat does not land");
        }
        assert!(
            bench.pass_active() && bench.view.caret_snap && bench.view.kept_view.is_none(),
            "the snap alone is owed, while the file is measured"
        );
        bench.reload(bench.text.clone());
        assert!(bench.view.caret_snap, "the reload keeps the snap");
        bench.settle(REST);
        assert_eq!(bench.caret_row_shown(true), Ok(()));
    }

    /// The editor of a text file is left while the snap waits beside
    /// the seat it made. The view owed to the caret ends with the
    /// caret, and a reload while reading keeps the view.
    #[test]
    fn a_reload_after_the_editor_is_left_keeps_the_view() {
        let mut bench = Bench::new(numbered(LINES), true, 3);
        bench.frame();
        bench.go_to(300);
        bench.frame();
        assert!(bench.letter());
        let mut frames = 0;
        while bench.view.pending_row.is_some() || bench.view.caret_seat.is_none() {
            bench.frame();
            frames += 1;
            assert!(frames < 1000, "the seat does not land");
        }
        assert!(bench.pass_active(), "the file is still measured");
        bench.leave();
        bench.settle(REST);
        let view = bench.view.scroll_y;
        assert!(view > 0.0, "the view is on the line of the letter");
        bench.reload(bench.text.clone());
        bench.settle(REST);
        assert_eq!(bench.view.scroll_y, view, "the view the reader had");
    }

    #[test]
    fn a_kept_view_that_waits_comes_back_after_a_reload() {
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.settle(REST);
        bench.wheel(40.0);
        bench.frame();
        let top = bench.top_row();
        assert!(top > 50, "the wheel went down the file, to row {top}");
        bench.zoom(1.5);
        bench.frame();
        assert!(bench.view.kept_view.is_some(), "the view is kept");
        bench.reload(grown());
        bench.settle(REST);
        assert_eq!(bench.top_row(), top);
    }

    /// A zoom step or a new width made while the distance a reload
    /// kept still waits: the view ends where it ends in the file
    /// measured whole at each frame, where the reload lands at once
    /// and the step keeps a place read in the layout. The distance
    /// alone is counted in the rows of before the step. `text` is what
    /// the reload reads from disk.
    fn step_after_a_reload(text: fn() -> String) {
        for editing in [false, true] {
            for step in [Act::Zoom(1), Act::Width(true)] {
                let what = format!("editing {editing}, {step:?}");
                let ends = |pace: usize| {
                    let mut bench = Bench::new(numbered(LINES), editing, pace);
                    bench.frame();
                    for act in [Act::GoTo(60), Act::Frames(5)] {
                        bench.act(act);
                        bench.frame();
                    }
                    bench.reload(text());
                    bench.frame();
                    let kept = bench.view.kept_view;
                    bench.act(step);
                    bench.frame();
                    bench.settle(REST);
                    assert!(!bench.view.waits(), "{what}, pace {pace}: nothing waits");
                    (bench.view.scroll_y, bench.top_row(), kept)
                };
                let (whole, row, _) = ends(usize::MAX);
                assert!(row > 20, "{what}: the view went down the file, to {row}");
                // At a slower pace the go to line still waits at the
                // reload, and no distance is kept.
                for pace in [15, 31] {
                    let (scroll, _, kept) = ends(pace);
                    assert!(
                        matches!(kept, Some(Kept::Distance(..))),
                        "{what}, pace {pace}: a distance is kept, {kept:?}"
                    );
                    assert_eq!(scroll, whole, "{what}, pace {pace}");
                }
            }
        }
    }

    #[test]
    fn a_step_after_a_reload_keeps_the_place_of_the_view() {
        step_after_a_reload(|| numbered(LINES));
    }

    /// The same when the file grew on disk, as a log does: the lines
    /// above the view are those of before.
    #[test]
    fn a_step_after_a_reload_of_a_text_that_grew_keeps_the_place_of_the_view() {
        step_after_a_reload(grown);
    }

    /// A text cut short under the view, then a zoom step or a new
    /// width while the distance waits: the place read before the
    /// reload is past the end of the text, and the view ends inside
    /// the text with nothing left to wait for.
    #[test]
    fn a_step_after_a_reload_of_a_text_cut_short_leaves_the_view_inside_the_text() {
        for editing in [false, true] {
            for step in [Act::Zoom(1), Act::Width(true)] {
                let mut bench = Bench::new(numbered(LINES), editing, 3);
                bench.settle(REST);
                bench.go_to(300);
                bench.settle(REST);
                bench.reload(numbered(40));
                bench.frame();
                bench.act(step);
                bench.frame();
                bench.settle(REST);
                let what = format!("editing {editing}, {step:?}");
                assert_eq!(bench.bounds(), Ok(()), "{what}");
                assert!(!bench.view.waits(), "{what}: nothing waits");
            }
        }
    }

    /// A reload alone gives the view back at its scroll, to the pixel,
    /// at each pace, with the caret on a lower row of a line that
    /// wraps: the distance lands, and the place read beside it is for
    /// a new layout alone.
    #[test]
    fn a_reload_alone_lands_at_its_scroll() {
        for editing in [false, true] {
            for pace in [3, 31, usize::MAX] {
                let mut bench = Bench::new(numbered(LINES), editing, pace);
                bench.settle(REST);
                bench.go_to(203);
                bench.settle(REST);
                let row_h = bench.row_h();
                if editing {
                    assert!(
                        bench.click(40.0, 100.0 + 1.5 * row_h),
                        "a click in the text"
                    );
                    assert!(
                        bench.caret_line_wraps(),
                        "the caret is on a line that wraps"
                    );
                }
                bench.wheel(1.0);
                bench.frame();
                let scroll = bench.view.scroll_y;
                assert!(scroll > 0.0, "the view is down the file");
                bench.reload(numbered(LINES));
                bench.settle(REST);
                assert_eq!(
                    bench.view.scroll_y, scroll,
                    "editing {editing}, pace {pace}"
                );
            }
        }
    }

    /// A second reload while the distance of the first still waits:
    /// the distance stays, with its place, and lands to the pixel. The
    /// pass of a file opened again has the rows of the distance.
    #[test]
    fn a_second_reload_keeps_the_distance_and_its_place() {
        for editing in [false, true] {
            let mut bench = Bench::new(numbered(LINES), editing, 3);
            bench.settle(REST);
            bench.go_to(200);
            bench.settle(REST);
            let scroll = bench.view.scroll_y;
            bench.reload(numbered(LINES));
            bench.frame();
            let kept = bench.view.kept_view;
            let read = match kept {
                Some(Kept::Distance(_, Some(Stood::Caret(..)))) => editing,
                Some(Kept::Distance(_, Some(Stood::Top(_)))) => !editing,
                _ => false,
            };
            assert!(
                read,
                "editing {editing}: a distance with its place, {kept:?}"
            );
            bench.reload(numbered(LINES));
            bench.frame();
            assert_eq!(bench.view.kept_view, kept, "editing {editing}");
            bench.settle(REST);
            assert_eq!(bench.view.scroll_y, scroll, "editing {editing}");
        }
    }

    /// The place a reload read is for the view and the caret the
    /// reload gave back. A scroll or a caret that changed before the
    /// pass of the file opened again starts has another place: the
    /// distance is kept alone. The wheel drops the place at once.
    #[test]
    fn the_place_of_a_reload_is_dropped_when_the_view_or_the_caret_moved() {
        for moved in 0..4 {
            let mut bench = Bench::new(numbered(LINES), true, 3);
            bench.settle(REST);
            bench.go_to(200);
            bench.settle(REST);
            bench.reload(numbered(LINES));
            assert!(bench.view.reload_stood.is_some(), "the reload read a place");
            match moved {
                0 => {}
                1 => bench.view.scroll_y += 33.0,
                2 => bench.caret = Some(Caret::at(bench.line_start(201))),
                _ => {
                    bench.wheel(1.0);
                    assert_eq!(bench.view.reload_stood, None, "the wheel drops it");
                }
            }
            bench.frame();
            let kept = bench.view.kept_view;
            assert_eq!(bench.view.reload_stood, None, "case {moved}: taken");
            let with_place = matches!(kept, Some(Kept::Distance(_, Some(Stood::Caret(..)))));
            let alone = matches!(kept, Some(Kept::Distance(_, None)));
            // With no layout the wheel leaves the view at the top of
            // the file, where no distance is kept.
            let right = match moved {
                0 => with_place,
                3 => kept.is_none(),
                _ => alone,
            };
            assert!(right, "case {moved}: {kept:?}");
        }
    }

    /// A caret's height is a place only while the editor has its
    /// caret after the reload. A file that comes back read has no
    /// caret to land it: its place is the top place read beside the
    /// height, and with none the distance is kept alone.
    #[test]
    fn a_caret_s_height_read_by_a_reload_needs_the_editor_after_it() {
        let mut bench = Bench::new(numbered(LINES), false, usize::MAX);
        bench.settle(REST);
        bench.wheel(10.0);
        bench.frame();
        let scroll = bench.view.scroll_y;
        let lay = bench.lay.as_ref().expect("a layout");
        let top = scroll::TopPlace::of(lay, &bench.doc, scroll).expect("a place");
        let cases = [
            (Stood::Caret(66.0, None), None),
            (Stood::Caret(66.0, Some(top)), Some(Stood::Top(top))),
            (Stood::Top(top), Some(Stood::Top(top))),
        ];
        for (stood, waits) in cases {
            let (view, mut page) = bench.page();
            view.after_reload(&mut page, Reload::Scroll(scroll, Some(stood)));
            assert_eq!(
                bench.view.reload_stood,
                waits.map(|place| (scroll, None, place)),
                "{stood:?}"
            );
        }
    }

    /// A layout dropped with no reload, as a summary opened drops it,
    /// keeps the distance alone.
    #[test]
    fn a_layout_dropped_with_no_reload_keeps_a_distance_alone() {
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.settle(REST);
        bench.wheel(40.0);
        bench.frame();
        bench.restart();
        bench.frame();
        let kept = bench.view.kept_view;
        assert!(matches!(kept, Some(Kept::Distance(_, None))), "{kept:?}");
    }

    /// What a change of the page's rows asks before it drops the
    /// layout (`keep_view`): the place beside a distance, when the
    /// layout of the pass under way is in the page. With no layout the
    /// pass that starts is the one of a file opened again, and the
    /// distance stays.
    #[test]
    fn a_new_layout_takes_the_place_beside_a_distance() {
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.settle(REST);
        bench.wheel(40.0);
        bench.frame();
        bench.reload(numbered(LINES));
        bench.frame();
        let kept = bench.view.kept_view;
        let Some(Kept::Distance(_, Some(stood))) = kept else {
            panic!("a distance with its place, {kept:?}");
        };
        {
            let (view, page) = bench.page();
            view.keep_view(&page);
        }
        assert_eq!(bench.view.kept_view, Some(stood.kept()));
        bench.view.kept_view = kept;
        bench.lay = None;
        {
            let (view, page) = bench.page();
            view.keep_view(&page);
        }
        assert_eq!(bench.view.kept_view, kept);
    }

    /// The view of an edit has a place beside its distance, as a
    /// reload's distance has: the caret's height, and the top place
    /// once the editor is left. A change of the page's rows takes the
    /// place when the layout of the pass under way is in the page, and
    /// a zoom step takes it with no layout too. With no layout, as at
    /// the pass the edit starts, the distance stays.
    #[test]
    fn a_new_layout_takes_the_place_beside_the_view_of_an_edit() {
        for left in [false, true] {
            let mut bench = Bench::new(numbered(LINES), true, 3);
            bench.settle(REST);
            bench.go_to(200);
            bench.settle(REST);
            let scroll = bench.view.scroll_y;
            let top = {
                let lay = bench.lay.as_ref().expect("a layout");
                scroll::TopPlace::of(lay, &bench.doc, scroll).expect("a place")
            };
            let (below, _) = bench.caret_below();
            assert!(bench.letter());
            let edit = Kept::Edit(scroll, Some(Stood::Caret(below, Some(top))));
            assert_eq!(bench.view.kept_view, Some(edit), "left {left}");
            // The pass the edit starts finds no layout.
            bench.frame();
            assert_eq!(bench.view.kept_view, Some(edit), "left {left}");
            if left {
                bench.leave();
                assert_eq!(bench.view.kept_view, Some(edit), "the distance stays");
            }
            let place = if left {
                Kept::Top(top)
            } else {
                Kept::Caret(below)
            };
            {
                let (view, page) = bench.page();
                view.keep_view(&page);
            }
            assert_eq!(bench.view.kept_view, Some(place), "left {left}");
            bench.view.kept_view = Some(edit);
            bench.lay = None;
            {
                let (view, page) = bench.page();
                view.keep_view(&page);
            }
            let waits = if left {
                Kept::Edit(scroll, Some(Stood::Top(top)))
            } else {
                edit
            };
            assert_eq!(bench.view.kept_view, Some(waits), "left {left}, no layout");
            bench.view.kept_view = Some(edit);
            {
                let (view, page) = bench.page();
                view.zoom_step(&page, 1.25);
            }
            assert_eq!(
                bench.view.kept_view,
                Some(place),
                "left {left}, a zoom step"
            );
        }
    }

    /// A step in the editor keeps the caret's row at its height
    /// (`Kept::Caret`). The editor left before the measure reaches the
    /// row takes the caret with it, and the row is seated at that
    /// height: the view ends where it ends with the editor open. A
    /// zoom step keeps its place at once, so the editor can be left
    /// in its frame; a new width and a step of the spacing keep
    /// theirs in the next frame. The lines: near the top, in the
    /// middle, one that wraps, the last but one.
    #[test]
    fn a_step_then_the_editor_left_ends_where_the_editor_open_ends() {
        let steps = [
            (Act::Zoom(1), 0),
            (Act::Zoom(1), 1),
            (Act::Zoom(1), 4),
            (Act::Width(true), 1),
            (Act::Width(true), 4),
            (Act::Spacing(0), 1),
            (Act::Spacing(2), 4),
        ];
        for (line, pace) in [(30, 3), (200, 9), (203, 9), (399, 31)] {
            for (step, frames) in steps {
                let said = format!("line {line}, pace {pace}, {step:?}, {frames} frames");
                let ends = |leaves: bool| {
                    let mut bench = Bench::new(numbered(LINES), true, pace);
                    bench.settle(REST);
                    bench.go_to(line);
                    bench.settle(REST);
                    bench.act(step);
                    for _ in 0..frames {
                        bench.frame();
                    }
                    let kept = bench.view.kept_view;
                    assert!(
                        matches!(kept, Some(Kept::Caret(_))),
                        "{said}: the caret's height waits, {kept:?}"
                    );
                    if leaves {
                        bench.leave();
                    }
                    bench.settle(REST);
                    assert!(!bench.view.waits(), "{said}: nothing waits");
                    (bench.view.scroll_y, bench.top_row())
                };
                let (open, row) = ends(false);
                assert!(row + 8 > line, "{said}: the view is at the line, row {row}");
                assert_eq!(ends(true), (open, row), "{said}");
            }
        }
    }

    /// The same in typewriter mode, where the row stood at the middle
    /// of the view: away from the end of the file, the view ends where
    /// it ends with the editor open.
    #[test]
    fn a_step_then_the_editor_left_keeps_the_row_of_typewriter_mode() {
        let ends = |leaves: bool| {
            let mut bench = typewriter(LINES, 3);
            bench.settle(REST);
            bench.go_to(200);
            bench.settle(REST);
            bench.zoom(1.25);
            bench.frame();
            assert!(matches!(bench.view.kept_view, Some(Kept::Caret(_))));
            if leaves {
                bench.leave();
            }
            bench.settle(REST);
            (bench.view.scroll_y, bench.top_row())
        };
        let (open, row) = ends(false);
        assert!(row > 190, "the view is at the line, row {row}");
        assert_eq!(ends(true), (open, row));
    }

    /// The editor left while the caret's height waits, then opened
    /// again during the measure: the seat is where the reader stands,
    /// and the caret comes back on its line.
    #[test]
    fn the_editor_opened_again_after_a_step_has_its_caret_on_its_line() {
        let mut bench = Bench::new(numbered(LINES), true, 3);
        bench.settle(REST);
        bench.go_to(200);
        bench.settle(REST);
        let caret = bench.caret.map(|caret| caret.offset);
        bench.zoom(1.25);
        bench.frame();
        bench.leave();
        bench.frame();
        assert!(bench.pass_active(), "the file is still measured");
        bench.enter();
        assert_eq!(bench.caret.map(|caret| caret.offset), caret);
        bench.settle(REST);
        assert_eq!(bench.caret_row_shown(true), Ok(()));
    }

    /// In the editor a reload reads the caret's height, and the top
    /// place of the view beside it. The editor left while the distance
    /// waits takes the caret with it: a zoom step or a new width then
    /// keeps the top place, as a step does while reading, and the
    /// view ends where it ends in the file measured whole.
    #[test]
    fn a_step_after_a_reload_and_the_editor_left_keeps_the_top_of_the_view() {
        for step in [Act::Zoom(1), Act::Width(true)] {
            let ends = |pace: usize| {
                let mut bench = Bench::new(numbered(LINES), true, pace);
                bench.settle(REST);
                bench.go_to(200);
                bench.settle(REST);
                bench.reload(numbered(LINES));
                bench.frame();
                bench.leave();
                bench.act(step);
                bench.frame();
                let kept = bench.view.kept_view;
                assert!(
                    pace == usize::MAX || matches!(kept, Some(Kept::Top(_))),
                    "{step:?}: the top place, {kept:?}"
                );
                bench.settle(REST);
                assert!(!bench.view.waits(), "{step:?}: nothing waits");
                (bench.view.scroll_y, bench.top_row())
            };
            let (whole, row) = ends(usize::MAX);
            assert!(row > 100, "{step:?}: the view is down the file, at {row}");
            assert_eq!(ends(3), (whole, row), "{step:?}");
        }
    }

    /// The same with the editor left before the first frame of the
    /// reload, where the place still waits for its pass
    /// (`reload_stood`), and with no layout in the page at the zoom
    /// step, after a second reload. Each ends where the same keys end
    /// while reading.
    #[test]
    fn a_place_read_for_a_caret_serves_the_reader_once_the_editor_is_left() {
        for second in [false, true] {
            let ends = |editing: bool| {
                let mut bench = Bench::new(numbered(LINES), editing, 3);
                bench.settle(REST);
                bench.go_to(200);
                bench.settle(REST);
                bench.reload(numbered(LINES));
                if second {
                    bench.frame();
                    bench.reload(numbered(LINES));
                }
                if editing {
                    bench.leave();
                }
                if !second {
                    bench.frame();
                }
                bench.zoom(1.25);
                let kept = bench.view.kept_view;
                assert!(
                    matches!(kept, Some(Kept::Top(_))),
                    "editing {editing}, second {second}: the top place, {kept:?}"
                );
                bench.settle(REST);
                (bench.view.scroll_y, bench.top_row())
            };
            let (read, row) = ends(false);
            assert!(row > 100, "second {second}: down the file, at {row}");
            assert_eq!(ends(true), (read, row), "second {second}");
        }
    }

    #[test]
    fn what_waits_in_a_text_cut_short_leaves_the_view_inside_the_text() {
        // A drop of the thumb, a kept view and the end, each with the
        // text cut to a tenth under it.
        for what in 0..3 {
            let mut bench = Bench::new(numbered(LINES), false, 3);
            match what {
                0 => {
                    bench.frame();
                    bench.thumb(0.8);
                }
                1 => {
                    bench.settle(REST);
                    bench.wheel(60.0);
                    bench.frame();
                    bench.zoom(1.5);
                }
                _ => {
                    bench.frame();
                    bench.go_edge(true);
                }
            }
            bench.frame();
            bench.reload(numbered(40));
            bench.settle(REST);
            assert_eq!(bench.bounds(), Ok(()), "case {what}");
            assert!(!bench.view.waits(), "case {what}: nothing waits");
        }
    }

    #[test]
    fn a_reload_of_a_text_cut_short_under_the_view_shows_its_end() {
        for editing in [false, true] {
            let mut bench = Bench::new(numbered(LINES), editing, 3);
            bench.settle(REST);
            bench.wheel(100.0);
            bench.frame();
            assert!(bench.top_row() > 200, "the wheel went down the file");
            bench.reload(numbered(100));
            bench.settle(REST);
            assert_eq!(
                bench.view.scroll_y,
                bench.end_scroll(),
                "editing {editing}: the view is not at the end of the shorter text"
            );
            // The same file measured in one frame.
            let mut whole = Bench::new(numbered(LINES), editing, usize::MAX);
            whole.settle(REST);
            whole.wheel(100.0);
            whole.frame();
            whole.reload(numbered(100));
            whole.settle(REST);
            assert_eq!(
                bench.view.scroll_y, whole.view.scroll_y,
                "editing {editing}"
            );
        }
    }

    #[test]
    fn a_reload_keeps_the_steps_and_the_request_beside_them() {
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.settle(REST);
        bench.go_to(300);
        bench.settle(REST);
        bench.zoom(1.5);
        bench.frame();
        assert!(!bench.back(), "the step waits for the measure");
        bench.reload(grown());
        assert_eq!(bench.view.steps_held, -1, "the step still waits");
        bench.settle(REST);
        assert_eq!(bench.top_row(), 0, "the step back was made");
    }

    #[test]
    fn the_place_that_waits_is_named_for_the_search() {
        let offset = |bench: &mut Bench| {
            let (view, page) = bench.page();
            view.waiting_offset(&page, None)
        };
        // Nothing waits in a measured file.
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.settle(REST);
        assert_eq!(offset(&mut bench), None);
        // A kept view names the line at its top.
        bench.wheel(40.0);
        bench.frame();
        let top = scroll::top_offset(
            bench.lay.as_ref().expect("a layout"),
            &bench.doc,
            bench.view.scroll_y,
        );
        bench.zoom(1.5);
        bench.frame();
        assert_eq!(offset(&mut bench), Some(top));
        // A jump names its line.
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.frame();
        bench.go_to(300);
        bench.frame();
        assert_eq!(offset(&mut bench), Some(bench.line_start(300)));
        // With no picture of the end, the end names the start of the
        // last lines that fill a view.
        bench.go_edge(true);
        bench.frame();
        let rows = (bench.view_h / bench.row_h()) as usize;
        let tail = bench.line_start(LINES - rows + 1);
        assert_eq!(offset(&mut bench), Some(tail));
        // In the editor a kept view names the caret.
        let mut bench = editor_at_200();
        let caret = bench.caret.expect("a caret").offset;
        bench.zoom(1.5);
        bench.frame();
        assert_eq!(offset(&mut bench), Some(caret));
    }

    /// The line a query of `line` finds first from `offset`, counted
    /// from one: each line of the bench's file has the word once, at
    /// its start.
    fn line_from(text: &str, offset: usize) -> usize {
        let found = offset + text[offset..].find("line").expect("a line");
        text[..found].matches('\n').count() + 1
    }

    /// A distance has a place beside it, a reload's and the view of an
    /// edit once the editor is left, and a query typed while it waits
    /// is looked for from that place, as from a kept top: the match is
    /// the one a measured file takes, and the view comes back where it
    /// was (the hunt of Task 577, claim A2). Looked for from the
    /// clamped view, the query showed a match near the top of the file
    /// and dropped the distance.
    #[test]
    fn a_query_typed_while_a_distance_waits_starts_from_its_place() {
        // A reload while reading.
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.settle(REST);
        bench.wheel(40.0);
        bench.frame();
        let stood = bench.view.scroll_y;
        let top = {
            let lay = bench.lay.as_ref().expect("a layout");
            scroll::TopPlace::of(lay, &bench.doc, stood).expect("a place")
        };
        bench.reload(numbered(LINES));
        bench.frame();
        let kept = bench.view.kept_view;
        assert!(
            matches!(kept, Some(Kept::Distance(_, Some(Stood::Top(_))))),
            "a distance with its place, {kept:?}"
        );
        bench.query("line");
        let line = line_from(&bench.text, top.offset);
        assert!(line > 50, "the view is far down the file, at line {line}");
        assert_eq!(bench.match_line(), Some(line), "a reload");
        assert_eq!(bench.view.kept_view, kept, "the query dropped the distance");
        bench.settle(REST);
        assert_eq!(bench.view.scroll_y, stood, "a reload");

        // A letter typed in view, then the editor left.
        let mut bench = Bench::new(numbered(LINES), true, 3);
        bench.settle(REST);
        bench.go_to(200);
        bench.settle(REST);
        let stood = bench.view.scroll_y;
        let top = {
            let lay = bench.lay.as_ref().expect("a layout");
            scroll::TopPlace::of(lay, &bench.doc, stood).expect("a place")
        };
        assert!(bench.letter());
        bench.frame();
        bench.leave();
        let kept = bench.view.kept_view;
        assert!(
            matches!(kept, Some(Kept::Edit(_, Some(_)))),
            "the view of an edit, {kept:?}"
        );
        bench.query("line");
        let line = line_from(&bench.text, top.offset);
        assert!(line > 50, "the view is far down the file, at line {line}");
        assert_eq!(bench.match_line(), Some(line), "an edit");
        assert!(
            matches!(bench.view.kept_view, Some(Kept::Edit(..))),
            "the query dropped the view of the edit"
        );
        bench.settle(REST);
        assert_eq!(bench.view.scroll_y, stood, "an edit");
    }

    /// The view of an edit keeps the height of the caret's row for a
    /// new layout that comes while it waits, and the row is the one
    /// the caret ends on. A line moved up with `Alt+Up` puts a line
    /// break after its caret, which moves no row of the caret's (the
    /// hunt of Task 577, claim A1): counted, that break landed the row
    /// one row lower than in the file measured whole.
    #[test]
    fn a_zoom_step_after_a_line_moved_up_ends_as_in_the_file_measured_whole() {
        for line in [34, 100, 300] {
            let ends = |pace: usize| {
                let mut bench = Bench::new(numbered(LINES), true, pace);
                bench.settle(REST);
                bench.go_to(line);
                bench.settle(REST);
                assert!(bench.moved_up(), "line {line}: the line is moved");
                bench.frame();
                let waits = matches!(bench.view.kept_view, Some(Kept::Edit(..)));
                assert_eq!(
                    waits,
                    pace != usize::MAX,
                    "line {line}, pace {pace}: the view of the edit at the step"
                );
                bench.act(Act::Zoom(1));
                bench.frame();
                bench.settle(REST);
                assert!(
                    !bench.view.waits(),
                    "line {line}, pace {pace}: nothing waits"
                );
                bench.view.scroll_y
            };
            let whole = ends(usize::MAX);
            for pace in [3, 9] {
                assert_eq!(ends(pace), whole, "line {line}, pace {pace}");
            }
        }
    }

    /// A file measured three lines a frame, in reading mode, with a
    /// jump to line 300 that waits: the measure has passed line 30.
    fn jump_waits() -> Bench {
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.frame();
        bench.go_to(300);
        for _ in 0..12 {
            bench.frame();
        }
        assert!(bench.view.waits(), "the jump waits");
        bench
    }

    /// Where the jump of `jump_waits` ends with nothing after it.
    fn jump_alone() -> DocY {
        let mut bench = jump_waits();
        bench.settle(REST);
        bench.view.scroll_y
    }

    #[test]
    fn a_query_whose_match_is_measured_shows_it_and_drops_a_jump_that_waits() {
        let mut bench = jump_waits();
        // No line after line 300 has the query: the first match of the
        // file is taken, which the measure has reached.
        bench.query("line 7 ");
        assert_eq!(bench.match_line(), Some(7));
        assert!(!bench.view.waits(), "the jump still waits");
        let shown = bench.view.scroll_y;
        bench.settle(REST);
        assert_eq!(bench.view.scroll_y, shown, "the view left the match");
    }

    #[test]
    fn enter_on_a_match_that_is_measured_shows_it_and_drops_a_jump_that_waits() {
        let mut bench = jump_waits();
        // The query is on lines 21, 91, 161, 231, 301 and 371: the
        // match from the jump is line 301, and a step from the last
        // match goes round to line 21, which is measured.
        bench.query("1 wraps");
        assert_eq!(bench.match_line(), Some(301));
        assert!(bench.view.waits(), "a match not measured dropped the jump");
        bench.current = bench.matches.len() - 1;
        bench.search_step();
        assert_eq!(bench.match_line(), Some(21));
        assert!(!bench.view.waits(), "the jump still waits");
        let shown = bench.view.scroll_y;
        assert!(shown > 0.0, "the view did not go to the match");
        bench.settle(REST);
        assert_eq!(bench.view.scroll_y, shown, "the view left the match");
    }

    #[test]
    fn a_query_whose_match_is_not_measured_keeps_a_jump_that_waits() {
        let mut bench = jump_waits();
        let before = bench.snapshot();
        bench.query("line 357 ");
        assert_eq!(bench.match_line(), Some(357));
        assert_eq!(bench.snapshot(), before, "the query moved the view");
        bench.settle(REST);
        assert_eq!(bench.view.scroll_y, jump_alone());
    }

    #[test]
    fn a_query_with_nothing_waiting_goes_as_far_as_the_measure() {
        // Today's answer, kept: with no request of the reader waiting,
        // a match the measure has not reached takes the view to the end
        // of the measured part.
        let mut bench = Bench::new(numbered(LINES), false, 3);
        bench.frame();
        bench.frame();
        bench.query("line 357 ");
        let lay = bench.lay.as_ref().expect("a layout");
        let end = (lay.height - DocY::from(bench.view_h)).max(0.0);
        assert!(bench.pass_active(), "the file is still measured");
        assert_eq!(bench.view.scroll_y, end);
    }

    #[test]
    fn enter_on_a_match_that_is_not_measured_keeps_a_jump_that_waits() {
        let mut bench = jump_waits();
        bench.query("1 wraps");
        assert_eq!(bench.match_line(), Some(301));
        let before = bench.snapshot();
        bench.search_step();
        assert_eq!(bench.match_line(), Some(371));
        assert_eq!(bench.snapshot(), before, "the step moved the view");
        bench.settle(REST);
        assert_eq!(bench.view.scroll_y, jump_alone());
    }

    #[test]
    fn a_query_whose_match_is_not_measured_keeps_a_step_back_that_waits() {
        // The view kept by the zoom step has landed, the file is still
        // measured, and the step back alone waits.
        let mut bench = stepped_back(true, 3, &[300], 1);
        while bench.view.waits() {
            bench.frame();
        }
        assert!(bench.pass_active(), "the file is still measured");
        assert_eq!(bench.view.steps_held, -1);
        let before = bench.view.scroll_y;
        bench.query("line 392 ");
        assert_eq!(bench.match_line(), Some(392));
        assert_eq!(bench.view.scroll_y, before, "the query moved the view");
        assert_eq!(bench.view.steps_held, -1, "the query dropped the step");
        bench.settle(REST);
        assert_eq!(bench.caret.map(|caret| caret.offset), Some(0));
    }

    /// `Ctrl+End` while reading, once more than a view is measured,
    /// then a query typed while the end waits, with its picture on
    /// screen. Answers the scroll, the scroll of the end, and the
    /// offset of the match taken.
    fn end_then_query(text: String, pace: usize, query: &str) -> (DocY, DocY, usize) {
        let mut bench = Bench::new(text, false, pace);
        for _ in 0..12 {
            bench.frame();
        }
        bench.go_edge(true);
        bench.frame();
        assert_eq!(bench.shown.is_some(), bench.pass_active());
        bench.query(query);
        bench.settle(REST);
        let m = bench.matches.get(bench.current).expect("a match");
        let at = caret::model_offset(&bench.doc, &m.ordered().0).expect("an offset");
        (bench.view.scroll_y, bench.end_scroll(), at)
    }

    /// The view ends at the end, on the match a measured file takes,
    /// the first of the last view.
    fn ends_at_the_end(text: String, query: &str) {
        let (scroll, end, at) = end_then_query(text.clone(), 3, query);
        assert_eq!(scroll, end, "the view left the end, for the match at {at}");
        let (_, measured_end, measured) = end_then_query(text, usize::MAX, query);
        assert_eq!(end, measured_end);
        assert_eq!(at, measured, "the match is not the one of a measured file");
    }

    #[test]
    fn a_query_typed_after_the_end_is_asked_stays_at_the_end() {
        ends_at_the_end(numbered(LINES), "line");
    }

    #[test]
    fn a_query_typed_after_the_end_is_asked_stays_at_the_end_of_one_long_line() {
        let text: String = (0..12_000).map(|n| format!("word{n} ")).collect();
        ends_at_the_end(text, "word");
    }

    #[test]
    fn a_query_typed_after_the_end_is_asked_stays_at_the_end_of_lines_that_wrap() {
        let text: String = (1..=300)
            .map(|n| format!("line {n} {}\n", "wraps and goes on ".repeat(4)))
            .collect();
        ends_at_the_end(text, "wraps");
    }

    #[test]
    fn a_query_typed_after_the_end_of_a_text_that_ends_with_blank_lines_goes_round() {
        // No match is in the last view, which is blank: the first
        // match of the file is taken, as in a measured file.
        // Twelve blank lines are more than a view of the bench, and
        // fewer than the rows of its picture, which holds text too.
        let text = numbered(LINES) + &"\n".repeat(12);
        let (scroll, _, at) = end_then_query(text.clone(), 3, "line");
        let (measured_scroll, _, measured) = end_then_query(text, usize::MAX, "line");
        assert_eq!((scroll, at), (measured_scroll, measured));
        assert_eq!(at, 0);
    }

    #[test]
    fn the_last_lines_of_a_text_start_where_a_view_of_them_starts() {
        let text = "one\ntwo\nthree\n";
        assert_eq!(tail_start(text, 1), 8);
        assert_eq!(tail_start(text, 2), 4);
        assert_eq!(tail_start(text, 3), 0);
        // Fewer lines than rows, a text with no final line break, a
        // text of one line and an empty text.
        assert_eq!(tail_start(text, 9), 0);
        assert_eq!(tail_start("one\ntwo", 1), 4);
        assert_eq!(tail_start("one", 1), 0);
        assert_eq!(tail_start("", 4), 0);
        // No row at all is taken as one.
        assert_eq!(tail_start(text, 0), 8);
        // A blank line at the end is a line.
        assert_eq!(tail_start("one\n\n", 1), 4);
    }

    #[test]
    fn a_place_goes_to_its_line_in_another_text() {
        let place = |offset| Place {
            offset,
            below: 12.0,
            line: true,
        };
        let moved = |old: &str, new: &str, offset| LinePlace::of(old, place(offset)).place(new);
        // The same text.
        assert_eq!(moved("ab\ncd\nef", "ab\ncd\nef", 4), place(4));
        // Lines written above: the same line number, on another text.
        assert_eq!(moved("ab\ncd\nef", "x\ny\nab\ncd\nef", 4), place(3));
        assert_eq!(moved("ab\ncd\nef", "x\nyz\nab\ncd\nef", 4), place(3));
        // A text with fewer lines: the last one, and the row after a
        // final line break as the go to field counts it.
        assert_eq!(moved("ab\ncd\nef", "ab", 7), place(1));
        assert_eq!(moved("ab\ncd\nef", "ab\n", 7), place(3));
        assert_eq!(moved("ab\ncd\nef", "", 7), place(0));
        // A shorter line: its end. CRLF: the break is not a place.
        assert_eq!(moved("ab\ncdef\n", "ab\nc\n", 7), place(4));
        assert_eq!(moved("ab\r\ncd\r\n", "ab\r\ncd\r\n", 5), place(5));
        // A character of several bytes under the column.
        assert_eq!(moved("ab\ncdef", "ab\n\u{e9}\u{e9}f", 6), place(5));
        assert_eq!(moved("ab\ncdef", "ab\n\u{e9}\u{e9}f", 4), place(3));
        // An offset past the end of the text it was taken from.
        assert_eq!(moved("ab\ncd", "ab\ncd\nef", 99), place(5));
        // The height under the top of the view and the kind are kept.
        let kept = LinePlace::of("ab", Place::top(1)).place("ab");
        assert_eq!(kept, Place::top(1));
    }

    #[test]
    fn a_letter_stays_in_view_after_a_new_measure() {
        for how in AGAIN {
            // Typed in view.
            let mut bench = editor_at_200();
            bench.letter();
            bench.frame();
            bench.again(how);
            bench.settle(REST);
            assert_eq!(bench.caret_row_shown(true), Ok(()), "{how:?}, in view");
            // Typed with the caret out of view.
            let mut bench = editor_at_200();
            bench.wheel(-40.0);
            bench.frame();
            bench.letter();
            bench.frame();
            bench.again(how);
            bench.settle(REST);
            assert_eq!(bench.caret_row_shown(true), Ok(()), "{how:?}, out of view");
        }
    }

    /// Jumps to the lines of `jumps`, each one landed, then a zoom step
    /// that starts the measure again, a frame, and `steps` steps back.
    /// Answers the bench while the file is still measured.
    fn stepped_back(editing: bool, pace: usize, jumps: &[usize], steps: usize) -> Bench {
        let mut bench = Bench::new(numbered(LINES), editing, pace);
        bench.frame();
        for &line in jumps {
            bench.go_to(line);
            bench.settle(REST);
        }
        bench.zoom(1.25);
        bench.frame();
        for _ in 0..steps {
            bench.back();
        }
        bench
    }

    #[test]
    fn a_step_back_during_the_measure_ends_where_it_ends_in_a_measured_file() {
        for editing in [false, true] {
            for (jumps, steps) in [(&[300][..], 1), (&[100, 200, 300][..], 2)] {
                let ends = |pace: usize| {
                    let mut bench = stepped_back(editing, pace, jumps, steps);
                    bench.settle(REST);
                    (bench.view.scroll_y, bench.caret.map(|caret| caret.offset))
                };
                assert_eq!(
                    ends(3),
                    ends(usize::MAX),
                    "editing {editing}, jumps {jumps:?}, {steps} steps back"
                );
            }
        }
    }

    #[test]
    fn the_steps_after_a_step_into_a_folded_section_are_made() {
        let ends = |pace: usize| {
            let mut bench = Bench::new(numbered(LINES), false, pace);
            bench.frame();
            for line in [100, 200, 300] {
                bench.go_to(line);
                bench.settle(REST);
                if line == 200 {
                    bench.folded = bench.here().map(|place| place.offset);
                }
            }
            bench.zoom(1.25);
            bench.frame();
            bench.back();
            bench.back();
            // The section opened starts a measure, after the first.
            for _ in 0..3 {
                bench.settle(REST);
            }
            assert_eq!(bench.folded, None, "no step went to the folded section");
            bench.view.scroll_y
        };
        assert_eq!(ends(3), ends(usize::MAX));
    }

    #[test]
    fn a_step_back_during_the_measure_waits_for_its_end() {
        let mut bench = stepped_back(true, 3, &[300], 1);
        let at_300 = bench.line_start(300);
        for _ in 0..5 {
            bench.frame();
            assert!(bench.pass_active(), "the file is still measured");
            assert_eq!(
                bench.caret.map(|caret| caret.offset),
                Some(at_300),
                "the step was made before the measure ended"
            );
        }
        bench.settle(REST);
        assert_eq!(bench.caret.map(|caret| caret.offset), Some(0));
        assert_eq!(bench.caret_row_shown(true), Ok(()));
    }

    #[test]
    fn the_wheel_drops_a_step_back_that_waits() {
        let mut bench = stepped_back(true, 3, &[300], 1);
        for _ in 0..10 {
            bench.frame();
        }
        bench.wheel(2.0);
        bench.frame();
        let left = bench.view.scroll_y;
        bench.settle(REST);
        assert_eq!(
            bench.view.scroll_y, left,
            "the step back moved the view after the wheel"
        );
        let at_300 = bench.line_start(300);
        assert_eq!(bench.caret.map(|caret| caret.offset), Some(at_300));
    }

    #[test]
    fn a_letter_drops_a_step_back_that_waits() {
        let mut bench = stepped_back(true, 3, &[300], 1);
        bench.frame();
        bench.letter();
        bench.settle(REST);
        let after = bench.line_start(300) + 1;
        assert_eq!(bench.caret.map(|caret| caret.offset), Some(after));
        assert_eq!(bench.caret_row_shown(true), Ok(()));
    }

    #[test]
    fn the_editor_opened_or_left_keeps_the_steps_that_wait() {
        let mut view = View {
            steps_held: -2,
            kept_view: Some(Kept::Distance(40.0, None)),
            ..View::default()
        };
        view.drop_waits_keep_steps();
        assert_eq!((view.steps_held, view.kept_view), (-2, None));
        view.drop_waits();
        assert_eq!(view.steps_held, 0);
    }

    /// The caret a click at `x`, `y` of the view gives in `text`
    /// measured whole, its view showing the row of `anchor` at `height`
    /// under its top, as the picture does: what a click on that
    /// picture must give.
    fn whole_click(text: &str, anchor: usize, height: DocY, x: f32, y: f32) -> usize {
        let mut whole = Bench::new(text.to_string(), true, usize::MAX);
        whole.frame();
        let lay = whole.lay.as_ref().expect("a layout");
        let row = row_y(lay, &whole.doc, anchor).expect("the row of the anchor");
        let top = scroll::frame_offset((row - height).max(0.0));
        // The layout holds the rows around the view: the view goes
        // there first, and a frame brings its rows.
        whole.view.scroll_y = top;
        whole.frame();
        assert_eq!(whole.view.scroll_y, top, "the whole file shows the place");
        assert!(
            whole.click(x, y),
            "a click places a caret in the whole file"
        );
        whole.caret.expect("a caret").offset
    }

    /// The places of a view the tests click at.
    const POINTS: [(f32, f32); 3] = [(40.0, 100.0), (150.0, 30.0), (300.0, 150.0)];

    /// Clicks at `points` of a view that shows a picture, each on a
    /// bench `ready` made: the caret is the one the file measured
    /// whole gives, and once the measure has ended the caret's row is
    /// at the height the click found it, within a pixel.
    fn clicks_on_a_picture(text: &str, points: &[(f32, f32)], ready: impl Fn() -> Bench) {
        for &(x, y) in points {
            let mut bench = ready();
            assert!(bench.pass_active(), "the file is still measured");
            let wanted = bench.wanted.expect("the frame shows a picture");
            let picture = bench.picture().expect("a picture");
            let row_h = bench.row_h();
            let top = wanted_scroll(&wanted, &picture.lay, &picture.doc, bench.view_h, row_h)
                .expect("a place");
            let anchor = match wanted {
                Wanted::Row(place) | Wanted::Offset(place) => place.offset,
                Wanted::Top(place) => place.offset,
                Wanted::Caret(offset, _) => offset,
                Wanted::Bottom => text.len(),
            };
            let height = row_y(&picture.lay, &picture.doc, anchor).expect("its row") - top;
            assert!(bench.click(x, y), "a click places a caret");
            let caret = bench.caret.expect("a caret").offset;
            assert_eq!(
                caret,
                whole_click(text, anchor, height, x, y),
                "a click at {x}, {y} on the picture of {wanted:?}"
            );
            let found = row_y(&picture.lay, &picture.doc, caret).expect("the caret's row") - top;
            bench.settle(REST);
            let lay = bench.lay.as_ref().expect("a layout");
            let rests =
                row_y(lay, &bench.doc, caret).expect("the caret's row") - bench.view.scroll_y;
            assert!(
                (rests - found).abs() <= 1.0,
                "the click at {x}, {y} found its row {found} under the top, and it rests at {rests}"
            );
        }
    }

    /// A click on the picture of a jump that waits puts the
    /// caret under the pointer.
    #[test]
    fn a_click_on_the_picture_of_a_jump_lands_under_the_pointer() {
        let text = numbered(LINES);
        clicks_on_a_picture(&text, &POINTS, || {
            let mut bench = Bench::new(text.clone(), true, 3);
            bench.frame();
            bench.go_to(300);
            for _ in 0..4 {
                bench.frame();
            }
            bench
        });
    }

    /// After a click on a picture the frames still show the
    /// picture, where the click found it, so that a second press is
    /// read on it too: a double click places the caret twice at one
    /// place.
    #[test]
    fn the_picture_stays_after_a_click_on_it() {
        let text = numbered(LINES);
        let top = |wanted: &Wanted| {
            let mut whole = Bench::new(text.clone(), true, usize::MAX);
            whole.frame();
            let row_h = whole.row_h();
            let lay = whole.lay.as_ref().expect("a layout");
            wanted_scroll(wanted, lay, &whole.doc, whole.view_h, row_h).expect("a place")
        };
        let mut bench = Bench::new(text.clone(), true, 3);
        bench.frame();
        bench.go_to(300);
        for _ in 0..4 {
            bench.frame();
        }
        let found = top(&bench.wanted.expect("the frame shows a picture"));
        assert!(bench.click(150.0, 30.0));
        let caret = bench.caret.expect("a caret").offset;
        for _ in 0..3 {
            bench.frame();
            assert!(bench.pass_active(), "the file is still measured");
            let shown = bench.wanted.expect("the frame still shows a picture");
            assert_eq!(top(&shown), found, "the picture moved after the click");
            assert!(bench.click(150.0, 30.0));
            assert_eq!(bench.caret.expect("a caret").offset, caret);
        }
    }

    /// The same for the end of the file, held by `Ctrl+End`.
    #[test]
    fn a_click_on_the_picture_of_the_end_lands_under_the_pointer() {
        let text = numbered(LINES);
        clicks_on_a_picture(&text, &POINTS, || {
            let mut bench = Bench::new(text.clone(), true, 3);
            bench.frame();
            bench.key(Motion::DocEnd);
            for _ in 0..4 {
                bench.frame();
            }
            bench
        });
    }

    /// The same after a drop of the scrollbar's thumb on a
    /// part the layout does not hold.
    #[test]
    fn a_click_on_the_picture_of_a_thumb_drop_lands_under_the_pointer() {
        let text = numbered(LINES);
        clicks_on_a_picture(&text, &POINTS, || {
            let mut bench = Bench::new(text.clone(), true, 3);
            for _ in 0..40 {
                bench.frame();
            }
            bench.thumb(0.1);
            bench.frame();
            bench.thumb(0.9);
            bench.frame();
            bench
        });
    }

    /// A click on a picture that holds only blank lines, the end of a
    /// file that ends with empty lines: the blank line under the
    /// pointer, counted from the row the picture seats, not a line
    /// counted from the top of the file. The file measured whole is no
    /// reference here: far under wrapped lines, its click on a blank
    /// line goes to the end of the file.
    #[test]
    fn a_click_on_a_picture_of_blank_lines_lands_under_the_pointer() {
        let text = format!("{}{}", numbered(LINES), "\n".repeat(200));
        for (x, y) in POINTS {
            let mut bench = Bench::new(text.clone(), true, 3);
            bench.frame();
            bench.key(Motion::DocEnd);
            for _ in 0..4 {
                bench.frame();
            }
            assert!(bench.pass_active(), "the file is still measured");
            let Some(Wanted::Row(seat)) = bench.wanted else {
                panic!("the frame shows the picture of the seat");
            };
            // Each blank line is one byte and one row.
            let row_h = bench.row_h();
            let rows_above = ((seat.below - DocY::from(y)) / DocY::from(row_h))
                .ceil()
                .max(0.0) as usize;
            assert!(bench.click(x, y), "a click places a caret");
            let caret = bench.caret.expect("a caret").offset;
            assert_eq!(caret, seat.offset - rows_above, "a click at {x}, {y}");
            let found = seat.below - DocY::from(rows_above as f32 * row_h);
            bench.settle(REST);
            let lay = bench.lay.as_ref().expect("a layout");
            let rests =
                row_y(lay, &bench.doc, caret).expect("the caret's row") - bench.view.scroll_y;
            assert!(
                (rests - found).abs() <= 1.0,
                "the click at {x}, {y} found its row {found} under the top, and it rests at {rests}"
            );
        }
    }

    /// A click on the picture of a line too long for a picture by rows,
    /// among ordinary lines, after a jump to it: the picture is of the
    /// first pieces of the line and starts at its own top, and the
    /// click is not lost.
    #[test]
    fn a_click_on_the_picture_of_a_long_line_lands_under_the_pointer() {
        let long: String = (0..20000).map(|n| format!("word{n} ")).collect();
        let text = format!("{}{long}\n{}", numbered(200), numbered(200));
        clicks_on_a_picture(&text, &[(40.0, 100.0), (300.0, 150.0)], || {
            let mut bench = Bench::new(text.clone(), true, 3);
            bench.frame();
            bench.go_to(201);
            for _ in 0..4 {
                bench.frame();
            }
            bench
        });
    }

    /// 200 numbered lines, a line too long for a picture by rows, 200
    /// numbered lines.
    fn long_line_file() -> String {
        let long: String = (0..20000).map(|n| format!("word{n} ")).collect();
        format!("{}{long}\n{}", numbered(200), numbered(200))
    }

    /// The long line's file after a go to the long line, at the first
    /// frame that asks for a picture and has none: once the go to line
    /// has landed, the place of the view is on the short line above
    /// the long one, which has no pieces, the rows around it hold the
    /// long line, and the layout holds no row of the view.
    fn blank_frame() -> Bench {
        let mut bench = Bench::new(long_line_file(), true, 3);
        bench.frame();
        bench.go_to(201);
        for _ in 0..400 {
            bench.frame();
            if bench.wanted.is_some() && bench.picture().is_none() {
                assert!(bench.pass_active(), "the file is still measured");
                return bench;
            }
        }
        panic!("no frame asks for a picture it cannot build");
    }

    /// A click on a frame that asks for a picture and shows none, where
    /// the layout holds no row: nothing is under the pointer, and the
    /// caret and what waits stay. The next letter goes to the line of
    /// the go to line, not to the nearest row the layout holds.
    #[test]
    fn a_click_on_a_blank_frame_moves_nothing() {
        for (x, y) in POINTS {
            let mut bench = blank_frame();
            let before = bench.snapshot();
            assert!(
                !bench.click(x, y),
                "a click at {x}, {y} on a blank frame placed a caret"
            );
            assert_eq!(
                bench.snapshot(),
                before,
                "a click at {x}, {y} on a blank frame"
            );
            bench.settle(REST);
            assert_eq!(
                bench.caret.map(|caret| caret.offset),
                Some(bench.line_start(201)),
                "after a click at {x}, {y} on a blank frame"
            );
        }
    }

    /// A seat that waits over a view the layout holds, with no picture
    /// of its place, six lines above the long line: the frame is the
    /// page, and a click is read there as on any page. The seat goes,
    /// since a press brings the page back.
    #[test]
    fn a_click_on_a_page_with_no_picture_reads_the_page() {
        let mut bench = Bench::new(long_line_file(), true, 3);
        bench.frame();
        bench.go_to(195);
        bench.frame();
        assert!(bench.pass_active(), "the file is still measured");
        assert!(
            matches!(bench.wanted, Some(Wanted::Row(_))),
            "the frame asks for the picture of the seat"
        );
        assert!(bench.picture().is_none(), "no picture of the seat's place");
        let (x, y) = (100.0, 100.0);
        let lay = bench.lay.as_ref().expect("a layout");
        let page = caret::place(
            lay,
            &bench.doc,
            &mut bench.fonts,
            x,
            y + bench.view.scroll_y,
        )
        .expect("a place on the page")
        .offset;
        assert!(
            bench.click(x, y as f32),
            "a click on the page places a caret"
        );
        assert_eq!(bench.caret.map(|caret| caret.offset), Some(page));
        assert!(
            bench.view.pending_row.is_none(),
            "the click on the page dropped the seat"
        );
    }

    /// A jump away from a click on a picture, then a step back: the
    /// view and the caret end where they end in the file measured
    /// whole. The history files the place of the click as it files the
    /// place of a jump that waits.
    #[test]
    fn a_step_back_to_a_click_on_a_picture_lands_on_it() {
        let ends = |pace: usize| {
            let mut bench = Bench::new(numbered(LINES), true, pace);
            bench.frame();
            bench.go_to(300);
            for _ in 0..4 {
                bench.frame();
            }
            assert!(bench.click(150.0, 100.0));
            bench.frame();
            bench.go_to(20);
            bench.frame();
            bench.back();
            bench.settle(REST);
            (bench.view.scroll_y, bench.caret.map(|caret| caret.offset))
        };
        let ((paced, at), (whole, caret)) = (ends(3), ends(usize::MAX));
        assert_eq!(
            at, caret,
            "the measure changed the caret a step back brings"
        );
        assert!(
            (paced - whole).abs() <= 1.0,
            "the step back lands at {whole} in the file measured whole, and at {paced}"
        );
    }

    /// A text file of `lines` numbered lines that wrap to two rows or
    /// more in the window of the bench, not all to the same count.
    fn wrapped(lines: usize) -> String {
        (1..=lines)
            .map(|n| format!("line {n} {}\n", "wraps and goes on ".repeat(3 + n % 6)))
            .collect()
    }

    /// A click on a lower row of a wrapped line, in the frames around
    /// the landing of a go to line. When the measure has reached the
    /// row and the layout does not hold it, the seat of the click
    /// lands at once, by the block table; else it waits and lands
    /// later. In both the caret's row is where the click found it from
    /// the landing on: nothing waits for the layout to hold the row,
    /// which it does at the end of the measure.
    #[test]
    fn a_click_on_a_lower_row_rests_there_whenever_its_seat_lands() {
        let text = wrapped(60);
        let ready = |line: usize, frames: usize| {
            let mut bench = Bench::new(text.clone(), true, 1);
            bench.frame();
            bench.go_to(line);
            for _ in 0..frames {
                bench.frame();
            }
            bench
        };
        // The clicks on a lower row whose seat landed at once, and
        // those whose seat waited.
        let (mut at_once, mut later) = (0, 0);
        for line in 36..=39 {
            let mut bench = ready(line, 0);
            let mut waits: usize = 0;
            while bench.view.pending_row.is_some() {
                bench.frame();
                waits += 1;
                assert!(waits < 10_000, "the go to line does not land");
            }
            assert!(waits > 2, "the go to line {line} waits {waits} frames");
            // Before the go to line lands, the seat of a click waits
            // as it does. After, the measure has passed the row: the
            // seat of a click lands at once.
            for after in [-2, -1, 1, 3] {
                for (x, y) in [(150.0, 30.0), (300.0, 150.0)] {
                    let mut bench = ready(line, waits.saturating_add_signed(after));
                    let Some(wanted) = bench.wanted.filter(|_| bench.pass_active()) else {
                        assert!(after > 0, "the frame shows a picture while the seat waits");
                        continue;
                    };
                    let picture = bench.picture().expect("a picture");
                    let row_h = bench.row_h();
                    let top =
                        wanted_scroll(&wanted, &picture.lay, &picture.doc, bench.view_h, row_h)
                            .expect("a place");
                    assert!(bench.click(x, y), "a click places a caret");
                    let caret = bench.caret.expect("a caret").offset;
                    let found = row_y(&picture.lay, &picture.doc, caret).expect("its row") - top;
                    let start = text[..caret].rfind('\n').map_or(0, |at| at + 1);
                    let first = row_y(&picture.lay, &picture.doc, start).expect("its line") - top;
                    if found > first {
                        match bench.view.pending_row {
                            None => at_once += 1,
                            Some(_) => later += 1,
                        }
                    }
                    // The view once the seat has landed: at once, or on
                    // the frame the measure reaches the row.
                    let mut landed = None;
                    while landed.is_none() {
                        if bench.view.pending_row.is_none() {
                            landed = Some(bench.view.scroll_y);
                        } else {
                            bench.frame();
                        }
                    }
                    bench.settle(REST);
                    let lay = bench.lay.as_ref().expect("a layout");
                    let rests = row_y(lay, &bench.doc, caret).expect("the caret's row")
                        - bench.view.scroll_y;
                    assert!(
                        (rests - found).abs() <= 1.0,
                        "line {line}, {after} frames from the landing: the click at {x}, {y} \
                         found its row {found} under the top, and it rests at {rests}"
                    );
                    let landed = landed.expect("a landing");
                    assert!(
                        (landed - bench.view.scroll_y).abs() <= 1.0,
                        "line {line}, {after} frames from the landing: the click at {x}, {y} \
                         landed at {landed}, and the view moved again to {}",
                        bench.view.scroll_y
                    );
                }
            }
        }
        assert!(
            at_once > 0 && later > 0,
            "{at_once} seats of a lower row landed at once and {later} waited"
        );
    }

    /// 200 numbered lines, a line of 2,500 words, longer than
    /// `LONG_LINE` and short enough for a picture by rows to hold it
    /// whole, 200 numbered lines.
    fn mid_line_file() -> String {
        let long: String = (0..2500).map(|n| format!("word{n} ")).collect();
        format!("{}{long}\n{}", numbered(200), numbered(200))
    }

    /// A click on a lower row of a line longer than `LONG_LINE` that a
    /// picture by rows shows whole, in the frames around the landing
    /// of a go to that line. The file's layout cuts the line into
    /// pieces: the block table answers the piece of the row, and the
    /// landing adds the row in it. The row rests where the click found
    /// it, whether its seat lands at once or later.
    #[test]
    fn a_click_on_a_lower_row_of_a_long_line_rests_there() {
        let text = mid_line_file();
        let start = Bench::new(text.clone(), true, 1).line_start(201);
        let end = start + text[start..].find('\n').expect("the long line ends");
        assert!(end - start > oryx::style::highlight::LONG_LINE);
        let ready = |frames: usize| {
            let mut bench = Bench::new(text.clone(), true, 1);
            bench.frame();
            bench.go_to(201);
            for _ in 0..frames {
                bench.frame();
            }
            bench
        };
        let mut bench = ready(0);
        let mut waits: usize = 0;
        while bench.view.pending_row.is_some() {
            bench.frame();
            waits += 1;
            assert!(waits < 10_000, "the go to line does not land");
        }
        assert!(waits > 2, "the go to line waits {waits} frames");
        let (mut at_once, mut later) = (0, 0);
        for frames in [waits / 2, waits - 1, waits + 1, waits + 3] {
            for rows in [2.5, 3.5] {
                let mut bench = ready(frames);
                let Some(wanted) = bench.wanted.filter(|_| bench.pass_active()) else {
                    assert!(
                        frames > waits,
                        "the frame shows a picture while the seat waits"
                    );
                    continue;
                };
                let picture = bench.picture().expect("a picture");
                assert!(
                    picture.piece.is_none(),
                    "the picture shows the rows around the line"
                );
                let row_h = bench.row_h();
                let top = wanted_scroll(&wanted, &picture.lay, &picture.doc, bench.view_h, row_h)
                    .expect("a place");
                let first = row_y(&picture.lay, &picture.doc, start).expect("its line") - top;
                let y = first + DocY::from(rows * row_h);
                assert!(
                    y < DocY::from(bench.view_h),
                    "the line's rows start at {first}"
                );
                assert!(bench.click(300.0, y as f32), "a click places a caret");
                let caret = bench.caret.expect("a caret").offset;
                assert!(
                    start < caret && caret < end,
                    "the click at {y} is on the long line"
                );
                let found = row_y(&picture.lay, &picture.doc, caret).expect("its row") - top;
                assert!(found > first, "the click at {y} is on a lower row");
                match bench.view.pending_row {
                    None => at_once += 1,
                    Some(_) => later += 1,
                }
                bench.settle(REST);
                let lay = bench.lay.as_ref().expect("a layout");
                let rests =
                    row_y(lay, &bench.doc, caret).expect("the caret's row") - bench.view.scroll_y;
                assert!(
                    (rests - found).abs() <= 1.0,
                    "{frames} frames after the go to line: the click at {y} found its row \
                     {found} under the top, and it rests at {rests}"
                );
            }
        }
        assert!(
            at_once > 0 && later > 0,
            "{at_once} seats of a lower row landed at once and {later} waited"
        );
    }

    /// A click on a row that an edge of the view cuts: the row rests
    /// cut, as the click found it. A click moves no view.
    #[test]
    fn a_click_on_a_row_cut_by_an_edge_rests_cut() {
        let text = numbered(LINES);
        for at in [2.0, -2.0] {
            let mut bench = Bench::new(text.clone(), true, 3);
            bench.frame();
            bench.go_to(300);
            for _ in 0..4 {
                bench.frame();
            }
            assert!(bench.pass_active(), "the file is still measured");
            let (view_h, row_h) = (bench.view_h, bench.row_h());
            let y = if at < 0.0 { view_h + at } else { at };
            let wanted = bench.wanted.expect("the frame shows a picture");
            let picture = bench.picture().expect("a picture");
            let top =
                wanted_scroll(&wanted, &picture.lay, &picture.doc, view_h, row_h).expect("a place");
            assert!(bench.click(40.0, y), "a click places a caret");
            let caret = bench.caret.expect("a caret").offset;
            let found = row_y(&picture.lay, &picture.doc, caret).expect("its row") - top;
            assert!(
                found < 0.0 || found + DocY::from(row_h) > DocY::from(view_h),
                "the row clicked at {y} is whole in the view, at {found}"
            );
            bench.settle(REST);
            let lay = bench.lay.as_ref().expect("a layout");
            let rests =
                row_y(lay, &bench.doc, caret).expect("the caret's row") - bench.view.scroll_y;
            assert!(
                (rests - found).abs() <= 1.0,
                "the click at {y} found its row {found} under the top, and it rests at {rests}"
            );
        }
    }

    /// A seat whose row is outside the view, as a step back gives a
    /// caret the reader had scrolled away from (`Place::returned`): it
    /// lands where it lands in the file measured whole, the row outside
    /// the view again. Only a click on a picture asks for more than
    /// its seat.
    #[test]
    fn a_seat_outside_the_view_lands_as_in_the_file_measured_whole() {
        let text = numbered(LINES);
        for below in [-60.0, -300.0, 120.0] {
            let ends = |pace: usize| {
                let mut bench = Bench::new(text.clone(), true, pace);
                bench.frame();
                let offset = bench.line_start(200);
                bench.caret = Some(Caret::at(offset));
                bench.view.drop_waits();
                let place = Place {
                    offset,
                    below,
                    line: false,
                };
                let (view, mut page) = bench.page();
                view.seat_editor_on(&mut page, place);
                bench.settle(REST);
                bench.view.scroll_y
            };
            let (paced, whole) = (ends(3), ends(usize::MAX));
            assert!(
                (paced - whole).abs() <= 1.0,
                "a seat {below} under the top lands at {whole} in the file measured whole, \
                 and at {paced}"
            );
        }
    }

    /// The mark a click on a picture leaves is its seat's
    /// (`ClickMark`): it is there while the seat waits, and it goes
    /// when the seat lands or is dropped, and at a new pass.
    #[test]
    fn the_mark_of_a_click_ends_with_its_seat() {
        let text = wrapped(120);
        let clicked = || {
            let mut bench = Bench::new(text.clone(), true, 1);
            bench.frame();
            bench.go_to(100);
            for _ in 0..4 {
                bench.frame();
            }
            assert!(bench.click(300.0, 150.0), "a click places a caret");
            assert!(
                bench.view.pending_row.is_some(),
                "the seat of the click waits"
            );
            bench
        };
        let mark = |bench: &Bench| bench.view.click_mark.map(|mark| mark.place);

        // The seat waits, and its mark with it. The click was on a
        // lower row of its line.
        let mut bench = clicked();
        assert_eq!(
            mark(&bench),
            bench.view.pending_row,
            "the mark is the seat's"
        );
        assert!(
            bench.view.click_mark.is_some_and(|mark| mark.depth > 0.0),
            "the click was on the first row of its line"
        );
        bench.frame();
        assert!(bench.view.pending_row.is_some(), "the seat still waits");
        assert_eq!(mark(&bench), bench.view.pending_row, "the mark waits");

        // The seat lands.
        while bench.view.pending_row.is_some() {
            bench.frame();
        }
        assert_eq!(mark(&bench), None, "the mark of a seat that landed");

        // The search bar opens and drops the seat (`App::open_search`).
        let mut bench = clicked();
        bench.view.drop_parked_row();
        assert_eq!(mark(&bench), None, "the mark of a dropped seat");

        // The wheel.
        let mut bench = clicked();
        bench.wheel(1.0);
        assert_eq!(mark(&bench), None, "the mark after the wheel");

        // Another file opens while reading (`App::open_file`).
        let mut bench = clicked();
        bench.editing = false;
        bench.caret = None;
        bench.open_file(text.clone());
        assert_eq!(mark(&bench), None, "the mark in another file");

        // A zoom step starts a new pass, with other rows: the seat
        // still waits, with no depth.
        let mut bench = clicked();
        bench.zoom(1.25);
        bench.frame();
        assert!(
            bench.view.pending_row.is_some(),
            "the seat waits after a zoom step"
        );
        assert_eq!(mark(&bench), None, "the mark after a zoom step");

        // Escape in a code file leaves the seat and takes the caret
        // (`App::leave_edit`): the seat lands at the same place.
        let rests = |reading: bool| {
            let mut bench = clicked();
            if reading {
                bench.editing = false;
                bench.caret = None;
            }
            bench.settle(REST);
            assert_eq!(mark(&bench), None, "the mark at rest");
            bench.view.scroll_y
        };
        assert_eq!(
            rests(true),
            rests(false),
            "the seat of a click lands elsewhere after Escape"
        );
    }

    /// A case the fuzzer found: a click on the row the bottom edge
    /// cuts, then a zoom step. The view is kept by its top
    /// (`Kept::of`), and the row, which grew, is under the view: the
    /// rule, not a fault, and a limit of what the fuzzer checks.
    #[test]
    fn a_zoom_step_on_a_row_the_edge_cuts_is_a_limit_of_the_fuzzer() {
        let acts = [Act::Click(0, 176), Act::Zoom(1)];
        for pace in [3, usize::MAX] {
            let ended = check(&acts, true, pace).expect("the rules hold");
            assert_eq!(ended.2, Some("caret's row cut by an edge"), "pace {pace}");
        }
        // A row whole in the view keeps its height, and no limit is
        // met.
        let whole = check(&[Act::Click(0, 150), Act::Zoom(1)], true, 3).expect("the rules hold");
        assert_eq!(whole.2, None);
    }

    /// A case the fuzzer found with its act of the editor (Task 522).
    /// While reading a file still measured: a go to line, then the
    /// wheel up onto lines the measure has passed, which the layout no
    /// longer holds, then `Ctrl+E`. The caret went to the start of the
    /// file. It is read on the picture of the wait, and its row is in
    /// the view at rest, as in the file measured whole (Task 543).
    #[test]
    fn the_editor_opened_on_rows_the_layout_does_not_hold_holds_the_rules_of_the_fuzzer() {
        let acts = [Act::GoTo(77), Act::Frames(3), Act::Wheel(-4), Act::Edit];
        for pace in [31, usize::MAX] {
            let ended = check(&acts, false, pace).expect("the rules hold");
            assert_eq!(ended.2, None, "pace {pace}: no known fault is met");
        }
    }

    /// `Ctrl+E` while the frame shows the picture of the wait, after
    /// `acts` made while reading `text`, a file still measured, opened
    /// at the zoom `start`. The caret, and the height of its row in
    /// the view at rest, are those of the same file measured whole,
    /// opened on the place the picture showed. A letter typed then
    /// stays there.
    fn opens_on_the_picture_as_in_the_file_measured_whole(
        said: &str,
        text: &str,
        start: f32,
        acts: &[Act],
    ) {
        let mut bench = Bench::new(text.to_string(), false, 31);
        bench.zoom(start);
        bench.frame();
        for act in acts {
            bench.act(*act);
            bench.frame();
        }
        let wanted = bench
            .wanted
            .unwrap_or_else(|| panic!("{said}: the frame shows no picture of the wait"));
        assert!(bench.picture().is_some(), "{said}: a picture is built");
        let mut whole = Bench::new(text.to_string(), false, usize::MAX);
        whole.zoom(bench.cfg.zoom);
        whole.settle(REST);
        whole.remembered = bench.remembered;
        let row_h = whole.row_h();
        let lay = whole.lay.as_ref().expect("a layout");
        whole.view.scroll_y = wanted_scroll(&wanted, lay, &whole.doc, whole.view_h, row_h)
            .unwrap_or_else(|| panic!("{said}: the place of the picture is not in the file"));
        whole.frame();
        let below = |bench: &mut Bench| {
            let lay = bench.lay.as_ref().expect("a layout");
            let caret = bench.caret.expect("a caret");
            let found = caret.geometry(lay, &bench.doc, &mut bench.fonts);
            found.expect("the caret's row").y - bench.view.scroll_y
        };
        for step in ["opened", "a letter typed"] {
            if step == "opened" {
                bench.enter();
                whole.enter();
            } else {
                assert!(
                    bench.letter() && whole.letter(),
                    "{said}: a caret to type at"
                );
            }
            assert_eq!(
                bench.caret.map(|caret| caret.offset),
                whole.caret.map(|caret| caret.offset),
                "{said}, {step}: the caret"
            );
            bench.settle(REST);
            whole.settle(REST);
            let (waited, measured) = (below(&mut bench), below(&mut whole));
            assert!(
                (waited - measured).abs() <= 1.0,
                "{said}, {step}: the caret's row is {waited} under the top of the view, \
                 {measured} in the file measured whole"
            );
        }
    }

    /// While reading a file still measured, the wheel up onto lines
    /// the measure has passed, which the layout no longer holds, then
    /// `Ctrl+E` (Task 543). At a zoom of 1.1 a row has a part of a
    /// pixel, and in the second file each line wraps (Task 548).
    #[test]
    fn the_editor_opened_after_the_wheel_onto_passed_lines_opens_on_the_picture() {
        let acts = [Act::GoTo(77), Act::Frames(3), Act::Wheel(-4)];
        for (said, text, start) in [
            ("at 1", numbered(LINES), 1.0),
            ("at 1.1", numbered(LINES), 1.1),
            ("at 1.25", numbered(LINES), 1.25),
            ("lines that wrap, at 1", wrapped(LINES), 1.0),
            ("lines that wrap, at 1.1", wrapped(LINES), 1.1),
        ] {
            opens_on_the_picture_as_in_the_file_measured_whole(said, &text, start, &acts);
        }
    }

    /// While reading a file still measured, a zoom step keeps the top
    /// of the view, and `Ctrl+E` comes before the measure is back
    /// there (Task 543). The step to 1.1 gives rows with a part of a
    /// pixel, and in the second file each line wraps (Task 548).
    #[test]
    fn the_editor_opened_during_the_wait_of_a_zoom_step_opens_on_the_picture() {
        for (said, text, zoom) in [
            ("to 1.25", numbered(LINES), 1),
            ("to 1.1", numbered(LINES), 2),
            ("lines that wrap, to 1.25", wrapped(LINES), 1),
            ("lines that wrap, to 1.1", wrapped(LINES), 2),
        ] {
            let acts = [Act::GoTo(120), Act::Frames(20), Act::Zoom(zoom)];
            opens_on_the_picture_as_in_the_file_measured_whole(said, &text, 1.0, &acts);
        }
    }

    /// The case the deep run of `fuzz_view_wait` failed on with its act
    /// of the editor (Task 522). In the editor, a step back asked
    /// during the measure is held, the editor is left and opened
    /// again, and the step is made once the measure has ended: it
    /// brings back the view that was left, with the caret out of it,
    /// since the reader had scrolled away from it. The editor opened
    /// owes the caret nothing while a step waits.
    #[test]
    fn a_held_step_made_after_the_editor_is_opened_holds_the_rules_of_the_fuzzer() {
        let acts = [
            Act::Frames(1),
            Act::Thumb(1),
            Act::Frames(1),
            Act::GoTo(2),
            Act::Key(0),
            Act::Edit,
            Act::Back,
            Act::Edit,
        ];
        let ended = check(&acts, true, 3).expect("the rules hold");
        assert_eq!(ended.2, None, "no known fault is met");
    }

    /// The editor left while a caret's height waits, by the fuzzer's
    /// own acts: the line the caret was on is in the view at rest, and
    /// no known fault is met.
    #[test]
    fn the_editor_left_after_a_step_holds_the_rules_of_the_fuzzer() {
        let acts = [Act::GoTo(120), Act::Frames(5), Act::Zoom(1), Act::Edit];
        let mut bench = Bench::new(numbered(LINES), true, 31);
        bench.frame();
        for act in &acts[..3] {
            bench.act(*act);
            bench.frame();
        }
        let kept = bench.view.kept_view;
        assert!(
            matches!(kept, Some(Kept::Caret(_))),
            "the caret's height waits when the editor is left, {kept:?}"
        );
        let ended = check(&acts, true, 31).expect("the rules hold");
        assert_eq!(ended.2, None, "no known fault is met");
    }

    /// A case the fuzzer found (Task 497): `Ctrl+End` in a file still
    /// measured, a zoom step, a click low in a wrapped line of the
    /// picture of the wait, then a reload. The reload starts a new
    /// pass, where the click's mark goes (`ClickMark`): the seat lands
    /// as any seat does, the first row of the line takes the height of
    /// the click, and the caret's row ends under the view. A fault
    /// left as known, and a limit of what the fuzzer checks.
    #[test]
    fn a_reload_under_a_click_low_in_a_wrapped_line_is_a_limit_of_the_fuzzer() {
        let acts = [Act::End, Act::Zoom(1), Act::Click(0, 85), Act::Reload];
        for pace in [3, 9, 31] {
            let ended = check(&acts, true, pace).expect("the rules hold");
            assert_eq!(
                ended.2,
                Some("reload under a click low in a wrapped line"),
                "pace {pace}"
            );
        }
        // In a file measured whole the click is read on the layout: it
        // leaves no mark, and no limit is met.
        let whole = check(&acts, true, usize::MAX).expect("the rules hold");
        assert_eq!(whole.2, None);
    }

    /// The smallest input `fuzz_view_wait` fails on when a
    /// click on a picture is read on the layout, as before the task: a
    /// drop of the thumb, then a click. The caret's row was left out
    /// of the view at rest.
    #[test]
    fn a_click_after_a_thumb_drop_holds_the_rules_of_the_fuzzer() {
        let acts = [Act::Thumb(6), Act::Click(0, 132)];
        let ended = check(&acts, true, 31).expect("the rules hold");
        assert_eq!(ended.2, None, "no known fault is met");
    }

    /// Where the frame shows the page, a click is read on
    /// the layout and the view stays, as before the task.
    #[test]
    fn a_click_on_the_page_during_the_measure_is_read_on_the_layout() {
        let mut bench = Bench::new(numbered(LINES), true, 3);
        for _ in 0..6 {
            bench.frame();
        }
        assert!(
            bench.pass_active() && bench.wanted.is_none(),
            "the frame shows the page"
        );
        let scroll = bench.view.scroll_y;
        assert!(bench.click(40.0, 100.0));
        let lay = bench.lay.as_ref().expect("a layout");
        let expected = caret::place(lay, &bench.doc, &mut bench.fonts, 40.0, 100.0 + scroll)
            .expect("a caret")
            .offset;
        assert_eq!(bench.caret.expect("a caret").offset, expected);
        assert_eq!((bench.view.kept_view, bench.view.waits()), (None, false));
        bench.settle(REST);
        assert_eq!(
            bench.view.scroll_y, scroll,
            "the view stays where the click found it"
        );
    }

    /// An action of the reader, between two frames.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Act {
        /// Frames with no action: the measure goes on.
        Frames(usize),
        /// The wheel, in notches, down when positive.
        Wheel(i8),
        /// Go to line.
        GoTo(usize),
        /// `Ctrl+End`.
        End,
        /// `Ctrl+Home`.
        Home,
        /// A caret key in the editor: Left, Right, Up, Down, Page Up,
        /// Page Down. While reading, the page keys scroll.
        Key(u8),
        /// A letter typed at the caret.
        Letter,
        /// A click in the text.
        Click(u16, u16),
        /// A zoom step: to 1, to 1.25 or to 1.1, each a value the
        /// controls give. At 1.1 a row has a part of a pixel.
        Zoom(u8),
        /// A step of the line spacing: tight, standard or loose.
        Spacing(u8),
        /// A new width of the window, narrow or back.
        Width(bool),
        /// A drop of the scrollbar's thumb, at a percentage of its track.
        Thumb(u8),
        /// `Alt+Left`.
        Back,
        /// The file is read again from disk, its text the same.
        Reload,
        /// `Ctrl+E`: the editor is left, or opened.
        Edit,
    }

    impl Act {
        /// The action names its place by itself, whatever the view
        /// shows: where it ends does not depend on how far the measure
        /// is.
        fn names_its_place(self) -> bool {
            matches!(
                self,
                Act::Frames(_)
                    | Act::GoTo(_)
                    | Act::End
                    | Act::Home
                    | Act::Letter
                    | Act::Zoom(_)
                    | Act::Spacing(_)
                    | Act::Width(_)
                    | Act::Reload
            )
        }

        /// The reader's hand on the view: after it, the view is where
        /// the hand left it.
        fn is_hand(self, editing: bool) -> bool {
            match self {
                Act::Wheel(notches) => notches != 0,
                Act::Key(key) => !editing && key >= 4,
                _ => false,
            }
        }
    }

    impl Bench {
        /// Does the action. True when it put the caret somewhere in
        /// the editor.
        fn act(&mut self, act: Act) -> bool {
            const KEYS: [Motion; 6] = [
                Motion::Left,
                Motion::Right,
                Motion::Up,
                Motion::Down,
                Motion::PageUp,
                Motion::PageDown,
            ];
            match act {
                Act::Frames(count) => {
                    for _ in 0..count {
                        self.frame();
                    }
                    false
                }
                Act::Wheel(notches) => {
                    self.wheel(f32::from(notches));
                    false
                }
                Act::GoTo(line) => {
                    self.go_to(line);
                    self.editing
                }
                Act::End if self.editing => self.key(Motion::DocEnd),
                Act::End => {
                    self.go_edge(true);
                    false
                }
                Act::Home if self.editing => self.key(Motion::DocStart),
                Act::Home => {
                    self.go_edge(false);
                    false
                }
                Act::Key(key) if self.editing => self.key(KEYS[usize::from(key) % 6]),
                Act::Key(key) if key >= 4 => {
                    let step = (self.view_h - self.row_h()).max(self.row_h());
                    let delta = if key == 4 { -step } else { step };
                    let (view, page) = self.page();
                    view.scroll_by(&page, delta);
                    false
                }
                Act::Key(_) => false,
                Act::Letter => self.letter(),
                Act::Click(x, y) if self.editing => self.click(f32::from(x), f32::from(y)),
                Act::Click(..) => false,
                Act::Zoom(which) => {
                    self.zoom([1.0, 1.25, 1.1][usize::from(which) % 3]);
                    false
                }
                Act::Spacing(which) => {
                    self.spacing([40, 100, 200][usize::from(which) % 3]);
                    false
                }
                Act::Width(narrow) => {
                    self.width = if narrow { 480.0 } else { 600.0 };
                    false
                }
                Act::Thumb(percent) => {
                    self.thumb(f32::from(percent) / 100.0);
                    false
                }
                Act::Back => self.back() && self.editing,
                Act::Reload => {
                    self.reload(self.text.clone());
                    false
                }
                Act::Edit if self.editing => {
                    self.leave();
                    false
                }
                Act::Edit => {
                    self.enter();
                    false
                }
            }
        }

        /// A fault of today's rules that the action is about to meet,
        /// found by this fuzzer and left as it is by Task 408, which
        /// changes no behavior. A sequence that meets one is not
        /// compared with the file measured whole. Each line goes when
        /// its fault is corrected.
        fn gap(&mut self, act: Act) -> Option<&'static str> {
            match act {
                // Not a fault, the rule of `Kept::of`: a caret whose
                // row an edge cuts is left where it is, and a zoom
                // step, a step of the spacing or a new width keeps the
                // view by its top. The row, which grows or moves, can
                // end under the view.
                Act::Zoom(_) | Act::Spacing(_) | Act::Width(_)
                    if self.editing && self.caret_row_cut() =>
                {
                    Some("caret's row cut by an edge")
                }
                // Not a fault, a limit of the comparison. While
                // reading, such a step keeps the top of the view, and a
                // jump that still waits keeps its line at the height
                // asked, or the end of the file: the two views are a
                // row or so apart, by how far the measure was.
                // Such a step with the caret on a lower
                // row of a wrapped line: where the layout does not hold
                // the row when the kept view comes back, the line's
                // first row takes the caret's height, and the caret's
                // row can end under the view.
                Act::Zoom(_) | Act::Spacing(_) | Act::Width(_)
                    if self.editing && self.caret_line_wraps() =>
                {
                    Some("kept caret on a wrapped line")
                }
                Act::Zoom(_) | Act::Spacing(_) | Act::Width(_)
                    if !self.editing
                        && (self.view.landing_waits()
                            || self.view.bottom_hold.held_at(self.view.scroll_y)) =>
                {
                    Some("top or line")
                }
                // A reload under a click on the picture of the wait,
                // low in a wrapped line. The new pass drops the click's
                // mark (`ClickMark`), and the seat lands as any seat
                // does: the first row of the line takes the height of
                // the click, and the caret's row can end under the
                // view.
                Act::Reload if self.view.click_mark.is_some_and(|mark| mark.depth > 0.0) => {
                    Some("reload under a click low in a wrapped line")
                }
                // A reload while a step of the spacing waits for a kept
                // distance. The file opened again takes the new rows
                // (`App::open_file`), and the distance comes back
                // counted in the old ones.
                Act::Reload if self.asked != self.cfg.measures => {
                    Some("reload under a step of the spacing that waits")
                }
                _ => None,
            }
        }

        /// Whether an edge of the view cuts the caret's row: part of
        /// it in the view, not the whole. False for a row the layout
        /// does not hold.
        fn caret_row_cut(&mut self) -> bool {
            let (view_h, scroll) = (DocY::from(self.view_h), self.view.scroll_y);
            let Some(lay) = self.lay.as_ref() else {
                return false;
            };
            self.caret
                .and_then(|caret| caret.geometry(lay, &self.doc, &mut self.fonts))
                .is_some_and(|b| {
                    let (top, bottom) = (b.y, b.y + DocY::from(b.h));
                    let part = bottom > scroll && top < scroll + view_h;
                    let whole = top >= scroll && bottom <= scroll + view_h;
                    part && !whole
                })
        }

        /// Whether the caret is on one of the long lines of `numbered`.
        fn caret_line_wraps(&self) -> bool {
            let Some(caret) = self.caret else {
                return false;
            };
            let at = caret.offset.min(self.text.len());
            let start = self.text[..at].rfind('\n').map_or(0, |found| found + 1);
            let end = self.text[at..]
                .find('\n')
                .map_or(self.text.len(), |found| at + found);
            end - start > 40
        }

        /// Whether the caret's row is in the view: whole, or only cut
        /// by an edge after a click, which moves no view.
        fn caret_row_shown(&mut self, whole: bool) -> Result<(), String> {
            let (view_h, scroll) = (self.view_h, self.view.scroll_y);
            let lay = self.lay.as_ref().expect("a layout");
            let found = self
                .caret
                .and_then(|caret| caret.geometry(lay, &self.doc, &mut self.fonts));
            let shown = found.is_some_and(|b| match whole {
                true => b.y >= scroll && b.y + DocY::from(b.h) <= scroll + DocY::from(view_h),
                false => b.y + DocY::from(b.h) > scroll && b.y < scroll + DocY::from(view_h),
            });
            if shown {
                return Ok(());
            }
            Err(format!(
                "the caret's row {:?} is not in the view at {scroll}",
                found.map(|b| (b.y, b.h))
            ))
        }

        /// Whether the line of `offset` is in the view, at least in
        /// part: its first row, which a seat shows, or the row of the
        /// offset.
        fn line_shown(&mut self, offset: usize) -> Result<(), String> {
            let (view_h, scroll) = (DocY::from(self.view_h), self.view.scroll_y);
            let at = offset.min(self.text.len());
            let start = self.text[..at].rfind('\n').map_or(0, |found| found + 1);
            let lay = self.lay.as_ref().expect("a layout");
            let rows: Vec<(DocY, f32)> = [start, at]
                .into_iter()
                .filter_map(|place| Caret::at(place).geometry(lay, &self.doc, &mut self.fonts))
                .map(|b| (b.y, b.h))
                .collect();
            let shown = rows
                .iter()
                .any(|&(y, h)| y + DocY::from(h) > scroll && y < scroll + view_h);
            if shown {
                return Ok(());
            }
            Err(format!(
                "the line the caret was on, rows {rows:?}, is not in the view at {scroll}"
            ))
        }

        /// Typewriter mode: the caret's row is at the middle of the
        /// view, or the view is at the top of the file with the row
        /// above the middle.
        fn caret_row_centered(&mut self) -> Result<(), String> {
            let scroll = self.view.scroll_y;
            let lay = self.lay.as_ref().expect("a layout");
            let found = self
                .caret
                .and_then(|caret| caret.geometry(lay, &self.doc, &mut self.fonts));
            let middle = found.map(|b| caret::middle(self.view_h, b.h));
            let centered = found.zip(middle).is_some_and(|(b, middle)| {
                let below = b.y - scroll;
                below == middle || (scroll == 0.0 && below < middle)
            });
            if centered {
                return Ok(());
            }
            Err(format!(
                "the caret's row {:?} is not at the middle {middle:?} of the view at {scroll}",
                found.map(|b| (b.y, b.h))
            ))
        }

        /// The scroll is within the page and the caret is in the text,
        /// on a character. In typewriter mode, in the editor, the page
        /// has an empty space under its end once the measure has
        /// ended, and none before.
        fn bounds(&mut self) -> Result<(), String> {
            let height = self.lay.as_ref().map_or(0.0, |lay| lay.height);
            let whole = self.lay.is_some() && !self.pass_active();
            let tail = if self.typewriter && self.editing && whole {
                caret::tail(self.view_h, self.row_h())
            } else {
                0.0
            };
            let most = (height + tail - DocY::from(self.view_h)).max(0.0);
            let scroll = self.view.scroll_y;
            if !(0.0..=most).contains(&scroll) {
                return Err(format!("the scroll {scroll} is out of 0..={most}"));
            }
            match self.caret {
                Some(caret) if !self.text.is_char_boundary(caret.offset) => {
                    Err(format!("the caret {} is not on a character", caret.offset))
                }
                _ => Ok(()),
            }
        }
    }

    /// Where a sequence ends: the scroll, the caret, and the first
    /// known fault it met on its way (`Bench::gap`).
    type Ended = (Option<DocY>, Option<usize>, Option<&'static str>);

    /// The lines of the file the fuzzer opens.
    const LINES: usize = 400;

    /// How many frames after the end of the measure the view is given
    /// to come to rest.
    const REST: usize = 4;

    fn acts() -> impl Strategy<Value = Vec<Act>> {
        let act = prop_oneof![
            4 => (1usize..6).prop_map(Act::Frames),
            3 => (-12i8..=12).prop_map(Act::Wheel),
            3 => (1usize..=LINES).prop_map(Act::GoTo),
            2 => Just(Act::End),
            1 => Just(Act::Home),
            3 => (0u8..6).prop_map(Act::Key),
            3 => Just(Act::Letter),
            2 => (0u16..560, 0u16..200).prop_map(|(x, y)| Act::Click(x, y)),
            2 => (0u8..3).prop_map(Act::Zoom),
            2 => (0u8..3).prop_map(Act::Spacing),
            1 => any::<bool>().prop_map(Act::Width),
            2 => (0u8..=100).prop_map(Act::Thumb),
            2 => Just(Act::Back),
            1 => Just(Act::Reload),
            2 => Just(Act::Edit),
        ];
        prop::collection::vec(act, 1..14)
    }

    /// Runs a sequence of actions, a frame after each, then the measure
    /// to its end, and checks the properties of the waiting view.
    fn check(acts: &[Act], editing: bool, pace: usize) -> Result<Ended, String> {
        check_in(acts, editing, pace, false)
    }

    /// As `check`, with the setting "Typewriter mode" on or off.
    fn check_in(
        acts: &[Act],
        editing: bool,
        pace: usize,
        typewriter: bool,
    ) -> Result<Ended, String> {
        let mut bench = Bench::new(numbered(LINES), editing, pace);
        bench.typewriter = typewriter;
        bench.frame();
        // In typewriter mode the last action was a key that typed or
        // moved the caret: its row is owed the middle of the view.
        let mut centered = false;
        // The scroll the reader's hand left, when the hand was the last
        // to act: whatever waited before it, the view ends there.
        let mut hand = None;
        let mut gap = None;
        // In the editor, the last action put the caret somewhere and
        // the hand has not moved the view since: the caret's row is
        // owed to the view.
        let mut caret_shown = None;
        // The editor was left while the caret's row was owed to the
        // view, and nothing has moved the view since: the line the
        // caret was on is owed to it, at this offset.
        let mut line_shown = None;
        for (index, &act) in acts.iter().enumerate() {
            gap = gap.or(bench.gap(act));
            let (was_editing, left_at) = (bench.editing, bench.caret.map(|caret| caret.offset));
            let put = bench.act(act);
            bench.frame();
            bench
                .bounds()
                .map_err(|what| format!("after act {index}, {act:?}: {what}"))?;
            match act {
                Act::Edit if !bench.editing => line_shown = caret_shown.take().and(left_at),
                // While reading, a reload keeps the view, and a letter
                // or a click does nothing.
                Act::Frames(_) | Act::Reload | Act::Letter | Act::Click(..) => {}
                _ => line_shown = None,
            }
            match act {
                Act::Frames(_) | Act::Zoom(_) | Act::Spacing(_) | Act::Width(_) => {}
                // A step back brings the view that was left, with the
                // caret out of it when the reader had scrolled away.
                Act::Wheel(_) | Act::Thumb(_) | Act::Back => caret_shown = None,
                // A click moves no view: a row the edge cuts stays cut.
                Act::Click(..) if put => caret_shown = Some(false),
                // The editor opens with its caret in the view, on a
                // row that an edge can cut. A step of the history that
                // waits is kept through it and made after it: the
                // step then decides the view and the caret.
                Act::Edit if bench.editing => {
                    caret_shown = (bench.view.steps_held == 0).then_some(false);
                }
                _ if put => caret_shown = Some(true),
                _ => {}
            }
            match act {
                Act::Frames(_) => {}
                _ if act.is_hand(was_editing) => hand = Some(bench.view.scroll_y),
                _ => hand = None,
            }
            match act {
                Act::Frames(_) => {}
                Act::Key(_) | Act::Letter | Act::End | Act::Home => centered = put && typewriter,
                _ => centered = false,
            }
        }
        bench.settle(REST);
        bench.bounds().map_err(|what| format!("at rest: {what}"))?;
        let view = &bench.view;
        if view.waits() {
            return Err(format!(
                "at rest something waits: kept {:?}, row {:?}, offset {:?}, anchor {:?}",
                view.kept_view, view.pending_row, view.pending_offset, view.pending_anchor
            ));
        }
        if view.thumb_landing.is_some() || view.row_parked.is_some() {
            return Err(format!(
                "at rest a mark of a wait is left: thumb {:?}, parked {:?}",
                view.thumb_landing, view.row_parked
            ));
        }
        if view.bottom_hold.held_at(view.scroll_y) {
            return Err("at rest a jump to the end is still held".to_string());
        }
        if view.caret_snap {
            return Err("at rest the caret is still owed its view".to_string());
        }
        if view.steps_held != 0 {
            return Err("at rest a step of the history still waits".to_string());
        }
        let rest = bench.snapshot();
        bench.frame();
        let after = bench.snapshot();
        if rest != after {
            return Err(format!(
                "a frame with no action moved the view at rest:\n{rest:?}\n{after:?}"
            ));
        }
        if let Some(left) = hand {
            if bench.view.scroll_y != left {
                return Err(format!(
                    "the hand left the view at {left}, and it ended at {}",
                    bench.view.scroll_y
                ));
            }
        }
        if let (Some(whole), None) = (caret_shown, gap) {
            bench
                .caret_row_shown(whole)
                .map_err(|what| format!("at rest {what}"))?;
        }
        if let (Some(offset), None) = (line_shown, gap) {
            bench
                .line_shown(offset)
                .map_err(|what| format!("at rest {what}"))?;
        }
        if centered && gap.is_none() {
            bench
                .caret_row_centered()
                .map_err(|what| format!("at rest {what}"))?;
        }
        // In the editor the view follows the caret from where it was,
        // so only the caret is the same whatever the measure. While
        // reading, the scroll is.
        let scroll = (!editing).then_some(bench.view.scroll_y);
        Ok((scroll, bench.caret.map(|caret| caret.offset), gap))
    }

    /// The case the deep run of `fuzz_view_wait` failed on (Task 511).
    /// A letter typed with the caret under the view seats the caret's
    /// line at the bottom edge and owes the snap, and a new width
    /// comes in the next frame. The seat alone leaves the row whole in
    /// the view: the rows are 26.4 px, a height with a fraction, and
    /// the edge is counted as the snap counts it (`caret::bottom_row`).
    #[test]
    fn a_new_width_right_after_a_letter_typed_out_of_view_shows_the_caret_s_row() {
        let acts = [
            Act::Spacing(0),
            Act::GoTo(318),
            Act::Thumb(0),
            Act::Letter,
            Act::Width(true),
        ];
        check(&acts, true, 400).expect("the caret's row is in the view at rest");
    }

    /// The case the deep run of `fuzz_view_wait` stopped on in Task 522,
    /// in typewriter mode. A step of the spacing asked while the view
    /// of a letter waits is made once that view has landed, beside the
    /// seat of the caret's line. The row rested half a pixel off the
    /// middle: the step's view took the scroll from the seat, and what
    /// the letter owed was dropped (Task 523).
    #[test]
    fn a_step_of_the_spacing_made_after_a_letter_leaves_the_row_at_the_middle() {
        let acts = [
            Act::GoTo(61),
            Act::Edit,
            Act::Spacing(0),
            Act::Frames(1),
            Act::Letter,
            Act::Spacing(1),
            Act::Letter,
        ];
        check_in(&acts, false, 31, true).expect("the caret's row is at the middle at rest");
    }

    /// A step that keeps the view keeps what is owed to the caret
    /// (Task 523). In typewriter mode: a click two rows under the
    /// middle, a letter, the frames that seat the caret's line while
    /// the file is measured, then a zoom step, a step of the spacing or
    /// a new width. At rest the row is at the middle, as with no step.
    #[test]
    fn a_step_beside_the_seat_of_the_caret_s_line_keeps_the_view_owed_to_the_caret() {
        #[derive(Debug, Clone, Copy)]
        enum Step {
            None,
            Zoom,
            Spacing,
            Width,
        }
        let mut seated = 0;
        for pace in [9, 31] {
            for step in [Step::None, Step::Zoom, Step::Spacing, Step::Width] {
                let what = format!("pace {pace}, {step:?}");
                let mut bench = typewriter(LINES, pace);
                bench.settle(REST);
                bench.go_to(100);
                bench.settle(REST);
                bench.key_then_rest(Motion::Right);
                assert!(
                    bench.click(60.0, 150.0),
                    "{what}: the click places the caret"
                );
                bench.settle(REST);
                let (below, middle) = bench.caret_below();
                assert!(below > middle, "{what}: the caret is under the middle");
                assert!(bench.letter(), "{what}: the letter is typed");
                bench.frame();
                while bench.pass_active() && bench.view.caret_seat.is_none() {
                    bench.frame();
                }
                // A measure that passes the view in one frame leaves
                // the layout without the caret's row: its line is
                // seated, and the row is owed until the measure ends.
                if bench.view.caret_seat.is_some() {
                    assert!(
                        bench.pass_active() && bench.view.caret_snap,
                        "{what}: the view is owed beside the seat"
                    );
                    seated += 1;
                }
                match step {
                    Step::None => {}
                    Step::Zoom => bench.zoom(1.25),
                    Step::Spacing => bench.spacing(40),
                    Step::Width => bench.width = 480.0,
                }
                bench.settle(REST);
                let (below, middle) = bench.caret_below();
                assert_eq!(below, middle, "{what}: the row at rest");
            }
        }
        assert_eq!(seated, 8, "the seat is met at each pace, for each step");
    }

    /// The case the deep run of `fuzz_view_wait` stopped on in Task 523,
    /// in the editor. A letter keeps the view of its edit as a
    /// distance, a new width comes while it waits, and the editor is
    /// left. The distance landed in rows it was not counted in, with no
    /// caret left to bring the view back: the line the caret was on
    /// ended 15.5 px under the view (Task 524).
    #[test]
    fn a_new_width_after_a_letter_then_the_editor_left_shows_the_caret_s_line() {
        let acts = [
            Act::Click(0, 0),
            Act::Frames(1),
            Act::Frames(4),
            Act::GoTo(34),
            Act::Letter,
            Act::Width(true),
            Act::Edit,
        ];
        check(&acts, true, 9).expect("the line the caret was on is in the view at rest");
    }

    /// A new layout that comes while the view of an edit waits keeps
    /// the place of that view (Task 524): the caret's row at its height
    /// in the editor, the top of the view once the editor is left. A
    /// letter or a line break, then a new width or a zoom step, with
    /// the editor open, left after the step or left before it, and the
    /// zoom step in the frame of the key. At rest the view is where it
    /// is in the file measured whole, where the step finds the view of
    /// the edit landed.
    #[test]
    fn a_step_while_the_view_of_an_edit_waits_ends_as_in_the_file_measured_whole() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Order {
            Open,
            StepThenLeave,
            LeaveThenStep,
            SameFrame,
        }
        let orders = [
            Order::Open,
            Order::StepThenLeave,
            Order::LeaveThenStep,
            Order::SameFrame,
        ];
        let mut waited = 0;
        for ch in ['x', '\n'] {
            for line in [34, 100, 300] {
                for step in [Act::Width(true), Act::Zoom(1)] {
                    for order in orders {
                        // A new width in the frame of the key finds no
                        // layout in the page, and the distance stays: a
                        // known point, as for a reload's distance.
                        if order == Order::SameFrame && step == Act::Width(true) {
                            continue;
                        }
                        let said = format!("{ch:?}, line {line}, {step:?}, {order:?}");
                        let mut ends = |pace: usize| {
                            let mut bench = Bench::new(numbered(LINES), true, pace);
                            bench.settle(REST);
                            bench.go_to(line);
                            bench.settle(REST);
                            assert!(bench.typed(ch), "{said}: the key is typed");
                            if order != Order::SameFrame || pace == usize::MAX {
                                bench.frame();
                            }
                            if order == Order::LeaveThenStep {
                                bench.leave();
                                bench.frame();
                            }
                            // Read at the step: a frame before it can
                            // land what waited.
                            let waits = matches!(bench.view.kept_view, Some(Kept::Edit(..)));
                            if pace != usize::MAX && waits {
                                waited += 1;
                            }
                            bench.act(step);
                            bench.frame();
                            if order == Order::StepThenLeave {
                                bench.leave();
                            }
                            bench.settle(REST);
                            assert!(!bench.view.waits(), "{said}, pace {pace}: nothing waits");
                            bench.view.scroll_y
                        };
                        let whole = ends(usize::MAX);
                        for pace in [3, 9, 31] {
                            assert_eq!(ends(pace), whole, "{said}, pace {pace}");
                        }
                    }
                }
            }
        }
        // Of the 126 runs, four find the view of the edit landed: at
        // line 34, 31 lines a frame, the frame after the editor is left
        // lands it before the step.
        assert_eq!(
            waited, 122,
            "the runs where the view of the edit waits at the step"
        );
    }

    /// A caret's row kept at its height is the caret's landing, and
    /// the view owed to the caret is paid once it has landed
    /// (Task 525). In the editor of a file still measured, a click two
    /// rows above or under the middle, then a letter and a step, a zoom
    /// step or a new width: the step while the view of the letter
    /// waits, the letter while the row the step kept waits, and the
    /// first with a reload after it. Each leaves a kept caret beside
    /// the view owed. Where the pass stops under the caret's row and
    /// short of the landing, the layout holds the row. Paid then, the
    /// snap put the row at the middle in typewriter mode, the landing
    /// took it back to the height of the click, and it rested there
    /// until the next key: 17 px under the top for a middle at 79.
    /// At rest the row is at the middle in typewriter mode, and with
    /// the mode off the view is where it is in the file measured
    /// whole.
    #[test]
    fn the_view_owed_to_the_caret_is_paid_once_a_kept_caret_has_landed() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Route {
            LetterThenStep,
            StepThenLetter,
            ThenReload,
        }
        let routes = [
            Route::LetterThenStep,
            Route::StepThenLetter,
            Route::ThenReload,
        ];
        // The runs where a frame found the caret's row in the layout
        // while the kept caret still waited, and the cases left out
        // for a caret on a line that wraps (`Bench::gap`).
        let (mut held, mut wrapped) = (0, 0);
        for route in routes {
            for mode in [false, true] {
                for line in [10, 14] {
                    for step in [Act::Width(true), Act::Zoom(1)] {
                        for y in [20.0, 150.0] {
                            let said = format!(
                                "{route:?}, typewriter {mode}, line {line}, {step:?}, a click at {y}"
                            );
                            let mut ends = |pace: usize| {
                                // The rows of the cases are in the first twenty lines:
                                // a short file is enough.
                                let mut bench = Bench::new(numbered(120), true, usize::MAX);
                                bench.typewriter = mode;
                                bench.settle(REST);
                                bench.go_to(line);
                                bench.settle(REST);
                                assert!(bench.click(60.0, y), "{said}: the click places the caret");
                                bench.settle(REST);
                                if bench.caret_line_wraps() {
                                    return None;
                                }
                                // The file is measured whole so far: the
                                // pace is the one of the passes the
                                // letter and the step start.
                                bench.pace = pace;
                                if route == Route::StepThenLetter {
                                    bench.act(step);
                                    bench.frame();
                                    assert!(bench.letter(), "{said}: the letter is typed");
                                } else {
                                    assert!(bench.letter(), "{said}: the letter is typed");
                                    bench.frame();
                                    bench.act(step);
                                }
                                if route == Route::ThenReload {
                                    bench.frame();
                                    let text = bench.text.clone();
                                    bench.reload(text);
                                }
                                let mut met = false;
                                loop {
                                    let owed = bench.view.caret_snap;
                                    bench.frame();
                                    let waits =
                                        matches!(bench.view.kept_view, Some(Kept::Caret(_)));
                                    assert!(
                                        !waits || !owed || bench.view.caret_snap,
                                        "{said}, pace {pace}: the view owed to the caret is paid \
                                         while the kept caret waits"
                                    );
                                    met |=
                                        waits && bench.view.caret_snap && bench.caret_row_placed();
                                    if bench.lay.is_some()
                                        && bench.laid_width == bench.width
                                        && !bench.pass_active()
                                    {
                                        break;
                                    }
                                }
                                bench.settle(REST);
                                assert!(
                                    !bench.view.waits() && !bench.view.caret_snap,
                                    "{said}, pace {pace}: nothing waits"
                                );
                                held += usize::from(met);
                                Some((bench.view.scroll_y, bench.caret_below()))
                            };
                            let Some((whole, _)) = ends(usize::MAX) else {
                                wrapped += 1;
                                continue;
                            };
                            for pace in [3, 9] {
                                let (scroll, (below, middle)) =
                                    ends(pace).expect("the same caret at each pace");
                                if mode {
                                    assert_eq!(
                                        below, middle,
                                        "{said}, pace {pace}: the row at rest"
                                    );
                                } else {
                                    assert_eq!(
                                        scroll, whole,
                                        "{said}, pace {pace}: the view at rest"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(
            wrapped, 12,
            "the cases left out, a click on a line that wraps"
        );
        assert_eq!(
            held, 36,
            "the runs that meet a kept caret beside a row the layout holds"
        );
    }

    /// A caret key beside a kept caret waits for its landing too
    /// (Task 525). A click two rows above the middle, a zoom step or a
    /// new width, then Down in the first frames where the layout holds
    /// the caret's row and the kept row has not landed. Taken at once,
    /// the view put the row at the middle in typewriter mode and owed
    /// nothing more, and the landing took the row back to the height
    /// of the click. At rest the row is at the middle in typewriter
    /// mode. With the mode off it is at its kept height: the kept
    /// caret lands the row the caret is on.
    #[test]
    fn a_caret_key_beside_a_kept_caret_waits_for_its_landing() {
        let waits = |bench: &Bench| matches!(bench.view.kept_view, Some(Kept::Caret(_)));
        // The runs where the key finds the kept caret still waiting
        // and the layout holding the caret's new row.
        let mut beside = 0;
        for mode in [false, true] {
            for line in [11, 12, 17, 18, 26, 27] {
                for step in [Act::Width(true), Act::Zoom(1)] {
                    for pace in [3, 9] {
                        for more in [0, 1] {
                            let said = format!(
                                "typewriter {mode}, line {line}, {step:?}, pace {pace}, {more} more"
                            );
                            // The rows of the cases are in the first thirty lines:
                            // a short file is enough.
                            let mut bench = Bench::new(numbered(120), true, usize::MAX);
                            bench.typewriter = mode;
                            bench.settle(REST);
                            bench.go_to(line);
                            bench.settle(REST);
                            assert!(
                                bench.click(60.0, 20.0),
                                "{said}: the click places the caret"
                            );
                            bench.settle(REST);
                            assert!(!bench.caret_line_wraps(), "{said}: a line of one row");
                            let (clicked, _) = bench.caret_below();
                            bench.pace = pace;
                            bench.act(step);
                            bench.frame();
                            while waits(&bench) && !bench.caret_row_placed() {
                                bench.frame();
                            }
                            if more == 1 && waits(&bench) {
                                bench.frame();
                            }
                            let waited = waits(&bench);
                            assert!(bench.key(Motion::Down), "{said}: the key moves the caret");
                            let met = waited && waits(&bench) && bench.caret_row_placed();
                            assert!(
                                !met || bench.view.caret_snap,
                                "{said}: the view is owed until the kept caret has landed"
                            );
                            beside += usize::from(met);
                            bench.settle(REST);
                            let (below, middle) = bench.caret_below();
                            if mode {
                                assert_eq!(below, middle, "{said}: the row at rest");
                            } else if met {
                                assert_eq!(below, clicked, "{said}: the row at its kept height");
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(
            beside, 40,
            "the runs that meet a kept caret beside a row the layout holds"
        );
    }

    /// The case the deep run of `fuzz_view_wait` stopped on in Task 525,
    /// in typewriter mode. `Ctrl+End` puts the last line at the middle,
    /// with the empty space of the mode under it, and a letter keeps
    /// that scroll as the view of its edit. The editor is left during
    /// the measure: the space goes with the editor, and the pass ends
    /// short of the kept scroll. Dropped then with no scroll, the view
    /// rested where the new pass had clamped it, at 1307 px for a last
    /// line at 18,854 (Task 526).
    #[test]
    fn the_editor_left_after_a_letter_on_the_last_line_shows_the_end() {
        let acts = [
            Act::Frames(4),
            Act::Frames(5),
            Act::End,
            Act::Letter,
            Act::Edit,
        ];
        check_in(&acts, true, 31, true).expect("the line the caret was on is in the view at rest");
    }

    /// A kept view that the measure ends short of shows the end of the
    /// page, the view of an edit as the others (Task 526). The view of
    /// an edit ends past the end when the edit made the text shorter,
    /// and when it showed the empty space under the end in typewriter
    /// mode and the editor is left, or the mode switched off, before
    /// the measure ends. At rest the view is where it is in the file
    /// measured whole, where the clamp of the frame answers.
    #[test]
    fn the_view_of_an_edit_that_the_measure_ends_short_of_shows_the_end() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Edit {
            LetterAtEnd,
            Cut,
        }
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Then {
            Nothing,
            Leave,
            ModeOff,
        }
        let cases = [
            (Edit::LetterAtEnd, true, Then::Leave),
            (Edit::LetterAtEnd, true, Then::ModeOff),
            (Edit::Cut, false, Then::Nothing),
            (Edit::Cut, false, Then::Leave),
            (Edit::Cut, true, Then::Leave),
        ];
        for (edit, mode, then) in cases {
            for frames in [0, 1] {
                let said = format!("{edit:?}, typewriter {mode}, {then:?} after {frames} frames");
                let ends = |pace: usize| {
                    let mut bench = Bench::new(numbered(120), true, usize::MAX);
                    bench.typewriter = mode;
                    bench.settle(REST);
                    match edit {
                        Edit::LetterAtEnd => assert!(bench.key(Motion::DocEnd), "{said}"),
                        Edit::Cut => bench.go_to(100),
                    }
                    bench.settle(REST);
                    // The file is measured whole so far: the pace is
                    // the one of the pass the edit starts.
                    bench.pace = pace;
                    match edit {
                        Edit::LetterAtEnd => assert!(bench.letter(), "{said}: the letter is typed"),
                        // The lines under the caret's leave, but for
                        // the last one.
                        Edit::Cut => {
                            let lines = bench.line_start(101)..bench.line_start(120);
                            bench.cut(lines);
                        }
                    }
                    for _ in 0..frames {
                        bench.frame();
                    }
                    assert!(
                        pace == usize::MAX || matches!(bench.view.kept_view, Some(Kept::Edit(..))),
                        "{said}, pace {pace}: the view of the edit waits"
                    );
                    let left_at = bench.caret.map(|caret| caret.offset);
                    match then {
                        Then::Nothing => {}
                        Then::Leave => bench.leave(),
                        Then::ModeOff => bench.typewriter = false,
                    }
                    bench.settle(REST);
                    assert!(!bench.view.waits(), "{said}, pace {pace}: nothing waits");
                    if then == Then::Leave {
                        bench
                            .line_shown(left_at.expect("a caret"))
                            .unwrap_or_else(|what| panic!("{said}, pace {pace}: {what}"));
                    }
                    bench.view.scroll_y
                };
                let whole = ends(usize::MAX);
                for pace in [3, 9, 31] {
                    assert_eq!(ends(pace), whole, "{said}, pace {pace}: the view at rest");
                }
            }
        }
    }

    /// The two cases the deep runs of `fuzz_view_wait` stopped on in
    /// Task 516, in the editor: a reload, then a new width or a zoom
    /// step before the measure has reached the view. The distance the
    /// reload kept was counted in the rows of before the step, and the
    /// caret's row ended 31 px, then 605 px, under the view
    /// (Task 520).
    #[test]
    fn a_new_width_after_a_reload_shows_the_caret_s_row() {
        let narrower = [
            Act::Wheel(0),
            Act::Frames(1),
            Act::Click(0, 0),
            Act::Spacing(1),
            Act::Thumb(2),
            Act::Click(0, 165),
            Act::Reload,
            Act::Width(true),
        ];
        check(&narrower, true, 3).expect("the caret's row is in the view at rest");
    }

    /// The second of the two cases, the zoom step.
    #[test]
    fn a_zoom_step_after_a_reload_shows_the_caret_s_row() {
        let zoomed = [
            Act::Frames(1),
            Act::Frames(1),
            Act::Click(0, 0),
            Act::Frames(1),
            Act::Width(false),
            Act::Frames(1),
            Act::GoTo(120),
            Act::Reload,
            Act::Zoom(1),
        ];
        check(&zoomed, true, 31).expect("the caret's row is in the view at rest");
    }

    /// A caret on the last whole row of the view keeps its row across
    /// a zoom step, whatever the height of a row: 33 px, and 39.6, 30.8
    /// and 31.9, heights with a fraction, where the edge counted in
    /// `f32` was a hair off and the row read as cut (Task 511).
    #[test]
    fn a_caret_on_the_last_row_stays_in_view_across_a_zoom_step() {
        for (zoom, next, percent) in [
            (1.0f32, 1.1f32, 100u32),
            (1.2, 1.3, 100),
            (1.0, 1.1, 80),
            (1.0, 1.1, 90),
        ] {
            let mut bench = Bench::new(numbered(LINES), true, usize::MAX);
            bench.cfg.zoom = zoom;
            bench.cfg.measures = metrics::Measures::spaced(percent);
            bench.asked = bench.cfg.measures;
            bench.settle(REST);
            bench.go_to(100);
            bench.settle(REST);
            // Down until the view has followed the caret twice and the
            // caret is on a line of one row.
            let mut followed = 0;
            for _ in 0..60 {
                let before = bench.view.scroll_y;
                bench.key(Motion::Down);
                bench.frame();
                if bench.view.scroll_y != before {
                    followed += 1;
                    if followed >= 2 && !bench.caret_line_wraps() {
                        break;
                    }
                }
            }
            bench.settle(REST);
            let scroll = bench.view.scroll_y;
            let lay = bench.lay.as_ref().expect("a layout");
            let row = bench
                .caret
                .and_then(|caret| caret.geometry(lay, &bench.doc, &mut bench.fonts))
                .expect("the caret's row");
            assert_eq!(
                row.y + DocY::from(row.h),
                scroll + DocY::from(bench.view_h),
                "zoom {zoom}, spacing {percent}: the caret is on the last row of the view"
            );
            bench.zoom(next);
            assert!(
                matches!(bench.view.kept_view, Some(Kept::Caret(_))),
                "zoom {zoom}, spacing {percent}: the step keeps {:?}",
                bench.view.kept_view
            );
            bench.settle(REST);
            bench
                .caret_row_shown(true)
                .unwrap_or_else(|what| panic!("zoom {zoom}, spacing {percent}: {what}"));
        }
    }

    /// A row that a rule puts at the bottom edge of the view is whole
    /// in it, and a row that the caret's snap put there is in view for
    /// what a new pass keeps and for the history: each counts the edge
    /// as `caret::snap` does (`caret::bottom_row`). The heights are
    /// those of three sizes at each zoom and each spacing, in views of
    /// whole pixels at three scales, 317 rows and 6,900,000 rows down a
    /// file (Task 511).
    #[test]
    fn a_row_at_the_bottom_edge_is_whole_in_the_view_at_each_height() {
        use super::{caret_line_edge, caret_line_in_view, filed_height, kept_caret_height};
        for size in [15.0f32, 17.0, 22.0] {
            for tenth in 5u16..=30 {
                for percent in (40u32..=200).step_by(10) {
                    let zoomed = size * f32::from(tenth) / 10.0;
                    let row_h = metrics::Measures::spaced(percent).row(zoomed);
                    for pixels in (200u16..=1400).step_by(7) {
                        for scale in [1.0f32, 1.05, 1.25] {
                            let view_h = f32::from(pixels) * scale;
                            for rows in [317.0, 6_900_000.0] {
                                let y: DocY = 44.0 + rows * DocY::from(row_h);
                                let whole = |below: DocY| {
                                    caret_line_in_view(y, row_h, caret::seated(y, below), view_h)
                                };
                                let said = format!("a row of {row_h} at {y} in a view of {view_h}");
                                assert!(
                                    whole(caret_line_edge(y, row_h, 0.0, view_h)),
                                    "the seat of a far caret's line, {said}"
                                );
                                assert!(
                                    whole(kept_caret_height(DocY::from(view_h), view_h, row_h)),
                                    "a kept caret row, {said}"
                                );
                                let cut = DocY::from(view_h) - 1.0;
                                assert!(
                                    whole(
                                        Place::returned(0, cut, false, view_h, row_h, true).below
                                    ),
                                    "a step of the history, {said}"
                                );
                                let snapped = caret::snap(
                                    0.0,
                                    view_h,
                                    caret::CaretBox {
                                        x: 0.0,
                                        y,
                                        h: row_h,
                                    },
                                );
                                assert_eq!(
                                    filed_height(y, row_h, snapped, view_h),
                                    (y - snapped, false),
                                    "a row the snap put at the bottom, {said}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    /// A text file of `lines` lines in the editor, typewriter mode on,
    /// measured `pace` lines a frame, with its first frame made.
    fn typewriter(lines: usize, pace: usize) -> Bench {
        let mut bench = Bench::new(numbered(lines), true, pace);
        bench.typewriter = true;
        bench.frame();
        bench
    }

    impl Bench {
        /// The caret's row: how far under the top of the view it is,
        /// and where the middle of the view is for a row of its height.
        fn caret_below(&mut self) -> (DocY, DocY) {
            let lay = self.lay.as_ref().expect("a layout");
            let b = self
                .caret
                .and_then(|caret| caret.geometry(lay, &self.doc, &mut self.fonts))
                .expect("the layout holds the caret's row");
            (b.y - self.view.scroll_y, caret::middle(self.view_h, b.h))
        }

        /// Whether the layout holds the caret's row
        /// (`CaretRow::Placed`).
        fn caret_row_placed(&mut self) -> bool {
            let pending = self.pass_active();
            let Some(lay) = self.lay.as_ref() else {
                return false;
            };
            let found = self
                .caret
                .and_then(|caret| caret.geometry(lay, &self.doc, &mut self.fonts));
            matches!(
                super::caret_row(found, lay.height, pending),
                super::CaretRow::Placed(_)
            )
        }

        /// The last scroll of the page with no empty space under it.
        fn page_end(&self) -> DocY {
            let height = self.lay.as_ref().map_or(0.0, |lay| lay.height);
            (height - DocY::from(self.view_h)).max(0.0)
        }

        /// A key, then the frames that bring the view to rest.
        fn key_then_rest(&mut self, motion: Motion) {
            assert!(self.key(motion), "the key moves the caret");
            self.settle(REST);
        }
    }

    /// Typewriter mode: a key that moves the caret puts the caret's row
    /// at the middle of the view. The text starts at the top of the
    /// view, so the view stays there until the row reaches the middle.
    #[test]
    fn a_caret_key_puts_the_caret_s_row_at_the_middle() {
        let mut bench = typewriter(400, usize::MAX);
        let (mut at_top, mut at_middle) = (0, 0);
        for step in 0..40 {
            bench.key_then_rest(Motion::Down);
            let (below, middle) = bench.caret_below();
            if bench.view.scroll_y == 0.0 {
                assert!(
                    below <= middle,
                    "step {step}: a row at {below} over a middle at {middle}"
                );
                at_top += 1;
            } else {
                assert_eq!(below, middle, "step {step}: the row is at the middle");
                assert_eq!(below.fract(), 0.0, "step {step}: on a whole pixel row");
                at_middle += 1;
            }
        }
        assert!(
            at_top >= 1 && at_middle > 20,
            "{at_top} keys at the top, {at_middle} under it"
        );
        // Back up to the first line: the view ends at the top again.
        bench.key_then_rest(Motion::DocStart);
        assert_eq!(bench.view.scroll_y, 0.0);
    }

    /// A replace with the search bar open moves the view as with the
    /// mode off: the search shows the next match, and the view the
    /// replace owes the caret is the smallest move, which keeps both
    /// in the view when they fit. Each word is four rows above the next
    /// one, between half a view and a view. A reload with the bar open
    /// follows the same rule. In a file measured whole the next match
    /// is in the view. At a slow pace the bench has no rule for a match
    /// whose rows are not placed yet (`App::settle_search_anchor`), and
    /// the two modes are compared alone.
    #[test]
    fn a_replace_in_typewriter_mode_moves_the_view_as_with_the_mode_off() {
        let text: String = (1..=300)
            .map(|n| {
                if n >= 60 && n % 4 == 0 {
                    format!("line {n} zebra\n")
                } else {
                    format!("line {n}\n")
                }
            })
            .collect();
        for pace in [usize::MAX, 40] {
            let mut ends = Vec::new();
            for typewriter in [false, true] {
                let mut bench = Bench::new(text.clone(), true, pace);
                bench.typewriter = typewriter;
                bench.settle(REST);
                bench.query("zebra");
                bench.settle(REST);
                let mut scrolls = Vec::new();
                for step in 0..3 {
                    assert!(bench.replace("zebra", "ok"), "a match to replace");
                    bench.settle(REST);
                    let (top, line_h) = bench.match_top().expect("a next match");
                    let scroll = bench.view.scroll_y;
                    let shown = top >= scroll
                        && top + DocY::from(line_h) <= scroll + DocY::from(bench.view_h);
                    assert!(
                        shown || pace != usize::MAX,
                        "pace {pace}, mode {typewriter}, replace {step}: \
                         the next match at {top} is out of the view at {scroll}"
                    );
                    scrolls.push(scroll);
                }
                bench.reload(bench.text.clone());
                bench.settle(REST);
                scrolls.push(bench.view.scroll_y);
                ends.push(scrolls);
            }
            assert_eq!(ends[0], ends[1], "pace {pace}: the mode off, then on");
        }
    }

    /// Enter on a match inside a closed details group opens the group
    /// and the match comes to the view, in a paragraph far down and in
    /// the middle of a long code block, whatever the pass has placed in
    /// the first frame.
    #[test]
    fn a_step_of_the_search_into_a_closed_group_shows_the_match() {
        let filler: String = (1..=80)
            .map(|n| format!("Line {n} of the filler.\n\n"))
            .collect();
        let code: String = (1..=300)
            .map(|n| format!("row {n}{}\n", if n == 150 { " zebra" } else { "" }))
            .collect();
        let inside = [
            "The zebra inside the group.\n\n".to_string(),
            format!("```\n{code}```\n\n"),
        ];
        for body in &inside {
            for pace in [3, 40, usize::MAX] {
                let mut bench = Bench::new(String::new(), false, pace);
                bench.help();
                bench.text = format!(
                    "# Details\n\nA zebra at the top.\n\n{filler}<details>\n<summary>More</summary>\n\n{body}</details>\n\n{filler}"
                );
                bench.doc = oryx::doc::markdown::parse(bench.text.clone());
                bench.settle(REST);
                bench.query("zebra");
                assert_eq!((bench.matches.len(), bench.current), (2, 0));
                bench.search_step();
                bench.settle(REST);
                assert!(!bench.view.waits());
                let (top, line_h) = bench.match_top().expect("the group is open");
                let scroll = bench.view.scroll_y;
                assert!(
                    top >= scroll && top + DocY::from(line_h) <= scroll + DocY::from(bench.view_h),
                    "pace {pace}: the match at {top} is out of the view at {scroll}"
                );
            }
        }
    }

    /// A file with the word each `apart` lines, from line `apart`.
    fn zebras(lines: usize, apart: usize) -> String {
        (1..=lines)
            .map(|n| {
                if n % apart == 0 {
                    format!("line {n} zebra\n")
                } else {
                    format!("line {n}\n")
                }
            })
            .collect()
    }

    /// After a replace with Enter the next match is in the view, so
    /// that the next Enter replaces what the window shows. Each word
    /// is 30 lines above the next one, more than a view: the caret,
    /// left at the replaced place, is then out of the view.
    #[test]
    fn after_a_replace_the_next_match_has_the_view_when_the_caret_is_a_view_away() {
        for typewriter in [false, true] {
            let mut bench = Bench::new(zebras(300, 30), true, usize::MAX);
            bench.typewriter = typewriter;
            bench.settle(REST);
            bench.query("zebra");
            bench.settle(REST);
            for step in 1..=3 {
                assert!(bench.replace("zebra", "ok"), "a match to replace");
                bench.settle(REST);
                assert_eq!(bench.match_line(), Some(30 * (step + 1)), "the next match");
                let (top, line_h) = bench.match_top().expect("a next match");
                let scroll = bench.view.scroll_y;
                assert!(
                    top >= scroll && top + DocY::from(line_h) <= scroll + DocY::from(bench.view_h),
                    "mode {typewriter}, replace {step}: \
                     the next match at {top} is out of the view at {scroll}"
                );
            }
        }
    }

    /// Where the replaced place and the next match fit in the view,
    /// both show: the word is four rows above the next one.
    #[test]
    fn after_a_replace_the_caret_and_the_next_match_both_show_when_they_fit() {
        let mut bench = Bench::new(zebras(300, 4), true, usize::MAX);
        bench.settle(REST);
        bench.go_to(100);
        bench.settle(REST);
        bench.query("zebra");
        bench.settle(REST);
        for step in 0..3 {
            assert!(bench.replace("zebra", "ok"), "a match to replace");
            bench.settle(REST);
            let (top, line_h) = bench.match_top().expect("a next match");
            let scroll = bench.view.scroll_y;
            assert!(
                top >= scroll && top + DocY::from(line_h) <= scroll + DocY::from(bench.view_h),
                "replace {step}: the next match at {top} is out of the view at {scroll}"
            );
            bench
                .caret_row_shown(true)
                .unwrap_or_else(|what| panic!("replace {step}: {what}"));
        }
    }

    /// A replace while the file is still measured, with no view kept
    /// for the edit: the replaced match is in the first view of the
    /// file, or the wheel took the view away from it. The next match
    /// is far down, on rows the measure has not placed, so a view
    /// sent to it stops at the end of the measured part. The caret
    /// keeps the view (Task 548).
    #[test]
    fn after_a_replace_in_a_file_still_measured_the_caret_keeps_the_view() {
        let text: String = (1..=3000)
            .map(|n| match n {
                5 | 2500 => format!("line {n} zebra\n"),
                _ => format!("line {n}\n"),
            })
            .collect();
        for (pace, wheel, typewriter) in [
            (40, 0.0, false),
            (40, 0.0, true),
            (40, 8.0, false),
            (3, 0.0, false),
        ] {
            let said = format!("pace {pace}, wheel {wheel}, mode {typewriter}");
            let mut bench = Bench::new(text.clone(), true, pace);
            bench.typewriter = typewriter;
            bench.settle(REST);
            bench.query("zebra");
            bench.settle(REST);
            assert_eq!(bench.match_line(), Some(5), "{said}: the first match");
            bench.wheel(wheel);
            bench.frame();
            assert!(bench.replace("zebra", "ok"), "{said}: a match to replace");
            bench.frame();
            assert!(bench.pass_active(), "{said}: the file is still measured");
            bench.settle(REST);
            assert_eq!(bench.match_line(), Some(2500), "{said}: the next match");
            bench
                .caret_row_shown(true)
                .unwrap_or_else(|what| panic!("{said}: {what}"));
        }
    }

    /// After Replace All the view is the caret's, after the last
    /// replaced text, whatever the search finds again: here each new
    /// text holds the word, and the first match of the file is far
    /// above.
    #[test]
    fn after_replace_all_the_view_is_the_caret_s() {
        let mut bench = Bench::new(zebras(300, 30), true, usize::MAX);
        bench.settle(REST);
        bench.query("zebra");
        bench.settle(REST);
        assert!(bench.replace_all("zebra", "zebras"), "matches to replace");
        bench.settle(REST);
        assert_eq!(bench.matches.len(), 10, "each new text holds the word");
        assert_eq!(
            bench.match_line(),
            Some(30),
            "the search is back on the first"
        );
        bench
            .caret_row_shown(true)
            .unwrap_or_else(|what| panic!("after Replace All: {what}"));
    }

    /// With the mode off the same keys make the smallest move: the row
    /// walks down the view and stops at its bottom edge.
    #[test]
    fn with_typewriter_mode_off_a_caret_key_makes_the_smallest_move() {
        let mut bench = typewriter(400, usize::MAX);
        bench.typewriter = false;
        let mut last = 0.0;
        for _ in 0..40 {
            bench.key_then_rest(Motion::Down);
            let (below, middle) = bench.caret_below();
            assert!(below >= last, "the row goes down the view");
            last = below;
            assert!(bench.view.scroll_y == 0.0 || below > middle);
        }
        let row_h = bench.row_h();
        assert_eq!(
            last,
            caret::bottom_row(bench.view_h, row_h),
            "at the bottom edge"
        );
        assert!(bench.view.scroll_y <= bench.page_end());
    }

    /// A letter and a line break, typed where the layout is dropped
    /// and laid out again: the row of the caret ends at the middle,
    /// whether the file is laid out in one frame or over many.
    #[test]
    fn a_letter_puts_the_caret_s_row_at_the_middle() {
        for pace in [usize::MAX, 7] {
            let mut bench = typewriter(400, pace);
            bench.settle(REST);
            bench.go_to(200);
            bench.settle(REST);
            for (step, ch) in ['x', 'y', '\n', 'z', '\n', '\n', 'w']
                .into_iter()
                .enumerate()
            {
                assert!(bench.typed(ch));
                bench.settle(REST);
                let (below, middle) = bench.caret_below();
                assert_eq!(below, middle, "pace {pace}, key {step}");
            }
        }
    }

    /// A go to line in the editor puts the caret on its line and seats
    /// the line at the mode's middle: the next key moves no view. With
    /// the mode off the jump is the one of before (`Place::centered`).
    #[test]
    fn a_jump_to_a_line_seats_it_at_the_middle_of_typewriter_mode() {
        for pace in [usize::MAX, 7] {
            let mut bench = typewriter(400, pace);
            bench.settle(REST);
            for line in [200, 399, 3] {
                bench.go_to(line);
                bench.settle(REST);
                let (below, middle) = bench.caret_below();
                let top = bench.view.scroll_y == 0.0 && below < middle;
                assert!(
                    below == middle || top,
                    "pace {pace}, line {line}: {below}, {middle}"
                );
                let scroll = bench.view.scroll_y;
                bench.key_then_rest(Motion::Home);
                assert_eq!(bench.view.scroll_y, scroll, "pace {pace}, line {line}");
            }
        }
        let mut bench = typewriter(400, usize::MAX);
        bench.typewriter = false;
        bench.settle(REST);
        bench.go_to(200);
        bench.settle(REST);
        let row_h = bench.row_h();
        let (below, _) = bench.caret_below();
        assert_eq!(below, Place::centered(0, bench.view_h, row_h).below);
    }

    /// The empty space under the last line: the last row of the file
    /// reaches the middle, and so does the row after a final line
    /// break, which is inside the page's height. Letters typed there
    /// stay at the middle.
    #[test]
    fn the_last_row_of_a_file_reaches_the_middle() {
        for pace in [usize::MAX, 7] {
            let mut bench = typewriter(400, pace);
            bench.settle(REST);
            bench.key_then_rest(Motion::DocEnd);
            let (below, middle) = bench.caret_below();
            assert_eq!(below, middle, "pace {pace}: the last line");
            assert!(
                bench.view.scroll_y > bench.page_end(),
                "the view is past the page's end"
            );
            // The row after the final line break.
            assert!(bench.text.ends_with('\n'));
            bench.caret = Some(Caret::at(bench.text.len()));
            bench.key_then_rest(Motion::Right);
            assert_eq!(
                bench.caret.map(|caret| caret.offset),
                Some(bench.text.len())
            );
            let lay = bench.lay.as_ref().expect("a layout");
            let b = bench
                .caret
                .and_then(|caret| caret.geometry(lay, &bench.doc, &mut bench.fonts))
                .expect("the row after the last line break");
            assert!(
                b.y + DocY::from(b.h) <= lay.height,
                "the row {} to {} is inside a page {} tall",
                b.y,
                b.y + DocY::from(b.h),
                lay.height
            );
            let (below, middle) = bench.caret_below();
            assert_eq!(
                below, middle,
                "pace {pace}: the row after the last line break"
            );
            for (step, ch) in ['a', '\n', 'b', '\n'].into_iter().enumerate() {
                assert!(bench.typed(ch));
                bench.settle(REST);
                let (below, middle) = bench.caret_below();
                assert_eq!(below, middle, "pace {pace}, key {step} at the end");
            }
        }
    }

    /// The wheel scrolls freely, down to the empty space under the last
    /// line and no further, and the view stays where it leaves it. The
    /// next key brings the caret's row back to the middle.
    #[test]
    fn the_wheel_is_free_in_typewriter_mode_and_the_next_key_brings_the_row_back() {
        let mut bench = typewriter(400, usize::MAX);
        bench.settle(REST);
        bench.go_to(200);
        bench.settle(REST);
        bench.key_then_rest(Motion::Right);
        let centered = bench.view.scroll_y;
        bench.wheel(2.0);
        let left = bench.view.scroll_y;
        assert!(left > centered, "the wheel moved the view");
        bench.settle(REST);
        assert_eq!(
            bench.view.scroll_y, left,
            "the view stays where the wheel left it"
        );
        bench.key_then_rest(Motion::Right);
        let (below, middle) = bench.caret_below();
        assert_eq!(below, middle, "the key brings the row back");
        // To the end of the file and past it.
        bench.wheel(10_000.0);
        bench.settle(REST);
        let row_h = bench.row_h();
        let most = bench.page_end() + caret::tail(bench.view_h, row_h);
        assert_eq!(
            bench.view.scroll_y, most,
            "the wheel stops at the end of the empty space"
        );
        assert!(most > bench.page_end());
        // While reading, the same wheel stops at the page's end.
        bench.leave();
        bench.frame();
        assert_eq!(
            bench.view.scroll_y,
            bench.page_end(),
            "reading has no empty space"
        );
        bench.wheel(10_000.0);
        bench.settle(REST);
        assert_eq!(bench.view.scroll_y, bench.page_end());
    }

    /// A click places the caret and moves no view, and the next key
    /// brings the row to the middle.
    #[test]
    fn a_click_moves_no_view_in_typewriter_mode() {
        let mut bench = typewriter(400, usize::MAX);
        bench.settle(REST);
        bench.go_to(200);
        bench.settle(REST);
        bench.key_then_rest(Motion::Right);
        let scroll = bench.view.scroll_y;
        assert!(bench.click(60.0, 150.0), "the click places the caret");
        bench.settle(REST);
        assert_eq!(
            bench.view.scroll_y, scroll,
            "the view stays where the click found it"
        );
        let (below, middle) = bench.caret_below();
        assert!(below > middle, "the caret is under the middle, at {below}");
        bench.key_then_rest(Motion::Right);
        let (below, middle) = bench.caret_below();
        assert_eq!(below, middle);
        assert!(bench.view.scroll_y > scroll);
    }

    /// A caret that takes the end of a selection made with the mouse
    /// (`By::Mouse`) makes the smallest move, as with the mode off: a
    /// row in view moves nothing, and a row an edge cuts comes whole.
    #[test]
    fn a_caret_placed_by_the_mouse_makes_the_smallest_move_in_typewriter_mode() {
        let mut bench = typewriter(400, usize::MAX);
        bench.settle(REST);
        bench.go_to(200);
        bench.settle(REST);
        bench.key_then_rest(Motion::Right);
        let scroll = bench.view.scroll_y;
        // Two rows under the caret's, inside the view.
        let two_down = bench.caret.expect("a caret");
        let lay = bench.lay.as_ref().expect("a layout");
        let step = bench.view_h;
        let mut placed = two_down;
        for _ in 0..2 {
            placed = placed.step(Motion::Down, lay, &bench.doc, &mut bench.fonts, step);
        }
        bench.caret = Some(placed);
        let (view, mut page) = bench.page();
        view.show_caret(&mut page, By::Mouse);
        bench.settle(REST);
        assert_eq!(bench.view.scroll_y, scroll, "a caret in view moves nothing");
        let (below, middle) = bench.caret_below();
        assert!(below > middle);
    }

    /// In a line that wraps, the row kept at the middle is the caret's
    /// own, not the first row of its line.
    #[test]
    fn the_row_at_the_middle_is_the_caret_s_own_in_a_wrapped_line() {
        let mut bench = typewriter(400, usize::MAX);
        bench.settle(REST);
        // Line 196 wraps (`numbered`): go to the line above it, then
        // down through its rows.
        bench.go_to(195);
        bench.settle(REST);
        let mut lower_rows = 0;
        for step in 0..6 {
            bench.key_then_rest(Motion::Down);
            let (below, middle) = bench.caret_below();
            assert_eq!(below, middle, "step {step}");
            let offset = bench.caret.expect("a caret").offset;
            let start = bench.text[..offset].rfind('\n').map_or(0, |at| at + 1);
            let lay = bench.lay.as_ref().expect("a layout");
            let first = row_y(lay, &bench.doc, start).expect("the line's first row");
            let own = row_y(lay, &bench.doc, offset).expect("the caret's row");
            if own > first {
                lower_rows += 1;
            }
        }
        assert!(
            lower_rows > 0,
            "the caret went through a lower row of a wrapped line"
        );
    }

    /// A jump of the caret far across a file that is still measured:
    /// the line is seated at the middle when the measure reaches it,
    /// and the view ends where it ends in the file measured whole.
    /// While the measure runs the view has no empty space under what
    /// is placed.
    #[test]
    fn a_far_caret_ends_at_the_middle_in_a_file_still_measured() {
        let seats = std::cell::Cell::new(0);
        let ends = |pace: usize, motion: Motion| {
            let mut bench = typewriter(400, pace);
            assert!(bench.key(motion));
            // A line the placed part does not reach is seated at the
            // middle, where it was seated at an edge.
            if let Some(seat) = bench.view.pending_row {
                let row_h = bench.row_h();
                assert_eq!(
                    seat.below,
                    caret::middle(bench.view_h, row_h),
                    "pace {pace}"
                );
                seats.set(seats.get() + 1);
            }
            let mut frames = 0;
            while bench.pass_active() {
                bench.frame();
                let placed = bench.page_end();
                assert!(
                    !bench.pass_active() || bench.view.scroll_y <= placed,
                    "pace {pace}: the scroll {} is past the placed part, {placed}",
                    bench.view.scroll_y
                );
                frames += 1;
                assert!(frames < 100_000);
            }
            bench.settle(REST);
            let (below, middle) = bench.caret_below();
            assert_eq!(below, middle, "pace {pace}, {motion:?}");
            assert!(!bench.view.waits() && !bench.view.caret_snap);
            bench.view.scroll_y
        };
        // The end of the file names its place whatever is measured.
        let whole = ends(usize::MAX, Motion::DocEnd);
        for pace in [3, 31] {
            assert_eq!(ends(pace, Motion::DocEnd), whole, "pace {pace}");
        }
        // A page down lands on the line the placed part shows a page
        // under the caret, another line at each pace: its row is at
        // the middle too.
        for pace in [usize::MAX, 3, 31] {
            ends(pace, Motion::PageDown);
        }
        assert!(
            seats.get() >= 2,
            "the end of the file waited for the measure"
        );
    }

    /// The mode switched off, or the editor left, at the end of a
    /// file: the frame holds the view inside the page again, and the
    /// caret's row is still whole in the view.
    #[test]
    fn the_view_is_held_inside_the_page_when_typewriter_mode_ends() {
        for leave in [false, true] {
            let mut bench = typewriter(400, usize::MAX);
            bench.settle(REST);
            bench.key_then_rest(Motion::DocEnd);
            assert!(bench.view.scroll_y > bench.page_end());
            let caret = bench.caret.expect("a caret");
            if leave {
                bench.leave();
            } else {
                bench.typewriter = false;
            }
            bench.frame();
            assert_eq!(bench.view.scroll_y, bench.page_end(), "leave {leave}");
            let lay = bench.lay.as_ref().expect("a layout");
            let b = caret
                .geometry(lay, &bench.doc, &mut bench.fonts)
                .expect("the caret's row");
            let scroll = bench.view.scroll_y;
            assert!(
                b.y >= scroll && b.y + DocY::from(b.h) <= scroll + DocY::from(bench.view_h),
                "leave {leave}: the row is whole in the view"
            );
        }
    }

    /// A zoom step keeps the caret's row at the height it had, and the
    /// next key puts it at the middle of the new rows.
    #[test]
    fn a_zoom_step_keeps_the_row_and_the_next_key_centers_it() {
        let mut bench = typewriter(400, usize::MAX);
        bench.settle(REST);
        bench.go_to(200);
        bench.settle(REST);
        bench.key_then_rest(Motion::Right);
        let (before, _) = bench.caret_below();
        bench.zoom(1.25);
        bench.settle(REST);
        let (below, middle) = bench.caret_below();
        assert!(
            (below - before).abs() < 1.0,
            "the row stays, {before} then {below}"
        );
        bench.key_then_rest(Motion::Right);
        let (below, now) = bench.caret_below();
        assert_eq!(below, now);
        assert!(now <= middle);
    }

    /// The middle is a whole pixel row, the row has its whole height
    /// under it and the tail is what is left of the view. A row seated
    /// at the middle is painted on that pixel row whatever the
    /// fraction of its place: the frame takes the floor of the scroll.
    #[test]
    fn the_middle_is_one_pixel_row_at_each_height() {
        for size in [15.0f32, 17.0, 22.0] {
            for tenth in 5u16..=30 {
                for percent in (40u32..=200).step_by(10) {
                    let zoomed = size * f32::from(tenth) / 10.0;
                    let row_h = metrics::Measures::spaced(percent).row(zoomed);
                    for pixels in (20u16..=1400).step_by(7) {
                        for scale in [1.0f32, 1.05, 1.25] {
                            let view_h = (f32::from(pixels) * scale).floor();
                            let middle = caret::middle(view_h, row_h);
                            let tail = caret::tail(view_h, row_h);
                            let said = format!("a row of {row_h} in a view of {view_h}");
                            assert_eq!(middle.fract(), 0.0, "{said}");
                            assert!(middle >= 0.0 && tail >= 0.0, "{said}");
                            assert!(tail - middle < 2.0, "{said}");
                            if view_h >= row_h {
                                assert_eq!(
                                    middle + tail,
                                    caret::bottom_row(view_h, row_h),
                                    "{said}"
                                );
                            } else {
                                assert_eq!((middle, tail), (0.0, 0.0), "{said}");
                            }
                            for rows in [3.0, 317.0, 6_900_000.0] {
                                let y: DocY = 44.0 + rows * DocY::from(row_h);
                                let b = caret::CaretBox {
                                    x: 0.0,
                                    y,
                                    h: row_h,
                                };
                                let frame = scroll::frame_offset(caret::centered(view_h, b));
                                assert_eq!((y - frame).floor(), middle, "{said}, a row at {y}");
                            }
                        }
                    }
                }
            }
        }
    }

    /// The rules of the waiting view against a file measured a few
    /// lines a frame: random actions of the reader, in the editor and
    /// while reading, then the measure to its end.
    #[test]
    #[ignore]
    fn fuzz_view_wait() {
        let config = ProptestConfig {
            failure_persistence: None,
            // Each case lays a file out several times: fewer cases than
            // the other fuzzers, unless `PROPTEST_CASES` asks for more.
            cases: std::env::var("PROPTEST_CASES")
                .ok()
                .and_then(|cases| cases.parse().ok())
                .unwrap_or(64),
            ..ProptestConfig::default()
        };
        proptest!(config, |(
            acts in acts(),
            editing in any::<bool>(),
            pace in prop::sample::select(vec![3usize, 9, 31, 400]),
            typewriter in any::<bool>(),
        )| {
            let ended = check_in(&acts, editing, pace, typewriter);
            prop_assert!(
                ended.is_ok(),
                "{}\nediting {editing}, pace {pace}, typewriter {typewriter}, acts {acts:?}",
                ended.unwrap_err()
            );
            // The wait changes nothing: actions that name their place
            // end where they end in a file measured whole at each
            // frame. While reading, the last movement decides alone
            // when it names its place, whatever came before it: the
            // wheel, the thumb or a step back, which depend on the
            // view they found.
            // A sequence that opens or leaves the editor is not
            // compared: in the editor the view follows the caret from
            // where it was, and the editor opens with its caret where
            // the view is.
            let known = matches!(ended, Ok((_, _, Some(_))));
            let last = acts.iter().rev().find(|act| !matches!(act, Act::Frames(_)));
            let crosses = acts.contains(&Act::Edit);
            let decides =
                !editing && !crosses && matches!(last, Some(Act::GoTo(_) | Act::End | Act::Home));
            if !known && (decides || acts.iter().all(|act| act.names_its_place())) {
                let whole = check_in(&acts, editing, usize::MAX, typewriter);
                prop_assert_eq!(
                    &ended,
                    &whole,
                    "the measure changed where the view ends\nediting {}, pace {}, typewriter {}, acts {:?}",
                    editing,
                    pace,
                    typewriter,
                    acts
                );
            }
        });
    }
}
