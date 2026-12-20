//! The status bar: a row at the bottom of the window, under the
//! sidebar and the page, with the facts of the open file. It is in the
//! page's own color (`paint::paper`), its texts in the theme's comment
//! color, the one quiet text color each theme keeps readable there.
//! It takes no key and no click.
//!
//! Each fact has a zone with a place and a room of its own, so that a
//! zone that fills or empties moves no other. From the left: what has
//! the keys, the mode, modified, the path with the file's size after
//! it. From the right: the busy sign, the count, the caret, the zoom,
//! the forced direction, typewriter mode, focus mode. Focus mode's zone
//! has its room while the mode is on alone. The path and the size take
//! the room between the two groups.

use std::collections::HashMap;

use crate::doc::count::{self, Counts, Scope};
use crate::paint::painter::{Drawn, Painter};
use crate::style::fonts::BODY_FAMILY;
use crate::style::theme::{Rgba, Theme};
use crate::ui::icons::{self, Icon, Icons};
use crate::ui::parts;
use crate::ui::wordcount::{BUSY, SIZE};

/// The bar's height, its hairline included.
pub const HEIGHT: f32 = 24.0;
const ICON: f32 = icons::SIDE;
/// At each end of the bar.
const PAD: f32 = 10.0;
/// Between two zones.
const GAP: f32 = 12.0;
/// The least room a path is shown in.
const PATH_MIN: f32 = 60.0;

/// What has the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Active {
    Sidebar,
    /// The document, beside an open sidebar.
    Document,
    /// The document, the sidebar hidden.
    Alone,
}

/// A direction the reader forced with `Ctrl+D`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forced {
    Ltr,
    Rtl,
}

/// The most text widths the bar keeps: the caret's text is another at
/// each key, and past this count they are measured again.
const WIDTHS_KEPT: usize = 64;

/// What the bar keeps between two frames, so that a frame shapes and
/// paints only what changed: its icons, where a capital's ink is in a
/// line of its text, the widths of its texts, the path as cut for its
/// room, and the bar as it was last drawn. A frame that shows what the
/// last one showed draws that copy again.
#[derive(Default)]
pub struct Kept {
    icons: Icons,
    caps: Option<(f32, (f32, f32))>,
    /// The widths measured at the scale beside them.
    widths: (f32, HashMap<String, f32>),
    fit: Option<Fit>,
    last: Option<(Shown, Drawn)>,
}

/// The path as `fit_path` cut it for a room at a scale, and its width
/// as shown.
struct Fit {
    path: String,
    room: f32,
    scale: f32,
    shown: String,
    width: f32,
}

/// What a drawn bar showed: each thing `draw` reads.
#[derive(PartialEq)]
struct Shown {
    active: Active,
    editing: bool,
    modified: bool,
    path: String,
    size: Option<u64>,
    focus: bool,
    typewriter: bool,
    direction: Option<Forced>,
    zoom: Option<u32>,
    caret: Option<(usize, Option<usize>)>,
    count: Option<String>,
    count_scope: Option<Scope>,
    busy: bool,
    row: (f32, f32, f32),
    /// The page's color, the quiet text's, the lit icon's and the top
    /// line's.
    colors: [Rgba; 4],
    scale: f32,
}

impl Shown {
    fn of(facts: &Facts, row: (f32, f32, f32), colors: [Rgba; 4], scale: f32) -> Shown {
        Shown {
            active: facts.active,
            editing: facts.editing,
            modified: facts.modified,
            path: facts.path.to_string(),
            size: facts.size,
            focus: facts.focus,
            typewriter: facts.typewriter,
            direction: facts.direction,
            zoom: facts.zoom,
            caret: facts.caret,
            count: facts.count.map(str::to_string),
            count_scope: facts.count_scope,
            busy: facts.busy,
            row,
            colors,
            scale,
        }
    }

    /// Whether a bar of these facts is this one, with no text copied.
    fn is(&self, facts: &Facts, row: (f32, f32, f32), colors: [Rgba; 4], scale: f32) -> bool {
        self.active == facts.active
            && self.editing == facts.editing
            && self.modified == facts.modified
            && self.path == facts.path
            && self.size == facts.size
            && self.focus == facts.focus
            && self.typewriter == facts.typewriter
            && self.direction == facts.direction
            && self.zoom == facts.zoom
            && self.caret == facts.caret
            && self.count.as_deref() == facts.count
            && self.count_scope == facts.count_scope
            && self.busy == facts.busy
            && self.row == row
            && self.colors == colors
            && self.scale == scale
    }
}

impl Kept {
    /// The icons rendered so far. The busy sign of the corner is one
    /// of them, drawn with the bar off.
    pub fn icons(&mut self) -> &mut Icons {
        &mut self.icons
    }

    /// The width of a text of the bar, measured once per scale.
    fn width(&mut self, painter: &mut Painter, text: &str, scale: f32) -> f32 {
        if self.widths.0 != scale {
            self.widths = (scale, HashMap::new());
        }
        if let Some(width) = self.widths.1.get(text) {
            return *width;
        }
        if self.widths.1.len() >= WIDTHS_KEPT {
            self.widths.1.clear();
        }
        let width = painter.measure(text, BODY_FAMILY, SIZE, 400);
        self.widths.1.insert(text.to_string(), width);
        width
    }

    /// The path as the bar shows it in `room`, and its width as
    /// shown, where the size starts after a gap. Cut and measured once
    /// per path, room and scale.
    fn fit(&mut self, painter: &mut Painter, path: &str, room: f32, scale: f32) -> (&str, f32) {
        let held = self
            .fit
            .as_ref()
            .is_some_and(|fit| fit.path == path && fit.room == room && fit.scale == scale);
        if !held {
            let shown = fit_path(path, room, |text| {
                painter.advances(text, BODY_FAMILY, SIZE, 400)
            });
            // The width of the path shaped whole, not the sum of its
            // characters, which can be a hair under it.
            let width = painter.measure(&shown, BODY_FAMILY, SIZE, 400);
            self.fit = Some(Fit {
                path: path.to_string(),
                room,
                scale,
                shown,
                width,
            });
        }
        self.fit
            .as_ref()
            .map_or(("", 0.0), |fit| (fit.shown.as_str(), fit.width))
    }

    /// The top and the bottom of a capital below the top of a line of
    /// the bar's text (`Painter::cap_bounds`).
    fn caps(&mut self, painter: &mut Painter, scale: f32) -> (f32, f32) {
        match self.caps {
            Some((at, caps)) if at == scale => caps,
            _ => {
                let caps = painter.cap_bounds(BODY_FAMILY, SIZE, 400);
                self.caps = Some((scale, caps));
                caps
            }
        }
    }
}

/// What the bar shows.
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    pub active: Active,
    pub editing: bool,
    pub modified: bool,
    /// The path of the open file, empty when it has none.
    pub path: &'a str,
    /// The file's size on the disk, in bytes. None for a file that has
    /// none to show.
    pub size: Option<u64>,
    /// Focus mode is on.
    pub focus: bool,
    /// Typewriter mode is on.
    pub typewriter: bool,
    pub direction: Option<Forced>,
    /// The zoom in percent, None at 100.
    pub zoom: Option<u32>,
    /// The caret's line, and its column when it is counted, both from
    /// 1. None when the editor is closed.
    pub caret: Option<(usize, Option<usize>)>,
    pub count: Option<&'a str>,
    /// The kind of count the open file gets, which sizes the count's
    /// room before a count has come. None for a file with no count.
    pub count_scope: Option<Scope>,
    pub busy: bool,
}

/// The room of each zone whose width is not fixed. A zone of text has
/// the width of its widest usual text, or of its own text when that is
/// wider. Zero for no zone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rooms {
    pub size: f32,
    pub zoom: f32,
    pub caret: f32,
    pub count: f32,
    /// An icon's side while focus mode is on. With the mode off the
    /// zone takes no room, as the count's zone for a file with no
    /// count.
    pub focus: f32,
}

/// Where each zone starts. None for a zone the bar has no room for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Places {
    pub active: f32,
    pub mode: f32,
    pub modified: Option<f32>,
    /// The path's left and its room.
    pub path: Option<(f32, f32)>,
    /// The size's left when the bar shows no path. After a path, the
    /// size starts a gap after the path's text.
    pub size: Option<f32>,
    pub focus: Option<f32>,
    pub typewriter: Option<f32>,
    pub direction: Option<f32>,
    pub zoom: Option<f32>,
    pub caret: Option<f32>,
    /// The count's left and its room: the text ends at the room's end.
    pub count: Option<(f32, f32)>,
    pub busy: f32,
}

