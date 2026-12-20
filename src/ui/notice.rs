//! Corner notices: short messages that show for a moment and leave.
//!
//! A notice says what Oryx did, what it could not do, or a fact worth
//! knowing, and a dot before its text says which. It never takes a key
//! and never moves the page.

use std::time::{Duration, Instant};

use crate::paint::painter::Painter;
use crate::style::fonts::BODY_FAMILY;
use crate::style::theme::{Rgba, Theme};
use crate::ui::parts::{self, Slot};

/// How long a notice shows.
pub const HOLD: Duration = Duration::from_secs(2);

const SIZE: f32 = 14.0;
const PAD: f32 = 12.0;
const MARGIN: f32 = 16.0;
const HEIGHT: f32 = 30.0;
/// The dot before the text, and the air between the two.
const DOT: f32 = 6.0;
const DOT_GAP: f32 = 8.0;

/// What a notice tells, shown by the color of its dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Oryx did what was asked.
    Done,
    /// Oryx could not do it, or refused.
    Failed,
    /// A state or a fact.
    Info,
}

impl Kind {
    /// The dot's color, an alert color of the theme.
    pub fn color(self, theme: &Theme) -> Rgba {
        match self {
            Kind::Done => theme.alerts.tip,
            Kind::Failed => theme.alerts.caution,
            Kind::Info => theme.alerts.note,
        }
    }
}

pub struct Notice {
    kind: Kind,
    text: String,
    born: Instant,
}

impl Notice {
    pub fn new(kind: Kind, text: impl Into<String>, now: Instant) -> Notice {
        Notice {
            kind,
            text: text.into(),
            born: now,
        }
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The time starts over at `now`. A notice raised while Oryx starts
    /// is born before the window is on screen; restarted at the first
    /// frame, its two seconds are seconds the reader can see.
    pub fn restart(&mut self, now: Instant) {
        self.born = now;
    }

    /// When the notice leaves: the instant the loop is needed next.
    pub fn ends(&self) -> Instant {
        self.born + HOLD
    }

    /// Whether the notice shows at `now`. It shows whole for its time,
    /// then it is gone: nothing fades.
    pub fn shown(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.born) < HOLD
    }
}

/// The rectangle of a notice whose text is `text_w` wide, over the
/// bottom-right corner of a window `width` by `height`.
fn place(text_w: f32, width: f32, height: f32) -> (f32, f32, f32, f32) {
    let w = PAD + DOT + DOT_GAP + text_w + PAD;
    let x = (width - w - MARGIN).max(MARGIN);
    (x, height - HEIGHT - MARGIN, w, HEIGHT)
}

