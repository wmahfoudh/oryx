//! Theme browser overlay: the scanned collection, light then dark, each
//! with its chip, keyboard navigation with a live preview, and per-row
//! edit, duplicate, delete and rename.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use winit::keyboard::{Key, NamedKey};

use crate::input::DOUBLE_CLICK;
use crate::paint::painter::Painter;
use crate::style::fonts::BODY_FAMILY;
use crate::style::theme::{self, Theme};
use crate::ui::compose;
use crate::ui::icons::{self, Mask};
use crate::ui::list::{List, Shape};
use crate::ui::overlay::{inside, with_alpha, Action, Overlay, OverlayResult, PanelDrag, HEADER_H};
use crate::ui::parts::{
    self, Field, Hint, Pill, CHIP_ROOM, MARGIN, PANEL_W, ROW_H, ROW_TEXT_Y, TEXT,
};
use crate::ui::textfield::TextField;

/// A drawn rename field: the caret offsets of its text and its box.
type RenameBox = (Vec<f32>, (f32, f32, f32, f32));

/// The air between the list and the footer.
const GAP: f32 = 8.0;
/// The side of an icon of a row, and the width of the place a click
/// takes it in.
const ICON: f32 = 12.0;
const ICON_BOX: f32 = 22.0;
/// The room of the dot of the saved theme at the right end of a row,
/// and the dot's radius.
const DOT_SLOT: f32 = 14.0;
const DOT_R: f32 = 3.0;
/// The share of the text's color an icon has, and the full color under
/// the pointer: the sidebar's.
const ICON_IDLE: f32 = 0.65;
/// The panel's height at most, a share of the window's.
const MOST_H: f32 = 0.8;

const HINTS: [Hint; 3] = [
    ("\u{2191} \u{2193}", "Preview"),
    ("Enter", "Apply"),
    ("Esc", "Close"),
];
const RENAME_HINTS: [Hint; 2] = [("Enter", "Rename"), ("Esc", "Cancel")];

/// An icon of a row, from left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Tool {
    Edit,
    Duplicate,
    Delete,
}

impl Tool {
    const ALL: [Tool; 3] = [Tool::Edit, Tool::Duplicate, Tool::Delete];

    fn svg(self) -> &'static str {
        match self {
            Tool::Edit => include_str!("../../assets/icons/theme-edit.svg"),
            Tool::Duplicate => include_str!("../../assets/icons/theme-copy.svg"),
            Tool::Delete => include_str!("../../assets/icons/theme-delete.svg"),
        }
    }
}

struct Row {
    name: String,
    path: PathBuf,
    colors: Option<theme::Preview>,
}

/// Panel geometry cached at draw time for click hit testing.
#[derive(Default, Clone, Copy)]
struct Geometry {
    panel: (f32, f32, f32, f32),
    center: (f32, f32),
    name_x: f32,
    /// The left of the place of each icon, in the order of `Tool::ALL`.
    tools_x: [f32; 3],
    dot_x: f32,
}

impl Geometry {
    /// The icon whose place holds `x`.
    fn tool_at(&self, x: f32) -> Option<Tool> {
        Tool::ALL
            .into_iter()
            .zip(self.tools_x)
            .find(|(_, left)| x >= *left && x < left + ICON_BOX)
            .map(|(tool, _)| tool)
    }
}

enum Commit {
    Renamed(String, String),
    Unchanged,
    Invalid,
}

pub struct ThemeBrowser {
    dirs: Vec<PathBuf>,
    /// The user's themes folder, where a duplicate is written; None on
    /// a run with no home, where the copy goes beside its source.
    user_dir: Option<PathBuf>,
    rows: Vec<Row>,
    selected: usize,
    /// The theme saved as the window's: the one the browser opened
    /// with, then the one a click applied.
    saved: String,
    list: List,
    pending_delete: Option<usize>,
    /// Inline rename in progress: row index and the edited name.
    renaming: Option<(usize, TextField)>,
    /// Caret offsets and box of the open rename field, measured while
    /// drawing so a later click can place the caret.
    rename_offsets: Vec<f32>,
    rename_rect: (f32, f32, f32, f32),
    clipboard: Option<arboard::Clipboard>,
    last_name_click: Option<(usize, Instant)>,
    drag: PanelDrag,
    geometry: Geometry,
    /// Where the pointer is, None out of the window.
    pointer: Option<(f32, f32)>,
    masks: HashMap<(Tool, u32), Option<Mask>>,
}

impl ThemeBrowser {
    pub fn new(dirs: Vec<PathBuf>, user_dir: Option<PathBuf>, active: &str) -> ThemeBrowser {
        let mut browser = ThemeBrowser {
            dirs,
            user_dir,
            rows: Vec::new(),
            selected: 0,
            saved: active.to_string(),
            list: List::default(),
            pending_delete: None,
            renaming: None,
            rename_offsets: Vec::new(),
            rename_rect: (0.0, 0.0, 0.0, 0.0),
            clipboard: None,
            last_name_click: None,
            drag: PanelDrag::default(),
            geometry: Geometry::default(),
            pointer: None,
            masks: HashMap::new(),
        };
        browser.rescan();
        if let Some(index) = browser.rows.iter().position(|r| r.name == active) {
            browser.selected = index;
        }
        browser
    }

    /// Rebuilds the row list from the theme directories; the first
    /// directory wins on duplicate names.
    fn rescan(&mut self) {
        let mut rows: Vec<Row> = Vec::new();
        for dir in &self.dirs {
            for entry in theme::scan(dir) {
                if rows.iter().any(|r| r.name == entry.name) {
                    continue;
                }
                rows.push(Row {
                    colors: theme::preview(&entry.path),
                    name: entry.name,
                    path: entry.path,
                });
            }
        }
        // Light themes first, dark after, names inside each group, so
        // the two halves of the collection read as two shelves.
        rows.sort_by(|a, b| {
            (theme::dark_rank(&a.colors), &a.name).cmp(&(theme::dark_rank(&b.colors), &b.name))
        });
        self.rows = rows;
        if self.selected >= self.rows.len() {
            self.selected = self.rows.len().saturating_sub(1);
        }
        self.pending_delete = None;
    }

    /// The rows in their two groups, light then dark.
    fn shape(&self) -> Shape {
        let light = self
            .rows
            .iter()
            .take_while(|row| !theme::dark_rank(&row.colors))
            .count();
        Shape::grouped(self.rows.len(), &[(0, "LIGHT"), (light, "DARK")])
    }

    /// Makes a row the current one. The scroll is the caller's.
    fn set_current(&mut self, index: usize) {
        self.selected = index.min(self.rows.len().saturating_sub(1));
        self.pending_delete = None;
    }

    fn select(&mut self, index: usize) {
        self.set_current(index);
        let shape = self.shape();
        self.list.show(&shape, self.selected);
    }

    /// The row a click chose stays under the pointer: the second click
    /// of a double click reaches the same row.
    fn select_clicked(&mut self, index: usize) {
        self.set_current(index);
        let shape = self.shape();
        self.list.show_clicked(&shape, self.selected);
    }

    fn select_by_name(&mut self, name: &str) {
        if let Some(index) = self.rows.iter().position(|r| r.name == name) {
            self.select(index);
        }
    }

    /// The row under the pointer.
    fn pointed(&self) -> Option<usize> {
        self.list.pointed(&self.shape())
    }

    /// Whether a row shows its icons: the current row and the row under
    /// the pointer. A click reaches an icon only where it shows, so a
    /// touch, which points at nothing, reaches the current row's alone.
    fn shows_tools(&self, index: usize) -> bool {
        index == self.selected || self.pointed() == Some(index)
    }

    /// The icon a row offers at `x`: delete is a theme of the user's.
    fn tool_at(&self, index: usize, x: f32) -> Option<Tool> {
        let tool = self.geometry.tool_at(x)?;
        (tool != Tool::Delete || !self.shipped(index)).then_some(tool)
    }

    /// The icon under the pointer, on a row that shows its icons.
    fn pointed_tool(&self) -> Option<(usize, Tool)> {
        let index = self.pointed()?;
        let (x, _) = self.pointer?;
        self.tool_at(index, x).map(|tool| (index, tool))
    }

