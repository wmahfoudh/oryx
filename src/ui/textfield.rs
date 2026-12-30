//! A single-line text field: buffer, caret and selection, with the
//! manners of every text box: word jumps and word deletion on the
//! editor's own word rules, a click that places the caret, a double
//! click for the word, a triple for everything, a drag for a range. It
//! owns no drawing, no clipboard and no font system, so every site
//! keeps its own appearance and the whole thing stays testable without
//! a display.

use std::ops::Range;
use std::time::Instant;

use winit::keyboard::{Key, NamedKey};

use crate::edit::caret::{
    class_at, class_before, class_run_end, class_run_start, word_char, word_left, word_right,
};
use crate::input::DOUBLE_CLICK;

/// What a key did to the field.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Edit {
    /// Not a field key. The owner should handle it.
    Ignored,
    /// Claimed, and the text is unchanged: a caret or selection move, or a
    /// key with nothing to do such as Backspace at the start. Claimed
    /// matters as much as the reason, since a key reported here must not
    /// reach the global keymap.
    Handled,
    /// Claimed, and the text changed.
    Changed,
}

/// Edits a field remembers for undo; enough for any single line.
const HISTORY: usize = 100;

/// A single line of editable text. The caret is a byte index and always
/// sits on a character boundary; `anchor` holds the fixed end of a
/// selection while the caret is its moving end. Every text change
/// records the prior text and caret, so Ctrl+Z and Ctrl+Shift+Z work in
/// every field.
#[derive(Debug, Default, Clone)]
pub struct TextField {
    text: String,
    caret: usize,
    anchor: Option<usize>,
    last_click: Option<Instant>,
    /// Clicks in the current burst, one to three.
    clicks: u8,
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
}

impl TextField {
    /// A field holding `text`, caret at the end, nothing selected.
    pub fn new(text: impl Into<String>) -> TextField {
        let text = text.into();
        TextField {
            caret: text.len(),
            text,
            anchor: None,
            last_click: None,
            clicks: 0,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The selected byte range, low end first, or None when the selection
    /// is empty.
    pub fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        match anchor.cmp(&self.caret) {
            std::cmp::Ordering::Less => Some(anchor..self.caret),
            std::cmp::Ordering::Greater => Some(self.caret..anchor),
            std::cmp::Ordering::Equal => None,
        }
    }

    pub fn selected_text(&self) -> &str {
        match self.selection() {
            Some(range) => &self.text[range],
            None => "",
        }
    }

    /// The selection counted in characters, as a painter places them
    /// (`LinePlaces::boxes`).
    pub fn selected_chars(&self) -> Option<Range<usize>> {
        let range = self.selection()?;
        let chars = |at: usize| self.text[..at].chars().count();
        Some(chars(range.start)..chars(range.end))
    }

    /// Replaces the content, caret at the end, selection cleared. A
    /// programmatic reset, so the undo history clears with it.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.caret = self.text.len();
        self.anchor = None;
        self.undo.clear();
        self.redo.clear();
    }

    pub fn clear(&mut self) {
        self.set_text(String::new());
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.caret = self.text.len();
    }

    /// Replaces the selection with `text`, or inserts at the caret, and
    /// reports whether anything changed. Control characters are dropped: a
    /// pasted tab or newline would otherwise cross a boundary the field
    /// has no way to render.
    pub fn insert(&mut self, text: &str) -> Edit {
        self.insert_text(text)
    }

    /// Moves the caret to a byte index, snapped back to a character
    /// boundary, and clears the selection.
    pub fn set_caret(&mut self, index: usize) {
        self.caret = self.snap(index);
        self.anchor = None;
    }