/// The zones that leave a bar too narrow for them, in the order they
/// leave. The two icons at the left and the busy sign stay. The size
/// and the path share the room between the two groups: the size has
/// its room first, and the path is shown wherever it is left 60 px. So
/// in a short room the size stays and the path leaves, and both can
/// come back when a wide zone leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaves {
    Count,
    Zoom,
    Focus,
    Typewriter,
    Direction,
    Caret,
    Modified,
}

const LEAVING: [Leaves; 7] = [
    Leaves::Count,
    Leaves::Zoom,
    Leaves::Focus,
    Leaves::Typewriter,
    Leaves::Direction,
    Leaves::Caret,
    Leaves::Modified,
];

/// Places the zones in a bar that starts at `left` and is `width`
/// wide. A zone keeps its room whether it shows something or not.
pub fn places(left: f32, width: f32, rooms: Rooms) -> Places {
    let busy = left + width - PAD - BUSY;
    let mut gone = 0;
    loop {
        let shown = |zone: Leaves| !LEAVING[..gone].contains(&zone);
        let mut x = busy;
        let mut seat = |room: f32| {
            x -= GAP + room;
            x
        };
        let count = (shown(Leaves::Count) && rooms.count > 0.0).then(|| seat(rooms.count));
        let caret = shown(Leaves::Caret).then(|| seat(rooms.caret));
        let zoom = shown(Leaves::Zoom).then(|| seat(rooms.zoom));
        let direction = shown(Leaves::Direction).then(|| seat(ICON));
        let typewriter = shown(Leaves::Typewriter).then(|| seat(ICON));
        let focus = (shown(Leaves::Focus) && rooms.focus > 0.0).then(|| seat(rooms.focus));
        let right = x;
        let active = left + PAD;
        let mode = active + ICON + GAP;
        let modified = shown(Leaves::Modified).then_some(mode + ICON + GAP);
        let end = modified.unwrap_or(mode) + ICON;
        let room = right - GAP - (end + GAP);
        if room < 0.0 && gone < LEAVING.len() {
            gone += 1;
            continue;
        }
        let sized = rooms.size > 0.0 && room >= rooms.size;
        let left = if sized { room - rooms.size - GAP } else { room };
        return Places {
            active,
            mode,
            modified,
            path: (left >= PATH_MIN).then_some((end + GAP, left)),
            size: sized.then_some(end + GAP),
            focus,
            typewriter,
            direction,
            zoom,
            caret,
            count: count.map(|x| (x, rooms.count)),
            busy,
        };
    }
}

/// The path as the bar shows it in `room`: whole when it fits. Else
/// its folders are cut at their end with an ellipsis and the file's
/// name stays whole. Else the name alone, cut at its end when the room
/// is smaller than it. `widths` gives the width of each character of
/// a text, as `parts::fit` takes it.
pub fn fit_path(path: &str, room: f32, mut widths: impl FnMut(&str) -> Vec<f32>) -> String {
    let all = widths(path);
    if all.iter().sum::<f32>() <= room {
        return path.to_string();
    }
    let Some(cut) = path.rfind(['/', '\\']) else {
        return parts::fit(path, room, widths);
    };
    let (folders, name) = (&path[..cut], &path[cut + 1..]);
    let tail = format!("\u{2026}{}{name}", &path[cut..cut + 1]);
    let tail_w: f32 = widths(&tail).iter().sum();
    if tail_w > room {
        return parts::fit(name, room, widths);
    }
    let mut kept = 0;
    let mut used = tail_w;
    for (c, w) in folders.chars().zip(&all) {
        if used + w > room {
            break;
        }
        used += w;
        kept += c.len_utf8();
    }
    // The sum of the characters' widths can be a hair under the width
    // of the text shaped whole: a character leaves until it fits.
    loop {
        let shown = format!("{}{tail}", &folders[..kept]);
        if kept == 0 || widths(&shown).iter().sum::<f32>() <= room {
            return shown;
        }
        kept = folders[..kept]
            .char_indices()
            .next_back()
            .map_or(0, |(at, _)| at);
    }
}

/// The size of a file as the bar shows it: whole bytes, whole KB, one
/// decimal for MB and two for GB, rounded to the nearest. 1 KB is
/// 1,000 bytes, as the public pages count a file. A size that rounds
/// to 1000 of a unit is written in the next one.
pub fn size_text(bytes: u64) -> String {
    let rounded = |unit: u64| bytes.saturating_add(unit / 2) / unit;
    if bytes < 1000 {
        let word = if bytes == 1 { "byte" } else { "bytes" };
        return format!("{bytes} {word}");
    }
    let kb = rounded(1000);
    if kb < 1000 {
        return format!("{kb} KB");
    }
    let tenths = rounded(100_000);
    if tenths < 10_000 {
        return format!("{}.{} MB", tenths / 10, tenths % 10);
    }
    let hundredths = rounded(10_000_000);
    format!("{}.{:02} GB", hundredths / 100, hundredths % 100)
}

/// The widest usual size, which sizes the size's room: the digits of
/// the bar's face have one width, and `bytes` is wider than a unit.
const USUAL_SIZE: &str = "999 bytes";

/// The path with the home folder written `~`. `path` is a file's
/// canonical path, so the home folder is compared as given and as
/// `canonicalize` gives it: it can be reached through a link, and on
/// Windows a canonical path has the long form, which is not shown.
pub fn home_short(path: &std::path::Path, home: Option<&std::path::Path>) -> String {
    let given = home.map(|home| home.display().to_string());
    let real = home
        .and_then(real_home)
        .map(|home| home.display().to_string());
    let homes: Vec<&str> = given.iter().chain(&real).map(String::as_str).collect();
    short_text(&path.display().to_string(), &homes, cfg!(windows))
}

/// `home` as `canonicalize` gives it, asked once for a folder: the bar
/// asks at each frame. None when the folder cannot be read.
fn real_home(home: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    use std::sync::{Mutex, PoisonError};
    static REAL: Mutex<Option<(PathBuf, Option<PathBuf>)>> = Mutex::new(None);
    let mut kept = REAL.lock().unwrap_or_else(PoisonError::into_inner);
    match kept.as_ref() {
        Some((of, real)) if of == home => real.clone(),
        _ => {
            let real = home.canonicalize().ok();
            *kept = Some((home.to_path_buf(), real.clone()));
            real
        }
    }
}

