//! Folder sidebar: a persistent panel listing the open file's folder as a
//! tree. Directories sort before files, both alphabetical; the listing
//! keeps every file Oryx can display. Dot entries stay out of the tree
//! until the hidden-files toggle is on, when they are drawn dimmed; the
//! file shown in the document keeps its row whatever the toggle.
//! Expansion is in place and children are read on demand.
//! A folder reached through a symbolic link is entered rather than
//! expanded: the tree moves to the real folder, as if it had been
//! opened directly. A folder the system refuses to list shows one
//! notice row in place of its entries, so the tree never goes blank.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::{Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tiny_skia::Pixmap;

use crate::doc::load::{self, FileKind};
use crate::layout::DocY;
use crate::paint::painter::Painter;
use crate::style::fonts::{FontStore, BODY_FAMILY};
use crate::style::theme::{Rgba, Theme, Ui};
use crate::ui::icons::{self, Mask};
use crate::ui::outline::OutlineTree;
use crate::ui::overlay::{accent_fill, dim, guide, hover_pill, secondary, soft, with_alpha};
use crate::ui::scrollbar;

/// Panel width in pixels for a reader who has never dragged the edge.
pub const DEFAULT_WIDTH: f32 = 260.0;
/// Narrowest the panel goes, below which names stop being readable.
pub const MIN_WIDTH: f32 = 160.0;
/// Widest the panel goes whatever the window size.
pub const MAX_WIDTH: f32 = 640.0;
/// Document area a sidebar drag may never squeeze below.
const MIN_DOC: f32 = 240.0;
/// How far the grab zone of the right edge reaches past the panel.
pub const GRAB: f32 = 4.0;

pub const ROW_H: f32 = 30.0;
const PAD: f32 = 10.0;
const INDENT: f32 = 14.0;
const TEXT_SIZE: f32 = 15.0;
/// Room the type icon column takes before a row's name.
const ICON_W: f32 = 18.0;
/// Height of the caption row naming the two tabs. Chrome, like the row
/// metrics: fixed against zoom.
pub const CAPTION_H: f32 = 34.0;
/// Half the gap between the two tab cells, a dead zone for a click.
const CAPTION_GAP: f32 = 6.0;
/// Inset of a row's pill from both edges of the panel, and of the two
/// tab cells from the panel's edges.
const FILL_X: f32 = 6.0;
/// Width of the accent bar marking the open file or the current heading.
const BAR_W: f32 = 3.0;
/// The side of a mark's square; each mark of a row is drawn in it.
const MARK_H: f32 = 12.0;
/// The share of its row's color a mark is drawn at on a row that the
/// mouse, the keyboard and the open file leave alone.
const MARK_IDLE: f32 = 0.65;
/// The share of the text's color an outline heading below the top two
/// levels of the tree is drawn at.
const OUTLINE_DEEP: f32 = 0.8;
/// The triangle's center within its column, a pixel left of the middle
/// so the triangle and the mark after it breathe.
const TRIANGLE_CX: f32 = INDENT / 2.0 - 1.0;
/// The rightmost band of the panel, where a press goes to the bar rather
/// than to a row while the list scrolls; names stop short of it.
const STRIP_W: f32 = 14.0;
/// The height of the fade at an edge of the list that rows go on past.
const FADE_H: f32 = 12.0;
/// The room of each icon at the right end of the pinned row.
const SLOT_W: f32 = 24.0;

/// Where a row's parts sit for its depth: the triangle column, the mark
/// column and the name. The outline has no marks, so its names start
/// where the mark column would.
#[derive(Debug, PartialEq)]
pub struct RowLayout {
    pub triangle_x: f32,
    pub mark_x: f32,
    pub text_x: f32,
}

pub fn row_layout(depth: usize, marks: bool) -> RowLayout {
    let triangle_x = PAD + depth as f32 * INDENT;
    let mark_x = triangle_x + INDENT;
    RowLayout {
        triangle_x,
        mark_x,
        text_x: if marks { mark_x + ICON_W } else { mark_x },
    }
}

/// The x of the guide a row draws for `level`, one of the levels above
/// its own: the center of that level's triangle column.
pub fn guide_x(level: usize) -> f32 {
    PAD + level as f32 * INDENT + INDENT / 2.0
}

/// What the mouse rests on inside the panel.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Hover {
    Row(usize),
    Thumb,
    /// An icon of the pinned row.
    Icon(Place),
}

/// The folders the icons of the pinned row show, from the nearest to
/// the farthest.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Place {
    /// The folder of the open document. Its icon shows the open file's
    /// row there, selected.
    Here,
    /// The user's home folder.
    Home,
}

impl Place {
    /// The tooltip of the icon.
    pub fn name(self) -> &'static str {
        match self {
            Place::Here => "Locate open file",
            Place::Home => "Home folder",
        }
    }
}

/// Which panel tab is active; persisted in config.
#[derive(Debug, PartialEq, Eq, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tab {
    #[default]
    Files,
    Outline,
}

/// What a click inside the panel asks the app to do.
#[derive(Debug, PartialEq, Eq)]
pub enum SideClick {
    None,
    /// The active tab switched; the app persists it.
    Tab,
    /// Open this file in the document area.
    Open(PathBuf),
    /// Scroll the document to this heading block.
    Jump(usize),
    /// The press took the scrollbar thumb; the app drags it until release.
    Thumb,
    /// An icon of the pinned row: the app shows that folder.
    Show(Place),
}

/// The tab a click at panel coordinates lands on; None outside the
/// caption row and in the dead zone between the two captions.
pub fn caption_hit(width: f32, x: f32, y: f32) -> Option<Tab> {
    if !(0.0..CAPTION_H).contains(&y) {
        return None;
    }
    let mid = width / 2.0;
    if x >= FILL_X && x < mid - CAPTION_GAP {
        Some(Tab::Files)
    } else if x >= mid + CAPTION_GAP && x < width - FILL_X {
        Some(Tab::Outline)
    } else {
        None
    }
}

/// Shortens text with a trailing ellipsis to fit `avail`. `widths`
/// gives the width of each character of a text from one shaping (the
/// painter's `advances`), so the fitting stays pure and testable. The
/// text with the ellipsis is shaped once: the sum of the text's widths
/// says whether it fits, and the longest run of its characters whose
/// widths with the ellipsis's stay within `avail` is the cut, checked
/// by one more shaping. A candidate wider than its sum said (a letter
/// whose form changes at the cut) loses a character more, a step at a
/// time. Before, each step shaped the rest of the text again, and a
/// long title cost its length in shapings at every frame.
pub fn fit(text: &str, avail: f32, mut widths: impl FnMut(&str) -> Vec<f32>) -> String {
    let with_ellipsis = format!("{text}\u{2026}");
    let all = widths(&with_ellipsis);
    let (ellipsis, chars) = all.split_last().map_or((0.0, &[][..]), |(e, c)| (*e, c));
    if chars.iter().sum::<f32>() <= avail {
        return text.to_string();
    }
    let mut keep = 0;
    let mut sum = 0.0;
    for width in chars {
        if sum + width + ellipsis > avail {
            break;
        }
        sum += width;
        keep += 1;
    }
    let mut cut: String = text.chars().take(keep).collect();
    loop {
        let candidate = format!("{cut}\u{2026}");
        if cut.is_empty() || widths(&candidate).iter().sum::<f32>() <= avail {
            return candidate;
        }
        cut.pop();
    }
}

/// A width the panel may actually take, given the window it sits in. The
/// window bound wins over `MIN_WIDTH` only when the window is too narrow
/// to honor both, in which case the panel keeps its minimum.
pub fn clamp_width(want: f32, window_w: f32) -> f32 {
    let max = MAX_WIDTH.min((window_w - MIN_DOC).max(MIN_WIDTH));
    want.clamp(MIN_WIDTH, max)
}

/// Whether `x` falls in the drag zone of the panel's right edge: from
/// right of the list's thumb, which ends one inset short of the
/// divider, to `GRAB` past the edge. Inside the panel the thumb's
/// columns are the thumb's.
pub fn on_edge(width: f32, x: f32) -> bool {
    x >= width - 1.0 - scrollbar::INSET && x <= width + GRAB
}

/// Which shape marks a file in the list.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Icon {
    /// Markdown, the thing Oryx is for.
    Document,
    Code,
    Config,
    Text,
    /// Recognized by its bytes alone.
    Unknown,
}

/// Tokens that read as configuration rather than as source. Which
/// languages belong here is a presentation judgment, not a fact about
/// parsing, so the list sits beside the drawing instead of beside the
/// extension table.
const DATA_TOKENS: &[&str] = &[
    "ini",
    "json",
    "properties",
    "terraform",
    "toml",
    "xml",
    "yaml",
];

fn icon_for(path: &Path) -> Icon {
    match load::detect(path) {
        FileKind::Markdown => Icon::Document,
        FileKind::Code(token) if DATA_TOKENS.contains(&token) => Icon::Config,
        FileKind::Code(_) => Icon::Code,
        FileKind::Text => Icon::Text,
        FileKind::Epub | FileKind::Fb2 | FileKind::Kindle | FileKind::Comic => Icon::Document,
        FileKind::Undisplayable | FileKind::Unknown => Icon::Unknown,
    }
}

/// The shapes the sidebar draws, each an SVG file drawn in a square of
/// `MARK_H` with one stroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Glyph {
    Folder,
    FolderLinked,
    Document,
    Code,
    Config,
    Text,
    Unknown,
    /// The chevron of `..`.
    Up,
    /// The folder of the open document, on the pinned row.
    Here,
    /// The home folder, on the pinned row.
    Home,
}

impl Glyph {
    fn svg(self) -> &'static str {
        match self {
            Glyph::Folder => include_str!("../../assets/icons/side-folder.svg"),
            Glyph::FolderLinked => include_str!("../../assets/icons/side-folder-linked.svg"),
            Glyph::Document => include_str!("../../assets/icons/side-document.svg"),
            Glyph::Code => include_str!("../../assets/icons/side-code.svg"),
            Glyph::Config => include_str!("../../assets/icons/side-config.svg"),
            Glyph::Text => include_str!("../../assets/icons/side-text.svg"),
            Glyph::Unknown => include_str!("../../assets/icons/side-unknown.svg"),
            Glyph::Up => include_str!("../../assets/icons/side-up.svg"),
            Glyph::Here => include_str!("../../assets/icons/side-here.svg"),
            Glyph::Home => include_str!("../../assets/icons/side-home.svg"),
        }
    }

    fn of(icon: Icon) -> Glyph {
        match icon {
            Icon::Document => Glyph::Document,
            Icon::Code => Glyph::Code,
            Icon::Config => Glyph::Config,
            Icon::Text => Glyph::Text,
            Icon::Unknown => Glyph::Unknown,
        }
    }

    fn of_place(place: Place) -> Glyph {
        match place {
            Place::Here => Glyph::Here,
            Place::Home => Glyph::Home,
        }
    }
}

/// The masks of the glyphs drawn so far, by glyph and by side in
/// pixels. A mask is rendered at the first paint at a scale.
#[derive(Default)]
struct Marks {
    masks: HashMap<(Glyph, u32), Option<Mask>>,
}

impl Marks {
    fn mask(&mut self, glyph: Glyph, side: u32) -> Option<&Mask> {
        self.masks
            .entry((glyph, side))
            .or_insert_with(|| icons::render_svg(glyph.svg(), side))
            .as_ref()
    }
}

/// The one row a folder shows when the system refuses to list it.
pub const UNREADABLE: &str = "This folder cannot be read";

/// One visible row of the tree.
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    /// A symbolic link to a folder; activating it moves the tree there.
    pub linked: bool,
    pub depth: usize,
    pub expanded: bool,
    /// Dot entry, rendered dimmed.
    pub hidden: bool,
    /// A notice standing in for a folder's entries, not an entry itself:
    /// drawn dimmed without a mark, opens nothing, takes no hover.
    pub notice: bool,
    /// A drive in the drives list; activating it moves the tree to the
    /// drive's top folder.
    pub drive: bool,
}

impl Entry {
    fn notice(dir: &Path, depth: usize) -> Entry {
        Entry {
            name: UNREADABLE.to_string(),
            path: dir.to_path_buf(),
            is_dir: false,
            linked: false,
            depth,
            expanded: false,
            hidden: false,
            notice: true,
            drive: false,
        }
    }
}

pub struct Sidebar {
    width: f32,
    /// The active tab; the caption row switches it.
    tab: Tab,
    root: PathBuf,
    entries: Vec<Entry>,
    selected: usize,
    /// The file currently displayed in the document area.
    current: Option<PathBuf>,
    /// The folder last opened or closed with a click or Enter, the
    /// accent's folder while no file is open.
    acted_dir: Option<PathBuf>,
    scroll: f32,
    /// The panel's height in the last scene: the window's, less the
    /// status bar's when it shows.
    panel_h: f32,
    /// The row, the thumb or the icon under the mouse, from the last
    /// cursor move.
    hover: Option<Hover>,
    /// When the scrollbar shows and how wide: the mouse over the list
    /// and over the bar's strip, and the list's last scroll.
    bar: scrollbar::Bar,
    /// Whether the open document has a folder to show: the pinned row
    /// has its icon then.
    here: bool,
    /// Whether the keyboard's row of the files tab is owed the view. The
    /// next frame of that tab pays it, once the panel's height is known:
    /// a panel just made has none. The reader's own scroll drops it.
    reveal: bool,
    /// The cursor's offset from the thumb's top while the thumb is held.
    thumb_grab: Option<f32>,
    /// The modified time of every folder the tree shows, the root and
    /// the expanded ones, as last read. A folder's time moves when an
    /// entry inside it is added, removed or renamed, on every platform,
    /// so a moved stamp is the signal to read the tree again.
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
    /// Whether dot entries list; off by default, the file managers'
    /// convention, and remembered in the config.
    show_hidden: bool,
    /// Whether the files tab shows the drives list, the level above a
    /// drive's top folder. The root stays the folder left, so the
    /// dialogs still open on a real folder and nothing is remembered.
    at_drives: bool,
    /// A list standing in for the system's drives, set by the tests;
    /// None reads the system's.
    fixed_drives: Option<Vec<PathBuf>>,
    /// The drive last opened from the drives list, and the real folder
    /// it led to. A network drive's real top has no letter, and a
    /// `subst` drive's is a folder of another drive, so the real path
    /// alone does not say which drive the reader is in.
    entered_drive: Option<(PathBuf, PathBuf)>,
}

/// What a frame of the panel shows: each thing `paint` reads. Two
/// frames with equal scenes paint the same pixels on one canvas at one
/// scale, so the second one has nothing to paint.
#[derive(Debug, PartialEq)]
pub struct Scene {
    width: f32,
    height: f32,
    tab: Tab,
    bg: Rgba,
    fg: Rgba,
    accent: Rgba,
    edge: Rgba,
    /// The thumb's top from the list's top, its height, and whether it
    /// is wide, while the scrollbar shows.
    thumb: Option<(f32, f32, bool)>,
    bar: Rgba,
    /// The row pinned over the files tab's list.
    pinned: Option<Pinned>,
    /// Whether rows go on past the list's top and past its bottom.
    fades: (bool, bool),
    list: List,
}

/// The row of the files tab under the tabs, out of the list's scroll.
#[derive(Debug, PartialEq)]
struct Pinned {
    /// `..` with its ground and its color, when there is a level up.
    up: Option<(Ground, Rgba)>,
    /// The icon of the open document's folder, when a file is open:
    /// whether the mouse is on it.
    here: Option<bool>,
    /// Whether the mouse is on the home icon.
    home: bool,
}

/// The list under the captions.
#[derive(Debug, PartialEq)]
enum List {
    /// The outline of a document with no heading: one dimmed line.
    NoHeadings,
    /// The rows in view, top to bottom.
    Rows(Vec<Line>),
}

/// One row in view.
#[derive(Debug, PartialEq)]
struct Line {
    /// The row's top, from the panel's top.
    top: f32,
    depth: usize,
    ground: Ground,
    /// The color of the name and of the mark.
    color: Rgba,
    mark: Mark,
    /// The name or the heading, whole: `paint` cuts it to the panel.
    text: String,
}

/// What is under a row. The accent look wins when both apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ground {
    Plain,
    /// The hover fill, for a row under the mouse or the keyboard's row.
    Attended,
    /// The accent fill and bar, for the open file or the current
    /// heading.
    Current,
}

impl Ground {
    fn of(current: bool, attended: bool) -> Ground {
        if current {
            Ground::Current
        } else if attended {
            Ground::Attended
        } else {
            Ground::Plain
        }
    }
}

/// What comes before a row's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    /// A notice in place of a folder's entries. The sentence starts
    /// where a mark would, so it reads as a notice about the folder
    /// rather than as one of its rows.
    Notice,
    Folder {
        open: bool,
        linked: bool,
    },
    File(Icon),
    /// A heading of the outline, which has no mark column. One with
    /// children has a triangle, open or folded.
    Heading(Option<bool>),
}

/// The panel's canvas across frames, with the scene it holds. The
/// canvas is the panel's alone, so a frame whose scene is the last
/// one's paints nothing: the canvas is blended as it is.
pub struct Kept {
    canvas: Pixmap,
    /// The bounds of what the canvas holds, as `Painter::dirty` gives
    /// them.
    painted: Option<(f32, f32, f32, f32)>,
    /// The scene the canvas holds, and the scale it was painted at.
    held: Option<(Scene, f32)>,
    marks: Marks,
}

