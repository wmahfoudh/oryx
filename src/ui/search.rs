//! Find in document: smart-case substring matching over the document's
//! display text. Each match is a `Selection`, so highlight geometry and
//! scroll targets reuse the selection machinery.

use std::borrow::Cow;
use std::ops::Range;

use crate::doc::model::{space_separator, BlockKind, CodeBody, Document};
use crate::edit::caret::{model_offset, word_char};
use crate::input::method::Shown;
use crate::layout::{DocY, LayoutDoc};
use crate::paint::painter::Painter;
use crate::style::fonts::CODE_FAMILY;
use crate::style::theme::{Rgba, Theme};
use crate::ui::compose;
use crate::ui::icons::Sign;
use crate::ui::overlay::{accent_fill, secondary};
use crate::ui::parts::{self, Field, Slot, FIELD_H, FIELD_RADIUS};
use crate::ui::selection::{self, block_pieces, ModelPos, Piece, Selection};
use crate::ui::textfield::TextField;

/// A character no query can contain, planted between blocks so a match
/// never crosses them.
const BLOCK_SEP: char = '\u{1}';

const BAR_WIDTH: f32 = 344.0;
/// A panel over the document's top-right corner is this far from the
/// window's top and right edges.
pub(crate) const MARGIN: f32 = 16.0;
/// Around the boxes of such a panel, then between two boxes.
pub(crate) const PAD: f32 = 6.0;
const GAP: f32 = 5.0;
/// The height of a panel of one box.
pub(crate) const PANEL_H: f32 = 2.0 * PAD + FIELD_H;
/// The text of a field starts this far inside its box: after its sign,
/// or with no sign.
const AFTER_SIGN: f32 = 29.0;
pub(crate) const INSIDE: f32 = 10.0;
/// A sign: its side, and its left inside the box.
const SIGN: f32 = 12.0;
const SIGN_X: f32 = 9.0;
/// The line of a field starts this far under its box's top. It has
/// the height of the selection, 22 px, centered in the box.
pub(crate) const LINE_Y: f32 = 5.0;
pub(crate) const QUERY_SIZE: f32 = 14.0;
/// The small texts at the right of a box: the count, the mark.
pub(crate) const COUNTER_SIZE: f32 = 12.0;
const TOGGLE_W: f32 = 23.0;
const TOGGLE_H: f32 = 18.0;
/// From a box's right edge to what it holds there, then between the
/// mark and the count, then between the field's text and the count.
const EDGE: f32 = 6.0;
const BESIDE: f32 = 8.0;
/// The glyphs sit this much below the line's top, so the text's caps
/// stand centered on the caret.
pub(crate) const TEXT_DROP: f32 = 2.0;
/// A box of the selection is wider than its text by this much on each
/// side.
const SELECTION_PAD: f32 = 2.0;
const REPLACE_ALL: parts::Hint = ("Ctrl+Enter", "All");

type Rect = (f32, f32, f32, f32);

/// The places of the panel's parts in a window `width` wide: the paint
/// and the mouse read the same ones.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Seat {
    pub panel: Rect,
    pub find: Rect,
    /// The box of the replace field, when the panel has that row.
    pub replace: Option<Rect>,
    /// The regex mark, at the right of the find box.
    pub toggle: Rect,
}

pub(crate) fn seat(width: f32, replace_row: bool) -> Seat {
    let x = (width - BAR_WIDTH - MARGIN).max(MARGIN);
    let y = MARGIN;
    let boxes = if replace_row {
        2.0 * FIELD_H + GAP
    } else {
        FIELD_H
    };
    let find = boxed((x, y, BAR_WIDTH, PANEL_H));
    let below = (find.0, find.1 + FIELD_H + GAP, find.2, FIELD_H);
    let toggle = (
        find.0 + find.2 - EDGE - TOGGLE_W,
        find.1 + (FIELD_H - TOGGLE_H) / 2.0,
        TOGGLE_W,
        TOGGLE_H,
    );
    Seat {
        panel: (x, y, BAR_WIDTH, 2.0 * PAD + boxes),
        find,
        replace: replace_row.then_some(below),
        toggle,
    }
}

/// The box of a panel of one box.
pub(crate) fn boxed(panel: Rect) -> Rect {
    let (x, y, w, _) = panel;
    (x + PAD, y + PAD, (w - 2.0 * PAD).max(0.0), FIELD_H)
}

fn holds(rect: Rect, px: f32, py: f32) -> bool {
    let (x, y, w, h) = rect;
    (x..x + w).contains(&px) && (y..y + h).contains(&py)
}

/// Where the search goes on from after a replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seek {
    /// The source offset the new text ends at.
    pub offset: usize,
    /// One match was replaced, and the next Enter replaces the match
    /// after it: that match is to be in the view. After Replace All
    /// the view is the caret's.
    pub next: bool,
}

/// Live find session: the query as typed, its matches, and the cursor
/// among them. `stale` marks the matches for recomputation against the
/// current layout on the next frame; `rects` caches every match's
/// highlight boxes with their match index, so painting a frame never
/// re-shapes text. The query is a `TextField`, so reopening the bar with
/// the old query selected is a plain `select_all` and the next typed
/// character replaces it.
pub struct SearchState {
    pub query: TextField,
    /// Where the query's text was last drawn, for the mouse.
    pub query_view: FieldView,
    /// The same for the replace field.
    pub replace_view: FieldView,
    /// Regex matching instead of plain text, flipped by the bar's
    /// toggle and kept across close and reopen like the query.
    pub regex: bool,
    /// The pattern failed to compile or exceeded the backtracking
    /// limit; the bar shows the caution border and no counter.
    pub error: bool,
    /// The replace row while find and replace is open; edit mode only,
    /// dropped on leaving the editor. Focus lives inside the row, so a
    /// focused replace field without a row cannot exist.
    pub replace: Option<ReplaceRow>,
    /// A replace happened: once the matches recompute, the current
    /// one seats on the first at or after its place, wrapping to the
    /// first. Consumed by the recompute, however many frames the
    /// relayout takes to let it run.
    pub seek: Option<Seek>,
    /// A replace just edited the document, so Ctrl+Z and Ctrl+Shift+Z
    /// pass through to it and take the replacement back. Any key the
    /// bar claims turns them back to the field. Clicks never set this:
    /// a click off the bar closes it instead.
    pub doc_intent: bool,
    pub matches: Vec<Selection>,
    /// Highlight rects for the matches inside the band window alone;
    /// the counter and navigation use the full match list.
    pub rects: Vec<(usize, (f32, DocY, f32, f32))>,
    /// The scroll position `rects` was computed around, so drifting a
    /// viewport past it triggers a refresh.
    pub rects_scroll: DocY,
    pub current: usize,
    pub stale: bool,
    /// The reader changed the query since the matches were last
    /// computed: the run that follows is a request of theirs, as a step
    /// of the search is.
    pub asked: bool,
    /// The view goes to the current match by a recorded top, its rows
    /// not drawn yet: they were out of the view's reach, or inside a
    /// closed details group. The exact row still owes a centering.
    pub settle: bool,
}

/// Where a field's text was last drawn: the left edge of its text and
/// the x of every character boundary from there, the windowed text's
/// characters at their drawn places and the cut ones beyond the box. A
/// click and a drag read it; the bar refreshes it every frame it
/// draws, so it describes the text the pointer sees.
#[derive(Debug, Default, Clone)]
pub struct FieldView {
    pub left: f32,
    pub offsets: Vec<f32>,
    /// The bytes drawn, which the next frame keeps while the caret
    /// stays inside them.
    pub window: Range<usize>,
    /// The caret's bar as this paint places it, lit or not, in the
    /// window's logical pixels: the x of the middle of its stroke, its
    /// top, its width and its height. The system's input method opens
    /// its candidates beside it.
    pub caret: [f32; 4],
}

/// The second row of the bar: the replacement text and whether its
/// field takes the typing instead of the query.
pub struct ReplaceRow {
    pub field: TextField,
    pub focused: bool,
}

impl SearchState {
    /// The replace row is shown and takes the typing.
    pub fn replace_focused(&self) -> bool {
        self.replace.as_ref().is_some_and(|row| row.focused)
    }

    /// The field the keyboard feeds.
    pub fn focused(&self) -> &TextField {
        match self.replace.as_ref() {
            Some(row) if row.focused => &row.field,
            _ => &self.query,
        }
    }

    pub fn focused_mut(&mut self) -> &mut TextField {
        match self.replace.as_mut() {
            Some(row) if row.focused => &mut row.field,
            _ => &mut self.query,
        }
    }

    /// The focused field's selected text, when any; the one accessor
    /// copy and cut share so they cannot drift.
    pub fn focused_selection(&self) -> Option<String> {
        let text = self.focused().selected_text();
        (!text.is_empty()).then(|| text.to_string())
    }
}

/// The panel over the document's top-right corner: a box per field,
/// the find box with the count and the regex mark at its right, the
/// replace box with the key that replaces all. The fields' views are
/// refreshed for the mouse. `caret_lit` is the blink's lit half while
/// the panel has the keys. `composing` is the composing text of an
/// input method while the panel has the keys: the field the keyboard
/// feeds draws it.
pub fn draw_bar(
    painter: &mut Painter,
    theme: &Theme,
    state: &mut SearchState,
    width: f32,
    caret_lit: bool,
    composing: Option<Shown>,
) {
    let fg = theme.ui.overlay_fg;
    let seat = seat(width, state.replace.is_some());
    let on_replace = state.replace_focused();
    let find_state = if state.error {
        Field::Wrong
    } else if on_replace {
        Field::Rest
    } else {
        Field::Keys
    };
    let regex = state.regex;
    let hint_w = parts::hint_width(painter, REPLACE_ALL);
    // The frame, the boxes, the signs, the mark and the key change
    // with none of the letters typed: they are painted once and kept.
    let mut key = vec![STILL_SEARCH, find_state as u32, u32::from(on_replace)];
    key.push(u32::from(regex));
    key.extend(parts::rect_key(seat.panel));
    key.extend(parts::panel_key(theme));
    parts::still(painter, Slot::Panel, &key, |painter| {
        paint_still(painter, theme, &seat, find_state, on_replace, regex, hint_w);
    });

    let (fx, fy, _, _) = seat.find;
    let counter = if state.query.is_empty() || state.error {
        String::new()
    } else {
        let shown = if state.matches.is_empty() {
            0
        } else {
            state.current + 1
        };
        format!("{shown}/{}", state.matches.len())
    };
    let counter_w = painter.measure(&counter, CODE_FAMILY, COUNTER_SIZE, 400);
    let counter_color = if !state.query.is_empty() && state.matches.is_empty() {
        theme.alerts.caution
    } else {
        secondary(fg)
    };
    let counter_x = seat.toggle.0 - BESIDE - counter_w;
    let counter_top = parts::centered_top_in(painter, CODE_FAMILY, fy, FIELD_H, COUNTER_SIZE, 400);
    painter.text(
        counter_x,
        counter_top,
        &counter,
        CODE_FAMILY,
        COUNTER_SIZE,
        400,
        counter_color,
    );

    let left = fx + AFTER_SIGN;
    state.query_view = draw_field(
        painter,
        theme,
        &state.query,
        left,
        fy + LINE_Y,
        (counter_x - BESIDE - left).max(0.0),
        "Find",
        !on_replace,
        caret_lit,
        state.query_view.window.start,
        composing,
    );

    if let (Some(row), Some(below)) = (state.replace.as_ref(), seat.replace) {
        let (bx, by, bw, _) = below;
        let hint_x = bx + bw - BESIDE - hint_w;
        let left = bx + AFTER_SIGN;
        state.replace_view = draw_field(
            painter,
            theme,
            &row.field,
            left,
            by + LINE_Y,
            (hint_x - BESIDE - left).max(0.0),
            "Replace",
            row.focused,
            caret_lit,
            state.replace_view.window.start,
            composing,
        );
    }
}

/// The first word of the key of each panel that keeps its still part.
const STILL_SEARCH: u32 = 1;
pub(crate) const STILL_GOTO: u32 = 2;
pub(crate) const STILL_PATH: u32 = 3;

/// The part of the panel that no typed letter changes: the frame, the
/// two boxes with the outline of their state, their signs, the regex
/// mark, and the key that replaces all.
fn paint_still(
    painter: &mut Painter,
    theme: &Theme,
    seat: &Seat,
    find_state: Field,
    on_replace: bool,
    regex: bool,
    hint_w: f32,
) {
    let ui = &theme.ui;
    let fg = ui.overlay_fg;
    parts::frame(painter, theme, seat.panel);
    parts::field_box(painter, theme, seat.find, FIELD_RADIUS, find_state);
    sign_in(painter, Sign::Find, seat.find, secondary(fg));

    // The regex mark, tinted as a current row while it is on.
    let (tx, ty, tw, th) = seat.toggle;
    let mark = if regex {
        painter.fill(tx, ty, tw, th, 5.0, accent_fill(ui.sidebar_dir));
        parts::current_text(ui.sidebar_dir, fg, ui.overlay_bg)
    } else {
        secondary(fg)
    };
    let mark_w = painter.measure(".*", CODE_FAMILY, COUNTER_SIZE, 600);
    let mark_top = parts::centered_top_in(painter, CODE_FAMILY, ty, th, COUNTER_SIZE, 600);
    painter.text(
        tx + (tw - mark_w) / 2.0,
        mark_top,
        ".*",
        CODE_FAMILY,
        COUNTER_SIZE,
        600,
        mark,
    );

    if let Some(below) = seat.replace {
        let (bx, by, bw, _) = below;
        let keys = if on_replace { Field::Keys } else { Field::Rest };
        parts::field_box(painter, theme, below, FIELD_RADIUS, keys);
        sign_in(painter, Sign::Replace, below, secondary(fg));
        let hint_x = bx + bw - BESIDE - hint_w;
        let hint_y = by + (FIELD_H - parts::CAP_H) / 2.0;
        parts::hints(painter, hint_x, hint_y, hint_w, &[REPLACE_ALL], fg);
    }
}

/// The sign of a field, at the left of its box.
fn sign_in(painter: &mut Painter, sign: Sign, field: Rect, color: Rgba) {
    let (x, y, _, h) = field;
    parts::sign(painter, sign, x + SIGN_X, y + (h - SIGN) / 2.0, SIGN, color);
}

/// What a click at logical window coordinates lands on in the bar.
pub enum BarHit {
    Toggle,
    Query,
    Replace,
}

/// The part of the panel under a point, `None` outside the panel. The
/// air around a box belongs to the nearest box.
pub fn bar_hit(width: f32, replace_row: bool, px: f32, py: f32) -> Option<BarHit> {
    let seat = seat(width, replace_row);
    if !holds(seat.panel, px, py) {
        return None;
    }
    if holds(seat.toggle, px, py) {
        return Some(BarHit::Toggle);
    }
    match seat.replace {
        Some((_, top, _, _)) if py >= top - GAP / 2.0 => Some(BarHit::Replace),
        _ => Some(BarHit::Query),
    }
}

