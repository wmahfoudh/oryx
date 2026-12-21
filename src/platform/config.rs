//! Persistent user configuration: `config.toml` in the user's config
//! directory, and the book positions beside it. A settings file that
//! does not exist yields the settings of a new install, any other read
//! problem yields defaults, never an error, and a value outside its
//! range is held to it. Both files are written through a temporary
//! file renamed over the old one, so a crash mid-write never leaves a
//! half file. Both files are shared by every window: a save puts in
//! what this window changed, a setting or its book's place, and keeps
//! the rest as the file has it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::export::ExportSettings;
use crate::layout::FrontMatterLook;
use crate::platform::{folders, save};
use crate::style::fonts::{BODY_FAMILY, CODE_FAMILY};
use crate::style::theme;
use crate::ui::settings::{
    whole_percent, SIZE_MAX, SIZE_MIN, SPACING_MAX, SPACING_MIN, SPACING_STANDARD, UI_SCALE_MAX,
    UI_SCALE_MIN, WIDTH_MIN, WIDTH_MOST,
};
use crate::ui::sidebar::{MAX_WIDTH, MIN_WIDTH};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: String,
    pub body_family: String,
    pub code_family: String,
    pub body_size: f32,
    pub code_size: f32,
    /// Where the reader was last looking: the folder of the last opened
    /// file, or the folder the sidebar was last rooted at, whichever came
    /// last. Seeds both the sidebar and the open dialog on the next run.
    /// Empty means never set.
    pub last_dir: String,
    /// Whether the folder sidebar was open at the last toggle, and how
    /// wide it was left. Both are written when a gesture ends, not per
    /// frame, so a drag does not hammer the disk. Open on a first run,
    /// so a fresh install shows where its files are; the first close
    /// is remembered like any toggle.
    pub sidebar_open: bool,
    pub sidebar_width: f32,
    /// The panel tab last active, so the sidebar reopens where it was.
    pub sidebar_tab: crate::ui::sidebar::Tab,
    /// Whether the sidebar lists dot files and folders; off by default,
    /// the file managers' convention, flipped by Ctrl+Shift+H.
    pub show_hidden: bool,
    /// Whether book text justifies; Ctrl+J flips it on a book.
    pub justify: bool,
    /// Whether markdown prose justifies; Ctrl+J flips it on a markdown
    /// document. Remembered apart from books, whose justified default
    /// suits their narrower measure.
    pub justify_markdown: bool,
    /// Manual interface scale on top of the display's own factor, 1.0
    /// at the detected baseline. Adjusted in the settings dialog.
    pub ui_scale: f32,
    /// Whether a file of lines (code, text, markdown in the editor)
    /// shows its line numbers in the left margin; off by default, an
    /// on/off row in the settings dialog.
    pub line_numbers: bool,
    /// Whether the status bar shows at the bottom of the window, an
    /// on/off row in the settings dialog. On at a new install
    /// (`Config::new_install`), and off for a file that has no such
    /// key. Its key in the file is the one of the corner word count,
    /// which the bar replaced: a file with the count on shows the bar.
    #[serde(rename = "word_count")]
    pub status_bar: bool,
    /// Whether the open file is saved when the window loses focus; off
    /// by default, since it writes without asking. An on/off row in the
    /// settings dialog.
    pub save_on_focus_loss: bool,
    /// The open file is saved after a pause of this many seconds since
    /// the last edit; 0, the default, never. A row in the settings
    /// dialog offers a few choices up to a quarter of an hour; a value
    /// written by hand is honored as it stands, up to the same limit.
    pub save_after_pause: u32,
    /// Whether the system's input method is on in the editor and in
    /// the text fields, to type Chinese, Japanese or Korean; off by
    /// default. An on/off row in the settings dialog.
    pub input_method: bool,
    /// Whether a right click on the page copies the selection, as
    /// `Ctrl+C` does; off by default. An on/off row in the settings
    /// dialog.
    pub copy_on_right_click: bool,
    /// Typewriter mode: whether the editor keeps the row of the caret
    /// at the middle of the window while the text scrolls; off by
    /// default. An on/off row in the settings dialog, and `F9`.
    pub typewriter_mode: bool,
    /// Focus mode: whether the editor dims the text around the rows of
    /// the caret; off by default. A row in the settings dialog, and
    /// `F8`.
    pub focus_mode: bool,
    /// The rows focus mode leaves in full color, the caret's row in
    /// their middle; 3 by default. The row in the settings dialog
    /// offers 1, 3, 5, 7 and 9, and `F8` turns the mode on at this
    /// number. A value written by hand is honored as it stands, from 1
    /// to 9: an even number has its extra row under the caret's.
    pub focus_lines: u32,
    /// The most characters a line shows in a text file and in the
    /// editor of a markdown file: the text column is capped at that
    /// width and centered. None, the default, is the page's width, and
    /// the file then has no key. A row in the settings dialog offers
    /// the multiples of 5 from 40 up; a value written by hand is
    /// honored as it stands, from 40 to 1000, and 0 is no cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_width: Option<u32>,
    /// The space between the lines of a code file, of a text file and
    /// of the editor of a markdown file, as a percent of the standard
    /// space; 100 by default. A row in the settings dialog offers the
    /// tens from 40 to 200; a value written by hand is honored as it
    /// stands, between the same two ends.
    pub code_text_spacing: u32,
    /// The space between the lines of a markdown page, of a book and of
    /// the help page, with the gaps between their blocks, as a percent
    /// of the standard space; 100 by default. The same values as
    /// `code_text_spacing`.
    pub markdown_spacing: u32,
    /// How a page shows the front matter of a markdown file: `table`
    /// by default, `text` or `hidden`. A word the file does not know
    /// reads as `table`.
    pub front_matter: FrontMatterLook,
    /// Where the welcome page's tips stand in their rotation: the index
    /// of the next tip to show. Advances each time the page shows one,
    /// at a launch with no file or on the link under the tip.
    pub tip: u32,
    /// The PDF's settings, the rows of the PDF tab of the settings
    /// dialog; None until one of them is first changed, and an export
    /// is then seeded from the fields above (`export_settings`). A
    /// table, so it follows the plain values and precedes the window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export: Option<ExportSettings>,
    /// Window geometry from the last clean exit; None until the first
    /// one. Must stay the last field so its table serializes after the
    /// plain values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowState>,
}

/// Saved window geometry in physical pixels. The position is absent on
/// Wayland, where the compositor owns placement. While the window is
/// maximized the fields keep the floating geometry underneath, so
/// unmaximizing after a restart lands where the user left it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WindowState {
    pub width: u32,
    pub height: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    pub maximized: bool,
}

impl WindowState {
    /// The saved position, kept only while the window rectangle still
    /// overlaps one of the monitor rectangles (x, y, width, height), so a
    /// window last seen on an unplugged monitor falls back to the
    /// platform's own placement.
    pub fn position_on(&self, monitors: &[(i32, i32, u32, u32)]) -> Option<(i32, i32)> {
        let (x, y) = (self.x?, self.y?);
        let visible = monitors.iter().any(|&(mx, my, mw, mh)| {
            x < mx + mw as i32
                && x + self.width as i32 > mx
                && y < my + mh as i32
                && y + self.height as i32 > my
        });
        visible.then_some((x, y))
    }
}

impl Default for Config {
    fn default() -> Config {
        Config {
            theme: "dracula".to_string(),
            body_family: BODY_FAMILY.to_string(),
            code_family: CODE_FAMILY.to_string(),
            body_size: 22.0,
            code_size: 20.0,
            last_dir: String::new(),
            sidebar_open: true,
            sidebar_width: crate::ui::sidebar::DEFAULT_WIDTH,
            sidebar_tab: crate::ui::sidebar::Tab::Files,
            show_hidden: false,
            justify: true,
            justify_markdown: false,
            ui_scale: 1.0,
            line_numbers: false,
            status_bar: false,
            save_on_focus_loss: false,
            save_after_pause: 0,
            input_method: false,
            copy_on_right_click: false,
            typewriter_mode: false,
            focus_mode: false,
            focus_lines: crate::edit::focus::LINES_DEFAULT,
            text_width: None,
            code_text_spacing: SPACING_STANDARD,
            markdown_spacing: SPACING_STANDARD,
            front_matter: FrontMatterLook::Table,
            tip: 0,
            export: None,
            window: None,
        }
    }
}

