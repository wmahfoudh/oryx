//! Overlay framework: one modal surface drawn over the document. The app
//! holds at most one active overlay, routes keys, clicks, and wheel to it,
//! and applies the actions it returns.

use std::path::PathBuf;

use winit::keyboard::Key;

use crate::paint::painter::Painter;
use crate::style::theme::{Rgba, Theme};
use crate::ui::compose;

/// App-level effect requested by an overlay.
pub enum Action {
    /// Load the theme file, apply it, persist the choice.
    SetTheme(PathBuf),
    /// A theme file was renamed; the persisted choice follows when it
    /// pointed there.
    RenamedTheme { from: String, to: String },
    /// Open the theme editor on a file.
    EditTheme(PathBuf),
    /// A line for the notice bar: a theme that could not be saved, with
    /// the reason. The overlay stays open.
    Notice(String),
    /// Restyle with an in-memory theme, without persisting anything.
    PreviewTheme(Box<Theme>),
    /// Keep the PDF's settings for the next export, and persist them.
    /// Nothing in the window changes.
    SetExport(Box<crate::export::ExportSettings>),
    /// Apply and persist font families, sizes, and the interface scale.
    SetView {
        body_family: String,
        code_family: String,
        body_size: f32,
        code_size: f32,
        ui_scale: f32,
    },
    /// Show or hide the line numbers of a file of lines, and persist
    /// the choice.
    SetLineNumbers(bool),
    /// Show or hide the status bar, and persist the choice.
    SetStatusBar(bool),
    /// Save the open file when the window loses focus, or stop doing
    /// so, and persist the choice.
    SetSaveOnFocusLoss(bool),
    /// Save the open file after a pause of this many seconds since the
    /// last edit, 0 for never, and persist the choice.
    SetSaveAfterPause(u32),
    /// Turn the system's input method on or off in the editor and in
    /// the text fields, and persist the choice.
    SetInputMethod(bool),
    /// Cap the text column at this many characters, None for
    /// the page's width, and persist the choice.
    SetTextWidth(Option<u32>),
    /// Set the space between the lines of markdown pages, of books and
    /// of the help page, with the gaps between their blocks, a percent
    /// of the standard space, and persist the choice.
    SetMarkdownSpacing(u32),
    /// Set how a page shows the front matter of a markdown file, and
    /// persist the choice.
    SetFrontMatter(crate::layout::FrontMatterLook),
    /// Set the space between the lines of code files, of text files
    /// and of the markdown editor, a percent of the standard space,
    /// and persist the choice.
    SetCodeTextSpacing(u32),
    /// Copy the selection at a right click on the page, or stop doing
    /// so, and persist the choice.
    SetCopyOnRightClick(bool),
    /// Switch typewriter mode on or off, and persist the choice.
    SetTypewriterMode(bool),
    /// Switch focus mode on or off and set the rows it leaves in full
    /// color, and persist both.
    SetFocusMode { on: bool, lines: u32 },
}

/// What the app should do after an overlay handled an event.
pub enum OverlayResult {
    /// Stay open; the overlay may have changed and wants a redraw.
    Open,
    /// Dismiss the overlay.
    Close,
    /// Dismiss is not implied: the overlay stays open while the app
    /// performs the action.
    Apply(Action),
    /// Perform the action, then dismiss: the confirm that also closes.
    ApplyAndClose(Action),
}

/// Whether a point falls inside a rect given as origin, width and height.
pub fn inside(rect: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    x >= rect.0 && x <= rect.0 + rect.2 && y >= rect.1 && y <= rect.1 + rect.3
}

/// The header band every panel drags by.
pub const HEADER_H: f32 = 44.0;

/// The drag state every panel shares: the offset a header drag
/// accumulates, applied to the panel's centred seat at draw.
#[derive(Default)]
pub struct PanelDrag {
    offset: (f32, f32),
    grab: (f32, f32),
    moving: bool,
}

impl PanelDrag {
    /// Arms the drag from a press at `(x, y)` on a panel at `(px, py)`.
    pub fn press(&mut self, x: f32, y: f32, px: f32, py: f32) {
        self.moving = true;
        self.grab = (x - px, y - py);
    }

