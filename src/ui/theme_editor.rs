//! Theme editor overlay: the 51 colors of a theme in their groups,
//! under a color picker with a hex field, restyling the document live
//! and saving through `theme::save`. Bundled themes save to a duplicate.

use std::path::{Path, PathBuf};
use std::time::Instant;

use winit::keyboard::{Key, NamedKey};

use crate::paint::painter::Painter;
use crate::style::fonts::{BODY_FAMILY, CODE_FAMILY};
use crate::style::theme::{self, Rgba, Theme};
use crate::ui::list::{self, List, Shape};
use crate::ui::overlay::{
    inside, secondary, with_alpha, Action, Overlay, OverlayResult, PanelDrag, HEADER_H,
};
use crate::ui::parts::{self, Field, Hint, Pill, LINE_TEXT, MARGIN, PANEL_W};
use crate::ui::textfield::TextField;
use crate::ui::theme_browser::duplicate_path;

/// Between the panel and the right edge of the window, where it opens.
const EDGE: f32 = 12.0;
/// The panel's height at most, a share of the window's.
const MOST_H: f32 = 0.9;
/// A row of the list of colors, and the sizes of its name and its hex.
const ROW: f32 = 24.0;
const NAME_TEXT: f32 = 13.0;
const VALUE_TEXT: f32 = 11.0;
/// The swatch of a row, and the gap between it and the hex.
const SWATCH: f32 = 16.0;
const SWATCH_GAP: f32 = 9.0;
/// The picker: the air above the square and under the hex row, the
/// square, a slider, the gap between the two sliders, the gap between
/// the other parts, then the row of the hex with its field.
const PICK_PAD: f32 = 12.0;
const SV_H: f32 = 116.0;
/// The square's height in a window too low for the whole of it.
const SV_LEAST: f32 = 48.0;
const SLIDER_H: f32 = 10.0;
const SLIDER_GAP: f32 = 8.0;
const PART_GAP: f32 = 10.0;
const HEX_H: f32 = 24.0;
const HEX_W: f32 = 98.0;
const HEX_TEXT: f32 = 12.0;
/// The hex from the left of its box.
const HEX_PAD: f32 = 8.0;
/// The picker's height around its square.
const PICKER_REST: f32 = 2.0 * PICK_PAD + 2.0 * PART_GAP + 2.0 * SLIDER_H + SLIDER_GAP + HEX_H;
const CORNER: f32 = 5.0;
/// The thumb of a slider, and how far it reaches above and under it.
const THUMB_W: f32 = 6.0;
const THUMB_REACH: f32 = 3.0;
/// The air between the list and the footer.
const GAP: f32 = 8.0;

const HINTS: [Hint; 4] = [
    ("Enter", "Hex"),
    ("Drag", "Pick"),
    ("Ctrl+S", "Save"),
    ("Esc", "Close"),
];
const HEX_HINTS: [Hint; 2] = [("Enter", "Apply"), ("Esc", "Cancel")];

/// The label of each group of `theme::ROLES`.
const LABELS: [(&str, &str); 7] = [
    ("surface", "SURFACE"),
    ("headings", "HEADINGS"),
    ("text", "TEXT"),
    ("blocks", "BLOCKS"),
    ("syntax", "SYNTAX"),
    ("alerts", "ALERTS"),
    ("ui", "UI"),
];

/// The colors as rows of the list, in the groups of `theme::ROLES`.
fn shape() -> Shape {
    let mut groups: Vec<(usize, &'static str)> = Vec::new();
    let mut last = "";
    for (index, (group, _)) in theme::ROLES.iter().enumerate() {
        if *group != last {
            last = group;
            let label = LABELS
                .iter()
                .find(|(name, _)| name == group)
                .map_or(*group, |(_, label)| *label);
            groups.push((index, label));
        }
    }
    Shape::grouped(theme::ROLES.len(), &groups).rows_of(ROW)
}

/// What a press holds until the button is released.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Part {
    Sv,
    Hue,
    Alpha,
    /// The panel, by its header.
    Move,
}

/// Where the last frame put the panel and the parts of the picker, for
/// the clicks after it.
#[derive(Default, Clone, Copy)]
struct Geometry {
    panel: (f32, f32, f32, f32),
    /// The panel's place before the user moves it.
    seat: (f32, f32),
    sv: (f32, f32, f32, f32),
    hue: (f32, f32, f32, f32),
    alpha: (f32, f32, f32, f32),
    /// The swatch cut in two, then the box of the hex field.
    swatch: (f32, f32, f32, f32),
    hex: (f32, f32, f32, f32),
}

