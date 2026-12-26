//! The unsaved-changes confirm: the one modal, guarding quit, reload,
//! open and the new file or note while edits are unsaved. The focus
//! starts on Save; the arrows move it, and Enter or Space runs the
//! focused answer, so a plain Enter saves and proceeds. S saves, D
//! discards and Escape keeps editing wherever the focus is; a click
//! runs an answer and a click outside keeps editing. Every other key is
//! spent, since a modal owns the keyboard. A press in the time of a
//! double click after the question opens answers nothing: it is the
//! second press of the double click that opened it.
//!
//! A launch that finds a note an earlier Oryx left behind asks through
//! the same modal under other words (`Pending::Recover`): R recovers,
//! D discards, and Escape or a click outside is "not now", which keeps
//! the note for the next launch.

use std::time::Instant;

use winit::keyboard::{Key, NamedKey};

use crate::input::DOUBLE_CLICK;
use crate::paint::painter::Painter;
use crate::style::fonts::{BODY_FAMILY, CODE_FAMILY};
use crate::style::theme::Theme;
use crate::ui::icons::Sign;
use crate::ui::overlay::{self, inside, secondary};
use crate::ui::parts::{self, Hint, Pill, INSET, MARGIN, PANEL_W, ROW_H, TEXT};

/// What the guarded action was, carried by the modal until an answer
/// decides. An open remembers whether it reroots the sidebar.
#[derive(Debug, Clone, PartialEq)]
pub enum Pending {
    Quit,
    Reload,
    /// A reload after the document's remote images are dropped from
    /// the fetch cache.
    Refetch,
    Open(std::path::PathBuf, bool),
    New,
    /// A fresh untitled note over the open file's unsaved edits.
    Note,
    /// Not a guard: the question a launch asks when an earlier Oryx
    /// left a note behind. The same three rows under other words: the
    /// first answer (`Decision::Save`, key R) recovers the note, Discard
    /// deletes it, and Cancel is "not now", which destroys nothing.
    Recover,
}

/// The user's decision on the modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Save the edits, then run the pending action.
    Save,
    /// Drop the edits, then run the pending action.
    Discard,
    /// Keep editing; the pending action dies.
    Cancel,
    /// The modal holds; the key is spent.
    Hold,
}

/// Resolves one direct key against the unsaved-changes question,
/// whatever the focus: S saves, D discards, Escape keeps editing.
pub fn decide(key: &Key) -> Decision {
    decide_with(key, "s")
}

/// The same with the first answer's letter named: S, or R on the
/// recovery question.
fn decide_with(key: &Key, first: &str) -> Decision {
    match key {
        Key::Named(NamedKey::Escape) => Decision::Cancel,
        Key::Character(c) if c.eq_ignore_ascii_case(first) => Decision::Save,
        Key::Character(c) if c.eq_ignore_ascii_case("d") => Decision::Discard,
        _ => Decision::Hold,
    }
}

const NAME_SIZE: f32 = 13.0;
/// The title's box starts this far under the panel's top.
const TITLE_Y: f32 = 2.0;
/// The line under the title, with its sign: its top and its height.
const NAME_Y: f32 = 38.0;
const NAME_H: f32 = 18.0;
const SIGN: f32 = 12.0;
const SIGN_GAP: f32 = 6.0;
/// The top of the first row, and the air under the last one.
const ROWS_Y: f32 = 66.0;
const ROWS_AIR: f32 = 8.0;
/// The frame of a row's key, one width so the labels align, then the
/// air before the label.
const KEY_W: f32 = 34.0;
const KEY_GAP: f32 = 12.0;
/// The row of Discard, whose mark is red.
const DISCARD: usize = 1;
const HINTS: [Hint; 2] = [("Enter", "Choose"), ("\u{2191} \u{2193}", "Move")];

type Rect = (f32, f32, f32, f32);

/// The three answers in row order.
const ANSWERS: [Decision; 3] = [Decision::Save, Decision::Discard, Decision::Cancel];