    /// Follows the cursor while armed; the offset is read back at draw
    /// through `place`.
    pub fn to(&mut self, x: f32, y: f32, center: (f32, f32)) {
        if self.moving {
            self.offset = (x - self.grab.0 - center.0, y - self.grab.1 - center.1);
        }
    }

    pub fn release(&mut self) {
        self.moving = false;
    }

    /// The accumulated offset, read by tests pinning drag behavior.
    pub fn offset(&self) -> (f32, f32) {
        self.offset
    }

    /// The panel's top-left from its centred seat and the accumulated
    /// offset, clamped so a dragged panel always keeps a grabbable
    /// edge on screen. A window under 80 px wide or under 36 px high
    /// has its low bound above its high one, which `clamp` refuses
    /// with a panic: the low bound holds the panel there.
    pub fn place(&self, center: (f32, f32), panel_w: f32, w: f32, h: f32) -> (f32, f32) {
        (
            (center.0 + self.offset.0).min(w - 60.0).max(60.0 - panel_w),
            (center.1 + self.offset.1).min(h - HEADER_H).max(-8.0),
        )
    }
}

/// The header band a panel drags by, drawn over the panel fill: the
/// theme's highlight role with a hairline divider in its table border
/// role under it, so the band reads as chrome even beside a selected
/// first row in a theme where highlight and selection share a color.
/// Top corners follow the panel radius, the bottom sits square where
/// the body begins; shipped highlights are opaque, so the squaring
/// fill may overlap the rounded one. The roles are chosen here, one
/// place, so the panels cannot drift apart.
pub fn panel_header(
    painter: &mut Painter,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    theme: &Theme,
) {
    let color = theme.ui.overlay_highlight;
    painter.fill(x, y, w, h, radius, color);
    painter.fill(x, y + h - radius, w, radius, 0.0, color);
    painter.fill(x, y + h - 1.0, w, 1.0, 0.0, theme.blocks.table_border);
}

/// Soft shadow lifting a panel off the document: three fills growing
/// outward, drawn before the panel's own fill, following its corner
/// radius. The confirm dialog and the search bar keep their own
/// lighter pair, small chrome deliberately floating lower.
pub fn panel_shadow(painter: &mut Painter, x: f32, y: f32, w: f32, h: f32, radius: f32) {
    for (grow, alpha) in [(10.0, 14), (6.0, 22), (3.0, 34)] {
        painter.fill(
            x - grow,
            y - grow + 2.0,
            w + 2.0 * grow,
            h + 2.0 * grow,
            radius + grow,
            crate::style::theme::Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: alpha,
            },
        );
    }
}

/// Keeps row `index` visible in a list: the scroll that moves just
/// enough in the row's direction, or the standing one when the row
/// already shows.
pub fn scroll_into_view(index: usize, row_h: f32, scroll: f32, list_h: f32) -> f32 {
    let top = index as f32 * row_h;
    let list_h = list_h.max(row_h);
    if top < scroll {
        top
    } else if top + row_h > scroll + list_h {
        top + row_h - list_h
    } else {
        scroll
    }
}

/// The fill a selected row wears inside a panel: the theme's selection
/// role, softened halfway toward the panel surface when the theme
/// gives selection and highlight one color, so a selected first row
/// never merges with the header band. One standing rule instead of a
/// per-theme edit.
pub fn row_highlight(theme: &Theme) -> crate::style::theme::Rgba {
    let sel = theme.ui.selection_bg;
    if sel != theme.ui.overlay_highlight {
        return sel;
    }
    let bg = theme.ui.overlay_bg;
    let mix = |a: u8, b: u8| ((a as u16 + b as u16) / 2) as u8;
    crate::style::theme::Rgba {
        r: mix(sel.r, bg.r),
        g: mix(sel.g, bg.g),
        b: mix(sel.b, bg.b),
        a: mix(sel.a, bg.a),
    }
}

/// `color` with its opacity multiplied by `factor`: drawn over a ground,
/// the color mixed over it at that share.
pub fn with_alpha(color: Rgba, factor: f32) -> Rgba {
    Rgba {
        a: (color.a as f32 * factor) as u8,
        ..color
    }
}

/// The fill behind the row that carries the accent: the open file in
/// the sidebar, the focused answer in the confirm.
pub fn accent_fill(accent: Rgba) -> Rgba {
    with_alpha(accent, 0.2)
}