/// One field row: windowed text with the caret kept visible, the
/// placeholder when empty, the selection drawn only on the field the
/// keyboard feeds, and its caret only on the blink's lit half
/// (`caret_lit`). Answers where the text stands, for the mouse.
///
/// With a composing text of an input method (`composing`), the field
/// the keyboard feeds draws it in a box at its caret, inside the
/// field's room, and draws no placeholder. The box covers the caret's
/// place, and the caller asks for no caret then.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_field(
    painter: &mut Painter,
    theme: &Theme,
    field: &TextField,
    left: f32,
    top: f32,
    avail: f32,
    placeholder: &str,
    focused: bool,
    caret_lit: bool,
    previous_start: usize,
    composing: Option<Shown>,
) -> FieldView {
    let ui = &theme.ui;
    let composing = composing.filter(|_| focused);
    let text = field.text();
    let (window, cut) = window_fit(painter, text, field.caret(), avail, previous_start);
    let shown = if cut {
        format!("\u{2026}{}", &text[window.clone()])
    } else {
        text[window.clone()].to_string()
    };
    // The boundaries are read on the drawn window's shaped line, so a
    // caret in the middle of a text too long for the pill still lands
    // under its character, and one in right-to-left text at its place.
    let places = painter.places(&shown, CODE_FAMILY, QUERY_SIZE, 400);
    let positions = &places.carets;
    // The character of the drawn line at a byte of the text, which is
    // cut to the window.
    let drawn = |at: usize| {
        let at = at.clamp(window.start, window.end);
        usize::from(cut) + text[window.start..at].chars().count()
    };
    let x_of = |at: usize| positions.get(drawn(at)).copied().unwrap_or(0.0);
    if focused {
        if let Some(range) = field.selection() {
            let mut boxes = places.boxes(drawn(range.start)..drawn(range.end));
            if boxes.is_empty() {
                // No character of the selection is drawn: it is outside
                // the window, and its mark is at the window's edge.
                let (from, to) = (x_of(range.start), x_of(range.end));
                boxes.push((from.min(to), from.max(to)));
            }
            for (index, &(from, to)) in boxes.iter().enumerate() {
                // Two boxes with a thin letter between them do not
                // overlap: each takes half the gap.
                let before = index
                    .checked_sub(1)
                    .map_or(SELECTION_PAD, |i| (from - boxes[i].1) / 2.0)
                    .min(SELECTION_PAD);
                let after = boxes
                    .get(index + 1)
                    .map_or(SELECTION_PAD, |next| (next.0 - to) / 2.0)
                    .min(SELECTION_PAD);
                painter.fill(
                    left + from - before,
                    top - 1.0,
                    to - from + before + after,
                    22.0,
                    4.0,
                    ui.selection_bg,
                );
            }
        }
    }
    if text.is_empty() && composing.is_some() {
        // The box is drawn where the placeholder would be.
    } else if text.is_empty() {
        painter.text(
            left + 6.0,
            top + TEXT_DROP,
            placeholder,
            CODE_FAMILY,
            QUERY_SIZE,
            400,
            secondary(ui.overlay_fg),
        );
    } else {
        painter.text(
            left,
            top + TEXT_DROP,
            &shown,
            CODE_FAMILY,
            QUERY_SIZE,
            400,
            ui.overlay_fg,
        );
    }
    let caret_x = left + x_of(field.caret()) + 1.0;
    if focused && caret_lit {
        painter.line(caret_x, top + 1.0, caret_x, top + 19.0, 1.0, ui.overlay_fg);
    }
    if let Some(shown) = composing {
        compose::draw(
            painter,
            shown,
            compose::Spot {
                x: caret_x,
                top: top - 1.0,
                height: 22.0,
                text_top: top + TEXT_DROP,
                room: (left, left + avail),
                family: CODE_FAMILY,
                size: QUERY_SIZE,
                weight: 400,
                // The bar's own background: a selection beside the
                // box keeps its color. The edge shows where the box
                // covers the text after the caret.
                bg: ui.overlay_bg,
                fg: ui.overlay_fg,
                edged: true,
            },
        );
    }
    // Every boundary from the drawn window's start, the hidden ones
    // placed beyond the drawn text on the side where the text goes on:
    // a click at the box's edge reaches them one at a time, and the
    // window follows the caret. A text reading right to left runs from
    // the right, so the characters after the window continue left of
    // it, and the ones before it stand right of it. The direction is
    // the drawn line's own, read off its boundaries, which fall from
    // the right when the shaper laid it right to left: the first strong
    // character says otherwise for Arabic digits (numbers to the
    // shaper), for Thaana or Syriac (right to left to the shaper, not
    // to the face routing) and for a direction mark.
    let rtl = positions
        .first()
        .zip(positions.last())
        .is_some_and(|(first, last)| first > last);
    let side = if rtl { -1.0 } else { 1.0 };
    // A hidden side is shaped once, for the width of each of its
    // characters, and its boundaries go outward from the window's edge
    // one character at a time, each a character's width farther than
    // the one before. The side's own order on a line means nothing to
    // the click, since it is not drawn: read as positions, a side that
    // mixes directions folds back on itself, and a boundary of it can
    // tie a drawn one and take the click.
    let advances = |painter: &mut Painter, slice: &str, from_end: bool| -> Vec<f32> {
        let widths = painter.advances(slice, CODE_FAMILY, QUERY_SIZE, 400);
        let mut sum = 0.0;
        let mut out = Vec::with_capacity(widths.len() + 1);
        out.push(0.0);
        if from_end {
            for width in widths.iter().rev() {
                sum += width;
                out.push(sum);
            }
            out.reverse();
        } else {
            for width in &widths {
                sum += width;
                out.push(sum);
            }
        }
        out
    };
    let after = advances(painter, &text[window.end..], false);
    let before = advances(painter, &text[..window.start], true);
    let end_index = text[..window.end].chars().count();
    let offsets = field
        .boundaries()
        .enumerate()
        .map(|(index, at)| {
            if at > window.end {
                let advance = after.get(index - end_index).copied().unwrap_or(0.0);
                x_of(window.end) + side * advance
            } else if at >= window.start {
                x_of(at)
            } else {
                let advance = before.get(index).copied().unwrap_or(0.0);
                x_of(window.start) - side * advance
            }
        })
        .collect();
    FieldView {
        left,
        offsets,
        window,
        caret: [caret_x, top + 1.0, 1.0, 18.0],
    }
}

/// Whether a point in logical window coordinates lands on the regex
/// mark.
pub fn toggle_hit(width: f32, px: f32, py: f32) -> bool {
    holds(seat(width, false).toggle, px, py)
}