    /// The highlighted theme as a live preview. Nothing persists: the app
    /// puts the confirmed theme back when the browser closes unconfirmed.
    fn preview(&self) -> OverlayResult {
        match self
            .rows
            .get(self.selected)
            .and_then(|row| theme::load_file(&row.path))
        {
            Some(theme) => OverlayResult::Apply(Action::PreviewTheme(Box::new(theme))),
            None => OverlayResult::Open,
        }
    }

    /// Copies the row's file into the user's themes folder, never
    /// beside the source, read-only on a package install, and opens
    /// the copy for renaming. A copy that cannot be written is a
    /// notice with the reason.
    fn duplicate(&mut self, index: usize) -> OverlayResult {
        let Some(row) = self.rows.get(index) else {
            return OverlayResult::Open;
        };
        let dir = match &self.user_dir {
            Some(dir) => dir.clone(),
            None => row.path.parent().unwrap_or(Path::new(".")).to_path_buf(),
        };
        let target = duplicate_path(&dir, &row.name, |name| {
            self.rows.iter().any(|r| r.name == name)
        });
        let name = target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let copied = std::fs::create_dir_all(&dir).and_then(|()| std::fs::copy(&row.path, &target));
        if let Err(err) = copied {
            return OverlayResult::Apply(Action::Notice(format!(
                "Cannot save the copy of the theme in {}: {err}",
                dir.display()
            )));
        }
        self.rescan();
        self.select_by_name(&name);
        let index = self.selected;
        self.start_rename(index, name);
        OverlayResult::Open
    }

    /// A shipped theme keeps its file and its name: the editor saves
    /// its changes in a copy, and the browser offers the copy only.
    fn shipped(&self, index: usize) -> bool {
        self.rows
            .get(index)
            .is_some_and(|row| theme::is_bundled(&row.name))
    }

    fn delete(&mut self, index: usize) {
        if self.shipped(index) {
            return;
        }
        let Some(row) = self.rows.get(index) else {
            return;
        };
        if let Err(err) = std::fs::remove_file(&row.path) {
            eprintln!("oryx: cannot delete theme: {err}");
        }
        let selected = self.selected;
        self.rescan();
        self.select(selected.min(self.rows.len().saturating_sub(1)));
    }

    /// Opens the inline rename with the whole name selected, so the first
    /// keystroke replaces it.
    fn start_rename(&mut self, index: usize, name: String) {
        let mut field = TextField::new(name);
        field.select_all();
        self.renaming = Some((index, field));
    }

    /// Attempts to finish the rename in progress. The saved theme
    /// follows its file.
    fn commit_rename(&mut self) -> Commit {
        let Some((index, buffer)) = self
            .renaming
            .as_ref()
            .map(|(index, field)| (*index, field.text().to_string()))
        else {
            return Commit::Unchanged;
        };
        let Some(row) = self.rows.get(index) else {
            self.renaming = None;
            return Commit::Unchanged;
        };
        let from = row.name.clone();
        if buffer.trim() == from {
            self.renaming = None;
            return Commit::Unchanged;
        }
        let Some(dir) = row.path.parent() else {
            self.renaming = None;
            return Commit::Unchanged;
        };
        let shown = |name: &str| self.rows.iter().any(|row| row.name == name);
        let Some(target) = rename_target(dir, &buffer, shown) else {
            return Commit::Invalid;
        };
        let to = target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        if let Err(err) = std::fs::rename(&row.path, &target) {
            eprintln!("oryx: cannot rename theme: {err}");
            self.renaming = None;
            return Commit::Unchanged;
        }
        self.renaming = None;
        if self.saved == from {
            self.saved = to.clone();
        }
        self.rescan();
        self.select_by_name(&to);
        Commit::Renamed(from, to)
    }

    fn rename_key(&mut self, key: &Key, ctrl: bool, shift: bool) -> OverlayResult {
        match key {
            Key::Named(NamedKey::Escape) => {
                self.renaming = None;
                return OverlayResult::Open;
            }
            Key::Named(NamedKey::Enter) => {
                if let Commit::Renamed(from, to) = self.commit_rename() {
                    return OverlayResult::Apply(Action::RenamedTheme { from, to });
                }
                return OverlayResult::Open;
            }
            _ => {}
        }
        if ctrl {
            if let Key::Character(c) = key {
                match c.as_str() {
                    "c" | "C" => return self.copy_name(),
                    "x" | "X" => return self.copy_name(),
                    "v" | "V" => return self.paste_name(),
                    _ => {}
                }
            }
        }
        if let Some((_, field)) = self.renaming.as_mut() {
            field.key(key, ctrl, shift);
        }
        OverlayResult::Open
    }

    /// Copies the selected part of the name under edit, or all of it.
    fn copy_name(&mut self) -> OverlayResult {
        let Some((_, field)) = self.renaming.as_ref() else {
            return OverlayResult::Open;
        };
        let text = if field.selected_text().is_empty() {
            field.text().to_string()
        } else {
            field.selected_text().to_string()
        };
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        if let Some(clipboard) = self.clipboard.as_mut() {
            if let Err(err) = clipboard.set_text(text) {
                eprintln!("oryx: clipboard copy failed: {err}");
            }
        }
        OverlayResult::Open
    }

    fn paste_name(&mut self) -> OverlayResult {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        let text = self
            .clipboard
            .as_mut()
            .and_then(|clipboard| clipboard.get_text().ok());
        if let (Some(text), Some((_, field))) = (text, self.renaming.as_mut()) {
            field.insert(text.trim());
        }
        OverlayResult::Open
    }

    /// Places the panel in a window of `w` by `h` and records where its
    /// parts are, for the frame and for the clicks after it. The panel
    /// is as high as its rows, up to a share of the window.
    fn seat(&mut self, w: f32, h: f32, hint_lines: usize) {
        let shape = self.shape();
        let panel_w = PANEL_W.min(w - 40.0);
        let foot = parts::keys_footer_h(hint_lines);
        let want = HEADER_H + shape.height() + GAP + foot;
        let least = HEADER_H + 4.0 * ROW_H + GAP + foot;
        let panel_h = want.min((h * MOST_H).floor()).max(least);
        let center = (((w - panel_w) / 2.0).floor(), ((h - panel_h) / 2.0).floor());
        let (px, py) = self.drag.place(center, panel_w, w, h);
        let list_top = py + HEADER_H;
        let list_h = panel_h - HEADER_H - GAP - foot;
        let right = px + panel_w - MARGIN;
        let dot_x = right - DOT_SLOT;
        let delete_x = dot_x - ICON_BOX;
        self.geometry = Geometry {
            panel: (px, py, panel_w, panel_h),
            center,
            name_x: px + MARGIN + CHIP_ROOM,
            tools_x: [delete_x - 2.0 * ICON_BOX, delete_x - ICON_BOX, delete_x],
            dot_x,
        };
        // The first frame puts the current theme in the middle, so its
        // neighbors show; the arrows keep their manner after.
        let place = (px, list_top, panel_w, list_h);
        self.list.seat(&shape, place, Some(self.selected));
    }

    /// Draws `tool` in its place on the row at `row_top`.
    fn draw_tool(
        painter: &mut Painter,
        masks: &mut HashMap<(Tool, u32), Option<Mask>>,
        tool: Tool,
        left: f32,
        row_top: f32,
        color: theme::Rgba,
    ) {
        let side = (ICON * painter.scale()).round() as u32;
        let mask = masks
            .entry((tool, side))
            .or_insert_with(|| icons::render_svg(tool.svg(), side));
        if let Some(mask) = mask {
            let x = left + (ICON_BOX - ICON) / 2.0;
            let y = row_top + (ROW_H - ICON) / 2.0;
            painter.mask(x, y, mask.width, &mask.alpha, color);
        }
    }
}

impl Overlay for ThemeBrowser {
    fn field_has_keys(&self) -> bool {
        self.renaming.is_some()
    }

    fn field_takes_text(&self) -> bool {
        self.renaming.is_some()
    }

    fn caret_area(&self) -> Option<[f32; 4]> {
        let (_, field) = self.renaming.as_ref()?;
        if self.rename_offsets.is_empty() {
            return None;
        }
        // The bar `draw` fills, from the box and the offsets it kept.
        let (x, y, _, _) = self.rename_rect;
        let caret = field.caret_offset(&self.rename_offsets);
        Some([x + 5.0 + caret + 1.5, y + 5.0, 1.5, 17.0])
    }