/// Where to start browsing: the first candidate that is still a directory,
/// falling back to the working directory. A folder that has been deleted
/// or unmounted since the last run drops through to the next candidate
/// rather than opening an empty tree.
pub fn browse_dir(candidates: impl IntoIterator<Item = Option<PathBuf>>) -> PathBuf {
    candidates
        .into_iter()
        .flatten()
        .find(|dir| dir.is_dir())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The user's home folder, the last browsing candidate before the
/// working directory: a packaged app may start in a system folder
/// (System32 for a Store app), which is no place to browse from.
pub fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|base| base.home_dir().to_path_buf())
}

/// Location of the config file, None when the platform gives no home.
pub fn path() -> Option<PathBuf> {
    let dir = folders::get().folders.config.as_ref()?;
    Some(dir.join("config.toml"))
}

/// Location of the reading-position file, beside the config.
pub fn positions_path() -> Option<PathBuf> {
    let dir = folders::get().folders.config.as_ref()?;
    Some(dir.join("positions.toml"))
}

/// How many books keep a remembered position.
const POSITIONS_KEPT: usize = 100;

/// Where reading stopped, per book, most recent last. Keyed by the
/// book's `dc:identifier` with the canonical path as fallback, holding
/// the source offset of the line at the top of the viewport.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Positions {
    pub book: Vec<BookPosition>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BookPosition {
    pub key: String,
    pub offset: usize,
    pub direction: crate::layout::DirectionMode,
}

impl Positions {
    pub fn load() -> Positions {
        positions_path()
            .map(|p| Self::load_from(&p))
            .unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Positions {
        Self::read(path).unwrap_or_default()
    }

    /// The list of `path`, None for a file that is missing or does not
    /// read.
    fn read(path: &Path) -> Option<Positions> {
        let text = std::fs::read_to_string(path).ok()?;
        // A file cut down to nothing, by a full disk or by hand, is no
        // empty list: it reads as a file that does not read.
        if text.trim().is_empty() {
            return None;
        }
        toml::from_str(&text).ok()
    }

    /// Takes the list as the file has it now: another window may have
    /// filed its book since this one read it. A file that does not read
    /// leaves the list in memory as it is.
    pub fn refresh(&mut self) {
        if let Some(fresh) = positions_path().and_then(|p| Self::read(&p)) {
            *self = fresh;
        }
    }

    /// Files a book's place and writes the list. Every window shares the
    /// file, a book in each: the place goes into the list as the file
    /// has it at this moment, or the window that closes last would put
    /// back every other book's place as its own launch had read it.
    pub fn file(&mut self, key: &str, offset: usize, direction: crate::layout::DirectionMode) {
        match positions_path() {
            Some(p) => self.file_to(&p, key, offset, direction),
            None => self.remember(key, offset, direction),
        }
    }

    pub fn file_to(
        &mut self,
        path: &Path,
        key: &str,
        offset: usize,
        direction: crate::layout::DirectionMode,
    ) {
        with_lock(path, || {
            if let Some(fresh) = Self::read(path) {
                *self = fresh;
            }
            self.remember(key, offset, direction);
            self.save_to(path);
        });
    }

    pub fn save(&self) {
        if let Some(p) = positions_path() {
            self.save_to(&p);
        }
    }

    pub fn save_to(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = toml::to_string(self).expect("positions serialize");
        if let Err(err) = save::write_atomic(path, text.as_bytes()) {
            eprintln!("oryx: cannot save positions {}: {err}", path.display());
        }
    }

    /// Files a book's position and reading direction, most recent last,
    /// the oldest pruned past the cap.
    pub fn remember(&mut self, key: &str, offset: usize, direction: crate::layout::DirectionMode) {
        self.remember_from(folders::base(), key, offset, direction);
    }

    /// `remember` for a copy whose stored paths are relative to `base`.
    /// A key that is a book's path is filed in its stored form, and the
    /// same book's key in full, saved by an installed copy, goes.
    fn remember_from(
        &mut self,
        base: Option<&str>,
        key: &str,
        offset: usize,
        direction: crate::layout::DirectionMode,
    ) {
        let stored = folders::stored(key, base);
        self.book.retain(|b| b.key != stored && b.key != key);
        self.book.push(BookPosition {
            key: stored,
            offset,
            direction,
        });
        if self.book.len() > POSITIONS_KEPT {
            let excess = self.book.len() - POSITIONS_KEPT;
            self.book.drain(..excess);
        }
    }

    pub fn lookup(&self, key: &str) -> Option<usize> {
        self.entry(folders::base(), key).map(|b| b.offset)
    }

    /// The remembered reading direction, automatic when the book is new.
    pub fn direction(&self, key: &str) -> crate::layout::DirectionMode {
        self.entry(folders::base(), key)
            .map(|b| b.direction)
            .unwrap_or_default()
    }

    /// The book's entry: under the stored form of its key, else under
    /// the key as given, which finds a path saved in full.
    fn entry(&self, base: Option<&str>, key: &str) -> Option<&BookPosition> {
        let stored = folders::stored(key, base);
        let under = |key: &str| self.book.iter().rev().find(|b| b.key == key);
        under(&stored).or_else(|| under(key))
    }
}

/// The settings as this Oryx last read or wrote them, the reference a
/// save compares against. A second window shares the file, and each
/// window writes at its exit at least (the window's size): a save puts
/// in the settings this window changed and leaves the others as the
/// file has them, or the last window to close would put back every
/// setting as its own launch had read it.
static SEEN: std::sync::Mutex<Option<toml::Table>> = std::sync::Mutex::new(None);

pub fn load() -> Config {
    let (config, seen) = match path() {
        Some(p) => load_with_baseline(&p),
        None => (Config::new_install(), toml::Table::new()),
    };
    *SEEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(seen);
    config.in_full(folders::base())
}

/// The settings of `path` with the table a later `save_changes` compares
/// against.
pub fn load_with_baseline(path: &Path) -> (Config, toml::Table) {
    let config = load_from(path);
    let seen = table_of(&config);
    (config, seen)
}

fn table_of(config: &Config) -> toml::Table {
    toml::Table::try_from(config).expect("config serializes")
}

pub fn load_from(path: &Path) -> Config {
    let mut config: Config = match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).unwrap_or_default(),
        // No file is a new install. A file that is there and does not
        // read is not one.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Config::new_install(),
        Err(_) => Config::default(),
    };
    config.hold_ranges();
    config
}