    /// Handles one key. The clipboard chords, Enter, Escape and Tab
    /// report `Ignored` so the owner can act on them; every key a text
    /// box answers is claimed here, at the ends of the text included,
    /// so it never reaches the owner's document.
    pub fn key(&mut self, key: &Key, ctrl: bool, shift: bool) -> Edit {
        match key {
            Key::Character(c) if ctrl => {
                if c.eq_ignore_ascii_case("a") {
                    self.select_all();
                    Edit::Handled
                } else if c.eq_ignore_ascii_case("z") {
                    if shift {
                        self.redo()
                    } else {
                        self.undo()
                    }
                } else if c.eq_ignore_ascii_case("y") {
                    self.redo()
                } else {
                    Edit::Ignored
                }
            }
            Key::Character(c) => self.insert_text(c.as_str()),
            Key::Named(NamedKey::Space) => self.insert_text(" "),
            Key::Named(NamedKey::Backspace) if ctrl => self.delete(Step::WordBack),
            Key::Named(NamedKey::Delete) if ctrl => self.delete(Step::WordForward),
            Key::Named(NamedKey::Backspace) => self.delete(Step::Back),
            Key::Named(NamedKey::Delete) => self.delete(Step::Forward),
            // Ctrl with an arrow jumps a word; with Home or End it
            // means the plain key, one line having no farther to go.
            Key::Named(NamedKey::ArrowLeft) if ctrl => self.move_caret(Motion::WordLeft, shift),
            Key::Named(NamedKey::ArrowRight) if ctrl => self.move_caret(Motion::WordRight, shift),
            Key::Named(NamedKey::ArrowLeft) => self.move_caret(Motion::Left, shift),
            Key::Named(NamedKey::ArrowRight) => self.move_caret(Motion::Right, shift),
            Key::Named(NamedKey::Home) => self.move_caret(Motion::Start, shift),
            Key::Named(NamedKey::End) => self.move_caret(Motion::End, shift),
            _ => Edit::Ignored,
        }
    }

    /// Pixel offset of the caret, read from the offsets of the character
    /// boundaries. An owner computes those while drawing, where the font
    /// system is at hand (`Painter::places` on the drawn text), and
    /// keeps them for hit testing, since a click carries no painter. On
    /// right-to-left text they fall from the right, so the field stays
    /// free of the direction as of the fonts.
    pub fn caret_offset(&self, offsets: &[f32]) -> f32 {
        self.offset_of(self.caret, offsets)
    }

    /// Pixel offset of the character boundary at byte `at`. A cache that
    /// does not match the current text answers the end.
    pub fn offset_of(&self, at: usize, offsets: &[f32]) -> f32 {
        let index = self.text[..self.snap(at)].chars().count();
        if offsets.len() != self.text.chars().count() + 1 {
            return offsets.last().copied().unwrap_or(0.0);
        }
        offsets[index]
    }

    /// The byte index whose boundary sits nearest `x`, against offsets from
    /// an earlier `offsets` call. A cache that does not match the current
    /// text is refused and the caret goes to the end.
    pub fn caret_at(&self, x: f32, offsets: &[f32]) -> usize {
        let boundaries: Vec<usize> = self.boundaries().collect();
        if offsets.len() != boundaries.len() {
            return self.text.len();
        }
        let mut best = 0;
        let mut best_distance = f32::INFINITY;
        for (index, offset) in boundaries.iter().zip(offsets) {
            let distance = (offset - x).abs();
            if distance < best_distance {
                best_distance = distance;
                best = *index;
            }
        }
        best
    }

    /// A click at `x`: the caret goes under it; a second click inside
    /// `DOUBLE_CLICK` selects the word there, a third the whole text,
    /// and a fourth starts over.
    pub fn click(&mut self, x: f32, offsets: &[f32], now: Instant) {
        let quick = self
            .last_click
            .is_some_and(|at| now.duration_since(at) < DOUBLE_CLICK);
        self.clicks = if quick { self.clicks % 3 + 1 } else { 1 };
        self.last_click = Some(now);
        let index = self.caret_at(x, offsets);
        match self.clicks {
            2 => self.select_word_at(index),
            3 => self.select_all(),
            _ => self.set_caret(index),
        }
    }

    /// The pointer moved with the button held after a click: the
    /// selection runs from the press to the pointer.
    pub fn drag_to(&mut self, x: f32, offsets: &[f32]) {
        let index = self.caret_at(x, offsets);
        self.anchor.get_or_insert(self.caret);
        self.caret = index;
    }

    /// Selects the run of like characters around a boundary: the word,
    /// the symbols or the gap. A boundary with space on one side takes
    /// the other side's run, so the last letter of a word still means
    /// the word.
    fn select_word_at(&mut self, index: usize) {
        let class = |c: char| {
            if c.is_whitespace() {
                0
            } else if word_char(c) {
                1
            } else {
                2
            }
        };
        let after = class_at(&self.text, index, class);
        let before = class_before(&self.text, index, class);
        let Some(kind) = after
            .filter(|k| *k != 0)
            .or(before.filter(|k| *k != 0))
            .or(after)
            .or(before)
        else {
            return;
        };
        self.anchor = Some(class_run_start(&self.text, index, &kind, class));
        self.caret = class_run_end(&self.text, index, &kind, class);
    }