    fn compose_spot(&self, theme: &Theme) -> Option<compose::Spot<'static>> {
        let [x, _, _, _] = self.caret_area()?;
        // The rename field as `draw` fills it, and its text's top.
        let (left, top, width, height) = self.rename_rect;
        // A field cut by the pinned label or by the list's end is
        // clipped there, and the box is drawn after the list, with no
        // clip.
        let (rows_top, rows_end) = self.list.rows_span();
        let list = rows_top..=rows_end;
        if !list.contains(&top) || !list.contains(&(top + height)) {
            return None;
        }
        Some(compose::Spot {
            x,
            top: top + 3.0,
            height: 21.0,
            text_top: top + 4.0,
            room: (left + 2.0, left + width - 2.0),
            family: BODY_FAMILY,
            size: TEXT,
            weight: 400,
            // The field's own background, so the box has an edge.
            bg: theme.ui.overlay_bg,
            fg: theme.ui.overlay_fg,
            edged: true,
        })
    }

    fn draw(&mut self, painter: &mut Painter, theme: &Theme, caret_lit: bool) {
        let (w, h) = (painter.width(), painter.height());
        let room = PANEL_W.min(w - 40.0) - 2.0 * MARGIN;
        let lines = parts::hint_lines(painter, &HINTS, room).max(parts::hint_lines(
            painter,
            &RENAME_HINTS,
            room,
        ));
        self.seat(w, h, lines);
        let shape = self.shape();
        let pointed = self.pointed();
        let pointed_tool = self.pointed_tool();
        let geometry = self.geometry;
        let (px, py, panel_w, panel_h) = geometry.panel;
        let ui = &theme.ui;
        let (fg, accent) = (ui.overlay_fg, ui.sidebar_dir);
        let current_color = parts::current_text(accent, fg, ui.overlay_bg);
        parts::frame(painter, theme, geometry.panel);
        parts::title(painter, theme, px, py, "Themes");

        let mut rename_box: Option<RenameBox> = None;
        let Self {
            rows,
            selected,
            saved,
            renaming,
            pending_delete,
            masks,
            list,
            ..
        } = self;
        let selected = *selected;
        list.paint(painter, theme, &shape, |painter, index, ry| {
            let row = &rows[index];
            let current = index == selected;
            if current {
                parts::pill(painter, px, ry, panel_w, Pill::Current(accent));
            } else if pointed == Some(index) {
                parts::pill(painter, px, ry, panel_w, Pill::Pointed(fg));
            }
            if let Some(colors) = row.colors {
                parts::theme_chip(painter, theme, px + MARGIN, ry, colors);
            }
            let name_x = geometry.name_x;
            match renaming {
                Some((rename_index, field)) if *rename_index == index => {
                    let buffer = field.text();
                    let field_w = geometry.tools_x[0] - name_x;
                    let valid = row
                        .path
                        .parent()
                        .and_then(|dir| {
                            rename_target(dir, buffer, |name| {
                                rows.iter().any(|shown| shown.name == name)
                            })
                        })
                        .is_some()
                        || buffer.trim() == row.name;
                    let state = if valid { Field::Keys } else { Field::Wrong };
                    let (bx, by, bh) = (name_x - 5.0, ry + 1.0, ROW_H - 2.0);
                    // The box covers the pill of its row.
                    painter.fill(bx, by, field_w, bh, 5.0, ui.overlay_bg);
                    parts::field_box(painter, theme, (bx, by, field_w, bh), 5.0, state);
                    let text_y = ry + ROW_TEXT_Y;
                    let positions = painter.boundaries(buffer, BODY_FAMILY, TEXT, 400);
                    if let Some(range) = field.selection() {
                        let from = field.offset_of(range.start, &positions);
                        let to = field.offset_of(range.end, &positions);
                        // On right-to-left text the end stands left of the start.
                        let (from, to) = (from.min(to), from.max(to));
                        let fill = ui.selection_bg;
                        painter.fill(name_x + from, text_y + 1.0, to - from, 17.0, 0.0, fill);
                    }
                    painter.text(name_x, text_y, buffer, BODY_FAMILY, TEXT, 400, fg);
                    if caret_lit {
                        let caret = field.caret_offset(&positions);
                        painter.fill(name_x + caret + 1.5, text_y + 1.0, 1.5, 17.0, 0.0, fg);
                    }
                    rename_box = Some((positions, (bx, by, field_w, bh)));
                }
                _ => {
                    let shows = current || pointed == Some(index);
                    let end = if shows {
                        geometry.tools_x[0]
                    } else {
                        geometry.dot_x
                    };
                    let text = parts::truncated(painter, &row.name, BODY_FAMILY, end - name_x);
                    let color = if current { current_color } else { fg };
                    painter.text(
                        name_x,
                        ry + ROW_TEXT_Y,
                        &text,
                        BODY_FAMILY,
                        TEXT,
                        400,
                        color,
                    );
                }
            }
            let shipped = theme::is_bundled(&row.name);
            if current || pointed == Some(index) {
                for (tool, left) in Tool::ALL.into_iter().zip(geometry.tools_x) {
                    if tool == Tool::Delete && shipped {
                        continue;
                    }
                    let color = if tool == Tool::Delete && *pending_delete == Some(index) {
                        theme.alerts.caution
                    } else if pointed_tool == Some((index, tool)) {
                        fg
                    } else {
                        with_alpha(fg, ICON_IDLE)
                    };
                    Self::draw_tool(painter, masks, tool, left, ry, color);
                }
            }
            if row.name == *saved {
                let cx = geometry.dot_x + DOT_SLOT / 2.0;
                painter.disc(cx, ry + ROW_H / 2.0, DOT_R, accent);
            }
        });

        let foot_top = py + panel_h - parts::keys_footer_h(lines);
        parts::rule(painter, theme, px, foot_top, panel_w);
        let hints: &[Hint] = if self.renaming.is_some() {
            &RENAME_HINTS
        } else {
            &HINTS
        };
        parts::keys_footer(painter, px, foot_top, room, hints, fg);
        let (offsets, rect) = rename_box.unwrap_or_default();
        self.rename_offsets = offsets;
        self.rename_rect = rect;
    }

    fn key(&mut self, key: &Key, ctrl: bool, shift: bool) -> OverlayResult {
        if self.renaming.is_some() {
            return self.rename_key(key, ctrl, shift);
        }
        match key {
            Key::Named(NamedKey::Escape) => return OverlayResult::Close,
            Key::Named(NamedKey::ArrowDown) => {
                if self.selected + 1 < self.rows.len() {
                    self.select(self.selected + 1);
                    return self.preview();
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                if self.selected > 0 {
                    self.select(self.selected - 1);
                    return self.preview();
                }
            }
            Key::Named(NamedKey::Enter) => {
                if let Some(row) = self.rows.get(self.selected) {
                    // The confirm is the reader's last word here: apply,
                    // persist, and close in the one keypress. The click
                    // path keeps the browser open for comparing.
                    return OverlayResult::ApplyAndClose(Action::SetTheme(row.path.clone()));
                }
            }
            _ => {}
        }
        OverlayResult::Open
    }

    fn click(&mut self, x: f32, y: f32) -> OverlayResult {
        if self.renaming.is_some() {
            if inside(self.rename_rect, x, y) {
                let text_x = self.rename_rect.0 + 5.0;
                let offsets = std::mem::take(&mut self.rename_offsets);
                if let Some((_, field)) = self.renaming.as_mut() {
                    field.click(x - text_x, &offsets, Instant::now());
                }
                self.rename_offsets = offsets;
                return OverlayResult::Open;
            }
            // A click away commits when valid, otherwise abandons the edit.
            if let Commit::Renamed(from, to) = self.commit_rename() {
                return OverlayResult::Apply(Action::RenamedTheme { from, to });
            }
            self.renaming = None;
            return OverlayResult::Open;
        }
        let (px, py, pw, ph) = self.geometry.panel;
        if x < px || x > px + pw || y < py || y > py + ph {
            return OverlayResult::Close;
        }
        if y < py + HEADER_H {
            self.drag.press(x, y, px, py);
            return OverlayResult::Open;
        }
        // The strip of the scrollbar takes the thumb, and no icon.
        if self.list.press(x, y) {
            self.pending_delete = None;
            return OverlayResult::Open;
        }
        let Some(index) = self.list.row_at(&self.shape(), x, y) else {
            return OverlayResult::Open;
        };
        let tool = self.tool_at(index, x).filter(|_| self.shows_tools(index));
        match tool {
            Some(Tool::Delete) => {
                if self.pending_delete == Some(index) {
                    self.delete(index);
                } else {
                    self.pending_delete = Some(index);
                }
                return OverlayResult::Open;
            }
            Some(Tool::Duplicate) => return self.duplicate(index),
            Some(Tool::Edit) => {
                return OverlayResult::Apply(Action::EditTheme(self.rows[index].path.clone()));
            }
            None => {}
        }
        // Double click on the name starts an inline rename.
        let now = Instant::now();
        if let Some((last_index, at)) = self.last_name_click {
            if last_index == index && now.duration_since(at) < DOUBLE_CLICK && !self.shipped(index)
            {
                self.last_name_click = None;
                let name = self.rows[index].name.clone();
                self.start_rename(index, name);
                return OverlayResult::Open;
            }
        }
        self.last_name_click = Some((index, now));
        self.select_clicked(index);
        if let Some(row) = self.rows.get(index) {
            self.saved = row.name.clone();
            return OverlayResult::Apply(Action::SetTheme(row.path.clone()));
        }
        OverlayResult::Open
    }

    fn drag(&mut self, x: f32, y: f32) -> OverlayResult {
        if !self.list.drag(y) {
            self.drag.to(x, y, self.geometry.center);
        }
        OverlayResult::Open
    }

    fn release(&mut self) {
        self.list.release();
        self.drag.release();
    }

    /// The row and the icon under the pointer are worked out by the
    /// frame. An armed delete is let go when the pointer leaves its
    /// row, and when its row no longer shows its icons. A touch points
    /// at nothing: a delete armed by one stays armed on the current row.
    fn point(&mut self, at: Option<(f32, f32)>) -> bool {
        let before = (self.pointed(), self.pointed_tool());
        self.pointer = at;
        let shape = self.shape();
        let mut changed = self.list.point(&shape, at);
        let after = (self.pointed(), self.pointed_tool());
        if let Some(index) = self.pending_delete {
            let left = before.0 == Some(index) && after.0 != Some(index);
            if left || !self.shows_tools(index) {
                self.pending_delete = None;
                changed = true;
            }
        }
        changed || after != before
    }

    fn scroll(&mut self, lines: f32) -> OverlayResult {
        // The rows move under the pointer: an armed delete is let go.
        self.pending_delete = None;
        self.list.scroll_by(lines * ROW_H);
        OverlayResult::Open
    }

    fn bar_hides_at(&self) -> Option<Instant> {
        self.list.bar_hides_at()
    }

    fn end_bar_time(&mut self, now: Instant) -> bool {
        self.list.end_bar_time(now)
    }
}