/// The modal's state: what it guards, the file it names (or the
/// recovery question's line), the focused
/// answer, the answer under the mouse, the rectangles of the last
/// draw for the mouse, and when the question opened.
pub struct Confirm {
    pending: Pending,
    name: String,
    opened: Instant,
    focus: usize,
    hover: Option<usize>,
    panel: Rect,
    rows: [Rect; 3],
    keys: [Rect; 3],
}

impl Confirm {
    /// A fresh modal over `pending`, naming the file the edits belong
    /// to; the focus starts on Save.
    pub fn new(pending: Pending, name: String) -> Confirm {
        Confirm {
            pending,
            name,
            opened: Instant::now(),
            focus: 0,
            hover: None,
            panel: (0.0, 0.0, 0.0, 0.0),
            rows: [(0.0, 0.0, 0.0, 0.0); 3],
            keys: [(0.0, 0.0, 0.0, 0.0); 3],
        }
    }

    /// The guarded action, once an answer lets it run.
    pub fn into_pending(self) -> Pending {
        self.pending
    }

    pub fn focus(&self) -> usize {
        self.focus
    }

    pub fn hover(&self) -> Option<usize> {
        self.hover
    }

    /// The three row rectangles of the last draw, in row order.
    pub fn rows(&self) -> [Rect; 3] {
        self.rows
    }

    /// The panel rectangle of the last draw.
    pub fn panel(&self) -> Rect {
        self.panel
    }

    /// The three keycap rectangles of the last draw, in row order.
    pub fn keys(&self) -> [Rect; 3] {
        self.keys
    }

    /// Whether this is the launch's recovery question.
    pub fn is_recovery(&self) -> bool {
        self.pending == Pending::Recover
    }