/// The slice of a long query that gets drawn, as a byte range that always
/// contains the caret, and whether characters were cut from the left.
/// The window keeps the start it had at the last frame while the caret
/// stays inside it, as a one-line field does: a click on a drawn letter
/// does not shift the text, and a letter typed in the middle stays in
/// view. It never starts past the tail, the first start that shows the
/// text's end, so a text that shrinks (BackSpace at its end, the undo
/// of a paste) or a field that widens fills the field again. When the
/// caret leaves the window, the window slides by the least: to the
/// caret on the left, to the first start that shows the caret on the
/// right, which for a caret at the end is the tail. A longer slice is
/// wider, so the tail, the end of a window and a slide to the right are
/// binary searches over the character boundaries: a dozen measures each
/// for a query of thousands of characters, where one per character cost
/// the square of the length at every frame. A longer slice can also draw
/// narrower (a ligature, a letter's form), which a binary search does
/// not expect, so the window's end is never short of the caret whatever
/// the searches found.
fn window_fit(
    painter: &mut Painter,
    query: &str,
    caret: usize,
    avail: f32,
    previous_start: usize,
) -> (Range<usize>, bool) {
    let fits = |painter: &mut Painter, start: usize, end: usize| {
        let slice = &query[start..end];
        let width = if start > 0 {
            painter.measure(&format!("\u{2026}{slice}"), CODE_FAMILY, QUERY_SIZE, 400)
        } else {
            painter.measure(slice, CODE_FAMILY, QUERY_SIZE, 400)
        };
        width <= avail
    };
    if fits(painter, 0, query.len()) {
        return (0..query.len(), false);
    }
    let starts: Vec<usize> = query.char_indices().map(|(offset, _)| offset).collect();
    let tail = {
        let (mut lo, mut hi) = (0, starts.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if fits(painter, starts[mid], query.len()) {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        starts.get(lo).copied().unwrap_or(query.len())
    };
    // The last frame's start, on the text as it is now.
    let mut start = previous_start.min(query.len());
    while !query.is_char_boundary(start) {
        start -= 1;
    }
    let mut start = start.min(tail);
    if caret < start {
        start = caret;
    }
    // The end a window reaches from its start: the last boundary whose
    // slice fits.
    let end_from = |painter: &mut Painter, start: usize| -> usize {
        let ends: Vec<usize> = query[start..]
            .char_indices()
            .map(|(offset, c)| start + offset + c.len_utf8())
            .collect();
        let (mut lo, mut hi) = (0, ends.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if fits(painter, start, ends[mid]) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            start
        } else {
            ends[lo - 1]
        }
    };
    let mut end = end_from(painter, start);
    if caret > end {
        // The caret right of the window: the first start that shows it.
        let from = starts.partition_point(|s| *s <= start);
        let to = starts.partition_point(|s| *s < caret);
        let slide = &starts[from..to];
        let (mut lo, mut hi) = (0, slide.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if fits(painter, slide[mid], caret) {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        start = slide.get(lo).copied().unwrap_or(caret);
        end = end_from(painter, start);
    }
    (start..end.max(caret), start > 0)
}

/// A query with any capital letter matches exactly; an all-lowercase
/// query matches case-insensitively.
pub fn smart_case_sensitive(query: &str) -> bool {
    query.chars().any(|c| c.is_uppercase())
}

/// Lowercase fold for matching. A multi-character expansion keeps only
/// its first character so haystack and needle stay aligned one to one.
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// One run of addressable text: `text[range]` maps linearly into the
/// span's text from its start.
struct Seg {
    range: Range<usize>,
    block: usize,
    span: usize,
}

/// The document's display text flattened into one string, walked from
/// the model through the same pieces the copies use, beside the table
/// mapping its addressable bytes back to model positions. Separators,
/// joiners and labels contribute their characters but no segment, so a
/// range covering them alone converts to no selection.
struct Haystack {
    text: String,
    segs: Vec<Seg>,
    /// Where each block separator stands in `text`, in order: the
    /// regex walks the text between two of them as one block.
    seps: Vec<usize>,
}

impl Haystack {
    fn build(doc: &Document) -> Haystack {
        let mut hay = Haystack {
            text: String::new(),
            segs: Vec::new(),
            seps: Vec::new(),
        };
        for index in 0..doc.blocks.len() {
            let mut opened = false;
            for piece in block_pieces(doc, index) {
                match piece {
                    Piece::Sep(text) => hay.push_inert(&mut opened, text),
                    Piece::Label(text) => hay.push_inert(&mut opened, &text),
                    Piece::Addr { span, text } => {
                        // An empty piece (an empty code line, an empty
                        // cell) keeps a zero-length segment, so the
                        // joiners around it stand between two segments
                        // and a match made of them maps exactly.
                        hay.open(&mut opened);
                        hay.segs.push(Seg {
                            range: hay.text.len()..hay.text.len() + text.len(),
                            block: index,
                            span,
                        });
                        hay.text.push_str(&text);
                    }
                }
            }
        }
        hay
    }

    /// Plants the block boundary ahead of a block's first character:
    /// newline, separator, newline, so `^` and `$` treat every block as
    /// its own line, and the regex walk stops each block at its
    /// separator.
    fn open(&mut self, opened: &mut bool) {
        if !*opened {
            if !self.text.is_empty() {
                self.text.push('\n');
                self.seps.push(self.text.len());
                self.text.push(BLOCK_SEP);
                self.text.push('\n');
            }
            *opened = true;
        }
    }

    /// The stretch of `text` each block takes, from just past the
    /// separator before it to the separator after it, in order.
    fn blocks(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        let starts =
            std::iter::once(0).chain(self.seps.iter().map(|&at| at + BLOCK_SEP.len_utf8()));
        let ends = self
            .seps
            .iter()
            .copied()
            .chain(std::iter::once(self.text.len()));
        starts.zip(ends).map(|(start, end)| start..end)
    }

    fn push_inert(&mut self, opened: &mut bool, text: &str) {
        if text.is_empty() {
            return;
        }
        self.open(opened);
        self.text.push_str(text);
    }

    /// The selection a byte range of `text` converts to, clipped to the
    /// addressable characters inside it. An empty range, a range covering
    /// the block separator, or one holding neither an addressable byte
    /// nor a line joiner converts to nothing.
    ///
    /// A line joiner is addressed through its neighbors: a range starting
    /// on the `\n` right after a segment starts at that segment's end, and
    /// one ending right after a `\n` that a segment follows ends at that
    /// segment's start. So a match made of line breaks alone selects from
    /// the end of one piece to the start of the next, and never across
    /// blocks, since the `\n` beside the separator has a segment on one
    /// side only and the two ends meet.
    fn selection(&self, range: Range<usize>) -> Option<Selection> {
        if range.is_empty() || self.text[range.clone()].contains(BLOCK_SEP) {
            return None;
        }
        let bytes = self.text.as_bytes();
        let at = |seg: &Seg, byte: usize| ModelPos {
            block: seg.block,
            span: seg.span,
            byte,
        };
        let first = self
            .segs
            .partition_point(|seg| seg.range.end <= range.start);
        let start = match first.checked_sub(1).map(|i| &self.segs[i]) {
            Some(before) if bytes[range.start] == b'\n' && before.range.end == range.start => {
                at(before, before.range.len())
            }
            _ => {
                let head = self.segs.get(first)?;
                at(head, range.start.saturating_sub(head.range.start))
            }
        };
        let last = self.segs.partition_point(|seg| seg.range.start < range.end);
        let end = match self.segs.get(last) {
            Some(after) if bytes[range.end - 1] == b'\n' && after.range.start == range.end => {
                at(after, 0)
            }
            _ => {
                let tail = &self.segs[last.checked_sub(1)?];
                at(tail, range.end.min(tail.range.end) - tail.range.start)
            }
        };
        (start < end).then_some(Selection { start, end })
    }
}

/// Every match in document order, found in the model's display text, so
/// matching needs no layout. Display joiners (tabs between table cells,
/// newlines between rows and code lines) keep a phrase from matching
/// across them, and blocks never join. Empty query, no matches.
pub fn matches(doc: &Document, query: &str) -> Vec<Selection> {
    if query.is_empty() {
        return Vec::new();
    }
    if let Some(lines) = sole_code_lines(doc, query) {
        return if smart_case_sensitive(query) {
            let finder = memchr::memmem::Finder::new(query);
            line_matches(doc, lines, whole_lines(lines), 0, |line, _, out| {
                exact_in_line(line, &finder, out)
            })
        } else {
            let needle: String = query.chars().map(fold).collect();
            line_matches(doc, lines, whole_lines(lines), 0, |line, _, out| {
                folded_in_line(line, query, &needle, out)
            })
        };
    }
    matches_by_haystack(doc, query)
}

/// `matches` through the flattened text of the page.
fn matches_by_haystack(doc: &Document, query: &str) -> Vec<Selection> {
    let hay = Haystack::build(doc);
    let exact = smart_case_sensitive(query);
    let found = if reads_spaces(doc, &hay.text, query) {
        find_spaced(&hay.text, query, exact)
    } else if exact {
        find_exact(&hay.text, query)
    } else {
        find_folded(&hay.text, query)
    };
    found
        .into_iter()
        .filter_map(|range| hay.selection(range))
        .collect()
}

/// Every whole-word occurrence of `word`, exact case, in document
/// order: a match counts when the characters on both sides of it are
/// not word characters, so `count` is found in `count + 1` and not in
/// `recount` or `count_all`.
pub fn word_matches(doc: &Document, word: &str) -> Vec<Selection> {
    if word.is_empty() {
        return Vec::new();
    }
    if let Some(lines) = sole_code_lines(doc, word) {
        return words_in_lines(doc, lines, word, whole_lines(lines));
    }
    word_matches_by_haystack(doc, word)
}

/// A part of a line: the line's index, the part's first byte and the
/// byte it ends before. The lines a layout holds are such parts: a line
/// is held whole, but a line of more than `LONG_LINE` bytes is held by
/// its pieces around the view. In a part that starts inside its line
/// the scan starts just before the part's first byte: for a text that
/// overlaps itself (`aa` in `aaaa`) and a part cut inside such a
/// stretch, the occurrences found can be other ones than a scan of the
/// whole line finds.
pub type LinePart = (usize, usize, usize);

/// Each line of a block, whole.
fn whole_lines(lines: &CodeBody) -> impl Iterator<Item = LinePart> {
    (0..lines.len()).map(|line| (line, 0, usize::MAX))
}

/// `word_matches` in the line parts `starts` of a document that is one
/// code block: the occurrences that begin in those bytes, which are the
/// ones a search of the whole file finds there. None in any other
/// document, and none for a word with a line break.
pub fn word_matches_in(doc: &Document, word: &str, starts: &[LinePart]) -> Vec<Selection> {
    match sole_code_lines(doc, word) {
        Some(body) if !word.is_empty() => words_in_lines(doc, body, word, starts.iter().copied()),
        _ => Vec::new(),
    }
}

/// `text_matches` in the line parts `starts` of a document that is one
/// code block. None in any other document, and none for a text with a
/// line break.
pub fn text_matches_in(doc: &Document, text: &str, starts: &[LinePart]) -> Vec<Selection> {
    match sole_code_lines(doc, text) {
        Some(body) if !text.is_empty() => {
            let finder = memchr::memmem::Finder::new(text);
            line_matches(
                doc,
                body,
                starts.iter().copied(),
                text.len() - 1,
                |line, part, out| exact_in_part(line, part, &finder, out),
            )
        }
        _ => Vec::new(),
    }
}

/// The whole-word occurrences of `word` in the line parts `within` of
/// a one-block document.
fn words_in_lines(
    doc: &Document,
    lines: &CodeBody,
    word: &str,
    within: impl Iterator<Item = LinePart>,
) -> Vec<Selection> {
    let finder = memchr::memmem::Finder::new(word);
    line_matches(doc, lines, within, word.len() - 1, |line, part, out| {
        let from = out.len();
        exact_in_part(line, part, &finder, out);
        // A line's neighbour is a line break, never a word character.
        let mut kept = from;
        for i in from..out.len() {
            let range = out[i].clone();
            let before = line[..range.start].chars().next_back();
            let after = line[range.end..].chars().next();
            if !before.is_some_and(word_char) && !after.is_some_and(word_char) {
                out[kept] = range;
                kept += 1;
            }
        }
        out.truncate(kept);
    })
}

fn word_matches_by_haystack(doc: &Document, word: &str) -> Vec<Selection> {
    let hay = Haystack::build(doc);
    find_exact(&hay.text, word)
        .into_iter()
        .filter(|range| {
            let before = hay.text[..range.start].chars().next_back();
            let after = hay.text[range.end..].chars().next();
            !before.is_some_and(word_char) && !after.is_some_and(word_char)
        })
        .filter_map(|range| hay.selection(range))
        .collect()
}

/// The exact occurrences of a text, wherever it appears, partial words
/// included and the case as written: what a selected text lights.
/// `word_matches` is the whole-word form, what a double-clicked word
/// lights.
pub fn text_matches(doc: &Document, text: &str) -> Vec<Selection> {
    if text.is_empty() {
        return Vec::new();
    }
    if let Some(lines) = sole_code_lines(doc, text) {
        let finder = memchr::memmem::Finder::new(text);
        return line_matches(doc, lines, whole_lines(lines), 0, |line, part, out| {
            exact_in_part(line, part, &finder, out)
        });
    }
    text_matches_by_haystack(doc, text)
}

fn text_matches_by_haystack(doc: &Document, text: &str) -> Vec<Selection> {
    let hay = Haystack::build(doc);
    find_exact(&hay.text, text)
        .into_iter()
        .filter_map(|range| hay.selection(range))
        .collect()
}

/// The lines of a document that is one code block (a code file, a text
/// file, the source view), when `needle` holds no line break. The
/// flattened text of such a document is its lines joined by line
/// breaks, so a needle without one matches inside a line or not at all,
/// and the lines can be searched where they are: no copy of the file,
/// and a match's line is the line it was found in.
fn sole_code_lines<'a>(doc: &'a Document, needle: &str) -> Option<&'a CodeBody> {
    if needle.contains('\n') {
        return None;
    }
    match &doc.blocks[..] {
        [block] => match &block.kind {
            BlockKind::CodeBlock { lines, .. } => Some(lines),
            _ => None,
        },
        _ => None,
    }
}

/// Whether the document is one code block: a code file, a text file,
/// the source view of the editor.
pub fn sole_code_block(doc: &Document) -> bool {
    sole_code_lines(doc, "").is_some()
}

/// The match a query typed in the search bar starts from: the first
/// whose top is at `y`, the top of the view, or under it, and the
/// first match of the page when none is. In a file that is one code
/// block the tops never decrease down the matches, so a binary search
/// finds it; a page's matches (two cells of a table row) need each
/// top. A match with no top is under what the pass has placed, unless
/// the page does not show its block (`LayoutDoc::shows`): a match
/// inside a closed details group, or in the front matter the hidden
/// look took out, is passed over. None when the page shows no match.
///
/// The matches are in the order of the file, which is the order of
/// the page but for the footnotes: `layout_begin` places them after
/// the body. A match of the body comes before a match of a note, and
/// of two notes the higher on the page comes first.
pub fn first_from_view(
    lay: &LayoutDoc,
    doc: &Document,
    matches: &[Selection],
    y: DocY,
) -> Option<usize> {
    if sole_code_block(doc) {
        let found = selection::first_match_from(lay, doc, matches, y);
        debug_assert_eq!(
            found,
            selection::match_tops(lay, doc, matches)
                .iter()
                .position(|top| *top >= y)
        );
        return found.or((!matches.is_empty()).then_some(0));
    }
    let tops = selection::match_tops(lay, doc, matches);
    let shown =
        |index: usize| tops[index] != DocY::MAX || lay.shows(doc, matches[index].ordered().0.block);
    let note = |index: usize| {
        doc.blocks
            .get(matches[index].ordered().0.block)
            .is_some_and(|block| matches!(block.kind, BlockKind::FootnoteDef { .. }))
    };
    let first = |from: DocY| {
        let mut highest_note: Option<usize> = None;
        for index in 0..matches.len() {
            if tops[index] < from || !shown(index) {
                continue;
            }
            if !note(index) {
                return Some(index);
            }
            match highest_note {
                Some(held) if tops[held] <= tops[index] => {}
                _ => highest_note = Some(index),
            }
        }
        highest_note
    };
    first(y).or_else(|| first(DocY::MIN))
}

/// The match a query starts from when a place of the file is asked
/// in place of the view: the place of a replace, or the place a
/// waiting request names. The first match of the file at `offset` or
/// after it that the page shows (`LayoutDoc::shows`), and the first
/// the page shows when none is. None when the page shows no match.
///
/// In a file that is one code block the matches follow its lines, so
/// their offsets never decrease, and the page shows the block or does
/// not: a binary search finds the match, as for the start from the
/// view. Each key of a query asks, and one letter has millions of
/// matches in a big file: the walk of each match took 10 ms there.
pub fn first_from_offset(
    lay: &LayoutDoc,
    doc: &Document,
    matches: &[Selection],
    offset: usize,
) -> Option<usize> {
    if !sole_code_block(doc) {
        return walked_from_offset(lay, doc, matches, offset);
    }
    let shown = matches
        .first()
        .is_some_and(|first| lay.shows(doc, first.ordered().0.block));
    let found = shown.then(|| {
        let from = matches.partition_point(|sel| {
            !model_offset(doc, &sel.ordered().0).is_some_and(|at| at >= offset)
        });
        if from < matches.len() {
            from
        } else {
            0
        }
    });
    debug_assert_eq!(found, walked_from_offset(lay, doc, matches, offset));
    found
}

/// `first_from_offset` by a walk of each match: the rule, for a page,
/// where a match can be in a block the page does not show.
fn walked_from_offset(
    lay: &LayoutDoc,
    doc: &Document,
    matches: &[Selection],
    offset: usize,
) -> Option<usize> {
    let shown = |sel: &Selection| lay.shows(doc, sel.ordered().0.block);
    matches
        .iter()
        .position(|sel| {
            model_offset(doc, &sel.ordered().0).is_some_and(|at| at >= offset) && shown(sel)
        })
        .or_else(|| matches.iter().position(shown))
}

/// The matches `find` reports in each of the line parts `within` of a
/// one-block document, in document order. `find` is given the line and
/// the bytes of its search: from `reach` bytes before the part's first
/// byte to a character boundary `reach` bytes past the part's end or
/// more, so that a match with a byte in the part is found whole; it
/// appends the byte ranges of the matches, counted from the line's
/// start.
fn line_matches(
    doc: &Document,
    lines: &CodeBody,
    within: impl Iterator<Item = LinePart>,
    reach: usize,
    mut find: impl FnMut(&str, Range<usize>, &mut Vec<Range<usize>>),
) -> Vec<Selection> {
    let mut out = Vec::new();
    let mut found: Vec<Range<usize>> = Vec::new();
    for (span, from, to) in within {
        if span >= lines.len() {
            continue;
        }
        let line = lines.line(&doc.source, span);
        if line.is_empty() {
            continue;
        }
        let mut end = to.saturating_add(reach).min(line.len());
        while !line.is_char_boundary(end) {
            end += 1;
        }
        // A match that begins before the part and ends in it has a
        // box in the part's first row: the scan starts `reach` bytes
        // early for it.
        let mut start = from.saturating_sub(reach).min(end);
        while !line.is_char_boundary(start) {
            start -= 1;
        }
        found.clear();
        find(line, start..end, &mut found);
        out.extend(found.iter().map(|range| Selection {
            start: ModelPos {
                block: 0,
                span,
                byte: range.start,
            },
            end: ModelPos {
                block: 0,
                span,
                byte: range.end,
            },
        }));
    }
    out
}

/// `exact_in_line` on the bytes `part` of a line, the ranges counted
/// from the line's start.
fn exact_in_part(
    line: &str,
    part: Range<usize>,
    query: &memchr::memmem::Finder,
    out: &mut Vec<Range<usize>>,
) {
    let from = out.len();
    let base = part.start;
    exact_in_line(&line[part], query, out);
    for range in &mut out[from..] {
        *range = range.start + base..range.end + base;
    }
}

/// `find_exact` on one line, appended to `out`: the occurrences in
/// order, the scan resuming at each match's end.
fn exact_in_line(line: &str, query: &memchr::memmem::Finder, out: &mut Vec<Range<usize>>) {
    let len = query.needle().len();
    out.extend(
        query
            .find_iter(line.as_bytes())
            .map(|start| start..start + len),
    );
}

/// `find_folded` on one line, appended to `out`. A line of ASCII folds
/// byte for byte, so it is compared where it is; any other line goes
/// through the fold and its offset table.
fn folded_in_line(line: &str, query: &str, needle: &str, out: &mut Vec<Range<usize>>) {
    if !line.is_ascii() {
        out.extend(find_folded(line, query));
        return;
    }
    // A folded character outside ASCII is in no ASCII line.
    if !needle.is_ascii() {
        return;
    }
    let (hay, needle) = (line.as_bytes(), needle.as_bytes());
    let Some((&first, rest)) = needle.split_first() else {
        return;
    };
    // The folded needle is lowercase: its first byte stands in the
    // line as itself or as its capital.
    let capital = first.to_ascii_uppercase();
    let mut at = 0;
    while at + needle.len() <= hay.len() {
        let Some(step) = memchr::memchr2(first, capital, &hay[at..]) else {
            return;
        };
        at += step;
        if at + needle.len() > hay.len() {
            return;
        }
        if hay[at + 1..at + needle.len()]
            .iter()
            .zip(rest)
            .all(|(h, n)| h.to_ascii_lowercase() == *n)
        {
            out.push(at..at + needle.len());
            at += needle.len();
        } else {
            at += 1;
        }
    }
}

/// Every regex match in document order, or `None` when the pattern does
/// not compile or exceeds the engine's backtracking limit, which the bar
/// reports as an invalid pattern. `^` and `$` match at line starts and
/// ends. Case follows smart case read from the pattern's literal
/// characters. Each block is searched on its own (`walk_blocks`), so a
/// match never crosses blocks.
pub fn regex_matches(doc: &Document, pattern: &str) -> Option<Vec<Selection>> {
    if pattern.is_empty() {
        return Some(Vec::new());
    }
    let found = guarded(|| {
        let regex = compile(pattern)?;
        let hay = Haystack::build(doc);
        walk_page(doc, &hay, pattern, |text, pos| {
            let found = regex.find_from_pos(text, pos).ok()?;
            Some(found.map(|m| (m.start()..m.end(), ())))
        })
    })?;
    Some(found.into_iter().map(|(selection, ())| selection).collect())
}

/// What a regex search answers, or `None` when it panics: the bar then
/// calls the pattern invalid, and Oryx does not end with the text being
/// edited. The guard covers the engine and Oryx's own walk of the page
/// alike. The engine of 1.4.0 panicked on a group that refers to
/// itself, `(?:(\1|a)b){2}`. The search reads the document and changes
/// nothing, so nothing is left half done.
fn guarded<T>(search: impl FnOnce() -> Option<T>) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(search))
        .ok()
        .flatten()
}

/// The regex walk over the text a pattern reads. A pattern with a typed
/// space, on a page or in a book that holds a space separator, runs on
/// the text as `Spaced` reads it, so the typed space finds what it
/// finds in a plain search. Any other pattern runs on the flattened
/// text as it is: a pattern that names a no-break space still finds it.
fn walk_page<T>(
    doc: &Document,
    hay: &Haystack,
    pattern: &str,
    find: impl FnMut(&str, usize) -> Option<Option<(Range<usize>, T)>>,
) -> Option<Vec<(Selection, T)>> {
    let spaces = pattern.contains(' ')
        && !pattern.contains(space_separator)
        && reads_spaces(doc, &hay.text, pattern);
    if !spaces {
        return walk_blocks(&hay.text, hay.blocks(), |range| hay.selection(range), find);
    }
    let page = Spaced::of(&hay.text, true);
    walk_blocks(
        &page.read,
        hay.blocks()
            .map(|block| page.place(block.start)..page.place(block.end)),
        |range| hay.selection(page.seat(range.start)..page.seat(range.end)),
        find,
    )
}

/// The regex walk over a page, one block at a time: the pattern runs on
/// the text up to the block's separator, so no match reaches into the
/// next block and the page is read once. The text before the block
/// stays in view for a lookbehind. `find` answers the first match from
/// a position, beside what the caller keeps of it, or `None` when the
/// engine fails. `page` is the text the pattern runs on, `blocks` its
/// stretch per block and `selection` what a range of it selects. A
/// match that converts to no selection (an empty one,
/// or the line breaks beside a separator alone) resumes one character
/// on, so the real matches it covered are still found.
fn walk_blocks<T>(
    page: &str,
    blocks: impl Iterator<Item = Range<usize>>,
    selection: impl Fn(Range<usize>) -> Option<Selection>,
    mut find: impl FnMut(&str, usize) -> Option<Option<(Range<usize>, T)>>,
) -> Option<Vec<(Selection, T)>> {
    let mut out = Vec::new();
    for block in blocks {
        let text = &page[..block.end];
        let mut pos = block.start;
        while pos <= block.end {
            let Some((found, kept)) = find(text, pos)? else {
                break;
            };
            match selection(found.clone()) {
                Some(selection) => {
                    out.push((selection, kept));
                    pos = found.end;
                }
                None => pos = next_boundary(text, found.start),
            }
        }
    }
    Some(out)
}

/// The next character boundary past `at`, or past the end so a caller's
/// scan terminates.
fn next_boundary(text: &str, at: usize) -> usize {
    text[at..]
        .chars()
        .next()
        .map_or(text.len() + 1, |c| at + c.len_utf8())
}

/// Every regex match beside its expanded replacement: `$1`, `$0` and
/// `${name}` read the match's own captures and `$$` is a literal dollar.
/// The selections equal `regex_matches` for the same pattern, index for
/// index, since both take the walk of `walk_blocks`, and `None` reports
/// the same failures.
pub fn regex_replacements(
    doc: &Document,
    pattern: &str,
    template: &str,
) -> Option<Vec<(Selection, String)>> {
    if pattern.is_empty() {
        return Some(Vec::new());
    }
    guarded(|| {
        let regex = compile(pattern)?;
        let hay = Haystack::build(doc);
        let template = unescape_template(template);
        let expander = fancy_regex::Expander::default();
        walk_page(doc, &hay, pattern, |text, pos| {
            let captures = regex.captures_from_pos(text, pos).ok()?;
            Some(captures.map(|captures| {
                let found = captures.get(0).expect("a match always captures group 0");
                (
                    found.start()..found.end(),
                    expander.expansion(&template, &captures),
                )
            }))
        })
    })
}