/// A slider with the reach of its thumb, where a press takes it.
fn with_thumb((x, y, w, h): (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
    (
        x - THUMB_W / 2.0,
        y - THUMB_REACH,
        w + THUMB_W,
        h + 2.0 * THUMB_REACH,
    )
}

pub struct ThemeEditor {
    name: String,
    target: PathBuf,
    /// Working copy; the app previews it live.
    theme: Theme,
    /// The theme as its file has it: read when the editor opened, then
    /// written by a save. A closed editor gives it back.
    saved: Theme,
    shape: Shape,
    list: List,
    selected: usize,
    /// Picker state for the selected role; kept besides the RGB so hue
    /// survives while saturation or value sit at zero.
    hsv: (f32, f32, f32),
    hex_entry: Option<TextField>,
    /// Caret offsets for the open hex field, measured while drawing so a
    /// later click can place the caret without a painter.
    hex_offsets: Vec<f32>,
    drag: Option<Part>,
    panel: PanelDrag,
    /// Created on first copy or paste, kept alive for X11.
    clipboard: Option<arboard::Clipboard>,
    geometry: Geometry,
}

impl ThemeEditor {
    /// None when the file does not load. `user_dir` is the user's themes
    /// folder, where the copy of a bundled theme is saved.
    pub fn new(path: &Path, user_dir: Option<PathBuf>) -> Option<ThemeEditor> {
        let theme = theme::load_file(path)?;
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let first = theme::role(&theme, 0);
        Some(ThemeEditor {
            name,
            target: save_target(path, user_dir.as_deref()),
            hsv: rgb_to_hsv(first.r, first.g, first.b),
            saved: theme.clone(),
            theme,
            shape: shape(),
            list: List::default(),
            selected: 0,
            hex_entry: None,
            hex_offsets: Vec::new(),
            drag: None,
            panel: PanelDrag::default(),
            clipboard: None,
            geometry: Geometry::default(),
        })
    }

    /// The theme as currently edited, for the app to preview.
    pub fn current(&self) -> Theme {
        self.theme.clone()
    }

    fn color(&self) -> Rgba {
        theme::role(&self.theme, self.selected)
    }

    /// The selected role's color in the file.
    fn before(&self) -> Rgba {
        theme::role(&self.saved, self.selected)
    }

    /// Whether a color differs from the file's: the mark after the
    /// name shows then.
    fn changed(&self) -> bool {
        self.theme != self.saved
    }

    /// A click on the picker's swatch at `x`: its left half, the color
    /// before, puts that color back with its opacity. Its right half,
    /// the color now, does nothing.
    fn put_back(&mut self, x: f32) -> OverlayResult {
        let (left, _, w, _) = self.geometry.swatch;
        let before = self.before();
        if x >= left + (w / 2.0).floor() || before == self.color() {
            return OverlayResult::Open;
        }
        self.set_color(before);
        self.sync_picker();
        OverlayResult::Apply(Action::PreviewTheme(Box::new(self.theme.clone())))
    }

    /// Adopts the selected role's color into the picker state.
    fn sync_picker(&mut self) {
        let c = self.color();
        self.hsv = rgb_to_hsv(c.r, c.g, c.b);
    }

    fn set_color(&mut self, c: Rgba) {
        *theme::role_mut(&mut self.theme, self.selected) = c;
    }

    /// Applies the picker state to the selected role, keeping its alpha.
    fn apply_picker(&mut self) -> OverlayResult {
        let (h, s, v) = self.hsv;
        let (r, g, b) = hsv_to_rgb(h, s, v);
        let a = self.color().a;
        self.set_color(Rgba { r, g, b, a });
        OverlayResult::Apply(Action::PreviewTheme(Box::new(self.theme.clone())))
    }

    /// Makes a color the current one: the hex field closes and the
    /// picker takes the color. The scroll is the caller's.
    fn set_current(&mut self, role: usize) {
        self.selected = role.min(theme::ROLES.len() - 1);
        self.hex_entry = None;
        self.sync_picker();
    }

    fn select(&mut self, role: usize) {
        self.set_current(role);
        self.list.show(&self.shape, self.selected);
    }

    fn step(&mut self, delta: i32) {
        let next = if delta > 0 {
            (self.selected + 1).min(theme::ROLES.len() - 1)
        } else {
            self.selected.saturating_sub(1)
        };
        self.select(next);
    }

    /// Writes the theme to its target, the user's folder created on the
    /// way. A save that fails is a notice with the reason, and the
    /// editor stays open with the edits.
    fn save(&mut self) -> OverlayResult {
        let written = match self.target.parent() {
            Some(dir) => std::fs::create_dir_all(dir),
            None => Ok(()),
        }
        .and_then(|()| theme::save(&self.target, &self.theme));
        if let Err(err) = written {
            return OverlayResult::Apply(Action::Notice(format!(
                "Cannot save the theme to {}: {err}",
                self.target.display()
            )));
        }
        self.saved = self.theme.clone();
        OverlayResult::Apply(Action::SetTheme(self.target.clone()))
    }

    fn hex_key(&mut self, key: &Key, ctrl: bool, shift: bool) -> OverlayResult {
        match key {
            Key::Named(NamedKey::Escape) => {
                self.hex_entry = None;
                return OverlayResult::Open;
            }
            Key::Named(NamedKey::Enter) => {
                let buffer = self.hex_text();
                if let Some(c) = theme::parse_hex(&buffer) {
                    self.hex_entry = None;
                    self.set_color(c);
                    self.sync_picker();
                    return OverlayResult::Apply(Action::PreviewTheme(Box::new(
                        self.theme.clone(),
                    )));
                }
                return OverlayResult::Open;
            }
            _ => {}
        }
        if let Some(field) = self.hex_entry.as_mut() {
            field.key(key, ctrl, shift);
        }
        OverlayResult::Open
    }

    /// The hex under edit, empty when the field is closed.
    fn hex_text(&self) -> String {
        self.hex_entry
            .as_ref()
            .map(|f| f.text().to_string())
            .unwrap_or_default()
    }

    /// Opens the hex field on the selected role with everything selected,
    /// so the first keystroke replaces the value.
    fn open_hex(&mut self) {
        let mut field = TextField::new(theme::hex_string(self.color()));
        field.select_all();
        self.hex_entry = Some(field);
    }

    /// Copies the hex under edit, or the selected role's value.
    fn copy_hex(&mut self) {
        let text = match self.hex_entry.as_ref() {
            Some(field) if !field.selected_text().is_empty() => field.selected_text().to_string(),
            Some(field) => field.text().to_string(),
            None => theme::hex_string(self.color()),
        };
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        if let Some(clipboard) = self.clipboard.as_mut() {
            if let Err(err) = clipboard.set_text(text) {
                eprintln!("oryx: clipboard copy failed: {err}");
            }
        }
    }

    /// Pastes into the hex field when it is open, otherwise applies a
    /// pasted hex color directly. A missing `#` prefix is tolerated.
    fn paste_hex(&mut self) -> OverlayResult {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        let Some(text) = self
            .clipboard
            .as_mut()
            .and_then(|clipboard| clipboard.get_text().ok())
        else {
            return OverlayResult::Open;
        };
        let text = text.trim().to_string();
        if let Some(field) = self.hex_entry.as_mut() {
            field.insert(&text);
            return OverlayResult::Open;
        }
        let color = theme::parse_hex(&text).or_else(|| theme::parse_hex(&format!("#{text}")));
        if let Some(c) = color {
            self.set_color(c);
            self.sync_picker();
            return OverlayResult::Apply(Action::PreviewTheme(Box::new(self.theme.clone())));
        }
        OverlayResult::Open
    }

    /// Follows the pointer with the part a press took.
    fn picker_at(&mut self, x: f32, y: f32) -> OverlayResult {
        let Some(part) = self.drag else {
            return OverlayResult::Open;
        };
        // A part with no width, in a window too narrow for it, picks
        // its first value.
        let share = |from: f32, len: f32, at: f32| {
            if len > 0.0 {
                ((at - from) / len).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        match part {
            Part::Move => {
                self.panel.to(x, y, self.geometry.seat);
                OverlayResult::Open
            }
            Part::Sv => {
                let (sx, sy, sw, sh) = self.geometry.sv;
                self.hsv.1 = share(sx, sw, x);
                self.hsv.2 = 1.0 - share(sy, sh, y);
                self.apply_picker()
            }
            Part::Hue => {
                let (hx, _, hw, _) = self.geometry.hue;
                self.hsv.0 = (share(hx, hw, x) * 360.0).min(359.9);
                self.apply_picker()
            }
            Part::Alpha => {
                let (ax, _, aw, _) = self.geometry.alpha;
                let a = (share(ax, aw, x) * 255.0).round() as u8;
                let mut c = self.color();
                c.a = a;
                self.set_color(c);
                OverlayResult::Apply(Action::PreviewTheme(Box::new(self.theme.clone())))
            }
        }
    }

    /// Places the panel in a window of `w` by `h` and records where its
    /// parts are, for the frame and for the clicks after it. The panel
    /// opens at the right side of the window, centered in its height,
    /// as high as its colors need up to a share of the window. A low
    /// window takes from the square first: the list keeps three rows.
    fn seat(&mut self, w: f32, h: f32, hint_lines: usize) {
        let panel_w = PANEL_W.min(w - 40.0);
        // The panel less its square and its list.
        let rest = HEADER_H + PICKER_REST + GAP + parts::help_footer_h(hint_lines);
        let least_list = list::LABEL_H + 3.0 * ROW;
        let panel_h = (rest + SV_H + self.shape.height())
            .min((h * MOST_H).floor())
            .max(rest + SV_LEAST + least_list);
        let sv_h = (panel_h - rest - least_list).clamp(SV_LEAST, SV_H);
        let seat = ((w - panel_w - EDGE).floor(), ((h - panel_h) / 2.0).floor());
        let (px, py) = self.panel.place(seat, panel_w, w, h);
        let (left, inner) = (px + MARGIN, (panel_w - 2.0 * MARGIN).max(0.0));
        let sv = (left, py + HEADER_H + PICK_PAD, inner, sv_h);
        let hue = (left, sv.1 + sv_h + PART_GAP, inner, SLIDER_H);
        let alpha = (left, hue.1 + SLIDER_H + SLIDER_GAP, inner, SLIDER_H);
        let hex_top = alpha.1 + SLIDER_H + PART_GAP;
        self.geometry = Geometry {
            panel: (px, py, panel_w, panel_h),
            seat,
            sv,
            hue,
            alpha,
            swatch: (left, hex_top, HEX_H, HEX_H),
            hex: (left + HEX_H + 8.0, hex_top, HEX_W, HEX_H),
        };
        let list_top = hex_top + HEX_H + PICK_PAD;
        let place = (px, list_top, panel_w, panel_h - rest - sv_h);
        self.list.seat(&self.shape, place, None);
    }

    /// The header's title as it fits in `room`: the theme's name, cut
    /// when it is too long, then the mark of a changed color.
    fn title(&self, painter: &mut Painter, room: f32) -> String {
        let mark = if self.changed() { " \u{2022}" } else { "" };
        let mark_w = parts::title_width(painter, mark);
        let name = parts::fitted_title(painter, &self.name, room - mark_w);
        format!("{name}{mark}")
    }

    /// The line above the keys: the file a save writes.
    fn note(&self) -> String {
        let file = self
            .target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        format!("Saves to {file}")
    }

    /// The square, the two sliders, then the row of the hex: the swatch
    /// cut in two, the field, and the color before when it differs.
    fn draw_picker(&mut self, painter: &mut Painter, theme: &Theme, caret_lit: bool) {
        let Geometry {
            panel,
            sv,
            hue,
            alpha,
            swatch,
            hex,
            ..
        } = self.geometry;
        let ui = &theme.ui;
        let fg = ui.overlay_fg;
        let edge = with_alpha(fg, parts::SWATCH_EDGE);
        let outline = |painter: &mut Painter, (x, y, w, h): (f32, f32, f32, f32), color: Rgba| {
            painter.stroke(x + 0.5, y + 0.5, w - 1.0, h - 1.0, CORNER, 1.0, color);
        };

        // Saturation across and value down, under the current hue.
        let hue_now = self.hsv.0;
        painter.shade(sv.0, sv.1, sv.2, sv.3, CORNER, |u, v| {
            let (r, g, b) = hsv_to_rgb(hue_now, u, 1.0 - v);
            Rgba { r, g, b, a: 255 }
        });
        outline(painter, sv, edge);
        let tx = sv.0 + self.hsv.1 * sv.2;
        let ty = sv.1 + (1.0 - self.hsv.2) * sv.3;
        painter.stroke(tx - 5.0, ty - 5.0, 10.0, 10.0, 5.0, 2.0, WHITE);
        painter.stroke(tx - 6.0, ty - 6.0, 12.0, 12.0, 6.0, 1.0, BLACK);

        painter.shade(hue.0, hue.1, hue.2, hue.3, SLIDER_H / 2.0, |u, _| {
            let (r, g, b) = hsv_to_rgb(u * 360.0, 1.0, 1.0);
            Rgba { r, g, b, a: 255 }
        });
        thumb(painter, theme, hue.0 + (self.hsv.0 / 360.0) * hue.2, hue.1);

        let now = self.color();
        painter.shade(
            alpha.0,
            alpha.1,
            alpha.2,
            alpha.3,
            SLIDER_H / 2.0,
            |u, v| {
                let ground = checker(u, v, alpha.2, alpha.3);
                let blend = |c: u8| ((c as f32 * u) + ground as f32 * (1.0 - u)) as u8;
                Rgba {
                    r: blend(now.r),
                    g: blend(now.g),
                    b: blend(now.b),
                    a: 255,
                }
            },
        );
        let ax = alpha.0 + (f32::from(now.a) / 255.0) * alpha.2;
        thumb(painter, theme, ax, alpha.1);

        // Each half of the swatch is over the panel alone, so a clear
        // color shows as it is.
        let before = self.before();
        let (bx, by, bw, bh) = swatch;
        let half = (bw / 2.0).floor();
        painter.clip(Some((bx, by, half, bh)));
        painter.fill(bx, by, bw, bh, CORNER, before);
        painter.clip(Some((bx + half, by, bw - half, bh)));
        painter.fill(bx, by, bw, bh, CORNER, now);
        painter.clip(None);
        outline(painter, swatch, edge);

        let (hx, hy, hw, hh) = hex;
        let text_x = hx + HEX_PAD;
        let text_top = centered(painter, CODE_FAMILY, hy, hh, HEX_TEXT);
        let mut offsets = Vec::new();
        match &self.hex_entry {
            Some(field) => {
                let text = field.text();
                let state = if theme::parse_hex(text).is_some() {
                    Field::Keys
                } else {
                    Field::Wrong
                };
                parts::field_box(painter, theme, hex, CORNER, state);
                // A text longer than a color stays in the box.
                painter.clip(Some((hx + 1.0, hy, hw - 2.0, hh)));
                let positions = painter.boundaries(text, CODE_FAMILY, HEX_TEXT, 400);
                let (bar_top, bar_h) = (hy + 4.0, hh - 8.0);
                if let Some(range) = field.selection() {
                    let from = field.offset_of(range.start, &positions);
                    let to = field.offset_of(range.end, &positions);
                    // On right-to-left text the end stands left of the start.
                    let (from, to) = (from.min(to), from.max(to));
                    let fill = ui.selection_bg;
                    painter.fill(text_x + from, bar_top, to - from, bar_h, 0.0, fill);
                }
                painter.text(text_x, text_top, text, CODE_FAMILY, HEX_TEXT, 400, fg);
                if caret_lit {
                    let caret = field.caret_offset(&positions);
                    painter.fill(text_x + caret + 1.0, bar_top, 1.5, bar_h, 0.0, fg);
                }
                painter.clip(None);
                offsets = positions;
            }
            None => {
                parts::field_box(painter, theme, hex, CORNER, Field::Rest);
                let text = theme::hex_string(now);
                painter.text(text_x, text_top, &text, CODE_FAMILY, HEX_TEXT, 400, fg);
            }
        }
        self.hex_offsets = offsets;

        if before != now {
            let was = format!("was {}", theme::hex_string(before));
            let left = hx + hw + PART_GAP;
            let width = painter.measure(&was, BODY_FAMILY, LINE_TEXT, 400);
            if left + width <= panel.0 + panel.2 - MARGIN {
                let top = parts::centered_top(painter, hy, hh, LINE_TEXT, 400);
                let color = secondary(fg);
                painter.text(left, top, &was, BODY_FAMILY, LINE_TEXT, 400, color);
            }
        }
    }
}

const WHITE: Rgba = Rgba {
    r: 255,
    g: 255,
    b: 255,
    a: 255,
};
const BLACK: Rgba = Rgba {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// The thumb of a slider at `cx`: a bar in the text's color with an
/// outline in the sidebar's, so it shows over each hue.
fn thumb(painter: &mut Painter, theme: &Theme, cx: f32, slider_top: f32) {
    let (x, y) = (cx - THUMB_W / 2.0, slider_top - THUMB_REACH);
    let h = SLIDER_H + 2.0 * THUMB_REACH;
    let around = theme.ui.sidebar_bg;
    painter.fill(
        x - 1.0,
        y - 1.0,
        THUMB_W + 2.0,
        h + 2.0,
        THUMB_W / 2.0 + 1.0,
        around,
    );
    painter.fill(x, y, THUMB_W, h, THUMB_W / 2.0, theme.ui.overlay_fg);
}

/// The top a line of `family` takes so its capitals are centered in a
/// box of `h` starting at `y`.
fn centered(painter: &mut Painter, family: &str, y: f32, h: f32, size: f32) -> f32 {
    let (top, bottom) = painter.cap_bounds(family, size, 400);
    y + (h - (bottom - top)) / 2.0 - top
}

/// Checkerboard ground for the alpha strip.
fn checker(u: f32, v: f32, w: f32, h: f32) -> u8 {
    let cell = SLIDER_H / 2.0;
    let cx = (u * w / cell) as u32;
    let cy = (v * h / cell) as u32;
    if (cx + cy).is_multiple_of(2) {
        200
    } else {
        150
    }
}

impl Overlay for ThemeEditor {
    fn field_has_keys(&self) -> bool {
        self.hex_entry.is_some()
    }

    fn draw(&mut self, painter: &mut Painter, app_theme: &Theme, caret_lit: bool) {
        let (w, h) = (painter.width(), painter.height());
        let room = PANEL_W.min(w - 40.0) - 2.0 * MARGIN;
        let lines = parts::hint_lines(painter, &HINTS, room)
            .max(parts::hint_lines(painter, &HEX_HINTS, room));
        self.seat(w, h, lines);
        let (px, py, panel_w, panel_h) = self.geometry.panel;
        let ui = &app_theme.ui;
        let (fg, accent) = (ui.overlay_fg, ui.sidebar_dir);
        parts::frame(painter, app_theme, self.geometry.panel);
        let title = self.title(painter, room);
        parts::title(painter, app_theme, px, py, &title);
        parts::rule(painter, app_theme, px, py + HEADER_H, panel_w);
        self.draw_picker(painter, app_theme, caret_lit);
        let (_, list_top, _, _) = self.list.place();
        parts::rule(painter, app_theme, px, list_top - 1.0, panel_w);

        let current_color = parts::current_text(accent, fg, ui.overlay_bg);
        let name_dy = parts::centered_top(painter, 0.0, ROW, NAME_TEXT, 400);
        let value_dy = centered(painter, CODE_FAMILY, 0.0, ROW, VALUE_TEXT);
        let pointed = self.list.pointed(&self.shape);
        let (edited, selected) = (&self.theme, self.selected);
        self.list
            .paint(painter, app_theme, &self.shape, |painter, index, ry| {
                let current = index == selected;
                if current {
                    parts::pill_in(painter, px, ry, panel_w, ROW, Pill::Current(accent));
                } else if pointed == Some(index) {
                    parts::pill_in(painter, px, ry, panel_w, ROW, Pill::Pointed(fg));
                }
                let color = if current { current_color } else { fg };
                painter.text(
                    px + MARGIN,
                    ry + name_dy,
                    theme::ROLES[index].1,
                    BODY_FAMILY,
                    NAME_TEXT,
                    400,
                    color,
                );
                let c = theme::role(edited, index);
                let sx = px + panel_w - MARGIN - SWATCH;
                let box_top = ry + (ROW - SWATCH) / 2.0;
                parts::swatch(painter, fg, (sx, box_top, SWATCH, SWATCH), 4.0, c);
                let hex = theme::hex_string(c);
                let hex_w = painter.measure(&hex, CODE_FAMILY, VALUE_TEXT, 400);
                painter.text(
                    sx - SWATCH_GAP - hex_w,
                    ry + value_dy,
                    &hex,
                    CODE_FAMILY,
                    VALUE_TEXT,
                    400,
                    secondary(fg),
                );
            });

        let foot_top = py + panel_h - parts::help_footer_h(lines);
        parts::rule(painter, app_theme, px, foot_top, panel_w);
        parts::help_line(painter, px, foot_top, room, &self.note(), fg);
        let hints: &[Hint] = if self.hex_entry.is_some() {
            &HEX_HINTS
        } else {
            &HINTS
        };
        parts::help_keys(painter, px, foot_top, room, hints, fg);
    }

    fn key(&mut self, key: &Key, ctrl: bool, shift: bool) -> OverlayResult {
        if ctrl {
            if let Key::Character(c) = key {
                match c.as_str() {
                    "s" | "S" => return self.save(),
                    "c" | "C" => self.copy_hex(),
                    "v" | "V" => return self.paste_hex(),
                    "a" | "A" => {
                        if let Some(field) = self.hex_entry.as_mut() {
                            field.select_all();
                        }
                    }
                    _ => {}
                }
            }
            return OverlayResult::Open;
        }
        if self.hex_entry.is_some() {
            return self.hex_key(key, ctrl, shift);
        }
        match key {
            Key::Named(NamedKey::Escape) => return OverlayResult::Close,
            Key::Named(NamedKey::ArrowDown) => self.step(1),
            Key::Named(NamedKey::ArrowUp) => self.step(-1),
            Key::Named(NamedKey::Enter) => self.open_hex(),
            _ => {}
        }
        OverlayResult::Open
    }

    fn click(&mut self, x: f32, y: f32) -> OverlayResult {
        let (px, py, pw, ph) = self.geometry.panel;
        if x < px || x > px + pw || y < py || y > py + ph {
            return OverlayResult::Close;
        }
        if inside(self.geometry.hex, x, y) {
            if self.hex_entry.is_none() {
                // The first click opens the field with everything selected;
                // later ones place the caret.
                self.open_hex();
                return OverlayResult::Open;
            }
            let text_x = self.geometry.hex.0 + HEX_PAD;
            let offsets = std::mem::take(&mut self.hex_offsets);
            if let Some(field) = self.hex_entry.as_mut() {
                field.click(x - text_x, &offsets, Instant::now());
            }
            self.hex_offsets = offsets;
            return OverlayResult::Open;
        }
        self.hex_entry = None;
        if y < py + HEADER_H {
            self.drag = Some(Part::Move);
            self.panel.press(x, y, px, py);
            return OverlayResult::Open;
        }
        if inside(self.geometry.swatch, x, y) {
            return self.put_back(x);
        }
        let parts = [
            (Part::Sv, self.geometry.sv),
            (Part::Hue, with_thumb(self.geometry.hue)),
            (Part::Alpha, with_thumb(self.geometry.alpha)),
        ];
        if let Some((part, _)) = parts.into_iter().find(|(_, rect)| inside(*rect, x, y)) {
            self.drag = Some(part);
            return self.picker_at(x, y);
        }
        // The strip of the scrollbar takes the thumb, and no color.
        if self.list.press(x, y) {
            return OverlayResult::Open;
        }
        if let Some(index) = self.list.row_at(&self.shape, x, y) {
            // The row stays under the pointer for a second click.
            self.set_current(index);
            self.list.show_clicked(&self.shape, self.selected);
        }
        OverlayResult::Open
    }

    fn drag(&mut self, x: f32, y: f32) -> OverlayResult {
        if self.list.drag(y) {
            return OverlayResult::Open;
        }
        self.picker_at(x, y)
    }

    fn release(&mut self) {
        self.drag = None;
        self.panel.release();
        self.list.release();
    }

    /// The row under the pointer is worked out by the frame. A part of
    /// the picker or the header that is held has the mouse: no row is
    /// pointed at while the pointer passes over the list.
    fn point(&mut self, at: Option<(f32, f32)>) -> bool {
        let at = at.filter(|_| self.drag.is_none());
        self.list.point(&self.shape, at)
    }

    fn scroll(&mut self, lines: f32) -> OverlayResult {
        self.list.scroll_by(lines * ROW);
        OverlayResult::Open
    }

    fn bar_hides_at(&self) -> Option<Instant> {
        self.list.bar_hides_at()
    }

    fn end_bar_time(&mut self, now: Instant) -> bool {
        self.list.end_bar_time(now)
    }
}

/// Where edits of this theme file get saved: the file itself, or a
/// fresh copy when it belongs to the shipped collection, in the user's
/// themes folder, since the bundled folder is read-only on a package
/// install, or beside the file on a run with no home.
pub fn save_target(path: &Path, user_dir: Option<&Path>) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if theme::is_bundled(stem) {
        let dir = user_dir.unwrap_or_else(|| path.parent().unwrap_or(Path::new(".")));
        duplicate_path(dir, stem, |_| false)
    } else {
        path.to_path_buf()
    }
}

/// Hue in degrees [0, 360), saturation and value in [0, 1], to RGB bytes.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = h.rem_euclid(360.0) / 60.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    (to_byte(r + m), to_byte(g + m), to_byte(b + m))
}

fn to_byte(f: f32) -> u8 {
    (f * 255.0).round().clamp(0.0, 255.0) as u8
}

/// RGB bytes to hue in degrees [0, 360), saturation and value in [0, 1].
pub fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == rf {
        60.0 * ((gf - bf) / d)
    } else if max == gf {
        60.0 * ((bf - rf) / d + 2.0)
    } else {
        60.0 * ((rf - gf) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h.rem_euclid(360.0), s, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::fonts::FontStore;
    use tiny_skia::Pixmap;

    fn nord() -> ThemeEditor {
        ThemeEditor::new(Path::new("themes/nord.toml"), None).expect("nord loads")
    }

    fn drawn(editor: &mut ThemeEditor, fonts: &mut FontStore, w: u32, h: u32) -> Pixmap {
        let mut pixmap = Pixmap::new(w, h).unwrap();
        let mut painter = Painter::new(&mut pixmap, fonts, None, 1.0);
        editor.draw(&mut painter, &Theme::default_dark(), true);
        pixmap
    }

    /// The middle of the row of color `index` in the window, as the
    /// last frame placed the list.
    fn row_mid(editor: &ThemeEditor, index: usize) -> f32 {
        let (_, top, _, _) = editor.list.place();
        top - editor.list.scroll() + editor.shape.row_top(index) + ROW / 2.0
    }

    fn rgb(pixmap: &Pixmap, x: f32, y: f32) -> (u8, u8, u8) {
        let p = pixmap.pixel(x as u32, y as u32).unwrap();
        (p.red(), p.green(), p.blue())
    }

    /// Types a color in the hex field and applies it.
    fn type_hex(editor: &mut ThemeEditor, hex: &str) {
        editor.key(&Key::Named(NamedKey::Enter), false, false);
        for ch in hex.chars() {
            editor.key(&Key::Character(ch.to_string().into()), false, false);
        }
        editor.key(&Key::Named(NamedKey::Enter), false, false);
    }

    #[test]
    fn hsv_hits_known_corners() {
        assert_eq!(hsv_to_rgb(0.0, 1.0, 1.0), (255, 0, 0));
        assert_eq!(hsv_to_rgb(120.0, 1.0, 1.0), (0, 255, 0));
        assert_eq!(hsv_to_rgb(240.0, 1.0, 1.0), (0, 0, 255));
        assert_eq!(hsv_to_rgb(0.0, 0.0, 1.0), (255, 255, 255));
        assert_eq!(hsv_to_rgb(180.0, 1.0, 0.0), (0, 0, 0));
    }

    #[test]
    fn rgb_hsv_round_trips_within_one() {
        for (r, g, b) in [
            (255u8, 0u8, 0u8),
            (12, 200, 99),
            (240, 240, 240),
            (1, 2, 3),
            (128, 64, 200),
            (99, 179, 164),
        ] {
            let (h, s, v) = rgb_to_hsv(r, g, b);
            let (r2, g2, b2) = hsv_to_rgb(h, s, v);
            assert!(
                (r as i16 - r2 as i16).abs() <= 1
                    && (g as i16 - g2 as i16).abs() <= 1
                    && (b as i16 - b2 as i16).abs() <= 1,
                "({r},{g},{b}) round-tripped to ({r2},{g2},{b2})"
            );
        }
    }

    /// The color field has the keys from Enter to Escape, so its caret
    /// blinks; the list of roles alone has no caret.
    #[test]
    fn the_color_field_has_the_keys_while_it_is_open() {
        let mut editor = nord();
        assert!(!editor.field_has_keys(), "the list of roles");
        editor.key(&Key::Named(NamedKey::Enter), false, false);
        assert!(editor.field_has_keys(), "the color field open");
        assert!(!editor.field_takes_text(), "a hex color is no text");
        editor.key(&Key::Named(NamedKey::Escape), false, false);
        assert!(!editor.field_has_keys(), "the color field closed");
    }

    /// A bundled theme is saved as a copy in the user's folder, never
    /// beside the bundled file, read-only on a package install (Task
    /// 339, claim 16 of the hunt of 1.3.0); a custom theme is saved in
    /// place; without a user folder the copy goes beside the file.
    #[test]
    fn bundled_theme_saves_to_copy_in_the_users_folder() {
        let user = Path::new("/home/someone/.local/share/oryx/themes");
        let bundled = save_target(Path::new("/usr/share/oryx/themes/dracula.toml"), Some(user));
        assert_eq!(bundled, user.join("dracula-copy.toml"));
        let own = save_target(
            Path::new("/usr/share/oryx/themes/my-own-theme.toml"),
            Some(user),
        );
        assert_eq!(own, Path::new("/usr/share/oryx/themes/my-own-theme.toml"));
        let homeless = save_target(Path::new("themes/dracula.toml"), None);
        assert_eq!(homeless, Path::new("themes/dracula-copy.toml"));
    }

    /// A save that fails is a notice with the reason, not a line on
    /// stderr: the user's folder is created on the way, and here its
    /// parent refuses.
    #[cfg(unix)]
    #[test]
    fn a_save_that_fails_is_a_notice() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("oryx-editor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let mut editor = ThemeEditor::new(Path::new("themes/nord.toml"), Some(dir.join("themes")))
            .expect("nord loads");
        let result = editor.key(&Key::Character("s".into()), true, false);
        assert!(
            matches!(result, OverlayResult::Apply(Action::Notice(ref text)) if text.contains("nord-copy")),
            "a notice naming the file"
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The seven groups of the theme file, each with its label in
    /// capitals, and a row per color.
    #[test]
    fn the_list_has_a_group_per_group_of_the_theme_file() {
        let groups = [
            (0, "SURFACE"),
            (2, "HEADINGS"),
            (8, "TEXT"),
            (16, "BLOCKS"),
            (26, "SYNTAX"),
            (35, "ALERTS"),
            (40, "UI"),
        ];
        assert_eq!(theme::ROLES.len(), 51);
        assert_eq!(shape(), Shape::grouped(51, &groups).rows_of(ROW));
        for (group, _) in theme::ROLES {
            let label = LABELS.iter().find(|(name, _)| name == group);
            let label = label.unwrap_or_else(|| panic!("{group} has no label"));
            assert_eq!(label.1, group.to_uppercase());
        }
    }

    /// The editor opens at the right side of the window, centered in
    /// its height, with the picker's parts between its margins. In a
    /// window with room for each color it is as high as they need.
    #[test]
    fn the_editor_opens_at_the_right_side_of_the_window() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        drawn(&mut editor, &mut fonts, 1000, 700);
        let (px, py, pw, ph) = editor.geometry.panel;
        assert_eq!((pw, ph), (PANEL_W, 630.0), "90% of the window's height");
        assert_eq!(px + pw, 1000.0 - EDGE);
        assert_eq!(py, 35.0);
        let g = editor.geometry;
        for part in [g.sv, g.hue, g.alpha] {
            assert_eq!((part.0, part.2), (px + MARGIN, pw - 2.0 * MARGIN));
        }
        let (_, list_top, _, list_h) = editor.list.place();
        assert_eq!(list_top, py + HEADER_H + PICKER_REST + SV_H);
        assert!(g.hex.1 + g.hex.3 + PICK_PAD == list_top, "the hex row");
        assert!(list_h > 10.0 * ROW, "{list_h}");

        drawn(&mut editor, &mut fonts, 1000, 3000);
        let (_, _, _, list_h) = editor.list.place();
        assert_eq!(list_h, editor.shape.height(), "each color shows");
    }

    /// A click on a row selects its color and the picker takes it. A
    /// click on a label selects nothing.
    #[test]
    fn a_click_on_a_row_selects_its_color() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        drawn(&mut editor, &mut fonts, 1000, 700);
        let x = editor.geometry.panel.0 + 60.0;
        editor.click(x, row_mid(&editor, 3));
        assert_eq!(editor.selected, 3);
        let c = editor.color();
        assert_eq!(editor.hsv, rgb_to_hsv(c.r, c.g, c.b));
        // The label of the second group, between rows 1 and 2.
        let label = row_mid(&editor, 2) - ROW / 2.0 - list::LABEL_H / 2.0;
        editor.click(x, label);
        assert_eq!(editor.selected, 3, "a label is no color");
        // The keys bring a row into view, and the wheel moves the rows.
        for _ in 0..40 {
            editor.key(&Key::Named(NamedKey::ArrowDown), false, false);
        }
        assert_eq!(editor.selected, 43);
        assert!(editor.list.scroll() > 0.0);
        let (rows_top, rows_end) = editor.list.rows_span();
        let mid = row_mid(&editor, 43);
        assert!(mid - ROW / 2.0 >= rows_top && mid + ROW / 2.0 <= rows_end);
        let before = editor.list.scroll();
        editor.scroll(-2.0);
        assert_eq!(editor.list.scroll(), before - 2.0 * ROW);
    }

    /// A click leaves its row under the pointer: the list moves the
    /// least that shows the row whole, so two clicks at one place
    /// select one color. At the list's end, or under the label on a
    /// row that the label cuts.
    fn two_clicks_select_one_color(end: bool) {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        drawn(&mut editor, &mut fonts, 1000, 700);
        editor.list.scroll_by(3.5 * ROW);
        let x = editor.geometry.panel.0 + 60.0;
        let (rows_top, rows_end) = editor.list.rows_span();
        let y = if end { rows_end - 2.0 } else { rows_top + 2.0 };
        // A label can be at the edge: the rows move until a row is.
        while editor.list.row_at(&editor.shape, x, y).is_none() {
            editor.list.scroll_by(4.0);
        }
        let row = editor.list.row_at(&editor.shape, x, y).unwrap();
        editor.click(x, y);
        assert_eq!(editor.selected, row);
        assert_eq!(
            editor.list.row_at(&editor.shape, x, y),
            Some(row),
            "the clicked row stays under the pointer"
        );
        let mid = row_mid(&editor, row);
        assert!(
            mid - ROW / 2.0 >= rows_top && mid + ROW / 2.0 <= rows_end,
            "the clicked row is whole"
        );
        editor.click(x, y);
        assert_eq!(editor.selected, row, "the second click");
    }

    #[test]
    fn two_clicks_in_the_fade_at_the_lists_end_select_one_color() {
        two_clicks_select_one_color(true);
    }

    #[test]
    fn two_clicks_in_the_fade_under_the_label_select_one_color() {
        two_clicks_select_one_color(false);
    }

    /// A press on the strip of the scrollbar takes the thumb: it
    /// selects no color and does not move the panel.
    #[test]
    fn the_strip_takes_the_thumb_and_selects_no_color() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        drawn(&mut editor, &mut fonts, 1000, 700);
        let (px, _, pw, _) = editor.geometry.panel;
        let (_, list_top, _, list_h) = editor.list.place();
        let strip = px + pw - 6.0;
        editor.click(strip, list_top + list_h - 2.0);
        assert_eq!(editor.selected, 0);
        assert!(editor.list.scroll() > 0.0, "the list jumped");
        let jumped = editor.list.scroll();
        editor.drag(strip, list_top + 40.0);
        assert!(editor.list.scroll() < jumped, "dragging up scrolls back");
        let panel = editor.geometry.panel;
        editor.release();
        editor.drag(strip, list_top + 80.0);
        drawn(&mut editor, &mut fonts, 1000, 700);
        assert_eq!(editor.geometry.panel, panel);
    }

    /// The pointer asks for a frame when the row under it changes. A
    /// part of the picker that is held has the mouse: a drag that goes
    /// over the list points at no row.
    #[test]
    fn the_pointer_names_its_row_and_none_while_a_part_is_held() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        drawn(&mut editor, &mut fonts, 1000, 700);
        let x = editor.geometry.panel.0 + 60.0;
        let (second, third) = (row_mid(&editor, 1), row_mid(&editor, 2));
        assert!(editor.point(Some((x, second))), "a row and the bar");
        assert_eq!(editor.list.pointed(&editor.shape), Some(1));
        assert!(
            !editor.point(Some((x + 20.0, second + 3.0))),
            "the same row"
        );
        assert!(editor.point(Some((x, third))), "another row");
        let sv = editor.geometry.sv;
        editor.click(sv.0 + 20.0, sv.1 + 20.0);
        assert_eq!(editor.drag, Some(Part::Sv));
        editor.point(Some((x, third)));
        assert_eq!(
            editor.list.pointed(&editor.shape),
            None,
            "the square is held"
        );
        editor.drag(x, third);
        assert_eq!(editor.hsv.2, 0.0, "under the square: no value");
        editor.release();
        editor.point(Some((x, third)));
        assert_eq!(editor.list.pointed(&editor.shape), Some(2));
        assert!(editor.point(None), "the pointer left the window");
    }

    /// A press on a slider takes it where its thumb reaches, above and
    /// under it and past its two ends.
    #[test]
    fn a_slider_is_taken_where_its_thumb_reaches() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        drawn(&mut editor, &mut fonts, 1000, 700);
        let hue = editor.geometry.hue;
        editor.click(hue.0 + hue.2 / 2.0, hue.1 - THUMB_REACH + 0.5);
        assert_eq!(editor.drag, Some(Part::Hue));
        assert!((editor.hsv.0 - 180.0).abs() < 1.0, "{}", editor.hsv.0);
        editor.release();
        let alpha = editor.geometry.alpha;
        editor.click(alpha.0 - 2.0, alpha.1 + alpha.3 + THUMB_REACH - 0.5);
        assert_eq!(editor.drag, Some(Part::Alpha));
        assert_eq!(editor.color().a, 0, "the left end");
        editor.drag(alpha.0 + alpha.2 + 50.0, alpha.1);
        assert_eq!(editor.color().a, 255, "the right end");
        editor.release();
        assert_eq!(editor.drag, None);
    }

    /// The color before is the one of the file: read when the editor
    /// opened, then written by a save.
    #[test]
    fn the_color_before_is_the_one_of_the_file() {
        let dir = std::env::temp_dir().join(format!("oryx-before-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mine.toml");
        std::fs::copy("themes/nord.toml", &file).unwrap();
        let mut editor = ThemeEditor::new(&file, None).expect("the copy loads");
        let first = editor.color();
        assert_eq!(editor.before(), first);
        type_hex(&mut editor, "#102030");
        let typed = theme::parse_hex("#102030").unwrap();
        assert_eq!(editor.color(), typed);
        assert_eq!(editor.before(), first, "the file's color");
        editor.key(&Key::Named(NamedKey::ArrowDown), false, false);
        assert_eq!(editor.before(), editor.color(), "another color, unchanged");
        editor.key(&Key::Named(NamedKey::ArrowUp), false, false);
        let result = editor.key(&Key::Character("s".into()), true, false);
        assert!(matches!(result, OverlayResult::Apply(Action::SetTheme(_))));
        assert_eq!(editor.before(), typed, "the saved color");
        let on_disk = theme::load_file(&file).unwrap();
        assert_eq!(theme::role(&on_disk, 0), typed);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The swatch of the picker shows the color before at its left and
    /// the color now at its right, and "was" names the color before
    /// while the two differ.
    #[test]
    fn the_swatch_shows_the_color_before_and_the_color_now() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        let before = editor.color();
        let same = drawn(&mut editor, &mut fonts, 1000, 700);
        type_hex(&mut editor, "#D01020");
        let changed = drawn(&mut editor, &mut fonts, 1000, 700);
        let (sx, sy, sw, sh) = editor.geometry.swatch;
        let (left, right) = (sx + sw / 4.0, sx + 3.0 * sw / 4.0);
        let mid = sy + sh / 2.0;
        let was = (before.r, before.g, before.b);
        assert_eq!(rgb(&same, left, mid), was);
        assert_eq!(rgb(&same, right, mid), was);
        assert_eq!(rgb(&changed, left, mid), was);
        assert_eq!(rgb(&changed, right, mid), (0xD0, 0x10, 0x20));
        // The text after the field, looked for by its ink.
        let (hx, hy, hw, hh) = editor.geometry.hex;
        let ink = |pixmap: &Pixmap| {
            let ground = rgb(pixmap, hx + hw + 4.0, hy + 2.0);
            let mut count = 0;
            for x in 0..90 {
                for y in 0..hh as u32 {
                    let at = (hx + hw + PART_GAP + x as f32, hy + y as f32);
                    count += usize::from(rgb(pixmap, at.0, at.1) != ground);
                }
            }
            count
        };
        assert_eq!(ink(&same), 0, "no color before to name");
        assert!(ink(&changed) > 40, "was #2E3440");
    }

    /// A click on the left half of the picker's swatch, the color
    /// before, puts the color of the file back with its opacity: the
    /// picker and the page follow, and an open hex field closes. The
    /// right half, the color now, does nothing.
    #[test]
    fn a_click_on_the_color_before_puts_it_back() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        let first = editor.color();
        drawn(&mut editor, &mut fonts, 1000, 700);
        let (sx, sy, sw, sh) = editor.geometry.swatch;
        let (left, right, mid) = (sx + sw / 4.0, sx + 3.0 * sw / 4.0, sy + sh / 2.0);
        assert!(matches!(editor.click(left, mid), OverlayResult::Open));
        editor.release();
        assert!(!editor.field_has_keys(), "the swatch opens no field");
        type_hex(&mut editor, "#D0102080");
        assert_eq!(editor.color().a, 0x80);
        assert!(matches!(editor.click(right, mid), OverlayResult::Open));
        editor.release();
        assert_ne!(editor.color(), first, "the color now does nothing");
        assert!(!editor.field_has_keys());
        editor.key(&Key::Named(NamedKey::Enter), false, false);
        let result = editor.click(left, mid);
        editor.release();
        let shown = match result {
            OverlayResult::Apply(Action::PreviewTheme(shown)) => theme::role(&shown, 0),
            _ => panic!("the page follows the color put back"),
        };
        assert_eq!(shown, first);
        assert_eq!(editor.color(), first);
        assert_eq!(editor.hsv, rgb_to_hsv(first.r, first.g, first.b));
        assert!(!editor.field_has_keys(), "the open field closes");
    }

    /// The dot after the name shows while a color differs from the
    /// file: it goes when each changed color is put back.
    #[test]
    fn the_mark_shows_while_a_color_differs_from_the_file() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        drawn(&mut editor, &mut fonts, 1000, 700);
        assert!(!editor.changed());
        type_hex(&mut editor, "#D01020");
        editor.key(&Key::Named(NamedKey::ArrowDown), false, false);
        type_hex(&mut editor, "#10D020");
        assert!(editor.changed());
        let (sx, sy, sw, sh) = editor.geometry.swatch;
        let (left, mid) = (sx + sw / 4.0, sy + sh / 2.0);
        editor.click(left, mid);
        editor.release();
        assert!(editor.changed(), "the first color still differs");
        editor.key(&Key::Named(NamedKey::ArrowUp), false, false);
        editor.click(left, mid);
        editor.release();
        assert!(!editor.changed(), "each color is the file's again");
        let mut pixmap = Pixmap::new(460, 100).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        assert_eq!(editor.title(&mut painter, 388.0), "nord");
    }

    /// The box of the hex field is a field's box: a faint fill and no
    /// outline at rest, the accent while the field has the keys, and
    /// the caution color while its text is no color.
    #[test]
    fn the_hex_field_shows_whether_it_has_the_keys() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        let theme = Theme::default_dark();
        let rest = drawn(&mut editor, &mut fonts, 1000, 700);
        let (hx, hy, hw, _) = editor.geometry.hex;
        let top = (hx + hw / 2.0, hy);
        let color = |c: Rgba| (c.r, c.g, c.b);
        assert_ne!(rgb(&rest, top.0, top.1), color(theme.ui.sidebar_dir));
        assert_ne!(
            rgb(&rest, top.0, top.1),
            color(theme.ui.overlay_bg),
            "the box shows at rest"
        );
        editor.click(hx + 10.0, hy + 10.0);
        assert!(editor.field_has_keys(), "a click on the box opens it");
        let open = drawn(&mut editor, &mut fonts, 1000, 700);
        assert_eq!(rgb(&open, top.0, top.1), color(theme.ui.sidebar_dir));
        editor.key(&Key::Character("z".into()), false, false);
        let wrong = drawn(&mut editor, &mut fonts, 1000, 700);
        assert_eq!(rgb(&wrong, top.0, top.1), color(theme.alerts.caution));
        // A click elsewhere in the panel closes the field.
        let (px, py, _, _) = editor.geometry.panel;
        editor.click(px + 30.0, py + HEADER_H + PICKER_REST + SV_H - 4.0);
        assert!(!editor.field_has_keys());
    }

    /// The name of each shipped theme is whole in the header, with the
    /// mark of a changed color, and the file of its copy is whole on
    /// the line above the keys. A name too long for the header is cut,
    /// and keeps its mark.
    #[test]
    fn the_name_and_the_file_of_each_shipped_theme_are_whole() {
        let mut fonts = FontStore::new();
        let mut pixmap = Pixmap::new(460, 100).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let room = PANEL_W - 2.0 * MARGIN;
        for entry in theme::scan(Path::new("themes")) {
            let mut editor = ThemeEditor::new(&entry.path, None).unwrap();
            type_hex(&mut editor, "#010203");
            let title = editor.title(&mut painter, room);
            assert_eq!(title, format!("{} \u{2022}", entry.name));
            let note = editor.note();
            assert_eq!(note, format!("Saves to {}-copy.toml", entry.name));
            let width = painter.measure(&note, BODY_FAMILY, LINE_TEXT, 400);
            assert!(width <= room, "{note}: {width}");
        }
        let dir = std::env::temp_dir().join(format!("oryx-header-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let name = "a-theme-with-a-very-long-name-of-its-own-and-more";
        let file = dir.join(format!("{name}.toml"));
        std::fs::copy("themes/nord.toml", &file).unwrap();
        let mut editor = ThemeEditor::new(&file, None).unwrap();
        type_hex(&mut editor, "#010203");
        let title = editor.title(&mut painter, room);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(title.ends_with("\u{2026} \u{2022}"), "{title}");
        assert!(parts::title_width(&mut painter, &title) <= room, "{title}");
    }

    /// In a low window the square gives its height first: the list
    /// keeps three rows under its label, and the panel is whole in the
    /// window down to a window 358 px high.
    #[test]
    fn a_low_window_takes_from_the_square_first() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        drawn(&mut editor, &mut fonts, 1000, 600);
        assert_eq!(editor.geometry.sv.3, SV_H, "a window with room");
        for h in [470, 420, 380, 358] {
            drawn(&mut editor, &mut fonts, 1000, h);
            let (_, py, _, ph) = editor.geometry.panel;
            assert!(
                py >= 0.0 && py + ph <= h as f32,
                "{h}: from {py}, {ph} high"
            );
            let (_, list_top, _, list_h) = editor.list.place();
            assert!(
                list_h >= list::LABEL_H + 3.0 * ROW,
                "{h}: the list {list_h}"
            );
            let Geometry { sv, hex, .. } = editor.geometry;
            assert!(
                (SV_LEAST..=SV_H).contains(&sv.3),
                "{h}: the square {}",
                sv.3
            );
            assert_eq!(hex.1 + HEX_H + PICK_PAD, list_top, "{h}: the hex row");
        }
        assert_eq!(editor.geometry.sv.3, SV_LEAST, "the lowest window");
    }

    /// The keys of the footer fit one line of the dialog, with the hex
    /// field closed and open.
    #[test]
    fn the_keys_fit_one_line_of_the_dialog() {
        let mut fonts = FontStore::new();
        let mut pixmap = Pixmap::new(460, 100).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let room = PANEL_W - 2.0 * MARGIN;
        assert_eq!(parts::hint_lines(&mut painter, &HINTS, room), 1);
        assert_eq!(parts::hint_lines(&mut painter, &HEX_HINTS, room), 1);
    }

    /// A window too small for the editor still gets a frame, a click
    /// and a drag, with sizes under zero in its parts. A part of the
    /// picker with no width still picks a color.
    #[test]
    fn the_editor_draws_in_a_window_too_small_for_it() {
        let mut fonts = FontStore::new();
        let mut editor = nord();
        for (w, h) in [(1, 1), (5, 300), (300, 5), (20, 20), (60, 400), (150, 80)] {
            drawn(&mut editor, &mut fonts, w, h);
            let (px, py, _, _) = editor.geometry.panel;
            let Geometry { sv, hue, alpha, .. } = editor.geometry;
            let spots = [
                (px + 4.0, py + 4.0),
                (sv.0, sv.1 + 30.0),
                (hue.0 + 1.0, hue.1 + 5.0),
                (alpha.0 + 1.0, alpha.1 + 5.0),
                (px + 20.0, py + 300.0),
            ];
            for (x, y) in spots {
                editor.click(x, y);
                let (_, s, v) = editor.hsv;
                assert!(s >= 0.0 && v >= 0.0, "{w} by {h}: {s} and {v}");
                editor.drag(x + 9.0, y + 9.0);
                editor.release();
                editor.point(Some((x, y)));
            }
            editor.scroll(3.0);
            drawn(&mut editor, &mut fonts, w, h);
            let (hue, s, v) = editor.hsv;
            assert!((0.0..360.0).contains(&hue), "{w} by {h}: the hue {hue}");
            assert!((0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&v));
        }
    }

    /// Random keys, clicks, drags, wheel steps and window sizes: the
    /// selected color is one of the theme's, the scroll is inside the
    /// list, the picker's state is a color, a released button holds
    /// nothing, and each window gets its frame.
    #[test]
    #[ignore]
    fn fuzz_theme_editor() {
        use proptest::prelude::*;
        use std::cell::RefCell;

        #[derive(Debug, Clone)]
        enum Step {
            Key(NamedKey),
            Letter(&'static str),
            Click(f32, f32),
            Point(Option<(f32, f32)>),
            Drag(f32, f32),
            Release,
            Wheel(f32),
            Resize(f32, f32, f32),
        }

        fn step() -> impl Strategy<Value = Step> {
            let key = prop::sample::select(vec![
                NamedKey::ArrowDown,
                NamedKey::ArrowUp,
                NamedKey::Enter,
                NamedKey::Escape,
                NamedKey::Backspace,
            ]);
            let letter = prop::sample::select(vec!["#", "a", "0", "f", "z"]);
            let scale = prop::sample::select(vec![1.0f32, 1.25, 1.3125]);
            let spot = || (0.0f32..1.0, 0.0f32..1.0);
            prop_oneof![
                6 => key.prop_map(Step::Key),
                3 => letter.prop_map(Step::Letter),
                6 => spot().prop_map(|(x, y)| Step::Click(x, y)),
                4 => prop::option::weighted(0.8, spot()).prop_map(Step::Point),
                4 => spot().prop_map(|(x, y)| Step::Drag(x, y)),
                1 => Just(Step::Release),
                2 => (-8.0f32..8.0).prop_map(Step::Wheel),
                1 => (0.0f32..1400.0, 0.0f32..900.0, scale)
                    .prop_map(|(w, h, scale)| Step::Resize(w, h, scale)),
            ]
        }

        let fonts = RefCell::new(FontStore::new());
        let frame = |editor: &mut ThemeEditor, w: f32, h: f32, scale: f32| {
            let side = |len: f32| ((len * scale) as u32).max(1);
            let mut pixmap = Pixmap::new(side(w), side(h)).unwrap();
            let mut fonts = fonts.borrow_mut();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, scale);
            editor.draw(&mut painter, &Theme::default_dark(), true);
        };
        proptest!(|(steps in prop::collection::vec(step(), 1..60))| {
            let mut editor = nord();
            let (mut w, mut h, mut scale) = (700.0, 500.0, 1.0);
            let mut held = false;
            for step in steps {
                // A frame comes before each event, as in the window.
                editor.seat(w, h, 1);
                let (px, py, pw, ph) = editor.geometry.panel;
                // A point of the unit square, over the panel and the
                // 20 px around it.
                let at = |fx: f32, fy: f32| {
                    (px - 20.0 + fx * (pw + 40.0), py - 20.0 + fy * (ph + 40.0))
                };
                let mut closed = false;
                match step {
                    Step::Key(key) => {
                        let result = editor.key(&Key::Named(key), false, false);
                        closed = matches!(result, OverlayResult::Close);
                    }
                    Step::Letter(letter) => {
                        editor.key(&Key::Character(letter.into()), false, false);
                    }
                    Step::Click(fx, fy) => {
                        let (x, y) = at(fx, fy);
                        closed = matches!(editor.click(x, y), OverlayResult::Close);
                        editor.release();
                        held = false;
                    }
                    Step::Point(spot) => {
                        editor.point(spot.map(|(fx, fy)| at(fx, fy)));
                    }
                    Step::Drag(fx, fy) => {
                        let (x, y) = at(fx, fy);
                        if !held {
                            closed = matches!(editor.click(x, y), OverlayResult::Close);
                            held = !closed;
                        }
                        editor.drag(x + 40.0, y + 30.0);
                    }
                    Step::Release => {
                        editor.release();
                        held = false;
                        prop_assert_eq!(editor.drag, None);
                    }
                    Step::Wheel(lines) => {
                        editor.scroll(lines);
                    }
                    Step::Resize(nw, nh, ns) => {
                        (w, h, scale) = (nw, nh, ns);
                        frame(&mut editor, w, h, scale);
                    }
                }
                if closed {
                    // The window drops a closed editor.
                    editor = nord();
                    held = false;
                }
                prop_assert!(editor.selected < theme::ROLES.len(), "the selected color");
                let (hue, s, v) = editor.hsv;
                prop_assert!((0.0..360.0).contains(&hue), "the hue {}", hue);
                prop_assert!((0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&v));
                prop_assert_eq!(editor.field_has_keys(), editor.hex_entry.is_some());
                editor.seat(w, h, 1);
                let (_, _, _, list_h) = editor.list.place();
                let most = (editor.shape.height() - list_h).max(0.0);
                let scroll = editor.list.scroll();
                prop_assert!((0.0..=most + 0.01).contains(&scroll), "the scroll {} of {}", scroll, most);
            }
            frame(&mut editor, w, h, scale);
        });
    }
}