/// The rule of `home_short`, on the text of the paths and with the
/// platform as a value, so that its tests run on each platform: the
/// first of `homes` that `path` is under is written `~`. On Windows the
/// long form of a canonical path loses its prefix, a backslash ends the
/// home folder's name as a slash does, and the case of a letter does
/// not tell two folders apart.
fn short_text(path: &str, homes: &[&str], windows: bool) -> String {
    let plain = |text: &str| match (windows, text.strip_prefix(r"\\?\")) {
        (true, Some(rest)) => match rest.strip_prefix(r"UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => rest.to_string(),
        },
        _ => text.to_string(),
    };
    let is_sep = |c: char| c == '/' || (windows && c == '\\');
    let path = plain(path);
    for home in homes {
        let home = plain(home);
        let home = home.trim_end_matches(is_sep);
        let Some((head, rest)) = path.split_at_checked(home.len()) else {
            continue;
        };
        let same = if windows {
            head.eq_ignore_ascii_case(home)
        } else {
            head == home
        };
        let under = rest.trim_start_matches(is_sep);
        if same && under.len() < rest.len() && !under.is_empty() {
            let sep = if windows { '\\' } else { '/' };
            return format!("~{sep}{under}");
        }
    }
    path
}

/// How far into its line a caret's column is counted, in bytes.
pub const COLUMN_REACH: usize = 1 << 20;

/// The caret's column, from 1: the characters between its line's
/// start and it. None for a caret more than `COLUMN_REACH` bytes into
/// its line: the count is made for each frame of the bar, and a line
/// of many megabytes would cost its length there.
pub fn column(source: &str, start: usize, offset: usize) -> Option<usize> {
    let before = source.get(start..offset)?;
    (before.len() <= COLUMN_REACH).then(|| before.chars().count() + 1)
}

/// The caret's text: its line, and its column when it is counted.
pub fn caret_text(line: usize, column: Option<usize>) -> String {
    match column {
        Some(column) => format!("Ln {line}, Col {column}"),
        None => format!("Ln {line}"),
    }
}

/// The widest usual count of a kind of file, which sizes the count's
/// room.
fn usual_count(scope: Scope) -> String {
    let counts = match scope {
        Scope::Prose => Counts {
            words: 9_999,
            chars: 99_999,
            lines: 999,
        },
        Scope::Code => Counts {
            words: 0,
            chars: 999_999,
            lines: 9_999,
        },
    };
    count::line(&counts, scope)
}

/// Draws the bar in a row that starts at `left` and `top` and is
/// `width` wide, on `paper`, the page's color: the painter draws a
/// text over what the canvas holds, so the row is filled first.
/// `scale` is the painter's, for the size of an icon.
pub fn draw(
    painter: &mut Painter,
    theme: &Theme,
    kept: &mut Kept,
    facts: &Facts,
    (left, top, width): (f32, f32, f32),
    paper: Rgba,
    scale: f32,
) {
    let quiet = theme.syntax.comment;
    let lit = theme.text.strike;
    // The copy of the last bar is the whole of what a painter drew, so
    // it serves a painter that has drawn nothing yet.
    let alone = painter.dirty().is_none();
    // The line at the bar's top is a line of the dialogs, over the
    // page: the page's text color at their share.
    let line = parts::faint(theme.surface.foreground);
    let (row, colors) = ((left, top, width), [paper, quiet, lit, line]);
    if alone {
        if let Some((shown, drawn)) = &kept.last {
            if shown.is(facts, row, colors, scale) && painter.put(drawn) {
                return;
            }
        }
    }
    painter.fill(left, top, width, HEIGHT, 0.0, paper);
    painter.fill(left, top, width, 1.0, 0.0, line);

    let zoom = facts.zoom.map(|percent| format!("{percent}%"));
    let caret = facts.caret.map(|(line, column)| caret_text(line, column));
    let size = facts.size.map(size_text);
    let mut wide = |text: Option<&str>, usual: &str| {
        let own = text.map_or(0.0, |text| kept.width(painter, text, scale));
        own.max(kept.width(painter, usual, scale))
    };
    let rooms = Rooms {
        zoom: wide(zoom.as_deref(), "300%"),
        caret: wide(caret.as_deref(), "Ln 99999, Col 999"),
        count: match facts.count_scope {
            Some(scope) => wide(facts.count, &usual_count(scope)),
            None => 0.0,
        },
        focus: if facts.focus { ICON } else { 0.0 },
        // A size is shown for a file that has a path. A file with no
        // size to show leaves the whole room to its path.
        size: match size.as_deref() {
            Some(size) if !facts.path.is_empty() => wide(Some(size), USUAL_SIZE),
            _ => 0.0,
        },
    };
    let places = places(left, width, rooms);

    // An icon is centered on the middle of the row under its
    // hairline, and a text is level with the icons by its capitals.
    // Both are placed on whole pixels here: the painter sets a mask on
    // the nearest row and a text on the row at or above its place, and
    // left to it the two were up to 2 px apart at some scales.
    let side = (ICON * scale).round() as u32;
    let middle = (top + HEIGHT / 2.0 + 0.5) * scale;
    let icon_row = (middle - side as f32 / 2.0).round();
    let (cap_top, cap_bottom) = kept.caps(painter, scale);
    let caps_middle = (cap_top + cap_bottom) / 2.0 * scale;
    let text_row = (icon_row + side as f32 / 2.0 - caps_middle).round();
    let icon_y = icon_row / scale;
    // A quarter of a pixel in, so that the row holds when the painter
    // multiplies back.
    let text_y = (text_row + 0.25) / scale;
    let shown_path = places
        .path
        .filter(|_| !facts.path.is_empty())
        .map(|(x, room)| {
            let (shown, width) = kept.fit(painter, facts.path, room, scale);
            (x, shown.to_string(), width)
        });
    let count_width = facts.count.map(|count| kept.width(painter, count, scale));
    let icons = &mut kept.icons;
    let mut icon = |painter: &mut Painter, icon: Icon, x: f32, color: Rgba| {
        if let Some(mask) = icons.mask(icon, side) {
            painter.mask(x, icon_y, mask.width, &mask.alpha, color);
        }
    };
    let text = |painter: &mut Painter, x: f32, text: &str| {
        painter.text(x, text_y, text, BODY_FAMILY, SIZE, 400, quiet);
    };

    let active = match facts.active {
        Active::Sidebar => Icon::PaneSidebar,
        Active::Document => Icon::PaneDocument,
        Active::Alone => Icon::PaneAlone,
    };
    icon(painter, active, places.active, lit);
    let mode = if facts.editing {
        Icon::Editing
    } else {
        Icon::Reading
    };
    icon(painter, mode, places.mode, quiet);
    if let Some(x) = places.modified.filter(|_| facts.modified) {
        icon(painter, Icon::Modified, x, quiet);
    }
    if let Some((x, shown, _)) = &shown_path {
        text(painter, *x, shown);
    }
    if let (Some(x), Some(size)) = (places.size, size.as_deref()) {
        let after = shown_path.as_ref().map_or(0.0, |(_, _, width)| width + GAP);
        text(painter, x + after, size);
    }
    if let Some(x) = places.focus.filter(|_| facts.focus) {
        icon(painter, Icon::Focus, x, quiet);
    }
    if let Some(x) = places.typewriter.filter(|_| facts.typewriter) {
        icon(painter, Icon::Typewriter, x, quiet);
    }
    if let (Some(x), Some(forced)) = (places.direction, facts.direction) {
        let which = match forced {
            Forced::Ltr => Icon::DirectionLtr,
            Forced::Rtl => Icon::DirectionRtl,
        };
        icon(painter, which, x, quiet);
    }
    if let (Some(x), Some(zoom)) = (places.zoom, zoom.as_deref()) {
        text(painter, x, zoom);
    }
    if let (Some(x), Some(caret)) = (places.caret, caret.as_deref()) {
        text(painter, x, caret);
    }
    if let (Some((x, room)), Some(count)) = (places.count, facts.count) {
        let own = count_width.unwrap_or(0.0);
        text(painter, x + (room - own).max(0.0), count);
    }
    if facts.busy {
        // The sign's square is wider than its room and centered on it.
        let lead = (side as f32 / scale - BUSY) / 2.0;
        icon(painter, Icon::Busy, places.busy - lead, lit);
    }
    kept.last = match painter.drawn() {
        Some(drawn) if alone => Some((Shown::of(facts, row, colors, scale), drawn)),
        _ => None,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Focus mode on, so that each zone has its room.
    const ROOMS: Rooms = Rooms {
        size: 0.0,
        zoom: 30.0,
        caret: 100.0,
        count: 300.0,
        focus: ICON,
    };

    /// Ten pixels a character.
    fn widths(text: &str) -> Vec<f32> {
        vec![10.0; text.chars().count()]
    }

    /// The row is filled with the page's color before a text is
    /// drawn. A text over a clear canvas mixes its edges with black,
    /// which showed as a smear on a light theme.
    #[test]
    fn the_bar_paints_its_whole_row_and_nothing_above() {
        use crate::style::fonts::FontStore;
        use tiny_skia::Pixmap;
        let mut fonts = FontStore::new();
        let mut kept = Kept::default();
        let theme = Theme::default_dark();
        let paper = Rgba {
            r: 250,
            g: 250,
            b: 250,
            a: 255,
        };
        let facts = Facts {
            active: Active::Document,
            editing: true,
            modified: true,
            path: "~/notes/journal.md",
            size: Some(12_345),
            focus: false,
            typewriter: false,
            direction: Some(Forced::Rtl),
            zoom: Some(110),
            caret: Some((12, Some(40))),
            count: Some("9 words"),
            count_scope: Some(Scope::Prose),
            busy: true,
        };
        let mut pixmap = Pixmap::new(900, 60).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        draw(
            &mut painter,
            &theme,
            &mut kept,
            &facts,
            (100.0, 36.0, 800.0),
            paper,
            1.0,
        );
        drop(painter);
        let mut inked = 0;
        for y in 36..60 {
            for x in 100..900 {
                let pixel = pixmap.pixel(x, y).unwrap();
                assert_eq!(pixel.alpha(), 255, "clear at {x}, {y}");
                if (pixel.red(), pixel.green(), pixel.blue()) != (250, 250, 250) {
                    inked += 1;
                }
            }
        }
        assert!(inked > 800, "the hairline and the zones: {inked} pixels");
        let clear = |x: u32, y: u32| pixmap.pixel(x, y).unwrap().alpha() == 0;
        assert!((0..900).all(|x| clear(x, 35)), "nothing above the row");
        assert!((36..60).all(|y| clear(99, y)), "nothing at its left");
    }

    /// An icon and the capitals of a text have the same middle row,
    /// within a pixel, at each scale. A text placed from the row's top
    /// was up to 2 px above the icons: seen at a display scale of 1.25
    /// with an interface scale a hair under 1, where a size rounds a
    /// pixel down.
    #[test]
    fn the_texts_are_level_with_the_icons_at_each_scale() {
        use crate::style::fonts::FontStore;
        use tiny_skia::Pixmap;
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let paper = Rgba {
            r: 250,
            g: 250,
            b: 250,
            a: 255,
        };
        // The mode's icon, and one text of digits, with no letter
        // under the line: the zoom.
        let facts = Facts {
            active: Active::Alone,
            editing: false,
            modified: false,
            path: "",
            size: None,
            focus: false,
            typewriter: false,
            direction: None,
            zoom: Some(200),
            caret: None,
            count: None,
            count_scope: None,
            busy: false,
        };
        for scale in [
            1.0_f32,
            1.1,
            1.1875,
            1.25 * 0.999_999_94,
            1.25,
            1.5,
            1.75,
            2.0,
        ] {
            let mut kept = Kept::default();
            // The bar's top is on a whole pixel, as in a window.
            let top_px = (40.0 * scale).round();
            let (w, h) = (
                (400.0 * scale) as u32,
                top_px as u32 + (HEIGHT * scale) as u32,
            );
            let mut pixmap = Pixmap::new(w, h).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, scale);
            let row = (0.0, top_px / scale, 400.0);
            draw(&mut painter, &theme, &mut kept, &facts, row, paper, scale);
            drop(painter);
            // The rows with ink between two columns, under the hairline.
            let middle = |from: f32, to: f32| {
                let inked: Vec<u32> = (top_px as u32 + 3..h)
                    .filter(|&y| {
                        ((from * scale) as u32..(to * scale) as u32).any(|x| {
                            let p = pixmap.pixel(x, y).unwrap();
                            p.red().abs_diff(250) > 60
                        })
                    })
                    .collect();
                let (first, last) = (inked[0], inked[inked.len() - 1]);
                (first + last + 1) as f32 / 2.0
            };
            let icon = middle(PAD + ICON + GAP, PAD + 2.0 * ICON + GAP);
            let text = middle(100.0, 400.0);
            assert!(
                (icon - text).abs() <= 1.0,
                "at {scale}: the icon's middle is at {icon}, the text's at {text}"
            );
        }
    }

    /// The diamond of the busy sign from tip to tip, as a share of the
    /// side of its square: 10.4 px in 14.
    const TIPS: f32 = 10.4 / 14.0;

    /// The busy sign is a plain diamond centered on its room: inked in
    /// the middle, as far to the left of it as to the right, about
    /// 10 px from tip to tip at a scale of 1, and empty on its four
    /// diagonals, where a disc or a square of that width has ink.
    #[test]
    fn the_busy_sign_is_a_diamond_centered_on_its_room() {
        use crate::style::fonts::FontStore;
        use tiny_skia::Pixmap;
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let paper = Rgba {
            r: 250,
            g: 250,
            b: 250,
            a: 255,
        };
        let facts = Facts {
            active: Active::Document,
            editing: false,
            modified: false,
            path: "",
            size: None,
            focus: false,
            typewriter: false,
            direction: None,
            zoom: None,
            caret: None,
            count: None,
            count_scope: None,
            busy: true,
        };
        for scale in [1.0_f32, 1.25, 1.3125, 2.0] {
            let (w, h) = ((300.0 * scale) as u32, (40.0 * scale) as u32);
            let mut pixmap = Pixmap::new(w, h).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, scale);
            let row = (0.0, 8.0, 300.0);
            draw(
                &mut painter,
                &theme,
                &mut Kept::default(),
                &facts,
                row,
                paper,
                scale,
            );
            drop(painter);
            let inked = |x: i32, y: i32| {
                let pixel = pixmap.pixel(x as u32, y as u32).unwrap();
                (pixel.red(), pixel.green(), pixel.blue()) != (paper.r, paper.g, paper.b)
            };
            let room = places(0.0, 300.0, ROOMS).busy;
            let cx = ((room + BUSY / 2.0) * scale).floor() as i32;
            let cy = ((8.0 + HEIGHT / 2.0 + 0.5) * scale).floor() as i32;
            let reach = (ICON * scale / 2.0).ceil() as i32;
            assert!(inked(cx, cy), "at {scale}: the middle is inked");
            let across: Vec<i32> = (cx - reach..=cx + reach)
                .filter(|x| inked(*x, cy))
                .collect();
            let (first, last) = (across[0], across[across.len() - 1]);
            assert_eq!(across.len() as i32, last - first + 1, "at {scale}: no hole");
            let off = (cx - first) - (last - cx);
            assert!(off.abs() <= 1, "at {scale}: {first}, {cx}, {last}");
            let wide = across.len() as f32 / scale;
            assert!((9.0..=11.5).contains(&wide), "at {scale}: {wide} px wide");
            let high = (cy - reach..=cy + reach).filter(|y| inked(cx, *y)).count() as f32 / scale;
            assert!((9.0..=11.5).contains(&high), "at {scale}: {high} px high");
            // A diamond covers half the square of its tips, where a
            // disc of that width covers 0.79 of it and a square all.
            let lit = theme.text.strike;
            let cover = |x: i32, y: i32| {
                let pixel = pixmap.pixel(x as u32, y as u32).unwrap();
                (paper.r as f32 - pixel.red() as f32) / (paper.r as f32 - lit.r as f32)
            };
            let area: f32 = (cy - reach..=cy + reach)
                .flat_map(|y| (cx - reach..=cx + reach).map(move |x| (x, y)))
                .map(|(x, y)| cover(x, y))
                .sum();
            let tips = TIPS * (ICON * scale).round();
            let share = area / (tips * tips);
            assert!(
                (0.44..=0.56).contains(&share),
                "at {scale}: {share} of the square"
            );
        }
    }

    /// A bar with each zone but the icons of the modes and the
    /// direction, which the tests turn on.
    const PLAIN: Facts = Facts {
        active: Active::Document,
        editing: true,
        modified: true,
        path: "~/notes/journal.md",
        size: Some(12_345),
        focus: false,
        typewriter: false,
        direction: None,
        zoom: Some(110),
        caret: Some((12, Some(40))),
        count: Some("9 words"),
        count_scope: Some(Scope::Prose),
        busy: true,
    };

    /// With typewriter mode on, its icon is one room at the left of
    /// the direction's icon and on the same rows, in the quiet color,
    /// and the bar is the bar of the mode off but for that square. A
    /// bar too narrow for the zone shows no icon.
    #[test]
    fn the_typewriter_icon_is_in_its_zone_and_moves_nothing_else() {
        let on = Facts {
            typewriter: true,
            ..PLAIN
        };
        let forced = Facts {
            direction: Some(Forced::Rtl),
            ..PLAIN
        };
        icon_in_its_zone(PLAIN, on, Icon::Typewriter, forced, Icon::DirectionRtl);
    }

    /// With focus mode on, its icon is one room at the left of
    /// typewriter mode's icon and on the same rows, in the quiet color,
    /// and the bar is the bar of the mode off but for that square. A
    /// bar too narrow for the zone shows no icon.
    #[test]
    fn the_focus_icon_is_in_its_zone_and_moves_nothing_else() {
        let off = Facts {
            typewriter: true,
            ..PLAIN
        };
        let on = Facts { focus: true, ..off };
        icon_in_its_zone(off, on, Icon::Focus, PLAIN, Icon::Typewriter);
    }

    /// The bars of `off` and of `on` differ in one square at four
    /// scales: the square of `own`, one room and a gap before the
    /// square of `next`, on its rows. `next` is the icon that `off`
    /// and `with_next` differ by. At a scale of 2 the square has a
    /// pixel of the quiet color. A bar 120 px wide is the same for
    /// `off` and `on`.
    fn icon_in_its_zone(off: Facts, on: Facts, own: Icon, with_next: Facts, next: Icon) {
        use crate::style::fonts::FontStore;
        use tiny_skia::Pixmap;
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let paper = Rgba {
            r: 250,
            g: 250,
            b: 250,
            a: 255,
        };
        for scale in [1.0_f32, 1.25, 1.3125, 2.0] {
            let (w, h) = ((900.0 * scale) as u32, (30.0 * scale) as u32);
            let mut paint = |facts: &Facts, width: f32| {
                let mut pixmap = Pixmap::new(w, h).unwrap();
                let mut painter = Painter::new(&mut pixmap, &mut fonts, None, scale);
                let row = (0.0, 4.0, width);
                draw(
                    &mut painter,
                    &theme,
                    &mut Kept::default(),
                    facts,
                    row,
                    paper,
                    scale,
                );
                drop(painter);
                pixmap
            };
            // The box of the pixels that differ between two bars, and
            // the box of a mask's ink in its square: left, top, right,
            // bottom.
            let grown = |found: Option<[u32; 4]>, x: u32, y: u32| {
                let [left, top, right, bottom] = found.unwrap_or([x, y, x, y]);
                Some([left.min(x), top.min(y), right.max(x), bottom.max(y)])
            };
            let differ = |a: &Pixmap, b: &Pixmap| {
                let mut found = None;
                for y in 0..h {
                    for x in 0..w {
                        if a.pixel(x, y) != b.pixel(x, y) {
                            found = grown(found, x, y);
                        }
                    }
                }
                found
            };
            let side = (ICON * scale).round() as u32;
            let ink = |icon: Icon| {
                let mut icons = Icons::default();
                let mask = icons.mask(icon, side).cloned().expect("the icon renders");
                let mut found = None;
                for (at, cover) in mask.alpha.iter().enumerate() {
                    if *cover > 0 {
                        found = grown(found, at as u32 % side, at as u32 / side);
                    }
                }
                found.expect("the icon has ink")
            };
            let bare = paint(&off, 900.0);
            let lit = paint(&on, 900.0);
            let [left, top, right, bottom] =
                differ(&bare, &lit).unwrap_or_else(|| panic!("at {scale}: no icon is drawn"));
            let [d_left, d_top, ..] =
                differ(&bare, &paint(&with_next, 900.0)).expect("the next icon is drawn");
            assert!(
                right - left < side && bottom - top < side,
                "at {scale}: the bars differ from {left}, {top} to {right}, {bottom}"
            );
            // Each square's corner, from where its ink begins.
            let [own_left, own_top, ..] = ink(own);
            let [dir_left, dir_top, ..] = ink(next);
            let corner = (left as f32 - own_left as f32, top as f32 - own_top as f32);
            let beside = (
                d_left as f32 - dir_left as f32,
                d_top as f32 - dir_top as f32,
            );
            let step = beside.0 - corner.0;
            assert!(
                (step - (ICON + GAP) * scale).abs() <= 1.0,
                "at {scale}: {own:?} is {step} px before {next:?}"
            );
            assert_eq!(corner.1, beside.1, "at {scale}: on the rows of {next:?}");
            if scale == 2.0 {
                let quiet = theme.syntax.comment;
                let full = (top..=bottom)
                    .flat_map(|y| (left..=right).map(move |x| (x, y)))
                    .any(|(x, y)| {
                        let pixel = lit.pixel(x, y).unwrap();
                        (pixel.red(), pixel.green(), pixel.blue()) == (quiet.r, quiet.g, quiet.b)
                    });
                assert!(full, "the icon is in the quiet color");
            }
            assert!(
                paint(&off, 120.0).data() == paint(&on, 120.0).data(),
                "at {scale}: no icon in a bar too narrow for its zone"
            );
        }
    }

    #[test]
    fn the_zones_stand_in_their_order_and_do_not_touch() {
        let p = places(200.0, 1000.0, ROOMS);
        let (path, room) = p.path.expect("a wide bar shows the path");
        let (count, count_room) = p.count.expect("and the count");
        let order = [
            p.active,
            p.mode,
            p.modified.unwrap(),
            path,
            p.focus.unwrap(),
            p.typewriter.unwrap(),
            p.direction.unwrap(),
            p.zoom.unwrap(),
            p.caret.unwrap(),
            count,
            p.busy,
        ];
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
        assert_eq!(p.active, 200.0 + PAD, "from the bar's left");
        assert_eq!(p.busy + BUSY, 1200.0 - PAD, "to its right");
        assert_eq!(count + count_room + GAP, p.busy);
        assert_eq!(p.caret.unwrap() + ROOMS.caret + GAP, count);
        assert_eq!(p.zoom.unwrap() + ROOMS.zoom + GAP, p.caret.unwrap());
        assert_eq!(p.direction.unwrap() + ICON + GAP, p.zoom.unwrap());
        assert_eq!(p.typewriter.unwrap() + ICON + GAP, p.direction.unwrap());
        assert_eq!(p.focus.unwrap() + ICON + GAP, p.typewriter.unwrap());
        assert_eq!(path + room + GAP, p.focus.unwrap());
        assert_eq!(p.modified.unwrap() + ICON + GAP, path);
    }

    /// A file with no count has no room for one, and the zones at its
    /// left stand nearer the busy sign.
    #[test]
    fn a_file_with_no_count_gives_its_room_to_the_path() {
        let with = places(0.0, 1000.0, ROOMS);
        let without = places(
            0.0,
            1000.0,
            Rooms {
                count: 0.0,
                ..ROOMS
            },
        );
        assert!(without.count.is_none());
        assert_eq!(without.caret.unwrap() + ROOMS.caret + GAP, without.busy);
        let room = |p: Places| p.path.unwrap().1;
        assert_eq!(room(without), room(with) + ROOMS.count + GAP);
    }

    /// With focus mode off its zone takes no room: each other zone is
    /// where it is with the mode on, typewriter mode's zone is a gap
    /// after the path's room, and the path has an icon and a gap more.
    #[test]
    fn with_focus_mode_off_its_zone_takes_no_room() {
        let on = places(0.0, 1000.0, ROOMS);
        let off = places(
            0.0,
            1000.0,
            Rooms {
                focus: 0.0,
                ..ROOMS
            },
        );
        assert!(on.focus.is_some());
        assert!(off.focus.is_none());
        let others = |p: Places| Places {
            path: None,
            focus: None,
            ..p
        };
        assert_eq!(others(off), others(on));
        let (path, room) = off.path.expect("a wide bar shows the path");
        assert_eq!(path + room + GAP, off.typewriter.unwrap());
        assert_eq!(room, on.path.unwrap().1 + ICON + GAP);
    }

    /// As the bar narrows, the count leaves first, then the zoom,
    /// focus mode, typewriter mode, the direction, the caret and
    /// modified. The two
    /// icons at the left and the busy sign stay. The path has 60 px or
    /// is not shown, and it is back once the count has left.
    #[test]
    fn a_narrow_bar_loses_its_zones_in_their_order() {
        let shown = |width: f32| {
            let p = places(0.0, width, ROOMS);
            [
                p.count.is_some(),
                p.zoom.is_some(),
                p.focus.is_some(),
                p.typewriter.is_some(),
                p.direction.is_some(),
                p.caret.is_some(),
                p.modified.is_some(),
            ]
        };
        let mut last = shown(2000.0);
        assert_eq!(last, [true; 7]);
        let mut left = Vec::new();
        let mut width = 2000.0;
        while width > 0.0 {
            let now = shown(width);
            for (zone, (was, is)) in last.iter().zip(now).enumerate() {
                assert!(*was || !is, "zone {zone} came back at {width}");
                if *was && !is {
                    left.push((zone, width));
                }
            }
            if let Some((_, room)) = places(0.0, width, ROOMS).path {
                assert!(room >= PATH_MIN, "a path in {room} px at {width}");
            }
            last = now;
            width -= 1.0;
        }
        let order: Vec<usize> = left.iter().map(|(zone, _)| *zone).collect();
        assert_eq!(order, [0, 1, 2, 3, 4, 5, 6], "the order of leaving");
        let (_, count_left_at) = left[0];
        assert!(places(0.0, count_left_at + 1.0, ROOMS).path.is_none());
        assert!(places(0.0, count_left_at, ROOMS).path.is_some());
        let least = places(0.0, 10.0, ROOMS);
        assert_eq!((least.active, least.mode), (PAD, PAD + ICON + GAP));
    }

    /// While a zone is shown, no two zones overlap, at any width.
    #[test]
    fn no_two_zones_overlap_at_any_width() {
        let least = PAD + ICON + GAP + ICON + GAP + GAP + BUSY + PAD;
        let mut width = 2000.0;
        while width >= least {
            let p = places(0.0, width, ROOMS);
            let mut spans = vec![(p.active, ICON), (p.mode, ICON)];
            spans.extend(p.modified.map(|x| (x, ICON)));
            spans.extend(p.path);
            spans.extend(p.focus.map(|x| (x, ICON)));
            spans.extend(p.typewriter.map(|x| (x, ICON)));
            spans.extend(p.direction.map(|x| (x, ICON)));
            spans.extend(p.zoom.map(|x| (x, ROOMS.zoom)));
            spans.extend(p.caret.map(|x| (x, ROOMS.caret)));
            spans.extend(p.count);
            spans.push((p.busy, BUSY));
            for pair in spans.windows(2) {
                let ((a, room), (b, _)) = (pair[0], pair[1]);
                assert!(a + room <= b, "at {width}: {spans:?}");
            }
            width -= 1.0;
        }
    }

    #[test]
    fn a_path_is_cut_in_its_folders_and_keeps_the_name() {
        let path = "~/notes/2026/journal.md";
        assert_eq!(fit_path(path, 230.0, widths), path, "it fits");
        // 22 characters of room: the name with its ellipsis takes 12.
        assert_eq!(
            fit_path(path, 220.0, widths),
            "~/notes/20\u{2026}/journal.md"
        );
        assert_eq!(fit_path(path, 130.0, widths), "~\u{2026}/journal.md");
        assert_eq!(fit_path(path, 120.0, widths), "\u{2026}/journal.md");
        // Less than the name: the name alone, cut at its end.
        assert_eq!(fit_path(path, 110.0, widths), "journal.md");
        assert_eq!(fit_path(path, 60.0, widths), "journ\u{2026}");
        assert_eq!(fit_path("journal.md", 60.0, widths), "journ\u{2026}");
        assert_eq!(
            fit_path("C:\\notes\\journal.md", 140.0, widths),
            "C:\u{2026}\\journal.md"
        );
        // A character of several bytes at the cut.
        assert_eq!(
            fit_path("~/\u{00E9}t\u{00E9}/journal.md", 140.0, widths),
            "~/\u{2026}/journal.md"
        );
        assert_eq!(
            fit_path("~/\u{00E9}t\u{00E9}/journal.md", 150.0, widths),
            "~/\u{00E9}\u{2026}/journal.md"
        );
    }

    #[test]
    fn the_home_folder_is_written_as_a_tilde() {
        use std::path::Path;
        let home = Path::new("/home/reader");
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            home_short(Path::new("/home/reader/notes/a.md"), Some(home)),
            format!("~{sep}notes{sep}a.md")
        );
        assert_eq!(
            home_short(Path::new("/srv/books/a.epub"), Some(home)),
            "/srv/books/a.epub"
        );
        assert_eq!(home_short(home, Some(home)), "/home/reader");
        assert_eq!(home_short(Path::new("/tmp/a.md"), None), "/tmp/a.md");
    }

    /// The rule on the text of Windows' paths: the long form of a
    /// canonical path is not shown, the home folder is found under it
    /// whatever the case of its letters, and a share keeps its two
    /// backslashes.
    #[test]
    fn a_windows_path_is_shown_without_its_long_form() {
        let home = [r"C:\Users\reader"];
        let short = |path: &str| short_text(path, &home, true);
        assert_eq!(short(r"\\?\C:\Users\reader\notes\a.md"), r"~\notes\a.md");
        assert_eq!(short(r"C:\Users\reader\notes\a.md"), r"~\notes\a.md");
        assert_eq!(short(r"\\?\c:\users\Reader\a.md"), r"~\a.md");
        assert_eq!(short(r"\\?\D:\Books\a.epub"), r"D:\Books\a.epub");
        assert_eq!(short(r"\\?\UNC\server\share\a.md"), r"\\server\share\a.md");
        assert_eq!(short(r"\\?\C:\Users\reader"), r"C:\Users\reader");
        assert_eq!(
            short(r"\\?\C:\Users\reader2\a.md"),
            r"C:\Users\reader2\a.md",
            "another folder whose name begins the same"
        );
        assert_eq!(
            short_text(r"\\?\C:\Users\reader\a.md", &[r"\\?\C:\Users\reader"], true),
            r"~\a.md",
            "the home folder in its long form"
        );
    }

    /// Elsewhere a backslash is a letter of a name, and nothing is
    /// taken from a path's start.
    #[test]
    fn a_backslash_is_a_letter_where_it_is_not_a_separator() {
        let home = ["/home/reader"];
        let short = |path: &str| short_text(path, &home, false);
        assert_eq!(short("/home/reader/notes/a.md"), "~/notes/a.md");
        assert_eq!(short(r"/home/reader\x/a.md"), r"/home/reader\x/a.md");
        assert_eq!(short("/home/Reader/a.md"), "/home/Reader/a.md");
        assert_eq!(short(r"\\?\C:\a.md"), r"\\?\C:\a.md");
        assert_eq!(short("/home/reader"), "/home/reader");
        assert_eq!(short_text("/srv/a.md", &[], false), "/srv/a.md");
    }

    /// A home folder reached through a link is still written `~`: the
    /// file's path is the real one, and the home folder is compared as
    /// `canonicalize` gives it too.
    #[cfg(unix)]
    #[test]
    fn a_home_folder_reached_through_a_link_is_still_short() {
        let root = std::env::temp_dir().join(format!("oryx-bar-home-{}", std::process::id()));
        // A run that failed can have left the folder: process ids come
        // back.
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("real/notes")).unwrap();
        let root = root.canonicalize().unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(root.join("real"), &link).unwrap();
        assert_eq!(
            home_short(&root.join("real/notes/a.md"), Some(&link)),
            "~/notes/a.md"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_column_counts_characters_from_the_start_of_the_line() {
        let source = "one\n\u{00E9}t\u{00E9} \u{4E2D}x\n";
        assert_eq!(column(source, 0, 0), Some(1));
        assert_eq!(column(source, 0, 3), Some(4), "the end of the first line");
        assert_eq!(column(source, 4, 4), Some(1));
        // Two letters of two bytes, a t, a space, a letter of three.
        assert_eq!(column(source, 4, 4 + 2 + 1 + 2 + 1 + 3), Some(6));
        assert_eq!(column(source, source.len(), source.len()), Some(1));
        assert_eq!(column(source, 4, 2), None, "a caret before its line");
        assert_eq!(column(source, 4, 5), None, "inside a character");
        let long = "x".repeat(COLUMN_REACH + 2);
        assert_eq!(column(&long, 0, COLUMN_REACH), Some(COLUMN_REACH + 1));
        assert_eq!(column(&long, 0, COLUMN_REACH + 1), None, "past the reach");
    }

    #[test]
    fn the_caret_reads_its_line_and_its_column() {
        assert_eq!(caret_text(12, Some(40)), "Ln 12, Col 40");
        assert_eq!(caret_text(1, None), "Ln 1");
    }

    #[test]
    fn a_size_reads_in_bytes_kb_mb_and_gb() {
        let cases: [(u64, &str); 16] = [
            (0, "0 bytes"),
            (1, "1 byte"),
            (999, "999 bytes"),
            (1_000, "1 KB"),
            (1_499, "1 KB"),
            (1_500, "2 KB"),
            (12_345, "12 KB"),
            (999_499, "999 KB"),
            // A size that rounds to 1000 of a unit is in the next one.
            (999_500, "1.0 MB"),
            (1_000_000, "1.0 MB"),
            // Three files the public pages name: the 8 MB Markdown
            // file, the program of 22.6 MB, the playlist of 194 MB.
            (8_235_180, "8.2 MB"),
            (22_629_272, "22.6 MB"),
            (194_459_745, "194.5 MB"),
            (999_949_999, "999.9 MB"),
            (999_950_000, "1.00 GB"),
            (1_234_567_890, "1.23 GB"),
        ];
        for (bytes, text) in cases {
            assert_eq!(size_text(bytes), text, "{bytes} bytes");
        }
        assert!(size_text(u64::MAX).ends_with(" GB"));
    }

    /// The size and the path share the room between the two groups.
    /// The size has its room first, and the path what is left, when
    /// that is 60 px. As the bar narrows the path leaves before the
    /// size, and the size changes nothing of the other zones.
    #[test]
    fn the_size_has_its_room_before_the_path() {
        const SIZED: Rooms = Rooms {
            size: 50.0,
            ..ROOMS
        };
        let mut seen = [false; 3];
        let mut width = 2000.0;
        while width > 0.0 {
            let (bare, sized) = (places(0.0, width, ROOMS), places(0.0, width, SIZED));
            assert_eq!(
                Places {
                    path: None,
                    size: None,
                    ..sized
                },
                Places { path: None, ..bare },
                "at {width}: the other zones are where they were"
            );
            assert_eq!(bare.size, None, "no size with no room for one");
            // The room between the two groups, and where it starts.
            let from = bare.modified.unwrap_or(bare.mode) + ICON + GAP;
            let to = bare
                .focus
                .or(bare.typewriter)
                .or(bare.direction)
                .or(bare.zoom)
                .or(bare.caret)
                .or(bare.count.map(|(x, _)| x))
                .unwrap_or(bare.busy);
            let room = to - GAP - from;
            assert_eq!(sized.size, (room >= 50.0).then_some(from), "at {width}");
            let left = room - 50.0 - GAP;
            assert_eq!(
                sized.path,
                (left >= PATH_MIN).then_some((from, left)),
                "at {width}"
            );
            if let Some((x, path_room)) = sized.path {
                assert_eq!(x + path_room + GAP + 50.0 + GAP, to, "at {width}");
            }
            match (sized.path.is_some(), sized.size.is_some()) {
                (true, true) => seen[0] = true,
                (false, true) => seen[1] = true,
                (false, false) => seen[2] = true,
                (true, false) => panic!("at {width}: a path and no size"),
            }
            width -= 1.0;
        }
        assert_eq!(seen, [true; 3], "both, the size alone, neither");
    }

    /// The size is drawn after the path, a gap between them, and a bar
    /// with a size is the bar without it but for those columns. With
    /// no path, a bar shows no size.
    #[test]
    fn the_size_is_after_the_path_and_moves_nothing_else() {
        use crate::style::fonts::FontStore;
        use tiny_skia::Pixmap;
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let paper = Rgba {
            r: 250,
            g: 250,
            b: 250,
            a: 255,
        };
        let bare = Facts {
            active: Active::Document,
            editing: true,
            modified: true,
            path: "~/notes/journal.md",
            size: None,
            focus: false,
            typewriter: false,
            direction: Some(Forced::Rtl),
            zoom: Some(110),
            caret: Some((12, Some(40))),
            count: Some("9 words"),
            count_scope: Some(Scope::Prose),
            busy: true,
        };
        let mut paint = |facts: &Facts| {
            let mut pixmap = Pixmap::new(900, 30).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            let row = (0.0, 3.0, 900.0);
            draw(
                &mut painter,
                &theme,
                &mut Kept::default(),
                facts,
                row,
                paper,
                1.0,
            );
            let widths = (
                painter.measure(facts.path, BODY_FAMILY, SIZE, 400),
                painter.measure("12 KB", BODY_FAMILY, SIZE, 400),
            );
            drop(painter);
            (pixmap, widths)
        };
        let (without, (path_w, size_w)) = paint(&bare);
        let sized = Facts {
            size: Some(12_345),
            ..bare
        };
        let (with, _) = paint(&sized);
        let differ: Vec<u32> = (0..900)
            .filter(|&x| (0..30).any(|y| with.pixel(x, y) != without.pixel(x, y)))
            .collect();
        assert!(!differ.is_empty(), "the size is drawn");
        let (first, last) = (differ[0] as f32, differ[differ.len() - 1] as f32);
        let path_x = PAD + 3.0 * (ICON + GAP);
        let start = path_x + path_w + GAP;
        // A digit's ink begins a pixel or two after its place.
        assert!(
            (start - 1.0..=start + 3.0).contains(&first),
            "the size begins at {first}, a gap after the path, which ends at {start}"
        );
        assert!(
            (start + size_w - 4.0..=start + size_w + 1.0).contains(&last),
            "the size ends at {last}, {size_w} px after {start}"
        );
        let none = Facts { path: "", ..bare };
        let stray = Facts { path: "", ..sized };
        assert!(
            paint(&none).0.data() == paint(&stray).0.data(),
            "no size without a path"
        );
    }

    /// In a room too short for both, the bar shows the size at the
    /// path's place and no path. The bar is 731 px wide, a window of
    /// 960 px at a scale of 1.3125, with the count's room of a text
    /// file: 67 px between the two groups.
    #[test]
    fn in_a_short_room_the_size_is_shown_and_the_path_is_not() {
        use crate::style::fonts::FontStore;
        use tiny_skia::Pixmap;
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let paper = Rgba {
            r: 250,
            g: 250,
            b: 250,
            a: 255,
        };
        // Nothing at the right of the mode's icon but the path and
        // the size.
        let facts = Facts {
            active: Active::Alone,
            editing: false,
            modified: false,
            path: "~/notes/journal.md",
            size: Some(8_235_180),
            focus: false,
            typewriter: false,
            direction: None,
            zoom: None,
            caret: None,
            count: None,
            count_scope: Some(Scope::Prose),
            busy: false,
        };
        let mut pixmap = Pixmap::new(731, 30).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let row = (0.0, 3.0, 731.0);
        draw(
            &mut painter,
            &theme,
            &mut Kept::default(),
            &facts,
            row,
            paper,
            1.0,
        );
        let size_w = painter.measure("8.2 MB", BODY_FAMILY, SIZE, 400);
        drop(painter);
        let after_mode = (PAD + 2.0 * ICON + GAP) as u32 + 1;
        let inked: Vec<u32> = (after_mode..731)
            .filter(|&x| {
                (5..27).any(|y| {
                    let pixel = pixmap.pixel(x, y).unwrap();
                    (pixel.red(), pixel.green(), pixel.blue()) != (250, 250, 250)
                })
            })
            .collect();
        assert!(!inked.is_empty(), "the size is drawn");
        let (first, last) = (inked[0] as f32, inked[inked.len() - 1] as f32);
        let start = PAD + 3.0 * (ICON + GAP);
        assert!(
            (start - 1.0..=start + 3.0).contains(&first),
            "the size begins at {first}, where a path would begin, {start}"
        );
        assert!(
            (start + size_w - 4.0..=start + size_w + 1.0).contains(&last),
            "the ink ends at {last}: the size alone ends {size_w} px after {start}"
        );
    }

    const PATHS: [&str; 4] = [
        "",
        "~/notes/journal.md",
        "~/a/long/folder/of/many/parts/and/more/parts/still/to/go/the-journal-of-the-year.md",
        "~/\u{643}\u{62a}\u{627}\u{628}/notes.md",
    ];
    const COUNTS: [Option<&str>; 3] = [
        None,
        Some("9 words"),
        Some("12,204 words \u{b7} 78,310 characters \u{b7} 1,512 lines \u{b7} 61 min"),
    ];
    /// No size, then the three kinds of text.
    const SIZES: [Option<u64>; 4] = [None, Some(980), Some(12_345), Some(8_235_180)];
    /// A canvas's width and height in pixels, and its scale.
    const CANVASES: [(u32, u32, f32); 4] = [
        (900, 60, 1.0),
        (1100, 80, 1.25),
        (300, 60, 1.0),
        (900, 60, 1.25),
    ];

    /// One frame of a bar: what it shows, by index and by bit, and the
    /// canvas it is painted on.
    #[derive(Debug, Clone, Copy)]
    struct Frame {
        path: usize,
        size: usize,
        count: usize,
        column: usize,
        bits: u8,
        focus: bool,
        typewriter: bool,
        zoom: Option<u32>,
        canvas: usize,
        tint: u8,
    }

    impl Frame {
        fn facts(&self) -> Facts<'static> {
            let editing = self.bits & 4 != 0;
            Facts {
                active: [Active::Alone, Active::Document, Active::Sidebar]
                    [(self.bits % 3) as usize],
                editing,
                modified: self.bits & 8 != 0,
                path: PATHS[self.path],
                size: SIZES[self.size],
                focus: self.focus,
                typewriter: self.typewriter,
                direction: [None, Some(Forced::Ltr), Some(Forced::Rtl)]
                    [(self.bits >> 4) as usize % 3],
                zoom: self.zoom,
                caret: editing.then_some((
                    12 + self.column * 9_000,
                    (self.column % 5 != 4).then_some(self.column + 1),
                )),
                count: COUNTS[self.count],
                count_scope: (self.count != 0 || self.bits & 64 != 0).then_some(Scope::Prose),
                busy: self.bits & 128 != 0,
            }
        }
    }

    /// Paints the frames through one `Kept`, as the window does (one
    /// canvas for a size, wiped where the last frame painted), and each
    /// frame again with nothing kept on a clear canvas. The two canvases
    /// are equal after each frame, byte for byte, and so are the painted
    /// bounds.
    fn kept_equals_whole(fonts: &mut crate::style::fonts::FontStore, frames: &[Frame]) {
        use tiny_skia::Pixmap;
        let theme = Theme::default_dark();
        let mut kept = Kept::default();
        // The window's canvas: which of `CANVASES` it is, its pixels,
        // and where its last frame painted.
        struct Window {
            canvas: usize,
            pixels: Pixmap,
            stale: Option<(f32, f32, f32, f32)>,
        }
        let mut window: Option<Window> = None;
        for (at, frame) in frames.iter().enumerate() {
            let (w, h, scale) = CANVASES[frame.canvas];
            let paper = Rgba {
                r: frame.tint,
                g: 22,
                b: 30,
                a: 255,
            };
            let row = (
                0.0,
                (h as f32 - (HEIGHT * scale).round()) / scale,
                w as f32 / scale,
            );
            let facts = frame.facts();
            if window.as_ref().map(|window| window.canvas) != Some(frame.canvas) {
                window = Some(Window {
                    canvas: frame.canvas,
                    pixels: Pixmap::new(w, h).unwrap(),
                    stale: None,
                });
            }
            let Window { pixels, stale, .. } = window.as_mut().unwrap();
            let mut painter = Painter::new(pixels, fonts, stale.take(), scale);
            draw(&mut painter, &theme, &mut kept, &facts, row, paper, scale);
            let dirty = painter.dirty();
            *stale = dirty;
            drop(painter);

            let mut clear = Pixmap::new(w, h).unwrap();
            let mut painter = Painter::new(&mut clear, fonts, None, scale);
            draw(
                &mut painter,
                &theme,
                &mut Kept::default(),
                &facts,
                row,
                paper,
                scale,
            );
            assert_eq!(
                dirty,
                painter.dirty(),
                "the bounds of frame {at}: {frame:?}"
            );
            drop(painter);
            assert!(
                pixels.data() == clear.data(),
                "frame {at} differs from the bar painted whole: {frame:?}"
            );
        }
    }

    /// The bar that keeps its widths, its cut path and its last picture
    /// is the bar painted whole, over the frames of a session: a file
    /// opened, keys typed, the same frame again, a count that comes, a
    /// size that changes at a save, comes and leaves, typewriter mode
    /// and focus mode switched on and off, a zoom, a narrow window,
    /// another scale, another page color.
    #[test]
    fn a_bar_that_keeps_what_it_drew_is_the_bar_painted_whole() {
        let first = Frame {
            path: 1,
            size: 2,
            count: 0,
            column: 0,
            bits: 0,
            focus: false,
            typewriter: false,
            zoom: None,
            canvas: 0,
            tint: 20,
        };
        let typed = |column| Frame {
            column,
            bits: 4 | 8,
            count: 1,
            ..first
        };
        let frames = [
            first,
            first,
            Frame { count: 2, ..first },
            Frame { count: 2, ..first },
            typed(1),
            typed(2),
            typed(2),
            typed(3),
            typed(4),
            Frame {
                size: 3,
                ..typed(4)
            },
            Frame {
                size: 0,
                ..typed(4)
            },
            Frame {
                size: 1,
                ..typed(4)
            },
            typed(4),
            Frame {
                count: 2,
                ..typed(4)
            },
            Frame {
                bits: 4 | 8 | 128,
                ..typed(4)
            },
            typed(4),
            Frame {
                typewriter: true,
                ..typed(4)
            },
            Frame {
                typewriter: true,
                ..typed(4)
            },
            typed(4),
            Frame {
                focus: true,
                ..typed(4)
            },
            Frame {
                focus: true,
                ..typed(4)
            },
            Frame {
                focus: true,
                typewriter: true,
                ..typed(4)
            },
            Frame {
                focus: true,
                canvas: 2,
                ..typed(4)
            },
            typed(4),
            Frame {
                zoom: Some(110),
                ..typed(4)
            },
            Frame {
                zoom: Some(300),
                bits: 4 | 16,
                ..typed(5)
            },
            Frame {
                path: 2,
                ..typed(5)
            },
            Frame {
                path: 2,
                canvas: 2,
                ..typed(5)
            },
            Frame {
                path: 2,
                canvas: 2,
                ..typed(6)
            },
            Frame {
                path: 2,
                size: 0,
                canvas: 2,
                ..typed(6)
            },
            Frame {
                path: 2,
                size: 3,
                ..typed(6)
            },
            Frame {
                path: 3,
                canvas: 1,
                ..typed(6)
            },
            Frame {
                path: 3,
                canvas: 1,
                ..typed(6)
            },
            Frame {
                path: 3,
                canvas: 3,
                ..typed(6)
            },
            Frame {
                path: 3,
                canvas: 0,
                ..typed(6)
            },
            Frame { tint: 240, ..first },
            first,
            Frame {
                path: 0,
                bits: 1,
                ..first
            },
        ];
        let mut fonts = crate::style::fonts::FontStore::new();
        kept_equals_whole(&mut fonts, &frames);
        // More texts than the bar keeps the widths of.
        let many: Vec<_> = (0..WIDTHS_KEPT + 10).map(typed).collect();
        kept_equals_whole(&mut fonts, &many);
    }

    /// Any order of frames: the bar that keeps what it drew is the bar
    /// painted whole.
    #[test]
    #[ignore]
    fn fuzz_bar_kept() {
        use proptest::prelude::*;
        fn frame() -> impl Strategy<Value = Frame> {
            (
                0..PATHS.len(),
                0..SIZES.len(),
                0..COUNTS.len(),
                0usize..12,
                any::<u8>(),
                any::<bool>(),
                any::<bool>(),
                prop::sample::select(vec![None, Some(90), Some(110), Some(300)]),
                prop::sample::select(vec![0usize, 0, 0, 1, 2, 3]),
                prop::sample::select(vec![20u8, 20, 240]),
            )
                .prop_map(
                    |(path, size, count, column, bits, focus, typewriter, zoom, canvas, tint)| {
                        Frame {
                            path,
                            size,
                            count,
                            column,
                            bits,
                            focus,
                            typewriter,
                            zoom,
                            canvas,
                            tint,
                        }
                    },
                )
        }
        // A frame, then the frames after it that differ from it by one
        // thing or by nothing: the bar's usual frames.
        fn run() -> impl Strategy<Value = Vec<Frame>> {
            (frame(), prop::collection::vec((0usize..11, frame()), 1..8)).prop_map(
                |(mut now, changes)| {
                    let mut frames = vec![now];
                    for (which, other) in changes {
                        match which {
                            0 => now.path = other.path,
                            1 => now.count = other.count,
                            2 | 3 => now.column = other.column,
                            4 => now.bits = other.bits,
                            5 => now.zoom = other.zoom,
                            6 => now.canvas = other.canvas,
                            7 => now.size = other.size,
                            8 => now.typewriter = other.typewriter,
                            9 => now.focus = other.focus,
                            _ => {}
                        }
                        frames.push(now);
                    }
                    frames
                },
            )
        }
        let fonts = std::cell::RefCell::new(crate::style::fonts::FontStore::new());
        proptest!(|(runs in prop::collection::vec(run(), 1..6))| {
            let frames: Vec<Frame> = runs.into_iter().flatten().collect();
            kept_equals_whole(&mut fonts.borrow_mut(), &frames);
        });
    }

    /// The line at the bar's top is a line of the dialogs over the
    /// page: the page's text color at their share, across the bar.
    #[test]
    fn the_top_line_is_the_pages_text_color_at_the_share_of_the_dialogs() {
        let theme = Theme::default_dark();
        let paper = theme.surface.background;
        let facts = Facts {
            active: Active::Alone,
            editing: false,
            modified: false,
            path: "",
            size: None,
            focus: false,
            typewriter: false,
            direction: None,
            zoom: None,
            caret: None,
            count: None,
            count_scope: None,
            busy: false,
        };
        let mut fonts = crate::style::fonts::FontStore::new();
        let mut pixmap = tiny_skia::Pixmap::new(300, 60).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        painter.fill(0.0, 0.0, 300.0, 60.0, 0.0, paper);
        // The same mix, painted beside the bar as the reference.
        painter.fill(
            0.0,
            5.0,
            300.0,
            1.0,
            0.0,
            parts::faint(theme.surface.foreground),
        );
        let mut kept = Kept::default();
        draw(
            &mut painter,
            &theme,
            &mut kept,
            &facts,
            (0.0, 30.0, 300.0),
            paper,
            1.0,
        );
        drop(painter);
        let at = |x: u32, y: u32| {
            let p = pixmap.pixel(x, y).unwrap();
            (p.red(), p.green(), p.blue())
        };
        assert_ne!(at(150, 30), (paper.r, paper.g, paper.b), "the line shows");
        for x in [0, 150, 299] {
            assert_eq!(at(x, 30), at(x, 5), "the line at {x}");
        }
        assert_eq!(at(150, 29), (paper.r, paper.g, paper.b), "one pixel row");
    }
}
