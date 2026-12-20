//! The scrolling list of a dialog: rows of one height, in groups that
//! each open with a label, the label of the group at the top pinned
//! over the list, a fade at an edge that rows go on past, and the
//! sidebar's scrollbar. The themes dialog and the lists of the
//! settings show their names in it.

use std::time::Instant;

use crate::layout::DocY;
use crate::paint::painter::Painter;
use crate::style::fonts::BODY_FAMILY;
use crate::style::theme::Theme;
use crate::ui::overlay::secondary;
use crate::ui::parts::{centered_top, MARGIN, ROW_H};
use crate::ui::scrollbar;

/// The height of a group's label.
pub const LABEL_H: f32 = 28.0;
const LABEL_TEXT: f32 = 11.0;
/// The space after each letter of a label, which is in capitals.
const LABEL_SPACING: f32 = 1.2;
/// The height of the fade at an edge of the list that rows go on past.
const FADE_H: f32 = 12.0;
/// The strip at the list's right side where a press takes the thumb.
const STRIP_W: f32 = 14.0;

/// The rows of a list and its groups: the first row of each group with
/// its label, in the order of the rows. A list with no group has no
/// label. The rows have the height of a dialog's row unless the list
/// is told another.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    count: usize,
    groups: Vec<(usize, &'static str)>,
    row_h: f32,
}

impl Default for Shape {
    fn default() -> Shape {
        Shape::plain(0)
    }
}

impl Shape {
    /// A list of `count` rows with no group.
    pub fn plain(count: usize) -> Shape {
        Shape {
            count,
            groups: Vec::new(),
            row_h: ROW_H,
        }
    }