    /// The header's title.
    pub fn title(&self) -> &'static str {
        if self.is_recovery() {
            "Unsaved note"
        } else {
            "Unsaved changes"
        }
    }

    /// The three keycaps in row order; the first answer's key is R on
    /// the recovery question, S everywhere else.
    pub fn key_names(&self) -> [&'static str; 3] {
        [self.first_key(), "D", "Esc"]
    }

    fn first_key(&self) -> &'static str {
        if self.is_recovery() {
            "R"
        } else {
            "S"
        }
    }

    /// The three labels: the first names what follows the save.
    pub fn labels(&self) -> [&'static str; 3] {
        let save = match self.pending {
            Pending::Recover => return ["Recover the note", "Discard it", "Not now"],
            Pending::Quit => "Save and quit",
            Pending::Reload | Pending::Refetch => "Save and reload",
            Pending::Open(..) => "Save and open",
            Pending::New => "Save and start a new file",
            Pending::Note => "Save and start a note",
        };
        [save, "Discard changes", "Keep editing"]
    }

    /// One key: the arrows move the focus, Enter and Space run the
    /// focused answer, and the direct keys answer whatever the focus.
    pub fn key(&mut self, key: &Key) -> Decision {
        match key {
            Key::Named(NamedKey::ArrowDown) => {
                self.focus = (self.focus + 1).min(ANSWERS.len() - 1);
                Decision::Hold
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.focus = self.focus.saturating_sub(1);
                Decision::Hold
            }
            Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) => ANSWERS[self.focus],
            _ => decide_with(key, self.first_key()),
        }
    }

    /// Records the answer under the mouse at window coordinates, none
    /// with the mouse out of the window. Reports whether it changed, so
    /// the caller redraws only then.
    pub fn hover_at(&mut self, at: Option<(f32, f32)>) -> bool {
        let hover = at.and_then(|(x, y)| self.rows.iter().position(|r| inside(*r, x, y)));
        let changed = hover != self.hover;
        self.hover = hover;
        changed
    }

    /// A press at window coordinates, now (`press`).
    pub fn click(&mut self, x: f32, y: f32) -> Decision {
        self.press(x, y, Instant::now())
    }

    /// A press at window coordinates, at `now`: an answer's row runs
    /// it, the rest of the panel holds, outside the panel keeps
    /// editing.
    ///
    /// A press in the time of a double click after the question opened
    /// holds, wherever it falls. A double click on a file in the
    /// sidebar opens the question with its first press, and the second
    /// one comes at the same place: outside the panel it would keep
    /// editing with the question never seen, and where the sidebar
    /// reaches under the panel it would run the answer drawn there,
    /// "Discard changes" among them.
    fn press(&mut self, x: f32, y: f32, now: Instant) -> Decision {
        if now.saturating_duration_since(self.opened) < DOUBLE_CLICK {
            return Decision::Hold;
        }
        if let Some(index) = self.rows.iter().position(|r| inside(*r, x, y)) {
            return ANSWERS[index];
        }
        if inside(self.panel, x, y) {
            Decision::Hold
        } else {
            Decision::Cancel
        }
    }

    /// The modal over a dimmed page, centered in the window: the
    /// title, the line that names the file, the three answers, then
    /// the keys. The focused answer has the sidebar's pill, the one
    /// under the mouse its hover. Discard is red: the letter of its
    /// key, and its pill and its label while it has the focus.
    pub fn draw(&mut self, painter: &mut Painter, theme: &Theme, width: f32, height: f32) {
        let ui = &theme.ui;
        let fg = ui.overlay_fg;
        let w = PANEL_W.min(width - 40.0).max(0.0);
        let room = (w - 2.0 * MARGIN).max(0.0);
        let lines = parts::hint_lines(painter, &HINTS, room);
        let rule_y = ROWS_Y + 3.0 * ROW_H + ROWS_AIR;
        let h = rule_y + parts::keys_footer_h(lines);
        let x = ((width - w) / 2.0).floor();
        let y = ((height - h) / 2.0).floor();
        self.panel = (x, y, w, h);
        painter.fill(0.0, 0.0, width, height, 0.0, overlay::SCRIM);
        parts::frame(painter, theme, self.panel);
        let title = parts::fitted_title(painter, self.title(), room);
        parts::title(painter, theme, x, y + TITLE_Y, &title);
        if !self.name.is_empty() {
            // A file's name reads in the code face; the recovery
            // question's line is a sentence.
            let (sign, family) = if self.is_recovery() {
                (Sign::Question, BODY_FAMILY)
            } else {
                (Sign::Document, CODE_FAMILY)
            };
            let line_y = y + NAME_Y;
            let dim = secondary(fg);
            let sign_y = line_y + (NAME_H - SIGN) / 2.0;
            parts::sign(painter, sign, x + MARGIN, sign_y, SIGN, dim);
            let taken = SIGN + SIGN_GAP;
            let name = parts::fit(&self.name, room - taken, |text| {
                painter.advances(text, family, NAME_SIZE, 400)
            });
            let top = parts::centered_top_in(painter, family, line_y, NAME_H, NAME_SIZE, 400);
            let left = x + MARGIN + taken;
            painter.text(left, top, &name, family, NAME_SIZE, 400, dim);
        }
        let labels = self.labels();
        let key_names = self.key_names();
        for (index, key) in key_names.iter().enumerate() {
            let ry = y + ROWS_Y + index as f32 * ROW_H;
            self.rows[index] = (x + INSET, ry, (w - 2.0 * INSET).max(0.0), ROW_H);
            let focused = index == self.focus;
            let tone = if index == DISCARD {
                theme.alerts.caution
            } else {
                ui.sidebar_dir
            };
            if focused {
                parts::pill(painter, x, ry, w, Pill::Current(tone));
            } else if self.hover == Some(index) {
                parts::pill(painter, x, ry, w, Pill::Pointed(fg));
            }
            let (kx, ky) = (x + MARGIN, ry + (ROW_H - parts::CAP_H) / 2.0);
            self.keys[index] = (kx, ky, KEY_W, parts::CAP_H);
            let ink = if index == DISCARD { tone } else { fg };
            parts::key_cap_in(painter, kx, ky, KEY_W, key, fg, ink);
            let color = if focused {
                parts::current_text(tone, fg, ui.overlay_bg)
            } else {
                fg
            };
            let label_x = kx + KEY_W + KEY_GAP;
            let label_room = (x + w - MARGIN - label_x).max(0.0);
            let label = parts::truncated(painter, labels[index], BODY_FAMILY, label_room);
            let label_y = parts::centered_top(painter, ry, ROW_H, TEXT, 400);
            painter.text(label_x, label_y, &label, BODY_FAMILY, TEXT, 400, color);
        }
        parts::rule(painter, theme, x, y + rule_y, w);
        parts::keys_footer(painter, x, y + rule_y, room, &HINTS, fg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_answers_by_the_place_of_the_key() {
        use winit::keyboard::{KeyCode, PhysicalKey};
        // On a Cyrillic layout the key at D types a Cyrillic letter: the
        // dialog reads the key's place, as the shortcuts do.
        let latin = |typed: &str, code: KeyCode| {
            crate::input::keymap::latin_key(&Key::Character(typed.into()), PhysicalKey::Code(code))
        };
        assert_eq!(
            decide_with(&latin("\u{432}", KeyCode::KeyD), "s"),
            Decision::Discard
        );
        assert_eq!(
            decide_with(&latin("\u{44b}", KeyCode::KeyS), "s"),
            Decision::Save
        );
        assert_eq!(
            decide_with(&latin("\u{44b}", KeyCode::KeyS), "r"),
            Decision::Hold
        );
    }
    use crate::paint::painter::Painter;
    use crate::style::fonts::FontStore;
    use crate::style::theme::Theme;
    use tiny_skia::Pixmap;

    fn confirm() -> Confirm {
        Confirm::new(Pending::Quit, "README.md".to_string())
    }

    /// Draws the dialog on a 700 by 500 canvas and returns the pixels.
    fn drawn(confirm: &mut Confirm, fonts: &mut FontStore, theme: &Theme) -> Pixmap {
        let mut pixmap = Pixmap::new(700, 500).unwrap();
        let mut painter = Painter::new(&mut pixmap, fonts, None, 1.0);
        confirm.draw(&mut painter, theme, 700.0, 500.0);
        pixmap
    }

    fn center(rect: (f32, f32, f32, f32)) -> (f32, f32) {
        (rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0)
    }

    #[test]
    fn the_three_answers_resolve() {
        let mut c = confirm();
        assert_eq!(c.key(&Key::Named(NamedKey::Enter)), Decision::Save);
        assert_eq!(decide(&Key::Character("s".into())), Decision::Save);
        assert_eq!(decide(&Key::Character("S".into())), Decision::Save);
        assert_eq!(decide(&Key::Character("d".into())), Decision::Discard);
        assert_eq!(
            decide(&Key::Character("D".into())),
            Decision::Discard,
            "shift makes no difference"
        );
        assert_eq!(decide(&Key::Named(NamedKey::Escape)), Decision::Cancel);
    }

    #[test]
    fn the_recovery_question_has_its_own_words_and_keys() {
        let line = "A note from your last session was not saved.";
        let mut c = Confirm::new(Pending::Recover, line.to_string());
        assert!(c.is_recovery());
        assert!(!confirm().is_recovery());
        assert_eq!(c.title(), "Unsaved note");
        assert_eq!(confirm().title(), "Unsaved changes");
        assert_eq!(c.labels(), ["Recover the note", "Discard it", "Not now"]);
        assert_eq!(c.key_names(), ["R", "D", "Esc"]);
        assert_eq!(confirm().key_names(), ["S", "D", "Esc"]);
        assert_eq!(
            c.key(&Key::Named(NamedKey::Enter)),
            Decision::Save,
            "the focus starts on Recover"
        );
        assert_eq!(c.key(&Key::Character("r".into())), Decision::Save);
        assert_eq!(c.key(&Key::Character("R".into())), Decision::Save);
        assert_eq!(c.key(&Key::Character("d".into())), Decision::Discard);
        assert_eq!(c.key(&Key::Named(NamedKey::Escape)), Decision::Cancel);
        assert_eq!(
            c.key(&Key::Character("s".into())),
            Decision::Hold,
            "S belongs to the save question"
        );
        assert_eq!(
            confirm().key(&Key::Character("r".into())),
            Decision::Hold,
            "and R to this one"
        );
    }

    #[test]
    fn every_other_key_is_spent_by_the_modal() {
        assert_eq!(decide(&Key::Character("x".into())), Decision::Hold);
        assert_eq!(decide(&Key::Named(NamedKey::Space)), Decision::Hold);
        assert_eq!(decide(&Key::Named(NamedKey::F5)), Decision::Hold);
        let mut c = confirm();
        assert_eq!(c.key(&Key::Character("x".into())), Decision::Hold);
        assert_eq!(c.key(&Key::Named(NamedKey::F5)), Decision::Hold);
    }

    #[test]
    fn the_focus_moves_with_the_arrows_and_space_runs_it() {
        let mut c = confirm();
        assert_eq!(c.focus(), 0, "Save has the focus at first");
        assert_eq!(c.key(&Key::Named(NamedKey::ArrowDown)), Decision::Hold);
        assert_eq!(c.focus(), 1);
        assert_eq!(c.key(&Key::Named(NamedKey::Space)), Decision::Discard);
        c.key(&Key::Named(NamedKey::ArrowDown));
        c.key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(c.focus(), 2, "the focus stops at the last row");
        assert_eq!(c.key(&Key::Named(NamedKey::Space)), Decision::Cancel);
        for _ in 0..3 {
            c.key(&Key::Named(NamedKey::ArrowUp));
        }
        assert_eq!(c.focus(), 0, "and at the first");
        assert_eq!(c.key(&Key::Named(NamedKey::Space)), Decision::Save);
    }

    /// Enter follows the focus like Space, the way every dialog runs
    /// its highlighted button; D and Escape answer wherever it is.
    #[test]
    fn enter_runs_the_focused_row_and_the_direct_keys_ignore_it() {
        let mut c = confirm();
        c.key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(c.key(&Key::Named(NamedKey::Enter)), Decision::Discard);
        c.key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(c.key(&Key::Named(NamedKey::Enter)), Decision::Cancel);
        assert_eq!(c.key(&Key::Character("s".into())), Decision::Save);
        assert_eq!(c.key(&Key::Character("d".into())), Decision::Discard);
        assert_eq!(c.key(&Key::Named(NamedKey::Escape)), Decision::Cancel);
        assert_eq!(
            decide(&Key::Named(NamedKey::Enter)),
            Decision::Hold,
            "Enter is no direct key: it belongs to the focus"
        );
    }

    #[test]
    fn the_first_row_names_what_follows_the_save() {
        for (pending, label) in [
            (Pending::Quit, "Save and quit"),
            (Pending::Reload, "Save and reload"),
            (Pending::Refetch, "Save and reload"),
            (
                Pending::Open(std::path::PathBuf::from("a.md"), false),
                "Save and open",
            ),
            (Pending::New, "Save and start a new file"),
            (Pending::Note, "Save and start a note"),
        ] {
            let c = Confirm::new(pending, String::new());
            assert_eq!(c.labels(), [label, "Discard changes", "Keep editing"]);
        }
    }

    #[test]
    fn a_click_runs_its_row_and_a_click_outside_keeps_editing() {
        let mut c = confirm();
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        drawn(&mut c, &mut fonts, &theme);
        let rows = c.rows();
        let later = c.opened + DOUBLE_CLICK;
        let (x, y) = center(rows[1]);
        assert_eq!(c.press(x, y, later), Decision::Discard);
        let (x, y) = center(rows[2]);
        assert_eq!(c.press(x, y, later), Decision::Cancel);
        let (x, y) = center(rows[0]);
        assert_eq!(c.press(x, y, later), Decision::Save);
        assert_eq!(
            c.press(2.0, 2.0, later),
            Decision::Cancel,
            "outside keeps editing"
        );
        let (px, py, _, _) = c.panel();
        assert_eq!(
            c.press(px + 10.0, py + 10.0, later),
            Decision::Hold,
            "the header answers nothing"
        );
    }

    /// The second press of the double click that opened the question
    /// answers nothing, on an answer as outside the panel: the question
    /// stays (the hunt of Task 577, claim B6). A double click on a file
    /// in a sidebar 420 wide ran "Discard changes", and one in a
    /// narrower sidebar kept editing with the question never seen.
    #[test]
    fn a_press_in_the_time_of_a_double_click_answers_nothing() {
        let mut c = confirm();
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        drawn(&mut c, &mut fonts, &theme);
        let rows = c.rows();
        let soon = c.opened + DOUBLE_CLICK - std::time::Duration::from_millis(1);
        for (row, answer) in rows.into_iter().zip(ANSWERS) {
            let (x, y) = center(row);
            assert_eq!(c.press(x, y, soon), Decision::Hold, "{answer:?}, soon");
            assert_eq!(
                c.press(x, y, c.opened),
                Decision::Hold,
                "{answer:?}, at once"
            );
            assert_eq!(c.press(x, y, c.opened + DOUBLE_CLICK), answer);
        }
        assert_eq!(c.press(2.0, 2.0, soon), Decision::Hold, "outside, soon");
        assert_eq!(c.press(2.0, 2.0, c.opened + DOUBLE_CLICK), Decision::Cancel);
        // The call of the window reads the clock. The opening is set
        // beside each click: on a busy machine the draw above takes
        // longer than a double click.
        let (x, y) = center(rows[DISCARD]);
        c.opened = Instant::now();
        assert_eq!(c.click(x, y), Decision::Hold, "a click at once");
        c.opened = Instant::now()
            .checked_sub(DOUBLE_CLICK)
            .expect("the clock is past a double click");
        assert_eq!(c.click(x, y), Decision::Discard, "a click after it");
    }

    #[test]
    fn hover_follows_the_row_under_the_mouse() {
        let mut c = confirm();
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        drawn(&mut c, &mut fonts, &theme);
        let rows = c.rows();
        let (x, y) = center(rows[1]);
        assert!(c.hover_at(Some((x, y))));
        assert_eq!(c.hover(), Some(1));
        assert!(
            !c.hover_at(Some((x + 3.0, y))),
            "the same row changes nothing"
        );
        assert!(c.hover_at(Some((2.0, 2.0))));
        assert_eq!(c.hover(), None);
        assert!(c.hover_at(Some((x, y))));
        assert!(c.hover_at(None), "the mouse left the window");
        assert_eq!(c.hover(), None);
    }

    /// A keycap's letters sit centered in its box: the ink's vertical
    /// middle within a pixel of the box's middle.
    #[test]
    fn the_keycap_text_is_centered_in_its_box() {
        let mut c = confirm();
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let pixmap = drawn(&mut c, &mut fonts, &theme);
        let (kx, ky, kw, kh) = c.keys()[1];
        let ground = pixmap.pixel((kx + 6.0) as u32, (ky + 1.0) as u32).unwrap();
        let mut ink = (f32::MAX, f32::MIN);
        for y in (ky as u32 + 1)..((ky + kh) as u32 - 1) {
            for x in (kx as u32 + 6)..((kx + kw) as u32 - 6) {
                if pixmap.pixel(x, y).unwrap() != ground {
                    ink.0 = ink.0.min(y as f32);
                    ink.1 = ink.1.max(y as f32 + 1.0);
                }
            }
        }
        assert!(ink.0 < ink.1, "the key's letters are drawn");
        let middle = (ink.0 + ink.1) / 2.0;
        assert!(
            (middle - (ky + kh / 2.0)).abs() <= 1.0,
            "ink {ink:?} against the box {ky}..{}",
            ky + kh
        );
    }

    #[test]
    fn the_focused_row_wears_the_accent_and_the_page_is_dimmed() {
        let mut c = confirm();
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let pixmap = drawn(&mut c, &mut fonts, &theme);
        let rows = c.rows();
        let bg = theme.ui.overlay_bg;
        let at = |x: f32, y: f32| {
            let p = pixmap.pixel(x as u32, y as u32).unwrap();
            (p.red(), p.green(), p.blue(), p.alpha())
        };
        let (x, y) = (rows[0].0 + 3.0, rows[0].1 + rows[0].3 / 2.0);
        assert_ne!(
            at(x, y),
            (bg.r, bg.g, bg.b, 255),
            "the focused row is filled"
        );
        let (x, y) = (rows[1].0 + 3.0, rows[1].1 + rows[1].3 / 2.0);
        assert_eq!(
            at(x, y),
            (bg.r, bg.g, bg.b, 255),
            "an unfocused row shows the panel"
        );
        let (_, _, _, a) = at(2.0, 2.0);
        assert!(
            a > 0 && a < 255,
            "the page corner is dimmed, not covered: {a}"
        );
    }

    fn rgb(pixmap: &Pixmap, x: f32, y: f32) -> (u8, u8, u8) {
        let p = pixmap.pixel(x as u32, y as u32).unwrap();
        (p.red(), p.green(), p.blue())
    }

    /// The dialog is a dialog of the new look: centered in the window,
    /// in its height too, with three rows of 30 px one under the other
    /// and the keys of one width in them.
    #[test]
    fn the_dialog_is_centered_with_three_rows_of_a_dialog() {
        let mut c = confirm();
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        drawn(&mut c, &mut fonts, &theme);
        let (x, y, w, h) = c.panel();
        assert_eq!(w, PANEL_W);
        assert_eq!(x, ((700.0 - w) / 2.0).floor());
        assert_eq!(y, ((500.0 - h) / 2.0).floor(), "centered in the height");
        let rows = c.rows();
        for (index, row) in rows.iter().enumerate() {
            assert_eq!(row.3, ROW_H, "row {index}");
            assert_eq!(row.1, rows[0].1 + index as f32 * ROW_H, "row {index}");
            assert!(row.0 >= x && row.0 + row.2 <= x + w, "row {index}");
        }
        assert!(rows[2].1 + ROW_H < y + h, "the footer is under the rows");
        let keys = c.keys();
        for (key, row) in keys.iter().zip(rows) {
            assert_eq!((key.0, key.2), (keys[0].0, KEY_W), "one place, one width");
            assert!(
                key.1 > row.1 && key.1 + key.3 < row.1 + row.3,
                "inside its row"
            );
        }
    }

    /// Discard is red: the letter of its key at each focus, and its
    /// pill while it has the focus. The pill of another row is the
    /// accent's, and nothing of another row is red.
    #[test]
    fn discard_is_red() {
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let red = theme.alerts.caution;
        // How far the reddest pixel of a rectangle is from grey.
        let reddest = |pixmap: &Pixmap, rect: Rect| {
            let (x, y, w, h) = rect;
            let mut most = 0;
            for px in (x as u32)..((x + w) as u32) {
                for py in (y as u32)..((y + h) as u32) {
                    let (r, g, _) = rgb(pixmap, px as f32, py as f32);
                    most = most.max(i32::from(r) - i32::from(g));
                }
            }
            most
        };
        let mut c = confirm();
        let first = drawn(&mut c, &mut fonts, &theme);
        let (rows, keys) = (c.rows(), c.keys());
        assert!(reddest(&first, keys[1]) > 100, "the letter D is red");
        assert!(reddest(&first, keys[0]) < 40, "S is not");
        assert!(reddest(&first, keys[2]) < 40, "Esc is not");
        // The pill, at a place clear of the key and of the label.
        let on_pill = |row: Rect| (row.0 + row.2 - 20.0, row.1 + row.3 / 2.0);
        let (px, py) = on_pill(rows[1]);
        assert_eq!(
            rgb(&first, px, py),
            rgb(&first, rows[2].0 + rows[2].2 - 20.0, rows[2].1 + 15.0),
            "no pill on Discard while Save has the focus"
        );
        c.key(&Key::Named(NamedKey::ArrowDown));
        let second = drawn(&mut c, &mut fonts, &theme);
        let (r, g, b) = rgb(&second, px, py);
        let ground = theme.ui.overlay_bg;
        assert!(
            i32::from(r) - i32::from(ground.r) > i32::from(g) - i32::from(ground.g) + 10
                && i32::from(r) - i32::from(ground.r) > i32::from(b) - i32::from(ground.b) + 10,
            "the pill of Discard is tinted with red: {:?} over {ground:?}",
            (r, g, b)
        );
        // The bar at the left of its pill is the caution color.
        let bar = rgb(&second, rows[1].0 + 1.0, rows[1].1 + rows[1].3 / 2.0);
        assert_eq!(bar, (red.r, red.g, red.b));
        let (sx, sy) = on_pill(rows[0]);
        assert_eq!(
            rgb(&second, sx, sy),
            (ground.r, ground.g, ground.b),
            "Save has no pill left"
        );
        // With the focus on Save, its bar is the accent.
        let accent = theme.ui.sidebar_dir;
        let bar = rgb(&first, rows[0].0 + 1.0, rows[0].1 + rows[0].3 / 2.0);
        assert_eq!(bar, (accent.r, accent.g, accent.b));
    }

    /// The row under the mouse has the hover's pill, and the focused
    /// row keeps its own.
    #[test]
    fn the_row_under_the_mouse_is_lifted() {
        let mut c = confirm();
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let rest = drawn(&mut c, &mut fonts, &theme);
        let rows = c.rows();
        let at = (rows[2].0 + rows[2].2 - 20.0, rows[2].1 + 15.0);
        c.hover_at(Some(at));
        let lifted = drawn(&mut c, &mut fonts, &theme);
        assert_ne!(rgb(&rest, at.0, at.1), rgb(&lifted, at.0, at.1));
        let focused = (rows[0].0 + rows[0].2 - 20.0, rows[0].1 + 15.0);
        assert_eq!(
            rgb(&rest, focused.0, focused.1),
            rgb(&lifted, focused.0, focused.1)
        );
    }

    /// A file's name too long for the dialog is cut inside it, and the
    /// dialog paints in a window with no room for it.
    #[test]
    fn a_long_name_and_a_small_window_stay_inside() {
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let long = "a-very-long-file-name-".repeat(12) + ".md";
        let mut c = Confirm::new(Pending::Quit, long);
        let pixmap = drawn(&mut c, &mut fonts, &theme);
        let (x, y, w, _) = c.panel();
        // Right of the panel, at the height of the name's line, the
        // page shows with its dim alone: no letter passes the edge.
        let line_y = y + NAME_Y + NAME_H / 2.0;
        let page = rgb(&pixmap, x + w + 30.0, 5.0);
        for px in ((x + w + 6.0) as u32)..700 {
            assert_eq!(rgb(&pixmap, px as f32, line_y), page, "a letter at {px}");
        }
        for (w, h) in [(300u32, 200u32), (60, 40), (30, 30), (1, 1)] {
            let mut c = confirm();
            let mut pixmap = Pixmap::new(w, h).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            c.draw(&mut painter, &theme, w as f32, h as f32);
            drop(painter);
            let panel = c.panel();
            assert!(panel.2 >= 0.0 && panel.2 <= PANEL_W, "{panel:?}");
        }
    }
}