/// The notice over the document's bottom-right corner, in the frame of
/// the dialogs: the dot of its kind, then its text.
pub fn draw(painter: &mut Painter, theme: &Theme, kind: Kind, text: &str, width: f32, height: f32) {
    let text_w = painter.measure(text, BODY_FAMILY, SIZE, 400);
    let rect = place(text_w, width, height);
    let (x, y, _, h) = rect;
    // A notice is the same at each frame of its time: painted once and
    // kept.
    let mut key = vec![parts::color_key(kind.color(theme))];
    key.extend(parts::rect_key(rect));
    key.extend(parts::panel_key(theme));
    key.extend(text.chars().map(u32::from));
    parts::still(painter, Slot::Notice, &key, |painter| {
        parts::frame(painter, theme, rect);
        painter.disc(
            x + PAD + DOT / 2.0,
            y + h / 2.0,
            DOT / 2.0,
            kind.color(theme),
        );
        let top = parts::centered_top(painter, y, h, SIZE, 400);
        let left = x + PAD + DOT + DOT_GAP;
        painter.text(left, top, text, BODY_FAMILY, SIZE, 400, theme.ui.overlay_fg);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::fonts::FontStore;
    use crate::style::theme::{self, contrast};
    use tiny_skia::Pixmap;

    #[test]
    fn a_restarted_notice_has_its_full_time_again() {
        let t0 = Instant::now();
        let mut notice = Notice::new(Kind::Failed, "The note could not be recovered", t0);
        let shown = t0 + Duration::from_millis(1500);
        notice.restart(shown);
        assert!(notice.shown(shown + Duration::from_millis(1900)));
        assert_eq!(notice.ends(), shown + HOLD);
        assert!(!notice.shown(shown + HOLD));
    }

    /// A notice shows whole for its time and is gone at its end: no
    /// instant shows it fainter.
    #[test]
    fn a_notice_shows_for_its_time_then_is_gone() {
        let t0 = Instant::now();
        let notice = Notice::new(Kind::Done, "Saved", t0);
        assert!(notice.shown(t0));
        assert!(notice.shown(t0 + HOLD - Duration::from_millis(1)));
        assert!(!notice.shown(t0 + HOLD), "gone at the end of its time");
        assert!(!notice.shown(t0 + HOLD + Duration::from_millis(200)));
        assert_eq!(notice.ends(), t0 + HOLD, "the loop wakes once, at its end");
        assert_eq!((notice.kind(), notice.text()), (Kind::Done, "Saved"));
    }

    fn painted(theme: &Theme, kind: Kind, text: &str, size: (u32, u32)) -> Pixmap {
        let mut fonts = FontStore::new();
        let mut pixmap = Pixmap::new(size.0, size.1).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let (w, h) = (size.0 as f32, size.1 as f32);
        painter.fill(0.0, 0.0, w, h, 0.0, theme.surface.background);
        draw(&mut painter, theme, kind, text, w, h);
        drop(painter);
        pixmap
    }

    /// The dot has the color of the notice's kind, and stands before
    /// the text, at the middle of the notice's height.
    #[test]
    fn the_dot_has_the_color_of_the_kind() {
        let theme = Theme::default_dark();
        let (w, h) = (300u32, 100u32);
        for kind in [Kind::Done, Kind::Failed, Kind::Info] {
            let pixmap = painted(&theme, kind, "Saved", (w, h));
            let mut fonts = FontStore::new();
            let mut scratch = Pixmap::new(8, 8).unwrap();
            let mut painter = Painter::new(&mut scratch, &mut fonts, None, 1.0);
            let text_w = painter.measure("Saved", BODY_FAMILY, SIZE, 400);
            drop(painter);
            let (x, y, _, nh) = place(text_w, w as f32, h as f32);
            let at = pixmap
                .pixel((x + PAD + DOT / 2.0) as u32, (y + nh / 2.0) as u32)
                .unwrap();
            let want = kind.color(&theme);
            assert_eq!(
                (at.red(), at.green(), at.blue()),
                (want.r, want.g, want.b),
                "{kind:?}"
            );
        }
        assert_ne!(Kind::Done.color(&theme), Kind::Failed.color(&theme));
        assert_ne!(Kind::Done.color(&theme), Kind::Info.color(&theme));
        assert_ne!(Kind::Failed.color(&theme), Kind::Info.color(&theme));
    }

    /// In each shipped theme the three dots show on the notice's
    /// ground, and no two kinds have one color, but in the theme made
    /// for printing, where done and information are one grey.
    #[test]
    fn the_dots_show_in_each_shipped_theme() {
        let mut alike = Vec::new();
        for entry in theme::scan(std::path::Path::new("themes")) {
            let theme = theme::load_file(&entry.path).unwrap();
            let colors = [Kind::Done, Kind::Failed, Kind::Info].map(|kind| kind.color(&theme));
            for color in colors {
                let ratio = contrast(color, theme.ui.overlay_bg);
                assert!(ratio >= DOT_SHOWS, "{}: a dot at {ratio:.2}", entry.name);
            }
            assert_ne!(colors[0], colors[1], "{}", entry.name);
            assert_ne!(colors[1], colors[2], "{}", entry.name);
            if colors[0] == colors[2] {
                alike.push(entry.name);
            }
        }
        assert_eq!(alike, ["black-and-white"]);
    }

    /// The least contrast of a dot on its ground.
    const DOT_SHOWS: f32 = 2.0;

    /// A notice wider than the window starts at the window's margin,
    /// and a window with no room paints without a fault.
    #[test]
    fn a_notice_in_a_window_too_small_paints() {
        let theme = Theme::default_dark();
        let long = "This file did not read cleanly, so Oryx will not write it back";
        for size in [(120u32, 60u32), (40, 20), (1, 1)] {
            painted(&theme, Kind::Failed, long, size);
        }
        let (x, _, _, _) = place(500.0, 200.0, 100.0);
        assert_eq!(x, MARGIN);
    }

    /// On a canvas of its own, as in the window, a notice is painted
    /// once and copied at the frames after it. Another text, another
    /// kind or another window paints again, each with the pixels of a
    /// notice painted whole.
    #[test]
    fn a_kept_notice_shows_what_a_notice_painted_whole_shows() {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut shot = |kind: Kind, text: &str, size: (u32, u32), alone: bool| {
            let mut pixmap = Pixmap::new(size.0, size.1).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            if !alone {
                // A first fill keeps the notice from its copy.
                let clear = Rgba {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 0,
                };
                painter.fill(0.0, 0.0, 1.0, 1.0, 0.0, clear);
            }
            draw(
                &mut painter,
                &theme,
                kind,
                text,
                size.0 as f32,
                size.1 as f32,
            );
            drop(painter);
            pixmap.data().to_vec()
        };
        for (kind, text, size) in [
            (Kind::Done, "Saved", (300, 100)),
            (Kind::Done, "Copied", (300, 100)),
            (Kind::Failed, "Copied", (300, 100)),
            (Kind::Failed, "Copied", (320, 100)),
            (Kind::Info, "Typewriter mode on", (320, 120)),
        ] {
            let first = shot(kind, text, size, true);
            let again = shot(kind, text, size, true);
            let whole = shot(kind, text, size, false);
            assert!(first == whole, "{kind:?} {text}: the first frame");
            assert!(again == whole, "{kind:?} {text}: the frame from the copy");
        }
    }
}