impl Kept {
    /// A clear canvas of the window's size. None for a window with no
    /// pixel.
    pub fn new(width: u32, height: u32) -> Option<Kept> {
        Pixmap::new(width, height).map(|canvas| Kept {
            canvas,
            painted: None,
            held: None,
            marks: Marks::default(),
        })
    }

    /// Whether the canvas is of this size. A window of another size
    /// takes a new `Kept`.
    pub fn fits(&self, width: u32, height: u32) -> bool {
        self.canvas.width() == width && self.canvas.height() == height
    }

    /// Shows `scene` on `frame`: paints it when the canvas holds
    /// another one or was painted at another scale, then blends the
    /// canvas.
    pub fn show(
        &mut self,
        scene: Scene,
        fonts: &mut FontStore,
        scale: f32,
        frame: &mut [u32],
        frame_width: u32,
    ) {
        let same = self
            .held
            .as_ref()
            .is_some_and(|(held, at)| *held == scene && *at == scale);
        let painter = if same {
            Painter::holding(&mut self.canvas, fonts, self.painted, scale)
        } else {
            let mut painter = Painter::new(&mut self.canvas, fonts, self.painted.take(), scale);
            paint(&mut painter, &scene, &mut self.marks);
            self.held = Some((scene, scale));
            painter
        };
        painter.composite(frame, frame_width);
        self.painted = painter.dirty();
    }
}

/// A folder's modified time, None when it cannot be read.
fn stamp(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).and_then(|meta| meta.modified()).ok()
}

/// Whether a directory entry belongs in the tree. Directories always do,
/// and a regular file does when Oryx can display it, which for an
/// extension the table does not name means reading the first bytes.
fn recognized(path: &Path, is_dir: bool) -> bool {
    if is_dir {
        return true;
    }
    match load::detect(path) {
        FileKind::Unknown => load::is_text_file(path),
        FileKind::Undisplayable => false,
        _ => true,
    }
}

/// What a scan lists of the dot entries: none, or all of them, and in
/// either case the file shown in the document, which keeps its row, and
/// the dot folders on the way down to it, without which the row has
/// nowhere to stand.
#[derive(Clone, Copy)]
struct Filter<'a> {
    show_hidden: bool,
    current: Option<&'a Path>,
}

impl Filter<'_> {
    fn keeps(&self, name: &str, path: &Path) -> bool {
        self.show_hidden
            || !name.starts_with('.')
            || self.current.is_some_and(|open| open.starts_with(path))
    }
}

/// The recognized entries of one directory, directories first, both
/// groups alphabetical and case-insensitive. Only directories and
/// regular files are listed: a named pipe would block the sniff, or a
/// click, until a writer comes, and a device or a socket is no document.
/// A symbolic link counts as what it points at, so a linked folder lists
/// among the folders, and a link whose target is gone is left out. A
/// directory that cannot be read yields its notice row instead. Dot
/// entries pass through the filter.
fn scan(dir: &Path, depth: usize, filter: Filter<'_>) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return vec![Entry::notice(dir, depth)];
    };
    let mut entries: Vec<Entry> = read
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if !filter.keeps(&name, &e.path()) {
                return None;
            }
            let kind = e.file_type().ok()?;
            let (is_dir, is_file) = if kind.is_symlink() {
                let target = std::fs::metadata(e.path()).ok()?;
                (target.is_dir(), target.is_file())
            } else {
                (kind.is_dir(), kind.is_file())
            };
            if !is_dir && !is_file {
                return None;
            }
            recognized(&e.path(), is_dir).then(|| Entry {
                hidden: name.starts_with('.'),
                path: e.path(),
                is_dir,
                linked: is_dir && kind.is_symlink(),
                depth,
                expanded: false,
                name,
                notice: false,
                drive: false,
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    entries
}

/// The machine's drives, a top folder per assigned letter. The call
/// reads the letters the system has assigned and touches no drive, so
/// an empty card reader or an offline network share costs nothing here.
#[cfg(windows)]
fn system_drives() -> Vec<PathBuf> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLogicalDrives() -> u32;
    }
    // Bit 0 is A:, bit 25 is Z:; zero on failure lists nothing.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| PathBuf::from(format!("{}:\\", char::from(b'A' + bit))))
        .collect()
}

/// Outside Windows every drive is mounted under the one tree.
#[cfg(not(windows))]
fn system_drives() -> Vec<PathBuf> {
    Vec::new()
}

/// The letter of a drive's top folder, `C:\` or the long form
/// `\\?\C:\` that canonical paths take, uppercase; None for any other
/// path, and for every path outside Windows.
fn drive_letter(path: &Path) -> Option<char> {
    if path.parent().is_some() {
        return None;
    }
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                Some(char::from(letter).to_ascii_uppercase())
            }
            _ => None,
        },
        _ => None,
    }
}

/// Whether a folder is the top of a listed drive, in either form.
fn is_drive(dir: &Path, drive: &Path) -> bool {
    dir == drive || drive_letter(dir).is_some_and(|letter| drive_letter(drive) == Some(letter))
}

/// A drive's row name, its letter and colon: `C:`.
fn drive_name(drive: &Path) -> String {
    drive
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_string()
}

/// Where a root's `..` row leads.
#[derive(Debug, PartialEq)]
enum Up {
    Folder(PathBuf),
    Drives,
}

/// A listed drive's top climbs to the drives list, any other folder to
/// its parent. A top with no parent that is no listed drive, a network
/// share's, climbs to the drives too when there are any; with none, as
/// at `/`, there is no `..` row.
fn up_of(root: &Path, drives: &[PathBuf]) -> Option<Up> {
    if drives.iter().any(|drive| is_drive(root, drive)) {
        return Some(Up::Drives);
    }
    match root.parent() {
        Some(parent) => Some(Up::Folder(parent.to_path_buf())),
        None => (!drives.is_empty()).then_some(Up::Drives),
    }
}

/// The visible rows for a root: a `..` row up front when the root has
/// somewhere to climb, then the root's own entries.
fn tree(root: &Path, filter: Filter<'_>, up: Option<Up>) -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Some(up) = up {
        // The row's path names where it leads; the drives list has no
        // folder, so that row names the root it climbs from.
        let path = match up {
            Up::Folder(parent) => parent,
            Up::Drives => root.to_path_buf(),
        };
        entries.push(Entry {
            name: "..".to_string(),
            path,
            is_dir: true,
            linked: false,
            depth: 0,
            expanded: false,
            hidden: false,
            notice: false,
            drive: false,
        });
    }
    entries.extend(scan(root, 0, filter));
    entries
}

/// The drives list: a row per drive, in letter order.
fn drive_rows(drives: &[PathBuf]) -> Vec<Entry> {
    drives
        .iter()
        .map(|drive| Entry {
            name: drive_name(drive),
            path: drive.clone(),
            is_dir: true,
            linked: false,
            depth: 0,
            expanded: false,
            hidden: false,
            notice: false,
            drive: true,
        })
        .collect()
}

impl Sidebar {
    pub fn new(root: &Path) -> Sidebar {
        let filter = Filter {
            show_hidden: false,
            current: None,
        };
        let mut side = Sidebar {
            width: DEFAULT_WIDTH,
            tab: Tab::Files,
            root: root.to_path_buf(),
            entries: tree(root, filter, up_of(root, &system_drives())),
            selected: 0,
            current: None,
            acted_dir: None,
            scroll: 0.0,
            panel_h: 0.0,
            hover: None,
            bar: scrollbar::Bar::default(),
            here: false,
            reveal: false,
            thumb_grab: None,
            stamps: Vec::new(),
            show_hidden: false,
            at_drives: false,
            fixed_drives: None,
            entered_drive: None,
        };
        side.restamp();
        side
    }

    /// A sidebar on another folder with the look of this one: the width
    /// the reader gave it, the tab and the dot files toggle. The tree,
    /// the selection and the scroll start again on the new folder.
    pub fn moved_to(&self, root: &Path) -> Sidebar {
        let mut side = Sidebar::new(root);
        side.width = self.width;
        side.tab = self.tab;
        side.panel_h = self.panel_h;
        side.here = self.here;
        side.set_show_hidden(self.show_hidden);
        side
    }