/// The pill under the sidebar's row that the mouse or the keyboard is
/// on: the text's color at 12%, which shows on the light themes too,
/// where the selection's color at 40% is 1.03 to 1 against the panel.
pub fn hover_pill(fg: Rgba) -> Rgba {
    with_alpha(fg, 0.12)
}

/// The inactive tab and the secondary texts: the text's color at 60%.
pub fn secondary(color: Rgba) -> Rgba {
    with_alpha(color, 0.6)
}

/// The fill under the mouse, and under the keyboard's row while a
/// panel owns the keys: a lift on a dark theme, a tint on a light one.
pub fn hover_fill(fg: Rgba) -> Rgba {
    with_alpha(fg, 0.08)
}

/// Indent guides and the hairline under the sidebar's captions.
pub fn guide(fg: Rgba) -> Rgba {
    with_alpha(fg, 0.18)
}

/// Outline headings below the top level, and every triangle.
pub fn soft(color: Rgba) -> Rgba {
    with_alpha(color, 0.7)
}

/// Dot entries, unresolved book entries, inactive captions and the
/// file's name under the confirm's title.
pub fn dim(color: Rgba) -> Rgba {
    with_alpha(color, 0.55)
}

/// The dark layer over the page while the confirm holds it.
pub const SCRIM: Rgba = Rgba {
    r: 0,
    g: 0,
    b: 0,
    a: 90,
};