/// `value` held to `min..=max`; a value that is not a number, which
/// TOML can spell as `nan`, takes `fallback`.
fn held(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

impl Config {
    /// The settings of a new install, where no settings file exists
    /// yet: the defaults, with the status bar on. `Config::default()`
    /// is what a file reads as for the keys it does not have, so a
    /// file written before the bar keeps it off.
    pub fn new_install() -> Config {
        Config {
            status_bar: true,
            ..Config::default()
        }
    }

    /// Puts the name now of a theme a release renamed in the two
    /// settings that name a theme, the window's and the PDF's, and
    /// answers whether one changed. `dirs` are the theme folders: a
    /// name that still has its file there stands (`theme::renamed`).
    pub fn follow_theme_renames(&mut self, dirs: &[PathBuf]) -> bool {
        let pdf = self.export.as_mut().map(|export| &mut export.theme);
        let mut changed = false;
        for name in std::iter::once(&mut self.theme).chain(pdf) {
            if let Some(now) = theme::renamed(dirs, name) {
                *name = now.to_string();
                changed = true;
            }
        }
        changed
    }

    /// A theme renamed in the themes dialog, from `from` to `to`: the
    /// two settings that name a theme, the window's and the PDF's,
    /// follow it. Answers whether one changed.
    pub fn follow_rename(&mut self, from: &str, to: &str) -> bool {
        let pdf = self.export.as_mut().map(|export| &mut export.theme);
        let mut changed = false;
        for name in std::iter::once(&mut self.theme).chain(pdf) {
            if name == from {
                *name = to.to_string();
                changed = true;
            }
        }
        changed
    }

    /// What an export renders with: the saved table, or the values
    /// seeded from the appearance settings while no row of the PDF tab
    /// was ever changed. No reading preference is written over a saved
    /// value: `justify` is the PDF's own, whatever `Ctrl+J` last set
    /// for the screen.
    pub fn export_settings(&self) -> ExportSettings {
        self.export
            .clone()
            .unwrap_or_else(|| ExportSettings::seeded_from(self))
    }

    /// The settings as the file holds them, for a copy whose stored
    /// paths are relative to `base`: the last folder in its stored form.
    /// The reference a save compares against is in this form too.
    fn as_stored(&self, base: Option<&str>) -> Config {
        Config {
            last_dir: folders::stored(&self.last_dir, base),
            ..self.clone()
        }
    }

    /// The settings as the window uses them, from the ones a file
    /// holds: the last folder as a full path.
    fn in_full(self, base: Option<&str>) -> Config {
        Config {
            last_dir: folders::read(&self.last_dir, base),
            ..self
        }
    }

    /// Holds every numeric field to the range its settings control
    /// offers, so a hand-edited file cannot hand the engine a zero font
    /// size or a scale of nothing.
    fn hold_ranges(&mut self) {
        let defaults = Config::default();
        self.body_size = held(self.body_size, defaults.body_size, SIZE_MIN, SIZE_MAX);
        self.code_size = held(self.code_size, defaults.code_size, SIZE_MIN, SIZE_MAX);
        // The scale is a whole percent, as the dialog shows it: a file
        // written when a step was a sum in `f32` can hold 0.99999994.
        self.ui_scale = whole_percent(held(
            self.ui_scale,
            defaults.ui_scale,
            UI_SCALE_MIN,
            UI_SCALE_MAX,
        ));
        self.save_after_pause = self.save_after_pause.min(crate::edit::autosave::PAUSE_MAX);
        self.focus_lines = self.focus_lines.clamp(1, crate::edit::focus::LINES_MAX);
        self.text_width = self
            .text_width
            .filter(|&chars| chars > 0)
            .map(|chars| chars.clamp(WIDTH_MIN, WIDTH_MOST));
        self.code_text_spacing = self.code_text_spacing.clamp(SPACING_MIN, SPACING_MAX);
        self.markdown_spacing = self.markdown_spacing.clamp(SPACING_MIN, SPACING_MAX);
        self.sidebar_width = held(
            self.sidebar_width,
            defaults.sidebar_width,
            MIN_WIDTH,
            MAX_WIDTH,
        );
        if let Some(export) = self.export.as_mut() {
            export.body_size = held(export.body_size, defaults.body_size, SIZE_MIN, SIZE_MAX);
            export.code_size = held(export.code_size, defaults.code_size, SIZE_MIN, SIZE_MAX);
            export.line_spacing = export.line_spacing.clamp(SPACING_MIN, SPACING_MAX);
        }
    }
}

pub fn save(config: &Config) {
    let Some(p) = path() else {
        return;
    };
    let config = config.as_stored(folders::base());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let before = seen.take().unwrap_or_default();
    *seen = Some(save_changes(&p, &config, &before));
}

/// Writes the settings that moved since `seen` into the file as it is
/// on disk now, and answers the new reference. A setting is one
/// top-level key, the window's table and the export's each a whole: the
/// last window to close decides the next launch's size, as expected. A
/// file that is missing or does not read is written whole. Keys this
/// version does not know stay in the file.
pub fn save_changes(path: &Path, config: &Config, seen: &toml::Table) -> toml::Table {
    with_lock(path, || merge_changes(path, config, seen))
}

/// Holds the lock file beside `path` while `write` runs, so two windows
/// merging into one file never read it in the same moment and drop
/// each other's change. A lock that cannot be taken, in a folder that
/// refuses the file, lets the write go on as before.
fn with_lock<T>(path: &Path, write: impl FnOnce() -> T) -> T {
    let held = std::fs::File::create(path.with_extension("lock"))
        .and_then(|file| file.lock().map(|()| file))
        .ok();
    let out = write();
    drop(held);
    out
}

fn merge_changes(path: &Path, config: &Config, seen: &toml::Table) -> toml::Table {
    let current = table_of(config);
    let on_disk = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok());
    let merged = match on_disk {
        Some(mut table) => {
            for key in seen.keys().chain(current.keys()) {
                if seen.get(key) == current.get(key) {
                    continue;
                }
                match current.get(key) {
                    Some(value) => table.insert(key.clone(), value.clone()),
                    None => table.remove(key),
                };
            }
            table
        }
        None => current.clone(),
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = toml::to_string(&merged).expect("config serializes");
    if let Err(err) = save::write_atomic(path, text.as_bytes()) {
        eprintln!("oryx: cannot save config {}: {err}", path.display());
    }
    current
}

pub fn save_to(path: &Path, config: &Config) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = toml::to_string(config).expect("config serializes");
    if let Err(err) = save::write_atomic(path, text.as_bytes()) {
        eprintln!("oryx: cannot save config {}: {err}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{Orientation, PageSize};

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("oryx-config-{}-{name}", std::process::id()))
    }

    /// Two windows, a book in each, one positions file: the window that
    /// closes last wrote the list as its launch had read it, and the
    /// other book's place was gone.
    #[test]
    fn two_windows_keep_each_other_s_place_in_a_book() {
        use crate::layout::DirectionMode;
        let path = temp_path("two-books.toml");
        let _ = std::fs::remove_file(&path);
        let mut a = Positions::load_from(&path);
        let mut b = Positions::load_from(&path);
        a.file_to(&path, "holmes", 1275, DirectionMode::default());
        b.file_to(&path, "small", 40, DirectionMode::default());
        let on_disk = Positions::load_from(&path);
        assert_eq!(
            on_disk.lookup("holmes"),
            Some(1275),
            "the first window's book"
        );
        assert_eq!(on_disk.lookup("small"), Some(40));
        // The window that filed last now knows the other's place too,
        // for a book it opens later.
        assert_eq!(b.lookup("holmes"), Some(1275));
        // A window files its own book again over its older place.
        a.file_to(&path, "holmes", 3000, DirectionMode::default());
        let on_disk = Positions::load_from(&path);
        assert_eq!(on_disk.lookup("holmes"), Some(3000));
        assert_eq!(on_disk.lookup("small"), Some(40));
        assert_eq!(on_disk.book.len(), 2);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_positions_file_that_does_not_read_keeps_the_places_in_memory() {
        use crate::layout::DirectionMode;
        let path = temp_path("broken-books.toml");
        let mut held = Positions::default();
        held.remember("kept", 12, DirectionMode::default());
        std::fs::write(&path, "book = [broken").unwrap();
        held.file_to(&path, "new", 7, DirectionMode::default());
        let on_disk = Positions::load_from(&path);
        assert_eq!(on_disk.lookup("kept"), Some(12));
        assert_eq!(on_disk.lookup("new"), Some(7));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn an_empty_positions_file_keeps_the_places_in_memory() {
        use crate::layout::DirectionMode;
        let path = temp_path("empty-books.toml");
        let mut held = Positions::default();
        held.remember("kept", 12, DirectionMode::default());
        std::fs::write(&path, "").unwrap();
        held.file_to(&path, "new", 7, DirectionMode::default());
        let on_disk = Positions::load_from(&path);
        assert_eq!(on_disk.lookup("kept"), Some(12));
        assert_eq!(on_disk.lookup("new"), Some(7));
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(path.with_extension("lock")).ok();
    }

    /// Two windows writing in the same moment: each read of the file
    /// happens under the lock, so neither merge is built on a file the
    /// other is about to replace.
    #[test]
    fn two_windows_saving_at_once_lose_nothing() {
        let path = temp_path("two-windows-at-once.toml");
        save_to(&path, &Config::default());
        let writer = |path: PathBuf, tips: bool| {
            std::thread::spawn(move || {
                let (mut config, mut seen) = load_with_baseline(&path);
                for round in 0..150u32 {
                    if tips {
                        config.tip = round + 1;
                    } else {
                        config.show_hidden = round % 2 == 1;
                    }
                    seen = save_changes(&path, &config, &seen);
                }
            })
        };
        let a = writer(path.clone(), true);
        let b = writer(path.clone(), false);
        a.join().unwrap();
        b.join().unwrap();
        let on_disk = load_from(&path);
        assert_eq!(on_disk.tip, 150, "the first window's last change");
        assert!(on_disk.show_hidden, "and the second window's");
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(path.with_extension("lock")).ok();
    }

    /// Two windows share the file. Each wrote its whole memory, so the
    /// last to close put back every setting as its launch had read it.
    #[test]
    fn two_windows_keep_each_other_s_settings() {
        let path = temp_path("two-windows.toml");
        save_to(&path, &Config::default());
        let (mut a, mut a_seen) = load_with_baseline(&path);
        let (mut b, mut b_seen) = load_with_baseline(&path);
        a.show_hidden = true;
        a.theme = "oryx-paper".to_string();
        a_seen = save_changes(&path, &a, &a_seen);
        // The other window closes last and writes its size, as every
        // exit does; it never touched the two settings.
        b.window = Some(WindowState {
            width: 640,
            height: 480,
            ..WindowState::default()
        });
        b.tip = 7;
        b_seen = save_changes(&path, &b, &b_seen);
        let on_disk = load_from(&path);
        assert!(on_disk.show_hidden, "the first window's setting stays");
        assert_eq!(on_disk.theme, "oryx-paper");
        assert_eq!(on_disk.tip, 7, "and the second window's own changes land");
        assert_eq!(
            on_disk.window.map(|w| (w.width, w.height)),
            Some((640, 480))
        );
        // A setting moved and moved back is a change each time.
        a.show_hidden = false;
        let _ = save_changes(&path, &a, &a_seen);
        assert!(!load_from(&path).show_hidden);
        assert_eq!(load_from(&path).tip, 7, "the other window's tip untouched");
        let _ = b_seen;
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_save_over_an_unreadable_file_writes_everything() {
        let path = temp_path("unreadable.toml");
        std::fs::write(&path, "theme = [broken").unwrap();
        let (mut config, seen) = load_with_baseline(&path);
        config.status_bar = true;
        let _ = save_changes(&path, &config, &seen);
        let on_disk = load_from(&path);
        assert!(on_disk.status_bar);
        assert_eq!(on_disk.theme, Config::default().theme);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_save_keeps_a_key_this_version_does_not_know() {
        let path = temp_path("newer.toml");
        std::fs::write(&path, "from_a_newer_oryx = 3\nword_count = false\n").unwrap();
        let (mut config, seen) = load_with_baseline(&path);
        config.status_bar = true;
        let _ = save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("from_a_newer_oryx = 3"), "{text}");
        assert!(text.contains("word_count = true"), "{text}");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_position_carries_its_direction() {
        use crate::layout::DirectionMode;
        let mut p = Positions::default();
        p.remember("book", 10, DirectionMode::Rtl);
        assert_eq!(p.lookup("book"), Some(10));
        assert_eq!(p.direction("book"), DirectionMode::Rtl);
        let path = temp_path("direction.toml");
        p.save_to(&path);
        let loaded = Positions::load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.direction("book"), DirectionMode::Rtl);
        let old: Positions = toml::from_str("[[book]]\nkey = \"k\"\noffset = 3\n").unwrap();
        assert_eq!(
            old.direction("k"),
            DirectionMode::Auto,
            "an entry from before the field reads automatic"
        );
    }

    #[test]
    fn export_justify_round_trips() {
        let path = temp_path("justify.toml");
        let config = Config {
            export: Some(ExportSettings {
                justify: false,
                ..ExportSettings::default()
            }),
            ..Config::default()
        };
        save_to(&path, &config);
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded, config);
    }

    #[test]
    fn book_page_sizes_round_trip() {
        for page in [PageSize::A5, PageSize::SixByNine, PageSize::FiveByEight] {
            let path = temp_path("trim.toml");
            let config = Config {
                export: Some(ExportSettings {
                    page,
                    ..ExportSettings::default()
                }),
                ..Config::default()
            };
            save_to(&path, &config);
            let loaded = load_from(&path);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(loaded, config, "{page:?}");
        }
    }

    #[test]
    fn justify_defaults_on() {
        assert!(
            Config::default().justify,
            "book text justifies out of the box"
        );
    }

    #[test]
    fn markdown_justify_defaults_off_and_round_trips() {
        assert!(
            !Config::default().justify_markdown,
            "markdown reads ragged out of the box"
        );
        let path = temp_path("justify-md.toml");
        let config = Config {
            justify_markdown: true,
            ..Config::default()
        };
        save_to(&path, &config);
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(loaded.justify_markdown, "the preference persists");
    }

    #[test]
    fn browse_dir_takes_the_first_folder_that_still_exists() {
        let real = std::env::temp_dir();
        let gone = real.join("oryx-no-such-folder-ever");
        assert_eq!(
            browse_dir([Some(gone.clone()), Some(real.clone())]),
            real,
            "a folder that vanished drops through"
        );
        assert_eq!(browse_dir([Some(real.clone()), Some(gone.clone())]), real);
        assert_eq!(
            browse_dir([None, Some(real.clone())]),
            real,
            "an absent candidate is skipped"
        );
    }

    #[test]
    fn browse_dir_falls_back_to_the_working_directory() {
        let gone = std::env::temp_dir().join("oryx-no-such-folder-ever");
        assert_eq!(browse_dir([None, None]), PathBuf::from("."));
        assert_eq!(browse_dir([Some(gone)]), PathBuf::from("."));
    }

    #[test]
    fn browse_dir_refuses_a_file_as_a_starting_folder() {
        let file = std::env::temp_dir().join(format!("oryx-browse-{}", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        let real = std::env::temp_dir();
        assert_eq!(browse_dir([Some(file.clone()), Some(real.clone())]), real);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn config_round_trips() {
        let path = temp_path("round.toml");
        let config = Config {
            theme: "dracula".to_string(),
            body_family: "Test Sans".to_string(),
            code_family: "Test Mono".to_string(),
            body_size: 18.0,
            code_size: 16.0,
            last_dir: "/home/user/notes".to_string(),
            sidebar_open: true,
            sidebar_width: 320.0,
            sidebar_tab: crate::ui::sidebar::Tab::Outline,
            show_hidden: true,
            justify: false,
            justify_markdown: true,
            ui_scale: 1.15,
            line_numbers: true,
            status_bar: true,
            save_on_focus_loss: true,
            save_after_pause: 5,
            input_method: true,
            copy_on_right_click: true,
            typewriter_mode: true,
            focus_mode: true,
            focus_lines: 7,
            text_width: Some(70),
            code_text_spacing: 130,
            markdown_spacing: 70,
            front_matter: FrontMatterLook::Text,
            tip: 7,
            export: None,
            window: None,
        };
        save_to(&path, &config);
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded, config);
    }

    #[test]
    fn a_config_without_the_ui_scale_sits_at_the_baseline() {
        let path = temp_path("scaleless.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.ui_scale, 1.0);
    }

    #[test]
    fn a_config_written_before_the_sidebar_fields_defaults_them() {
        let path = temp_path("older.toml");
        std::fs::write(
            &path,
            "theme = \"nord\"\nbody_size = 20.0\nlast_dir = \"/tmp\"\n",
        )
        .unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.theme, "nord");
        assert!(loaded.sidebar_open, "open until the reader closes it");
        assert_eq!(loaded.sidebar_width, crate::ui::sidebar::DEFAULT_WIDTH);
        assert_eq!(
            loaded.sidebar_tab,
            crate::ui::sidebar::Tab::Files,
            "a config predating the tab field defaults to Files"
        );
    }

    /// The PDF's "Justify" is its own value: on with no table, and the
    /// saved one with a table, whatever the two reading preferences
    /// say.
    #[test]
    fn the_justification_of_an_export_is_the_pdf_s_own_value() {
        for (books, markdown) in [(false, false), (true, false), (false, true), (true, true)] {
            let reading = Config {
                justify: books,
                justify_markdown: markdown,
                ..Config::default()
            };
            assert!(
                reading.export_settings().justify,
                "on with no table, reading at {books} and {markdown}"
            );
            for saved in [false, true] {
                let config = Config {
                    export: Some(ExportSettings {
                        justify: saved,
                        ..ExportSettings::default()
                    }),
                    ..reading.clone()
                };
                assert_eq!(config.export_settings().justify, saved);
            }
        }
    }

    /// With no table an export follows the appearance settings, and
    /// with one it is the table.
    #[test]
    fn an_export_reads_the_saved_table_or_the_seed() {
        let config = Config {
            theme: "nord".to_string(),
            body_size: 19.0,
            ..Config::default()
        };
        assert_eq!(
            config.export_settings(),
            ExportSettings::seeded_from(&config)
        );
        let table = ExportSettings {
            theme: "black-and-white".to_string(),
            body_size: 11.0,
            page: PageSize::Letter,
            ..ExportSettings::default()
        };
        let saved = Config {
            export: Some(table.clone()),
            ..config
        };
        assert_eq!(saved.export_settings(), table);
    }

    #[test]
    fn export_settings_seed_from_the_appearance_settings() {
        let config = Config {
            theme: "nord".to_string(),
            body_size: 22.0,
            ..Config::default()
        };
        let export = ExportSettings::seeded_from(&config);
        assert_eq!(export.theme, "nord");
        assert_eq!(export.body_size, 22.0);
        assert_eq!(export.code_family, config.code_family);
        assert_eq!(export.page, PageSize::A4);
        assert_eq!(export.orientation, Orientation::Portrait);
        assert!(export.page_numbers, "on until the reader turns them off");
    }

    #[test]
    fn an_export_table_without_orientation_reads_portrait() {
        let path = temp_path("no-orientation.toml");
        std::fs::write(&path, "[export]\ntheme = \"nord\"\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        let export = loaded.export.expect("the table is read");
        assert_eq!(export.orientation, Orientation::Portrait);
    }

    #[test]
    fn a_config_written_before_the_export_table_defaults_it() {
        let path = temp_path("no-export.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.export, None);
    }

    #[test]
    fn export_table_round_trips_and_stays_before_the_window_table() {
        let path = temp_path("export.toml");
        let config = Config {
            export: Some(ExportSettings {
                theme: "oryx-light".to_string(),
                body_family: "DejaVu Sans".to_string(),
                code_family: "Courier Prime".to_string(),
                body_size: 11.0,
                code_size: 9.0,
                line_spacing: 130,
                page: PageSize::Letter,
                orientation: Orientation::Landscape,
                page_numbers: false,
                justify: true,
                front_matter: FrontMatterLook::Hidden,
            }),
            window: Some(WindowState {
                width: 1280,
                height: 800,
                x: None,
                y: None,
                maximized: false,
            }),
            ..Config::default()
        };
        save_to(&path, &config);
        let text = std::fs::read_to_string(&path).unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded, config);
        let export = text.find("[export]").expect("the export table is written");
        let window = text.find("[window]").expect("the window table is written");
        assert!(export < window, "window stays the last table");
    }

    #[test]
    fn window_state_round_trips() {
        let path = temp_path("window.toml");
        let config = Config {
            window: Some(WindowState {
                width: 1280,
                height: 800,
                x: Some(64),
                y: Some(-32),
                maximized: true,
            }),
            ..Config::default()
        };
        save_to(&path, &config);
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded, config);
    }

    #[test]
    fn window_state_without_position_round_trips() {
        let path = temp_path("window-nopos.toml");
        let config = Config {
            window: Some(WindowState {
                width: 1024,
                height: 768,
                x: None,
                y: None,
                maximized: false,
            }),
            ..Config::default()
        };
        save_to(&path, &config);
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded, config);
    }

    #[test]
    fn absent_window_table_gives_none() {
        let path = temp_path("no-window.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.window, None);
    }

    fn saved(x: i32, y: i32) -> WindowState {
        WindowState {
            width: 800,
            height: 600,
            x: Some(x),
            y: Some(y),
            maximized: false,
        }
    }

    #[test]
    fn position_kept_when_window_touches_a_monitor() {
        let monitors = [(0, 0, 1920, 1080), (1920, 0, 1920, 1080)];
        assert_eq!(saved(100, 100).position_on(&monitors), Some((100, 100)));
        assert_eq!(saved(2000, 200).position_on(&monitors), Some((2000, 200)));
        // Partly off the left edge still counts as visible.
        assert_eq!(saved(-400, 100).position_on(&monitors), Some((-400, 100)));
    }

    #[test]
    fn position_dropped_when_window_is_off_screen() {
        let monitors = [(0, 0, 1920, 1080)];
        // Fully right of, below, and left of the only monitor.
        assert_eq!(saved(2000, 100).position_on(&monitors), None);
        assert_eq!(saved(100, 1200).position_on(&monitors), None);
        assert_eq!(saved(-900, 100).position_on(&monitors), None);
    }

    #[test]
    fn position_absent_without_saved_coordinates() {
        let state = WindowState {
            width: 800,
            height: 600,
            x: None,
            y: None,
            maximized: false,
        };
        assert_eq!(state.position_on(&[(0, 0, 1920, 1080)]), None);
    }

    /// A hand-edited value outside the settings range is held to it, and
    /// a value that is not a number at all falls back to the default, so
    /// nothing unusable reaches the engine.
    #[test]
    fn out_of_range_values_are_held_to_the_settings_ranges() {
        use crate::ui::settings::{SIZE_MAX, SIZE_MIN, UI_SCALE_MIN};
        use crate::ui::sidebar::MIN_WIDTH;
        let path = temp_path("held");
        std::fs::write(
            &path,
            "body_size = 0\ncode_size = 100\nui_scale = 0\nsidebar_width = 5\n\
             [export]\nbody_size = 0\ncode_size = nan\n",
        )
        .unwrap();
        let config = load_from(&path);
        assert_eq!(config.body_size, SIZE_MIN);
        assert_eq!(config.code_size, SIZE_MAX);
        assert_eq!(config.ui_scale, UI_SCALE_MIN);
        assert_eq!(config.sidebar_width, MIN_WIDTH);
        let export = config.export.expect("the export table loads");
        assert_eq!(export.body_size, SIZE_MIN);
        assert_eq!(export.code_size, Config::default().code_size);
        std::fs::remove_file(&path).unwrap();
    }

    /// A scale that steps in `f32` left a hair off its percent, in a
    /// file written before the steps were whole percents, is read as
    /// the percent the dialog shows for it.
    #[test]
    fn a_scale_a_hair_off_its_percent_is_read_as_the_percent() {
        let path = temp_path("percent");
        for (written, read) in [
            ("0.9999999403953552", 1.0),
            ("1.0499999523162842", 1.05),
            ("1.2000000476837158", 1.2),
            ("1.033", 1.03),
        ] {
            std::fs::write(&path, format!("ui_scale = {written}\n")).unwrap();
            assert_eq!(load_from(&path).ui_scale, read, "{written}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_save_leaves_only_the_file_beside_itself() {
        let dir = std::env::temp_dir().join(format!("oryx-cfg-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config_path = dir.join("config.toml");
        save_to(&config_path, &Config::default());
        let mut positions = Positions::default();
        positions.remember("book", 7, crate::layout::DirectionMode::default());
        positions.save_to(&dir.join("positions.toml"));
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["config.toml", "positions.toml"]);
        assert_eq!(load_from(&config_path), Config::default());
        assert_eq!(
            Positions::load_from(&dir.join("positions.toml")).lookup("book"),
            Some(7)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_file_gives_the_settings_of_a_new_install() {
        let loaded = load_from(Path::new("/nonexistent/oryx-config.toml"));
        assert_eq!(loaded, Config::new_install());
        assert_eq!(loaded.theme, "dracula");
    }

    #[test]
    fn garbage_file_gives_defaults() {
        let path = temp_path("garbage.toml");
        std::fs::write(&path, "not [valid\ntoml = ").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded, Config::default());
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let path = temp_path("partial.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.theme, "nord");
        assert_eq!(loaded.body_size, 22.0);
        assert_eq!(loaded.last_dir, "");
    }

    #[test]
    fn a_fresh_config_opens_the_sidebar() {
        assert!(
            Config::default().sidebar_open,
            "a first run shows the panel; the first close keeps it closed"
        );
    }

    #[test]
    fn the_home_folder_is_the_last_candidate_before_the_working_directory() {
        let home = home_dir().expect("this machine has a home folder");
        assert!(home.is_dir());
        assert_eq!(
            browse_dir([None, None, Some(home.clone())]),
            home,
            "a first run browses home, not the folder the process started in"
        );
    }

    #[test]
    fn a_fresh_config_starts_at_the_first_tip() {
        assert_eq!(Config::default().tip, 0);
        let path = temp_path("tipless.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            loaded.tip, 0,
            "a config from before the tips starts at the first"
        );
    }

    #[test]
    fn line_numbers_start_off_and_an_older_config_keeps_them_so() {
        assert!(!Config::default().line_numbers);
        let path = temp_path("no-line-numbers-key.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(!loaded.line_numbers);
    }

    #[test]
    fn copy_on_right_click_starts_off_and_a_save_keeps_it_on() {
        assert!(!Config::default().copy_on_right_click);
        let path = temp_path("no-right-click-key.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let (mut config, seen) = load_with_baseline(&path);
        assert!(!config.copy_on_right_click, "an older config reads off");
        config.copy_on_right_click = true;
        let _ = save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        let on_disk = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(text.contains("copy_on_right_click = true"), "{text}");
        assert!(on_disk.copy_on_right_click, "the choice is kept");
        assert_eq!(on_disk.theme, "nord");
    }

    #[test]
    fn typewriter_mode_starts_off_and_a_save_keeps_it_on() {
        assert!(!Config::default().typewriter_mode);
        let path = temp_path("no-typewriter-key.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let (mut config, seen) = load_with_baseline(&path);
        assert!(!config.typewriter_mode, "an older config reads off");
        config.typewriter_mode = true;
        let _ = save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        let on_disk = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(text.contains("typewriter_mode = true"), "{text}");
        assert!(on_disk.typewriter_mode, "the choice is kept");
        assert_eq!(on_disk.theme, "nord");
    }

    #[test]
    fn focus_mode_starts_off_at_three_lines_and_a_save_keeps_both() {
        let defaults = Config::default();
        assert!(!defaults.focus_mode);
        assert_eq!(defaults.focus_lines, 3);
        let path = temp_path("no-focus-key.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let (mut config, seen) = load_with_baseline(&path);
        assert!(!config.focus_mode, "an older config reads off");
        assert_eq!(config.focus_lines, 3, "an older config reads three lines");
        config.focus_mode = true;
        config.focus_lines = 5;
        let _ = save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        let on_disk = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(text.contains("focus_mode = true"), "{text}");
        assert!(text.contains("focus_lines = 5"), "{text}");
        assert!(
            on_disk.focus_mode && on_disk.focus_lines == 5,
            "the choice is kept"
        );
        assert_eq!(on_disk.theme, "nord");
    }

    #[test]
    fn the_lines_of_focus_mode_are_held_from_one_to_nine() {
        let path = temp_path("focus-lines.toml");
        for (written, read) in [(0, 1), (1, 1), (4, 4), (9, 9), (40, 9)] {
            std::fs::write(&path, format!("focus_lines = {written}\n")).unwrap();
            assert_eq!(load_from(&path).focus_lines, read, "{written} in the file");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_input_method_starts_off_and_a_save_keeps_it_on() {
        assert!(!Config::default().input_method);
        let path = temp_path("no-input-method-key.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let (mut config, seen) = load_with_baseline(&path);
        assert!(!config.input_method, "an older config reads off");
        config.input_method = true;
        let _ = save_changes(&path, &config, &seen);
        let on_disk = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(on_disk.input_method, "the choice is kept");
        assert_eq!(on_disk.theme, "nord");
    }

    /// A new install has no settings file, and shows the status bar.
    /// A file that exists keeps the bar as it has it: off with no key,
    /// the file of an Oryx older than the bar, and off when it is
    /// empty or does not parse.
    #[test]
    fn the_status_bar_is_on_at_a_new_install_and_an_older_config_keeps_it_off() {
        assert!(Config::new_install().status_bar);
        assert_eq!(
            Config {
                status_bar: false,
                ..Config::new_install()
            },
            Config::default(),
            "a new install differs by the bar alone"
        );
        let path = temp_path("no-word-count-key.toml");
        let _ = std::fs::remove_file(&path);
        assert!(load_from(&path).status_bar, "no file");
        for text in [
            "theme = \"nord\"\n",
            "",
            "word_count = false\n",
            "theme = [broken",
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(!load_from(&path).status_bar, "{text:?}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    /// The first save of a new install writes the bar's key, so the
    /// next launch reads a file that has it.
    #[test]
    fn a_new_install_saves_the_status_bar_on_and_keeps_it_off_once_turned_off() {
        let path = temp_path("new-install.toml");
        let _ = std::fs::remove_file(&path);
        let (mut config, seen) = load_with_baseline(&path);
        config.tip = 1;
        let seen = save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("word_count = true"), "{text}");
        let (mut config, _) = load_with_baseline(&path);
        assert!(config.status_bar, "the second launch");
        config.status_bar = false;
        let _ = save_changes(&path, &config, &seen);
        let on_disk = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(path.with_extension("lock")).ok();
        assert!(!on_disk.status_bar);
    }

    /// A settings file that names a theme by the name it had before a
    /// release renamed it takes the new name, for the window and for
    /// the PDF. A file under the old name keeps both as they are.
    #[test]
    fn the_settings_follow_a_renamed_theme_unless_its_old_file_is_there() {
        let dir = std::env::temp_dir().join(format!("oryx-cfg-renamed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let light = "[surface]\nbackground = \"#ffffff\"\n";
        std::fs::write(dir.join("be-vocal.toml"), light).unwrap();
        let dirs = [dir.clone()];
        let named = |theme: &str, pdf: &str| Config {
            theme: theme.to_string(),
            export: Some(ExportSettings {
                theme: pdf.to_string(),
                ..ExportSettings::seeded_from(&Config::default())
            }),
            ..Config::default()
        };
        let mut config = named("be-vendible", "be-vendible");
        assert!(config.follow_theme_renames(&dirs));
        assert_eq!(config, named("be-vocal", "be-vocal"));
        assert!(
            !config.follow_theme_renames(&dirs),
            "nothing left to follow"
        );
        let mut config = named("dracula", "be-vendible");
        assert!(config.follow_theme_renames(&dirs));
        assert_eq!(config, named("dracula", "be-vocal"));
        let mut config = Config {
            theme: "be-vendible".to_string(),
            ..Config::default()
        };
        assert!(config.follow_theme_renames(&dirs), "no export table");
        assert_eq!(config.theme, "be-vocal");
        assert_eq!(config.export, None);
        std::fs::write(dir.join("be-vendible.toml"), light).unwrap();
        let mut config = named("be-vendible", "be-vendible");
        assert!(!config.follow_theme_renames(&dirs));
        assert_eq!(config, named("be-vendible", "be-vendible"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A theme renamed in the themes dialog takes the window's setting
    /// and the PDF's with it (the hunt of Task 577, claim B2). The
    /// PDF's was left on the old name, and the next PDF was written in
    /// the window's theme, with "theme mine is gone".
    #[test]
    fn the_settings_follow_a_theme_renamed_in_the_dialog() {
        let named = |theme: &str, pdf: &str| Config {
            theme: theme.to_string(),
            export: Some(ExportSettings {
                theme: pdf.to_string(),
                ..ExportSettings::seeded_from(&Config::default())
            }),
            ..Config::default()
        };
        let mut config = named("mine", "mine");
        assert!(config.follow_rename("mine", "ours"));
        assert_eq!(config, named("ours", "ours"));
        let mut config = named("dracula", "mine");
        assert!(config.follow_rename("mine", "ours"), "the PDF's alone");
        assert_eq!(config, named("dracula", "ours"));
        let mut config = named("mine", "nord");
        assert!(config.follow_rename("mine", "ours"), "the window's alone");
        assert_eq!(config, named("ours", "nord"));
        let mut config = named("dracula", "nord");
        assert!(!config.follow_rename("mine", "ours"), "neither");
        assert_eq!(config, named("dracula", "nord"));
        let mut config = Config {
            theme: "mine".to_string(),
            ..Config::default()
        };
        assert!(config.follow_rename("mine", "ours"), "no export table");
        assert_eq!(config.theme, "ours");
        assert_eq!(config.export, None);
    }

    /// The bar took the key of the corner word count: a file written
    /// with the count on shows the bar, and the key keeps its name.
    #[test]
    fn a_file_with_the_word_count_on_shows_the_status_bar() {
        let path = temp_path("word-count-on.toml");
        std::fs::write(&path, "word_count = true\n").unwrap();
        let (mut config, seen) = load_with_baseline(&path);
        assert!(config.status_bar);
        config.status_bar = false;
        let _ = save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(text.contains("word_count = false"), "{text}");
        assert!(!text.contains("status_bar"), "{text}");
    }

    #[test]
    fn autosave_starts_off_and_an_older_config_keeps_it_so() {
        let defaults = Config::default();
        assert!(!defaults.save_on_focus_loss);
        assert_eq!(defaults.save_after_pause, 0);
        let path = temp_path("no-autosave-keys.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(!loaded.save_on_focus_loss);
        assert_eq!(loaded.save_after_pause, 0);
    }

    #[test]
    fn a_hand_edited_pause_is_held_to_the_longest_choice() {
        let path = temp_path("long-pause.toml");
        std::fs::write(&path, "save_after_pause = 3600\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.save_after_pause, 900);
        let path = temp_path("odd-pause.toml");
        std::fs::write(&path, "save_after_pause = 7\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.save_after_pause, 7, "kept as written");
    }

    #[test]
    fn the_text_width_has_no_key_until_it_is_set() {
        assert_eq!(Config::default().text_width, None);
        let path = temp_path("no-text-width.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let mut config = load_from(&path);
        assert_eq!(config.text_width, None);
        save_to(&path, &config);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("text_width"), "{text}");
        config.text_width = Some(70);
        save_to(&path, &config);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("text_width = 70"), "{text}");
        assert_eq!(load_from(&path).text_width, Some(70));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_text_width_back_at_max_leaves_the_file() {
        let path = temp_path("text-width-max.toml");
        let mut config = Config {
            text_width: Some(85),
            ..Config::default()
        };
        let seen = save_changes(&path, &config, &toml::Table::new());
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("text_width = 85"));
        config.text_width = None;
        save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let _ = std::fs::remove_file(path.with_extension("lock"));
        assert!(!text.contains("text_width"), "{text}");
    }

    #[test]
    fn a_hand_edited_text_width_is_held_to_its_range() {
        for (written, read) in [
            ("72", Some(72)),
            ("40", Some(40)),
            ("12", Some(40)),
            ("0", None),
            ("1000", Some(1000)),
            ("250000", Some(1000)),
        ] {
            let path = temp_path("odd-text-width.toml");
            std::fs::write(&path, format!("text_width = {written}\n")).unwrap();
            let loaded = load_from(&path);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(loaded.text_width, read, "text_width = {written}");
        }
    }

    /// A file with no key reads 100, and a save of another setting
    /// leaves it without the key. A step of the row is kept.
    #[test]
    fn the_code_text_spacing_is_100_with_no_key_and_a_save_keeps_a_step() {
        assert_eq!(Config::default().code_text_spacing, 100);
        let path = temp_path("no-spacing-key.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let (mut config, seen) = load_with_baseline(&path);
        assert_eq!(config.code_text_spacing, 100, "an older config reads 100");
        config.line_numbers = true;
        let seen = save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("code_text_spacing"), "{text}");
        config.code_text_spacing = 130;
        let _ = save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        let on_disk = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        let _ = std::fs::remove_file(path.with_extension("lock"));
        assert!(text.contains("code_text_spacing = 130"), "{text}");
        assert_eq!(on_disk.code_text_spacing, 130, "the step is kept");
        assert_eq!(on_disk.theme, "nord");
    }

    #[test]
    fn a_hand_edited_code_text_spacing_is_held_to_its_range() {
        for (written, read) in [
            ("100", 100),
            ("115", 115),
            ("40", 40),
            ("39", 40),
            ("0", 40),
            ("200", 200),
            ("201", 200),
            ("4000000000", 200),
        ] {
            let path = temp_path("odd-spacing.toml");
            std::fs::write(&path, format!("code_text_spacing = {written}\n")).unwrap();
            let loaded = load_from(&path);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(
                loaded.code_text_spacing, read,
                "code_text_spacing = {written}"
            );
        }
    }

    /// The key of the pages is read as the key of the files of lines
    /// is: 100 with no key, a step kept, and neither key written for
    /// the other.
    #[test]
    fn the_markdown_spacing_is_100_with_no_key_and_a_save_keeps_a_step() {
        assert_eq!(Config::default().markdown_spacing, 100);
        let path = temp_path("no-markdown-spacing-key.toml");
        std::fs::write(&path, "theme = \"nord\"\ncode_text_spacing = 90\n").unwrap();
        let (mut config, seen) = load_with_baseline(&path);
        assert_eq!(config.markdown_spacing, 100, "an older config reads 100");
        assert_eq!(config.code_text_spacing, 90);
        config.line_numbers = true;
        let seen = save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("markdown_spacing"), "{text}");
        config.markdown_spacing = 70;
        let _ = save_changes(&path, &config, &seen);
        let text = std::fs::read_to_string(&path).unwrap();
        let on_disk = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        let _ = std::fs::remove_file(path.with_extension("lock"));
        assert!(text.contains("markdown_spacing = 70"), "{text}");
        assert_eq!(on_disk.markdown_spacing, 70, "the step is kept");
        assert_eq!(on_disk.code_text_spacing, 90, "the other row's value stays");
    }

    #[test]
    fn a_hand_edited_markdown_spacing_is_held_to_its_range() {
        for (written, read) in [
            ("100", 100),
            ("65", 65),
            ("40", 40),
            ("39", 40),
            ("0", 40),
            ("200", 200),
            ("201", 200),
            ("4000000000", 200),
        ] {
            let path = temp_path("odd-markdown-spacing.toml");
            std::fs::write(&path, format!("markdown_spacing = {written}\n")).unwrap();
            let loaded = load_from(&path);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(
                loaded.markdown_spacing, read,
                "markdown_spacing = {written}"
            );
        }
    }

    /// The front matter is a table with no key. A word the file does
    /// not know, or a value that is no word, reads as the table and
    /// leaves the other settings as the file has them.
    #[test]
    fn a_front_matter_the_file_does_not_know_reads_as_the_table() {
        assert_eq!(Config::default().front_matter, FrontMatterLook::Table);
        for (written, read) in [
            ("\"table\"", FrontMatterLook::Table),
            ("\"text\"", FrontMatterLook::Text),
            ("\"hidden\"", FrontMatterLook::Hidden),
            ("\"tabel\"", FrontMatterLook::Table),
            ("\"Hidden\"", FrontMatterLook::Table),
            ("3", FrontMatterLook::Table),
            ("true", FrontMatterLook::Table),
            ("[1, 2]", FrontMatterLook::Table),
        ] {
            let path = temp_path("odd-front-matter.toml");
            std::fs::write(
                &path,
                format!(
                    "front_matter = {written}\nmarkdown_spacing = 70\n\n\
                     [export]\nbody_size = 11.0\nfront_matter = {written}\n"
                ),
            )
            .unwrap();
            let loaded = load_from(&path);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(loaded.front_matter, read, "front_matter = {written}");
            assert_eq!(loaded.markdown_spacing, 70, "front_matter = {written}");
            let export = loaded.export.expect("the table is read");
            assert_eq!(export.front_matter, read, "the export's = {written}");
            assert_eq!(export.body_size, 11.0, "the export's = {written}");
        }
        // An export table written before the row shows the table.
        let path = temp_path("export-no-front-matter.toml");
        std::fs::write(
            &path,
            "front_matter = \"hidden\"\n\n[export]\nbody_size = 11.0\n",
        )
        .unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.front_matter, FrontMatterLook::Hidden);
        assert_eq!(
            loaded.export.expect("the table is read").front_matter,
            FrontMatterLook::Table
        );
    }

    /// An export table written before the row reads the standard, and
    /// not a spacing row of the settings dialog.
    #[test]
    fn an_export_table_without_a_line_spacing_reads_100() {
        let path = temp_path("export-no-spacing.toml");
        std::fs::write(
            &path,
            "markdown_spacing = 70\ncode_text_spacing = 130\n\n\
             [export]\ntheme = \"nord\"\nbody_size = 11.0\n",
        )
        .unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        let export = loaded.export.expect("the table is read");
        assert_eq!(export.line_spacing, 100);
        assert_eq!(export.body_size, 11.0);
        assert_eq!(loaded.markdown_spacing, 70);
    }

    #[test]
    fn a_hand_edited_export_line_spacing_is_held_to_its_range() {
        for (written, read) in [
            ("100", 100),
            ("65", 65),
            ("40", 40),
            ("39", 40),
            ("0", 40),
            ("200", 200),
            ("201", 200),
            ("4000000000", 200),
        ] {
            let path = temp_path("odd-export-spacing.toml");
            std::fs::write(&path, format!("[export]\nline_spacing = {written}\n")).unwrap();
            let loaded = load_from(&path);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(
                loaded.export.expect("the table is read").line_spacing,
                read,
                "line_spacing = {written}"
            );
        }
    }

    #[test]
    fn hidden_files_start_hidden_and_an_older_config_keeps_it_so() {
        assert!(!Config::default().show_hidden);
        let path = temp_path("no-hidden-key.toml");
        std::fs::write(&path, "theme = \"nord\"\n").unwrap();
        let loaded = load_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(!loaded.show_hidden);
    }

    const STICK: &str = r"\\?\E:\Stick\Oryx";
    const MOVED: &str = r"\\?\G:\Stick\Oryx";

    #[test]
    fn a_portable_copy_stores_the_last_folder_relative_and_reads_it_from_its_new_folder() {
        let path = temp_path("portable-last-dir.toml");
        let _ = std::fs::remove_file(&path);
        let config = Config {
            last_dir: r"\\?\E:\Stick\Books\comics".to_string(),
            ..Config::default()
        };
        save_changes(&path, &config.as_stored(Some(STICK)), &toml::Table::new());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(r#"last_dir = '..\Books\comics'"#)
                || text.contains(r#"last_dir = "..\\Books\\comics""#),
            "{text}"
        );
        let (read, seen) = load_with_baseline(&path);
        assert_eq!(
            seen.get("last_dir").and_then(|v| v.as_str()),
            Some(r"..\Books\comics"),
            "the reference of the next save is in the stored form"
        );
        assert_eq!(
            read.clone().in_full(Some(STICK)).last_dir,
            r"\\?\E:\Stick\Books\comics"
        );
        assert_eq!(
            read.in_full(Some(MOVED)).last_dir,
            r"\\?\G:\Stick\Books\comics",
            "the stick under another letter"
        );
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(path.with_extension("lock")).ok();
    }

    #[test]
    fn a_portable_copy_reads_a_last_folder_saved_in_full_and_keeps_one_on_another_drive() {
        let old = Config {
            last_dir: r"C:\Users\u\Documents".to_string(),
            ..Config::default()
        };
        assert_eq!(old.clone().in_full(Some(STICK)).last_dir, old.last_dir);
        assert_eq!(old.as_stored(Some(STICK)).last_dir, old.last_dir);
        let never = Config::default();
        assert_eq!(never.as_stored(Some(STICK)).last_dir, "");
        assert_eq!(never.in_full(Some(STICK)).last_dir, "");
    }

    #[test]
    fn an_installed_copy_stores_and_reads_the_last_folder_in_full() {
        for dir in [r"\\?\E:\Stick\Books", "/home/user/notes", ""] {
            let config = Config {
                last_dir: dir.to_string(),
                ..Config::default()
            };
            assert_eq!(config.as_stored(None), config);
            assert_eq!(config.clone().in_full(None), config);
        }
    }

    #[test]
    fn a_save_that_changes_no_setting_leaves_a_relative_last_folder_in_the_file() {
        let path = temp_path("portable-unchanged.toml");
        std::fs::write(&path, "last_dir = '..\\Books'\ntheme = \"nord\"\n").unwrap();
        let (config, seen) = load_with_baseline(&path);
        let mut config = config.in_full(Some(STICK));
        assert_eq!(config.last_dir, r"\\?\E:\Stick\Books");
        config.line_numbers = true;
        save_changes(&path, &config.as_stored(Some(STICK)), &seen);
        let table: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(table["last_dir"].as_str(), Some(r"..\Books"));
        assert_eq!(table["line_numbers"].as_bool(), Some(true));
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(path.with_extension("lock")).ok();
    }

    #[test]
    fn a_portable_copy_files_a_book_under_its_relative_path() {
        let book = r"\\?\E:\Stick\Books\a.cbz";
        let mut positions = Positions::default();
        positions.remember_from(Some(STICK), book, 40, Default::default());
        assert_eq!(positions.book.len(), 1);
        assert_eq!(positions.book[0].key, r"..\Books\a.cbz");
        assert_eq!(
            positions.entry(Some(STICK), book).map(|b| b.offset),
            Some(40)
        );
        assert_eq!(
            positions
                .entry(Some(MOVED), r"\\?\G:\Stick\Books\a.cbz")
                .map(|b| b.offset),
            Some(40),
            "the stick under another letter"
        );
        assert_eq!(
            positions.entry(Some(STICK), r"\\?\E:\Stick\Books\b.cbz"),
            None
        );
    }

    #[test]
    fn a_portable_copy_finds_a_key_saved_in_full_and_files_it_again_relative() {
        let book = r"\\?\E:\Stick\Books\a.cbz";
        let mut positions = Positions::default();
        positions.remember_from(None, book, 7, Default::default());
        assert_eq!(
            positions.book[0].key, book,
            "an installed copy files in full"
        );
        assert_eq!(
            positions.entry(Some(STICK), book).map(|b| b.offset),
            Some(7)
        );
        positions.remember_from(Some(STICK), book, 9, Default::default());
        let keys: Vec<&str> = positions.book.iter().map(|b| b.key.as_str()).collect();
        assert_eq!(keys, [r"..\Books\a.cbz"], "the key in full is gone");
        assert_eq!(
            positions.entry(Some(STICK), book).map(|b| b.offset),
            Some(9)
        );
    }

    #[test]
    fn a_portable_copy_finds_a_book_whichever_form_its_folder_and_the_path_have() {
        let plain = r"E:\Stick\Oryx";
        let book = r"\\?\E:\Stick\Books\a.cbz";
        let mut positions = Positions::default();
        positions.remember_from(Some(plain), book, 12, Default::default());
        assert_eq!(positions.book[0].key, r"..\Books\a.cbz");
        assert_eq!(
            positions.entry(Some(STICK), book).map(|b| b.offset),
            Some(12)
        );
        assert_eq!(
            positions
                .entry(Some(STICK), r"E:\Stick\Books\a.cbz")
                .map(|b| b.offset),
            Some(12)
        );
        let old = Config {
            last_dir: r"\\?\E:\Stick\Books".to_string(),
            ..Config::default()
        };
        assert_eq!(old.as_stored(Some(plain)).last_dir, r"..\Books");
    }

    #[test]
    fn a_portable_copy_keeps_a_book_on_another_drive_and_an_identifier_as_they_are() {
        let mut positions = Positions::default();
        for key in [
            r"\\?\C:\Users\u\Books\a.cbz",
            r"\\server\share\b.cbz",
            "urn:uuid:6ba7b810-9dad-11d1-80b4-00c04fd430c8",
            "urn:isbn:9780140449136|mobi",
        ] {
            positions.remember_from(Some(STICK), key, 3, Default::default());
            assert_eq!(positions.book.last().unwrap().key, key);
            assert_eq!(positions.entry(Some(STICK), key).map(|b| b.offset), Some(3));
            assert_eq!(positions.entry(None, key).map(|b| b.offset), Some(3));
        }
    }
}