    /// Every character boundary in order, the text's end last.
    pub fn boundaries(&self) -> impl Iterator<Item = usize> + '_ {
        self.text
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(self.text.len()))
    }

    /// The nearest character boundary at or before `index`, clamped to the
    /// text.
    fn snap(&self, index: usize) -> usize {
        let mut index = index.min(self.text.len());
        while !self.text.is_char_boundary(index) {
            index -= 1;
        }
        index
    }

    fn insert_text(&mut self, text: &str) -> Edit {
        // A field is one line: a line or paragraph separator, which is
        // not a control character, leaves with them.
        let clean: String = text
            .chars()
            .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
            .collect();
        if clean.is_empty() {
            return Edit::Handled;
        }
        let range = self.selection().unwrap_or(self.caret..self.caret);
        self.replace(range, &clean);
        Edit::Changed
    }

    fn delete(&mut self, step: Step) -> Edit {
        if let Some(range) = self.selection() {
            self.replace(range, "");
            return Edit::Changed;
        }
        let caret = self.caret;
        let range = match step {
            Step::Back => self.prev(caret).map(|from| from..caret),
            Step::Forward => self.next(caret).map(|to| caret..to),
            Step::WordBack => (caret > 0).then(|| word_left(&self.text, caret)..caret),
            Step::WordForward => {
                (caret < self.text.len()).then(|| caret..word_right(&self.text, caret))
            }
        };
        match range {
            Some(range) => {
                self.replace(range, "");
                Edit::Changed
            }
            None => Edit::Handled,
        }
    }

    /// Drops the selection, text and caret untouched.
    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    /// Deletes the selection if one stands.
    pub fn delete_selection(&mut self) -> Edit {
        match self.selection() {
            Some(range) => {
                self.replace(range, "");
                Edit::Changed
            }
            None => Edit::Handled,
        }
    }

    /// Restores the state before the last text change. An empty history
    /// reports `Ignored`, so the owner's own undo can answer instead of
    /// the key dying in the field.
    pub fn undo(&mut self) -> Edit {
        match self.undo.pop() {
            Some((text, caret)) => {
                self.redo.push((std::mem::take(&mut self.text), self.caret));
                self.text = text;
                self.caret = caret;
                self.anchor = None;
                Edit::Changed
            }
            None => Edit::Ignored,
        }
    }

    /// Restores the state an undo left, `Ignored` on an empty history
    /// like `undo`.
    pub fn redo(&mut self) -> Edit {
        match self.redo.pop() {
            Some((text, caret)) => {
                self.undo.push((std::mem::take(&mut self.text), self.caret));
                self.text = text;
                self.caret = caret;
                self.anchor = None;
                Edit::Changed
            }
            None => Edit::Ignored,
        }
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        self.undo.push((self.text.clone(), self.caret));
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.text.replace_range(range.clone(), text);
        self.caret = range.start + text.len();
        self.anchor = None;
    }

    fn move_caret(&mut self, motion: Motion, shift: bool) -> Edit {
        // A plain arrow against a selection collapses to the matching edge
        // and goes no further, which is what every text field does.
        if !shift {
            if let Some(range) = self.selection() {
                let edge = match motion {
                    Motion::Left => Some(range.start),
                    Motion::Right => Some(range.end),
                    _ => None,
                };
                if let Some(edge) = edge {
                    self.caret = edge;
                    self.anchor = None;
                    return Edit::Handled;
                }
            }
        }
        let caret = self.caret;
        let target = match motion {
            Motion::Left => self.prev(caret),
            Motion::Right => self.next(caret),
            Motion::WordLeft => (caret > 0).then(|| word_left(&self.text, caret)),
            Motion::WordRight => (caret < self.text.len()).then(|| word_right(&self.text, caret)),
            Motion::Start => Some(0),
            Motion::End => Some(self.text.len()),
        };
        let Some(target) = target else {
            return Edit::Handled;
        };
        if shift {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None;
        }
        self.caret = target;
        Edit::Handled
    }

    fn prev(&self, index: usize) -> Option<usize> {
        self.text[..index]
            .chars()
            .next_back()
            .map(|c| index - c.len_utf8())
    }

    fn next(&self, index: usize) -> Option<usize> {
        self.text[index..]
            .chars()
            .next()
            .map(|c| index + c.len_utf8())
    }
}