pub trait Overlay {
    /// Paints the overlay; geometry may be cached for hit testing.
    /// `caret_lit` is the blink's lit half while a text field of the
    /// overlay has the keys: the field paints its caret only then.
    fn draw(&mut self, painter: &mut Painter, theme: &Theme, caret_lit: bool);
    fn key(&mut self, key: &Key, ctrl: bool, shift: bool) -> OverlayResult;
    /// Left click at window coordinates.
    fn click(&mut self, x: f32, y: f32) -> OverlayResult;
    /// Cursor movement while the left button is held.
    fn drag(&mut self, _x: f32, _y: f32) -> OverlayResult {
        OverlayResult::Open
    }
    /// Left button released.
    fn release(&mut self) {}
    /// Where the pointer is in window coordinates, None out of the
    /// window. Answers whether what is under it changed, so the app
    /// paints again only then. Each frame tells it before `draw`, which
    /// works out what is under it from where the panel then is.
    fn point(&mut self, _at: Option<(f32, f32)>) -> bool {
        false
    }
    /// Mouse wheel, positive scrolling down.
    fn scroll(&mut self, _lines: f32) -> OverlayResult {
        OverlayResult::Open
    }
    /// When the scrollbar of the overlay's list, shown for a scroll, is
    /// due to hide: the window wakes then.
    fn bar_hides_at(&self) -> Option<std::time::Instant> {
        None
    }
    /// Ends the time of a scroll that is over at `now`. Answers whether
    /// the scrollbar then goes, so that the window paints a frame.
    fn end_bar_time(&mut self, _now: std::time::Instant) -> bool {
        false
    }
    /// The whole characters a row of the text column holds at the page's
    /// width, told before each `draw`: it changes with the window, the
    /// sidebar, the zoom and the font. The settings dialog counts the
    /// steps of its "Text width" row from it.
    fn column_fits(&mut self, _chars: f32) {}
    /// Whether one of the overlay's text fields is open and has the
    /// keys, so the app runs the blink for its caret.
    fn field_has_keys(&self) -> bool {
        false
    }
    /// Whether the open field takes any text, a name for one, so that
    /// the system's input method may be on in it. A field of digits
    /// or of a hex color says no.
    fn field_takes_text(&self) -> bool {
        false
    }
    /// The caret's bar of the open text field as it was last painted,
    /// lit or not: x, y, width and height in the window's logical
    /// pixels. The system's input method opens its candidates beside
    /// it. None when no field is open or none was painted yet.
    fn caret_area(&self) -> Option<[f32; 4]> {
        None
    }
    /// Where the box of an input method's composing text is drawn in
    /// the open text field: at its caret, inside the field, in its
    /// face. None when no field that takes text is open or none was
    /// painted yet. The window draws the box after `draw`, and asks
    /// `draw` for no caret then.
    fn compose_spot(&self, _theme: &Theme) -> Option<compose::Spot<'static>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_colors_keep_the_hue_and_scale_the_opacity() {
        let c = Rgba {
            r: 10,
            g: 20,
            b: 30,
            a: 255,
        };
        assert_eq!(accent_fill(c), Rgba { a: 51, ..c });
        assert_eq!(hover_fill(c), Rgba { a: 20, ..c });
        assert_eq!(hover_pill(c), Rgba { a: 30, ..c });
        assert_eq!(secondary(c), Rgba { a: 153, ..c });
        assert_eq!(guide(c), Rgba { a: 45, ..c });
        assert_eq!(soft(c), Rgba { a: 178, ..c });
        assert_eq!(dim(c), Rgba { a: 140, ..c });
    }

    fn dragged(offset: (f32, f32)) -> PanelDrag {
        PanelDrag {
            offset,
            ..PanelDrag::default()
        }
    }

    fn centered(panel: (f32, f32), w: f32, h: f32) -> (f32, f32) {
        (((w - panel.0) / 2.0).floor(), ((h - panel.1) / 2.0).floor())
    }

    const OFFSETS: [(f32, f32); 4] = [
        (0.0, 0.0),
        (-5000.0, -5000.0),
        (5000.0, 5000.0),
        (37.0, -12.0),
    ];

    /// In a window with room for them, the two bounds of each axis
    /// hold a dragged panel: 60 px of it stay in the window on each
    /// side, and its header stays in reach.
    #[test]
    fn a_dragged_panel_keeps_a_part_in_the_window() {
        for w in [80.0_f32, 120.0, 400.0, 1000.0, 2560.0] {
            for h in [36.0, 44.0, 200.0, 600.0, 1440.0] {
                for panel_w in [420.0_f32.min(w - 40.0), 420.0, 660.0] {
                    let center = centered((panel_w, 476.0), w, h);
                    for offset in OFFSETS {
                        let (x, y) = dragged(offset).place(center, panel_w, w, h);
                        let held = (
                            (center.0 + offset.0).clamp(60.0 - panel_w, w - 60.0),
                            (center.1 + offset.1).clamp(-8.0, h - HEADER_H),
                        );
                        assert_eq!((x, y), held, "{w} by {h}, a panel {panel_w} wide");
                    }
                }
            }
        }
    }

    /// A window too small for the two bounds of an axis still gets a
    /// place for the panel, where the low bound holds it: `clamp`
    /// refuses a low bound above the high one, and Oryx crashed when a
    /// dialog opened in a window under 80 px wide or under 36 px high.
    #[test]
    fn a_panel_has_a_place_in_a_window_too_small_for_its_bounds() {
        for w in [0.0_f32, 1.0, 5.0, 20.0, 40.0, 70.0, 79.0, 300.0] {
            for h in [0.0_f32, 1.0, 10.0, 30.0, 35.0, 300.0] {
                for panel_w in [420.0_f32.min(w - 40.0), 400.0, 420.0, 660.0] {
                    let center = centered((panel_w, 476.0), w, h);
                    for offset in OFFSETS {
                        let (x, y) = dragged(offset).place(center, panel_w, w, h);
                        let at = format!("{w} by {h}, a panel {panel_w} wide, {offset:?}");
                        assert!(x.is_finite() && y.is_finite(), "{at}");
                        assert!(x >= 60.0 - panel_w, "{at}: x {x}");
                        assert!(y >= -8.0, "{at}: y {y}");
                        if h < 36.0 {
                            assert_eq!(y, -8.0, "{at}");
                        }
                    }
                }
            }
        }
    }

    // Distinct roles pass through; colliding roles soften toward the
    // panel surface so the row never merges with the header band.
    #[test]
    fn a_selected_row_never_wears_the_headers_color() {
        let mut theme = Theme::default_dark();
        theme.ui.selection_bg = theme.ui.overlay_highlight;
        let row = row_highlight(&theme);
        assert_ne!(row, theme.ui.overlay_highlight, "the collision softens");
        let mut apart = Theme::default_dark();
        apart.ui.selection_bg = crate::style::theme::Rgba {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        };
        assert_eq!(
            row_highlight(&apart),
            apart.ui.selection_bg,
            "distinct roles pass through"
        );
    }
}
