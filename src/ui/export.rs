//! The export overlay: what the reader watches while a PDF is written,
//! and what it says when the writing stops.

use winit::keyboard::{Key, NamedKey};

use crate::export::Progress;
use crate::paint::painter::Painter;
use crate::style::fonts::BODY_FAMILY;
use crate::style::theme::Theme;
use crate::ui::overlay::{Overlay, OverlayResult, HEADER_H};
use crate::ui::parts::{self, Hint, MARGIN, PANEL_W, TEXT};

/// The line under the title: its height, then the air under it.
const LINE_H: f32 = 22.0;
const LINE_AIR: f32 = 12.0;
const RUNNING: [Hint; 1] = [("Esc", "Cancel")];
const SETTLED: [Hint; 1] = [("Esc", "Close")];

/// Trims a line to a width, keeping its end. A path's file name and an
/// error's message both live there, so the head is what gives way.
///
/// The cut is the first that fits, looked for by halves: a line with a
/// character less is narrower, and a frame asks while the line shows.
/// A line measured once for each character it loses took 11 ms for 296
/// characters.
fn elide(painter: &mut Painter, text: &str, size: f32, weight: u16, max: f32) -> String {
    if painter.measure(text, BODY_FAMILY, size, weight) <= max {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let cut_at = |cut: usize| -> String {
        std::iter::once('\u{2026}')
            .chain(chars[cut..].iter().copied())
            .collect()
    };
    // A cut of each character leaves the sign alone, which is the
    // answer when no cut fits.
    let (mut low, mut high) = (1.min(chars.len()), chars.len());
    while low < high {
        let cut = low + (high - low) / 2;
        if painter.measure(&cut_at(cut), BODY_FAMILY, size, weight) <= max {
            high = cut;
        } else {
            low = cut + 1;
        }
    }
    cut_at(low)
}

/// Either a running export or the line it finished on.
pub enum ExportState {
    Running(Progress),
    Result(String),
}

pub struct ExportProgress {
    state: ExportState,
}

impl ExportProgress {
    pub fn new(progress: Progress) -> ExportProgress {
        ExportProgress {
            state: ExportState::Running(progress),
        }
    }

    /// The line the export ended on. The overlay stays up until a key
    /// dismisses it, because a failure has nowhere else to be reported
    /// and a fast export would otherwise finish with no sign that it ran.
    pub fn settled(line: String) -> ExportProgress {
        ExportProgress {
            state: ExportState::Result(line),
        }
    }

    fn lines(&self) -> (String, String) {
        match &self.state {
            ExportState::Running(progress) => {
                let detail = if progress.total > 0 {
                    format!(
                        "Page {} of {}",
                        progress.done.min(progress.total),
                        progress.total
                    )
                } else if progress.done > 0 {
                    format!("{} pages written", progress.done)
                } else {
                    String::new()
                };
                (progress.phase.label().to_string(), detail)
            }
            ExportState::Result(line) => (String::from("Export"), line.clone()),
        }
    }
}

impl Overlay for ExportProgress {
    fn draw(&mut self, painter: &mut Painter, theme: &Theme, _caret_lit: bool) {
        let (w, h) = (painter.width(), painter.height());
        let fg = theme.ui.overlay_fg;
        let (title, detail) = self.lines();
        let keys: &[Hint] = match self.state {
            ExportState::Running(_) => &RUNNING,
            ExportState::Result(_) => &SETTLED,
        };
        // The panel is a dialog's, and takes the width a longer line
        // needs, up to what the window can hold; past that the line
        // gives way rather than the panel.
        let least = PANEL_W.min(w - 40.0).max(0.0);
        let widest = painter.measure(&detail, BODY_FAMILY, TEXT, 400);
        let panel_w = (widest + 2.0 * MARGIN).clamp(least, (w - 40.0).max(least));
        let room = (panel_w - 2.0 * MARGIN).max(0.0);
        let detail = elide(painter, &detail, TEXT, 400, room);
        let rule_y = HEADER_H + LINE_H + LINE_AIR;
        let panel_h = rule_y + parts::keys_footer_h(1);
        let px = ((w - panel_w) / 2.0).floor();
        let py = ((h - panel_h) / 2.0).floor();
        parts::frame(painter, theme, (px, py, panel_w, panel_h));
        let title = parts::fitted_title(painter, &title, room);
        parts::title(painter, theme, px, py, &title);
        let top = parts::centered_top(painter, py + HEADER_H - 4.0, LINE_H, TEXT, 400);
        painter.text(px + MARGIN, top, &detail, BODY_FAMILY, TEXT, 400, fg);
        parts::rule(painter, theme, px, py + rule_y, panel_w);
        parts::keys_footer(painter, px, py + rule_y, room, keys, fg);
    }

    fn key(&mut self, key: &Key, _ctrl: bool, _shift: bool) -> OverlayResult {
        match &self.state {
            ExportState::Running(_) => match key {
                Key::Named(NamedKey::Escape) => OverlayResult::Close,
                _ => OverlayResult::Open,
            },
            ExportState::Result(_) => OverlayResult::Close,
        }
    }

    fn click(&mut self, _x: f32, _y: f32) -> OverlayResult {
        OverlayResult::Open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_export_cancels_on_escape_alone() {
        let mut p = ExportProgress::new(Progress {
            phase: crate::export::Phase::Highlight,
            done: 0,
            total: 0,
        });
        assert!(matches!(
            p.key(&Key::Character("a".into()), false, false),
            OverlayResult::Open
        ));
        assert!(matches!(
            p.key(&Key::Named(NamedKey::F1), false, false),
            OverlayResult::Open
        ));
        assert!(matches!(
            p.key(&Key::Named(NamedKey::ArrowDown), false, false),
            OverlayResult::Open
        ));
        assert!(matches!(
            p.key(&Key::Named(NamedKey::Escape), false, false),
            OverlayResult::Close
        ));
    }

    #[test]
    fn a_settled_result_dismisses_on_any_key() {
        let mut p = ExportProgress::settled(String::from("3 pages to out.pdf"));
        assert!(matches!(
            p.key(&Key::Character("a".into()), false, false),
            OverlayResult::Close
        ));
        let mut p = ExportProgress::settled(String::from("3 pages to out.pdf"));
        assert!(matches!(
            p.key(&Key::Named(NamedKey::Escape), false, false),
            OverlayResult::Close
        ));
    }

    use crate::style::fonts::FontStore;
    use tiny_skia::Pixmap;

    /// The line of a running export has a capital, and is empty until
    /// a page is counted: the key that cancels is in the footer.
    #[test]
    fn the_line_names_the_page_with_a_capital() {
        let at = |done, total| {
            ExportProgress::new(Progress {
                phase: crate::export::Phase::Emit,
                done,
                total,
            })
            .lines()
        };
        assert_eq!(at(0, 0), ("Writing pages".to_string(), String::new()));
        assert_eq!(at(3, 12).1, "Page 3 of 12");
        assert_eq!(at(20, 12).1, "Page 12 of 12");
        assert_eq!(at(7, 0).1, "7 pages written");
        let settled = ExportProgress::settled("3 pages to out.pdf".to_string());
        assert_eq!(
            settled.lines(),
            ("Export".to_string(), "3 pages to out.pdf".to_string())
        );
    }

    /// The cut of before, a character at a time: the model `elide` is
    /// held to.
    fn elide_each(painter: &mut Painter, text: &str, size: f32, weight: u16, max: f32) -> String {
        if painter.measure(text, BODY_FAMILY, size, weight) <= max {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        for cut in 1..chars.len() {
            let candidate: String = std::iter::once('\u{2026}')
                .chain(chars[cut..].iter().copied())
                .collect();
            if painter.measure(&candidate, BODY_FAMILY, size, weight) <= max {
                return candidate;
            }
        }
        String::from("\u{2026}")
    }

    /// A line cut by halves is the line cut a character at a time (the
    /// hunt of Task 577, claim B8), at each width from none to the
    /// line's own: the lines an export ends on, a path with accents
    /// and one in Chinese among them, a line of one character and an
    /// empty one.
    #[test]
    fn a_line_cut_by_halves_is_the_line_cut_a_character_at_a_time() {
        let mut fonts = FontStore::new();
        let mut pixmap = Pixmap::new(8, 8).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let lines = [
            "Cannot write /home/reader/a-long-folder/notes/out.pdf: Permission denied (os error 13)",
            "12 pages to out.pdf, theme mine is gone",
            "Cannot write /home/lecteur/\u{c9}tudes/\u{e9}t\u{e9}/r\u{e9}sum\u{e9}.pdf: No such file or directory",
            "Cannot write /home/\u{8bfb}\u{8005}/\u{6587}\u{6863}/\u{6d4b}\u{8bd5}.pdf: \u{6743}\u{9650}",
            "x",
            "",
        ];
        let mut cuts = 0;
        for line in lines {
            let full = painter.measure(line, BODY_FAMILY, TEXT, 400);
            let mut max = 0.0;
            while max <= full + 13.0 {
                let cut = elide(&mut painter, line, TEXT, 400, max);
                let model = elide_each(&mut painter, line, TEXT, 400, max);
                assert_eq!(cut, model, "{line:?} in {max}");
                cuts += usize::from(cut != line);
                max += 13.0;
            }
        }
        assert!(cuts > 100, "{cuts} lines cut");
    }

    /// The panel is a dialog's: as wide as one in a window with room,
    /// wider for a long line, and inside a window too small for it.
    #[test]
    fn the_panel_is_a_dialogs_and_paints_in_a_small_window() {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        // The panel's width: the columns of the middle row that differ
        // from the page's color.
        let mut width_of = |line: &str, (w, h): (u32, u32)| {
            let mut pixmap = Pixmap::new(w, h).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            let page = theme.surface.background;
            painter.fill(0.0, 0.0, w as f32, h as f32, 0.0, page);
            ExportProgress::settled(line.to_string()).draw(&mut painter, &theme, false);
            drop(painter);
            let row = h / 2;
            let differs = |x: u32| {
                let p = pixmap.pixel(x, row).unwrap();
                (p.red(), p.green(), p.blue()) != (page.r, page.g, page.b)
            };
            let first = (0..w).find(|&x| differs(x));
            let last = (0..w).rev().find(|&x| differs(x));
            first.zip(last).map_or(0, |(a, b)| b - a + 1)
        };
        // The shadow reaches a few pixels past the frame.
        let plain = width_of("3 pages to out.pdf", (900, 300));
        assert!((420..=440).contains(&plain), "a dialog's width: {plain}");
        let long = "12 pages to ".to_string() + &"a-long-folder/".repeat(8) + "out.pdf";
        let wide = width_of(&long, (900, 300));
        assert!(wide > plain && wide <= 880, "a long line widens it: {wide}");
        for size in [(300u32, 200u32), (60, 40), (30, 30), (1, 1)] {
            width_of(&long, size);
        }
    }
}