enum Step {
    Back,
    Forward,
    WordBack,
    WordForward,
}

enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Start,
    End,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use winit::keyboard::SmolStr;

    fn ch(c: &str) -> Key {
        Key::Character(SmolStr::new(c))
    }

    fn named(k: NamedKey) -> Key {
        Key::Named(k)
    }

    /// Ten pixels per character, so offsets are readable in assertions.
    fn measure(s: &str) -> f32 {
        s.chars().count() as f32 * 10.0
    }

    fn field_at(text: &str, caret: usize) -> TextField {
        let mut f = TextField::new(text);
        f.set_caret(caret);
        f
    }

    /// The offsets of the boundaries as a painter would answer them for
    /// left-to-right text: ten pixels per character, from the left.
    fn offsets(f: &TextField) -> Vec<f32> {
        f.boundaries().map(|at| measure(&f.text()[..at])).collect()
    }

    /// The offsets of right-to-left text fall from the right: the caret
    /// reads its boundary, whatever the direction.
    #[test]
    fn caret_offset_reads_the_boundary_of_its_caret() {
        let f = field_at("hello", 2);
        assert_eq!(f.caret_offset(&offsets(&f)), 20.0);
        let falling = [50.0, 40.0, 30.0, 20.0, 10.0, 0.0];
        assert_eq!(f.caret_offset(&falling), 30.0);
        assert_eq!(f.offset_of(5, &falling), 0.0, "the end at the left");
        assert_eq!(f.offset_of(0, &falling), 50.0, "the start at the right");
        assert_eq!(
            f.offset_of(2, &[0.0, 10.0]),
            10.0,
            "a stale cache answers its end"
        );
    }

    /// A painter places characters, and a Hebrew letter is two bytes.
    #[test]
    fn the_selection_is_counted_in_characters_for_a_painter() {
        let mut f = field_at("abc אבג def", 2);
        assert_eq!(f.selected_chars(), None);
        for _ in 0..3 {
            f.key(&named(NamedKey::ArrowRight), false, true);
        }
        assert_eq!(f.selection(), Some(2..6));
        assert_eq!(f.selected_chars(), Some(2..5));
    }

    #[test]
    fn ctrl_arrows_jump_words_and_ctrl_home_and_end_reach_the_ends() {
        let mut f = field_at("hello big world", 7);
        assert_eq!(
            f.key(&named(NamedKey::ArrowLeft), true, false),
            Edit::Handled
        );
        assert_eq!(f.caret(), 6, "back to the start of big");
        assert_eq!(
            f.key(&named(NamedKey::ArrowLeft), true, false),
            Edit::Handled
        );
        assert_eq!(f.caret(), 0);
        assert_eq!(
            f.key(&named(NamedKey::ArrowLeft), true, false),
            Edit::Handled
        );
        assert_eq!(f.caret(), 0, "claimed at the start, so nothing leaks");
        assert_eq!(
            f.key(&named(NamedKey::ArrowRight), true, false),
            Edit::Handled
        );
        assert_eq!(f.caret(), 5, "to the end of hello");
        assert_eq!(f.key(&named(NamedKey::End), true, false), Edit::Handled);
        assert_eq!(f.caret(), 15);
        assert_eq!(f.key(&named(NamedKey::Home), true, false), Edit::Handled);
        assert_eq!(f.caret(), 0);
        assert_eq!(f.selection(), None);
    }

    #[test]
    fn ctrl_shift_arrows_and_ends_select_words() {
        let mut f = field_at("hello big world", 6);
        assert_eq!(
            f.key(&named(NamedKey::ArrowRight), true, true),
            Edit::Handled
        );
        assert_eq!(f.selected_text(), "big");
        assert_eq!(
            f.key(&named(NamedKey::ArrowRight), true, true),
            Edit::Handled
        );
        assert_eq!(f.selected_text(), "big world");
        assert_eq!(
            f.key(&named(NamedKey::ArrowLeft), true, true),
            Edit::Handled
        );
        assert_eq!(f.selected_text(), "big ");
        let mut g = field_at("hello big world", 9);
        g.key(&named(NamedKey::Home), true, true);
        assert_eq!(g.selected_text(), "hello big");
        g.key(&named(NamedKey::End), true, true);
        assert_eq!(g.selected_text(), " world", "the anchor stays");
    }

    #[test]
    fn ctrl_backspace_removes_a_joined_emoji_whole() {
        let mut f = field_at("x \u{1f469}\u{200d}\u{1f4bb}", 13);
        assert_eq!(
            f.key(&named(NamedKey::Backspace), true, false),
            Edit::Changed
        );
        assert_eq!(f.text(), "x ", "no joiner left behind");
        let mut g = field_at("\u{1f469}\u{200d}\u{1f4bb} x", 0);
        assert_eq!(g.key(&named(NamedKey::Delete), true, false), Edit::Changed);
        assert_eq!(g.text(), " x");
    }

    #[test]
    fn ctrl_backspace_and_ctrl_delete_remove_a_word() {
        let mut f = field_at("hello big world", 9);
        assert_eq!(
            f.key(&named(NamedKey::Backspace), true, false),
            Edit::Changed
        );
        assert_eq!(f.text(), "hello  world");
        assert_eq!(f.caret(), 6);
        assert_eq!(f.key(&named(NamedKey::Delete), true, false), Edit::Changed);
        assert_eq!(f.text(), "hello ");
        assert_eq!(f.caret(), 6);
        assert_eq!(
            f.key(&named(NamedKey::Delete), true, false),
            Edit::Handled,
            "nothing after"
        );
        let mut g = field_at("ab", 0);
        assert_eq!(
            g.key(&named(NamedKey::Backspace), true, false),
            Edit::Handled,
            "nothing before"
        );
        let mut h = TextField::new("hello world");
        h.select_all();
        assert_eq!(
            h.key(&named(NamedKey::Backspace), true, false),
            Edit::Changed
        );
        assert_eq!(h.text(), "", "a selection goes whole, word or not");
    }

    #[test]
    fn ctrl_y_redoes_like_ctrl_shift_z() {
        let mut f = field_at("ab", 2);
        f.key(&ch("c"), false, false);
        assert_eq!(f.key(&ch("z"), true, false), Edit::Changed);
        assert_eq!(f.key(&ch("y"), true, false), Edit::Changed);
        assert_eq!(f.text(), "abc");
        assert_eq!(
            f.key(&ch("y"), true, false),
            Edit::Ignored,
            "nothing left to redo"
        );
    }

    #[test]
    fn a_drag_selects_from_the_press() {
        let mut f = TextField::new("hello world");
        let at = offsets(&f);
        f.click(21.0, &at, Instant::now());
        f.drag_to(71.0, &at);
        assert_eq!(f.selected_text(), "llo w");
        assert_eq!(f.caret(), 7);
        f.drag_to(1.0, &at);
        assert_eq!(f.selected_text(), "he", "back past the press");
        assert_eq!(f.caret(), 0);
        f.drag_to(21.0, &at);
        assert_eq!(f.selection(), None, "back on the press: nothing");
    }

    #[test]
    fn clear_selection_keeps_text_and_caret() {
        let mut f = TextField::new("hello");
        f.select_all();
        f.clear_selection();
        assert_eq!(f.selection(), None);
        assert_eq!(f.text(), "hello");
        assert_eq!(f.caret(), 5);
    }

    #[test]
    fn undo_restores_text_and_caret_and_redo_returns() {
        let mut f = field_at("ab", 2);
        assert_eq!(f.key(&ch("c"), false, false), Edit::Changed);
        assert_eq!(f.text(), "abc");
        assert_eq!(f.key(&ch("z"), true, false), Edit::Changed);
        assert_eq!(f.text(), "ab");
        assert_eq!(f.caret(), 2);
        assert_eq!(f.key(&ch("z"), true, true), Edit::Changed);
        assert_eq!(f.text(), "abc");
        assert_eq!(f.caret(), 3);
    }

    #[test]
    fn undo_with_no_history_is_not_claimed() {
        let mut f = field_at("ab", 2);
        assert_eq!(f.key(&ch("z"), true, false), Edit::Ignored);
        assert_eq!(f.text(), "ab");
    }

    #[test]
    fn a_paste_undoes_as_one_unit() {
        let mut f = TextField::new("");
        assert_eq!(f.insert("hello"), Edit::Changed);
        assert_eq!(f.key(&ch("z"), true, false), Edit::Changed);
        assert_eq!(f.text(), "");
    }

    #[test]
    fn a_new_edit_clears_the_redo_stack() {
        let mut f = field_at("ab", 2);
        f.key(&ch("c"), false, false);
        f.key(&ch("z"), true, false);
        f.key(&ch("d"), false, false);
        assert_eq!(f.text(), "abd");
        assert_eq!(f.key(&ch("z"), true, true), Edit::Ignored);
        assert_eq!(f.text(), "abd");
    }

    #[test]
    fn set_text_resets_the_history() {
        let mut f = field_at("ab", 2);
        f.key(&ch("c"), false, false);
        f.set_text("fresh");
        assert_eq!(f.key(&ch("z"), true, false), Edit::Ignored);
        assert_eq!(f.text(), "fresh");
    }

    #[test]
    fn delete_selection_removes_it_and_undo_brings_it_back() {
        let mut f = TextField::new("hello");
        f.select_all();
        assert_eq!(f.delete_selection(), Edit::Changed);
        assert_eq!(f.text(), "");
        assert_eq!(f.delete_selection(), Edit::Handled);
        assert_eq!(f.key(&ch("z"), true, false), Edit::Changed);
        assert_eq!(f.text(), "hello");
    }

    #[test]
    fn typing_inserts_at_the_caret() {
        let mut f = field_at("hello", 2);
        assert_eq!(f.key(&ch("X"), false, false), Edit::Changed);
        assert_eq!(f.text(), "heXllo");
        assert_eq!(f.caret(), 3);
    }

    #[test]
    fn space_arrives_as_a_named_key_and_still_types() {
        let mut f = field_at("ab", 1);
        assert_eq!(f.key(&named(NamedKey::Space), false, false), Edit::Changed);
        assert_eq!(f.text(), "a b");
        assert_eq!(f.caret(), 2);
    }

    #[test]
    fn typing_replaces_the_selection() {
        let mut f = TextField::new("hello");
        f.select_all();
        assert_eq!(f.key(&ch("z"), false, false), Edit::Changed);
        assert_eq!(f.text(), "z");
        assert_eq!(f.caret(), 1);
        assert_eq!(f.selection(), None);
    }

    #[test]
    fn backspace_removes_the_character_before_the_caret() {
        let mut f = field_at("hello", 3);
        assert_eq!(
            f.key(&named(NamedKey::Backspace), false, false),
            Edit::Changed
        );
        assert_eq!(f.text(), "helo");
        assert_eq!(f.caret(), 2);
    }

    #[test]
    fn backspace_at_the_start_is_claimed_but_changes_nothing() {
        let mut f = field_at("hello", 0);
        assert_eq!(
            f.key(&named(NamedKey::Backspace), false, false),
            Edit::Handled,
            "claimed, so it never reaches the global keymap"
        );
        assert_eq!(f.text(), "hello");
    }

    #[test]
    fn backspace_and_delete_remove_a_selection_and_nothing_else() {
        let mut f = TextField::new("hello");
        f.set_caret(1);
        f.key(&named(NamedKey::ArrowRight), false, true);
        f.key(&named(NamedKey::ArrowRight), false, true);
        assert_eq!(f.selected_text(), "el");
        assert_eq!(
            f.key(&named(NamedKey::Backspace), false, false),
            Edit::Changed
        );
        assert_eq!(f.text(), "hlo");
        assert_eq!(f.caret(), 1);
        assert_eq!(f.selection(), None);

        let mut g = TextField::new("hello");
        g.select_all();
        assert_eq!(g.key(&named(NamedKey::Delete), false, false), Edit::Changed);
        assert_eq!(g.text(), "");
    }

    #[test]
    fn delete_removes_the_character_after_the_caret_and_stops_at_the_end() {
        let mut f = field_at("hello", 4);
        assert_eq!(f.key(&named(NamedKey::Delete), false, false), Edit::Changed);
        assert_eq!(f.text(), "hell");
        assert_eq!(f.key(&named(NamedKey::Delete), false, false), Edit::Handled);
        assert_eq!(f.text(), "hell");
    }

    #[test]
    fn arrows_step_whole_characters_over_multibyte_text() {
        // 'é' is two bytes, '🦌' is four.
        let mut f = field_at("é🦌e", 0);
        f.key(&named(NamedKey::ArrowRight), false, false);
        assert_eq!(f.caret(), 2);
        f.key(&named(NamedKey::ArrowRight), false, false);
        assert_eq!(f.caret(), 6);
        f.key(&named(NamedKey::ArrowLeft), false, false);
        assert_eq!(f.caret(), 2);
        assert!(f.text().is_char_boundary(f.caret()));
    }

    #[test]
    fn arrows_clamp_at_both_ends() {
        let mut f = field_at("ab", 0);
        assert_eq!(
            f.key(&named(NamedKey::ArrowLeft), false, false),
            Edit::Handled
        );
        assert_eq!(f.caret(), 0);
        f.set_caret(2);
        assert_eq!(
            f.key(&named(NamedKey::ArrowRight), false, false),
            Edit::Handled
        );
        assert_eq!(f.caret(), 2);
    }

    #[test]
    fn a_plain_arrow_collapses_a_selection_to_the_matching_edge() {
        let mut f = TextField::new("hello");
        f.select_all();
        assert_eq!(
            f.key(&named(NamedKey::ArrowLeft), false, false),
            Edit::Handled
        );
        assert_eq!(f.caret(), 0, "left collapses to the start");
        assert_eq!(f.selection(), None);

        let mut g = TextField::new("hello");
        g.select_all();
        g.key(&named(NamedKey::ArrowRight), false, false);
        assert_eq!(g.caret(), 5, "right collapses to the end");
        assert_eq!(g.selection(), None);
    }

    #[test]
    fn shift_arrows_extend_and_shrink_the_selection() {
        let mut f = field_at("hello", 2);
        assert_eq!(
            f.key(&named(NamedKey::ArrowRight), false, true),
            Edit::Handled
        );
        assert_eq!(f.selection(), Some(2..3));
        f.key(&named(NamedKey::ArrowRight), false, true);
        assert_eq!(f.selected_text(), "ll");
        f.key(&named(NamedKey::ArrowLeft), false, true);
        assert_eq!(f.selected_text(), "l");
        f.key(&named(NamedKey::ArrowLeft), false, true);
        assert_eq!(
            f.selection(),
            None,
            "back at the anchor nothing is selected"
        );
    }

    #[test]
    fn home_and_end_move_the_caret_and_shift_selects_to_them() {
        let mut f = field_at("hello", 2);
        assert_eq!(f.key(&named(NamedKey::Home), false, false), Edit::Handled);
        assert_eq!(f.caret(), 0);
        assert_eq!(f.key(&named(NamedKey::End), false, false), Edit::Handled);
        assert_eq!(f.caret(), 5);

        let mut g = field_at("hello", 2);
        g.key(&named(NamedKey::Home), false, true);
        assert_eq!(g.selected_text(), "he");
        g.key(&named(NamedKey::End), false, true);
        assert_eq!(g.selected_text(), "llo");
    }

    #[test]
    fn ctrl_a_selects_everything() {
        let mut f = field_at("hello", 2);
        assert_eq!(f.key(&ch("a"), true, false), Edit::Handled);
        assert_eq!(f.selected_text(), "hello");
        assert_eq!(f.key(&ch("A"), true, false), Edit::Handled, "case ignored");
    }

    #[test]
    fn other_ctrl_chords_are_left_to_the_owner() {
        let mut f = field_at("hello", 2);
        for c in ["c", "v", "x"] {
            assert_eq!(f.key(&ch(c), true, false), Edit::Ignored, "ctrl+{c}");
        }
        assert_eq!(f.text(), "hello", "no ctrl chord types a character");
    }

    #[test]
    fn enter_and_escape_are_left_to_the_owner() {
        let mut f = field_at("hello", 2);
        assert_eq!(f.key(&named(NamedKey::Enter), false, false), Edit::Ignored);
        assert_eq!(f.key(&named(NamedKey::Escape), false, false), Edit::Ignored);
    }

    #[test]
    fn insert_strips_control_characters() {
        let mut f = TextField::new("");
        f.insert("a\tb\nc");
        assert_eq!(f.text(), "abc");
        assert_eq!(f.caret(), 3);
    }

    /// A line or paragraph separator is not a control character, and a
    /// field is one line: the text library asserts the direction of
    /// each paragraph against the first, so a pasted one would panic.
    #[test]
    fn insert_strips_line_and_paragraph_separators() {
        let mut f = TextField::new("");
        f.insert("a\u{2028}b\u{2029}c");
        assert_eq!(f.text(), "abc");
        assert_eq!(f.caret(), 3);
    }

    #[test]
    fn insert_replaces_a_selection() {
        let mut f = TextField::new("hello");
        f.select_all();
        f.insert("#1a1b26");
        assert_eq!(f.text(), "#1a1b26");
        assert_eq!(f.selection(), None);
    }

    #[test]
    fn set_caret_snaps_to_a_character_boundary() {
        let mut f = TextField::new("é🦌");
        f.set_caret(1);
        assert_eq!(f.caret(), 0, "inside 'é' snaps back");
        f.set_caret(4);
        assert_eq!(f.caret(), 2, "inside the emoji snaps back");
        f.set_caret(99);
        assert_eq!(f.caret(), 6, "past the end clamps");
    }

    #[test]
    fn caret_offset_measures_the_text_before_the_caret() {
        let f = field_at("hello", 2);
        assert_eq!(f.caret_offset(&offsets(&f)), 20.0);
        let whole = TextField::new("hello");
        assert_eq!(whole.caret_offset(&offsets(&whole)), 50.0);
    }

    #[test]
    fn caret_at_finds_the_nearest_boundary_and_clamps() {
        let f = TextField::new("hello");
        let at = offsets(&f);
        assert_eq!(at, vec![0.0, 10.0, 20.0, 30.0, 40.0, 50.0]);
        assert_eq!(f.caret_at(0.0, &at), 0);
        assert_eq!(f.caret_at(-30.0, &at), 0, "before the start");
        assert_eq!(f.caret_at(21.0, &at), 2, "just past the second gap");
        assert_eq!(f.caret_at(26.0, &at), 3, "nearer the third gap");
        assert_eq!(f.caret_at(999.0, &at), 5, "past the end");
    }

    #[test]
    fn caret_at_round_trips_through_caret_offset() {
        let text = "h\u{e9}llo\u{1F98C}";
        let f = TextField::new(text);
        let at = offsets(&f);
        for (index, _) in text.char_indices().chain([(text.len(), ' ')]) {
            let mut probe = TextField::new(text);
            probe.set_caret(index);
            let x = probe.caret_offset(&at);
            assert_eq!(f.caret_at(x, &at), index, "at byte {index}");
        }
    }

    #[test]
    fn a_stale_offset_cache_is_refused() {
        let f = TextField::new("hello");
        assert_eq!(
            f.caret_at(10.0, &[]),
            5,
            "no cache puts the caret at the end"
        );
        assert_eq!(
            f.caret_at(10.0, &[0.0, 10.0]),
            5,
            "a wrong length is refused"
        );
    }

    #[test]
    fn a_click_places_the_caret_a_second_selects_the_word_a_third_everything() {
        let mut f = TextField::new("hello big world");
        let at = offsets(&f);
        let start = Instant::now();
        f.click(71.0, &at, start);
        assert_eq!(f.caret(), 7);
        assert_eq!(f.selection(), None);
        f.click(71.0, &at, start + Duration::from_millis(100));
        assert_eq!(f.selected_text(), "big", "the word under the pointer");
        f.click(71.0, &at, start + Duration::from_millis(200));
        assert_eq!(f.selected_text(), "hello big world", "the whole text");
        f.click(71.0, &at, start + Duration::from_millis(300));
        assert_eq!(f.selection(), None, "a fourth click starts over");
        assert_eq!(f.caret(), 7);

        let mut g = TextField::new("hello");
        let at = offsets(&g);
        g.click(21.0, &at, start);
        g.click(41.0, &at, start + Duration::from_millis(900));
        assert_eq!(g.selection(), None, "too slow to be a double click");
        assert_eq!(g.caret(), 4);

        let mut h = TextField::new("hello world");
        let at = offsets(&h);
        h.click(51.0, &at, start);
        h.click(51.0, &at, start + Duration::from_millis(100));
        assert_eq!(
            h.selected_text(),
            "hello",
            "on a word's last letter, its boundary still means the word"
        );

        let mut s = TextField::new("a  b");
        let at = offsets(&s);
        s.click(20.0, &at, start);
        s.click(20.0, &at, start + Duration::from_millis(100));
        assert_eq!(s.selected_text(), "  ", "between words, the gap");
    }
}