/// The replacement with its escapes read, the way VS Code's replace box
/// reads them in regex mode: `\n` a line break, `\t` a tab, `\\` one
/// backslash. Any other backslash sequence stays as typed, and a
/// backslash ending the template keeps itself. The group syntax is
/// dollar-based, so this pass and the expander never meet.
fn unescape_template(template: &str) -> Cow<'_, str> {
    if !template.contains('\\') {
        return Cow::Borrowed(template);
    }
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    Cow::Owned(out)
}

/// The most instructions a compiled pattern may have. The engine copies
/// a called group at each call (`\g<1>`), so a group that calls itself
/// twice doubles at each level: with no limit it asks for gigabytes and
/// the window stops answering, which no guard catches. At this limit
/// the engine refuses such a pattern in about 10 ms, and a pattern
/// typed by hand is under a tenth of it.
const MAX_PATTERN_SIZE: usize = 100_000;

/// The pattern with the standing flags: anchors match per line, and
/// smart case adds insensitivity. `None` for a pattern the engine
/// refuses, one over `MAX_PATTERN_SIZE` among them.
fn compile(pattern: &str) -> Option<fancy_regex::Regex> {
    let flags = if regex_case_sensitive(pattern) {
        "(?m)"
    } else {
        "(?mi)"
    };
    fancy_regex::RegexBuilder::new(&format!("{flags}{pattern}"))
        .max_prog_size(MAX_PATTERN_SIZE)
        .build()
        .ok()
}

/// Smart case for a pattern: a capital letter typed literally makes it
/// case-sensitive; the letter of an escape like `\W` does not count.
fn regex_case_sensitive(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c.is_uppercase() {
            return true;
        }
    }
    false
}

/// Byte ranges of every occurrence in order, non-overlapping: the scan
/// resumes at each match's end. An empty needle finds nothing, which
/// also keeps the scan from standing still.
fn find_exact(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    memchr::memmem::find_iter(text.as_bytes(), query.as_bytes())
        .map(|start| start..start + query.len())
        .collect()
}

/// Case-insensitive occurrences: haystack and needle fold to the same
/// alphabet, and each match maps back through the per-character offset
/// table, since folding can change a character's byte length.
fn find_folded(text: &str, query: &str) -> Vec<Range<usize>> {
    let needle: String = query.chars().map(fold).collect();
    let mut folded = String::with_capacity(text.len());
    let mut map: Vec<(usize, usize)> = Vec::new();
    for (at, c) in text.char_indices() {
        map.push((folded.len(), at));
        folded.push(fold(c));
    }
    map.push((folded.len(), text.len()));
    let seat = |at: usize| map[map.partition_point(|&(f, _)| f < at)].1;
    find_exact(&folded, &needle)
        .into_iter()
        .map(|range| seat(range.start)..seat(range.end))
        .collect()
}

/// Whether a search of this page reads its spaces as `Spaced` does: on
/// a page or in a book, for a query that holds a space, when the text
/// or the query holds a space separator. A query with no space finds
/// the same matches either way, since `Spaced` changes runs of spaces
/// alone, so it takes the exact search and its cost, as a document
/// that is one code block does, and a page with no separator.
fn reads_spaces(doc: &Document, text: &str, query: &str) -> bool {
    let separator = query.contains(space_separator);
    (separator || query.contains(' '))
        && !sole_code_block(doc)
        && (separator || separators(text).next().is_some())
}

/// Where each space separator of `text` starts, in order. Each is two
/// or three bytes that open with 0xC2, 0xE1, 0xE2 or 0xE3, so the walk
/// stops at those bytes alone and a text of ASCII is passed at the
/// speed of a byte search.
fn separators(text: &str) -> impl Iterator<Item = usize> + '_ {
    let bytes = text.as_bytes();
    let mut common = memchr::memchr3_iter(0xC2, 0xE2, 0xE3, bytes).peekable();
    let mut ogham = memchr::memchr_iter(0xE1, bytes).peekable();
    std::iter::from_fn(move || loop {
        let at = match (common.peek(), ogham.peek()) {
            (Some(&a), Some(&b)) if b < a => ogham.next(),
            (Some(_), _) => common.next(),
            (None, _) => ogham.next(),
        }?;
        if text[at..].chars().next().is_some_and(space_separator) {
            return Some(at);
        }
    })
}

/// The occurrences of `query` in the text of a page or a book, where a
/// space is a space: a no-break space, a thin space or another space
/// separator counts as the plain one, and a run of spaces that holds
/// one counts as one space, the gap the reader sees. `exact` keeps the
/// case. A match covers the text as the page has it, the whole of a
/// run it ends on.
fn find_spaced(text: &str, query: &str, exact: bool) -> Vec<Range<usize>> {
    let needle = Spaced::of(query, exact).read;
    let page = Spaced::of(text, exact);
    find_exact(&page.read, &needle)
        .into_iter()
        .map(|range| page.seat(range.start)..page.seat(range.end))
        .collect()
}

/// A text as `find_spaced` reads it: each run of spaces that holds a
/// space separator is one plain space, and the letters are folded
/// unless the case counts.
struct Spaced {
    read: String,
    /// Where an offset of `read` is in the text: `(read, text)` pairs
    /// in order, each good up to the next. A pair is noted only where
    /// the two drift apart, after a run or a letter whose fold has
    /// another length, so a text with a few runs has a few pairs.
    drift: Vec<(usize, usize)>,
}

impl Spaced {
    fn of(text: &str, exact: bool) -> Spaced {
        let bytes = text.as_bytes();
        let mut out = Spaced {
            read: String::with_capacity(text.len()),
            drift: vec![(0, 0)],
        };
        // The text up to here is read.
        let mut done = 0;
        for at in separators(text) {
            if at < done {
                continue;
            }
            // The run around this separator: the plain spaces before
            // it, and the spaces of both kinds after it.
            let mut start = at;
            while start > done && bytes[start - 1] == b' ' {
                start -= 1;
            }
            let run: usize = text[at..]
                .chars()
                .take_while(|&c| c == ' ' || space_separator(c))
                .map(char::len_utf8)
                .sum();
            out.push(&text[done..start], done, exact);
            out.note(start);
            out.read.push(' ');
            done = at + run;
        }
        out.push(&text[done..], done, exact);
        out.note(text.len());
        out
    }

    /// Reads a stretch with no run in it, which starts at `at`.
    fn push(&mut self, stretch: &str, at: usize, exact: bool) {
        self.note(at);
        if exact {
            self.read.push_str(stretch);
            return;
        }
        for (i, c) in stretch.char_indices() {
            self.note(at + i);
            self.read.push(fold(c));
        }
    }

    /// Notes that the next character of `read` starts at `at` in the
    /// text, when the last pair no longer says so.
    fn note(&mut self, at: usize) {
        let &(read, text) = self.drift.last().expect("the first pair");
        if text + (self.read.len() - read) != at {
            self.drift.push((self.read.len(), at));
        }
    }

    /// Where an offset of `read` is in the text: the start of the
    /// character there, or the end. The end of a match that ends on a
    /// run is the end of the run.
    fn seat(&self, at: usize) -> usize {
        let (read, text) = self.drift[self.drift.partition_point(|&(r, _)| r <= at) - 1];
        text + (at - read)
    }

    /// Where an offset of the text is in `read`, for an offset outside
    /// a run of spaces: a block's edge.
    fn place(&self, at: usize) -> usize {
        let (read, text) = self.drift[self.drift.partition_point(|&(_, t)| t <= at) - 1];
        read + (at - text)
    }
}