/// Target file for renaming a theme, None when the trimmed name is empty,
/// contains a path separator, is already taken in the directory, or
/// `taken` says the list shows it: a theme of another folder, a shipped
/// one among them, which the renamed file would hide. Under the name
/// of a shipped theme, the file could no longer be renamed or deleted
/// (`shipped`).
pub fn rename_target(dir: &Path, name: &str, taken: impl Fn(&str) -> bool) -> Option<PathBuf> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') || taken(name) {
        return None;
    }
    let target = dir.join(format!("{name}.toml"));
    (!target.exists()).then_some(target)
}

/// The file of a copy of a theme in `dir`: `<stem>-copy.toml`, counting
/// up while the name is a file of `dir` or `taken` says the list shows
/// it, a file of another folder that would hide the copy.
pub fn duplicate_path(dir: &Path, stem: &str, taken: impl Fn(&str) -> bool) -> PathBuf {
    let free = |name: &str| !dir.join(format!("{name}.toml")).exists() && !taken(name);
    let first = format!("{stem}-copy");
    let name = if free(&first) {
        first
    } else {
        (2..)
            .map(|n| format!("{stem}-copy-{n}"))
            .find(|name| free(name))
            .expect("some copy name is free")
    };
    dir.join(format!("{name}.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::painter::Painter;
    use crate::style::fonts::FontStore;
    use tiny_skia::Pixmap;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oryx-dup-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The middle of row `index` in the window, as the last frame
    /// placed the list.
    fn row_mid(browser: &ThemeBrowser, index: usize) -> f32 {
        let (_, top, _, _) = browser.list.place();
        top - browser.list.scroll() + browser.shape().row_top(index) + ROW_H / 2.0
    }

    /// A point of the list away from its strip.
    fn name_x(browser: &ThemeBrowser) -> f32 {
        browser.geometry.name_x + 4.0
    }

    /// The rows are drawn under a clip to the list's viewport, so a
    /// row cut by an edge of the list ends there: the header and the
    /// footer are the same at each scroll.
    #[test]
    fn a_row_cut_by_an_edge_of_the_list_ends_there() {
        let mut browser = long_browser("spill", "theme-00");
        let mut fonts = FontStore::new();
        let (w, h) = (460, 320);
        let aligned = drawn(&mut browser, &mut fonts, w, h);
        assert_eq!(browser.list.scroll(), 0.0);
        browser.list.scroll_by(ROW_H / 2.0);
        let cut = drawn(&mut browser, &mut fonts, w, h);
        assert_eq!(browser.list.scroll(), ROW_H / 2.0, "half a row shows");
        let (_, py, _, ph) = browser.geometry.panel;
        let (_, top, _, list_h) = browser.list.place();
        let header = py as u32 + 1..top as u32;
        let footer = (top + list_h) as u32..(py + ph) as u32;
        for y in header.chain(footer) {
            for x in 0..w {
                assert_eq!(
                    aligned.pixel(x, y),
                    cut.pixel(x, y),
                    "pixel ({x}, {y}) outside the list changed with the scroll"
                );
            }
        }
    }

    /// The rename field has the keys from its opening to its close, so
    /// its caret blinks; the list alone has no caret.
    #[test]
    fn the_rename_field_has_the_keys_while_it_is_open() {
        let dir = temp_dir("rename-keys");
        std::fs::write(
            dir.join("mine.toml"),
            "[surface]\nbackground = \"#282a36\"\n",
        )
        .unwrap();
        let mut browser = ThemeBrowser::new(vec![dir.clone()], None, "mine");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!browser.field_has_keys(), "the list alone");
        assert!(!browser.field_takes_text(), "the list alone");
        browser.start_rename(0, "mine".to_string());
        assert!(browser.field_has_keys(), "the rename field open");
        assert!(browser.field_takes_text(), "a name is text");
        browser.key(&Key::Named(NamedKey::Escape), false, false);
        assert!(!browser.field_has_keys(), "the rename field closed");
        assert!(!browser.field_takes_text(), "the rename field closed");
    }

    /// The box of an input method's composing text goes at the rename
    /// field's caret, inside the field as it was last painted. The list
    /// alone, and a field not painted yet, have no place for it.
    #[test]
    fn the_composing_box_of_the_rename_field_is_at_its_caret_inside_the_field() {
        let dir = temp_dir("rename-compose");
        std::fs::write(
            dir.join("mine.toml"),
            "[surface]\nbackground = \"#282a36\"\n",
        )
        .unwrap();
        let mut browser = ThemeBrowser::new(vec![dir.clone()], None, "mine");
        std::fs::remove_dir_all(&dir).unwrap();
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        drawn(&mut browser, &mut fonts, 600, 400);
        assert!(browser.compose_spot(&theme).is_none(), "the list alone");
        browser.start_rename(0, "mine".to_string());
        assert!(browser.compose_spot(&theme).is_none(), "not painted yet");
        drawn(&mut browser, &mut fonts, 600, 400);
        let spot = browser.compose_spot(&theme).expect("the field is painted");
        let caret = browser.caret_area().unwrap();
        let (x, y, w, h) = browser.rename_rect;
        assert_eq!(spot.x, caret[0], "at the caret");
        assert!(
            spot.top >= y && spot.top + spot.height <= y + h,
            "inside the field"
        );
        assert!(spot.top <= caret[1] && spot.top + spot.height >= caret[1] + caret[3]);
        assert!(
            spot.room.0 >= x && spot.room.1 <= x + w,
            "its room is the field"
        );
        assert_eq!(
            (spot.family, spot.size),
            (BODY_FAMILY, 15.0),
            "the field's face"
        );
        assert!(spot.edged, "the field's own color, with an edge");
    }

    /// A rename field cut by the pinned label or by the list's end is
    /// clipped there, and a box drawn after the list would stand over
    /// the label: such a field has no place for the composing box.
    #[test]
    fn a_rename_field_cut_by_the_lists_edge_has_no_composing_box() {
        let mut browser = long_browser("rename-cut", "theme-00");
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        drawn(&mut browser, &mut fonts, 600, 400);
        browser.start_rename(0, "theme-00".to_string());
        drawn(&mut browser, &mut fonts, 600, 400);
        assert!(
            browser.compose_spot(&theme).is_some(),
            "the row whole in the list"
        );
        browser.list.scroll_by(ROW_H / 2.0);
        drawn(&mut browser, &mut fonts, 600, 400);
        assert!(
            browser.rename_rect.1 < browser.list.rows_span().0,
            "the field is cut by the pinned label"
        );
        assert!(
            browser.compose_spot(&theme).is_none(),
            "no box over the label"
        );
    }

    /// Forty themes in a folder, the browser open on one of them.
    fn long_browser(name: &str, active: &str) -> ThemeBrowser {
        let dir = temp_dir(name);
        for n in 0..40 {
            std::fs::write(
                dir.join(format!("theme-{n:02}.toml")),
                "[surface]\nbackground = \"#282a36\"\n",
            )
            .unwrap();
        }
        let browser = ThemeBrowser::new(vec![dir.clone()], None, active);
        std::fs::remove_dir_all(&dir).unwrap();
        browser
    }

    fn drawn(browser: &mut ThemeBrowser, fonts: &mut FontStore, w: u32, h: u32) -> Pixmap {
        let mut pixmap = Pixmap::new(w, h).unwrap();
        let mut painter = Painter::new(&mut pixmap, fonts, None, 1.0);
        browser.draw(&mut painter, &Theme::default_dark(), true);
        pixmap
    }

    /// The editor saves a copy of a shipped theme and leaves its file
    /// alone. The browser follows the same rule: the delete icon and
    /// the rename work on the themes of the user only.
    #[test]
    fn a_shipped_theme_is_not_deleted_or_renamed_from_the_browser() {
        let dir = temp_dir("shipped");
        for name in ["dracula", "mine"] {
            std::fs::write(
                dir.join(format!("{name}.toml")),
                "[surface]\nbackground = \"#282a36\"\n",
            )
            .unwrap();
        }
        let mut fonts = FontStore::new();
        let mut browser = ThemeBrowser::new(vec![dir.clone()], None, "dracula");
        drawn(&mut browser, &mut fonts, 460, 320);
        let row_y = |browser: &ThemeBrowser, name: &str| {
            let index = browser.rows.iter().position(|r| r.name == name).unwrap();
            row_mid(browser, index)
        };
        let cross = browser.geometry.tools_x[2] + 2.0;
        let name_x = name_x(&browser);

        let y = row_y(&browser, "dracula");
        browser.point(Some((cross, y)));
        browser.click(cross, y);
        assert_eq!(
            browser.pending_delete, None,
            "the empty place of delete on a shipped theme arms nothing"
        );
        browser.click(cross, y);
        assert!(dir.join("dracula.toml").exists(), "the shipped file stays");
        browser.click(name_x, y);
        browser.click(name_x, y);
        assert!(
            browser.renaming.is_none(),
            "a double click on a shipped name opens no rename"
        );

        let y = row_y(&browser, "mine");
        browser.click(name_x, y);
        browser.click(name_x, y);
        assert!(browser.renaming.is_some(), "a theme of the user is renamed");
        browser.renaming = None;
        browser.point(Some((cross, y)));
        browser.click(cross, y);
        assert!(browser.pending_delete.is_some(), "the first click arms");
        browser.click(cross, y);
        assert!(
            !dir.join("mine.toml").exists(),
            "a theme of the user is deleted"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_browser_opens_with_the_current_theme_centered() {
        let mut fonts = FontStore::new();
        let mut browser = long_browser("seat", "theme-30");
        assert_eq!(browser.selected, 30);
        drawn(&mut browser, &mut fonts, 460, 320);
        let (_, top, _, list_h) = browser.list.place();
        let rows_top = browser.list.rows_span().0;
        let middle = (rows_top + top + list_h) / 2.0;
        let centered = browser.list.scroll();
        assert!(
            (row_mid(&browser, 30) - middle).abs() < 0.5,
            "the current row is in the middle of the rows: {} against {middle}",
            row_mid(&browser, 30)
        );
        // The arrows keep their manner: a step down moves the list only
        // when the row leaves the view.
        browser.key(&Key::Named(NamedKey::ArrowDown), false, false);
        assert_eq!(
            browser.list.scroll(),
            centered,
            "a step inside the view moves nothing"
        );
        // A theme on the first page opens at the top, one at the end
        // at the end: the seat is clamped like any scroll.
        let mut first = long_browser("seat-first", "theme-01");
        drawn(&mut first, &mut fonts, 460, 320);
        assert_eq!(first.list.scroll(), 0.0);
        let mut last = long_browser("seat-last", "theme-39");
        drawn(&mut last, &mut fonts, 460, 320);
        let (_, _, _, list_h) = last.list.place();
        assert_eq!(last.list.scroll(), last.shape().height() - list_h);
    }

    /// A browser of forty themes of the user, drawn, and a point of a
    /// row at an edge of its list: 2 px above the list's end, or 2 px
    /// under the label, on a row that the label cuts.
    fn at_an_edge(name: &str, end: bool) -> (ThemeBrowser, f32, f32, usize) {
        let mut fonts = FontStore::new();
        let mut browser = long_browser(name, "theme-20");
        drawn(&mut browser, &mut fonts, 460, 320);
        browser.list.scroll_by(ROW_H / 2.0);
        let (rows_top, rows_end) = browser.list.rows_span();
        let y = if end { rows_end - 2.0 } else { rows_top + 2.0 };
        let x = name_x(&browser);
        let row = browser
            .list
            .row_at(&browser.shape(), x, y)
            .expect("a row at the edge");
        (browser, x, y, row)
    }

    /// A click leaves its row under the pointer: the list moves the
    /// least that shows the row whole. The second click of a double
    /// click reaches the same row and opens its rename field.
    fn a_double_click_renames_its_row(name: &str, end: bool) {
        let (mut browser, x, y, row) = at_an_edge(name, end);
        browser.click(x, y);
        assert_eq!(browser.selected, row);
        assert_eq!(
            browser.list.row_at(&browser.shape(), x, y),
            Some(row),
            "the clicked row stays under the pointer"
        );
        let (rows_top, rows_end) = browser.list.rows_span();
        let mid = row_mid(&browser, row);
        assert!(
            mid - ROW_H / 2.0 >= rows_top && mid + ROW_H / 2.0 <= rows_end,
            "the clicked row is whole"
        );
        browser.click(x, y);
        assert!(
            matches!(&browser.renaming, Some((index, _)) if *index == row),
            "the second click opens the rename field of row {row}"
        );
    }

    #[test]
    fn a_double_click_in_the_fade_at_the_lists_end_renames_its_row() {
        a_double_click_renames_its_row("twice-end", true);
    }

    #[test]
    fn a_double_click_in_the_fade_under_the_label_renames_its_row() {
        a_double_click_renames_its_row("twice-label", false);
    }

    /// Two slow clicks at one place in a fade apply one theme, and a
    /// click on a row clear of the fades moves nothing.
    #[test]
    fn two_clicks_at_one_place_apply_one_theme() {
        let (mut browser, x, y, row) = at_an_edge("one-theme", true);
        let path = browser.rows[row].path.clone();
        for click in 1..=2 {
            // Past the time of a double click.
            browser.last_name_click = None;
            assert!(
                matches!(
                    browser.click(x, y),
                    OverlayResult::Apply(Action::SetTheme(applied)) if applied == path
                ),
                "click {click} applies row {row}"
            );
        }
        let (rows_top, rows_end) = browser.list.rows_span();
        let before = browser.list.scroll();
        browser.last_name_click = None;
        browser.click(x, (rows_top + rows_end) / 2.0);
        assert_eq!(browser.list.scroll(), before, "a row clear of the fades");
    }

    #[test]
    fn the_bar_scrolls_the_list_and_never_arms_a_delete() {
        let mut fonts = FontStore::new();
        let mut browser = long_browser("bar", "theme-00");
        let rest = drawn(&mut browser, &mut fonts, 460, 320);
        let (px, _, pw, _) = browser.geometry.panel;
        let (_, list_top, _, list_h) = browser.list.place();
        // The bar shows while the pointer is over the list.
        assert!(browser.point(Some((name_x(&browser), list_top + 50.0))));
        let pointed = drawn(&mut browser, &mut fonts, 460, 320);
        let at = ((px + pw - 5.0) as u32, (list_top + 10.0) as u32);
        assert_ne!(
            rest.pixel(at.0, at.1),
            pointed.pixel(at.0, at.1),
            "the thumb at the top of the strip"
        );
        // A press on the strip's bottom jumps there, takes the thumb and arms nothing.
        let strip = px + pw - 6.0;
        browser.point(Some((strip, list_top + list_h - 2.0)));
        browser.click(strip, list_top + list_h - 2.0);
        assert!(browser.list.scroll() > 0.0, "the list jumped");
        assert_eq!(
            browser.pending_delete, None,
            "the strip is no delete button"
        );
        assert_eq!(browser.pointed(), None, "no row while the thumb is held");
        let jumped = browser.list.scroll();
        browser.drag(strip, list_top + 10.0);
        assert!(browser.list.scroll() < jumped, "dragging up scrolls back");
        let panel = browser.geometry.panel;
        browser.release();
        browser.drag(strip, list_top + 40.0);
        drawn(&mut browser, &mut fonts, 460, 320);
        assert_eq!(
            browser.geometry.panel, panel,
            "the thumb did not move the panel"
        );
    }

    /// An icon acts where it is painted, on the current row and on the
    /// row under the pointer. At its place on another row a click is a
    /// click on the row: a touch points at nothing.
    #[test]
    fn an_icon_acts_where_it_is_painted_and_nowhere_else() {
        let dir = temp_dir("tools");
        for name in ["mine-a", "mine-b"] {
            std::fs::write(
                dir.join(format!("{name}.toml")),
                "[surface]\nbackground = \"#282a36\"\n",
            )
            .unwrap();
        }
        let mut fonts = FontStore::new();
        let mut browser = ThemeBrowser::new(vec![dir.clone()], None, "mine-a");
        drawn(&mut browser, &mut fonts, 460, 320);
        let [edit, _, delete] = browser.geometry.tools_x.map(|left| left + 2.0);
        let (first, second) = (row_mid(&browser, 0), row_mid(&browser, 1));
        // The other row, with no pointer: its icons are not painted.
        assert!(!browser.shows_tools(1));
        browser.click(delete, second);
        assert_eq!(browser.pending_delete, None, "no delete armed unseen");
        assert_eq!(browser.selected, 1, "the click chose the row");
        // The row is now the current one, and its icons act.
        browser.last_name_click = None;
        assert!(matches!(
            browser.click(edit, second),
            OverlayResult::Apply(Action::EditTheme(_))
        ));
        // The row under the pointer.
        browser.point(Some((edit, first)));
        assert!(browser.shows_tools(0));
        assert!(matches!(
            browser.click(edit, first),
            OverlayResult::Apply(Action::EditTheme(_))
        ));
        assert_eq!(browser.selected, 1, "an icon chooses no row");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An armed delete is let go when the pointer leaves its row, the
    /// current row too, and when the wheel moves the rows. Armed with no
    /// pointer, by a touch, it stays armed on the current row.
    #[test]
    fn an_armed_delete_is_let_go_when_its_row_shows_no_icon() {
        let dir = temp_dir("armed");
        for name in ["mine-a", "mine-b", "mine-c"] {
            std::fs::write(
                dir.join(format!("{name}.toml")),
                "[surface]\nbackground = \"#282a36\"\n",
            )
            .unwrap();
        }
        let mut fonts = FontStore::new();
        let mut browser = ThemeBrowser::new(vec![dir.clone()], None, "mine-a");
        drawn(&mut browser, &mut fonts, 460, 320);
        let delete = browser.geometry.tools_x[2] + 2.0;
        let (second, third) = (row_mid(&browser, 1), row_mid(&browser, 2));
        browser.point(Some((delete, second)));
        browser.click(delete, second);
        assert_eq!(browser.pending_delete, Some(1), "armed");
        assert!(
            !browser.point(Some((delete + 1.0, second))),
            "the same icon"
        );
        assert_eq!(browser.pending_delete, Some(1), "still armed");
        assert!(browser.point(Some((delete, third))), "a frame is owed");
        assert_eq!(browser.pending_delete, None, "let go");
        browser.click(delete, third);
        assert_eq!(browser.pending_delete, Some(2));
        browser.scroll(1.0);
        assert_eq!(browser.pending_delete, None, "the wheel lets it go");
        // The current row, the pointer on it, then away.
        let first = row_mid(&browser, 0);
        browser.point(Some((delete, first)));
        browser.click(delete, first);
        assert_eq!(browser.pending_delete, Some(0), "armed on the current row");
        assert!(browser.point(Some((delete, second))), "a frame is owed");
        assert_eq!(
            browser.pending_delete, None,
            "let go on the current row too"
        );
        // No pointer: a touch arms, and the second one deletes.
        browser.point(None);
        browser.click(delete, first);
        assert_eq!(browser.pending_delete, Some(0));
        assert!(!browser.point(None), "nothing changed");
        assert_eq!(browser.pending_delete, Some(0), "still armed");
        assert!(dir.join("mine-b.toml").exists() && dir.join("mine-c.toml").exists());
        browser.click(delete, first);
        assert!(
            !dir.join("mine-a.toml").exists(),
            "the second touch deletes"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The dot marks the saved theme: the one the browser opened with,
    /// then the one a click applied, under its new name after a rename.
    /// A preview with the keys saves nothing.
    #[test]
    fn the_dot_follows_the_saved_theme() {
        let dir = temp_dir("saved");
        for name in ["mine-a", "mine-b", "mine-c"] {
            std::fs::write(
                dir.join(format!("{name}.toml")),
                "[surface]\nbackground = \"#282a36\"\n",
            )
            .unwrap();
        }
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut browser = ThemeBrowser::new(vec![dir.clone()], None, "mine-a");
        let dot = |browser: &ThemeBrowser, pixmap: &Pixmap, index: usize| {
            let x = browser.geometry.dot_x + DOT_SLOT / 2.0;
            let pixel = pixmap
                .pixel(x as u32, row_mid(browser, index) as u32)
                .unwrap();
            let accent = theme.ui.sidebar_dir;
            (pixel.red(), pixel.green(), pixel.blue()) == (accent.r, accent.g, accent.b)
        };
        let pixmap = drawn(&mut browser, &mut fonts, 460, 320);
        assert!(
            dot(&browser, &pixmap, 0),
            "the theme the browser opened with"
        );
        assert!(!dot(&browser, &pixmap, 1));
        browser.key(&Key::Named(NamedKey::ArrowDown), false, false);
        let pixmap = drawn(&mut browser, &mut fonts, 460, 320);
        assert!(dot(&browser, &pixmap, 0), "a preview saves nothing");
        assert!(!dot(&browser, &pixmap, 1));
        let y = row_mid(&browser, 2);
        assert!(matches!(
            browser.click(name_x(&browser), y),
            OverlayResult::Apply(Action::SetTheme(_))
        ));
        let pixmap = drawn(&mut browser, &mut fonts, 460, 320);
        assert!(dot(&browser, &pixmap, 2), "the theme a click applied");
        assert!(!dot(&browser, &pixmap, 0));
        browser.start_rename(2, "mine-c".to_string());
        if let Some((_, field)) = browser.renaming.as_mut() {
            field.insert("zulu");
        }
        assert!(matches!(browser.commit_rename(), Commit::Renamed(..)));
        assert_eq!(browser.saved, "zulu", "the saved theme follows its file");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The pointer asks for a frame when the row or the icon under it
    /// changes, and for none while it moves inside one.
    #[test]
    fn the_pointer_asks_for_a_frame_when_what_is_under_it_changes() {
        let mut fonts = FontStore::new();
        let mut browser = long_browser("pointer", "theme-00");
        drawn(&mut browser, &mut fonts, 460, 320);
        let x = name_x(&browser);
        let edit = browser.geometry.tools_x[0] + 2.0;
        let (second, third) = (row_mid(&browser, 1), row_mid(&browser, 2));
        assert!(browser.point(Some((x, second))), "a row and the bar");
        assert_eq!(browser.pointed(), Some(1));
        assert!(
            !browser.point(Some((x + 20.0, second + 3.0))),
            "the same row"
        );
        assert!(browser.point(Some((x, third))), "another row");
        assert!(browser.point(Some((edit, third))), "an icon of the row");
        assert_eq!(browser.pointed_tool(), Some((2, Tool::Edit)));
        assert!(!browser.point(Some((edit + 3.0, third))), "the same icon");
        let delete = browser.geometry.tools_x[2] + 2.0;
        browser.point(Some((delete, third)));
        assert_eq!(
            browser.pointed_tool(),
            Some((2, Tool::Delete)),
            "a theme of the user has its delete"
        );
        assert!(browser.point(None), "the pointer left the window");
        assert_eq!(browser.pointed(), None);
    }

    /// The two groups are the light themes then the dark ones, and a
    /// group with no theme has no label. The keys of the footer fit one
    /// line of the dialog.
    #[test]
    fn the_list_has_a_group_per_kind_of_theme_that_it_holds() {
        let dark = long_browser("groups", "theme-00");
        assert_eq!(dark.shape(), Shape::grouped(40, &[(0, "DARK")]));
        let dir = temp_dir("groups-both");
        for (name, background) in [("a", "#282a36"), ("b", "#ffffff"), ("c", "#fdf6e3")] {
            std::fs::write(
                dir.join(format!("{name}.toml")),
                format!("[surface]\nbackground = \"{background}\"\n"),
            )
            .unwrap();
        }
        let both = ThemeBrowser::new(vec![dir.clone()], None, "a");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            both.shape(),
            Shape::grouped(3, &[(0, "LIGHT"), (2, "DARK")])
        );
        let mut pixmap = Pixmap::new(460, 320).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let room = PANEL_W - 2.0 * MARGIN;
        assert_eq!(parts::hint_lines(&mut painter, &HINTS, room), 1);
        assert_eq!(parts::hint_lines(&mut painter, &RENAME_HINTS, room), 1);
    }

    /// Keys, clicks, the pointer, the thumb, the wheel and resizes in
    /// any order, on a folder of the user's themes, which the steps
    /// duplicate, rename and delete. After each step the current row
    /// and the name under edit are rows of the list, an armed delete is
    /// a theme of the user, each row has its file, the scroll is inside
    /// the list, and the saved theme is the one of before or a row.
    #[test]
    #[ignore]
    fn fuzz_theme_browser() {
        use proptest::prelude::*;
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Debug, Clone)]
        enum Step {
            Key(NamedKey),
            Letter,
            Click(f32, f32),
            Point(Option<(f32, f32)>),
            Drag(f32, f32),
            Release,
            Wheel(f32),
            Resize(f32, f32),
        }

        fn step() -> impl Strategy<Value = Step> {
            let key = prop::sample::select(vec![
                NamedKey::ArrowDown,
                NamedKey::ArrowUp,
                NamedKey::Enter,
                NamedKey::Escape,
                NamedKey::Backspace,
            ]);
            let spot = || (0.0f32..1.0, 0.0f32..1.0);
            prop_oneof![
                4 => key.prop_map(Step::Key),
                1 => Just(Step::Letter),
                // Two clicks at one place make a double click.
                6 => spot().prop_map(|(x, y)| Step::Click(x, y)),
                4 => prop::option::weighted(0.8, spot()).prop_map(Step::Point),
                1 => spot().prop_map(|(x, y)| Step::Drag(x, y)),
                1 => Just(Step::Release),
                1 => (-5.0f32..5.0).prop_map(Step::Wheel),
                1 => (0.0f32..1400.0, 0.0f32..900.0).prop_map(|(w, h)| Step::Resize(w, h)),
            ]
        }

        static CASE: AtomicUsize = AtomicUsize::new(0);
        proptest!(|(steps in prop::collection::vec(step(), 1..60), twice in any::<bool>())| {
            let dir = temp_dir(&format!("fuzz-{}", CASE.fetch_add(1, Ordering::Relaxed)));
            let themes = [
                ("a", "#ffffff"), ("b", "#282a36"), ("c", "#fdf6e3"), ("d", "#101418"),
                ("e", "#1e1e2e"), ("f", "#f5f5f5"), ("g", "#000000"), ("h", "#2e3440"),
            ];
            for (name, background) in themes {
                let text = format!("[surface]\nbackground = \"{background}\"\n");
                std::fs::write(dir.join(format!("{name}.toml")), text).unwrap();
            }
            let mut browser = ThemeBrowser::new(vec![dir.clone()], None, "d");
            // A window in which eight themes do not fit, so the list scrolls.
            let (mut w, mut h) = (600.0, 300.0);
            for step in steps {
                // A frame comes before each event, as in the window.
                browser.seat(w, h, 1);
                let (px, py, pw, ph) = browser.geometry.panel;
                // A point of the unit square, over the panel and the
                // 20 px around it.
                let at = |fx: f32, fy: f32| {
                    (px - 20.0 + fx * (pw + 40.0), py - 20.0 + fy * (ph + 40.0))
                };
                let saved = browser.saved.clone();
                match step {
                    Step::Key(key) => {
                        browser.key(&Key::Named(key), false, false);
                    }
                    Step::Letter => {
                        browser.key(&Key::Character("z".into()), false, false);
                    }
                    Step::Click(fx, fy) => {
                        let (x, y) = at(fx, fy);
                        browser.click(x, y);
                        browser.release();
                        if twice {
                            browser.click(x, y);
                            browser.release();
                        }
                    }
                    Step::Point(spot) => {
                        browser.point(spot.map(|(fx, fy)| at(fx, fy)));
                    }
                    Step::Drag(fx, fy) => {
                        let (x, y) = at(fx, fy);
                        browser.click(x, y);
                        browser.drag(x, y + 30.0);
                    }
                    Step::Release => browser.release(),
                    Step::Wheel(lines) => {
                        browser.scroll(lines);
                    }
                    Step::Resize(nw, nh) => {
                        w = nw;
                        h = nh;
                    }
                }
                let rows = browser.rows.len();
                prop_assert!(rows == 0 || browser.selected < rows, "the current row");
                if let Some(index) = browser.pending_delete {
                    prop_assert!(index < rows && !browser.shipped(index), "the armed row");
                }
                if let Some((index, _)) = &browser.renaming {
                    prop_assert!(*index < rows, "the row under edit");
                }
                for row in &browser.rows {
                    prop_assert!(row.path.is_file(), "{} has no file", row.name);
                }
                prop_assert!(
                    browser.saved == saved || browser.rows.iter().any(|r| r.name == browser.saved),
                    "the saved theme {} is no row", browser.saved
                );
                browser.seat(w, h, 1);
                let (_, _, _, list_h) = browser.list.place();
                let most = (browser.shape().height() - list_h).max(0.0);
                let scroll = browser.list.scroll();
                prop_assert!((0.0..=most + 0.01).contains(&scroll), "the scroll {scroll} of {most}");
            }
            std::fs::remove_dir_all(&dir).unwrap();
        });
    }

    #[test]
    fn light_themes_sort_before_dark_ones() {
        let dir = temp_dir("shelves");
        std::fs::write(
            dir.join("alpha-dark.toml"),
            "[surface]\nbackground = \"#282a36\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("zulu-light.toml"),
            "[surface]\nbackground = \"#fdf6e3\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("beta-light.toml"),
            "[surface]\nbackground = \"#ffffff\"\n",
        )
        .unwrap();
        let browser = ThemeBrowser::new(vec![dir.clone()], None, "alpha-dark");
        let names: Vec<&str> = browser.rows.iter().map(|r| r.name.as_str()).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(names, ["beta-light", "zulu-light", "alpha-dark"]);
    }

    #[test]
    fn stepping_with_the_keyboard_previews_the_highlighted_theme() {
        let dir = temp_dir("preview");
        std::fs::write(
            dir.join("alpha-dark.toml"),
            "[surface]\nbackground = \"#282a36\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("beta-light.toml"),
            "[surface]\nbackground = \"#ffffff\"\n",
        )
        .unwrap();
        let mut browser = ThemeBrowser::new(vec![dir.clone()], None, "beta-light");
        let stepped = browser.key(&Key::Named(NamedKey::ArrowDown), false, false);
        let pinned = browser.key(&Key::Named(NamedKey::ArrowDown), false, false);
        std::fs::remove_dir_all(&dir).unwrap();
        match stepped {
            OverlayResult::Apply(Action::PreviewTheme(theme)) => {
                assert_eq!(
                    theme.surface.background,
                    theme::parse_hex("#282a36").unwrap(),
                    "the highlighted theme is the one previewed"
                );
            }
            _ => panic!("stepping previews live"),
        }
        assert!(
            matches!(pinned, OverlayResult::Open),
            "a step against the end moves nothing and previews nothing"
        );
    }

    #[test]
    fn enter_confirms_and_closes() {
        let dir = temp_dir("confirm");
        std::fs::write(
            dir.join("alpha-dark.toml"),
            "[surface]\nbackground = \"#282a36\"\n",
        )
        .unwrap();
        let mut browser = ThemeBrowser::new(vec![dir.clone()], None, "alpha-dark");
        let result = browser.key(&Key::Named(NamedKey::Enter), false, false);
        std::fs::remove_dir_all(&dir).unwrap();
        match result {
            OverlayResult::ApplyAndClose(Action::SetTheme(path)) => {
                assert_eq!(path.file_name().unwrap(), "alpha-dark.toml");
            }
            _ => panic!("enter chooses the theme and closes the browser"),
        }
    }

    #[test]
    fn rename_target_accepts_free_simple_name() {
        let dir = temp_dir("rename");
        std::fs::write(dir.join("old.toml"), "").unwrap();
        let target = rename_target(&dir, "fresh name", |_| false).unwrap();
        assert_eq!(target.file_name().unwrap(), "fresh name.toml");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rename_target_rejects_empty_separators_and_taken() {
        let dir = temp_dir("reject");
        std::fs::write(dir.join("taken.toml"), "").unwrap();
        assert!(rename_target(&dir, "", |_| false).is_none());
        assert!(rename_target(&dir, "   ", |_| false).is_none());
        assert!(rename_target(&dir, "a/b", |_| false).is_none());
        assert!(rename_target(&dir, "a\\b", |_| false).is_none());
        assert!(rename_target(&dir, "taken", |_| false).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A name the list shows is taken, whichever folder its file is in
    /// (the hunt of Task 577, claim B1). A theme of the user renamed
    /// `nord` hid the shipped theme, and the list then offered neither
    /// its rename nor its delete.
    #[test]
    fn a_theme_is_not_renamed_to_a_name_the_list_shows() {
        let dir = temp_dir("shown");
        let shown = |name: &str| name == "nord";
        assert!(rename_target(&dir, "nord", shown).is_none());
        assert!(rename_target(&dir, " nord ", shown).is_none(), "trimmed");
        assert!(rename_target(&dir, "nordic", shown).is_some());
        std::fs::remove_dir_all(&dir).unwrap();

        // Through the dialog: a theme of the user, a shipped theme in
        // another folder, and the first one renamed to the second.
        let (user, shipped) = (temp_dir("shown-user"), temp_dir("shown-shipped"));
        let colors = "[surface]\nbackground = \"#282a36\"\n";
        std::fs::write(user.join("mine.toml"), colors).unwrap();
        std::fs::write(shipped.join("nord.toml"), colors).unwrap();
        let dirs = vec![user.clone(), shipped.clone()];
        let mut browser = ThemeBrowser::new(dirs, Some(user.clone()), "mine");
        let index = browser.rows.iter().position(|r| r.name == "mine").unwrap();
        browser.start_rename(index, "nord".to_string());
        let result = browser.key(&Key::Named(NamedKey::Enter), false, false);
        let kept = user.join("mine.toml").exists() && !user.join("nord.toml").exists();
        std::fs::remove_dir_all(&user).unwrap();
        std::fs::remove_dir_all(&shipped).unwrap();
        assert!(
            matches!(result, OverlayResult::Open),
            "no rename is applied"
        );
        assert!(kept, "the file keeps its name");
        assert!(browser.renaming.is_some(), "the field stays open");
        let names: Vec<&str> = browser.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["mine", "nord"], "the list shows both");
    }

    #[test]
    fn duplicate_derives_copy_name() {
        let dir = temp_dir("first");
        let dup = duplicate_path(&dir, "nord", |_| false);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(dup, dir.join("nord-copy.toml"));
    }

    #[test]
    fn duplicate_counts_past_taken_names() {
        let dir = temp_dir("taken");
        std::fs::write(dir.join("nord-copy.toml"), "").unwrap();
        std::fs::write(dir.join("nord-copy-2.toml"), "").unwrap();
        let dup = duplicate_path(&dir, "nord", |_| false);
        assert_eq!(dup.file_name().unwrap(), "nord-copy-3.toml");
        // A name the list shows from another folder would hide the copy.
        let dup = duplicate_path(&dir, "nord", |name| name == "nord-copy-3");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(dup.file_name().unwrap(), "nord-copy-4.toml");
    }

    /// A duplicate goes into the user's themes folder, never beside the
    /// source: the bundled folder is read-only on a package install
    /// (Task 339, claim 16 of the hunt of 1.3.0). A copy that cannot be
    /// written is a notice. Without a user folder the copy goes beside
    /// the source, as a run with no home did.
    #[cfg(unix)]
    #[test]
    fn a_duplicate_lands_in_the_users_folder_not_beside_the_source() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_dir("user-folder");
        let bundled = root.join("bundled");
        std::fs::create_dir_all(&bundled).unwrap();
        theme::save(&bundled.join("dracula.toml"), &Theme::default_dark()).unwrap();
        std::fs::set_permissions(&bundled, std::fs::Permissions::from_mode(0o555)).unwrap();
        let user = root.join("user/themes");
        let mut browser = ThemeBrowser::new(
            vec![bundled.clone(), user.clone()],
            Some(user.clone()),
            "dracula",
        );
        let result = browser.duplicate(0);
        assert!(matches!(result, OverlayResult::Open), "the copy made");
        assert!(
            user.join("dracula-copy.toml").is_file(),
            "the copy in the user's folder, created on the way"
        );
        assert_eq!(
            std::fs::read_dir(&bundled).unwrap().count(),
            1,
            "nothing beside the source"
        );
        assert!(
            browser.rows.iter().any(|r| r.name == "dracula-copy"),
            "the copy listed"
        );
        assert!(browser.renaming.is_some(), "the copy open for renaming");
        let sealed = root.join("sealed");
        std::fs::create_dir_all(&sealed).unwrap();
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o555)).unwrap();
        let mut browser = ThemeBrowser::new(
            vec![bundled.clone()],
            Some(sealed.join("themes")),
            "dracula",
        );
        let result = browser.duplicate(0);
        assert!(
            matches!(result, OverlayResult::Apply(Action::Notice(ref text)) if text.contains("sealed")),
            "a notice naming the folder"
        );
        assert!(browser.renaming.is_none());
        std::fs::set_permissions(&bundled, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut browser = ThemeBrowser::new(vec![bundled.clone()], None, "dracula");
        browser.duplicate(0);
        assert!(
            bundled.join("dracula-copy.toml").is_file(),
            "no user folder: beside the source"
        );
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