    /// A list of `count` rows in groups, each given by its first row
    /// and its label, in order. A group with no row is left out.
    pub fn grouped(count: usize, groups: &[(usize, &'static str)]) -> Shape {
        let groups = groups
            .iter()
            .enumerate()
            .filter(|(at, (first, _))| {
                let end = groups.get(at + 1).map_or(count, |(next, _)| *next);
                *first < end.min(count)
            })
            .map(|(_, group)| *group)
            .collect();
        Shape {
            count,
            groups,
            row_h: ROW_H,
        }
    }

    /// The same list with rows of another height.
    pub fn rows_of(self, row_h: f32) -> Shape {
        Shape { row_h, ..self }
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// The height of a row.
    pub fn row_h(&self) -> f32 {
        self.row_h
    }

    /// The height of the rows and the labels together.
    pub fn height(&self) -> f32 {
        self.groups.len() as f32 * LABEL_H + self.count as f32 * self.row_h
    }

    /// The room the pinned label takes at the top of the list.
    fn pinned_h(&self) -> f32 {
        if self.groups.is_empty() {
            0.0
        } else {
            LABEL_H
        }
    }

    /// The top of the label of the group at `at`.
    fn label_top(&self, at: usize) -> f32 {
        at as f32 * LABEL_H + self.groups[at].0 as f32 * self.row_h
    }

    /// The top of a row, from the top of the first label.
    pub fn row_top(&self, index: usize) -> f32 {
        let labels = self
            .groups
            .iter()
            .filter(|(first, _)| *first <= index)
            .count();
        labels as f32 * LABEL_H + index as f32 * self.row_h
    }

    /// The row at `y` from the top of the first label. None on a label
    /// and past the last row.
    pub fn row_at(&self, y: f32) -> Option<usize> {
        if y < 0.0 {
            return None;
        }
        if self.groups.is_empty() {
            let index = (y / self.row_h).floor() as usize;
            return (index < self.count).then_some(index);
        }
        let at = (0..self.groups.len())
            .rev()
            .find(|&at| self.label_top(at) <= y)?;
        let first = self.groups[at].0;
        let end = self
            .groups
            .get(at + 1)
            .map_or(self.count, |(next, _)| *next);
        let inside = y - self.label_top(at) - LABEL_H;
        if inside < 0.0 {
            return None;
        }
        let index = first + (inside / self.row_h).floor() as usize;
        (index < end).then_some(index)
    }

    /// The group whose label is pinned at a scroll, and how far up the
    /// next label pushes it.
    fn pinned(&self, scroll: f32) -> Option<(&'static str, f32)> {
        let at = (0..self.groups.len())
            .rev()
            .find(|&at| self.label_top(at) <= scroll)
            .unwrap_or(0);
        let (_, label) = *self.groups.get(at)?;
        let push = self.groups.get(at + 1).map_or(0.0, |_| {
            (self.label_top(at + 1) - scroll - LABEL_H).min(0.0)
        });
        Some((label, push))
    }
}

/// The scroll and the mouse of a list. The dialog seats it in each
/// frame, then asks it for the rows to paint.
#[derive(Debug, Default)]
pub struct List {
    scroll: f32,
    /// The list as the last frame placed it: x, top, width and height.
    place: (f32, f32, f32, f32),
    /// The height of the rows as the last frame placed them.
    content_h: f32,
    pinned_h: f32,
    pointer: Option<(f32, f32)>,
    bar: scrollbar::Bar,
    /// The pointer's offset from the thumb's top while the thumb is held.
    grab: Option<f32>,
    /// Whether the first frame has put the current row in the middle.
    seated: bool,
}

impl List {
    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    /// The list as the last frame placed it: x, top, width and height.
    pub fn place(&self) -> (f32, f32, f32, f32) {
        self.place
    }

    /// From where to where the rows show: under the pinned label, to
    /// the list's end.
    pub fn rows_span(&self) -> (f32, f32) {
        let (_, top, _, h) = self.place;
        (top + self.pinned_h, top + h)
    }

    /// Places the list in its dialog for this frame. The first frame
    /// puts row `middle` in the middle, so its neighbors show.
    pub fn seat(&mut self, shape: &Shape, place: (f32, f32, f32, f32), middle: Option<usize>) {
        self.place = place;
        self.content_h = shape.height();
        self.pinned_h = shape.pinned_h();
        if !self.seated {
            self.seated = true;
            if let Some(index) = middle {
                let room = place.3 - self.pinned_h - shape.row_h;
                self.scroll = shape.row_top(index) - self.pinned_h - room / 2.0;
            }
        }
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    fn max_scroll(&self) -> f32 {
        (self.content_h - self.place.3).max(0.0)
    }

    /// Scrolls the least that shows row `index` whole under the pinned
    /// label and clear of the two fades. At an end of the list, where
    /// the clamp holds the scroll, no fade shows.
    pub fn show(&mut self, shape: &Shape, index: usize) {
        let top = shape.row_top(index);
        let view_h = self.place.3;
        let before = self.scroll;
        let most = top - self.pinned_h - FADE_H;
        let least = top + shape.row_h + FADE_H - view_h;
        if self.scroll > most {
            self.scroll = most;
        } else if self.scroll < least {
            self.scroll = least;
        }
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
        if self.scroll != before {
            self.bar.scrolled(Instant::now());
        }
    }

    /// Scrolls the least that shows a clicked row whole under the
    /// pinned label and above the list's end. The fades are not
    /// cleared: the row stays under the pointer, so a second click at
    /// the same place reaches the same row.
    pub fn show_clicked(&mut self, shape: &Shape, index: usize) {
        let top = shape.row_top(index);
        let before = self.scroll;
        let most = top - self.pinned_h;
        // In a list lower than a row, the row's top shows: a second
        // click does not move the list back.
        let least = (top + shape.row_h - self.place.3).min(most);
        if self.scroll > most {
            self.scroll = most;
        } else if self.scroll < least {
            self.scroll = least;
        }
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
        if self.scroll != before {
            self.bar.scrolled(Instant::now());
        }
    }

    /// Scrolls by `by` pixels, down when positive.
    pub fn scroll_by(&mut self, by: f32) {
        let before = self.scroll;
        self.scroll = (self.scroll + by).clamp(0.0, self.max_scroll());
        if self.scroll != before {
            self.bar.scrolled(Instant::now());
        }
    }

    /// Whether a point is on the list, its pinned label included.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let (lx, top, w, h) = self.place;
        x >= lx && x < lx + w && y >= top && y < top + h
    }

    fn in_strip(&self, x: f32) -> bool {
        let (lx, _, w, _) = self.place;
        self.thumb().is_some() && x >= lx + w - STRIP_W
    }

    /// The row at a point of the window: None off the list, on a label
    /// and on the strip of the scrollbar.
    pub fn row_at(&self, shape: &Shape, x: f32, y: f32) -> Option<usize> {
        let top = self.place.1;
        if !self.contains(x, y) || y < top + self.pinned_h || self.in_strip(x) {
            return None;
        }
        shape.row_at(y - top + self.scroll)
    }

    /// The row under the pointer, None while the thumb is held.
    pub fn pointed(&self, shape: &Shape) -> Option<usize> {
        let (x, y) = self.pointer.filter(|_| self.grab.is_none())?;
        self.row_at(shape, x, y)
    }

    /// Where the pointer is, None out of the window. Answers whether
    /// the row under it or the scrollbar changed.
    pub fn point(&mut self, shape: &Shape, at: Option<(f32, f32)>) -> bool {
        let before = self.pointed(shape);
        self.pointer = at;
        let over = at.is_some_and(|(x, y)| self.contains(x, y));
        let strip = at.is_some_and(|(x, _)| self.in_strip(x));
        let moved = self.bar.point(over, strip);
        moved || self.pointed(shape) != before
    }

    /// The thumb as its top from the list's top and its height, None
    /// when the rows fit.
    fn thumb(&self) -> Option<(f32, f32)> {
        let view_h = self.place.3;
        scrollbar::thumb(
            DocY::from(self.content_h),
            view_h,
            DocY::from(self.scroll),
            view_h,
            1.0,
        )
    }

    /// A press at a point: on the strip, it takes the thumb, which
    /// follows the pointer from there. Answers whether the press was
    /// the bar's.
    pub fn press(&mut self, x: f32, y: f32) -> bool {
        if !self.contains(x, y) || !self.in_strip(x) {
            return false;
        }
        let Some((ty, th)) = self.thumb() else {
            return false;
        };
        let at = y - self.place.1;
        let grab = if at >= ty && at < ty + th {
            at - ty
        } else {
            th / 2.0
        };
        self.grab = Some(grab);
        self.drag(y);
        true
    }

    /// Moves the held thumb to the pointer at `y`. Answers whether the
    /// thumb is held.
    pub fn drag(&mut self, y: f32) -> bool {
        let (Some(grab), Some((_, th))) = (self.grab, self.thumb()) else {
            return false;
        };
        let view_h = self.place.3;
        // A list's scroll is a screen value and stays f32.
        self.scroll = scrollbar::scroll_for_thumb(
            y - self.place.1 - grab,
            th,
            view_h,
            DocY::from(self.content_h),
            view_h,
        ) as f32;
        self.bar.scrolled(Instant::now());
        true
    }

    pub fn release(&mut self) {
        self.grab = None;
    }

    /// When the scrollbar shown for a scroll is due to hide, while one
    /// is: the window wakes then.
    pub fn bar_hides_at(&self) -> Option<Instant> {
        self.bar.hides_at()
    }

    /// Ends the time of a scroll that is over at `now`. Answers whether
    /// the scrollbar then goes.
    pub fn end_bar_time(&mut self, now: Instant) -> bool {
        self.bar.end(self.grab.is_some(), now)
    }

    /// Paints the labels and the rows that show, each row by `row` from
    /// its index and its top in the window, then the pinned label, the
    /// fades and the scrollbar.
    pub fn paint(
        &self,
        painter: &mut Painter,
        theme: &Theme,
        shape: &Shape,
        mut row: impl FnMut(&mut Painter, usize, f32),
    ) {
        let (x, top, w, h) = self.place;
        let bg = theme.ui.overlay_bg;
        painter.clip(Some((x, top, w, h)));
        let origin = top - self.scroll;
        for at in 0..shape.groups.len() {
            let y = origin + shape.label_top(at);
            if y + LABEL_H > top && y < top + h {
                label(painter, theme, x, y, shape.groups[at].1);
            }
        }
        let first = shape.row_at(self.scroll).unwrap_or(0);
        for index in first.saturating_sub(1)..shape.count {
            let y = origin + shape.row_top(index);
            if y >= top + h {
                break;
            }
            if y + shape.row_h > top {
                row(painter, index, y);
            }
        }
        // The dialog's outline has the first and the last pixel column.
        let (inner_x, inner_w) = (x + 1.0, w - 2.0);
        let pinned_h = shape.pinned_h();
        if self.scroll > 0.0 {
            painter.fade(inner_x, top + pinned_h, inner_w, FADE_H, bg, true);
        }
        if self.scroll < self.max_scroll() {
            painter.fade(inner_x, top + h - FADE_H, inner_w, FADE_H, bg, false);
        }
        if let Some((text, push)) = shape.pinned(self.scroll) {
            painter.fill(inner_x, top, inner_w, LABEL_H + push, 0.0, bg);
            label(painter, theme, x, top + push, text);
        }
        painter.clip(None);
        let held = self.grab.is_some();
        let shown = self.bar.shown(held, Instant::now());
        if let Some((ty, th)) = self.thumb().filter(|_| shown) {
            let bar_w = if self.bar.wide(held) {
                scrollbar::WIDE
            } else {
                scrollbar::THIN
            };
            // The dialog's outline takes its last pixel column.
            let left = x + w - 1.0 - scrollbar::INSET - bar_w;
            let color = theme.ui.scrollbar_hover;
            painter.fill(left, top + ty, bar_w, th, bar_w / 2.0, color);
        }
    }
}

/// A group's label, in capitals spaced apart, dimmed, at `y`.
fn label(painter: &mut Painter, theme: &Theme, x: f32, y: f32, text: &str) {
    let color = secondary(theme.ui.overlay_fg);
    let text_top = centered_top(painter, y, LABEL_H, LABEL_TEXT, 400);
    let mut left = x + MARGIN;
    let mut buf = [0u8; 4];
    for ch in text.chars() {
        let letter = ch.encode_utf8(&mut buf);
        let advance = painter.text(left, text_top, letter, BODY_FAMILY, LABEL_TEXT, 400, color);
        left += advance + LABEL_SPACING;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn themes(light: usize, dark: usize) -> Shape {
        Shape::grouped(light + dark, &[(0, "LIGHT"), (light, "DARK")])
    }

    #[test]
    fn a_group_with_no_row_has_no_label() {
        assert_eq!(themes(0, 5).groups, [(0, "DARK")]);
        assert_eq!(themes(5, 0).groups, [(0, "LIGHT")]);
        assert_eq!(themes(0, 0).groups, []);
        assert_eq!(themes(2, 3).height(), 2.0 * LABEL_H + 5.0 * ROW_H);
        assert_eq!(Shape::plain(4).height(), 4.0 * ROW_H);
        assert_eq!(Shape::plain(4).rows_of(24.0).height(), 96.0);
        assert_eq!(themes(2, 3).rows_of(24.0).row_top(2), 2.0 * LABEL_H + 48.0);
        assert_eq!(Shape::default(), Shape::plain(0));
    }

    #[test]
    fn the_rows_of_a_group_are_under_its_label() {
        let shape = themes(2, 3);
        assert_eq!(shape.row_top(0), LABEL_H);
        assert_eq!(shape.row_top(1), LABEL_H + ROW_H);
        assert_eq!(shape.row_top(2), 2.0 * LABEL_H + 2.0 * ROW_H);
        assert_eq!(shape.row_at(LABEL_H / 2.0), None, "the first label");
        assert_eq!(
            shape.row_at(LABEL_H + 2.0 * ROW_H + 1.0),
            None,
            "the second"
        );
        assert_eq!(shape.row_at(shape.height()), None, "past the end");
    }

    /// A list told another height for its rows finds a row at its
    /// place, shows a row by that height, and puts the current row in
    /// the middle by it.
    #[test]
    fn rows_of_another_height_are_found_and_shown_by_it() {
        let shape = themes(2, 3).rows_of(24.0);
        assert_eq!(shape.row_at(LABEL_H + 25.0), Some(1));
        assert_eq!(shape.row_at(2.0 * LABEL_H + 48.0 + 47.0), Some(3));
        assert_eq!(shape.row_at(2.0 * LABEL_H + 48.0 + 48.0), Some(4));
        let plain = Shape::plain(40).rows_of(24.0);
        let mut list = seated(&plain, 100.0, 0.0);
        list.show(&plain, 10);
        // The end of row 10 is a fade above the list's end.
        assert_eq!(list.scroll, 11.0 * 24.0 + FADE_H - 100.0);
        let mut list = List::default();
        list.seat(&plain, (0.0, 0.0, 420.0, 100.0), Some(20));
        assert_eq!(list.scroll, 20.0 * 24.0 - (100.0 - 24.0) / 2.0);
    }

    #[test]
    fn the_next_label_pushes_the_pinned_one_up() {
        let shape = themes(2, 3);
        assert_eq!(shape.pinned(0.0), Some(("LIGHT", 0.0)));
        let second = shape.label_top(1);
        assert_eq!(shape.pinned(second - LABEL_H), Some(("LIGHT", 0.0)));
        // The next label is 10 px under the top: it leaves the pinned
        // one that much room.
        assert_eq!(shape.pinned(second - 10.0), Some(("LIGHT", 10.0 - LABEL_H)));
        assert_eq!(shape.pinned(second), Some(("DARK", 0.0)));
        assert_eq!(Shape::plain(3).pinned(0.0), None);
    }

    fn seated(shape: &Shape, view_h: f32, scroll: f32) -> List {
        let mut list = List::default();
        list.seat(shape, (100.0, 50.0, 420.0, view_h), None);
        list.scroll = scroll.clamp(0.0, list.max_scroll());
        list
    }

    proptest! {
        /// The row found at a place of each row that shows is that row,
        /// at each scroll, with each group empty and at each height of
        /// a row, and the keys show a row whole under the pinned label,
        /// clear of a fade.
        #[test]
        fn the_row_at_the_place_of_a_row_is_that_row(
            light in 0usize..6,
            dark in 0usize..40,
            grouped in any::<bool>(),
            row_h in prop::sample::select(vec![ROW_H, 24.0, 17.5]),
            view_h in 90.0f32..500.0,
            scroll in 0.0f32..2000.0,
            part in 0.0f32..1.0,
        ) {
            let shape = if grouped { themes(light, dark) } else { Shape::plain(light + dark) };
            let shape = shape.rows_of(row_h);
            let dy = part * row_h;
            let mut list = seated(&shape, view_h, scroll);
            let top = 50.0;
            for index in 0..shape.count() {
                let y = top - list.scroll + shape.row_top(index) + dy;
                let shows = y >= top + shape.pinned_h() && y < top + view_h;
                let found = list.row_at(&shape, 200.0, y);
                prop_assert_eq!(found, shows.then_some(index), "row {}", index);
            }
            for index in 0..shape.count() {
                list.show(&shape, index);
                let y = top - list.scroll + shape.row_top(index);
                let above = if list.scroll > 0.0 { FADE_H } else { 0.0 };
                let under = if list.scroll < list.max_scroll() { FADE_H } else { 0.0 };
                let clear = top + shape.pinned_h() + above;
                prop_assert!(y >= clear - 0.01, "row {} under the label and its fade", index);
                prop_assert!(y + row_h <= top + view_h - under + 0.01, "row {} above the end", index);
            }
        }
    }

    proptest! {
        /// A click leaves its row under the pointer. At each scroll,
        /// with each group empty and at each height of a row, a point
        /// of a row is on that row after the scroll of a click there,
        /// a row that was whole does not move, a second click moves
        /// nothing, and the row is whole under the pinned label and
        /// above the list's end where the list has the room. The
        /// values are eighths of a pixel, which f32 adds with no
        /// rounding: the first and the last line of a row are tried.
        #[test]
        fn a_clicked_row_stays_under_the_pointer(
            light in 0usize..6,
            dark in 0usize..40,
            grouped in any::<bool>(),
            row_h in prop::sample::select(vec![ROW_H, 24.0, 17.5]),
            view_h in (80u32..4000).prop_map(|n| n as f32 / 8.0),
            scroll in (0u32..16000).prop_map(|n| n as f32 / 8.0),
            part in 0u32..240,
        ) {
            let shape = if grouped { themes(light, dark) } else { Shape::plain(light + dark) };
            let shape = shape.rows_of(row_h);
            let dy = (part % (row_h * 8.0) as u32) as f32 / 8.0;
            let top = 50.0;
            let rows_top = top + shape.pinned_h();
            let end = top + view_h;
            for index in 0..shape.count() {
                let mut list = seated(&shape, view_h, scroll);
                let before = list.scroll;
                let row_y = top - before + shape.row_top(index);
                let y = row_y + dy;
                if list.row_at(&shape, 200.0, y) != Some(index) {
                    continue;
                }
                let whole = row_y >= rows_top && row_y + row_h <= end;
                list.show_clicked(&shape, index);
                prop_assert_eq!(list.row_at(&shape, 200.0, y), Some(index), "row {} left the pointer", index);
                if whole {
                    prop_assert_eq!(list.scroll, before, "row {} was whole and moved", index);
                }
                if view_h >= shape.pinned_h() + row_h {
                    let row_y = top - list.scroll + shape.row_top(index);
                    prop_assert!(row_y >= rows_top && row_y + row_h <= end, "row {} is not whole", index);
                }
                let once = list.scroll;
                list.show_clicked(&shape, index);
                prop_assert_eq!(list.scroll, once, "a second click moved row {}", index);
            }
        }
    }

    #[test]
    fn the_first_frame_puts_the_current_row_in_the_middle() {
        let shape = themes(5, 30);
        let mut list = List::default();
        list.seat(&shape, (0.0, 0.0, 420.0, 300.0), Some(20));
        let y = shape.row_top(20) - list.scroll;
        let room = 300.0 - LABEL_H;
        assert!((y - LABEL_H - (room - ROW_H) / 2.0).abs() < 0.5, "{y}");
        list.scroll_by(-1000.0);
        list.seat(&shape, (0.0, 0.0, 420.0, 300.0), Some(20));
        assert_eq!(list.scroll, 0.0, "a later frame keeps the scroll");
    }

    #[test]
    fn a_press_on_the_strip_takes_the_thumb_and_no_row() {
        let shape = Shape::plain(40);
        let mut list = seated(&shape, 300.0, 0.0);
        let right = 100.0 + 420.0;
        assert_eq!(list.row_at(&shape, right - 5.0, 100.0), None);
        assert!(list.press(right - 5.0, 50.0 + 290.0));
        assert!(list.scroll > 0.0, "the thumb jumps to the pointer");
        list.release();
        let short = Shape::plain(3);
        let mut fits = seated(&short, 300.0, 0.0);
        assert!(!fits.press(right - 5.0, 60.0), "no thumb, no strip");
        assert_eq!(fits.row_at(&short, right - 5.0, 60.0), Some(0));
    }

    #[test]
    fn the_bar_shows_while_pointed_and_for_a_time_after_a_scroll() {
        let shape = Shape::plain(40);
        let mut list = seated(&shape, 300.0, 0.0);
        let now = Instant::now();
        assert!(!list.bar.shown(false, now), "at rest");
        assert!(list.point(&shape, Some((200.0, 100.0))));
        assert!(list.bar.shown(false, now), "the pointer over the list");
        assert!(!list.bar.wide(false));
        list.point(&shape, Some((515.0, 100.0)));
        assert!(list.bar.wide(false), "the pointer in the strip");
        list.point(&shape, None);
        list.scroll_by(ROW_H);
        let hides = list.bar_hides_at().expect("a time after a scroll");
        assert!(list.bar.shown(false, Instant::now()));
        assert!(list.end_bar_time(hides), "the bar goes");
        assert_eq!(list.bar_hides_at(), None, "no wake left");
    }

    #[test]
    fn the_pointer_names_its_row_and_none_while_the_thumb_is_held() {
        let shape = Shape::plain(40);
        let mut list = seated(&shape, 300.0, 0.0);
        assert!(list.point(&shape, Some((200.0, 50.0 + 2.5 * ROW_H))));
        assert_eq!(list.pointed(&shape), Some(2));
        assert!(
            !list.point(&shape, Some((210.0, 50.0 + 2.2 * ROW_H))),
            "same row"
        );
        assert!(list.press(515.0, 60.0));
        assert_eq!(list.pointed(&shape), None);
    }
}