/// The neighboring match index with wraparound in either direction.
pub fn step(current: usize, len: usize, forward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    if forward {
        (current + 1) % len
    } else {
        (current + len - 1) % len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::markdown;

    /// The start from a place in a file that is one code block, found
    /// by halves, is the one the walk of each match finds, at each
    /// place of the file: before the first match, on a match, between
    /// two and past the last. The queries: on each line, twice on some
    /// lines, on one line, on none, and a regular expression.
    #[test]
    fn the_start_from_a_place_by_halves_is_the_start_the_walk_finds() {
        let source: String = (1..=120)
            .map(|n| match n % 5 {
                0 => format!("line {n}, an oryx and an oryx\n"),
                _ => format!("line {n}\n"),
            })
            .collect();
        let doc = crate::doc::load::text_document(&source);
        assert!(sole_code_block(&doc));
        let cfg = crate::layout::ViewConfig::default();
        let (lay, _pass) = crate::layout::layout_begin(&doc, &cfg, 900.0);
        let lists = [
            ("line", matches(&doc, "line")),
            ("oryx", matches(&doc, "oryx")),
            ("line 77", matches(&doc, "line 77")),
            ("zebra", matches(&doc, "zebra")),
            (
                "an? o",
                regex_matches(&doc, "an? o").expect("an expression"),
            ),
        ];
        let counts: Vec<usize> = lists.iter().map(|(_, found)| found.len()).collect();
        assert_eq!(counts, [120, 48, 1, 0, 48]);
        for (query, found) in &lists {
            for offset in 0..=source.len() + 2 {
                assert_eq!(
                    first_from_offset(&lay, &doc, found, offset),
                    walked_from_offset(&lay, &doc, found, offset),
                    "{query:?} from byte {offset}"
                );
            }
        }
        // Past the last match the start goes round to the first.
        let (_, lines) = &lists[0];
        assert_eq!(first_from_offset(&lay, &doc, lines, source.len()), Some(0));
        assert_eq!(first_from_offset(&lay, &doc, lines, 1), Some(1));
        assert_eq!(first_from_offset(&lay, &doc, &[], 0), None);
    }
    use crate::style::fonts::FontStore;
    use crate::style::theme::Theme;
    use crate::ui::selection::ModelPos;
    use tiny_skia::Pixmap;

    /// The field that has the keys paints its caret on the lit half of
    /// the blink only: the dark half, and a field without the keys, leave
    /// the pixels of the text alone, and the lit half differs from them
    /// by the caret's column only.
    #[test]
    fn a_field_paints_its_caret_on_the_lit_half_only() {
        let field = TextField::new("abc".to_string());
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let mut drawn = |focused: bool, caret_lit: bool| {
            let mut pixmap = Pixmap::new(200, 40).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            draw_field(
                &mut painter,
                &theme,
                &field,
                10.0,
                10.0,
                160.0,
                "",
                focused,
                caret_lit,
                0,
                None,
            );
            drop(painter);
            pixmap
        };
        let lit = drawn(true, true);
        let dark = drawn(true, false);
        let unfocused = drawn(false, true);
        let columns: Vec<u32> = (0..200)
            .filter(|&x| (0..40).any(|y| lit.pixel(x, y) != dark.pixel(x, y)))
            .collect();
        assert!(
            !columns.is_empty() && columns.len() <= 3,
            "the caret alone differs: {columns:?}"
        );
        assert!(
            dark.data() == unfocused.data(),
            "a field without the keys paints no caret"
        );
    }

    /// With an input method's composing text, the field the keyboard
    /// feeds draws its box at the caret, over the caret's place, and no
    /// placeholder. A field without the keys draws as it does with no
    /// composing text.
    #[test]
    fn a_field_draws_the_composing_text_in_place_of_its_caret_and_its_placeholder() {
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let shown = Shown {
            text: "ni",
            cursor: None,
        };
        let mut drawn = |text: &str, focused: bool, lit: bool, composing: Option<Shown>| {
            let field = TextField::new(text.to_string());
            let mut pixmap = Pixmap::new(200, 40).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            draw_field(
                &mut painter,
                &theme,
                &field,
                10.0,
                10.0,
                160.0,
                "a long placeholder",
                focused,
                lit,
                0,
                composing,
            );
            drop(painter);
            pixmap
        };
        let painted = |pixmap: &Pixmap, columns: std::ops::Range<u32>| {
            columns
                .flat_map(|x| (0..40).map(move |y| (x, y)))
                .any(|(x, y)| pixmap.pixel(x, y).is_some_and(|p| p.alpha() > 0))
        };
        let empty = drawn("", true, true, Some(shown));
        assert!(
            empty.data() == drawn("", true, false, Some(shown)).data(),
            "the box covers the caret: the lit half paints what the dark half does"
        );
        assert!(painted(&empty, 9..30), "the box at the caret");
        assert!(!painted(&empty, 60..200), "no placeholder beside the box");
        assert!(
            painted(&drawn("", true, false, None), 60..200),
            "the placeholder is there with no composing text"
        );
        assert!(
            drawn("abc", false, true, Some(shown)).data() == drawn("abc", false, true, None).data(),
            "a field without the keys draws no box"
        );
        // The caret is after "abc": the box starts there and goes on.
        let after = drawn("abc", true, false, Some(shown));
        let plain = drawn("abc", true, false, None);
        let differ: Vec<u32> = (0..200)
            .filter(|&x| (0..40).any(|y| after.pixel(x, y) != plain.pixel(x, y)))
            .collect();
        let (first, last) = (differ[0], differ[differ.len() - 1]);
        assert!(
            first >= 30 && last <= 70,
            "the box after the text: {first} to {last}"
        );
    }

    /// The bar opens again with its last query selected. The box of
    /// a composing text then has the bar's own background, not the
    /// selection's: the two do not read as one highlight.
    #[test]
    fn the_composing_box_of_a_field_does_not_have_the_selections_color() {
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let mut field = TextField::new("abc".to_string());
        field.select_all();
        let mut pixmap = Pixmap::new(200, 40).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let shown = Shown {
            text: "ni",
            cursor: None,
        };
        let view = draw_field(
            &mut painter,
            &theme,
            &field,
            10.0,
            10.0,
            160.0,
            "",
            true,
            false,
            0,
            Some(shown),
        );
        drop(painter);
        let color = |x: u32, y: u32| {
            let p = pixmap.pixel(x, y).unwrap();
            (p.red(), p.green(), p.blue())
        };
        let rgb = |c: Rgba| (c.r, c.g, c.b);
        assert_ne!(rgb(theme.ui.overlay_bg), rgb(theme.ui.selection_bg));
        // Left of the first letter, in the middle of the row: the
        // selection. Above the composing text, right of the caret:
        // the box.
        assert_eq!(color(9, 20), rgb(theme.ui.selection_bg), "the selection");
        let caret = view.caret[0] as u32;
        assert_eq!(color(caret + 4, 10), rgb(theme.ui.overlay_bg), "the box");
        // The box has the bar's color, so a line around it shows where
        // it is: its top row is not the bar's color.
        assert_ne!(color(caret + 4, 9), rgb(theme.ui.overlay_bg), "its edge");
    }

    /// A selection across a change of direction has a box per piece of
    /// the line. In `abc אבגדה def` with `c א` selected, the letters
    /// from ב to ה are drawn between the two pieces and are not
    /// selected.
    #[test]
    fn a_selection_across_two_directions_leaves_out_the_text_between_its_pieces() {
        use winit::keyboard::{Key, NamedKey};
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let mut field = TextField::new("abc אבגדה def".to_string());
        field.set_caret(2);
        for _ in 0..3 {
            field.key(&Key::Named(NamedKey::ArrowRight), false, true);
        }
        assert_eq!(field.selected_text(), "c א");
        let mut pixmap = Pixmap::new(200, 40).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let view = draw_field(
            &mut painter,
            &theme,
            &field,
            10.0,
            10.0,
            180.0,
            "",
            true,
            false,
            0,
            None,
        );
        drop(painter);
        // The third row of the box, above the ink of the letters.
        let selected = |x: f32| {
            let p = pixmap.pixel((10.0 + x) as u32, 11).unwrap();
            let fill = theme.ui.selection_bg;
            (p.red(), p.green(), p.blue()) == (fill.r, fill.g, fill.b)
        };
        // The boundaries inside the word fall from its right: the one
        // before ב is the left edge of א, and the one before the space
        // after the word is the word's right edge.
        let at = &view.offsets;
        assert!(selected((at[2] + at[3]) / 2.0), "the middle of c");
        assert!(selected((at[5] + at[9]) / 2.0), "the middle of א");
        assert!(!selected(at[7]), "between ג and ד");
        assert!(!selected((at[10] + at[11]) / 2.0), "the middle of d");
    }

    /// The caret before a right-to-left word in a left-to-right line is
    /// at the word's left, after the space. A click there puts the
    /// caret before the word, and a click at the word's right puts it
    /// after the word.
    #[test]
    fn a_click_beside_a_right_to_left_word_puts_the_caret_on_that_side() {
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let text = "abc אבג def";
        let mut field = TextField::new(text.to_string());
        let mut pixmap = Pixmap::new(200, 40).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let word = painter
            .places(text, CODE_FAMILY, QUERY_SIZE, 400)
            .boxes(4..7)[0];
        let mut draw = |field: &TextField| {
            draw_field(
                &mut painter,
                &theme,
                field,
                10.0,
                10.0,
                180.0,
                "",
                true,
                true,
                0,
                None,
            )
        };
        let now = std::time::Instant::now();
        let view = draw(&field);
        field.click(word.0, &view.offsets, now);
        assert_eq!(field.caret(), 4, "before א, the word's first letter");
        let view = draw(&field);
        assert!(
            (view.caret[0] - (10.0 + word.0 + 1.0)).abs() < 0.01,
            "drawn at the word's left: {} against {}",
            view.caret[0],
            10.0 + word.0 + 1.0
        );
        let later = now + std::time::Duration::from_secs(5);
        field.click(word.1, &view.offsets, later);
        assert_eq!(field.caret(), 10, "after ג, the word's last letter");
        let view = draw(&field);
        assert!(
            (view.caret[0] - (10.0 + word.1 + 1.0)).abs() < 0.01,
            "drawn at the word's right: {} against {}",
            view.caret[0],
            10.0 + word.1 + 1.0
        );
    }

    /// Two boxes of a selection with a thin letter between them: each
    /// takes half the gap. No pixel is painted twice, which a selection
    /// color that is not opaque would show.
    #[test]
    fn two_boxes_of_a_selection_nearer_than_their_pads_do_not_overlap() {
        use winit::keyboard::{Key, NamedKey};
        let mut fonts = FontStore::new();
        let mut theme = Theme::default_dark();
        theme.ui.selection_bg.a = 128;
        // The geresh of `א׳` is 2.6 px wide in the code font.
        let text = "abc א׳ def";
        let mut field = TextField::new(text.to_string());
        field.set_caret(2);
        for _ in 0..3 {
            field.key(&Key::Named(NamedKey::ArrowRight), false, true);
        }
        assert_eq!(field.selected_text(), "c א");
        let mut pixmap = Pixmap::new(200, 40).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let boxes = painter
            .places(text, CODE_FAMILY, QUERY_SIZE, 400)
            .boxes(2..5);
        assert!(
            boxes.len() == 2 && boxes[1].0 - boxes[0].1 < 2.0 * SELECTION_PAD,
            "the premise: a letter thinner than two pads between the boxes: {boxes:?}"
        );
        draw_field(
            &mut painter,
            &theme,
            &field,
            10.0,
            10.0,
            180.0,
            "",
            true,
            false,
            0,
            None,
        );
        drop(painter);
        // The third row of the boxes, above the ink of the letters. One
        // layer of the color has the color's opacity.
        let alpha = |x: f32| pixmap.pixel((10.0 + x) as u32, 11).unwrap().alpha();
        let most = (0..200).map(|x| alpha(x as f32 - 10.0)).max().unwrap();
        assert!(most <= 129, "a pixel painted twice: an opacity of {most}");
        assert!(
            alpha((boxes[0].0 + boxes[0].1) / 2.0) >= 127,
            "the premise: the row holds the selection's color"
        );
    }

    /// A query longer than the pill, the caret at its start: the drawn
    /// window stops short of the text's end, and the boundaries beyond
    /// it keep growing, so a click right of the pill reaches them.
    #[test]
    fn the_offsets_beyond_the_drawn_window_keep_growing() {
        let query: String = "abcdefghij".repeat(6);
        let mut field = TextField::new(query);
        field.set_caret(0);
        let mut pixmap = Pixmap::new(400, 60).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let theme = Theme::default_dark();
        let view = draw_field(
            &mut painter,
            &theme,
            &field,
            0.0,
            0.0,
            120.0,
            "",
            true,
            true,
            0,
            None,
        );
        assert_eq!(view.offsets.len(), 61);
        assert!(
            view.offsets.windows(2).all(|w| w[0] < w[1]),
            "every boundary stands right of the one before: {:?}",
            view.offsets
        );
    }

    /// A long right-to-left query, the caret at its start: the drawn
    /// text runs from the right, and the characters after the window
    /// stand left of it, so a click on a drawn letter reaches that
    /// letter and not a hidden one.
    #[test]
    fn a_click_on_a_drawn_letter_of_a_right_to_left_query_reaches_it() {
        let query = "الباب الثاني في العمران البدوي و الأمم الوحشية و القبائل";
        let mut field = TextField::new(query.to_string());
        field.set_caret(0);
        let mut pixmap = Pixmap::new(400, 60).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let theme = Theme::default_dark();
        let view = draw_field(
            &mut painter,
            &theme,
            &field,
            0.0,
            0.0,
            120.0,
            "",
            true,
            true,
            0,
            None,
        );
        let (window, cut) = window_fit(&mut painter, query, 0, 120.0, 0);
        assert!(!cut && window.start == 0 && window.end < query.len());
        let boundaries: Vec<usize> = field.boundaries().collect();
        for (index, at) in boundaries.iter().enumerate() {
            if *at > window.end {
                break;
            }
            let x = view.offsets[index];
            assert_eq!(
                field.caret_at(x, &view.offsets),
                *at,
                "the click at x {x} of byte {at} lands on it"
            );
        }
        let drawn_min = (0..=boundaries.partition_point(|b| *b <= window.end) - 1)
            .map(|i| view.offsets[i])
            .fold(f32::MAX, f32::min);
        for (index, at) in boundaries.iter().enumerate() {
            if *at > window.end {
                assert!(
                    view.offsets[index] < drawn_min,
                    "byte {at} stands left of the drawn text"
                );
            }
        }
    }

    /// A 5,000-character query costs a few shapings a frame, not one
    /// per character: the bound is wide (a debug build), and the cost
    /// of the old way was far over it.
    #[test]
    fn a_long_query_draws_in_a_few_shapings() {
        let query: String = "lorem ipsum dolor sit amet ".repeat(185);
        let mut field = TextField::new(query);
        field.set_caret(0);
        let mut pixmap = Pixmap::new(400, 60).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let theme = Theme::default_dark();
        painter.measure("warm", CODE_FAMILY, QUERY_SIZE, 400);
        let started = std::time::Instant::now();
        let view = draw_field(
            &mut painter,
            &theme,
            &field,
            0.0,
            0.0,
            300.0,
            "",
            true,
            true,
            0,
            None,
        );
        let took = started.elapsed();
        assert!(view.offsets.windows(2).all(|w| w[0] < w[1]));
        assert!(took.as_secs_f32() < 2.0, "one frame took {took:?}");
    }

    /// The drawn window keeps its place while the caret moves inside
    /// it, as a one-line field does: a click on a drawn letter does not
    /// shift the text, and a letter typed in the middle stays in view.
    /// When the caret leaves the window, the window slides by the least.
    #[test]
    fn the_window_keeps_its_place_and_slides_by_the_least() {
        let query: String = "abcdefghij".repeat(6);
        let mut field = TextField::new(query);
        let mut pixmap = Pixmap::new(400, 60).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let theme = Theme::default_dark();
        let mut draw = |field: &TextField, previous: usize| {
            draw_field(
                &mut painter,
                &theme,
                field,
                0.0,
                0.0,
                120.0,
                "",
                true,
                true,
                previous,
                None,
            )
            .window
        };
        let tail = draw(&field, 0);
        assert!(
            tail.start > 0 && tail.end == 60,
            "the caret at the end: the tail, {tail:?}"
        );
        field.set_caret(tail.start + 5);
        let same = draw(&field, tail.start);
        assert_eq!(same, tail, "a click on a drawn letter keeps the window");
        field.insert("q");
        let typed = draw(&field, same.start);
        assert_eq!(
            typed.start, tail.start,
            "a letter typed inside keeps the window's start"
        );
        assert!(
            typed.start <= field.caret() && field.caret() <= typed.end,
            "the typed letter stays in view: {typed:?}, the caret at {}",
            field.caret()
        );
        field.set_caret(tail.start - 1);
        let left = draw(&field, typed.start);
        assert_eq!(
            left.start,
            tail.start - 1,
            "the caret left of the window: it slides to the caret"
        );
        let beyond = left.end + 1;
        field.set_caret(beyond);
        let right = draw(&field, left.start);
        assert!(
            right.start > left.start && right.start < beyond && right.end >= beyond,
            "the caret right of the window: it slides by the least, {left:?} then {right:?} for {beyond}"
        );
    }

    /// BackSpace at the end of a long query: the window slides left so
    /// the field stays full, as a one-line field does, instead of
    /// keeping its start and leaving the right of the field empty.
    #[test]
    fn backspace_at_the_end_of_a_long_query_keeps_the_field_full() {
        use winit::keyboard::{Key, NamedKey};
        let query: String = "abcdefghij".repeat(6);
        let mut field = TextField::new(query);
        let mut pixmap = Pixmap::new(400, 60).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let theme = Theme::default_dark();
        let mut draw = |field: &TextField, previous: usize| {
            draw_field(
                &mut painter,
                &theme,
                field,
                0.0,
                0.0,
                120.0,
                "",
                true,
                true,
                previous,
                None,
            )
            .window
        };
        let tail = draw(&field, 0);
        assert!(tail.start > 0 && tail.end == 60, "the tail first: {tail:?}");
        field.key(&Key::Named(NamedKey::Backspace), false, false);
        let after = draw(&field, tail.start);
        let full = draw(&field, 0);
        assert_eq!(
            full.end, 59,
            "a fresh draw shows the tail of the shorter text"
        );
        assert_eq!(
            after, full,
            "after BackSpace the kept window is the tail of the shorter text"
        );
    }

    /// The field's font draws some longer slices narrower (the probe of
    /// 19/10/2026 on this title: the first four characters are 17 wide,
    /// the first three 24), and the binary searches of the window
    /// assume a slice grows with each character. Whatever they answer,
    /// the window holds the caret: for every caret of the title, at
    /// five widths of the field (a sweep of every width in steps of
    /// five found the caret outside at 23 of them before the fix),
    /// with the window kept from the frame before and from a fresh
    /// draw. Shaping Arabic is slow in a debug build, hence the few
    /// widths.
    #[test]
    fn the_window_contains_the_caret_where_a_longer_slice_is_narrower() {
        let query = "الباب الثاني في العمران البدوي و الأمم الوحشية و القبائل";
        let mut pixmap = Pixmap::new(400, 60).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let ends: Vec<usize> = query
            .char_indices()
            .map(|(at, c)| at + c.len_utf8())
            .collect();
        let widths: Vec<f32> = ends
            .iter()
            .map(|&end| painter.measure(&query[..end], CODE_FAMILY, QUERY_SIZE, 400))
            .collect();
        assert!(
            widths.windows(2).any(|w| w[1] < w[0]),
            "the premise: a longer slice draws narrower somewhere: {widths:?}"
        );
        let carets: Vec<usize> = std::iter::once(0).chain(ends.iter().copied()).collect();
        let mut outside = Vec::new();
        for avail in (80..=240).step_by(40) {
            let mut previous = 0;
            for &caret in &carets {
                let (kept, _) = window_fit(&mut painter, query, caret, avail as f32, previous);
                if !(kept.start <= caret && caret <= kept.end) {
                    outside.push((avail, caret, "kept", kept.clone()));
                }
                previous = kept.start;
                let (fresh, _) = window_fit(&mut painter, query, caret, avail as f32, 0);
                if !(fresh.start <= caret && caret <= fresh.end) {
                    outside.push((avail, caret, "fresh", fresh));
                }
            }
        }
        assert!(
            outside.is_empty(),
            "the caret outside the window: {outside:?}"
        );
    }

    /// Arabic-Indic digits belong to the Arabic block, but the shaper
    /// reads them as numbers, not as a strong script, and draws a query
    /// of them left to right. The hidden boundaries follow the drawn
    /// line: they stand beyond its right end, not inside it.
    #[test]
    fn a_query_of_arabic_digits_places_its_hidden_boundaries_beyond_the_drawn_text() {
        let query: String = "٠١٢٣٤٥٦٧٨٩".repeat(6);
        let mut field = TextField::new(query.clone());
        field.set_caret(0);
        let mut pixmap = Pixmap::new(400, 60).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let theme = Theme::default_dark();
        let view = draw_field(
            &mut painter,
            &theme,
            &field,
            0.0,
            0.0,
            120.0,
            "",
            true,
            true,
            0,
            None,
        );
        let (window, cut) = window_fit(&mut painter, &query, 0, 120.0, 0);
        assert!(!cut && window.start == 0 && window.end < query.len());
        let boundaries: Vec<usize> = field.boundaries().collect();
        let drawn = boundaries.partition_point(|b| *b <= window.end);
        assert!(
            view.offsets[..drawn].windows(2).all(|w| w[0] < w[1]),
            "the premise: the digits are drawn left to right: {:?}",
            &view.offsets[..drawn]
        );
        let drawn_max = view.offsets[..drawn]
            .iter()
            .fold(f32::MIN, |m, x| m.max(*x));
        for (index, at) in boundaries.iter().enumerate().skip(drawn) {
            assert!(
                view.offsets[index] > drawn_max,
                "byte {at} stands right of the drawn text: {} against {drawn_max}",
                view.offsets[index]
            );
        }
    }

    /// A hidden side that mixes directions is not drawn, so its own
    /// order on a line means nothing to the click: its boundaries go
    /// outward from the window's edge one character at a time, each
    /// farther than the one before, on the side after the window and
    /// on the side before it.
    #[test]
    fn the_hidden_boundaries_of_a_mixed_side_grow_with_each_character() {
        let mut pixmap = Pixmap::new(400, 60).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let theme = Theme::default_dark();
        // The side after the window: the caret at the start.
        let query = format!("{}abc مقدمة def ghi", "abcdefghij".repeat(3));
        let mut field = TextField::new(query.clone());
        field.set_caret(0);
        let view = draw_field(
            &mut painter,
            &theme,
            &field,
            0.0,
            0.0,
            120.0,
            "",
            true,
            true,
            0,
            None,
        );
        let (window, _) = window_fit(&mut painter, &query, 0, 120.0, 0);
        assert!(
            window.end < 30,
            "the window stops in the Latin head: {window:?}"
        );
        let boundaries: Vec<usize> = field.boundaries().collect();
        let drawn = boundaries.partition_point(|b| *b <= window.end);
        let after = &view.offsets[drawn - 1..];
        assert!(
            after.windows(2).all(|w| w[0] < w[1]),
            "each boundary after the window stands right of the one before: {after:?}"
        );
        // The side before the window: the caret at the end.
        let query = format!("abc مقدمة def {}", "abcdefghij".repeat(4));
        let field = TextField::new(query.clone());
        let view = draw_field(
            &mut painter,
            &theme,
            &field,
            0.0,
            0.0,
            120.0,
            "",
            true,
            true,
            0,
            None,
        );
        let (window, _) = window_fit(&mut painter, &query, query.len(), 120.0, 0);
        assert!(
            window.start > 20,
            "the window is the Latin tail: {window:?}"
        );
        let boundaries: Vec<usize> = field.boundaries().collect();
        let first_drawn = boundaries.partition_point(|b| *b < window.start);
        let before = &view.offsets[..=first_drawn];
        assert!(
            before.windows(2).all(|w| w[0] < w[1]),
            "each boundary before the window stands left of the one after it: {before:?}"
        );
    }

    #[test]
    fn matches_reach_inside_closed_details() {
        let doc = markdown::parse(
            "<details>\n<summary>S</summary>\n\nthe needle hides here\n\n</details>",
        );
        assert!(!doc.block_visible(1), "the paragraph is folded away");
        assert_eq!(matches(&doc, "needle").len(), 1);
    }

    #[test]
    fn word_matches_are_whole_words_in_exact_case() {
        let doc = markdown::parse("cat catalog Cat cat_ (cat) concat cat.\n\n- a cat\n\n`cat`");
        let found = word_matches(&doc, "cat");
        let bytes: Vec<(usize, usize)> = found
            .iter()
            .map(|m| (m.start.block, m.start.byte))
            .collect();
        assert_eq!(found.len(), 5, "{bytes:?}");
        assert_eq!(bytes[..3], [(0, 0), (0, 22), (0, 34)]);
        assert!(word_matches(&doc, "").is_empty());
    }

    #[test]
    fn word_matches_read_letters_of_any_script_as_word_characters() {
        let doc = markdown::parse("été répété été, l'été");
        assert_eq!(word_matches(&doc, "été").len(), 3);
    }

    #[test]
    fn lowercase_query_matches_any_case() {
        assert!(!smart_case_sensitive("panel"));
        assert!(!smart_case_sensitive("3/17"));
        let doc = markdown::parse("Panel PANEL panel");
        assert_eq!(matches(&doc, "panel").len(), 3);
    }

    #[test]
    fn capital_query_matches_exactly() {
        assert!(smart_case_sensitive("Panel"));
        let doc = markdown::parse("Panel PANEL panel");
        let found = matches(&doc, "Panel");
        assert_eq!(
            found,
            vec![Selection {
                start: ModelPos {
                    block: 0,
                    span: 0,
                    byte: 0
                },
                end: ModelPos {
                    block: 0,
                    span: 0,
                    byte: 5
                },
            }]
        );
    }

    #[test]
    fn match_crosses_a_style_boundary() {
        let doc = markdown::parse("**pan**el rest");
        let found = matches(&doc, "panel");
        assert_eq!(
            found,
            vec![Selection {
                start: ModelPos {
                    block: 0,
                    span: 0,
                    byte: 0
                },
                end: ModelPos {
                    block: 0,
                    span: 1,
                    byte: 2
                },
            }]
        );
    }

    #[test]
    fn no_match_across_blocks() {
        let doc = markdown::parse("one\n\ntwo");
        assert!(matches(&doc, "onetwo").is_empty());
        assert!(matches(&doc, "netw").is_empty());
    }

    #[test]
    fn no_match_across_table_cells() {
        let doc = markdown::parse("| ab | cd |\n|---|---|\n| ef | gh |");
        assert!(matches(&doc, "bc").is_empty());
        assert!(matches(&doc, "fg").is_empty());
        assert_eq!(matches(&doc, "ef").len(), 1);
    }

    #[test]
    fn no_match_across_a_hard_break() {
        let doc = markdown::parse("one two\\\nthree");
        assert!(matches(&doc, "two three").is_empty());
        assert_eq!(matches(&doc, "three").len(), 1);
    }

    #[test]
    fn markers_stay_out_of_the_text() {
        let doc = markdown::parse("- item one");
        let found = matches(&doc, "item");
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].start,
            ModelPos {
                block: 0,
                span: 0,
                byte: 0
            },
            "the bullet is not part of the text"
        );
    }

    #[test]
    fn matches_span_code_lines_but_not_line_breaks() {
        let doc = markdown::parse("```rust\nlet alpha = 1;\nlet beta = 2;\n```");
        assert_eq!(matches(&doc, "alpha").len(), 1);
        assert!(matches(&doc, "1;let").is_empty(), "lines never join");
    }

    #[test]
    fn successive_matches_do_not_overlap() {
        let doc = markdown::parse("aaaa");
        assert_eq!(matches(&doc, "aa").len(), 2);
    }

    #[test]
    fn empty_query_finds_nothing() {
        let doc = markdown::parse("anything");
        assert!(matches(&doc, "").is_empty());
    }

    #[test]
    fn step_wraps_both_ways() {
        assert_eq!(step(0, 3, true), 1);
        assert_eq!(step(2, 3, true), 0);
        assert_eq!(step(0, 3, false), 2);
        assert_eq!(step(0, 1, true), 0);
    }

    #[test]
    fn regex_finds_a_pattern() {
        let doc = markdown::parse("alpha beta");
        let found = regex_matches(&doc, r"b\w+").expect("valid pattern");
        assert_eq!(
            found,
            vec![Selection {
                start: ModelPos {
                    block: 0,
                    span: 0,
                    byte: 6
                },
                end: ModelPos {
                    block: 0,
                    span: 0,
                    byte: 10
                },
            }]
        );
    }

    /// A regex runs on each block on its own: a pattern that would run
    /// through the whole page matches each paragraph whole, and the
    /// replacements pair with the same selections.
    #[test]
    fn a_regex_matches_each_block_on_its_own() {
        let doc = markdown::parse("alpha one.\n\nbeta two.\n\ngamma three.\n");
        let found = regex_matches(&doc, r"[\s\S]+").expect("valid pattern");
        let spans: Vec<(usize, usize, usize)> = found
            .iter()
            .map(|s| (s.start.block, s.start.byte, s.end.byte))
            .collect();
        assert_eq!(spans, vec![(0, 0, 10), (1, 0, 9), (2, 0, 12)]);
        let paired: Vec<Selection> = regex_replacements(&doc, r"[\s\S]+", "x")
            .expect("valid pattern")
            .into_iter()
            .map(|(selection, _)| selection)
            .collect();
        assert_eq!(paired, found);
    }

    /// The walk is one pass over the page: a pattern that would run
    /// through every paragraph costs one match per paragraph, not a scan
    /// to the end of the page from each of its characters.
    #[test]
    fn a_regex_over_many_blocks_costs_one_pass() {
        const PARAGRAPHS: usize = 500;
        let page: String = (0..PARAGRAPHS)
            .map(|n| format!("Paragraph number {n} of a long page of text.\n\n"))
            .collect();
        let doc = markdown::parse(page.as_str());
        let started = std::time::Instant::now();
        let found = regex_matches(&doc, r"[\s\S]+").expect("valid pattern");
        let took = started.elapsed();
        assert!(
            found.len() == PARAGRAPHS && took < std::time::Duration::from_secs(1),
            "{} matches in {took:?}",
            found.len()
        );
    }

    #[test]
    fn regex_smart_case_reads_literals_only() {
        let doc = markdown::parse("Panel PANEL panel");
        assert_eq!(regex_matches(&doc, "panel").expect("valid").len(), 3);
        assert_eq!(regex_matches(&doc, "Panel").expect("valid").len(), 1);
        let doc = markdown::parse("A B");
        assert_eq!(regex_matches(&doc, r"a\Wb").expect("valid").len(), 1);
    }

    #[test]
    fn regex_zero_width_terminates_and_finds_nothing() {
        let doc = markdown::parse("abc");
        assert!(regex_matches(&doc, "x*").expect("valid").is_empty());
        assert!(regex_matches(&doc, r"\b").expect("valid").is_empty());
    }

    #[test]
    fn regex_never_crosses_blocks() {
        let doc = markdown::parse("one\n\ntwo");
        assert!(regex_matches(&doc, "one.two").expect("valid").is_empty());
    }

    #[test]
    fn regex_crosses_a_joiner_only_when_named() {
        let doc = markdown::parse("```rust\nlet alpha = 1;\nlet beta = 2;\n```");
        assert_eq!(regex_matches(&doc, "1;\nlet").expect("valid").len(), 1);
        assert!(regex_matches(&doc, "1;.let").expect("valid").is_empty());
    }

    #[test]
    fn regex_anchors_match_line_starts() {
        let doc = markdown::parse("```rust\nlet alpha = 1;\nlet beta = 2;\n```");
        assert_eq!(regex_matches(&doc, "^let").expect("valid").len(), 2);
    }

    #[test]
    fn regex_replacements_expand_captures() {
        let doc = markdown::parse("ab cd");
        let pairs = regex_replacements(&doc, r"(\w)(\w)", "$2$1").expect("valid");
        let texts: Vec<&str> = pairs.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, ["ba", "dc"]);
        let sels: Vec<Selection> = pairs.iter().map(|(sel, _)| *sel).collect();
        assert_eq!(
            sels,
            regex_matches(&doc, r"(\w)(\w)").expect("valid"),
            "the pairs mirror the match list index for index"
        );
    }

    #[test]
    fn regex_replacement_dollar_forms() {
        let doc = markdown::parse("cat");
        let pairs = regex_replacements(&doc, "c(a)t", "[$0|$1|$$]").expect("valid");
        assert_eq!(pairs[0].1, "[cat|a|$]");
    }

    #[test]
    fn regex_anchors_match_block_edges() {
        let doc = markdown::parse("off\n\nbeta f\n\ngamma");
        let found = regex_matches(&doc, "^.*f.*$").expect("valid");
        assert_eq!(found.len(), 2, "every block holding an f is a line");
        assert_eq!(found[0].start.block, 0);
        assert_eq!(found[1].start.block, 1);
    }

    #[test]
    fn a_discarded_greedy_match_hides_nothing_behind_it() {
        // The greedy candidate from block one spans the separator and is
        // discarded; the scan must resume inside it, not after it.
        let doc = markdown::parse("bar\n\nfoo");
        assert_eq!(regex_matches(&doc, "[^q]*foo").expect("valid").len(), 1);
        assert_eq!(regex_matches(&doc, "(?s).*foo").expect("valid").len(), 1);
        let pairs = regex_replacements(&doc, "[^q]*foo", "$0").expect("valid");
        assert_eq!(
            pairs.len(),
            1,
            "the pairs walk with the same recovery as the matches"
        );
    }

    #[test]
    fn find_exact_refuses_an_empty_needle() {
        assert!(find_exact("abc", "").is_empty());
    }

    /// On a page or in a book a typed space finds each space the text
    /// holds, a no-break space or a thin one too, and a pasted no-break
    /// space finds a plain one. A match covers the text as the page has
    /// it. The case rule is the same.
    #[test]
    fn a_typed_space_finds_a_no_break_space_on_a_page() {
        let doc = markdown::parse(
            "Mr.&nbsp;Holmes met Mr. Holmes and MR.\u{202f}HOLMES.\n\nA thin\u{2009}space, \
             an ideographic\u{3000}space.",
        );
        let ends = |query: &str| -> Vec<(usize, usize, usize)> {
            matches(&doc, query)
                .iter()
                .map(|s| (s.start.block, s.start.byte, s.end.byte))
                .collect()
        };
        assert_eq!(ends("Mr. Holmes"), [(0, 0, 11), (0, 16, 26)]);
        assert_eq!(ends("Mr.\u{a0}Holmes"), [(0, 0, 11), (0, 16, 26)]);
        assert_eq!(ends("mr. holmes"), [(0, 0, 11), (0, 16, 26), (0, 31, 43)]);
        assert_eq!(ends("thin space"), [(1, 2, 14)]);
        assert_eq!(ends("ideographic SPACE"), []);
        assert_eq!(ends("ideographic space"), [(1, 19, 38)]);
        assert_eq!(ends("Holmes  met"), [], "two spaces are not one");
    }

    /// A run of spaces that holds a no-break space is one gap: a typed
    /// space finds it whole. A run of plain spaces is as many spaces as
    /// before.
    #[test]
    fn a_run_of_spaces_with_a_no_break_space_is_one_space() {
        let doc = markdown::parse(
            "1.1 &nbsp;Why does it end.&nbsp; Next a&nbsp;&nbsp;b and x  y.\n\n&nbsp;Lead and tail&nbsp;",
        );
        let ends = |query: &str| -> Vec<(usize, usize, usize)> {
            matches(&doc, query)
                .iter()
                .map(|s| (s.start.block, s.start.byte, s.end.byte))
                .collect()
        };
        assert_eq!(ends("1.1 Why"), [(0, 0, 9)]);
        assert_eq!(ends("Why"), [(0, 6, 9)], "a match starts after the run");
        assert_eq!(ends("1.1"), [(0, 0, 3)], "and ends before it");
        assert_eq!(ends("1.1 "), [(0, 0, 6)], "or covers it whole");
        assert_eq!(
            ends("1.1 \u{a0}Why"),
            [(0, 0, 9)],
            "pasted as the page has it"
        );
        assert_eq!(ends("end. Next"), [(0, 18, 29)]);
        assert_eq!(ends("a b"), [(0, 30, 36)]);
        assert_eq!(ends("x y"), []);
        assert_eq!(ends("x  y"), [(0, 41, 45)]);
        assert_eq!(ends("Lead"), [(1, 2, 6)]);
        assert_eq!(ends(" Lead"), [(1, 0, 6)]);
        assert_eq!(ends("tail "), [(1, 11, 17)]);
    }

    /// The search of a book finds what it found when the book reader
    /// made each of its spaces a plain one: each pair of words next to
    /// each other is found as often in the chapter as in the same
    /// chapter written with plain spaces.
    #[test]
    fn a_book_with_no_break_spaces_is_searched_as_with_plain_ones() {
        let chapter = "<html><body><h2>1.1 &nbsp;Why Does It</h2>\
            <p>Then Mr.&#160;Holmes said: «&nbsp;Quoi&nbsp;? » to Mr.&#160;Holmes.&nbsp; Then \
            he left\u{2009}/\u{2009}at once&nbsp;&nbsp;and Mr. Holmes followed.</p>\
            <p>&nbsp;</p><p>\u{3000}Then Mr.\u{202f}Holmes came&nbsp;</p>\
            <table><tr><td>&nbsp;</td><td>Mr.&nbsp;Holmes said</td></tr></table>\
            </body></html>";
        let book = |xhtml: &str| {
            let mut walker = crate::doc::html::Walker::new();
            walker.walk_chapter(xhtml);
            let (blocks, source, details) = walker.finish();
            Document {
                blocks,
                source: source.into(),
                details,
                ..Document::default()
            }
        };
        let kept = book(chapter);
        let mut plain = chapter.replace("&nbsp;", " ").replace("&#160;", " ");
        plain.retain(|c| c != '\u{feff}');
        let plain: String = plain
            .chars()
            .map(|c| if space_separator(c) { ' ' } else { c })
            .collect();
        let plain = book(&plain);
        let words: Vec<&str> = "Then Mr. Holmes said: « Quoi ? » to Mr. Holmes. Then he left \
            / at once and Mr. Holmes followed. Then Mr. Holmes came Mr. Holmes said 1.1 Why Does It"
            .split(' ')
            .collect();
        let mut checked = 0;
        for pair in words.windows(2) {
            for query in [pair.join(" "), pair.join(" ").to_lowercase()] {
                let (a, b) = (matches(&kept, &query).len(), matches(&plain, &query).len());
                assert_eq!(a, b, "{query:?}");
                let pattern = fancy_regex::escape(&query);
                let regex = |doc: &Document| regex_matches(doc, &pattern).expect("valid").len();
                assert_eq!(regex(&kept), regex(&plain), "the regex {pattern:?}");
                checked += b;
            }
        }
        assert!(checked > 60, "{checked} matches compared");
    }

    /// A code file, a text file and the source view of the editor keep
    /// the exact search: a typed space finds a plain space alone, by the
    /// line path and by the flattened text a query with a line break
    /// takes.
    #[test]
    fn a_typed_space_in_a_code_file_finds_plain_spaces_alone() {
        let doc = code_doc("a b\na\u{a0}b\nA\u{3000}B\n");
        assert_eq!(matches(&doc, "a b").len(), 1);
        assert_eq!(matches(&doc, "A B").len(), 0);
        assert_eq!(matches(&doc, "a\u{a0}b").len(), 1);
        assert_eq!(matches(&doc, "a\u{3000}b").len(), 1);
        assert_eq!(matches(&doc, "b\na b").len(), 0);
        assert_eq!(matches(&doc, "b\na\u{a0}b").len(), 1);
        assert_eq!(matches(&doc, "B\nA B").len(), 0);
    }

    #[test]
    fn regex_invalid_pattern_reports_as_invalid() {
        let doc = markdown::parse("anything");
        assert!(regex_matches(&doc, "foo(").is_none());
    }

    #[test]
    fn regex_backtrack_limit_reports_as_invalid() {
        let doc = markdown::parse("x".repeat(40));
        assert!(regex_matches(&doc, r"(?:(x+)\1)+y").is_none());
    }

    #[test]
    fn a_panic_of_the_engine_reads_as_an_invalid_pattern() {
        let quiet = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let answer: Option<u8> = guarded(|| panic!("the engine gave up"));
        std::panic::set_hook(quiet);
        assert_eq!(answer, None);
        assert_eq!(guarded(|| Some(7)), Some(7));
        assert_eq!(guarded(|| None::<u8>), None);
    }

    /// What the engine answers since fancy-regex 0.21, where 0.16
    /// answered otherwise (Task 468).
    #[test]
    fn patterns_the_engine_of_before_failed_on() {
        let found = |text: &str, pattern: &str| {
            let doc = markdown::parse(text);
            regex_matches(&doc, pattern).map(|found| {
                found
                    .iter()
                    .map(|s| text[s.start.byte..s.end.byte].to_string())
                    .collect::<Vec<_>>()
            })
        };
        // A group that refers to itself: 0.16 panicked.
        assert_eq!(
            found("abab aab", r"(?:(\1|a)b){2}"),
            Some(vec!["abab".to_string()])
        );
        // A lookbehind of any length: 0.16 refused the pattern.
        assert_eq!(
            found("aab ab b", r"(?<=a+)b"),
            Some(vec!["b".to_string(), "b".to_string()])
        );
        // A flag set inside a group ends with the group: 0.16 let it
        // reach the end of the pattern, and found XaBC too.
        assert_eq!(
            found("XaBC XaBc Xabc", r"X(a(?i)b)c"),
            Some(vec!["XaBc".to_string(), "Xabc".to_string()])
        );
    }

    /// A word edge no longer costs the engine its backtracking: a link
    /// pattern reads a long text with no link down to its last line,
    /// where 0.16 gave up and the bar called the pattern invalid.
    #[test]
    fn a_word_edge_pattern_is_found_in_a_long_text() {
        let mut text = "one two three four five six seven eight\n".repeat(60_000);
        text.push_str("see https://example.com/a here\n");
        let doc = crate::doc::load::text_document(&text);
        let found = regex_matches(&doc, r"\bhttps?://\S+").expect("a valid pattern");
        assert_eq!(found.len(), 1);
    }

    /// A group that calls itself twice is copied at each level of the
    /// call, and a chain of groups that each call the one before twice
    /// doubles at each group. Over `MAX_PATTERN_SIZE` the pattern is
    /// invalid. A call that stays small is still found.
    #[test]
    fn a_pattern_that_grows_at_each_call_is_invalid() {
        let doc = markdown::parse("abaa");
        assert!(regex_matches(&doc, r"(a|b\g<1>\g<1>)").is_none());
        let chain: String = (1..20).map(|i| format!(r"(\g<{i}>\g<{i}>)")).collect();
        assert!(regex_matches(&doc, &format!("(a){chain}")).is_none());
        let found = regex_matches(&doc, r"(a|b\g<1>)").expect("a valid pattern");
        assert!(!found.is_empty());
    }

    /// The exact search as it was written before it took the byte
    /// search of the line path: the model of the tests below.
    fn find_exact_before(text: &str, query: &str) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        if query.is_empty() {
            return out;
        }
        let mut from = 0;
        while let Some(at) = text[from..].find(query) {
            let start = from + at;
            out.push(start..start + query.len());
            from = start + query.len();
        }
        out
    }

    /// The search that ignores the case, on that model.
    fn find_folded_before(text: &str, query: &str) -> Vec<Range<usize>> {
        let needle: String = query.chars().map(fold).collect();
        let mut folded = String::with_capacity(text.len());
        let mut map: Vec<(usize, usize)> = Vec::new();
        for (at, c) in text.char_indices() {
            map.push((folded.len(), at));
            folded.push(fold(c));
        }
        map.push((folded.len(), text.len()));
        let seat = |at: usize| map[map.partition_point(|&(f, _)| f < at)].1;
        find_exact_before(&folded, &needle)
            .into_iter()
            .map(|range| seat(range.start)..seat(range.end))
            .collect()
    }

    /// A page's text as `Spaced` reads it, written the plain way: a
    /// character at a time, with where each kept character starts.
    fn spaced_model(text: &str, exact: bool) -> (String, Vec<(usize, usize)>) {
        let mut read = String::new();
        let mut map = Vec::new();
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let space = |c: char| c == ' ' || space_separator(c);
        let mut i = 0;
        while i < chars.len() {
            let (at, c) = chars[i];
            if !space(c) {
                map.push((read.len(), at));
                read.push(if exact { c } else { fold(c) });
                i += 1;
                continue;
            }
            let mut end = i;
            while end < chars.len() && space(chars[end].1) {
                end += 1;
            }
            let kept = if chars[i..end].iter().any(|&(_, c)| space_separator(c)) {
                1
            } else {
                end - i
            };
            for &(at, _) in &chars[i..i + kept] {
                map.push((read.len(), at));
                read.push(' ');
            }
            i = end;
        }
        map.push((read.len(), text.len()));
        (read, map)
    }

    fn find_spaced_model(text: &str, query: &str, exact: bool) -> Vec<Range<usize>> {
        let (needle, _) = spaced_model(query, exact);
        let (read, map) = spaced_model(text, exact);
        let seat = |at: usize| map[map.partition_point(|&(r, _)| r < at)].1;
        find_exact_before(&read, &needle)
            .into_iter()
            .map(|range| seat(range.start)..seat(range.end))
            .collect()
    }

    /// Each string of up to `len` characters of `alphabet`.
    fn strings(alphabet: &[char], len: usize) -> Vec<String> {
        let mut all = vec![String::new()];
        let mut last = vec![String::new()];
        for _ in 0..len {
            last = last
                .iter()
                .flat_map(|head| alphabet.iter().map(move |&c| format!("{head}{c}")))
                .collect();
            all.extend(last.iter().cloned());
        }
        all
    }

    /// The search of a page against its plain models, on each text of
    /// up to five characters and each query of up to three: the exact
    /// search finds what it found before it took the byte search, and
    /// `find_spaced` finds what the model finds. A query with no space
    /// finds the same matches with `find_spaced` and without it, which
    /// is why such a query takes the exact search.
    #[test]
    fn the_search_of_a_page_agrees_with_its_plain_models() {
        let alphabet = ['a', 'A', ' ', '\u{a0}'];
        let queries = strings(&alphabet, 3);
        let mut compared = 0;
        for text in strings(&alphabet, 5) {
            for query in &queries {
                assert_eq!(
                    find_exact(&text, query),
                    find_exact_before(&text, query),
                    "{text:?}, {query:?}"
                );
                for exact in [true, false] {
                    let found = find_spaced(&text, query, exact);
                    assert_eq!(
                        found,
                        find_spaced_model(&text, query, exact),
                        "{text:?}, {query:?}, exact {exact}"
                    );
                    if !query.contains([' ', '\u{a0}']) {
                        let plain = if exact {
                            find_exact_before(&text, query)
                        } else {
                            find_folded_before(&text, query)
                        };
                        assert_eq!(found, plain, "{text:?}, {query:?}, exact {exact}");
                    }
                    compared += found.len();
                }
            }
        }
        assert!(compared > 10_000, "{compared} matches compared");
        // Letters whose fold has another length, beside the runs.
        let alphabet = ['\u{130}', 'é', ' ', '\u{2009}', '\u{3000}', 'i'];
        let queries = strings(&alphabet, 2);
        for text in strings(&alphabet, 4) {
            for query in &queries {
                for exact in [true, false] {
                    assert_eq!(
                        find_spaced(&text, query, exact),
                        find_spaced_model(&text, query, exact),
                        "{text:?}, {query:?}, exact {exact}"
                    );
                }
            }
        }
    }

    /// A typed space of a regex finds what it finds in a plain search:
    /// a no-break space, and a run of spaces that holds one. A pattern
    /// with no typed space runs on the text as it is, so `\s` and a
    /// pattern that names the no-break space find what they found.
    /// Before, in a book, the regex `Mr. Holmes` found nothing where
    /// the book wrote a no-break space.
    #[test]
    fn a_typed_space_of_a_regex_finds_a_no_break_space() {
        let doc =
            markdown::parse("Mr.&nbsp;Holmes met Mr. Holmes, 1.1 &nbsp;Why.\n\nMrs.\u{a0}Hudson");
        let ends = |pattern: &str| -> Vec<(usize, usize, usize)> {
            regex_matches(&doc, pattern)
                .expect("a valid pattern")
                .iter()
                .map(|s| (s.start.block, s.start.byte, s.end.byte))
                .collect()
        };
        assert_eq!(ends("Mr. Holmes"), [(0, 0, 11), (0, 16, 26)]);
        assert_eq!(ends(r"Mrs?\. H\w+"), [(0, 0, 11), (0, 16, 26), (1, 0, 12)]);
        assert_eq!(ends("1.1 Why"), [(0, 28, 37)]);
        assert_eq!(
            ends("(?<=1.1 )Why"),
            [(0, 34, 37)],
            "a lookbehind reads the same text"
        );
        assert_eq!(ends(r"Mr\.\sHolmes"), [(0, 0, 11), (0, 16, 26)]);
        assert_eq!(ends("Mr.\u{a0}Holmes"), [(0, 0, 11)]);
        assert_eq!(ends(r"\x{a0}"), [(0, 3, 5), (0, 32, 34), (1, 4, 6)]);
        let replaced = regex_replacements(&doc, "Mr. (Holmes)", "$1")
            .expect("a valid pattern")
            .iter()
            .map(|(s, text)| (s.start.byte, s.end.byte, text.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            replaced,
            [
                (0, 11, "Holmes".to_string()),
                (16, 26, "Holmes".to_string())
            ],
            "the replacements go with the matches"
        );
        let code = code_doc("a b\na\u{a0}b\n");
        let count = |pattern: &str| regex_matches(&code, pattern).expect("valid").len();
        assert_eq!(count("a b"), 1, "a code file keeps the exact regex");
        assert_eq!(count(r"a\sb"), 2);
    }

    // ---- Line breaks as matches: the joiners between pieces ----

    fn code_doc(text: &str) -> Document {
        crate::doc::load::code_document(None, text)
    }

    /// A code file with what a fold can trip on: capitals, letters
    /// whose lowercase is longer or shorter in bytes, empty lines,
    /// matches at both ends of a line and matches that touch.
    fn mixed_code_text(lines: usize) -> String {
        let mut text = String::new();
        for i in 0..lines {
            match i % 9 {
                0 => text.push_str(&format!("let Count_{i} = count + recount; // COUNT count\n")),
                1 => text.push('\n'),
                2 => text.push_str("caf\u{e9} CAF\u{c9} \u{130}stanbul stra\u{df}e \u{212a}elvin \u{3a3}\u{3c3}\u{3c2} count\n"),
                3 => text.push_str("aaaa AAAA aAaA countcount\n"),
                4 => text.push_str("count\n"),
                5 => text.push_str(&format!("  http://example.org:80/Series/{i}/x-count.mkv  \n")),
                6 => text.push_str("\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629} count \u{5e2}\u{5d1}\u{5e8}\u{5d9}\u{5ea}\n"),
                _ => text.push_str(&format!("fn f{i}() {{ call({i}); }}\n")),
            }
        }
        text
    }

    const QUERIES: [&str; 16] = [
        "count",
        "Count",
        "COUNT",
        "aa",
        "a",
        "e",
        " ",
        "caf\u{e9}",
        "\u{e9}",
        "i",
        "k",
        "ss",
        "\u{3c3}",
        "://",
        "x-count.mkv  ",
        "\u{639}\u{631}",
    ];

    #[test]
    fn a_code_file_searched_line_by_line_finds_what_the_flattened_text_finds() {
        for text in [
            mixed_code_text(400),
            "count".to_string(),
            "\n\ncount\n\n".to_string(),
            String::new(),
        ] {
            let doc = code_doc(&text);
            for query in QUERIES {
                assert_eq!(
                    matches(&doc, query),
                    matches_by_haystack(&doc, query),
                    "{query:?}"
                );
                assert_eq!(
                    word_matches(&doc, query),
                    word_matches_by_haystack(&doc, query),
                    "word {query:?}"
                );
                assert_eq!(
                    text_matches(&doc, query),
                    text_matches_by_haystack(&doc, query),
                    "text {query:?}"
                );
            }
        }
    }

    #[test]
    fn a_query_with_a_line_break_goes_through_the_flattened_text() {
        let doc = code_doc("count\ncount\n");
        assert!(sole_code_lines(&doc, "count").is_some());
        assert!(sole_code_lines(&doc, "t\nc").is_none());
        assert_eq!(matches(&doc, "t\nc"), matches_by_haystack(&doc, "t\nc"));
        assert_eq!(matches(&doc, "t\nc").len(), 1);
    }

    fn sel(a: (usize, usize, usize), b: (usize, usize, usize)) -> Selection {
        let pos = |(block, span, byte)| ModelPos { block, span, byte };
        Selection {
            start: pos(a),
            end: pos(b),
        }
    }

    /// The source after every pair is spliced, the way replace all does.
    fn replaced_all(doc: &Document, pattern: &str, template: &str) -> String {
        let pairs = regex_replacements(doc, pattern, template).expect("valid");
        let edits: Vec<(Range<usize>, String)> = pairs
            .into_iter()
            .filter_map(|(sel, text)| {
                crate::edit::caret::selection_range(doc, &sel).map(|range| (range, text))
            })
            .collect();
        let (region, text) = crate::edit::splice::combine(&doc.source, &edits).expect("edits");
        let mut out = doc.source.to_string();
        out.replace_range(region, &text);
        out
    }

    /// A part of a line that starts inside a word: a piece of a line
    /// with no space is cut there. The occurrence that begins before
    /// the part and ends in it is found, as a word and as a text.
    #[test]
    fn an_occurrence_across_the_first_byte_of_a_part_is_found() {
        let doc = crate::doc::load::code_document(None, "name0,name1,name0,name2\n");
        let at = |range: Range<usize>| Selection {
            start: ModelPos {
                block: 0,
                span: 0,
                byte: range.start,
            },
            end: ModelPos {
                block: 0,
                span: 0,
                byte: range.end,
            },
        };
        // The part starts inside the second `name0`, bytes 12 to 17.
        for from in [13, 16] {
            let part = [(0, from, 23)];
            assert_eq!(word_matches_in(&doc, "name0", &part), [at(12..17)]);
            assert_eq!(text_matches_in(&doc, "name0", &part), [at(12..17)]);
        }
        // One that ends before the part is not.
        assert_eq!(text_matches_in(&doc, "name0", &[(0, 17, 23)]), []);
        assert_eq!(text_matches_in(&doc, "name", &[(0, 17, 23)]), [at(18..22)]);
    }

    #[test]
    fn a_line_break_matches_between_code_lines() {
        let doc = code_doc("one\ntwo\nthree");
        assert_eq!(
            regex_matches(&doc, "\\n").expect("valid"),
            vec![sel((0, 0, 3), (0, 1, 0)), sel((0, 1, 3), (0, 2, 0))]
        );
    }

    #[test]
    fn line_breaks_around_an_empty_line_match_exactly() {
        let doc = code_doc("one\n\ntwo");
        assert_eq!(
            regex_matches(&doc, "\\n\\n").expect("valid"),
            vec![sel((0, 0, 3), (0, 2, 0))]
        );
        assert_eq!(
            regex_matches(&doc, "\\n").expect("valid"),
            vec![sel((0, 0, 3), (0, 1, 0)), sel((0, 1, 0), (0, 2, 0))]
        );
    }

    #[test]
    fn a_line_break_never_joins_blocks() {
        let doc = markdown::parse("one\n\ntwo");
        assert!(regex_matches(&doc, "\\n").expect("valid").is_empty());
        let doc = markdown::parse("one\n\n```\na\nb\n```\n\ntwo");
        assert_eq!(
            regex_matches(&doc, "\\n").expect("valid"),
            vec![sel((1, 0, 1), (1, 1, 0))],
            "only the break inside the code block"
        );
    }

    #[test]
    fn the_final_line_break_is_not_a_joiner() {
        let doc = code_doc("one\ntwo\n");
        assert_eq!(regex_matches(&doc, "\\n").expect("valid").len(), 1);
    }

    #[test]
    fn line_breaks_join_table_rows_and_tabs_join_nothing() {
        let doc = markdown::parse("| a | b |\n|---|---|\n| c | d |\n| e | f |");
        assert_eq!(regex_matches(&doc, "\\n").expect("valid").len(), 2);
        assert!(regex_matches(&doc, "\\t").expect("valid").is_empty());
        assert!(matches(&doc, "\t").is_empty());
    }

    #[test]
    fn a_hard_break_matches_as_a_line_break() {
        let doc = markdown::parse("one two\\\nthree");
        assert_eq!(regex_matches(&doc, "\\n").expect("valid").len(), 1);
        assert!(matches(&doc, "two three").is_empty());
    }

    #[test]
    fn a_named_line_end_and_a_line_break_agree() {
        let doc = code_doc("go\nno\nyes\nso");
        assert_eq!(regex_matches(&doc, "o$").expect("valid").len(), 3);
        let found = regex_matches(&doc, "o\\n").expect("valid");
        assert_eq!(found.len(), 2, "the last line has no break after it");
        assert_eq!(
            found[0],
            sel((0, 0, 1), (0, 1, 0)),
            "the break itself is inside the match"
        );
    }

    #[test]
    fn a_pasted_newline_finds_the_joiners_too() {
        let doc = code_doc("one\ntwo\nthree");
        assert_eq!(matches(&doc, "\n").len(), 2);
    }

    #[test]
    fn line_break_replacements_mirror_the_matches() {
        let doc = code_doc("one\ntwo\nthree");
        let pairs = regex_replacements(&doc, "\\n", " ").expect("valid");
        let sels: Vec<Selection> = pairs.iter().map(|(s, _)| *s).collect();
        assert_eq!(sels, regex_matches(&doc, "\\n").expect("valid"));
        assert!(pairs.iter().all(|(_, t)| t == " "));
    }

    #[test]
    fn replacing_line_breaks_joins_lines() {
        let doc = code_doc("one\ntwo\nthree\n");
        assert_eq!(
            replaced_all(&doc, "\\n", " "),
            "one two three\n",
            "the terminator stays"
        );
    }

    #[test]
    fn replacing_double_blank_lines_collapses_them() {
        let doc = code_doc("one\n\n\ntwo\n");
        assert_eq!(replaced_all(&doc, "\\n\\n\\n", "\n\n"), "one\n\ntwo\n");
    }

    #[test]
    fn replacing_a_line_break_with_two_doubles_it() {
        let doc = code_doc("one\ntwo\n");
        assert_eq!(replaced_all(&doc, "\\n", "\n\n"), "one\n\ntwo\n");
    }

    #[test]
    fn replacing_a_line_break_keeps_the_other_crlf_endings() {
        // The load normalizes CRLF to LF and remembers where; the ledger
        // puts every untouched ending back on save.
        let doc = code_doc("one\ntwo\nthree\n");
        let first = regex_matches(&doc, "\\n").expect("valid")[0];
        let range = crate::edit::caret::selection_range(&doc, &first).expect("a source range");
        let mut led = crate::edit::splice::Ledger::new(doc.source.clone(), vec![3, 7, 13]);
        led.edit(range, " ");
        assert_eq!(led.emit(), b"one two\r\nthree\r\n");
    }

    // ---- Escapes in the replacement ----

    fn replacement_texts(doc: &Document, pattern: &str, template: &str) -> Vec<String> {
        regex_replacements(doc, pattern, template)
            .expect("valid")
            .into_iter()
            .map(|(_, text)| text)
            .collect()
    }

    #[test]
    fn a_tab_and_a_newline_escape_in_the_replacement() {
        let doc = markdown::parse("a b");
        assert_eq!(replacement_texts(&doc, " ", "\\t"), ["\t"]);
        assert_eq!(replacement_texts(&doc, " ", "\\n"), ["\n"]);
        assert_eq!(replacement_texts(&doc, " ", "x\\ty\\nz"), ["x\ty\nz"]);
    }

    #[test]
    fn a_doubled_backslash_is_one_backslash() {
        let doc = markdown::parse("a b");
        assert_eq!(replacement_texts(&doc, " ", "\\\\"), ["\\"]);
        assert_eq!(
            replacement_texts(&doc, " ", "\\\\t"),
            ["\\t"],
            "the escaped backslash does not join the t"
        );
    }

    #[test]
    fn other_escapes_stay_as_typed() {
        let doc = markdown::parse("a b");
        assert_eq!(replacement_texts(&doc, " ", "\\s"), ["\\s"]);
        assert_eq!(replacement_texts(&doc, " ", "\\d"), ["\\d"]);
        assert_eq!(
            replacement_texts(&doc, " ", "end\\"),
            ["end\\"],
            "a lone backslash at the end keeps itself"
        );
    }

    #[test]
    fn a_group_and_an_escape_combine() {
        let doc = markdown::parse("ab cd");
        assert_eq!(
            replacement_texts(&doc, r"(\w)(\w)", "$2\\t$1"),
            ["b\ta", "d\tc"]
        );
        assert_eq!(
            replacement_texts(&doc, r"(\w)(\w)", "$$\\n"),
            ["$\n", "$\n"]
        );
    }

    /// A panel with `query` typed, the caret at its end.
    fn panel(query: &str, replace: Option<(&str, bool)>) -> SearchState {
        let mut field = TextField::new(query);
        field.set_caret(query.len());
        SearchState {
            query: field,
            query_view: FieldView::default(),
            replace_view: FieldView::default(),
            regex: false,
            error: false,
            replace: replace.map(|(text, focused)| ReplaceRow {
                field: TextField::new(text),
                focused,
            }),
            seek: None,
            doc_intent: false,
            matches: Vec::new(),
            rects: Vec::new(),
            rects_scroll: 0.0,
            current: 0,
            stale: false,
            asked: false,
            settle: false,
        }
    }

    fn painted(state: &mut SearchState, theme: &Theme, size: (u32, u32)) -> Pixmap {
        let mut fonts = FontStore::new();
        let mut pixmap = Pixmap::new(size.0, size.1).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let (w, h) = (size.0 as f32, size.1 as f32);
        painter.fill(0.0, 0.0, w, h, 0.0, theme.ui.overlay_bg);
        draw_bar(&mut painter, theme, state, w, true, None);
        drop(painter);
        pixmap
    }

    fn pixel(pixmap: &Pixmap, x: f32, y: f32) -> (u8, u8, u8) {
        let p = pixmap.pixel(x as u32, y as u32).unwrap();
        (p.red(), p.green(), p.blue())
    }

    fn color(c: Rgba) -> (u8, u8, u8) {
        (c.r, c.g, c.b)
    }

    /// The panel keeps its place and its width, and has a box per
    /// field inside its frame, the replace box under the find box.
    #[test]
    fn the_panel_has_a_box_per_field_inside_its_frame() {
        let one = seat(1000.0, false);
        assert_eq!(one.panel, (1000.0 - 344.0 - 16.0, 16.0, 344.0, 42.0));
        assert_eq!(one.find, (one.panel.0 + 6.0, 22.0, 332.0, 30.0));
        assert_eq!(one.replace, None);
        let two = seat(1000.0, true);
        assert_eq!(two.panel.3, 77.0);
        assert_eq!(two.find, one.find);
        let below = two.replace.expect("the replace box");
        assert_eq!(below, (one.find.0, 22.0 + 30.0 + 5.0, 332.0, 30.0));
        assert_eq!(
            below.1 + below.3 + PAD,
            two.panel.1 + two.panel.3,
            "the air under the last box is the air above the first"
        );
        // A window narrower than the panel: the panel starts at the
        // window's margin.
        assert_eq!(seat(200.0, false).panel.0, MARGIN);
    }

    /// The mouse reads the places the paint used: the mark, the two
    /// boxes, and the air of the panel, which goes to the nearest box.
    #[test]
    fn a_click_lands_on_the_part_the_panel_shows_there() {
        let width = 1000.0;
        let seat = seat(width, true);
        let (tx, ty, tw, th) = seat.toggle;
        let hit = |x: f32, y: f32| bar_hit(width, true, x, y);
        assert!(matches!(
            hit(tx + tw / 2.0, ty + th / 2.0),
            Some(BarHit::Toggle)
        ));
        assert!(toggle_hit(width, tx + 1.0, ty + 1.0));
        assert!(toggle_hit(width, tx + tw - 1.0, ty + th - 1.0));
        assert!(!toggle_hit(width, tx - 1.0, ty + th / 2.0), "left of it");
        assert!(!toggle_hit(width, tx + tw / 2.0, ty - 1.0), "above it");
        let (fx, fy, fw, fh) = seat.find;
        assert!(
            tx + tw <= fx + fw && ty >= fy && ty + th <= fy + fh,
            "the mark is inside the find box"
        );
        assert!(matches!(hit(fx + 40.0, fy + 10.0), Some(BarHit::Query)));
        assert!(matches!(hit(fx + 3.0, fy + 3.0), Some(BarHit::Query)));
        let (bx, by, _, bh) = seat.replace.unwrap();
        assert!(matches!(hit(bx + 40.0, by + 10.0), Some(BarHit::Replace)));
        // The air between the two boxes, by its halves.
        assert!(matches!(hit(bx + 40.0, fy + fh + 1.0), Some(BarHit::Query)));
        assert!(matches!(hit(bx + 40.0, by - 1.0), Some(BarHit::Replace)));
        // The air around the boxes is still the panel.
        let (px, py, pw, ph) = seat.panel;
        assert!(matches!(hit(px + 1.0, py + 1.0), Some(BarHit::Query)));
        assert!(matches!(
            hit(px + pw - 1.0, by + bh + 2.0),
            Some(BarHit::Replace)
        ));
        assert!(hit(px - 1.0, py + 5.0).is_none(), "left of the panel");
        assert!(hit(px + 5.0, py + ph).is_none(), "under the panel");
        // With no replace row, the place of that row is the page's.
        assert!(bar_hit(width, false, bx + 40.0, by + 10.0).is_none());
        assert!(matches!(
            bar_hit(width, false, fx + 40.0, fy + 10.0),
            Some(BarHit::Query)
        ));
    }

    /// The box of the field that has the keys has the accent outline,
    /// the other box none, and the find box a red one while the regex
    /// does not compile.
    #[test]
    fn the_outline_of_a_box_says_which_field_has_the_keys() {
        let theme = Theme::default_dark();
        let (accent, red) = (color(theme.ui.sidebar_dir), color(theme.alerts.caution));
        let seat = seat(400.0, true);
        let top_of = |rect: Rect| (rect.0 + rect.2 / 2.0, rect.1);
        let (find, replace) = (top_of(seat.find), top_of(seat.replace.unwrap()));

        let mut state = panel("oryx", Some(("", false)));
        let shot = painted(&mut state, &theme, (400, 110));
        assert_eq!(pixel(&shot, find.0, find.1), accent, "find has the keys");
        assert_ne!(pixel(&shot, replace.0, replace.1), accent);
        assert_ne!(
            pixel(&shot, replace.0, replace.1 + 2.0),
            color(theme.ui.overlay_bg),
            "the box at rest shows by its fill"
        );

        let mut state = panel("oryx", Some(("r", true)));
        let shot = painted(&mut state, &theme, (400, 110));
        assert_ne!(pixel(&shot, find.0, find.1), accent);
        assert_eq!(pixel(&shot, replace.0, replace.1), accent);

        let mut state = panel("w[a-z", Some(("", false)));
        state.error = true;
        let shot = painted(&mut state, &theme, (400, 110));
        assert_eq!(pixel(&shot, find.0, find.1), red, "a regex that fails");
        let mut state = panel("w[a-z", Some(("", true)));
        state.error = true;
        let shot = painted(&mut state, &theme, (400, 110));
        assert_eq!(pixel(&shot, find.0, find.1), red, "with the keys below too");
        assert_eq!(pixel(&shot, replace.0, replace.1), accent);
    }

    /// The regex mark is tinted while the regex is on, and has no fill
    /// while it is off.
    #[test]
    fn the_regex_mark_is_tinted_while_it_is_on() {
        let theme = Theme::default_dark();
        let seat = seat(400.0, false);
        // A corner of the mark, clear of its two characters.
        let at = (seat.toggle.0 + 2.0, seat.toggle.1 + seat.toggle.3 - 2.0);
        let mut off = panel("oryx", None);
        let mut on = panel("oryx", None);
        on.regex = true;
        let (off, on) = (
            painted(&mut off, &theme, (400, 80)),
            painted(&mut on, &theme, (400, 80)),
        );
        let ground = pixel(&off, seat.find.0 + 60.0, seat.find.1 + 2.0);
        assert_eq!(pixel(&off, at.0, at.1), ground, "off: the box alone");
        assert_ne!(pixel(&on, at.0, at.1), ground, "on: a tint");
    }

    /// A window with no room for the panel paints without a fault, and
    /// the fields' views are still given.
    #[test]
    fn the_panel_paints_in_a_window_too_small() {
        let theme = Theme::default_dark();
        for size in [(120u32, 60u32), (30, 30), (1, 1)] {
            let mut state = panel("a query longer than the window", Some(("r", true)));
            state.regex = true;
            painted(&mut state, &theme, size);
            assert!(!state.query_view.offsets.is_empty(), "{size:?}");
        }
    }

    /// On a canvas of its own, as in the window, the panel keeps its
    /// still part between two frames. A frame after a change of what
    /// that part shows, the focus, the regex, a regex that fails, the
    /// replace row or the theme, has the pixels of a panel painted
    /// whole.
    #[test]
    fn a_kept_panel_shows_what_a_panel_painted_whole_shows() {
        let dark = Theme::default_dark();
        let light =
            crate::style::theme::load_file(std::path::Path::new("themes/github-light.toml"))
                .expect("the theme loads");
        let mut fonts = FontStore::new();
        // The window's way: a canvas with nothing on it.
        let mut alone = |state: &mut SearchState, theme: &Theme| {
            let mut pixmap = Pixmap::new(400, 110).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            draw_bar(&mut painter, theme, state, 400.0, true, None);
            drop(painter);
            pixmap.data().to_vec()
        };
        // Painted whole: a first fill keeps the panel from its copy.
        let mut fonts_b = FontStore::new();
        let mut whole = |state: &mut SearchState, theme: &Theme| {
            let mut pixmap = Pixmap::new(400, 110).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts_b, None, 1.0);
            painter.fill(
                0.0,
                0.0,
                1.0,
                1.0,
                0.0,
                Rgba {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 0,
                },
            );
            draw_bar(&mut painter, theme, state, 400.0, true, None);
            drop(painter);
            pixmap.data().to_vec()
        };
        let mut steps: Vec<(&str, SearchState, &Theme)> = Vec::new();
        steps.push(("find", panel("oryx", None), &dark));
        steps.push(("a letter more", panel("oryxes", None), &dark));
        let mut on = panel("oryxes", None);
        on.regex = true;
        steps.push(("regex on", on, &dark));
        let mut fails = panel("w[a", None);
        fails.regex = true;
        fails.error = true;
        steps.push(("a regex that fails", fails, &dark));
        steps.push(("the replace row", panel("oryx", Some(("", false))), &dark));
        steps.push(("the keys below", panel("oryx", Some(("r", true))), &dark));
        steps.push(("another theme", panel("oryx", Some(("r", true))), &light));
        steps.push(("back to find alone", panel("oryx", None), &light));
        for (name, mut state, theme) in steps {
            let kept = alone(&mut state, theme);
            let again = alone(&mut state, theme);
            let painted = whole(&mut state, theme);
            assert!(kept == painted, "{name}: the first frame");
            assert!(again == painted, "{name}: the frame from the copy");
        }
    }
}
