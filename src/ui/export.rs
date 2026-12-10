//! The export overlay: what the reader watches while a PDF is written,
//! and what it says when the writing stops.

use winit::keyboard::{Key, NamedKey};

use crate::export::Progress;
use crate::paint::painter::Painter;
use crate::style::fonts::BODY_FAMILY;
use crate::style::theme::Theme;
use crate::ui::overlay::{self, Overlay, OverlayResult};

const MIN_W: f32 = 380.0;
const PANEL_H: f32 = 96.0;
const PAD: f32 = 24.0;
const RADIUS: f32 = 10.0;
const TITLE_SIZE: f32 = 17.0;
const LINE_SIZE: f32 = 15.0;

/// Trims a line to a width, keeping its end. A path's file name and an
/// error's message both live there, so the head is what gives way.
fn elide(painter: &mut Painter, text: &str, size: f32, weight: u16, max: f32) -> String {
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
                        "page {} of {}",
                        progress.done.min(progress.total),
                        progress.total
                    )
                } else if progress.done > 0 {
                    format!("{} pages written", progress.done)
                } else {
                    String::from("Escape cancels")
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
        let ui = &theme.ui;
        let (title, detail) = self.lines();
        // The panel takes the width its lines need, up to what the window
        // can hold; past that the line gives way rather than the panel.
        let widest = painter
            .measure(&title, BODY_FAMILY, TITLE_SIZE, 700)
            .max(painter.measure(&detail, BODY_FAMILY, LINE_SIZE, 400));
        let panel_w = (widest + 2.0 * PAD).clamp(MIN_W, (w - 40.0).max(MIN_W));
        let detail = elide(painter, &detail, LINE_SIZE, 400, panel_w - 2.0 * PAD);
        let px = ((w - panel_w) / 2.0).floor();
        let py = ((h - PANEL_H) / 2.0).floor();
        overlay::panel_shadow(painter, px, py, panel_w, PANEL_H, RADIUS);
        painter.fill(px, py, panel_w, PANEL_H, RADIUS, ui.overlay_bg);

        let title_w = painter.measure(&title, BODY_FAMILY, TITLE_SIZE, 700);
        painter.text(
            px + (panel_w - title_w) / 2.0,
            py + 22.0,
            &title,
            BODY_FAMILY,
            TITLE_SIZE,
            700,
            ui.overlay_fg,
        );
        let detail_w = painter.measure(&detail, BODY_FAMILY, LINE_SIZE, 400);
        painter.text(
            px + (panel_w - detail_w) / 2.0,
            py + 54.0,
            &detail,
            BODY_FAMILY,
            LINE_SIZE,
            400,
            ui.overlay_fg,
        );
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
}