    /// The scan's filter as the panel stands: the toggle, and the file
    /// shown in the document, which keeps its row whatever the toggle.
    fn filter(&self) -> Filter<'_> {
        Filter {
            show_hidden: self.show_hidden,
            current: self.current.as_deref(),
        }
    }

    fn drives(&self) -> Vec<PathBuf> {
        match &self.fixed_drives {
            Some(list) => list.clone(),
            None => system_drives(),
        }
    }

    /// The drive whose top `dir` is, when the reader came into it from
    /// the drives list.
    fn drive_entered(&self, dir: &Path) -> Option<&Path> {
        self.entered_drive
            .as_ref()
            .filter(|(_, top)| top == dir)
            .map(|(drive, _)| drive.as_path())
    }

    /// Where the `..` row of `dir` leads: the drives list from the top
    /// of the drive the reader opened there, else as `up_of` says.
    fn up_from(&self, dir: &Path) -> Option<Up> {
        if self.drive_entered(dir).is_some() {
            return Some(Up::Drives);
        }
        up_of(dir, &self.drives())
    }

    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    /// Flips the dot entries in or out of the tree, the tree read again
    /// on the same root: the expanded folders that still exist stay
    /// expanded, the selection follows its path where it is still
    /// listed, the scroll and the current mark stay.
    pub fn set_show_hidden(&mut self, show: bool) {
        if self.show_hidden == show {
            return;
        }
        self.show_hidden = show;
        self.rebuild();
    }

    /// Reads the tree again on the same root with the panel's filter,
    /// keeping what a reader would expect kept: the expanded folders
    /// still there, the selection by path or in range, the scroll.
    fn rebuild(&mut self) {
        let expanded: Vec<PathBuf> = self
            .entries
            .iter()
            .filter(|e| e.expanded)
            .map(|e| e.path.clone())
            .collect();
        let selected = self.entries.get(self.selected).map(|e| e.path.clone());
        let fallback = self.selected;
        self.entries = if self.at_drives {
            drive_rows(&self.drives())
        } else {
            tree(&self.root, self.filter(), self.up_from(&self.root))
        };
        // Parents come before their children in the list, so each
        // folder is found once its parent has been expanded again.
        for dir in expanded {
            if let Some(index) = self
                .entries
                .iter()
                .position(|e| e.is_dir && !e.expanded && e.path == dir)
            {
                self.toggle_dir(index);
            }
        }
        let last = self.entries.len().saturating_sub(1);
        self.selected = selected
            .and_then(|path| self.entries.iter().position(|e| e.path == path))
            .unwrap_or(fallback.min(last));
        self.restamp();
    }

    /// Reads the stamps of the shown folders, after any change to the
    /// set: the root, then every expanded folder. The drives list shows
    /// no folder; its rows are compared with the drives instead.
    fn restamp(&mut self) {
        if self.at_drives {
            self.stamps.clear();
            return;
        }
        let mut folders = vec![self.root.clone()];
        folders.extend(
            self.entries
                .iter()
                .filter(|e| e.expanded)
                .map(|e| e.path.clone()),
        );
        self.stamps = folders
            .into_iter()
            .map(|dir| {
                let seen = stamp(&dir);
                (dir, seen)
            })
            .collect();
    }

    /// Reads the tree again when a shown folder changed on disk since
    /// the last read, and answers whether it did. The expanded folders
    /// that still exist stay expanded, the selection follows its path,
    /// the scroll and the current file's mark stay. One stat per shown
    /// folder when nothing changed. Called from the app's disk check,
    /// so it runs on interaction and on focus, never while idle. The
    /// kernel stamps a folder with its coarse clock, so two changes a
    /// few milliseconds apart can share a stamp; the next change is
    /// caught, and a person's actions are never that close.
    pub fn refresh_if_changed(&mut self) -> bool {
        let moved = if self.at_drives {
            !self
                .entries
                .iter()
                .map(|e| &e.path)
                .eq(self.drives().iter())
        } else {
            self.stamps.iter().any(|(dir, seen)| stamp(dir) != *seen)
        };
        if !moved {
            return false;
        }
        self.rebuild();
        true
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    /// The list's top in the panel, under the tabs and the files tab's
    /// pinned row.
    fn list_top(&self) -> f32 {
        PAD + CAPTION_H + pinned_h(self.tab)
    }

    /// The height of the active tab's list: the panel, less the tabs,
    /// the pinned row and the pads.
    pub fn list_h(&self) -> f32 {
        (self.panel_h - PAD - self.list_top()).max(0.0)
    }

    /// The entries the pinned row holds: `..`, when there is a level up.
    fn pinned_entries(&self) -> usize {
        usize::from(self.entries.first().is_some_and(|e| e.name == ".."))
    }

    /// The row of a list of `rows` rows scrolled by `scroll` at the
    /// panel's height `y`, counted from the list's first row. None off
    /// the list and under its last row.
    fn row_at(&self, y: f32, scroll: f32, rows: usize) -> Option<usize> {
        let top = self.list_top();
        if y < top || y >= top + self.list_h() {
            return None;
        }
        let row = ((y - top + scroll) / ROW_H).floor();
        (row >= 0.0 && (row as usize) < rows).then_some(row as usize)
    }

    /// The entry of the files tab's list at the panel's height `y`.
    fn entry_at(&self, y: f32) -> Option<usize> {
        let first = self.pinned_entries();
        self.row_at(y, self.scroll, self.entries.len() - first)
            .map(|row| first + row)
    }

    /// What the pinned row holds at `x`: an icon, `..`, or nothing.
    fn pinned_at(&self, x: f32) -> Option<Hover> {
        for place in [Place::Here, Place::Home] {
            let x0 = slot_x(self.width, place);
            if x >= x0 && x < x0 + SLOT_W && self.shows_place(place) {
                return Some(Hover::Icon(place));
            }
        }
        (self.pinned_entries() == 1 && x >= 0.0 && x < self.width).then_some(Hover::Row(0))
    }

    /// Whether the pinned row shows the icon of `place`: the open
    /// document's folder only while it has one.
    fn shows_place(&self, place: Place) -> bool {
        place == Place::Home || self.here
    }

    /// The folder whose icon the mouse is on, for its tooltip.
    pub fn pointed_place(&self) -> Option<Place> {
        match self.hover {
            Some(Hover::Icon(place)) => Some(place),
            _ => None,
        }
    }

    /// Says whether the open document has a folder to show, for the
    /// first icon of the pinned row.
    pub fn set_here(&mut self, here: bool) {
        self.here = here;
    }

    /// Rebuilds the tree one level up, keeping the folder just left
    /// selected and the displayed file marked.
    fn go_up(&mut self, parent: &Path) {
        let left = self.root.clone();
        self.root = parent.to_path_buf();
        self.entries = tree(parent, self.filter(), self.up_from(parent));
        self.scroll = 0.0;
        self.selected = self
            .entries
            .iter()
            .position(|e| e.path == left)
            .unwrap_or(0);
        self.scroll_to_selection();
        self.restamp();
    }

    /// Shows the drives list with the drive just left selected, or the
    /// first drive when the root is a top that no drive led to, a
    /// network share opened by its own path.
    fn show_drives(&mut self) {
        let drives = self.drives();
        self.at_drives = true;
        self.entries = drive_rows(&drives);
        self.scroll = 0.0;
        let entered = self.drive_entered(&self.root);
        self.selected = drives
            .iter()
            .position(|drive| Some(drive.as_path()) == entered)
            .or_else(|| drives.iter().position(|drive| is_drive(&self.root, drive)))
            .unwrap_or(0);
        self.scroll_to_selection();
        self.restamp();
    }

    /// Rebuilds the tree at the real folder a path names, a link's
    /// target or a drive's top, in the canonical form every other path
    /// in the app takes, the first entry inside it selected; `..` climbs
    /// the real path from there. A drive is noted with its real top, so
    /// `..` at that top returns to the drives list.
    fn enter_real(&mut self, dir: &Path, drive: bool) {
        let target = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        if drive {
            self.entered_drive = Some((dir.to_path_buf(), target.clone()));
        }
        self.at_drives = false;
        self.root = target.clone();
        self.entries = tree(&target, self.filter(), self.up_from(&target));
        self.scroll = 0.0;
        let first = usize::from(self.entries.first().is_some_and(|e| e.name == ".."));
        self.selected = first.min(self.entries.len().saturating_sub(1));
        self.restamp();
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether the tree shows this folder at its top, and not the
    /// drives list above it.
    pub fn shows(&self, dir: &Path) -> bool {
        !self.at_drives && self.root == dir
    }

    pub fn width(&self) -> f32 {
        self.width
    }

    /// Sets the panel width, clamped to what the window can carry.
    pub fn set_width(&mut self, want: f32, window_w: f32) {
        self.width = clamp_width(want, window_w);
    }

    /// Opens or closes a directory row in place.
    fn toggle_dir(&mut self, index: usize) {
        let (path, depth, expanded) = {
            let e = &self.entries[index];
            (e.path.clone(), e.depth, e.expanded)
        };
        if expanded {
            let end = self.entries[index + 1..]
                .iter()
                .position(|e| e.depth <= depth)
                .map_or(self.entries.len(), |p| index + 1 + p);
            self.entries.drain(index + 1..end);
            if self.selected > index && self.selected < end {
                self.selected = index;
            } else if self.selected >= end {
                self.selected -= end - index - 1;
            }
        } else {
            let children = scan(&path, depth + 1, self.filter());
            if self.selected > index {
                self.selected += children.len();
            }
            self.entries.splice(index + 1..index + 1, children);
        }
        self.entries[index].expanded = !expanded;
        self.restamp();
    }

    /// A row was chosen: a file returns its path to open, a directory
    /// toggles its expansion, a linked directory or a drive becomes the
    /// root, a notice does nothing.
    pub fn activate(&mut self, index: usize) -> Option<PathBuf> {
        let entry = self.entries.get(index)?;
        self.selected = index;
        self.reveal = false;
        if index == 0 && entry.name == ".." {
            match self.up_from(&self.root) {
                Some(Up::Folder(parent)) => self.go_up(&parent),
                Some(Up::Drives) => self.show_drives(),
                None => {}
            }
            None
        } else if entry.notice {
            None
        } else if entry.linked || entry.drive {
            let (dir, drive) = (entry.path.clone(), entry.drive);
            self.enter_real(&dir, drive);
            None
        } else if entry.is_dir {
            self.acted_dir = Some(entry.path.clone());
            self.toggle_dir(index);
            None
        } else {
            Some(entry.path.clone())
        }
    }

    /// The folder the accent names in the tree: the open file's, or,
    /// while no file is open, the folder last opened or closed with a
    /// click or Enter. Its name and mark take the accent color; the
    /// accent fill stays the open file's own.
    pub fn accent_dir(&self) -> Option<&Path> {
        match &self.current {
            Some(file) => file.parent(),
            None => self.acted_dir.as_deref(),
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        self.reveal = false;
        if self.entries.is_empty() {
            return;
        }
        let max = self.entries.len() as i64 - 1;
        self.selected = (self.selected as i64 + delta as i64).clamp(0, max) as usize;
        let before = self.scroll;
        self.scroll_to_selection();
        if self.scroll != before {
            self.note_scroll();
        }
    }

    /// Activates the selected row.
    pub fn enter(&mut self) -> Option<PathBuf> {
        self.activate(self.selected)
    }

    /// The file a row shows, or None for a folder, the parent row and
    /// the notice: what a second window can open.
    fn file_of(&self, index: usize) -> Option<PathBuf> {
        let entry = self.entries.get(index)?;
        let parent = index == 0 && entry.name == "..";
        (!entry.is_dir && !entry.notice && !parent).then(|| entry.path.clone())
    }

    /// The file under a point of the files tab, without touching the
    /// selection or the tree; None off the rows or on the outline tab.
    pub fn file_at(&self, x: f32, y: f32) -> Option<PathBuf> {
        if self.tab != Tab::Files || x < 0.0 || x >= self.width - STRIP_W {
            return None;
        }
        self.entry_at(y).and_then(|index| self.file_of(index))
    }

    /// The file of the selected row, if the selection is on one.
    pub fn selected_file(&self) -> Option<PathBuf> {
        self.file_of(self.selected)
    }

    /// Marks the file shown in the document area and puts the keyboard's
    /// selection on its row. A dot file kept out by the toggle gets its
    /// row back, alone among the hidden entries, so the open file always
    /// has one. A file written since its folder was read (Save As, a new
    /// file) is looked for again when a shown folder changed.
    ///
    /// Another file than the open one, whose row the selection was not
    /// on, owes its row the view: in a panel just made, and for a file
    /// opened from outside the panel. A file opened from the panel has
    /// the selection on its row already, where the reader acted. The same
    /// file again (a reload, the return from the help page) leaves the
    /// list where the reader left it.
    pub fn set_current(&mut self, path: &Path) {
        let changed = self.current.as_deref() != Some(path);
        self.current = Some(path.to_path_buf());
        let listed = self.entries.iter().position(|e| e.path == path);
        let hidden_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.'));
        if listed.is_none() {
            if hidden_name && !self.show_hidden {
                self.rebuild();
            } else {
                self.refresh_if_changed();
            }
        }
        if let Some(index) = self.entries.iter().position(|e| e.path == path) {
            if changed && self.selected != index {
                self.reveal = true;
            }
            self.selected = index;
        }
    }

    /// The icon of the open document's folder, or the folder shown
    /// again: the selection goes back to the open file's row, which is
    /// owed the view. An open file with no row moves nothing.
    pub fn reveal_current(&mut self) {
        let Some(current) = self.current.as_deref() else {
            return;
        };
        if let Some(index) = self.entries.iter().position(|e| e.path == current) {
            self.selected = index;
            self.reveal = true;
        }
    }

    /// `Left` gave the panel the keys: the keyboard's row of the active
    /// tab comes into view, so that the key shows where the keys went.
    /// The files tab pays it at its next frame. The outline's row moves
    /// now, in the height of the panel's last frame.
    pub fn reveal_keys(&mut self, outline: &mut OutlineTree) {
        match self.tab {
            Tab::Files => self.reveal = true,
            Tab::Outline => {
                let rows = outline.rows().len();
                if rows > 0 {
                    let row = outline.selected.min(rows - 1);
                    outline.scroll = reveal_scroll(row, rows, outline.scroll, self.list_h());
                }
            }
        }
    }

    fn max_scroll(&self) -> f32 {
        let rows = self.entries.len() - self.pinned_entries();
        (rows as f32 * ROW_H - self.list_h()).max(0.0)
    }

    /// Keeps the selected row inside the viewport. The pinned row is
    /// always in view.
    fn scroll_to_selection(&mut self) {
        let Some(row) = self.selected.checked_sub(self.pinned_entries()) else {
            return;
        };
        let top = row as f32 * ROW_H;
        let list_h = self.list_h().max(ROW_H);
        if top < self.scroll {
            self.scroll = top;
        } else if top + ROW_H > self.scroll + list_h {
            self.scroll = top + ROW_H - list_h;
        }
    }

    /// The active list's scroll and its number of rows, out of the
    /// pinned row.
    fn list_extent(&self, outline: &OutlineTree) -> (f32, usize) {
        match self.tab {
            Tab::Files => (self.scroll, self.entries.len() - self.pinned_entries()),
            Tab::Outline => (outline.scroll, outline.rows().len()),
        }
    }

    /// The thumb of the active list as `(y, height)` from the list's
    /// top, or None when the list fits its viewport.
    pub fn thumb(&self, outline: &OutlineTree) -> Option<(f32, f32)> {
        let (scroll, rows) = self.list_extent(outline);
        let list_h = self.list_h();
        scrollbar::thumb(
            DocY::from(rows as f32 * ROW_H),
            list_h,
            DocY::from(scroll),
            list_h,
            1.0,
        )
    }

    /// Records what the mouse rests on at panel coordinates: a row of
    /// the active tab, an icon of the pinned row, or the thumb, and
    /// whether it is over the list and over the bar's strip. Reports
    /// whether any of it changed, so the caller redraws only then.
    pub fn hover_at(&mut self, x: f32, y: f32, outline: &OutlineTree) -> bool {
        let top = self.list_top();
        let in_panel = x >= 0.0 && x < self.width;
        let in_list = in_panel && y >= top && y < top + self.list_h();
        let in_pinned = in_panel && y >= PAD + CAPTION_H && y < top;
        let thumb = self.thumb(outline);
        let in_strip = in_list && thumb.is_some() && x >= self.width - STRIP_W;
        let hover = if in_pinned {
            self.pinned_at(x)
        } else if !in_list {
            None
        } else if let Some((ty, th)) = thumb.filter(|_| in_strip) {
            (y >= top + ty && y < top + ty + th).then_some(Hover::Thumb)
        } else {
            let (scroll, rows) = self.list_extent(outline);
            let first = match self.tab {
                Tab::Files => self.pinned_entries(),
                Tab::Outline => 0,
            };
            self.row_at(y, scroll, rows)
                .map(|row| Hover::Row(first + row))
        };
        let changed = hover != self.hover;
        self.hover = hover;
        let moved = self.bar.point(in_list, in_strip);
        changed || moved
    }

    /// Forgets the hover, for a cursor that left the panel or the
    /// window. Reports whether there was one.
    pub fn clear_hover(&mut self) -> bool {
        let had = self.hover.take().is_some();
        let moved = self.bar.point(false, false);
        had || moved
    }

    /// Forgets the row or the icon under the mouse and leaves the bar as
    /// it is, while something else holds the mouse. Reports whether
    /// there was one.
    pub fn drop_hover(&mut self) -> bool {
        self.hover.take().is_some()
    }

    /// Moves the active list so the held thumb follows the cursor at `y`.
    pub fn drag_thumb(&mut self, y: f32, outline: &mut OutlineTree) {
        let (Some(grab), Some((_, th))) = (self.thumb_grab, self.thumb(outline)) else {
            return;
        };
        let (_, rows) = self.list_extent(outline);
        let list_h = self.list_h();
        // A list's scroll is a screen value and stays f32. A long list
        // can pass 2^24 px, which length_f32 refuses.
        let scroll = scrollbar::scroll_for_thumb(
            y - self.list_top() - grab,
            th,
            list_h,
            DocY::from(rows as f32 * ROW_H),
            list_h,
        ) as f32;
        match self.tab {
            Tab::Files => {
                self.scroll = scroll;
                self.reveal = false;
            }
            Tab::Outline => outline.scroll = scroll,
        }
        self.note_scroll();
    }

    /// Notes that the active list scrolled now: the scrollbar shows for
    /// `scrollbar::STAYS` from here.
    pub fn note_scroll(&mut self) {
        self.bar.scrolled(Instant::now());
    }

    /// When the scrollbar shown for a scroll is due to hide, while one
    /// is: the loop wakes then.
    pub fn bar_hides_at(&self) -> Option<Instant> {
        self.bar.hides_at()
    }

    /// Ends the time of a scroll that is over at `now`. Answers whether
    /// the scrollbar then goes: the panel needs a frame.
    pub fn end_bar_time(&mut self, now: Instant) -> bool {
        self.bar.end(self.thumb_grab.is_some(), now)
    }

    /// The mouse button went up: the thumb, if held, is let go.
    pub fn release(&mut self) {
        self.thumb_grab = None;
    }

    /// A click inside the panel: the caption row switches tabs, an icon
    /// of the pinned row shows its folder, a press on the bar takes the
    /// thumb, a file row opens or expands, an outline row folds or
    /// jumps.
    pub fn click(&mut self, x: f32, y: f32, outline: &mut OutlineTree) -> SideClick {
        if let Some(tab) = caption_hit(self.width, x, y) {
            if tab != self.tab {
                self.tab = tab;
                return SideClick::Tab;
            }
            return SideClick::None;
        }
        let top = self.list_top();
        if y >= PAD + CAPTION_H && y < top {
            match self.pinned_at(x) {
                Some(Hover::Icon(place)) => return SideClick::Show(place),
                // `..` climbs, and names no file to open.
                Some(Hover::Row(index)) => {
                    self.activate(index);
                }
                _ => {}
            }
            return SideClick::None;
        }
        if x >= self.width - STRIP_W && y >= top && y < top + self.list_h() {
            if let Some((ty, th)) = self.thumb(outline) {
                // On the thumb the grab keeps the cursor's offset; on the
                // track the thumb jumps to center on the cursor.
                let at = y - top;
                let grab = if at >= ty && at < ty + th {
                    at - ty
                } else {
                    th / 2.0
                };
                self.thumb_grab = Some(grab);
                self.drag_thumb(y, outline);
                return SideClick::Thumb;
            }
        }
        // The pads above and under the list show no row: the list's
        // clip ends there, and a row it hides takes no click.
        match self.tab {
            Tab::Files => match self.entry_at(y).and_then(|index| self.activate(index)) {
                Some(path) => SideClick::Open(path),
                None => SideClick::None,
            },
            Tab::Outline => {
                let rows = outline.rows();
                let Some(index) = self.row_at(y, outline.scroll, rows.len()) else {
                    return SideClick::None;
                };
                let row = rows[index];
                outline.selected = index;
                let chevron_end = row_layout(row.depth as usize, false).text_x;
                if row.has_children && x < chevron_end {
                    outline.toggle_row(index);
                    return SideClick::None;
                }
                SideClick::Jump(outline.entries()[row.entry].block)
            }
        }
    }

    pub fn wheel(&mut self, lines: f32, outline: &mut OutlineTree) {
        let (before, _) = self.list_extent(outline);
        match self.tab {
            Tab::Files => {
                self.scroll = (self.scroll + lines * ROW_H).clamp(0.0, self.max_scroll());
                self.reveal = false;
            }
            Tab::Outline => {
                let max = (outline.rows().len() as f32 * ROW_H - self.list_h()).max(0.0);
                outline.scroll = (outline.scroll + lines * ROW_H).clamp(0.0, max);
            }
        }
        if self.list_extent(outline).0 != before {
            self.note_scroll();
        }
    }

    /// Puts the panel's list in its place for a frame: the panel's
    /// height, the active list's scroll held in its range, the reveal
    /// that is owed, and the outline's selection held in its rows. A
    /// second call changes nothing. The window calls it before it reads
    /// what is under the pointer.
    pub fn settle(&mut self, outline: &mut OutlineTree, height: f32) {
        self.panel_h = height;
        match self.tab {
            Tab::Files => {
                self.scroll = self.scroll.clamp(0.0, self.max_scroll());
                if !std::mem::take(&mut self.reveal) {
                    return;
                }
                // `..` is pinned and needs no scroll.
                let first = self.pinned_entries();
                if let Some(row) = self.selected.checked_sub(first) {
                    let rows = self.entries.len() - first;
                    self.scroll = reveal_scroll(row, rows, self.scroll, self.list_h());
                }
            }
            Tab::Outline => {
                let rows = outline.rows().len();
                let max = (rows as f32 * ROW_H - self.list_h()).max(0.0);
                outline.scroll = outline.scroll.clamp(0.0, max);
                outline.selected = outline.selected.min(rows.saturating_sub(1));
            }
        }
    }

    /// What the panel shows in this frame: the captions, the files
    /// tab's pinned row, then the active tab's list. `current` is the
    /// outline entry carrying the reading-position mark. `owns_keys` is
    /// key ownership: while the panel does not own Up, Down, and Enter,
    /// the keyboard's row shows no pill.
    /// `height` is the panel's: the window's, less the status bar's
    /// when it shows. `now` says whether a scroll still shows the bar.
    pub fn scene(
        &mut self,
        theme: &Theme,
        outline: &mut OutlineTree,
        current: Option<usize>,
        owns_keys: bool,
        height: f32,
        now: Instant,
    ) -> Scene {
        let ui = &theme.ui;
        self.settle(outline, height);
        let list = match self.tab {
            Tab::Files => List::Rows(self.file_lines(ui, owns_keys, height)),
            Tab::Outline => self.outline_lines(ui, outline, current, owns_keys, height),
        };
        let (scroll, rows) = self.list_extent(outline);
        let max = (rows as f32 * ROW_H - self.list_h()).max(0.0);
        let held = self.thumb_grab.is_some();
        let shown = self.bar.shown(held, now);
        let wide = self.bar.wide(held);
        let thumb = self
            .thumb(outline)
            .filter(|_| shown)
            .map(|(top, length)| (top, length, wide));
        let pinned = (self.tab == Tab::Files).then(|| self.pinned(ui, owns_keys));
        Scene {
            width: self.width,
            height,
            tab: self.tab,
            bg: ui.sidebar_bg,
            fg: ui.sidebar_fg,
            accent: ui.sidebar_dir,
            edge: theme.blocks.table_border,
            thumb,
            bar: ui.scrollbar_hover,
            pinned,
            fades: (scroll > 0.0, scroll < max),
            list,
        }
    }

    /// The files tab's pinned row: `..` when there is a level up, then
    /// the two icons.
    fn pinned(&self, ui: &Ui, owns_keys: bool) -> Pinned {
        let up = (self.pinned_entries() == 1).then(|| {
            let attended = self.hover == Some(Hover::Row(0)) || (owns_keys && self.selected == 0);
            (Ground::of(false, attended), ui.sidebar_fg)
        });
        Pinned {
            up,
            here: self
                .shows_place(Place::Here)
                .then_some(self.hover == Some(Hover::Icon(Place::Here))),
            home: self.hover == Some(Hover::Icon(Place::Home)),
        }
    }

    /// The outline tab's list: one row per heading in view, the current
    /// section in the accent look, or the one line of a document with
    /// no heading.
    fn outline_lines(
        &self,
        ui: &Ui,
        outline: &OutlineTree,
        current: Option<usize>,
        owns_keys: bool,
        h: f32,
    ) -> List {
        let rows = outline.rows();
        if rows.is_empty() {
            return List::NoHeadings;
        }
        let top = self.list_top();
        let first = (outline.scroll / ROW_H).floor() as usize;
        let offset = -(outline.scroll - first as f32 * ROW_H);
        let mut lines = Vec::new();
        let mut slot = 0usize;
        loop {
            let index = first + slot;
            let ry = top + offset + slot as f32 * ROW_H;
            if index >= rows.len() || ry > h - PAD {
                break;
            }
            slot += 1;
            let row = rows[index];
            let is_current = current == Some(row.entry);
            let attended =
                self.hover == Some(Hover::Row(index)) || (owns_keys && index == outline.selected);
            lines.push(Line {
                top: ry,
                depth: row.depth as usize,
                ground: Ground::of(is_current, attended),
                color: outline_color(ui, row.depth as usize, row.dead, is_current, attended),
                mark: Mark::Heading(row.has_children.then_some(!row.collapsed)),
                text: outline.entries()[row.entry].text.clone(),
            });
        }
        List::Rows(lines)
    }

    /// The rows of the files tab's list in view, under the pinned row.
    fn file_lines(&self, ui: &Ui, owns_keys: bool, h: f32) -> Vec<Line> {
        let (fg, accent) = (ui.sidebar_fg, ui.sidebar_dir);
        let accent_dir = self.accent_dir();
        let top = self.list_top();
        let first = self.pinned_entries() + (self.scroll / ROW_H).floor() as usize;
        let offset = -(self.scroll - (self.scroll / ROW_H).floor() * ROW_H);
        let mut lines = Vec::new();
        let mut slot = 0usize;
        loop {
            let index = first + slot;
            let ry = top + offset + slot as f32 * ROW_H;
            if index >= self.entries.len() || ry > h - PAD {
                break;
            }
            slot += 1;
            let entry = &self.entries[index];
            let current = !entry.notice && self.current.as_deref() == Some(entry.path.as_path());
            // A notice takes the selection fill, so the keys stay visible,
            // but no hover fill: there is nothing to click.
            let attended = (!entry.notice && self.hover == Some(Hover::Row(index)))
                || (owns_keys && index == self.selected);
            // The accent's folder reads in the accent color, its name
            // and its mark, with no fill: the fill is the open file's.
            let accent_folder = entry.is_dir && accent_dir == Some(entry.path.as_path());
            let mut color = if current || accent_folder { accent } else { fg };
            if entry.hidden || entry.notice {
                color = dim(color);
            }
            let mark = if entry.notice {
                Mark::Notice
            } else if entry.is_dir {
                Mark::Folder {
                    open: entry.expanded,
                    linked: entry.linked,
                }
            } else {
                Mark::File(icon_for(&entry.path))
            };
            lines.push(Line {
                top: ry,
                depth: entry.depth,
                ground: Ground::of(current, attended),
                color,
                mark,
                text: entry.name.clone(),
            });
        }
        lines
    }
}

/// The scroll of a list of `rows` rows in a view `list_h` high that
/// shows `row`. A row wholly in view keeps `scroll`. Another comes to the
/// middle, the list moved by whole rows as the wheel moves it and held
/// by its ends.
fn reveal_scroll(row: usize, rows: usize, scroll: f32, list_h: f32) -> f32 {
    let top = row as f32 * ROW_H;
    if top >= scroll && top + ROW_H <= scroll + list_h {
        return scroll;
    }
    let above = ((list_h / ROW_H - 1.0) / 2.0).floor().max(0.0);
    let max = (rows as f32 * ROW_H - list_h).max(0.0);
    ((row as f32 - above) * ROW_H).clamp(0.0, max)
}

/// The height of the rows pinned between the tabs and the list: the
/// files tab's row of `..` and of the two icons.
fn pinned_h(tab: Tab) -> f32 {
    match tab {
        Tab::Files => ROW_H,
        Tab::Outline => 0.0,
    }
}

/// The left of the room of `place`'s icon at the right end of the
/// pinned row, from the nearest folder to the farthest.
fn slot_x(width: f32, place: Place) -> f32 {
    let end = width - FILL_X;
    match place {
        Place::Here => end - 2.0 * SLOT_W,
        Place::Home => end - SLOT_W,
    }
}

/// Paints `scene` whole, its marks drawn from `marks`. It is given
/// nothing else: what the panel shows is what the scene holds.
fn paint(painter: &mut Painter, scene: &Scene, marks: &mut Marks) {
    let (width, h) = (scene.width, scene.height);
    painter.fill(0.0, 0.0, width, h, 0.0, scene.bg);
    // The rows draw under a clip to the list viewport, between the
    // pinned row or the tabs and the bottom pad, so a cut row ends
    // there.
    let top = PAD + CAPTION_H + pinned_h(scene.tab);
    let list_h = h - PAD - top;
    painter.clip(Some((0.0, top, width, list_h)));
    match &scene.list {
        List::NoHeadings => {
            painter.text(
                PAD,
                top + 5.0,
                "No headings",
                BODY_FAMILY,
                TEXT_SIZE,
                400,
                dim(scene.fg),
            );
        }
        List::Rows(lines) => {
            for line in lines {
                paint_line(painter, scene, line, marks);
            }
        }
    }
    let (above, below) = scene.fades;
    if above {
        painter.fade(0.0, top, width, FADE_H, scene.bg, true);
    }
    if below {
        painter.fade(0.0, top + list_h - FADE_H, width, FADE_H, scene.bg, false);
    }
    painter.clip(None);
    if let Some(pinned) = &scene.pinned {
        paint_pinned(painter, scene, pinned, marks);
    }
    if let Some((thumb_top, length, wide)) = scene.thumb {
        let w = if wide {
            scrollbar::WIDE
        } else {
            scrollbar::THIN
        };
        // The divider takes the panel's last pixel column.
        painter.fill(
            width - 1.0 - scrollbar::INSET - w,
            top + thumb_top,
            w,
            length,
            w / 2.0,
            scene.bar,
        );
    }
    paint_captions(painter, scene);
    painter.line(width - 0.5, 0.0, width - 0.5, h, 1.0, scene.edge);
}

/// The two tabs: two cells of one width, the label centered, the active
/// one in full color with an accent underline across its cell, the
/// other at 60%. Labels truncate.
fn paint_captions(painter: &mut Painter, scene: &Scene) {
    let width = scene.width;
    let mid = width / 2.0;
    let cells = [
        (Tab::Files, FILL_X, mid - CAPTION_GAP),
        (Tab::Outline, mid + CAPTION_GAP, width - FILL_X),
    ];
    for (tab, x0, x1) in cells {
        let active = tab == scene.tab;
        let color = if active {
            scene.fg
        } else {
            secondary(scene.fg)
        };
        let label = match tab {
            Tab::Files => "Files",
            Tab::Outline => "Outline",
        };
        let text = truncated(painter, label, x1 - x0, 400);
        let text_w = painter.measure(&text, BODY_FAMILY, TEXT_SIZE, 400);
        let tx = (x0 + ((x1 - x0 - text_w) / 2.0).max(0.0)).floor();
        painter.text(tx, 7.0, &text, BODY_FAMILY, TEXT_SIZE, 400, color);
        if active {
            painter.fill(x0, CAPTION_H - 2.0, x1 - x0, 2.0, 1.0, scene.accent);
        }
    }
}

/// The files tab's pinned row: `..` at its left when there is a level
/// up, and the icons of the open document's folder and of the home
/// folder at its right end.
fn paint_pinned(painter: &mut Painter, scene: &Scene, pinned: &Pinned, marks: &mut Marks) {
    let ry = PAD + CAPTION_H;
    if let Some((ground, color)) = pinned.up {
        draw_row_ground(painter, scene, ry, ground);
        let layout = row_layout(0, true);
        draw_mark(
            painter,
            marks,
            Glyph::Up,
            layout.mark_x,
            ry,
            mark_color(color, ground),
        );
        painter.text(
            layout.text_x,
            ry + 5.0,
            "..",
            BODY_FAMILY,
            TEXT_SIZE,
            400,
            color,
        );
    }
    let icons = [(Place::Here, pinned.here), (Place::Home, Some(pinned.home))];
    for (place, pointed) in icons {
        let Some(pointed) = pointed else {
            continue;
        };
        let color = if pointed {
            scene.fg
        } else {
            with_alpha(scene.fg, MARK_IDLE)
        };
        let x = slot_x(scene.width, place) + (SLOT_W - MARK_H) / 2.0;
        draw_mark(painter, marks, Glyph::of_place(place), x, ry, color);
    }
}

/// One row: its ground, the guides of the levels above it, its mark and
/// its text, cut to the panel's width.
fn paint_line(painter: &mut Painter, scene: &Scene, line: &Line, marks: &mut Marks) {
    let (width, ry, color) = (scene.width, line.top, line.color);
    draw_row_ground(painter, scene, ry, line.ground);
    for level in 0..line.depth {
        draw_guide(painter, level, ry, scene.fg);
    }
    let layout = row_layout(line.depth, !matches!(line.mark, Mark::Heading(_)));
    let triangle = (layout.triangle_x + TRIANGLE_CX, ry + ROW_H / 2.0);
    let mark = mark_color(color, line.ground);
    let mut text_x = layout.text_x;
    match line.mark {
        Mark::Notice => text_x = layout.mark_x,
        Mark::Folder { open, linked } => {
            draw_triangle(painter, triangle.0, triangle.1, open, soft(color));
            let glyph = if linked {
                Glyph::FolderLinked
            } else {
                Glyph::Folder
            };
            draw_mark(painter, marks, glyph, layout.mark_x, ry, mark);
        }
        Mark::File(icon) => draw_mark(painter, marks, Glyph::of(icon), layout.mark_x, ry, mark),
        Mark::Heading(Some(open)) => {
            draw_triangle(painter, triangle.0, triangle.1, open, soft(color));
        }
        Mark::Heading(None) => {}
    }
    let avail = width - text_x - STRIP_W;
    let text = truncated(painter, &line.text, avail, 400);
    painter.text(text_x, ry + 5.0, &text, BODY_FAMILY, TEXT_SIZE, 400, color);
}

/// The color of a row's mark: its row's color on the hover row and the
/// current row, and a share of it on a plain row.
fn mark_color(color: Rgba, ground: Ground) -> Rgba {
    match ground {
        Ground::Plain => with_alpha(color, MARK_IDLE),
        Ground::Attended | Ground::Current => color,
    }
}

/// Draws `glyph` in the mark's square at `x`, centered in the row at
/// `row_top`.
fn draw_mark(
    painter: &mut Painter,
    marks: &mut Marks,
    glyph: Glyph,
    x: f32,
    row_top: f32,
    color: Rgba,
) {
    let side = (MARK_H * painter.scale()).round() as u32;
    let y = row_top + (ROW_H - MARK_H) / 2.0;
    if let Some(mask) = marks.mask(glyph, side) {
        painter.mask(x, y, mask.width, &mask.alpha, color);
    }
}

/// The row's ground: the accent pill and bar for the open file or the
/// current heading, the hover pill for the row the mouse or the
/// keyboard is on, nothing otherwise. A pill is inset the same on both
/// sides.
fn draw_row_ground(painter: &mut Painter, scene: &Scene, ry: f32, ground: Ground) {
    let fill_w = scene.width - 2.0 * FILL_X;
    match ground {
        Ground::Current => {
            painter.fill(
                FILL_X,
                ry + 1.0,
                fill_w,
                ROW_H - 2.0,
                5.0,
                accent_fill(scene.accent),
            );
            // The bar spans the fill's straight edge, between its rounded corners.
            painter.fill(FILL_X, ry + 6.0, BAR_W, ROW_H - 12.0, 1.5, scene.accent);
        }
        Ground::Attended => {
            painter.fill(
                FILL_X,
                ry + 1.0,
                fill_w,
                ROW_H - 2.0,
                5.0,
                hover_pill(scene.fg),
            );
        }
        Ground::Plain => {}
    }
}

/// One row's segment of the guide for `level`, a one pixel line on a
/// whole column so consecutive rows join into one crisp line.
fn draw_guide(painter: &mut Painter, level: usize, ry: f32, fg: Rgba) {
    painter.fill(guide_x(level).floor(), ry, 1.0, ROW_H, 0.0, guide(fg));
}

/// A small filled triangle centered at `cx`, `cy`: pointing down on an
/// open folder or an expanded heading, right on a closed one.
fn draw_triangle(painter: &mut Painter, cx: f32, cy: f32, open: bool, color: Rgba) {
    if open {
        painter.triangle(
            [(cx - 4.0, cy - 2.0), (cx + 4.0, cy - 2.0), (cx, cy + 3.0)],
            color,
        );
    } else {
        painter.triangle(
            [(cx - 2.5, cy - 4.0), (cx + 3.0, cy), (cx - 2.5, cy + 4.0)],
            color,
        );
    }
}

/// The color of an outline row: the accent when current, dimmed when
/// unresolved, full on the hover row and on the top two levels of the
/// tree, a share of it below them.
fn outline_color(ui: &Ui, depth: usize, dead: bool, current: bool, attended: bool) -> Rgba {
    if current {
        ui.sidebar_dir
    } else if dead {
        dim(ui.sidebar_fg)
    } else if attended || depth < 2 {
        ui.sidebar_fg
    } else {
        with_alpha(ui.sidebar_fg, OUTLINE_DEEP)
    }
}

/// Shortens a name with an ellipsis to fit the available width.
fn truncated(painter: &mut Painter, name: &str, avail: f32, weight: u16) -> String {
    fit(name, avail, |text| {
        painter.advances(text, BODY_FAMILY, TEXT_SIZE, weight)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::markdown;

    impl Sidebar {
        /// The panel painted whole on `painter`: its scene, then the
        /// scene's paint.
        fn draw(
            &mut self,
            painter: &mut Painter,
            theme: &Theme,
            outline: &mut OutlineTree,
            current: Option<usize>,
            owns_keys: bool,
            height: f32,
        ) {
            let scene = self.scene(theme, outline, current, owns_keys, height, Instant::now());
            paint(painter, &scene, &mut Marks::default());
        }
    }

    /// Pixels outside the list viewport: the caption band above and the
    /// padding strip below. Scrolling the list must never repaint them.
    fn chrome_pixels(
        side: &mut Sidebar,
        outline: &mut OutlineTree,
        fonts: &mut FontStore,
        theme: &Theme,
    ) -> Vec<u8> {
        let (w, h) = (260usize, 300usize);
        let mut pixmap = Pixmap::new(w as u32, h as u32).unwrap();
        let mut painter = Painter::new(&mut pixmap, fonts, None, 1.0);
        let height = painter.height();
        side.draw(&mut painter, theme, outline, None, true, height);
        let row = w * 4;
        let top = (PAD + CAPTION_H) as usize;
        let bottom = h - PAD as usize;
        let mut band = pixmap.data()[..top * row].to_vec();
        band.extend_from_slice(&pixmap.data()[bottom * row..]);
        band
    }

    fn temp_tree(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oryx-side-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub/subsub")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        for f in [
            "zeta.md",
            "Alpha.rs",
            "notes.txt",
            "README",
            "Cargo.lock",
            ".gitignore",
            "sub/inner.md",
            "sub/subsub/deep.md",
        ] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        for f in ["photo.png", "sub/junk.bin"] {
            std::fs::write(dir.join(f), b"\x89PNG\r\n\x1a\n\x00\x00\x00\r").unwrap();
        }
        dir
    }

    fn names(side: &Sidebar) -> Vec<String> {
        side.entries.iter().map(|e| e.name.clone()).collect()
    }

    #[test]
    fn the_accent_folder_is_the_open_files_or_the_last_one_clicked() {
        let dir = temp_tree("accent-dir");
        let mut side = Sidebar::new(&dir);
        assert_eq!(side.accent_dir(), None, "nothing open, nothing clicked");
        let sub = names(&side).iter().position(|n| n == "sub").unwrap();
        side.activate(sub);
        assert_eq!(
            side.accent_dir(),
            Some(dir.join("sub").as_path()),
            "with no file open, the folder last clicked"
        );
        side.activate(sub);
        assert_eq!(
            side.accent_dir(),
            Some(dir.join("sub").as_path()),
            "closing it again keeps it the last one clicked"
        );
        side.set_current(&dir.join("zeta.md"));
        assert_eq!(
            side.accent_dir(),
            Some(dir.as_path()),
            "the open file's folder wins over the click"
        );
        side.set_current(&dir.join("sub/inner.md"));
        assert_eq!(side.accent_dir(), Some(dir.join("sub").as_path()));
    }

    #[test]
    fn a_scrolled_outline_paints_only_inside_the_list_viewport() {
        let dir = temp_tree("chrome-outline");
        let mut side = Sidebar::new(&dir);
        side.set_tab(Tab::Outline);
        let source: String = (1..=30).map(|i| format!("# Heading {i}\n\n")).collect();
        let doc = markdown::parse(&*source);
        let mut outline = OutlineTree::build(&doc);
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let rested = chrome_pixels(&mut side, &mut outline, &mut fonts, &theme);
        outline.scroll = ROW_H / 2.0;
        let scrolled = chrome_pixels(&mut side, &mut outline, &mut fonts, &theme);
        assert_eq!(rested, scrolled, "a partial row leaked into the chrome");
    }

    #[test]
    fn a_scrolled_file_tree_paints_only_inside_the_list_viewport() {
        let dir = temp_tree("chrome-files");
        let mut side = Sidebar::new(&dir);
        let doc = markdown::parse("");
        let mut outline = OutlineTree::build(&doc);
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let rested = chrome_pixels(&mut side, &mut outline, &mut fonts, &theme);
        side.scroll = ROW_H / 2.0;
        let scrolled = chrome_pixels(&mut side, &mut outline, &mut fonts, &theme);
        assert_eq!(rested, scrolled, "a partial row leaked into the chrome");
    }

    #[test]
    fn caption_hit_answers_each_tab_and_neither_between() {
        let w = 260.0;
        assert_eq!(caption_hit(w, 20.0, 10.0), Some(Tab::Files));
        assert_eq!(caption_hit(w, 200.0, 10.0), Some(Tab::Outline));
        assert_eq!(caption_hit(w, w / 2.0, 10.0), None, "the dead middle");
        assert_eq!(caption_hit(w, 2.0, 10.0), None, "left pad");
        assert_eq!(caption_hit(w, w - 2.0, 10.0), None, "right pad");
        assert_eq!(caption_hit(w, 20.0, CAPTION_H + 1.0), None, "below the row");
    }

    #[test]
    fn fit_keeps_what_fits_and_cuts_with_an_ellipsis() {
        // Fake widths: ten pixels per character.
        let widths = |t: &str| vec![10.0; t.chars().count()];
        assert_eq!(fit("short", 100.0, widths), "short");
        assert_eq!(fit("exactly ten", 110.0, widths), "exactly ten");
        let cut = fit("far too long a name", 60.0, widths);
        assert_eq!(cut, "far t\u{2026}", "five chars plus the ellipsis");
        assert_eq!(fit("abc", 5.0, widths), "\u{2026}", "nothing fits");
    }

    /// A cut costs a few shapings, not one per character: the widths
    /// of the characters come from one shaping, the cut is summed from
    /// them, and the candidate is checked once. The Outline tab of a
    /// book with long titles drew each row in its length of shapings.
    #[test]
    fn a_cut_costs_a_few_shapings_not_one_per_character() {
        let shapings = std::cell::Cell::new(0);
        let title = "word ".repeat(40);
        let cut = fit(&title, 95.0, |t| {
            shapings.set(shapings.get() + 1);
            vec![10.0; t.chars().count()]
        });
        assert_eq!(cut, "word wor\u{2026}", "eight characters and the ellipsis");
        assert!(
            shapings.get() <= 3,
            "{} shapings for one cut",
            shapings.get()
        );
    }

    #[test]
    fn a_long_right_to_left_title_is_cut_at_its_end() {
        let title = "الباب الثاني في العمران البدوي و الأمم الوحشية و القبائل و ما يعرض في ذلك من الأحوال و فيه فصول و تمهيدات";
        let mut pixmap = Pixmap::new(300, 40).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let cut = truncated(&mut painter, title, 200.0, 400);
        assert!(cut.ends_with('\u{2026}'), "the title is cut: {cut}");
        assert!(
            title.starts_with(cut.trim_end_matches('\u{2026}')),
            "cut at its end in reading order, so the beginning shows: {cut}"
        );
        let width = painter.measure(&cut, BODY_FAMILY, TEXT_SIZE, 400);
        assert!(width <= 200.0, "the cut title fits the row: {width}");
    }

    #[test]
    fn each_file_kind_takes_its_own_icon() {
        for (name, icon) in [
            ("notes.md", Icon::Document),
            ("README.markdown", Icon::Document),
            ("main.rs", Icon::Code),
            ("build.gradle", Icon::Code),
            ("Cargo.toml", Icon::Config),
            ("config.yaml", Icon::Config),
            ("app.ini", Icon::Config),
            ("data.json", Icon::Config),
            ("notes.txt", Icon::Text),
            ("Makefile", Icon::Code),
            (".gitignore", Icon::Unknown),
        ] {
            assert_eq!(icon_for(Path::new(name)), icon, "{name}");
        }
    }

    #[test]
    fn a_config_language_reads_as_configuration_not_as_source() {
        // Both are FileKind::Code; only the token separates them.
        assert_eq!(icon_for(Path::new("a.toml")), Icon::Config);
        assert_eq!(icon_for(Path::new("a.tf")), Icon::Config);
        assert_eq!(icon_for(Path::new("a.rs")), Icon::Code);
    }

    #[test]
    fn width_clamps_between_its_bounds() {
        let roomy = 1600.0;
        assert_eq!(clamp_width(DEFAULT_WIDTH, roomy), DEFAULT_WIDTH);
        assert_eq!(clamp_width(10.0, roomy), MIN_WIDTH, "below the minimum");
        assert_eq!(clamp_width(9999.0, roomy), MAX_WIDTH, "above the maximum");
    }

    #[test]
    fn a_narrow_window_bounds_the_panel_before_the_maximum_does() {
        // 700 wide leaves 460 once the document keeps its 240.
        assert_eq!(clamp_width(9999.0, 700.0), 460.0);
        // Too narrow to honor both: the panel keeps its minimum and the
        // document gives way, rather than the panel collapsing to nothing.
        assert_eq!(clamp_width(9999.0, 300.0), MIN_WIDTH);
        assert_eq!(clamp_width(50.0, 300.0), MIN_WIDTH);
    }

    #[test]
    fn the_grab_zone_answers_for_the_edge_alone() {
        let w = 260.0;
        // The thumb ends one inset short of the divider, the panel's
        // last column: its columns are the list's.
        let thumb_end = w - 1.0 - scrollbar::INSET;
        assert!(on_edge(w, 260.0), "on it");
        assert!(on_edge(w, thumb_end), "just inside, right of the thumb");
        assert!(!on_edge(w, thumb_end - 0.5), "the thumb's last column");
        assert!(on_edge(w, 260.0 + GRAB), "just outside");
        assert!(!on_edge(w, 260.0 - GRAB - 1.0), "the list");
        assert!(!on_edge(w, 260.0 + GRAB + 1.0), "the document");
        assert!(!on_edge(w, 0.0));
    }

    #[test]
    fn set_width_clamps_and_reports() {
        let dir = temp_tree("width");
        let mut side = Sidebar::new(&dir);
        assert_eq!(side.width(), DEFAULT_WIDTH);
        side.set_width(400.0, 1600.0);
        assert_eq!(side.width(), 400.0);
        side.set_width(20.0, 1600.0);
        assert_eq!(side.width(), MIN_WIDTH);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_sidebar_moved_to_another_folder_keeps_its_look() {
        let dir = temp_tree("moved");
        let mut side = Sidebar::new(&dir);
        side.set_width(400.0, 1600.0);
        side.set_tab(Tab::Outline);
        side.set_show_hidden(true);
        let moved = side.moved_to(&dir.join("sub"));
        assert_eq!(moved.root(), dir.join("sub").as_path());
        assert_eq!(moved.width(), 400.0, "the width the reader gave it");
        assert_eq!(moved.tab(), Tab::Outline);
        assert!(moved.show_hidden());
        assert_eq!(names(&moved), ["..", "subsub", "inner.md"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_known_extension_is_listed_without_reading_the_file() {
        for name in ["a.md", "b.rs", "c.txt", "d.hs"] {
            assert!(recognized(Path::new(name), false), "{name}");
        }
    }

    #[test]
    fn an_unknown_extension_is_listed_when_its_bytes_are_text() {
        let dir = temp_tree("recognize");
        for name in ["README", "Cargo.lock", ".gitignore"] {
            assert!(recognized(&dir.join(name), false), "{name}");
        }
        assert!(!recognized(&dir.join("photo.png"), false));
        assert!(!recognized(&dir.join("sub/junk.bin"), false));
        assert!(!recognized(&dir.join("gone.unknown"), false), "unreadable");
        for name in ["sub", ".git"] {
            assert!(recognized(&dir.join(name), true), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A sidebar showing its dot entries, for the tests written before
    /// the toggle, when every entry was listed.
    fn showing_all(root: &Path) -> Sidebar {
        let mut side = Sidebar::new(root);
        side.set_show_hidden(true);
        side
    }

    #[test]
    fn scan_orders_directories_first_both_alphabetical() {
        let dir = temp_tree("order");
        let side = showing_all(&dir);
        assert_eq!(
            names(&side),
            [
                "..",
                ".git",
                "sub",
                ".gitignore",
                "Alpha.rs",
                "Cargo.lock",
                "notes.txt",
                "README",
                "zeta.md"
            ]
        );
        assert!(side.entries[0].is_dir && !side.entries[0].hidden);
        assert!(side.entries[1].is_dir && side.entries[1].hidden);
        assert!(side.entries[2].is_dir && !side.entries[2].hidden);
        assert!(side.entries[3].hidden && !side.entries[3].is_dir);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parent_row_absent_at_the_filesystem_root() {
        let side = Sidebar::new(Path::new("/"));
        assert!(side.entries.first().is_none_or(|e| e.name != ".."));
    }

    #[test]
    fn parent_row_reroots_and_keeps_the_left_folder_selected() {
        let dir = temp_tree("up");
        let mut side = Sidebar::new(&dir.join("sub"));
        assert_eq!(side.entries[0].name, "..");
        assert!(side.activate(0).is_none());
        assert_eq!(side.root(), dir.as_path());
        let sub = side.entries.iter().position(|e| e.name == "sub").unwrap();
        assert_eq!(side.selected, sub);
        assert!(names(&side).contains(&"zeta.md".to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A sidebar on a machine whose drives are the given folders, in
    /// place of the system's list.
    fn with_drives(root: &Path, drives: &[PathBuf]) -> Sidebar {
        let mut side = Sidebar::new(root);
        side.fixed_drives = Some(drives.to_vec());
        side.rebuild();
        side
    }

    /// Two folders standing in for a Windows machine's C: and D:.
    fn two_drives(name: &str) -> (PathBuf, PathBuf) {
        let c = temp_tree(&format!("{name}-c"));
        let d = temp_tree(&format!("{name}-d"));
        (c, d)
    }

    fn paths(side: &Sidebar) -> Vec<PathBuf> {
        side.entries.iter().map(|e| e.path.clone()).collect()
    }

    #[test]
    fn the_parent_row_follows_the_machine() {
        let drives = [PathBuf::from("/drive-c"), PathBuf::from("/drive-d")];
        assert_eq!(up_of(Path::new("/"), &[]), None, "one tree, nothing above");
        assert_eq!(
            up_of(Path::new("/"), &drives),
            Some(Up::Drives),
            "a top that is no listed drive, a network share's"
        );
        assert_eq!(up_of(&drives[1], &drives), Some(Up::Drives));
        assert_eq!(
            up_of(Path::new("/drive-c/notes"), &drives),
            Some(Up::Folder(PathBuf::from("/drive-c")))
        );
    }

    #[test]
    fn a_drive_row_is_named_by_its_letter() {
        assert_eq!(drive_name(Path::new("C:\\")), "C:");
    }

    #[test]
    fn a_drives_top_climbs_to_the_drives_with_the_drive_left_selected() {
        let (c, d) = two_drives("drives-up");
        let mut side = with_drives(&d, &[c.clone(), d.clone()]);
        assert_eq!(side.entries[0].name, "..", "a drive's top keeps its row");
        assert!(side.activate(0).is_none());
        assert_eq!(paths(&side), [c.clone(), d.clone()], "a row per drive");
        assert_eq!(side.selected, 1, "the drive just left");
        assert_eq!(side.root(), d.as_path(), "the root stays a real folder");
        assert!(!side.shows(&d), "the tree no longer shows it");
        std::fs::remove_dir_all(&c).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_drive_row_opens_the_drive_at_its_top() {
        let (c, d) = two_drives("drives-open");
        let mut side = with_drives(&c, &[c.clone(), d.clone()]);
        assert!(side.activate(0).is_none());
        assert!(side.activate(1).is_none(), "a drive opens no file");
        let top = d.canonicalize().unwrap();
        assert_eq!(side.root(), top.as_path());
        assert!(side.shows(&top));
        assert_eq!(side.entries[0].name, "..");
        assert!(names(&side).contains(&"zeta.md".to_string()));
        assert_eq!(side.selected, 1, "the first entry inside");
        assert!(side.activate(0).is_none());
        assert_eq!(paths(&side), [c.clone(), d.clone()], "and back up");
        std::fs::remove_dir_all(&c).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_folder_inside_a_drive_climbs_to_its_parent_as_before() {
        let (c, d) = two_drives("drives-inner");
        let mut side = with_drives(&c.join("sub"), &[c.clone(), d.clone()]);
        assert!(side.activate(0).is_none());
        assert_eq!(side.root(), c.as_path());
        assert!(side.shows(&c));
        assert!(names(&side).contains(&"zeta.md".to_string()));
        std::fs::remove_dir_all(&c).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A link to a folder stands in for a Windows `subst` drive, whose
    /// real path is a folder of another drive: its top still climbs to
    /// the drives list, with that drive selected.
    #[cfg(unix)]
    #[test]
    fn a_drive_that_names_a_folder_of_another_drive_climbs_to_the_drives() {
        let (c, d) = two_drives("drives-subst");
        let s = c.with_file_name(format!("{}-s", c.file_name().unwrap().to_string_lossy()));
        std::os::unix::fs::symlink(c.join("sub"), &s).unwrap();
        let drives = [c.clone(), d.clone(), s.clone()];
        let mut side = with_drives(&c, &drives);
        assert!(side.activate(0).is_none());
        assert!(side.activate(2).is_none(), "the drive opens");
        let real = c.join("sub").canonicalize().unwrap();
        assert_eq!(side.root(), real.as_path(), "on its real folder");
        assert!(side.activate(0).is_none());
        assert_eq!(paths(&side), drives, "its top climbs to the drives");
        assert_eq!(side.selected, 2, "with the drive just left selected");
        // The same folder reached from its own drive climbs the real path.
        let mut side = with_drives(&real, &drives);
        assert!(side.activate(0).is_none());
        assert!(side.shows(real.parent().unwrap()), "as any folder does");
        std::fs::remove_file(&s).unwrap();
        std::fs::remove_dir_all(&c).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A link to `/` stands in for a mapped network drive, whose real
    /// path is a top with no letter.
    #[cfg(unix)]
    #[test]
    fn a_drive_whose_real_top_has_no_letter_is_selected_in_the_drives() {
        let (c, d) = two_drives("drives-mapped");
        let z = c.with_file_name(format!("{}-z", c.file_name().unwrap().to_string_lossy()));
        std::os::unix::fs::symlink("/", &z).unwrap();
        let drives = [c.clone(), d.clone(), z.clone()];
        let mut side = with_drives(&c, &drives);
        assert!(side.activate(0).is_none());
        assert!(side.activate(2).is_none());
        assert_eq!(side.root(), Path::new("/"));
        assert!(side.activate(0).is_none());
        assert_eq!(paths(&side), drives);
        assert_eq!(side.selected, 2, "the drive just left, not the first");
        std::fs::remove_file(&z).unwrap();
        std::fs::remove_dir_all(&c).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The disk check reads the drives again while their list shows,
    /// so a stick plugged in or pulled out is seen.
    #[test]
    fn the_drives_list_follows_a_drive_plugged_in_or_out() {
        let (c, d) = two_drives("drives-plug");
        let mut side = with_drives(&c, std::slice::from_ref(&c));
        assert!(side.activate(0).is_none());
        assert!(!side.refresh_if_changed(), "nothing changed yet");
        side.fixed_drives = Some(vec![c.clone(), d.clone()]);
        assert!(side.refresh_if_changed(), "a drive plugged in");
        assert_eq!(paths(&side), [c.clone(), d.clone()]);
        assert!(!side.refresh_if_changed(), "seen once");
        side.fixed_drives = Some(vec![c.clone()]);
        assert!(side.refresh_if_changed(), "a drive pulled out");
        assert_eq!(paths(&side), std::slice::from_ref(&c));
        std::fs::remove_dir_all(&c).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The drive left is the root, and a change inside it is no reason
    /// to leave the drives list.
    #[test]
    fn the_drives_list_stays_through_a_change_on_the_drive_left() {
        let (c, d) = two_drives("drives-stay");
        let mut side = with_drives(&c, &[c.clone(), d.clone()]);
        assert!(side.activate(0).is_none());
        settle();
        std::fs::write(c.join("brand-new.md"), "x").unwrap();
        assert!(!side.refresh_if_changed());
        side.set_show_hidden(true);
        assert_eq!(paths(&side), [c.clone(), d.clone()], "the toggle too");
        assert_eq!(side.selected, 0);
        std::fs::remove_dir_all(&c).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A link to a folder lists among the folders, and activating it
    /// moves the tree to the real folder, the way opening that folder
    /// directly would; `..` then climbs the real path.
    #[cfg(unix)]
    #[test]
    fn a_symlink_to_a_directory_lists_as_a_folder_and_is_entered() {
        let dir = temp_tree("symlink");
        std::os::unix::fs::symlink(dir.join("sub"), dir.join("linked")).unwrap();
        std::os::unix::fs::symlink(dir.join("zeta.md"), dir.join("linked.md")).unwrap();
        let mut side = showing_all(&dir);
        let linked = side
            .entries
            .iter()
            .position(|e| e.name == "linked")
            .unwrap();
        assert!(side.entries[linked].is_dir && side.entries[linked].linked);
        assert!(
            side.entries
                .iter()
                .any(|e| e.name == "linked.md" && !e.is_dir),
            "a linked file is a file"
        );
        assert_eq!(
            names(&side)[..4],
            ["..", ".git", "linked", "sub"],
            "it sorts with the directories"
        );
        assert!(side.activate(linked).is_none());
        let real = std::fs::canonicalize(dir.join("sub")).unwrap();
        assert_eq!(side.root(), real, "the tree moved to the real folder");
        assert_eq!(names(&side), ["..", "subsub", "inner.md"]);
        assert_eq!(side.selected, 1, "the first entry inside is selected");
        assert!(side.activate(0).is_none());
        assert_eq!(
            side.root(),
            real.parent().unwrap(),
            "the parent row climbs the real path"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A named pipe is never listed, whatever its name: the scan would
    /// open an extensionless one to sniff it and block the window's
    /// thread until a writer comes (claim 4 of the hunt of Task 328),
    /// and a click on one with a known extension would block the same
    /// way. A failed test releases the blocked scan by opening the pipe
    /// for writing.
    #[cfg(unix)]
    #[test]
    fn a_named_pipe_is_not_listed_whatever_its_name() {
        let dir = temp_tree("pipe");
        for name in ["pipe", "pipe.md"] {
            let made = std::process::Command::new("mkfifo")
                .arg(dir.join(name))
                .status()
                .unwrap();
            assert!(made.success(), "mkfifo {name}");
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let root = dir.clone();
        std::thread::spawn(move || tx.send(names(&Sidebar::new(&root))));
        let listed = rx.recv_timeout(std::time::Duration::from_secs(2));
        if listed.is_err() {
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .open(dir.join("pipe"));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        let listed = listed.expect("the scan blocked on the pipe");
        assert!(!listed.iter().any(|n| n.starts_with("pipe")), "{listed:?}");
    }

    /// A link whose target is gone is not listed: Oryx cannot display
    /// it, and a click on it could only fail.
    #[cfg(unix)]
    #[test]
    fn a_broken_link_is_not_listed() {
        let dir = temp_tree("broken-link");
        std::os::unix::fs::symlink(dir.join("gone.md"), dir.join("ghost.md")).unwrap();
        let listed = names(&Sidebar::new(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!listed.iter().any(|n| n == "ghost.md"), "{listed:?}");
    }

    #[test]
    fn expand_inserts_children_in_place_and_collapse_removes_them() {
        let dir = temp_tree("expand");
        let mut side = showing_all(&dir);
        let sub = side.entries.iter().position(|e| e.name == "sub").unwrap();
        assert!(side.activate(sub).is_none());
        assert_eq!(
            names(&side),
            [
                "..",
                ".git",
                "sub",
                "subsub",
                "inner.md",
                ".gitignore",
                "Alpha.rs",
                "Cargo.lock",
                "notes.txt",
                "README",
                "zeta.md"
            ]
        );
        assert_eq!(side.entries[sub + 1].depth, 1);
        let subsub = sub + 1;
        assert!(side.activate(subsub).is_none());
        assert_eq!(side.entries[subsub + 1].name, "deep.md");
        assert_eq!(side.entries[subsub + 1].depth, 2);
        // Collapsing the top directory removes every deeper row at once.
        assert!(side.activate(sub).is_none());
        assert_eq!(
            names(&side),
            [
                "..",
                ".git",
                "sub",
                ".gitignore",
                "Alpha.rs",
                "Cargo.lock",
                "notes.txt",
                "README",
                "zeta.md"
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn activating_a_file_returns_its_path() {
        let dir = temp_tree("open");
        let mut side = Sidebar::new(&dir);
        let md = side
            .entries
            .iter()
            .position(|e| e.name == "zeta.md")
            .unwrap();
        assert_eq!(side.activate(md), Some(dir.join("zeta.md")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn selection_moves_within_bounds_and_enter_activates() {
        let dir = temp_tree("select");
        let mut side = Sidebar::new(&dir);
        side.move_selection(-3);
        assert_eq!(side.selected, 0);
        for _ in 0..20 {
            side.move_selection(1);
        }
        assert_eq!(side.selected, side.entries.len() - 1);
        assert_eq!(side.enter(), Some(dir.join("zeta.md")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Draws the panel into a fresh canvas of `w` by `h`, the panel
    /// owning the keys, and returns the pixels.
    fn painted(
        side: &mut Sidebar,
        outline: &mut OutlineTree,
        fonts: &mut FontStore,
        theme: &Theme,
        w: u32,
        h: u32,
    ) -> Pixmap {
        let mut pixmap = Pixmap::new(w, h).unwrap();
        let mut painter = Painter::new(&mut pixmap, fonts, None, 1.0);
        let height = painter.height();
        side.draw(&mut painter, theme, outline, None, true, height);
        pixmap
    }

    fn rgba(pixmap: &Pixmap, x: f32, y: f32) -> (u8, u8, u8, u8) {
        let p = pixmap.pixel(x as u32, y as u32).unwrap();
        (p.red(), p.green(), p.blue(), p.alpha())
    }

    fn opaque(c: Rgba) -> (u8, u8, u8, u8) {
        (c.r, c.g, c.b, 255)
    }

    #[test]
    fn row_layout_indents_by_the_triangle_column() {
        let top = row_layout(0, true);
        assert_eq!(
            (top.triangle_x, top.mark_x, top.text_x),
            (PAD, PAD + INDENT, PAD + INDENT + ICON_W)
        );
        let child = row_layout(1, true);
        assert_eq!(
            child.triangle_x, top.mark_x,
            "a child's triangle sits under its parent's mark"
        );
        assert_eq!(child.text_x - top.text_x, INDENT);
        let heading = row_layout(0, false);
        assert_eq!(
            heading.text_x,
            PAD + INDENT,
            "the outline has no mark column"
        );
        assert_eq!(
            guide_x(0),
            PAD + INDENT / 2.0,
            "a guide hangs from the triangle's center"
        );
        assert_eq!(guide_x(1), PAD + INDENT + INDENT / 2.0);
    }

    #[test]
    fn outline_rows_color_by_depth_state_currency_and_hover() {
        let ui = &Theme::default_dark().ui;
        assert_eq!(outline_color(ui, 0, false, false, false), ui.sidebar_fg);
        assert_eq!(outline_color(ui, 1, false, false, false), ui.sidebar_fg);
        assert_eq!(
            outline_color(ui, 2, false, false, false),
            with_alpha(ui.sidebar_fg, OUTLINE_DEEP)
        );
        assert_eq!(outline_color(ui, 2, true, false, false), dim(ui.sidebar_fg));
        assert_eq!(outline_color(ui, 2, false, true, false), ui.sidebar_dir);
        assert_eq!(
            outline_color(ui, 2, false, false, true),
            ui.sidebar_fg,
            "the hover row ignores the depth"
        );
    }

    #[test]
    fn the_open_file_wears_the_accent_bar_and_a_nested_row_its_guide() {
        let dir = temp_tree("look");
        let mut side = Sidebar::new(&dir);
        let sub = side.entries.iter().position(|e| e.name == "sub").unwrap();
        assert!(side.activate(sub).is_none());
        let at =
            |side: &Sidebar, name: &str| side.entries.iter().position(|e| e.name == name).unwrap();
        let (subsub, inner, zeta) = (
            at(&side, "subsub"),
            at(&side, "inner.md"),
            at(&side, "zeta.md"),
        );
        side.set_current(&dir.join("sub/inner.md"));
        let theme = Theme::default_dark();
        let doc = markdown::parse("");
        let mut outline = OutlineTree::build(&doc);
        let mut fonts = FontStore::new();
        let pixmap = painted(&mut side, &mut outline, &mut fonts, &theme, 260, 400);
        std::fs::remove_dir_all(&dir).unwrap();
        let row_y = |index: usize| PAD + CAPTION_H + index as f32 * ROW_H;
        assert_eq!(
            rgba(&pixmap, FILL_X + 1.0, row_y(inner) + ROW_H / 2.0),
            opaque(theme.ui.sidebar_dir),
            "the accent bar at the open file's left edge"
        );
        let bg = opaque(theme.ui.sidebar_bg);
        assert_ne!(
            rgba(&pixmap, guide_x(0), row_y(subsub) + 3.0),
            bg,
            "a nested row draws the guide of the level above it"
        );
        assert_eq!(
            rgba(&pixmap, guide_x(0), row_y(zeta) + 3.0),
            bg,
            "a top-level file has no guide and no triangle"
        );
    }

    #[test]
    fn hover_follows_the_row_under_the_mouse_and_reports_changes() {
        let dir = temp_tree("hover");
        let mut side = Sidebar::new(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        let doc = markdown::parse("");
        let outline = OutlineTree::build(&doc);
        side.panel_h = 300.0 + PAD + side.list_top();
        let top = PAD + CAPTION_H;
        assert!(side.hover_at(50.0, top + 5.0, &outline), "the first row");
        assert_eq!(side.hover, Some(Hover::Row(0)));
        assert!(
            !side.hover_at(60.0, top + 20.0, &outline),
            "the same row again changes nothing"
        );
        assert!(side.hover_at(50.0, top + ROW_H + 5.0, &outline));
        assert_eq!(side.hover, Some(Hover::Row(1)));
        assert!(
            side.hover_at(50.0, 5.0, &outline),
            "the caption row is no row"
        );
        assert_eq!(side.hover, None);
        assert!(!side.clear_hover(), "nothing to clear");
        side.hover_at(50.0, top + 5.0, &outline);
        assert!(side.clear_hover(), "leaving clears it");
        assert_eq!(side.hover, None);
        assert!(
            !side.hover_at(50.0, top + 20.0 * ROW_H, &outline),
            "past the last row there is nothing to hover"
        );
        assert_eq!(side.hover, None);
    }

    #[test]
    fn the_bar_scrolls_a_long_list_and_never_opens_a_row() {
        let dir = temp_tree("bar");
        for n in 0..40 {
            std::fs::write(dir.join(format!("f{n:02}.md")), "x").unwrap();
        }
        let mut side = Sidebar::new(&dir);
        let doc = markdown::parse("");
        let mut outline = OutlineTree::build(&doc);
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let pixmap = painted(&mut side, &mut outline, &mut fonts, &theme, 260, 300);
        std::fs::remove_dir_all(&dir).unwrap();
        let top = side.list_top();
        let list_h = side.list_h();
        let (ty, th) = side.thumb(&outline).expect("a long list has a thumb");
        assert_eq!(ty, 0.0, "at rest the thumb sits at the top");
        let thin_x = side.width() - 1.0 - scrollbar::INSET - scrollbar::THIN / 2.0;
        let wide_x = side.width() - 1.0 - scrollbar::INSET - scrollbar::WIDE + 0.5;
        let bar = opaque(theme.ui.scrollbar_hover);
        let bg = opaque(theme.ui.sidebar_bg);
        assert_eq!(
            rgba(&pixmap, thin_x, top + th / 2.0),
            bg,
            "with the mouse away and no scroll, no bar"
        );
        // A row away from the thumb's middle, whose pill does not reach it.
        assert!(side.hover_at(50.0, top + 5.0 * ROW_H + 5.0, &outline));
        let pixmap = painted(&mut side, &mut outline, &mut fonts, &theme, 260, 300);
        assert_eq!(
            rgba(&pixmap, thin_x, top + th / 2.0),
            bar,
            "the mouse over the list shows it"
        );
        assert_eq!(rgba(&pixmap, wide_x, top + th / 2.0), bg, "thin");
        assert!(side.hover_at(side.width() - 8.0, top + list_h - 2.0, &outline));
        let pixmap = painted(&mut side, &mut outline, &mut fonts, &theme, 260, 300);
        assert_eq!(
            rgba(&pixmap, wide_x, top + th / 2.0),
            bar,
            "wide with the mouse in its strip"
        );
        let click = side.click(side.width() - 8.0, top + list_h - 2.0, &mut outline);
        assert_eq!(
            click,
            SideClick::Thumb,
            "a press on the track takes the thumb"
        );
        assert!(side.scroll > 0.0, "the list jumped to the press");
        let jumped = side.scroll;
        side.drag_thumb(top + 10.0, &mut outline);
        assert!(side.scroll < jumped, "dragging the thumb up scrolls back");
        side.release();
        assert!(side.thumb_grab.is_none());
        side.scroll = 0.0;
        assert!(side.hover_at(side.width() - 8.0, top + 3.0, &outline));
        assert_eq!(side.hover, Some(Hover::Thumb), "the mouse over the thumb");
    }

    #[test]
    fn a_short_list_shows_no_thumb_and_the_strip_is_a_plain_row() {
        let dir = temp_tree("short");
        let mut side = Sidebar::new(&dir);
        let doc = markdown::parse("");
        let mut outline = OutlineTree::build(&doc);
        side.panel_h = 600.0 + PAD + side.list_top();
        assert!(side.thumb(&outline).is_none());
        let top = PAD + CAPTION_H;
        let zeta = side
            .entries
            .iter()
            .position(|e| e.name == "zeta.md")
            .unwrap();
        let click = side.click(
            side.width() - 8.0,
            top + zeta as f32 * ROW_H + 5.0,
            &mut outline,
        );
        assert_eq!(click, SideClick::Open(dir.join("zeta.md")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A folder the system refuses to list shows one notice row under
    /// `..`, so the reader can climb out; the notice opens nothing.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_folder_shows_a_notice_under_the_parent_row() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_tree("unreadable");
        let locked = dir.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("secret.md"), "x").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_dir(&locked).is_ok() {
            // Running as root: nothing is unreadable, nothing to prove.
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }
        let mut side = Sidebar::new(&locked);
        assert_eq!(names(&side), ["..", UNREADABLE]);
        assert!(side.entries[1].notice);
        assert!(side.activate(1).is_none(), "the notice opens nothing");
        assert_eq!(side.root(), locked.as_path(), "and moves nowhere");
        assert!(side.activate(0).is_none());
        assert_eq!(
            side.root(),
            dir.as_path(),
            "the parent row still climbs out"
        );
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_subfolder_expands_to_its_notice_and_collapses_clean() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_tree("unreadable-sub");
        let locked = dir.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_dir(&locked).is_ok() {
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }
        let mut side = Sidebar::new(&dir);
        let row = side
            .entries
            .iter()
            .position(|e| e.name == "locked")
            .unwrap();
        assert!(side.activate(row).is_none());
        assert_eq!(side.entries[row + 1].name, UNREADABLE);
        assert_eq!(
            side.entries[row + 1].depth,
            1,
            "the notice sits inside the folder"
        );
        assert!(side.entries[row + 2].depth == 0, "and nothing else joined");
        assert!(side.activate(row).is_none());
        assert_ne!(
            side.entries[row + 1].name,
            UNREADABLE,
            "collapsing removes it"
        );
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The kernel stamps a folder with its coarse clock, a few
    /// milliseconds wide: two changes inside one tick share a stamp,
    /// so a test lets a tick pass between a read and the next change.
    fn settle() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    /// The tree follows the disk on the disk check: a file added to a
    /// shown folder appears, one removed goes, and an unchanged folder
    /// costs nothing but a stat.
    #[test]
    fn a_refresh_shows_a_file_added_and_drops_one_removed() {
        let dir = temp_tree("refresh-add");
        let mut side = Sidebar::new(&dir);
        assert!(!side.refresh_if_changed(), "nothing changed yet");
        settle();
        std::fs::write(dir.join("brand-new.md"), "x").unwrap();
        assert!(side.refresh_if_changed(), "the root's stamp moved");
        assert!(names(&side).contains(&"brand-new.md".to_string()));
        assert!(!side.refresh_if_changed(), "seen once");
        settle();
        std::fs::remove_file(dir.join("brand-new.md")).unwrap();
        assert!(side.refresh_if_changed());
        assert!(!names(&side).contains(&"brand-new.md".to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_refresh_keeps_the_selection_by_path_and_the_expanded_folders() {
        let dir = temp_tree("refresh-keep");
        let mut side = Sidebar::new(&dir);
        let sub = side.entries.iter().position(|e| e.name == "sub").unwrap();
        assert!(side.activate(sub).is_none());
        assert!(side.entries[sub].expanded);
        side.selected = side
            .entries
            .iter()
            .position(|e| e.name == "zeta.md")
            .unwrap();
        settle();
        std::fs::remove_file(dir.join("Alpha.rs")).unwrap();
        assert!(side.refresh_if_changed());
        assert_eq!(
            side.entries[side.selected].name, "zeta.md",
            "the selection follows its file"
        );
        let sub = side.entries.iter().position(|e| e.name == "sub").unwrap();
        assert!(side.entries[sub].expanded, "still expanded");
        assert_eq!(side.entries[sub + 1].name, "subsub", "with its children");
        settle();
        std::fs::write(dir.join("sub/late.md"), "x").unwrap();
        assert!(
            side.refresh_if_changed(),
            "an expanded folder's stamp counts too"
        );
        assert!(names(&side).contains(&"late.md".to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_refresh_drops_an_expanded_folder_that_vanished() {
        let dir = temp_tree("refresh-gone");
        let mut side = Sidebar::new(&dir);
        let sub = side.entries.iter().position(|e| e.name == "sub").unwrap();
        assert!(side.activate(sub).is_none());
        side.selected = side
            .entries
            .iter()
            .position(|e| e.name == "inner.md")
            .unwrap();
        settle();
        std::fs::remove_dir_all(dir.join("sub")).unwrap();
        assert!(side.refresh_if_changed());
        assert!(!names(&side).contains(&"sub".to_string()));
        assert!(!names(&side).contains(&"inner.md".to_string()));
        assert!(
            side.selected < side.entries.len(),
            "the selection stays in range"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A middle click asks for the file under the pointer without
    /// opening it in place: a file row answers its path, a folder row,
    /// the parent row and the space below the list answer nothing.
    #[test]
    fn the_file_under_a_point_answers_only_for_a_file_row() {
        let dir = temp_tree("file-at");
        let mut side = Sidebar::new(&dir);
        side.panel_h = 600.0 + PAD + side.list_top();
        let row_y = |index: usize| PAD + CAPTION_H + index as f32 * ROW_H + 5.0;
        let zeta = side
            .entries
            .iter()
            .position(|e| e.name == "zeta.md")
            .unwrap();
        assert_eq!(side.file_at(40.0, row_y(zeta)), Some(dir.join("zeta.md")));
        let sub = side.entries.iter().position(|e| e.name == "sub").unwrap();
        assert_eq!(side.file_at(40.0, row_y(sub)), None, "a folder");
        assert_eq!(side.file_at(40.0, row_y(0)), None, "the parent row");
        assert_eq!(
            side.file_at(40.0, row_y(side.entries.len() + 2)),
            None,
            "below the list"
        );
        assert_eq!(side.file_at(40.0, 10.0), None, "the caption row");
        side.selected = zeta;
        assert_eq!(side.selected_file(), Some(dir.join("zeta.md")));
        side.selected = sub;
        assert_eq!(side.selected_file(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Dot entries stay out of the tree until the toggle is on, the
    /// parent row untouched; on, they list flagged hidden, dimmed.
    #[test]
    fn hidden_entries_stay_out_until_the_toggle() {
        let dir = temp_tree("hidden-off");
        let mut side = Sidebar::new(&dir);
        assert!(!side.show_hidden(), "off by default");
        assert_eq!(
            names(&side),
            [
                "..",
                "sub",
                "Alpha.rs",
                "Cargo.lock",
                "notes.txt",
                "README",
                "zeta.md"
            ]
        );
        side.set_show_hidden(true);
        assert!(names(&side).contains(&".git".to_string()));
        assert!(names(&side).contains(&".gitignore".to_string()));
        assert!(side.entries.iter().filter(|e| e.hidden).count() == 2);
        side.set_show_hidden(false);
        assert!(!names(&side).contains(&".git".to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The file shown in the document keeps its row whatever the
    /// toggle, alone among the dot entries, and the selection sits on it.
    #[test]
    fn the_open_file_stays_listed_while_hidden_entries_are_off() {
        let dir = temp_tree("hidden-current");
        let mut side = Sidebar::new(&dir);
        side.set_current(&dir.join(".gitignore"));
        let row = side
            .entries
            .iter()
            .position(|e| e.name == ".gitignore")
            .expect("the open file is listed");
        assert!(side.entries[row].hidden, "still drawn dimmed");
        assert_eq!(side.selected, row);
        assert!(
            !names(&side).contains(&".git".to_string()),
            "the others stay out"
        );
        side.set_show_hidden(true);
        side.set_show_hidden(false);
        assert!(
            names(&side).contains(&".gitignore".to_string()),
            "through a toggle too"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_toggle_keeps_the_selection_on_its_path_and_the_expanded_folders() {
        let dir = temp_tree("hidden-toggle");
        std::fs::write(dir.join("sub/.secret.md"), "x").unwrap();
        let mut side = Sidebar::new(&dir);
        let sub = side.entries.iter().position(|e| e.name == "sub").unwrap();
        assert!(side.activate(sub).is_none());
        assert!(
            !names(&side).contains(&".secret.md".to_string()),
            "filtered inside too"
        );
        side.selected = side
            .entries
            .iter()
            .position(|e| e.name == "zeta.md")
            .unwrap();
        side.set_show_hidden(true);
        assert_eq!(side.entries[side.selected].name, "zeta.md");
        let sub = side.entries.iter().position(|e| e.name == "sub").unwrap();
        assert!(side.entries[sub].expanded, "still expanded");
        assert!(names(&side).contains(&".secret.md".to_string()));
        side.set_show_hidden(false);
        assert_eq!(side.entries[side.selected].name, "zeta.md");
        assert!(!names(&side).contains(&".secret.md".to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_open_file_inside_a_dot_folder_keeps_its_row_through_a_toggle() {
        let dir = temp_tree("hidden-inside");
        std::fs::write(dir.join(".git/notes.md"), "x").unwrap();
        let mut side = Sidebar::new(&dir);
        side.set_show_hidden(true);
        let git = side.entries.iter().position(|e| e.name == ".git").unwrap();
        assert!(side.activate(git).is_none());
        side.set_current(&dir.join(".git/notes.md"));
        side.set_show_hidden(false);
        let row = side
            .entries
            .iter()
            .position(|e| e.path == dir.join(".git/notes.md"))
            .expect("the open file keeps its row, and its folder with it");
        assert_eq!(side.selected, row, "the selection stays on the open file");
        assert!(
            !names(&side).contains(&".gitignore".to_string()),
            "the other dot entries stay out"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A click in the pad above or under the list acts on no row: the
    /// rows the list's clip hides there take no click, as they take no
    /// hover. A click on a row in view still does.
    #[test]
    fn a_click_in_the_pad_above_or_under_the_list_acts_on_no_row() {
        let dir = session_tree("pad-click");
        let theme = Theme::default_dark();
        let source: String = (1..=12).map(|i| format!("# Heading {i}\n\n")).collect();
        let mut outline = OutlineTree::build(&markdown::parse(&*source));
        let mut side = Sidebar::new(&dir);
        // A panel 200 high: the list's rows are between 44 and 190.
        side.scene(&theme, &mut outline, None, false, 200.0, Instant::now());
        side.scroll = 45.0;
        let (names_before, selected) = (names(&side), side.selected);
        assert_eq!(
            side.click(60.0, 195.0, &mut outline),
            SideClick::None,
            "the pad under the list"
        );
        assert_eq!(
            side.click(60.0, 40.0, &mut outline),
            SideClick::None,
            "the pad above the list"
        );
        assert_eq!(names(&side), names_before, "no folder was opened");
        assert_eq!(side.selected, selected, "no row was selected");
        assert!(
            matches!(side.click(60.0, 185.0, &mut outline), SideClick::Open(_)),
            "the last row in view opens its file"
        );

        side.set_tab(Tab::Outline);
        side.scene(&theme, &mut outline, None, false, 200.0, Instant::now());
        outline.scroll = 45.0;
        outline.selected = 0;
        assert_eq!(side.click(60.0, 195.0, &mut outline), SideClick::None);
        assert_eq!(side.click(60.0, 40.0, &mut outline), SideClick::None);
        assert_eq!(outline.selected, 0, "no heading was selected");
        assert!(matches!(
            side.click(60.0, 185.0, &mut outline),
            SideClick::Jump(_)
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A scene shown again is not painted again: a mark made on the
    /// canvas between the two frames is still there. Another scene is
    /// painted, and the mark is gone. So is the same scene at another
    /// scale.
    #[test]
    fn a_scene_shown_again_is_not_painted_again() {
        let dir = temp_tree("kept-again");
        let mut side = Sidebar::new(&dir);
        let mut outline = OutlineTree::build(&markdown::parse(""));
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let (w, h) = (400u32, 300u32);
        let mut kept = Kept::new(w, h).unwrap();
        let mut frame = vec![0u32; (w * h) as usize];
        let mut show = |kept: &mut Kept, owns_keys: bool, scale: f32| {
            // A panel 200 high at each scale, so that the scale alone
            // can differ between two frames.
            let scene = side.scene(&theme, &mut outline, None, owns_keys, 200.0, Instant::now());
            kept.show(scene, &mut fonts, scale, &mut frame, w);
        };
        show(&mut kept, false, 1.0);
        // In the pad under the list, where the panel has its ground alone.
        let at = (195 * w as usize + 100) * 4;
        let mark = [1, 2, 3, 255];
        let marked = |kept: &Kept| kept.canvas.data()[at..at + 4] == mark;
        assert!(!marked(&kept));
        kept.canvas.data_mut()[at..at + 4].copy_from_slice(&mark);
        show(&mut kept, false, 1.0);
        assert!(marked(&kept), "the same scene was painted again");
        show(&mut kept, true, 1.0);
        assert!(!marked(&kept), "another scene was not painted");
        kept.canvas.data_mut()[at..at + 4].copy_from_slice(&mark);
        show(&mut kept, true, 1.0);
        assert!(marked(&kept), "the same scene was painted again");
        show(&mut kept, true, 1.25);
        assert!(!marked(&kept), "the scene at another scale was not painted");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// One step of a session of the panel, for the tests of `Kept`.
    #[derive(Debug, Clone, Copy)]
    enum Act {
        /// The frame again, as at a key in the editor.
        Nothing,
        /// The mouse at a height of the panel, over the rows or over
        /// the thumb's strip.
        Hover(bool, f32),
        Leave,
        Select(i32),
        Keys(bool),
        /// A click on a row: a folder opens or closes, a file is the
        /// open one.
        Activate(usize),
        Tab,
        Wheel(f32),
        /// The heading the page is at.
        Current(Option<usize>),
        Fold(usize),
        Hidden,
        Width(f32),
        /// The status bar on or off: the panel is shorter with it.
        Bar(bool),
        /// One of `CANVASES`.
        Canvas(usize),
        Light(bool),
        Grab(bool),
        /// A file opened from outside the panel: a dialog, a link, Back.
        Open(usize),
        /// The icon of the open document's folder.
        Show,
        /// `Left` gave the panel the keys.
        Reveal,
    }

    /// Windows of the tests: a width and a height in pixels, and a
    /// scale. The first two have one size, so the canvas stays from one
    /// to the other. Each is wide enough for the panel to grow past its
    /// first width.
    const CANVASES: [(u32, u32, f32); 4] = [
        (700, 300, 1.0),
        (700, 300, 1.25),
        (900, 375, 1.25),
        (520, 180, 1.0),
    ];

    /// A folder with enough rows to scroll in each of `CANVASES`.
    fn session_tree(name: &str) -> PathBuf {
        let dir = temp_tree(name);
        for i in 0..9 {
            std::fs::write(dir.join(format!("more-{i}.txt")), "x").unwrap();
        }
        dir
    }

    /// Shows a frame after each act through one `Kept`, as the window
    /// does (one canvas for a size), and paints the same frame whole on
    /// a clear canvas. After each frame the two canvases are equal byte
    /// for byte, and so are the frames they were blended onto and the
    /// painted bounds.
    fn kept_equals_whole(fonts: &mut FontStore, themes: &[Theme; 2], dir: &Path, acts: &[Act]) {
        let source: String = (1..=12)
            .map(|i| format!("# Heading {i}\n\n## Section {i}\n\n### Detail {i}\n\n"))
            .collect();
        let mut side = Sidebar::new(dir);
        let mut outline = OutlineTree::build(&markdown::parse(&*source));
        let (mut owns_keys, mut current, mut bar, mut canvas, mut light) =
            (false, None, false, 0, false);
        let mut kept: Option<Kept> = None;
        for (at, act) in acts.iter().enumerate() {
            // The window the act happens in. An act can change it.
            let (window_w, _, window_scale) = CANVASES[canvas];
            match *act {
                Act::Nothing => {}
                Act::Hover(strip, y) => {
                    let x = if strip { side.width - 8.0 } else { 50.0 };
                    side.hover_at(x, y, &outline);
                }
                Act::Leave => {
                    side.clear_hover();
                }
                Act::Select(delta) => match side.tab {
                    Tab::Files => side.move_selection(delta),
                    Tab::Outline => {
                        outline.selected = outline.selected.saturating_add_signed(delta as isize);
                    }
                },
                Act::Keys(owns) => owns_keys = owns,
                Act::Activate(row) => {
                    // The parent row is left alone: it would list the
                    // folder of the tests' own folders.
                    let rows = side.entries.len().max(2);
                    if let Some(path) = side.activate(1 + row % (rows - 1)) {
                        side.set_current(&path);
                    }
                }
                Act::Tab => side.set_tab(match side.tab {
                    Tab::Files => Tab::Outline,
                    Tab::Outline => Tab::Files,
                }),
                Act::Wheel(lines) => side.wheel(lines, &mut outline),
                Act::Current(entry) => current = entry,
                Act::Fold(row) => outline.toggle_row(row),
                Act::Hidden => side.set_show_hidden(!side.show_hidden()),
                Act::Width(want) => side.set_width(want, window_w as f32 / window_scale),
                Act::Bar(on) => bar = on,
                Act::Canvas(which) => canvas = which,
                Act::Light(on) => light = on,
                Act::Grab(held) => side.thumb_grab = held.then_some(2.0),
                Act::Open(entry) => {
                    let file = side
                        .entries
                        .get(entry)
                        .filter(|e| !e.is_dir && e.name != "..");
                    if let Some(path) = file.map(|e| e.path.clone()) {
                        side.set_current(&path);
                    }
                }
                Act::Show => side.reveal_current(),
                Act::Reveal => side.reveal_keys(&mut outline),
            }
            let (w, h, scale) = CANVASES[canvas];
            let theme = &themes[usize::from(light)];
            let height = (h as f32 - if bar { 24.0 } else { 0.0 }) / scale;
            if !kept.as_ref().is_some_and(|kept| kept.fits(w, h)) {
                kept = Kept::new(w, h);
            }
            let kept = kept.as_mut().unwrap();
            let under: Vec<u32> = (0..w * h)
                .map(|cell| crate::paint::pixel(cell as u8, (cell >> 8) as u8, 7))
                .collect();
            let mut frame = under.clone();
            let scene = side.scene(
                theme,
                &mut outline,
                current,
                owns_keys,
                height,
                Instant::now(),
            );
            kept.show(scene, fonts, scale, &mut frame, w);

            let mut clear = Pixmap::new(w, h).unwrap();
            let mut whole = under;
            let mut painter = Painter::new(&mut clear, fonts, None, scale);
            side.draw(
                &mut painter,
                theme,
                &mut outline,
                current,
                owns_keys,
                height,
            );
            painter.composite(&mut whole, w);
            assert_eq!(
                kept.painted,
                painter.dirty(),
                "the bounds of frame {at}, after {act:?}"
            );
            drop(painter);
            assert!(
                kept.canvas.data() == clear.data(),
                "the canvas of frame {at}, after {act:?}, differs from the panel painted whole"
            );
            assert!(
                frame == whole,
                "frame {at}, after {act:?}, differs from the panel painted whole"
            );
        }
    }

    fn two_themes() -> [Theme; 2] {
        let light = crate::style::theme::load_file(Path::new("themes/github-light.toml"))
            .expect("the light theme");
        [Theme::default_dark(), light]
    }

    /// The panel that keeps its canvas is the panel painted whole, over
    /// the frames of a session: keys in the editor, the mouse over the
    /// rows and the thumb, a folder opened, a file opened, the wheel,
    /// the outline, a heading folded, hidden files, the panel dragged
    /// narrower and wider, the status bar, another scale on the same
    /// canvas, another window, another theme.
    #[test]
    fn the_panel_kept_is_the_panel_painted_whole() {
        let dir = session_tree("kept-session");
        let acts = [
            Act::Nothing,
            Act::Nothing,
            Act::Hover(false, 80.0),
            Act::Nothing,
            Act::Hover(false, 140.0),
            Act::Leave,
            Act::Keys(true),
            Act::Select(2),
            Act::Select(2),
            Act::Nothing,
            Act::Activate(0),
            Act::Activate(4),
            Act::Nothing,
            Act::Wheel(3.0),
            Act::Hover(true, 120.0),
            Act::Grab(true),
            Act::Wheel(-1.0),
            Act::Grab(false),
            Act::Hidden,
            Act::Nothing,
            Act::Width(180.0),
            Act::Width(150.0),
            Act::Width(300.0),
            Act::Bar(true),
            Act::Nothing,
            Act::Bar(false),
            Act::Canvas(1),
            Act::Nothing,
            Act::Canvas(0),
            Act::Canvas(2),
            Act::Light(true),
            Act::Nothing,
            Act::Tab,
            Act::Nothing,
            Act::Current(Some(4)),
            Act::Current(Some(5)),
            Act::Fold(0),
            Act::Select(3),
            Act::Wheel(5.0),
            Act::Hover(false, 100.0),
            Act::Keys(false),
            Act::Canvas(3),
            Act::Wheel(40.0),
            Act::Canvas(1),
            Act::Light(false),
            Act::Tab,
            Act::Hidden,
            Act::Nothing,
        ];
        kept_equals_whole(&mut FontStore::new(), &two_themes(), &dir, &acts);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Any order of acts: the panel that keeps its canvas is the panel
    /// painted whole.
    #[test]
    #[ignore]
    fn fuzz_side_kept() {
        use proptest::prelude::*;
        fn act() -> impl Strategy<Value = Act> {
            prop_oneof![
                4 => Just(Act::Nothing),
                2 => (any::<bool>(), 0.0f32..300.0).prop_map(|(strip, y)| Act::Hover(strip, y)),
                1 => Just(Act::Leave),
                1 => (-3i32..4).prop_map(Act::Select),
                1 => any::<bool>().prop_map(Act::Keys),
                2 => (0usize..40).prop_map(Act::Activate),
                1 => Just(Act::Tab),
                2 => (-6.0f32..6.0).prop_map(Act::Wheel),
                1 => prop::option::of(0usize..36).prop_map(Act::Current),
                1 => (0usize..36).prop_map(Act::Fold),
                1 => Just(Act::Hidden),
                1 => (140.0f32..460.0).prop_map(Act::Width),
                1 => any::<bool>().prop_map(Act::Bar),
                1 => (0..CANVASES.len()).prop_map(Act::Canvas),
                1 => any::<bool>().prop_map(Act::Light),
                1 => any::<bool>().prop_map(Act::Grab),
                1 => (0usize..40).prop_map(Act::Open),
                1 => Just(Act::Show),
                1 => Just(Act::Reveal),
            ]
        }
        let dir = session_tree("kept-fuzz");
        let themes = two_themes();
        let fonts = std::cell::RefCell::new(FontStore::new());
        proptest!(|(acts in prop::collection::vec(act(), 1..24))| {
            kept_equals_whole(&mut fonts.borrow_mut(), &themes, &dir, &acts);
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A tree of 40 files more than `temp_tree`'s, in a panel whose list
    /// is 216 px high, opened one level down so that `..` is pinned.
    fn long_side(name: &str) -> (PathBuf, Sidebar) {
        let dir = temp_tree(name);
        for n in 0..40 {
            std::fs::write(dir.join(format!("f{n:02}.md")), "x").unwrap();
        }
        let mut side = Sidebar::new(&dir.join("sub"));
        side.go_up(&dir);
        side.panel_h = 216.0 + PAD + side.list_top();
        assert_eq!(side.entries[0].name, "..");
        (dir, side)
    }

    #[test]
    fn a_click_the_hover_and_file_at_name_one_entry_after_a_scroll() {
        let (dir, mut side) = long_side("index");
        let doc = markdown::parse("");
        let mut outline = OutlineTree::build(&doc);
        for scroll in [0.0, ROW_H, 7.0 * ROW_H + 11.0, side.max_scroll()] {
            side.scroll = scroll;
            let top = side.list_top();
            for y in [top + 1.0, top + 2.5 * ROW_H, top + side.list_h() - 1.0] {
                let index = ((y - top + scroll) / ROW_H).floor() as usize + 1;
                let entry = &side.entries[index];
                let file = (!entry.is_dir).then(|| entry.path.clone());
                side.hover_at(50.0, y, &outline);
                assert_eq!(side.hover, Some(Hover::Row(index)), "{scroll} {y}");
                assert_eq!(side.file_at(50.0, y), file, "{scroll} {y}");
                if let Some(path) = file {
                    assert_eq!(
                        side.click(50.0, y, &mut outline),
                        SideClick::Open(path),
                        "{scroll} {y}"
                    );
                }
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_pinned_row_stays_while_the_list_scrolls() {
        let (dir, mut side) = long_side("pinned");
        let doc = markdown::parse("");
        let mut outline = OutlineTree::build(&doc);
        let theme = Theme::default_dark();
        side.scroll = 9.0 * ROW_H + 7.0;
        let y = PAD + CAPTION_H + ROW_H / 2.0;
        side.hover_at(50.0, y, &outline);
        assert_eq!(side.hover, Some(Hover::Row(0)), "`..` under the mouse");
        assert_eq!(side.file_at(50.0, y), None, "`..` is no file");
        let height = side.panel_h;
        let scene = side.scene(&theme, &mut outline, None, false, height, Instant::now());
        let List::Rows(lines) = &scene.list else {
            panic!("the files tab has rows");
        };
        assert!(
            lines.iter().all(|line| line.top + ROW_H > side.list_top()),
            "no row of the list is drawn under the pinned row"
        );
        assert!(
            lines.iter().all(|line| line.text != ".."),
            "`..` is not a row of the list"
        );
        let up = scene.pinned.as_ref().and_then(|pinned| pinned.up);
        assert_eq!(up.map(|(ground, _)| ground), Some(Ground::Attended));
        assert_eq!(scene.fades, (true, true), "rows go on past both edges");
        assert_eq!(side.click(50.0, y, &mut outline), SideClick::None);
        assert_eq!(side.root(), dir.parent().unwrap(), "`..` climbs");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn up_and_down_go_through_the_pinned_row() {
        let (dir, mut side) = long_side("keys");
        // The list scrolled by half a row: the first row of the list is
        // cut at the top, and `..` above it stays whole.
        side.selected = 1;
        side.scroll = ROW_H / 2.0;
        side.move_selection(-1);
        assert_eq!(side.selected, 0, "Up reaches `..`");
        assert_eq!(side.scroll, ROW_H / 2.0, "the pinned row needs no scroll");
        side.move_selection(1);
        assert_eq!(side.selected, 1);
        side.selected = side.entries.len() - 1;
        side.scroll_to_selection();
        assert_eq!(
            side.scroll,
            side.max_scroll(),
            "the last row brings the end"
        );
        side.selected = 1;
        side.scroll_to_selection();
        assert_eq!(side.scroll, 0.0, "the first row of the list brings the top");
        side.selected = 0;
        let left = side.root().to_path_buf();
        assert_eq!(side.enter(), None);
        assert_eq!(side.root(), left.parent().unwrap(), "Enter on `..` climbs");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_icons_of_the_pinned_row_show_their_folders() {
        let (dir, mut side) = long_side("icons");
        let doc = markdown::parse("");
        let mut outline = OutlineTree::build(&doc);
        let y = PAD + CAPTION_H + ROW_H / 2.0;
        let center = |side: &Sidebar, place| slot_x(side.width(), place) + SLOT_W / 2.0;
        let here = center(&side, Place::Here);
        let home = center(&side, Place::Home);
        side.hover_at(here, y, &outline);
        assert_eq!(
            side.hover,
            Some(Hover::Row(0)),
            "with no folder to show, the first icon is `..`'s row"
        );
        assert_eq!(side.pointed_place(), None);
        assert_eq!(
            side.click(home, y, &mut outline),
            SideClick::Show(Place::Home)
        );
        side.set_here(true);
        side.hover_at(here, y, &outline);
        assert_eq!(side.pointed_place(), Some(Place::Here));
        assert_eq!(
            side.click(here, y, &mut outline),
            SideClick::Show(Place::Here)
        );
        side.hover_at(home, y, &outline);
        assert_eq!(side.pointed_place(), Some(Place::Home));
        assert_eq!(Place::Home.name(), "Home folder");
        assert_eq!(Place::Here.name(), "Locate open file");
        assert_eq!(
            side.root(),
            dir.as_path(),
            "an icon moves no tree by itself"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_scene_has_the_bar_by_the_rule_and_the_fades_at_the_ends() {
        let (dir, mut side) = long_side("rule");
        let doc = markdown::parse("");
        let mut outline = OutlineTree::build(&doc);
        let theme = Theme::default_dark();
        let height = side.panel_h;
        let now = Instant::now();
        let mut scene = |side: &mut Sidebar, at: Instant| {
            side.scene(&theme, &mut outline, None, false, height, at)
        };
        let rest = scene(&mut side, now);
        assert_eq!(rest.thumb, None, "at rest, with the mouse away");
        assert_eq!(rest.fades, (false, true), "at the top, a fade under alone");
        side.scroll = side.max_scroll();
        assert_eq!(scene(&mut side, now).fades, (true, false), "at the end");
        side.wheel(-1.0, &mut OutlineTree::build(&doc));
        let after = Instant::now();
        let scrolled = scene(&mut side, after);
        assert!(
            scrolled.thumb.is_some_and(|(.., wide)| !wide),
            "thin after a scroll"
        );
        assert_eq!(scene(&mut side, after + scrollbar::STAYS).thumb, None);
        assert!(
            side.end_bar_time(after + scrollbar::STAYS),
            "a frame to hide it"
        );
        assert_eq!(side.bar_hides_at(), None, "no wake left");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The panel's height for a list of 216 px, as `long_side` has: seven
    /// whole rows, so a row brought to the middle has three above it.
    fn tall_216(side: &Sidebar) -> f32 {
        216.0 + PAD + side.list_top()
    }

    /// A frame of the panel at `height`, which pays what the panel owes.
    fn frame(side: &mut Sidebar, outline: &mut OutlineTree, height: f32) {
        let theme = Theme::default_dark();
        side.scene(&theme, outline, None, true, height, Instant::now());
    }

    fn index_of(side: &Sidebar, name: &str) -> usize {
        side.entries.iter().position(|e| e.name == name).unwrap()
    }

    /// The scroll that shows the entry `index` with three whole rows above
    /// it, held by the list's ends.
    fn middle(side: &Sidebar, index: usize) -> f32 {
        let row = (index - side.pinned_entries()) as f32;
        ((row - 3.0) * ROW_H).clamp(0.0, side.max_scroll())
    }

    /// Whether the entry `index` is wholly inside the list's view.
    fn in_view(side: &Sidebar, index: usize) -> bool {
        let top = (index - side.pinned_entries()) as f32 * ROW_H;
        top >= side.scroll && top + ROW_H <= side.scroll + side.list_h()
    }

    #[test]
    fn a_new_panel_shows_the_open_file_at_the_middle() {
        let (dir, _) = long_side("reveal-new");
        let mut outline = OutlineTree::build(&markdown::parse(""));
        let mut side = Sidebar::new(&dir);
        let height = tall_216(&side);
        side.set_current(&dir.join("f30.md"));
        let f30 = index_of(&side, "f30.md");
        assert_eq!(side.selected, f30, "the keyboard's row is the open file");
        frame(&mut side, &mut outline, height);
        assert_eq!(side.scroll, middle(&side, f30));
        assert!(side.scroll > 0.0 && in_view(&side, f30));

        let mut side = Sidebar::new(&dir);
        let last = side.entries.len() - 1;
        let path = side.entries[last].path.clone();
        side.set_current(&path);
        frame(&mut side, &mut outline, height);
        assert_eq!(
            side.scroll,
            side.max_scroll(),
            "the last file brings the end"
        );
        assert!(in_view(&side, last));

        let mut side = Sidebar::new(&dir);
        let first = side
            .entries
            .iter()
            .position(|e| !e.is_dir && e.name != "..")
            .unwrap();
        let path = side.entries[first].path.clone();
        side.set_current(&path);
        frame(&mut side, &mut outline, height);
        assert_eq!(side.scroll, 0.0, "a file in view keeps the top");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_list_stays_where_the_reader_left_it_or_acted() {
        let (dir, mut side) = long_side("reveal-stay");
        let mut outline = OutlineTree::build(&markdown::parse(""));
        let height = side.panel_h;
        side.set_current(&dir.join("f30.md"));
        frame(&mut side, &mut outline, height);
        side.wheel(-6.0, &mut outline);
        frame(&mut side, &mut outline, height);
        let left = side.scroll;
        assert!(
            !in_view(&side, index_of(&side, "f30.md")),
            "the wheel took it away"
        );
        side.set_current(&dir.join("f30.md"));
        frame(&mut side, &mut outline, height);
        assert_eq!(side.scroll, left, "the same file again: a reload, F1 left");
        side.selected = index_of(&side, "f02.md");
        side.set_current(&dir.join("f30.md"));
        frame(&mut side, &mut outline, height);
        assert_eq!(
            side.scroll, left,
            "the same again, the keys moved meanwhile"
        );

        // A file opened from the list, the second row whole, then the
        // first row cut by the top edge, another file: the list stays
        // where the reader acted.
        for (cut, y) in [(0.0, ROW_H + 1.0), (11.0, 1.0)] {
            side.scroll = left + cut;
            let index = side.entry_at(side.list_top() + y).unwrap();
            assert_ne!(
                side.current.as_deref(),
                Some(side.entries[index].path.as_path())
            );
            let path = side.activate(index).expect("a file under the mouse");
            side.set_current(&path);
            frame(&mut side, &mut outline, height);
            assert_eq!(side.scroll, left + cut, "{cut}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_opened_from_outside_the_panel_comes_into_view() {
        let (dir, mut side) = long_side("reveal-outside");
        let mut outline = OutlineTree::build(&markdown::parse(""));
        let height = side.panel_h;
        side.set_current(&dir.join("f30.md"));
        let f30 = index_of(&side, "f30.md");
        frame(&mut side, &mut outline, height);
        assert_eq!(side.scroll, middle(&side, f30), "Ctrl+O, a link, Back");

        let before = (side.scroll, side.selected);
        side.set_current(&dir.join("sub/inner.md"));
        frame(&mut side, &mut outline, height);
        assert_eq!(
            (side.scroll, side.selected),
            before,
            "a file with no row moves nothing"
        );

        side.scroll = 0.0;
        side.set_current(&dir.join("f35.md"));
        side.wheel(2.0, &mut outline);
        frame(&mut side, &mut outline, height);
        assert_eq!(side.scroll, 2.0 * ROW_H, "the wheel before the frame wins");

        // Save As or a new file: written after the panel read its folder.
        settle();
        std::fs::write(dir.join("f99.md"), "x").unwrap();
        side.scroll = 0.0;
        side.set_current(&dir.join("f99.md"));
        let f99 = index_of(&side, "f99.md");
        assert_eq!(side.selected, f99);
        frame(&mut side, &mut outline, height);
        assert!(in_view(&side, f99));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_reveal_waits_for_the_files_tab() {
        let (dir, mut side) = long_side("reveal-tab");
        let mut outline = OutlineTree::build(&markdown::parse(""));
        let height = side.panel_h;
        side.set_tab(Tab::Outline);
        side.set_current(&dir.join("f30.md"));
        frame(&mut side, &mut outline, height);
        assert_eq!(
            side.scroll, 0.0,
            "the outline's frame leaves the files list"
        );
        side.set_tab(Tab::Files);
        frame(&mut side, &mut outline, height);
        assert_eq!(side.scroll, middle(&side, index_of(&side, "f30.md")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_icon_of_the_open_files_folder_brings_it_back_selected() {
        let (dir, mut side) = long_side("reveal-icon");
        let mut outline = OutlineTree::build(&markdown::parse(""));
        let height = side.panel_h;
        side.set_current(&dir.join("f30.md"));
        frame(&mut side, &mut outline, height);
        side.selected = index_of(&side, "f02.md");
        side.wheel(-60.0, &mut outline);
        frame(&mut side, &mut outline, height);
        side.reveal_current();
        frame(&mut side, &mut outline, height);
        let f30 = index_of(&side, "f30.md");
        assert_eq!(side.selected, f30);
        assert_eq!(side.scroll, middle(&side, f30));

        side.set_current(&dir.join("sub/inner.md"));
        side.wheel(-60.0, &mut outline);
        frame(&mut side, &mut outline, height);
        side.reveal_current();
        frame(&mut side, &mut outline, height);
        assert_eq!(
            (side.scroll, side.selected),
            (0.0, f30),
            "an open file with no row moves nothing"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn left_brings_the_keyboards_row_into_view_in_each_tab() {
        let (dir, mut side) = long_side("reveal-keys");
        let source: String = (0..30).map(|n| format!("# Heading {n}\n\n")).collect();
        let mut outline = OutlineTree::build(&markdown::parse(source.as_str()));
        let height = side.panel_h;
        side.set_current(&dir.join("f30.md"));
        frame(&mut side, &mut outline, height);
        // The keyboard's row is not the open file: Up was pressed, or a
        // folder clicked.
        for name in ["f10.md", "sub"] {
            side.selected = index_of(&side, name);
            side.wheel(60.0, &mut outline);
            frame(&mut side, &mut outline, height);
            assert!(!in_view(&side, side.selected), "{name}");
            side.reveal_keys(&mut outline);
            frame(&mut side, &mut outline, height);
            assert_eq!(side.selected, index_of(&side, name), "the keys stay");
            assert_eq!(side.scroll, middle(&side, side.selected), "{name}");
            assert!(in_view(&side, side.selected), "{name}");
        }

        side.set_tab(Tab::Outline);
        frame(&mut side, &mut outline, height);
        let list_h = side.list_h();
        let above = ((list_h / ROW_H - 1.0) / 2.0).floor();
        outline.selected = 15;
        outline.scroll = 0.0;
        side.reveal_keys(&mut outline);
        assert_eq!(outline.scroll, (15.0 - above) * ROW_H);
        let top = 15.0 * ROW_H;
        assert!(top >= outline.scroll && top + ROW_H <= outline.scroll + list_h);
        let kept = outline.scroll;
        outline.selected = 14;
        side.reveal_keys(&mut outline);
        assert_eq!(outline.scroll, kept, "a heading in view moves nothing");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The window settles the panel, then reads the pointer, then paints:
    /// the row lit is the one the frame shows under the mouse.
    #[test]
    fn a_settled_list_lights_the_row_that_came_under_the_mouse() {
        let (dir, mut side) = long_side("reveal-hover");
        let source: String = (0..30).map(|n| format!("# Heading {n}\n\n")).collect();
        let mut outline = OutlineTree::build(&markdown::parse(source.as_str()));
        let height = side.panel_h;
        let row_y = side.list_top() + 2.5 * ROW_H;
        side.hover_at(50.0, row_y, &outline);
        let before = side.hover;
        side.set_current(&dir.join("f30.md"));
        side.settle(&mut outline, height);
        assert!(side.scroll > 0.0, "the reveal is paid before the read");
        side.hover_at(50.0, row_y, &outline);
        assert_ne!(side.hover, before, "another row is under the mouse");
        let Some(Hover::Row(index)) = side.hover else {
            panic!("a row is under the mouse");
        };
        let scroll = side.scroll;
        let theme = Theme::default_dark();
        let scene = side.scene(&theme, &mut outline, None, false, height, Instant::now());
        assert_eq!(side.scroll, scroll, "the frame moves the list no more");
        let List::Rows(lines) = &scene.list else {
            panic!("the files tab has rows");
        };
        let lit: Vec<_> = lines
            .iter()
            .filter(|line| line.ground == Ground::Attended)
            .collect();
        assert_eq!(lit.len(), 1);
        assert_eq!(lit[0].text, side.entries[index].name);
        assert!(lit[0].top <= row_y && row_y < lit[0].top + ROW_H);

        side.set_tab(Tab::Outline);
        outline.scroll = 9000.0;
        side.settle(&mut outline, height);
        assert_eq!(
            outline.scroll,
            30.0 * ROW_H - side.list_h(),
            "held in its range"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
