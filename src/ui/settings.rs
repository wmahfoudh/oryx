//! Settings overlay: the rows of the settings in tabs, the body and
//! code font families and sizes, the on/off rows, the autosave pause
//! and the PDF's settings, applied live and persisted by the app. Zoom
//! stepping helpers live here too; zoom is session state and never
//! saved.

use std::borrow::Cow;
use std::path::PathBuf;

use winit::keyboard::{Key, NamedKey};

use crate::edit::{autosave, focus};
use crate::export::ExportSettings;
use crate::layout::FrontMatterLook;
use crate::paint::painter::Painter;
use crate::style::fonts::BODY_FAMILY;
use crate::style::theme::{self, Rgba, Theme};
use crate::ui::list::{List, Shape};
use crate::ui::overlay::{with_alpha, HEADER_H};
use crate::ui::overlay::{Action, Overlay, OverlayResult, PanelDrag};
use crate::ui::parts::{self, Hint, Pill, MARGIN, PANEL_W, ROW_H, TABS_H, TAB_GAP};

/// The air above and below the rows, and above and below a list.
const GAP: f32 = 8.0;
/// The room of the right arrow, between the values and the margin.
const SLOT_W: f32 = 18.0;
/// From a value to the left arrow's center.
const ARROW_GAP: f32 = 11.0;
/// A click this close to the left of a switch or of a name counts as a
/// click on it.
const CLICK_AIR: f32 = 8.0;

/// A tab of the dialog. General has what is not about the text: the
/// window, typing, the editor's saves. Text has how the text looks on
/// the screen. PDF has what an export renders with, held apart from
/// the two others: a row there changes nothing in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    Text,
    Pdf,
}

/// The tabs, in the order of the dialog.
const TABS: [Tab; 3] = [Tab::General, Tab::Text, Tab::Pdf];

/// A row of the dialog: one setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    BodyFont,
    CodeFont,
    BodySize,
    CodeSize,
    InterfaceScale,
    LineNumbers,
    StatusBar,
    InputMethod,
    CopyOnRightClick,
    TypewriterMode,
    FocusMode,
    MarkdownSpacing,
    CodeTextSpacing,
    TextWidth,
    FrontMatter,
    SaveOnFocusLoss,
    SaveAfterPause,
    PdfTheme,
    PdfBodyFont,
    PdfBodySize,
    PdfCodeFont,
    PdfCodeSize,
    PdfLineSpacing,
    PdfPage,
    PdfOrientation,
    PdfPageNumbers,
    PdfFrontMatter,
    PdfJustify,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::General => "General",
            Tab::Text => "Text",
            Tab::Pdf => "PDF",
        }
    }

    /// The rows of the tab, in the order of the dialog. A row is in
    /// one tab.
    fn rows(self) -> &'static [Row] {
        match self {
            Tab::General => &[
                Row::InterfaceScale,
                Row::StatusBar,
                Row::InputMethod,
                Row::CopyOnRightClick,
                Row::TypewriterMode,
                Row::FocusMode,
                Row::SaveOnFocusLoss,
                Row::SaveAfterPause,
            ],
            Tab::Text => &[
                Row::BodyFont,
                Row::CodeFont,
                Row::BodySize,
                Row::CodeSize,
                Row::MarkdownSpacing,
                Row::CodeTextSpacing,
                Row::TextWidth,
                Row::LineNumbers,
                Row::FrontMatter,
            ],
            // Each row shows whatever is open: "Front matter" is read
            // by the export of a markdown file, and "Justify" by the
            // export of a markdown file or a book.
            Tab::Pdf => &[
                Row::PdfTheme,
                Row::PdfBodyFont,
                Row::PdfBodySize,
                Row::PdfCodeFont,
                Row::PdfCodeSize,
                Row::PdfLineSpacing,
                Row::PdfPage,
                Row::PdfOrientation,
                Row::PdfPageNumbers,
                Row::PdfFrontMatter,
                Row::PdfJustify,
            ],
        }
    }
}

impl Row {
    fn label(self) -> &'static str {
        match self {
            Row::BodyFont => "Body font",
            Row::CodeFont => "Code font",
            Row::BodySize => "Body size",
            Row::CodeSize => "Code size",
            Row::InterfaceScale => "Interface scale",
            Row::LineNumbers => "Line numbers",
            Row::StatusBar => "Status bar",
            Row::InputMethod => "Input method",
            Row::CopyOnRightClick => "Copy on right click",
            Row::TypewriterMode => "Typewriter mode",
            Row::FocusMode => "Focus mode",
            Row::MarkdownSpacing => "Markdown spacing",
            Row::CodeTextSpacing => "Plain text spacing",
            Row::TextWidth => "Text width",
            Row::FrontMatter => "Front matter",
            Row::SaveOnFocusLoss => "Save on focus loss",
            Row::SaveAfterPause => "Save after a pause",
            Row::PdfTheme => "Theme",
            Row::PdfBodyFont => "Body font",
            Row::PdfBodySize => "Body size",
            Row::PdfCodeFont => "Code font",
            Row::PdfCodeSize => "Code size",
            Row::PdfLineSpacing => "Line spacing",
            Row::PdfPage => "Page",
            Row::PdfOrientation => "Orientation",
            Row::PdfPageNumbers => "Page numbers",
            Row::PdfFrontMatter => "Front matter",
            Row::PdfJustify => "Justify",
        }
    }

    /// The help text of the footer: what the row applies to, or what it
    /// is for.
    fn applies_to(self) -> &'static str {
        match self {
            Row::BodyFont | Row::BodySize => "Markdown pages, books and text files",
            Row::CodeFont | Row::CodeSize => "Code files, code in a page and the markdown editor",
            Row::InterfaceScale => "The page, the sidebar and the dialogs",
            Row::MarkdownSpacing => "Markdown pages, books and the help page",
            Row::LineNumbers | Row::CodeTextSpacing => {
                "Code files, text files and the markdown editor"
            }
            Row::StatusBar => "The path, the caret and the count, at the bottom",
            Row::InputMethod => "To type Chinese, Japanese or Korean",
            Row::CopyOnRightClick => "A right click on the page copies the selection",
            Row::TypewriterMode => "In the editor, the line you write stays in the middle",
            Row::FocusMode => "In the editor, dims the text around the line you write",
            Row::TextWidth => "Characters per line, in markdown and text files",
            Row::FrontMatter => "The keys at the top of a markdown page",
            Row::SaveOnFocusLoss => "Saves the file when you switch to another window",
            Row::SaveAfterPause => "Saves the file once you stop typing",
            // The first row of the tab says which key exports: the
            // dialog has no row that does.
            Row::PdfTheme if cfg!(target_os = "macos") => {
                "The colors of the PDF that Cmd+P exports"
            }
            Row::PdfTheme => "The colors of the PDF that Ctrl+P exports",
            Row::PdfBodyFont | Row::PdfBodySize => "Markdown, books and text files, in the PDF",
            Row::PdfCodeFont | Row::PdfCodeSize => "Code files and code in a page, in the PDF",
            Row::PdfLineSpacing => "The space between the lines of the PDF",
            Row::PdfPage => "The size of the PDF's pages",
            Row::PdfOrientation => "Tall pages or wide pages",
            Row::PdfPageNumbers => "A number at the bottom of each page",
            Row::PdfFrontMatter => "The keys at the top of a markdown file, in the PDF",
            Row::PdfJustify => "Markdown files and books, in the PDF",
        }
    }

    /// Whether the row chooses a font family.
    fn is_font(self) -> bool {
        matches!(
            self,
            Row::BodyFont | Row::CodeFont | Row::PdfBodyFont | Row::PdfCodeFont
        )
    }

    /// Whether the row chooses its value from a list that Enter opens:
    /// a font family or a theme.
    fn is_list(self) -> bool {
        self.is_font() || self == Row::PdfTheme
    }

    /// The widest value the arrows of the row step to, empty for a row
    /// with no left arrow.
    fn widest(self) -> &'static str {
        match self {
            Row::BodySize | Row::CodeSize | Row::PdfBodySize | Row::PdfCodeSize => "32",
            Row::InterfaceScale => "+100%",
            Row::MarkdownSpacing | Row::CodeTextSpacing | Row::PdfLineSpacing => "200%",
            Row::TextWidth => "1000",
            Row::FocusMode => "9 lines",
            Row::SaveAfterPause => "15 seconds",
            Row::FrontMatter | Row::PdfFrontMatter => "Hidden",
            Row::PdfPage => "6 x 9 in",
            Row::PdfOrientation => "Landscape",
            Row::BodyFont
            | Row::CodeFont
            | Row::LineNumbers
            | Row::StatusBar
            | Row::InputMethod
            | Row::CopyOnRightClick
            | Row::TypewriterMode
            | Row::SaveOnFocusLoss
            | Row::PdfTheme
            | Row::PdfBodyFont
            | Row::PdfCodeFont
            | Row::PdfPageNumbers
            | Row::PdfJustify => "",
        }
    }

    /// The keys of the footer: the one that acts on the row, `on` being
    /// the state of a row of two states, then those of the dialog.
    fn hints(self, on: Option<bool>) -> [Hint; 3] {
        let act = match on {
            Some(true) => ("Enter", "Turn off"),
            Some(false) => ("Enter", "Turn on"),
            None if self == Row::PdfTheme => ("Enter", "Change theme"),
            None if self.is_font() => ("Enter", "Change font"),
            None => ("\u{2190} \u{2192}", "Adjust"),
        };
        [act, ("Tab", "Next tab"), ("Esc", "Close")]
    }
}

/// The keys of the footer while a list is open.
const PICK_HINTS: [Hint; 2] = [("Enter", "Choose"), ("Esc", "Back")];

/// The most lines the keys of a row take in a `room`, so that the panel
/// is as high on each row.
fn most_hint_lines(painter: &mut Painter, room: f32) -> usize {
    TABS.iter()
        .flat_map(|tab| tab.rows())
        .flat_map(|row| [None, Some(false), Some(true)].map(|on| row.hints(on)))
        .map(|hints| parts::hint_lines(painter, &hints, room))
        .max()
        .unwrap_or(1)
}

/// The most rows a tab has.
fn most_rows() -> usize {
    TABS.iter().map(|tab| tab.rows().len()).max().unwrap_or(0)
}

/// The height of the panel while it shows the rows: sized for the tab
/// with the most rows, so that the panel is the same on each tab.
fn rows_panel_h(hint_lines: usize) -> f32 {
    HEADER_H + TABS_H + GAP + most_rows() as f32 * ROW_H + GAP + parts::help_footer_h(hint_lines)
}

/// Font size bounds for both families.
pub const SIZE_MIN: f32 = 8.0;
pub const SIZE_MAX: f32 = 32.0;

/// Zoom bounds and step.
pub const ZOOM_MIN: f32 = 0.5;
pub const ZOOM_MAX: f32 = 3.0;
pub const ZOOM_STEP: f32 = 0.1;

/// Manual interface scale bounds and step, a factor over the display's
/// detected baseline of 1.0.
pub const UI_SCALE_MIN: f32 = 0.5;
pub const UI_SCALE_MAX: f32 = 2.0;
pub const UI_SCALE_STEP: f32 = 0.05;

/// `value` as a whole number of hundredths: the `f32` that the text of
/// its percent reads as.
pub fn whole_percent(value: f32) -> f32 {
    (value * 100.0).round() / 100.0
}

pub fn step_size(size: f32, delta: f32) -> f32 {
    (size + delta).clamp(SIZE_MIN, SIZE_MAX)
}

/// `value` moved by `delta`, counted in hundredths. A sum in `f32`
/// drifts: 1.0 plus 0.05 less 0.05 is 0.99999994, and with a display
/// at 1.25 a size of the interface then rounds a pixel down.
fn stepped(value: f32, delta: f32) -> f32 {
    ((value * 100.0).round() + (delta * 100.0).round()) / 100.0
}

pub fn step_zoom(zoom: f32, delta: f32) -> f32 {
    stepped(zoom, delta).clamp(ZOOM_MIN, ZOOM_MAX)
}

pub fn step_ui_scale(scale: f32, delta: f32) -> f32 {
    stepped(scale, delta).clamp(UI_SCALE_MIN, UI_SCALE_MAX)
}

/// The text width's bounds and step, in characters. A value written by
/// hand in the settings file is held between the two bounds.
pub const WIDTH_MIN: u32 = 40;
pub const WIDTH_MOST: u32 = 1000;
pub const WIDTH_STEP: u32 = 5;

/// What the "Text width" row shows: `Max` for the page's width, else
/// the characters.
pub fn width_label(chars: Option<u32>) -> String {
    chars.map_or("Max".to_string(), |chars| chars.to_string())
}

/// One step of the "Text width" row. `chars` is the row's value, None
/// for `max`, and `fits` the characters a row holds at the page's
/// width.
///
/// A step down goes to the multiple of `WIDTH_STEP` under what the
/// column shows, the smaller of the value and `fits`: a value that the
/// page already holds would change nothing, so the step passes it. A
/// step up goes to the multiple over the value, and to `max` when the
/// page holds that one. A value written by hand between two multiples
/// steps to the nearest. The row stays as it is at `WIDTH_MIN`, at
/// `max`, and on a page that holds no more than `WIDTH_MIN`.
pub fn step_width(chars: Option<u32>, fits: f32, delta: i32) -> Option<u32> {
    if delta > 0 {
        let over = (chars? / WIDTH_STEP + 1) * WIDTH_STEP;
        return (over <= WIDTH_MOST && (over as f32) < fits).then_some(over);
    }
    // A page can hold more than the widest value: the first step down
    // from `max` is then that value.
    let widest = (WIDTH_MOST + WIDTH_STEP) as f32;
    let shown = chars.map_or(fits, |chars| (chars as f32).min(fits));
    if delta == 0 || shown.is_nan() || shown <= WIDTH_MIN as f32 {
        return chars;
    }
    let under = (shown.min(widest) / WIDTH_STEP as f32).ceil() as u32 - 1;
    Some((under * WIDTH_STEP).max(WIDTH_MIN))
}

/// The line spacing's ends and step, in percents of the standard space
/// between the lines, and the value at install. A value written by
/// hand in the settings file is held between the two ends.
pub const SPACING_MIN: u32 = 40;
pub const SPACING_MAX: u32 = 200;
pub const SPACING_STEP: u32 = 10;
pub const SPACING_STANDARD: u32 = 100;

/// One step of a line spacing row: to the next multiple of
/// `SPACING_STEP`, up or down, between the two ends. A value written by
/// hand between two multiples steps to the nearest.
pub fn step_spacing(percent: u32, delta: i32) -> u32 {
    let percent = percent.clamp(SPACING_MIN, SPACING_MAX);
    let stepped = match delta {
        0 => percent,
        up if up > 0 => (percent / SPACING_STEP + 1) * SPACING_STEP,
        _ => (percent.div_ceil(SPACING_STEP) - 1) * SPACING_STEP,
    };
    stepped.clamp(SPACING_MIN, SPACING_MAX)
}

/// The scale as a signed percent around the detected baseline, "0" at
/// the baseline itself.
pub fn ui_scale_label(scale: f32) -> String {
    let percent = ((scale - 1.0) * 100.0).round() as i32;
    match percent {
        0 => "0".to_string(),
        p if p > 0 => format!("+{p}"),
        p => p.to_string(),
    }
}

/// The list open over the rows for a list row: the families of a font
/// row, or the themes of the PDF's theme row.
struct Pick {
    row: Row,
    selected: usize,
    list: List,
}

/// What a row shows beside its label.
enum Shown {
    /// A font family, drawn in its own face.
    Family(String),
    /// A theme, by its name.
    Named(String),
    /// A value between two arrows.
    Stepped(String),
    /// One of two states, a switch.
    Switch(bool),
}

/// The room of the dot of the name a row holds at the right end of a
/// row of its list, and the dot's radius.
const DOT_SLOT: f32 = 14.0;
const DOT_R: f32 = 3.0;

#[derive(Default, Clone, Copy)]
struct Geometry {
    panel: (f32, f32, f32, f32),
    center: (f32, f32),
    tabs_top: f32,
    /// The cell of each tab, in the order of `TABS`.
    cells: [(f32, f32); TABS.len()],
    rows_top: f32,
    /// Where the values end: the right arrow is past it.
    values_end: f32,
    /// The line above the footer.
    foot_top: f32,
}

/// The value of a row, counted to the left from where the values end.
#[derive(Debug, Default, Clone, Copy)]
struct ValueSeat {
    /// The value as painted, the theme's chip included.
    width: f32,
    /// How far the left arrow can be, beside the widest value of the
    /// row. A click there steps down, so that a second click at the
    /// same place does too once the value got narrower.
    reach: f32,
}

impl ValueSeat {
    /// The seat of a value of `row` painted `width` wide.
    fn of(painter: &mut Painter, row: Row, width: f32) -> ValueSeat {
        let widest = painter.measure(row.widest(), BODY_FAMILY, parts::TEXT, 400);
        ValueSeat {
            width,
            reach: width.max(widest) + 2.0 * ARROW_GAP,
        }
    }
}

pub struct Settings {
    families: Vec<String>,
    body_family: String,
    code_family: String,
    body_size: f32,
    code_size: f32,
    ui_scale: f32,
    line_numbers: bool,
    status_bar: bool,
    input_method: bool,
    copy_on_right_click: bool,
    typewriter_mode: bool,
    focus_mode: bool,
    focus_lines: u32,
    save_on_focus_loss: bool,
    save_after_pause: u32,
    markdown_spacing: u32,
    code_text_spacing: u32,
    text_width: Option<u32>,
    front_matter: FrontMatterLook,
    /// The name of the theme the window shows, which seeds the PDF's.
    theme: String,
    /// The PDF's settings as saved. None while no row of the PDF tab
    /// was ever changed: the tab then shows the seed (`pdf`).
    pdf: Option<ExportSettings>,
    /// Where the theme files are, for the list of the PDF's theme row.
    theme_dirs: Vec<PathBuf>,
    /// The themes that list offers, read from `theme_dirs` when it
    /// first opens: reading each theme file is not a cost of opening
    /// the dialog.
    themes: Option<Vec<theme::Choice>>,
    /// The whole characters a row of the text column holds at the
    /// page's width (`Overlay::column_fits`).
    fits: f32,
    tab: Tab,
    /// The selected row's place among the rows of `tab`.
    row: usize,
    pick: Option<Pick>,
    drag: PanelDrag,
    geometry: Geometry,
    /// The value of each row of the tab as the last frame painted it.
    /// Empty once another tab is open, until its first frame.
    value_seats: Vec<ValueSeat>,
    /// Where the pointer is, None out of the window.
    pointer: Option<(f32, f32)>,
    /// The colors of the PDF's theme by its name, read from its file
    /// once. None for a theme that no longer has a file.
    chip: Option<(String, Option<theme::Preview>)>,
    /// The most lines the keys of the footer take (`most_hint_lines`),
    /// with the room and the painter's scale they were counted for.
    /// The count shapes the keys of each row, and a frame asks it.
    hint_lines: Option<(f32, f32, usize)>,
}

/// What the dialog opens on: the settings as the app holds them.
pub struct Values {
    pub body_family: String,
    pub code_family: String,
    pub body_size: f32,
    pub code_size: f32,
    pub ui_scale: f32,
    pub line_numbers: bool,
    pub status_bar: bool,
    pub input_method: bool,
    pub copy_on_right_click: bool,
    pub typewriter_mode: bool,
    pub focus_mode: bool,
    /// The rows focus mode leaves in full color.
    pub focus_lines: u32,
    pub save_on_focus_loss: bool,
    pub save_after_pause: u32,
    pub markdown_spacing: u32,
    pub code_text_spacing: u32,
    pub text_width: Option<u32>,
    pub front_matter: FrontMatterLook,
    /// The name of the theme the window shows.
    pub theme: String,
    /// The PDF's settings as the settings file holds them, None with
    /// no table.
    pub pdf: Option<ExportSettings>,
    /// The directories of the theme files, the first one winning on a
    /// shared name.
    pub theme_dirs: Vec<PathBuf>,
    /// The whole characters a row of the text column holds at the
    /// page's width.
    pub fits: f32,
}

impl Settings {
    pub fn new(families: Vec<String>, values: Values) -> Settings {
        let Values {
            body_family,
            code_family,
            body_size,
            code_size,
            ui_scale,
            line_numbers,
            status_bar,
            input_method,
            copy_on_right_click,
            typewriter_mode,
            focus_mode,
            focus_lines,
            save_on_focus_loss,
            save_after_pause,
            markdown_spacing,
            code_text_spacing,
            text_width,
            front_matter,
            theme,
            pdf,
            theme_dirs,
            fits,
        } = values;
        Settings {
            families,
            body_family,
            code_family,
            body_size,
            code_size,
            ui_scale,
            line_numbers,
            status_bar,
            input_method,
            copy_on_right_click,
            typewriter_mode,
            focus_mode,
            focus_lines,
            save_on_focus_loss,
            save_after_pause,
            markdown_spacing,
            code_text_spacing,
            text_width,
            front_matter,
            theme,
            pdf,
            theme_dirs,
            themes: None,
            fits,
            tab: TABS[0],
            row: 0,
            pick: None,
            drag: PanelDrag::default(),
            geometry: Geometry::default(),
            value_seats: Vec::new(),
            pointer: None,
            chip: None,
            hint_lines: None,
        }
    }

    /// `most_hint_lines` in a `room`, counted once for a room and a
    /// scale of the painter: the widths of the keys follow nothing
    /// else.
    fn footer_lines(&mut self, painter: &mut Painter, room: f32) -> usize {
        let scale = painter.scale();
        match self.hint_lines {
            Some((kept_room, kept_scale, lines)) if kept_room == room && kept_scale == scale => {
                lines
            }
            _ => {
                let lines = most_hint_lines(painter, room);
                self.hint_lines = Some((room, scale, lines));
                lines
            }
        }
    }

    /// The selected row.
    fn current(&self) -> Option<Row> {
        self.tab.rows().get(self.row).copied()
    }

    /// Opens a tab on its first row. The tab that is open stays as it
    /// is.
    fn select_tab(&mut self, tab: Tab) {
        if tab != self.tab {
            self.tab = tab;
            self.row = 0;
            self.value_seats.clear();
        }
    }

    /// Goes `by` tabs forward, backward when negative, and around at
    /// each end.
    fn step_tab(&mut self, by: isize) {
        let count = TABS.len() as isize;
        let at = TABS.iter().position(|tab| *tab == self.tab);
        let next = (at.unwrap_or(0) as isize + by).rem_euclid(count) as usize;
        self.select_tab(TABS[next]);
    }

    /// The tab whose cell a point of the row of tabs is on. The gap
    /// between two cells is shared between them.
    fn tab_at(&self, x: f32, y: f32) -> Option<Tab> {
        let top = self.geometry.tabs_top;
        if !(top..top + TABS_H).contains(&y) {
            return None;
        }
        let half = TAB_GAP / 2.0;
        TABS.iter()
            .zip(self.geometry.cells)
            .find(|(_, (x0, x1))| x1 > x0 && (x0 - half..x1 + half).contains(&x))
            .map(|(tab, _)| *tab)
    }

    /// The place of the row a point is on among the rows of the tab.
    /// None on another part of the panel, under the last row of a tab
    /// shorter than the panel, and while a list is open.
    fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        let (px, _, pw, _) = self.geometry.panel;
        if self.pick.is_some() || x < px || x > px + pw {
            return None;
        }
        let index = ((y - self.geometry.rows_top) / ROW_H).floor();
        let rows = self.tab.rows().len();
        (index >= 0.0 && (index as usize) < rows).then_some(index as usize)
    }

    /// The place of the row under the pointer.
    fn pointed(&self) -> Option<usize> {
        self.pointer.and_then(|(x, y)| self.row_at(x, y))
    }

    /// The colors of the PDF's theme, for its chip.
    fn chip_colors(&mut self) -> Option<theme::Preview> {
        let name = self.pdf().theme.clone();
        if let Some((read, colors)) = &self.chip {
            if *read == name {
                return *colors;
            }
        }
        let colors = theme::find(&self.theme_dirs, &name).map(|theme| theme::Preview::of(&theme));
        self.chip = Some((name, colors));
        colors
    }

    /// What an export renders with: the saved table, or the values
    /// seeded from what the reader is looking at, as the dialog holds
    /// it. With no table the PDF tab so follows a step of the Text tab,
    /// as `Ctrl+P` does.
    fn pdf(&self) -> Cow<'_, ExportSettings> {
        match &self.pdf {
            Some(saved) => Cow::Borrowed(saved),
            None => Cow::Owned(ExportSettings::seeded(
                &self.theme,
                &self.body_family,
                &self.code_family,
                self.body_size,
                self.code_size,
            )),
        }
    }

    /// Changes the PDF's settings and gives them to the window. The
    /// first change keeps the whole table, the seed with it. A step
    /// that changes nothing, a size at its end, keeps nothing.
    fn pdf_change(&mut self, change: impl FnOnce(&mut ExportSettings)) -> OverlayResult {
        let before = self.pdf().into_owned();
        let mut after = before.clone();
        change(&mut after);
        if after == before {
            return OverlayResult::Open;
        }
        self.pdf = Some(after.clone());
        OverlayResult::Apply(Action::SetExport(Box::new(after)))
    }

    /// The name a list row holds: a family or a theme. None for a row
    /// with no list.
    fn listed(&self, row: Row) -> Option<String> {
        match row {
            Row::BodyFont => Some(self.body_family.clone()),
            Row::CodeFont => Some(self.code_family.clone()),
            Row::PdfTheme => Some(self.pdf().theme.clone()),
            Row::PdfBodyFont => Some(self.pdf().body_family.clone()),
            Row::PdfCodeFont => Some(self.pdf().code_family.clone()),
            _ => None,
        }
    }

    /// How many names the list of a row offers.
    fn options(&self, row: Row) -> usize {
        match row {
            Row::PdfTheme => self.themes.as_ref().map_or(0, Vec::len),
            _ if row.is_font() => self.families.len(),
            _ => 0,
        }
    }

    /// A name of the list of a row.
    fn option(&self, row: Row, index: usize) -> Option<&str> {
        match row {
            Row::PdfTheme => {
                let (name, _) = self.themes.as_ref()?.get(index)?;
                Some(name)
            }
            _ if row.is_font() => self.families.get(index).map(String::as_str),
            _ => None,
        }
    }

    fn shown(&self, row: Row) -> Shown {
        match row {
            Row::BodyFont => Shown::Family(self.body_family.clone()),
            Row::CodeFont => Shown::Family(self.code_family.clone()),
            Row::BodySize => Shown::Stepped(format!("{}", self.body_size as i32)),
            Row::CodeSize => Shown::Stepped(format!("{}", self.code_size as i32)),
            Row::InterfaceScale => Shown::Stepped(format!("{}%", ui_scale_label(self.ui_scale))),
            Row::LineNumbers => Shown::Switch(self.line_numbers),
            Row::StatusBar => Shown::Switch(self.status_bar),
            Row::InputMethod => Shown::Switch(self.input_method),
            Row::CopyOnRightClick => Shown::Switch(self.copy_on_right_click),
            Row::TypewriterMode => Shown::Switch(self.typewriter_mode),
            Row::FocusMode => Shown::Stepped(focus::label(self.focus_mode, self.focus_lines)),
            Row::MarkdownSpacing => Shown::Stepped(format!("{}%", self.markdown_spacing)),
            Row::CodeTextSpacing => Shown::Stepped(format!("{}%", self.code_text_spacing)),
            Row::TextWidth => Shown::Stepped(width_label(self.text_width)),
            Row::FrontMatter => Shown::Stepped(self.front_matter.label().to_string()),
            Row::SaveOnFocusLoss => Shown::Switch(self.save_on_focus_loss),
            Row::SaveAfterPause => Shown::Stepped(autosave::pause_label(self.save_after_pause)),
            Row::PdfTheme => Shown::Named(self.pdf().theme.clone()),
            Row::PdfBodyFont => Shown::Family(self.pdf().body_family.clone()),
            Row::PdfBodySize => Shown::Stepped(format!("{:.0}", self.pdf().body_size)),
            Row::PdfCodeFont => Shown::Family(self.pdf().code_family.clone()),
            Row::PdfCodeSize => Shown::Stepped(format!("{:.0}", self.pdf().code_size)),
            Row::PdfLineSpacing => Shown::Stepped(format!("{}%", self.pdf().line_spacing)),
            Row::PdfPage => Shown::Stepped(self.pdf().page.label().to_string()),
            Row::PdfOrientation => Shown::Stepped(self.pdf().orientation.label().to_string()),
            Row::PdfPageNumbers => Shown::Switch(self.pdf().page_numbers),
            Row::PdfFrontMatter => Shown::Stepped(self.pdf().front_matter.label().to_string()),
            Row::PdfJustify => Shown::Switch(self.pdf().justify),
        }
    }

    fn view_change(&self) -> OverlayResult {
        OverlayResult::Apply(Action::SetView {
            body_family: self.body_family.clone(),
            code_family: self.code_family.clone(),
            body_size: self.body_size,
            code_size: self.code_size,
            ui_scale: self.ui_scale,
        })
    }

    /// Opens the list of the selected row, when it is a list row: on
    /// the name the row holds, or on the first one when the list does
    /// not have it. A list with no name does not open.
    fn open_pick(&mut self) {
        let Some(row) = self.current() else {
            return;
        };
        let Some(current) = self.listed(row) else {
            return;
        };
        if row == Row::PdfTheme && self.themes.is_none() {
            self.themes = Some(theme::shelf(&self.theme_dirs));
        }
        let count = self.options(row);
        if count == 0 {
            return;
        }
        let selected = (0..count)
            .find(|&index| self.option(row, index) == Some(current.as_str()))
            .unwrap_or(0);
        self.pick = Some(Pick {
            row,
            selected,
            list: List::default(),
        });
    }

    /// Applies the picked name and closes the list.
    fn choose(&mut self, index: usize) -> OverlayResult {
        let Some(pick) = self.pick.take() else {
            return OverlayResult::Open;
        };
        let Some(name) = self.option(pick.row, index).map(str::to_string) else {
            return OverlayResult::Open;
        };
        match pick.row {
            Row::BodyFont => self.body_family = name,
            Row::CodeFont => self.code_family = name,
            Row::PdfTheme => return self.pdf_change(|pdf| pdf.theme = name),
            Row::PdfBodyFont => return self.pdf_change(|pdf| pdf.body_family = name),
            Row::PdfCodeFont => return self.pdf_change(|pdf| pdf.code_family = name),
            _ => return OverlayResult::Open,
        }
        self.view_change()
    }

    /// An on/off row answers either arrow, Space and Enter the same
    /// way: it flips. None for a row that is not one.
    fn flip(&mut self) -> Option<OverlayResult> {
        let action = match self.current()? {
            Row::LineNumbers => {
                self.line_numbers = !self.line_numbers;
                Action::SetLineNumbers(self.line_numbers)
            }
            Row::StatusBar => {
                self.status_bar = !self.status_bar;
                Action::SetStatusBar(self.status_bar)
            }
            Row::InputMethod => {
                self.input_method = !self.input_method;
                Action::SetInputMethod(self.input_method)
            }
            Row::CopyOnRightClick => {
                self.copy_on_right_click = !self.copy_on_right_click;
                Action::SetCopyOnRightClick(self.copy_on_right_click)
            }
            Row::TypewriterMode => {
                self.typewriter_mode = !self.typewriter_mode;
                Action::SetTypewriterMode(self.typewriter_mode)
            }
            Row::SaveOnFocusLoss => {
                self.save_on_focus_loss = !self.save_on_focus_loss;
                Action::SetSaveOnFocusLoss(self.save_on_focus_loss)
            }
            Row::PdfPageNumbers => {
                return Some(self.pdf_change(|pdf| pdf.page_numbers = !pdf.page_numbers));
            }
            Row::PdfJustify => {
                return Some(self.pdf_change(|pdf| pdf.justify = !pdf.justify));
            }
            Row::BodyFont
            | Row::CodeFont
            | Row::BodySize
            | Row::CodeSize
            | Row::InterfaceScale
            | Row::MarkdownSpacing
            | Row::CodeTextSpacing
            | Row::TextWidth
            | Row::FrontMatter
            | Row::FocusMode
            | Row::SaveAfterPause
            | Row::PdfTheme
            | Row::PdfBodyFont
            | Row::PdfBodySize
            | Row::PdfCodeFont
            | Row::PdfCodeSize
            | Row::PdfLineSpacing
            | Row::PdfPage
            | Row::PdfOrientation
            | Row::PdfFrontMatter => return None,
        };
        Some(OverlayResult::Apply(action))
    }

    fn step_row(&mut self, delta: f32) -> OverlayResult {
        if let Some(flipped) = self.flip() {
            return flipped;
        }
        match self.current() {
            Some(Row::BodySize) => self.body_size = step_size(self.body_size, delta),
            Some(Row::CodeSize) => self.code_size = step_size(self.code_size, delta),
            Some(Row::InterfaceScale) => {
                self.ui_scale = step_ui_scale(self.ui_scale, delta * UI_SCALE_STEP);
            }
            Some(Row::MarkdownSpacing) => {
                self.markdown_spacing = step_spacing(self.markdown_spacing, delta as i32);
                return OverlayResult::Apply(Action::SetMarkdownSpacing(self.markdown_spacing));
            }
            Some(Row::CodeTextSpacing) => {
                self.code_text_spacing = step_spacing(self.code_text_spacing, delta as i32);
                return OverlayResult::Apply(Action::SetCodeTextSpacing(self.code_text_spacing));
            }
            Some(Row::TextWidth) => {
                self.text_width = step_width(self.text_width, self.fits, delta as i32);
                return OverlayResult::Apply(Action::SetTextWidth(self.text_width));
            }
            // The three looks, around at each end.
            Some(Row::FrontMatter) => {
                self.front_matter = self.front_matter.step(delta as i32);
                return OverlayResult::Apply(Action::SetFrontMatter(self.front_matter));
            }
            // Off, then the numbers of `focus::LINES`: the ends hold.
            Some(Row::FocusMode) => {
                (self.focus_mode, self.focus_lines) =
                    focus::step(self.focus_mode, self.focus_lines, delta as i32);
                return OverlayResult::Apply(Action::SetFocusMode {
                    on: self.focus_mode,
                    lines: self.focus_lines,
                });
            }
            // The pause row steps through `autosave::PAUSES`.
            Some(Row::SaveAfterPause) => {
                self.save_after_pause = autosave::step_pause(self.save_after_pause, delta as i32);
                return OverlayResult::Apply(Action::SetSaveAfterPause(self.save_after_pause));
            }
            Some(Row::PdfBodySize) => {
                return self.pdf_change(|pdf| pdf.body_size = step_size(pdf.body_size, delta));
            }
            Some(Row::PdfCodeSize) => {
                return self.pdf_change(|pdf| pdf.code_size = step_size(pdf.code_size, delta));
            }
            Some(Row::PdfLineSpacing) => {
                return self.pdf_change(|pdf| {
                    pdf.line_spacing = step_spacing(pdf.line_spacing, delta as i32);
                });
            }
            // The office sizes then the book sizes, around at each end.
            Some(Row::PdfPage) => {
                return self.pdf_change(|pdf| pdf.page = pdf.page.step(delta as i32));
            }
            Some(Row::PdfOrientation) => {
                return self.pdf_change(|pdf| pdf.orientation = pdf.orientation.turned());
            }
            Some(Row::PdfFrontMatter) => {
                return self.pdf_change(|pdf| {
                    pdf.front_matter = pdf.front_matter.step(delta as i32);
                });
            }
            // A list row changes in its list, and an on/off row has
            // flipped above.
            _ => return OverlayResult::Open,
        }
        self.view_change()
    }

    fn pick_key(&mut self, key: &Key) -> OverlayResult {
        let Some(row) = self.pick.as_ref().map(|pick| pick.row) else {
            return OverlayResult::Open;
        };
        let count = self.options(row);
        let shape = self.shape(row);
        let Some(pick) = self.pick.as_mut() else {
            return OverlayResult::Open;
        };
        match key {
            Key::Named(NamedKey::Escape) => {
                self.pick = None;
            }
            Key::Named(NamedKey::ArrowDown) => {
                pick.selected = (pick.selected + 1).min(count.saturating_sub(1));
                pick.list.show(&shape, pick.selected);
            }
            Key::Named(NamedKey::ArrowUp) => {
                pick.selected = pick.selected.saturating_sub(1);
                pick.list.show(&shape, pick.selected);
            }
            Key::Named(NamedKey::Enter) => {
                let index = pick.selected;
                return self.choose(index);
            }
            _ => {}
        }
        OverlayResult::Open
    }

    /// The names of the list of a row in their groups: the themes light
    /// then dark, the fonts in one group with no label.
    fn shape(&self, row: Row) -> Shape {
        let count = self.options(row);
        match (row, &self.themes) {
            (Row::PdfTheme, Some(themes)) => {
                let light = themes
                    .iter()
                    .take_while(|(_, colors)| !theme::dark_rank(colors))
                    .count();
                Shape::grouped(count, &[(0, "LIGHT"), (light, "DARK")])
            }
            _ => Shape::plain(count),
        }
    }

    /// Places the panel in a window of `w` by `h` and records where
    /// its parts are, for the frame and for the clicks after it.
    /// `hint_lines` is how many lines the keys of the footer take.
    fn seat(&mut self, w: f32, h: f32, hint_lines: usize) {
        let panel_w = PANEL_W.min(w - 40.0);
        let (panel_h, foot) = match &self.pick {
            Some(_) => {
                let foot = parts::keys_footer_h(hint_lines);
                let least = HEADER_H + 4.0 * ROW_H + 2.0 * GAP + foot;
                ((h * 0.7).floor().max(least), foot)
            }
            None => (rows_panel_h(hint_lines), parts::help_footer_h(hint_lines)),
        };
        let center = (((w - panel_w) / 2.0).floor(), ((h - panel_h) / 2.0).floor());
        let (px, py) = self.drag.place(center, panel_w, w, h);
        let tabs_top = py + HEADER_H;
        let foot_top = py + panel_h - foot;
        let list_top = py + HEADER_H;
        self.geometry = Geometry {
            panel: (px, py, panel_w, panel_h),
            center,
            tabs_top,
            cells: parts::cells(px, panel_w),
            rows_top: tabs_top + TABS_H + GAP,
            values_end: px + panel_w - MARGIN - SLOT_W,
            foot_top,
        };
        // The scroll is held here, once the list has its height: the
        // frame, a click and the wheel then read one value. The first
        // frame puts the name the row holds in the middle.
        let Some(row) = self.pick.as_ref().map(|pick| pick.row) else {
            return;
        };
        let shape = self.shape(row);
        let place = (px, list_top, panel_w, foot_top - GAP - list_top);
        if let Some(pick) = self.pick.as_mut() {
            pick.list.seat(&shape, place, Some(pick.selected));
        }
    }

    /// Draws the list of a row: its names in the order of the list, in
    /// their groups, the selected one marked, the one under the pointer
    /// lit, and a dot on the name the row holds.
    fn draw_list(&self, painter: &mut Painter, theme: &Theme, pick: &Pick) {
        let (px, _, panel_w, _) = self.geometry.panel;
        let ui = &theme.ui;
        let (fg, accent) = (ui.overlay_fg, ui.sidebar_dir);
        let shape = self.shape(pick.row);
        let pointed = pick.list.pointed(&shape);
        let held = self.listed(pick.row);
        let dot_x = px + panel_w - MARGIN - DOT_SLOT;
        let current_color = parts::current_text(accent, fg, ui.overlay_bg);
        pick.list
            .paint(painter, theme, &shape, |painter, index, ry| {
                let Some(name) = self.option(pick.row, index) else {
                    return;
                };
                let selected = index == pick.selected;
                if selected {
                    parts::pill(painter, px, ry, panel_w, Pill::Current(accent));
                } else if pointed == Some(index) {
                    parts::pill(painter, px, ry, panel_w, Pill::Pointed(fg));
                }
                // A family is drawn in itself, as its own preview. A theme
                // is drawn after its chip, and the names of a list of themes
                // start at one place, with or without a chip.
                let (name_x, family) = if pick.row.is_font() {
                    (px + MARGIN, name)
                } else {
                    let colors = self.themes.as_ref().and_then(|themes| themes.get(index));
                    if let Some((_, Some(colors))) = colors {
                        parts::theme_chip(painter, theme, px + MARGIN, ry, *colors);
                    }
                    (px + MARGIN + parts::CHIP_ROOM, BODY_FAMILY)
                };
                let text = parts::truncated(painter, name, family, dot_x - name_x);
                let color = if selected { current_color } else { fg };
                draw_value(painter, name_x, ry, &text, family, color);
                if held.as_deref() == Some(name) {
                    let cx = dot_x + DOT_SLOT / 2.0;
                    painter.disc(cx, ry + ROW_H / 2.0, DOT_R, accent);
                }
            });
    }

    /// Draws the tabs, the rows of the open one and the help text of the
    /// selected row. The width each row gave its value is kept for the
    /// clicks.
    fn draw_rows(&mut self, painter: &mut Painter, theme: &Theme) {
        let Geometry {
            panel: (px, _, panel_w, _),
            tabs_top,
            cells,
            rows_top,
            values_end,
            foot_top,
            ..
        } = self.geometry;
        let ui = &theme.ui;
        let (fg, accent) = (ui.overlay_fg, ui.sidebar_dir);
        let current_color = parts::current_text(accent, fg, ui.overlay_bg);
        for (tab, cell) in TABS.iter().zip(cells) {
            let active = *tab == self.tab;
            parts::tab(painter, tab.label(), cell, tabs_top, active, fg, accent);
        }
        let pointed = self.pointed();
        self.value_seats.clear();
        for (index, row) in self.tab.rows().iter().enumerate() {
            let ry = rows_top + index as f32 * ROW_H;
            let current = index == self.row;
            if current {
                parts::pill(painter, px, ry, panel_w, Pill::Current(accent));
            } else if pointed == Some(index) {
                parts::pill(painter, px, ry, panel_w, Pill::Pointed(fg));
            }
            let label_x = px + MARGIN;
            let label_color = if current { current_color } else { fg };
            let label_w = painter.text(
                label_x,
                ry + parts::ROW_TEXT_Y,
                row.label(),
                BODY_FAMILY,
                parts::TEXT,
                400,
                label_color,
            );
            let color = if current { fg } else { with_alpha(fg, 0.8) };
            let arrows = current || pointed == Some(index);
            // The label is whole, and the value has what is left of the
            // row, less the room of the left arrow.
            let room = values_end - (label_x + label_w) - 2.0 * ARROW_GAP;
            let width = match self.shown(*row) {
                Shown::Switch(on) => {
                    let right = px + panel_w - MARGIN;
                    parts::switch(painter, theme, right, ry, on);
                    parts::SWITCH_W
                }
                Shown::Family(name) => {
                    let text = parts::truncated(painter, &name, &name, room);
                    let text_w = painter.measure(&text, &name, parts::TEXT, 400);
                    draw_value(painter, values_end - text_w, ry, &text, &name, color);
                    text_w
                }
                Shown::Named(name) => {
                    let chip = self.chip_colors();
                    let chip_w = chip.map_or(0.0, |_| parts::CHIP_ROOM);
                    let text = parts::truncated(painter, &name, BODY_FAMILY, room - chip_w);
                    let text_w = painter.measure(&text, BODY_FAMILY, parts::TEXT, 400);
                    let left = values_end - text_w - chip_w;
                    if let Some(colors) = chip {
                        parts::theme_chip(painter, theme, left, ry, colors);
                    }
                    draw_value(painter, left + chip_w, ry, &text, BODY_FAMILY, color);
                    text_w + chip_w
                }
                Shown::Stepped(value) => {
                    let text_w = painter.measure(&value, BODY_FAMILY, parts::TEXT, 400);
                    draw_value(painter, values_end - text_w, ry, &value, BODY_FAMILY, color);
                    if arrows {
                        let left = values_end - text_w - ARROW_GAP;
                        parts::arrow(painter, theme, left, ry, true);
                        parts::arrow(painter, theme, values_end + ARROW_GAP, ry, false);
                    }
                    text_w
                }
            };
            if arrows && row.is_list() {
                parts::arrow(painter, theme, values_end + ARROW_GAP, ry, false);
            }
            self.value_seats.push(ValueSeat::of(painter, *row, width));
        }
        if let Some(row) = self.current() {
            let room = panel_w - 2.0 * MARGIN;
            parts::help_line(painter, px, foot_top, room, row.applies_to(), fg);
        }
    }

    /// The state of the selected row when it has two, for the footer.
    fn current_state(&self) -> Option<bool> {
        match self.shown(self.current()?) {
            Shown::Switch(on) => Some(on),
            _ => None,
        }
    }
}

/// Draws a value of a row in its own face, on the baseline of the
/// label.
fn draw_value(painter: &mut Painter, x: f32, ry: f32, text: &str, family: &str, color: Rgba) {
    let (_, label) = painter.cap_bounds(BODY_FAMILY, parts::TEXT, 400);
    let (_, value) = painter.cap_bounds(family, parts::TEXT, 400);
    let top = ry + parts::ROW_TEXT_Y + label - value;
    painter.text(x, top, text, family, parts::TEXT, 400, color);
}

impl Overlay for Settings {
    fn draw(&mut self, painter: &mut Painter, theme: &Theme, _caret_lit: bool) {
        let (w, h) = (painter.width(), painter.height());
        let room = PANEL_W.min(w - 40.0) - 2.0 * MARGIN;
        let lines = match &self.pick {
            Some(_) => parts::hint_lines(painter, &PICK_HINTS, room),
            None => self.footer_lines(painter, room),
        };
        self.seat(w, h, lines);
        let Geometry {
            panel: (px, py, panel_w, _),
            foot_top,
            ..
        } = self.geometry;
        let fg = theme.ui.overlay_fg;
        parts::frame(painter, theme, self.geometry.panel);
        parts::rule(painter, theme, px, foot_top, panel_w);
        match &self.pick {
            Some(pick) => {
                self.draw_list(painter, theme, pick);
                parts::title(painter, theme, px, py, pick.row.label());
                parts::keys_footer(painter, px, foot_top, room, &PICK_HINTS, fg);
            }
            None => {
                parts::title(painter, theme, px, py, "Settings");
                self.draw_rows(painter, theme);
                if let Some(row) = self.current() {
                    let hints = row.hints(self.current_state());
                    parts::help_keys(painter, px, foot_top, room, &hints, fg);
                }
            }
        }
    }

    fn key(&mut self, key: &Key, ctrl: bool, shift: bool) -> OverlayResult {
        if ctrl {
            return OverlayResult::Open;
        }
        if self.pick.is_some() {
            return self.pick_key(key);
        }
        let last = self.tab.rows().len().saturating_sub(1);
        match key {
            Key::Named(NamedKey::Escape) => return OverlayResult::Close,
            Key::Named(NamedKey::Tab) => self.step_tab(if shift { -1 } else { 1 }),
            Key::Named(NamedKey::ArrowDown) => self.row = (self.row + 1).min(last),
            Key::Named(NamedKey::ArrowUp) => self.row = self.row.saturating_sub(1),
            Key::Named(NamedKey::Enter) if self.current().is_some_and(Row::is_list) => {
                self.open_pick();
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                if let Some(flipped) = self.flip() {
                    return flipped;
                }
            }
            Key::Named(NamedKey::ArrowRight) => return self.step_row(1.0),
            Key::Named(NamedKey::ArrowLeft) => return self.step_row(-1.0),
            _ => {}
        }
        OverlayResult::Open
    }

    fn click(&mut self, x: f32, y: f32) -> OverlayResult {
        let (px, py, pw, ph) = self.geometry.panel;
        if x < px || x > px + pw || y < py || y > py + ph {
            return OverlayResult::Close;
        }
        if y < py + HEADER_H {
            self.drag.press(x, y, px, py);
            return OverlayResult::Open;
        }
        if let Some(row) = self.pick.as_ref().map(|pick| pick.row) {
            // The footer under the list is no row: the rows scrolled out
            // of sight lie under it. The strip of the scrollbar takes the
            // thumb.
            let shape = self.shape(row);
            let Some(pick) = self.pick.as_mut() else {
                return OverlayResult::Open;
            };
            if pick.list.press(x, y) {
                return OverlayResult::Open;
            }
            return match pick.list.row_at(&shape, x, y) {
                Some(index) => self.choose(index),
                None => OverlayResult::Open,
            };
        }
        if let Some(tab) = self.tab_at(x, y) {
            self.select_tab(tab);
            return OverlayResult::Open;
        }
        let Some(index) = self.row_at(x, y) else {
            return OverlayResult::Open;
        };
        self.row = index;
        let row = self.tab.rows()[index];
        let seat = self.value_seats.get(index).copied().unwrap_or_default();
        let end = self.geometry.values_end;
        // Left of its value a row is selected, and nothing else.
        let value = match self.shown(row) {
            Shown::Switch(_) => px + pw - MARGIN - parts::SWITCH_W - CLICK_AIR,
            Shown::Stepped(_) => end - seat.reach,
            Shown::Family(_) | Shown::Named(_) => end - seat.width - CLICK_AIR,
        };
        if x < value {
            return OverlayResult::Open;
        }
        if row.is_list() {
            self.open_pick();
            return OverlayResult::Open;
        }
        // The left half of a value and what is left of it step down.
        let down = x < end - seat.width / 2.0;
        self.step_row(if down { -1.0 } else { 1.0 })
    }

    fn drag(&mut self, x: f32, y: f32) -> OverlayResult {
        let held = self.pick.as_mut().is_some_and(|pick| pick.list.drag(y));
        if !held {
            self.drag.to(x, y, self.geometry.center);
        }
        OverlayResult::Open
    }

    fn release(&mut self) {
        if let Some(pick) = self.pick.as_mut() {
            pick.list.release();
        }
        self.drag.release();
    }

    fn point(&mut self, at: Option<(f32, f32)>) -> bool {
        let before = self.pointed();
        self.pointer = at;
        let shape = self.pick.as_ref().map(|pick| self.shape(pick.row));
        let listed = match (self.pick.as_mut(), shape) {
            (Some(pick), Some(shape)) => pick.list.point(&shape, at),
            _ => false,
        };
        listed || self.pointed() != before
    }

    fn scroll(&mut self, lines: f32) -> OverlayResult {
        if let Some(pick) = self.pick.as_mut() {
            pick.list.scroll_by(lines * ROW_H);
        }
        OverlayResult::Open
    }

    fn bar_hides_at(&self) -> Option<std::time::Instant> {
        self.pick.as_ref()?.list.bar_hides_at()
    }

    fn end_bar_time(&mut self, now: std::time::Instant) -> bool {
        self.pick
            .as_mut()
            .is_some_and(|pick| pick.list.end_bar_time(now))
    }

    fn column_fits(&mut self, chars: f32) {
        self.fits = chars;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{Orientation, PageSize};
    use crate::style::fonts::FontStore;
    use crate::style::theme::Rgba;
    use crate::ui::overlay::Action;
    use tiny_skia::Pixmap;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn zoom_steps_and_clamps() {
        assert!(near(step_zoom(1.0, ZOOM_STEP), 1.1));
        assert!(near(step_zoom(2.95, ZOOM_STEP), 3.0));
        assert!(near(step_zoom(0.55, -ZOOM_STEP), 0.5));
        assert!(near(step_zoom(3.0, ZOOM_STEP), 3.0));
    }

    #[test]
    fn size_steps_and_clamps() {
        assert!(near(step_size(22.0, 1.0), 23.0));
        assert!(near(step_size(32.0, 1.0), 32.0));
        assert!(near(step_size(8.0, -1.0), 8.0));
    }

    fn values() -> Values {
        Values {
            body_family: "DejaVu Sans".to_string(),
            code_family: "Courier Prime".to_string(),
            body_size: 22.0,
            code_size: 20.0,
            ui_scale: 1.0,
            line_numbers: false,
            status_bar: false,
            input_method: false,
            copy_on_right_click: false,
            typewriter_mode: false,
            focus_mode: false,
            focus_lines: 3,
            save_on_focus_loss: false,
            save_after_pause: 0,
            markdown_spacing: 100,
            code_text_spacing: 100,
            text_width: None,
            front_matter: FrontMatterLook::Table,
            theme: "dracula".to_string(),
            pdf: None,
            theme_dirs: Vec::new(),
            // A page 1920 wide in the code face at 20: 1612.8 px of
            // text, 11.99 px a character.
            fits: 134.0,
        }
    }

    const PAPER: Rgba = Rgba {
        r: 250,
        g: 240,
        b: 230,
        a: 255,
    };
    const INK: Rgba = Rgba {
        r: 20,
        g: 40,
        b: 160,
        a: 255,
    };

    /// The themes the list of the PDF's theme row offers in the tests:
    /// one with its two colors, and three whose file gave none.
    fn themes() -> Vec<theme::Choice> {
        vec![
            (
                "paper".to_string(),
                Some(theme::Preview {
                    background: PAPER,
                    foreground: INK,
                    heading: INK,
                }),
            ),
            ("black-and-white".to_string(), None),
            ("dracula".to_string(), None),
            ("nord".to_string(), None),
        ]
    }

    fn families() -> Vec<String> {
        vec![
            "Courier Prime".to_string(),
            "DejaVu Sans".to_string(),
            "Other Font".to_string(),
        ]
    }

    /// The dialog on a settings file with no export table.
    fn settings() -> Settings {
        let mut s = Settings::new(families(), values());
        s.themes = Some(themes());
        s
    }

    /// A saved export table.
    fn table() -> ExportSettings {
        ExportSettings {
            theme: "nord".to_string(),
            body_size: 11.0,
            code_size: 9.0,
            ..ExportSettings::default()
        }
    }

    /// The dialog on a settings file with the table of `table`.
    fn settings_with_table() -> Settings {
        let mut s = Settings::new(
            families(),
            Values {
                pdf: Some(table()),
                ..values()
            },
        );
        s.themes = Some(themes());
        s
    }

    /// What an export renders with under some values of the dialog: the
    /// saved table, or the seed.
    fn pdf_of(values: &Values) -> ExportSettings {
        values.pdf.clone().unwrap_or_else(|| {
            ExportSettings::seeded(
                &values.theme,
                &values.body_family,
                &values.code_family,
                values.body_size,
                values.code_size,
            )
        })
    }

    fn press(s: &mut Settings, key: NamedKey) -> OverlayResult {
        s.key(&Key::Named(key), false, false)
    }

    fn shift_tab(s: &mut Settings) -> OverlayResult {
        s.key(&Key::Named(NamedKey::Tab), false, true)
    }

    /// Goes to a row with the keys: Tab to its tab, then Down to it.
    fn select(s: &mut Settings, row: Row) {
        for _ in 0..TABS.len() {
            if s.tab.rows().contains(&row) {
                break;
            }
            press(s, NamedKey::Tab);
        }
        for _ in 0..most_rows() {
            press(s, NamedKey::ArrowUp);
        }
        let place = s.tab.rows().iter().position(|r| *r == row);
        for _ in 0..place.expect("a row of a tab") {
            press(s, NamedKey::ArrowDown);
        }
        assert_eq!(s.current(), Some(row));
    }

    /// Places the dialog in a window of 1000 by 600, as a frame does
    /// before a click.
    fn seated(s: &mut Settings) {
        s.seat(1000.0, 600.0, 1);
    }

    /// The values the dialog holds.
    fn held(s: &Settings) -> Values {
        Values {
            body_family: s.body_family.clone(),
            code_family: s.code_family.clone(),
            body_size: s.body_size,
            code_size: s.code_size,
            ui_scale: s.ui_scale,
            line_numbers: s.line_numbers,
            status_bar: s.status_bar,
            input_method: s.input_method,
            copy_on_right_click: s.copy_on_right_click,
            typewriter_mode: s.typewriter_mode,
            focus_mode: s.focus_mode,
            focus_lines: s.focus_lines,
            save_on_focus_loss: s.save_on_focus_loss,
            save_after_pause: s.save_after_pause,
            markdown_spacing: s.markdown_spacing,
            code_text_spacing: s.code_text_spacing,
            text_width: s.text_width,
            front_matter: s.front_matter,
            theme: s.theme.clone(),
            pdf: s.pdf.clone(),
            theme_dirs: s.theme_dirs.clone(),
            fits: s.fits,
        }
    }

    /// The rows whose value differs between two states of the dialog.
    /// A row of the PDF tab is compared on the table the dialog keeps:
    /// with none kept the tab shows the seed, which a step of the Text
    /// tab moves and no PDF row has set.
    fn changed(before: &Values, s: &Settings) -> Vec<Row> {
        let now = held(s);
        let mut pairs = vec![
            (Row::BodyFont, before.body_family != now.body_family),
            (Row::CodeFont, before.code_family != now.code_family),
            (Row::BodySize, before.body_size != now.body_size),
            (Row::CodeSize, before.code_size != now.code_size),
            (Row::InterfaceScale, before.ui_scale != now.ui_scale),
            (Row::LineNumbers, before.line_numbers != now.line_numbers),
            (Row::StatusBar, before.status_bar != now.status_bar),
            (Row::InputMethod, before.input_method != now.input_method),
            (
                Row::CopyOnRightClick,
                before.copy_on_right_click != now.copy_on_right_click,
            ),
            (
                Row::TypewriterMode,
                before.typewriter_mode != now.typewriter_mode,
            ),
            (
                Row::FocusMode,
                (before.focus_mode, before.focus_lines) != (now.focus_mode, now.focus_lines),
            ),
            (
                Row::SaveOnFocusLoss,
                before.save_on_focus_loss != now.save_on_focus_loss,
            ),
            (
                Row::SaveAfterPause,
                before.save_after_pause != now.save_after_pause,
            ),
            (
                Row::MarkdownSpacing,
                before.markdown_spacing != now.markdown_spacing,
            ),
            (
                Row::CodeTextSpacing,
                before.code_text_spacing != now.code_text_spacing,
            ),
            (Row::TextWidth, before.text_width != now.text_width),
            (Row::FrontMatter, before.front_matter != now.front_matter),
        ];
        if let Some(pdf) = &now.pdf {
            let was = pdf_of(before);
            pairs.extend([
                (Row::PdfTheme, was.theme != pdf.theme),
                (Row::PdfBodyFont, was.body_family != pdf.body_family),
                (Row::PdfBodySize, was.body_size != pdf.body_size),
                (Row::PdfCodeFont, was.code_family != pdf.code_family),
                (Row::PdfCodeSize, was.code_size != pdf.code_size),
                (Row::PdfLineSpacing, was.line_spacing != pdf.line_spacing),
                (Row::PdfPage, was.page != pdf.page),
                (Row::PdfOrientation, was.orientation != pdf.orientation),
                (Row::PdfPageNumbers, was.page_numbers != pdf.page_numbers),
                (Row::PdfFrontMatter, was.front_matter != pdf.front_matter),
                (Row::PdfJustify, was.justify != pdf.justify),
            ]);
        }
        pairs
            .into_iter()
            .filter(|(_, differs)| *differs)
            .map(|(row, _)| row)
            .collect()
    }

    /// Whether an action is one the row gives, with the value the
    /// dialog now holds.
    fn action_of(row: Row, action: &Action, s: &Settings) -> bool {
        match (row, action) {
            (
                Row::BodyFont | Row::CodeFont | Row::BodySize | Row::CodeSize | Row::InterfaceScale,
                Action::SetView {
                    body_family,
                    code_family,
                    body_size,
                    code_size,
                    ui_scale,
                },
            ) => {
                *body_family == s.body_family
                    && *code_family == s.code_family
                    && *body_size == s.body_size
                    && *code_size == s.code_size
                    && *ui_scale == s.ui_scale
            }
            (Row::LineNumbers, Action::SetLineNumbers(on)) => *on == s.line_numbers,
            (Row::StatusBar, Action::SetStatusBar(on)) => *on == s.status_bar,
            (Row::InputMethod, Action::SetInputMethod(on)) => *on == s.input_method,
            (Row::CopyOnRightClick, Action::SetCopyOnRightClick(on)) => {
                *on == s.copy_on_right_click
            }
            (Row::TypewriterMode, Action::SetTypewriterMode(on)) => *on == s.typewriter_mode,
            (Row::FocusMode, Action::SetFocusMode { on, lines }) => {
                (*on, *lines) == (s.focus_mode, s.focus_lines)
            }
            (Row::SaveOnFocusLoss, Action::SetSaveOnFocusLoss(on)) => *on == s.save_on_focus_loss,
            (Row::SaveAfterPause, Action::SetSaveAfterPause(seconds)) => {
                *seconds == s.save_after_pause
            }
            (Row::MarkdownSpacing, Action::SetMarkdownSpacing(percent)) => {
                *percent == s.markdown_spacing
            }
            (Row::CodeTextSpacing, Action::SetCodeTextSpacing(percent)) => {
                *percent == s.code_text_spacing
            }
            (Row::TextWidth, Action::SetTextWidth(chars)) => *chars == s.text_width,
            (Row::FrontMatter, Action::SetFrontMatter(look)) => *look == s.front_matter,
            // A row of the PDF tab gives the table the dialog keeps.
            (row, Action::SetExport(pdf)) if Tab::Pdf.rows().contains(&row) => {
                s.pdf.as_ref() == Some(&**pdf)
            }
            _ => false,
        }
    }

    /// General has what is not about the text: the window, typing, the
    /// editor's saves. Text has how the text looks on the screen. PDF
    /// has what an export renders with, and no row that exports.
    #[test]
    fn the_dialog_has_three_tabs_general_text_then_pdf() {
        let tabs: Vec<(&str, Vec<&str>)> = TABS
            .iter()
            .map(|tab| {
                let rows = tab.rows().iter().map(|row| row.label()).collect();
                (tab.label(), rows)
            })
            .collect();
        assert_eq!(
            tabs,
            [
                (
                    "General",
                    vec![
                        "Interface scale",
                        "Status bar",
                        "Input method",
                        "Copy on right click",
                        "Typewriter mode",
                        "Focus mode",
                        "Save on focus loss",
                        "Save after a pause",
                    ]
                ),
                (
                    "Text",
                    vec![
                        "Body font",
                        "Code font",
                        "Body size",
                        "Code size",
                        "Markdown spacing",
                        "Plain text spacing",
                        "Text width",
                        "Line numbers",
                        "Front matter",
                    ]
                ),
                (
                    "PDF",
                    vec![
                        "Theme",
                        "Body font",
                        "Body size",
                        "Code font",
                        "Code size",
                        "Line spacing",
                        "Page",
                        "Orientation",
                        "Page numbers",
                        "Front matter",
                        "Justify",
                    ]
                ),
            ]
        );
    }

    #[test]
    fn the_dialog_opens_on_the_first_tab_and_its_first_row() {
        let s = settings();
        assert_eq!(s.tab, Tab::General);
        assert_eq!(s.current(), Some(Row::InterfaceScale));
        assert!(s.pick.is_none());
    }

    #[test]
    fn tab_goes_to_the_next_tab_and_shift_tab_to_the_previous_and_both_wrap() {
        let mut s = settings();
        let mut seen = Vec::new();
        for _ in 0..3 {
            assert!(matches!(press(&mut s, NamedKey::Tab), OverlayResult::Open));
            seen.push(s.tab);
        }
        assert_eq!(seen, [Tab::Text, Tab::Pdf, Tab::General], "Tab");
        let mut back = Vec::new();
        for _ in 0..3 {
            assert!(matches!(shift_tab(&mut s), OverlayResult::Open));
            back.push(s.tab);
        }
        assert_eq!(back, [Tab::Pdf, Tab::Text, Tab::General], "Shift+Tab");
    }

    /// The keys stop on each tab, and each tab has a row.
    #[test]
    fn each_tab_has_a_row_and_the_keys_stop_on_it() {
        let mut s = settings();
        let mut seen = Vec::new();
        for _ in 0..2 * TABS.len() {
            press(&mut s, NamedKey::Tab);
            assert!(s.current().is_some(), "{:?} has a row", s.tab);
            seen.push(s.tab);
        }
        for tab in TABS {
            assert!(seen.contains(&tab), "{tab:?}");
        }
        for _ in 0..2 * TABS.len() {
            shift_tab(&mut s);
            assert!(s.current().is_some(), "{:?} has a row", s.tab);
        }
    }

    #[test]
    fn a_tab_opens_on_its_first_row() {
        let mut s = settings();
        press(&mut s, NamedKey::ArrowDown);
        press(&mut s, NamedKey::ArrowDown);
        assert_eq!(s.row, 2);
        press(&mut s, NamedKey::Tab);
        assert_ne!(s.tab, Tab::General);
        assert_eq!(s.current(), s.tab.rows().first().copied());
        press(&mut s, NamedKey::ArrowDown);
        shift_tab(&mut s);
        assert_eq!(s.current(), Some(Row::InterfaceScale));
    }

    #[test]
    fn down_stops_at_the_last_row_of_the_tab_and_up_at_the_first() {
        let mut s = settings();
        for tab in TABS {
            assert_eq!(s.tab, tab);
            for _ in 0..20 {
                press(&mut s, NamedKey::ArrowDown);
            }
            assert_eq!(s.current(), tab.rows().last().copied(), "{tab:?}");
            for _ in 0..20 {
                press(&mut s, NamedKey::ArrowUp);
            }
            assert_eq!(s.current(), tab.rows().first().copied(), "{tab:?}");
            press(&mut s, NamedKey::Tab);
        }
    }

    #[test]
    fn each_row_is_in_one_tab() {
        let mut seen: Vec<Row> = Vec::new();
        for tab in TABS {
            for row in tab.rows() {
                assert!(!seen.contains(row), "{row:?} is in two tabs");
                seen.push(*row);
            }
        }
    }

    /// The recipes that open the dialog count the rows with Down:
    /// twice for "Input method" (`419-setting.sh`), three times for
    /// "Copy on right click" (`492-right.sh`), and `Tab` then four
    /// times for "Markdown spacing", five times for "Plain text
    /// spacing" (`497-spacing.sh`), six times for "Text width"
    /// (`487-width.sh`), eight times for "Front matter"
    /// (`506-front.sh`), and `Tab` twice then twice for the PDF's
    /// "Body size", five times for its "Line spacing", six times for
    /// its "Page", nine times for its "Front matter" and ten times for
    /// its "Justify" (`513-pdf-tab.sh`, `502-pdf-spacing.sh`,
    /// `506-front.sh`).
    #[test]
    fn the_rows_are_where_the_recipes_count_them() {
        assert_eq!(TABS[2], Tab::Pdf);
        let pdf = Tab::Pdf.rows();
        assert_eq!(pdf.first(), Some(&Row::PdfTheme));
        assert_eq!(pdf.get(2), Some(&Row::PdfBodySize));
        assert_eq!(pdf.get(5), Some(&Row::PdfLineSpacing));
        assert_eq!(pdf.get(6), Some(&Row::PdfPage));
        assert_eq!(pdf.get(9), Some(&Row::PdfFrontMatter));
        assert_eq!(pdf.get(10), Some(&Row::PdfJustify));
        let general = Tab::General.rows();
        assert_eq!(general.get(2), Some(&Row::InputMethod));
        assert_eq!(general.get(3), Some(&Row::CopyOnRightClick));
        assert_eq!(general.get(4), Some(&Row::TypewriterMode));
        assert_eq!(general.get(5), Some(&Row::FocusMode));
        assert_eq!(TABS[1], Tab::Text);
        assert_eq!(Tab::Text.rows().first(), Some(&Row::BodyFont));
        assert_eq!(Tab::Text.rows().get(4), Some(&Row::MarkdownSpacing));
        assert_eq!(Tab::Text.rows().get(5), Some(&Row::CodeTextSpacing));
        assert_eq!(Tab::Text.rows().get(6), Some(&Row::TextWidth));
        assert_eq!(Tab::Text.rows().get(8), Some(&Row::FrontMatter));
    }

    /// The row "Front matter" has three looks, and either arrow goes
    /// around them.
    #[test]
    fn the_front_matter_row_goes_around_its_three_looks() {
        let mut s = settings();
        select(&mut s, Row::FrontMatter);
        assert!(matches!(s.shown(Row::FrontMatter), Shown::Stepped(text) if text == "Table"));
        let mut seen = Vec::new();
        for key in [
            NamedKey::ArrowRight,
            NamedKey::ArrowRight,
            NamedKey::ArrowRight,
            NamedKey::ArrowLeft,
        ] {
            let OverlayResult::Apply(Action::SetFrontMatter(look)) = press(&mut s, key) else {
                panic!("the row applies its look");
            };
            seen.push(look.name());
        }
        assert_eq!(seen, ["text", "hidden", "table", "hidden"]);
        assert!(matches!(s.shown(Row::FrontMatter), Shown::Stepped(text) if text == "Hidden"));
        assert_eq!(
            Row::FrontMatter.applies_to(),
            "The keys at the top of a markdown page"
        );
    }

    #[test]
    fn the_autosave_rows_are_last_in_the_general_tab() {
        let rows = Tab::General.rows();
        assert_eq!(
            rows[rows.len().saturating_sub(2)..],
            [Row::SaveOnFocusLoss, Row::SaveAfterPause]
        );
    }

    /// The right arrow on a row changes the setting the row names and
    /// no other, and the action says so. A font row leaves the arrows.
    /// The text width opens at `max`, its widest: its left arrow is the
    /// one that moves it.
    #[test]
    fn the_right_arrow_changes_the_setting_of_its_row_alone() {
        for tab in TABS {
            for &row in tab.rows() {
                let mut s = settings();
                select(&mut s, row);
                let before = held(&s);
                let key = match row {
                    Row::TextWidth => NamedKey::ArrowLeft,
                    _ => NamedKey::ArrowRight,
                };
                let result = press(&mut s, key);
                if row.is_list() {
                    assert!(matches!(result, OverlayResult::Open), "{row:?}");
                    assert!(changed(&before, &s).is_empty(), "{row:?}");
                    continue;
                }
                assert_eq!(changed(&before, &s), [row]);
                let OverlayResult::Apply(action) = result else {
                    panic!("{row:?} gives an action");
                };
                assert!(action_of(row, &action, &s), "{row:?}");
            }
        }
    }

    /// Enter on a font row opens the list of families under the row's
    /// name, and the family chosen there is the row's.
    #[test]
    fn a_font_row_opens_its_list_and_sets_its_family() {
        for row in [
            Row::BodyFont,
            Row::CodeFont,
            Row::PdfBodyFont,
            Row::PdfCodeFont,
        ] {
            let mut s = settings();
            select(&mut s, row);
            let before = held(&s);
            press(&mut s, NamedKey::Enter);
            let pick = s.pick.as_ref().expect("the font list is open");
            assert_eq!(pick.row, row);
            assert_eq!(s.families[pick.selected], s.listed(row).unwrap());
            // Tab is the list's key while it is open, and it does nothing.
            press(&mut s, NamedKey::Tab);
            assert!(s.pick.is_some());
            assert_eq!(s.current(), Some(row));
            for _ in 0..5 {
                press(&mut s, NamedKey::ArrowDown);
            }
            let result = press(&mut s, NamedKey::Enter);
            let OverlayResult::Apply(action) = result else {
                panic!("{row:?} gives a view change");
            };
            assert!(s.pick.is_none());
            assert_eq!(changed(&before, &s), [row]);
            assert_eq!(s.listed(row).as_deref(), Some("Other Font"));
            assert!(action_of(row, &action, &s), "{row:?}");
        }
    }

    /// With no export table the PDF tab shows what `Ctrl+P` would use:
    /// the seed from the reading values, which follows a step of the
    /// Text tab. The first step of a PDF row keeps the whole table,
    /// the seed with it, and the Text tab then moves it no more.
    #[test]
    fn the_pdf_tab_follows_the_reading_values_until_a_first_step() {
        let seed =
            |body| ExportSettings::seeded("dracula", "DejaVu Sans", "Courier Prime", body, 20.0);
        let mut s = settings();
        assert!(s.pdf.is_none());
        assert_eq!(*s.pdf(), seed(22.0));
        assert!(s.pdf().justify, "justified at install");
        select(&mut s, Row::BodySize);
        press(&mut s, NamedKey::ArrowRight);
        assert!(s.pdf.is_none(), "a step of the Text tab keeps no table");
        assert!(matches!(s.shown(Row::PdfBodySize), Shown::Stepped(text) if text == "23"));
        select(&mut s, Row::PdfPage);
        let OverlayResult::Apply(Action::SetExport(pdf)) = press(&mut s, NamedKey::ArrowRight)
        else {
            panic!("the row gives the table");
        };
        let kept = ExportSettings {
            page: PageSize::Letter,
            ..seed(23.0)
        };
        assert_eq!(*pdf, kept, "the step, and the seed with it");
        assert_eq!(s.pdf.as_ref(), Some(&kept));
        select(&mut s, Row::BodySize);
        press(&mut s, NamedKey::ArrowLeft);
        assert_eq!(s.body_size, 22.0);
        assert!(
            matches!(s.shown(Row::PdfBodySize), Shown::Stepped(text) if text == "23"),
            "the table no longer follows"
        );
    }

    /// The PDF tab opens on the saved table, whatever the reading
    /// values are.
    #[test]
    fn the_pdf_tab_opens_on_the_saved_table() {
        let s = settings_with_table();
        assert_eq!(*s.pdf(), table());
        assert!(matches!(s.shown(Row::PdfTheme), Shown::Named(name) if name == "nord"));
        assert!(matches!(s.shown(Row::PdfBodySize), Shown::Stepped(text) if text == "11"));
        assert!(matches!(s.shown(Row::BodySize), Shown::Stepped(text) if text == "22"));
        assert!(matches!(s.shown(Row::PdfPage), Shown::Stepped(text) if text == "A4"));
        assert!(matches!(s.shown(Row::PdfOrientation), Shown::Stepped(text) if text == "Portrait"));
        assert!(matches!(s.shown(Row::PdfJustify), Shown::Switch(true)));
    }

    /// A step that changes nothing gives no action and keeps no table:
    /// a size at its end, and the theme the row already holds chosen
    /// again in its list.
    #[test]
    fn a_step_of_a_pdf_row_that_changes_nothing_keeps_no_table() {
        let mut s = settings();
        s.body_size = SIZE_MAX;
        select(&mut s, Row::PdfBodySize);
        assert!(matches!(
            press(&mut s, NamedKey::ArrowRight),
            OverlayResult::Open
        ));
        assert!(s.pdf.is_none());
        select(&mut s, Row::PdfTheme);
        press(&mut s, NamedKey::Enter);
        assert!(s.pick.is_some(), "the list of themes is open");
        assert!(matches!(
            press(&mut s, NamedKey::Enter),
            OverlayResult::Open
        ));
        assert!(s.pick.is_none());
        assert!(s.pdf.is_none());
        // With a table, a step at an end leaves it as it is.
        let mut s = settings_with_table();
        select(&mut s, Row::PdfLineSpacing);
        for _ in 0..12 {
            press(&mut s, NamedKey::ArrowRight);
        }
        assert_eq!(s.pdf().line_spacing, SPACING_MAX);
        let before = s.pdf.clone();
        assert!(matches!(
            press(&mut s, NamedKey::ArrowRight),
            OverlayResult::Open
        ));
        assert_eq!(s.pdf, before);
    }

    /// The step of a PDF row: its value in the table it gives.
    fn pdf_step(s: &mut Settings, key: NamedKey) -> ExportSettings {
        match press(s, key) {
            OverlayResult::Apply(Action::SetExport(pdf)) => *pdf,
            _ => panic!("{key:?} gives the table"),
        }
    }

    /// The two sizes of the PDF step by one between 8 and 32.
    #[test]
    fn the_sizes_of_the_pdf_step_by_one_within_their_range() {
        let mut s = settings_with_table();
        select(&mut s, Row::PdfBodySize);
        assert_eq!(pdf_step(&mut s, NamedKey::ArrowLeft).body_size, 10.0);
        for _ in 0..40 {
            press(&mut s, NamedKey::ArrowRight);
        }
        assert_eq!(s.pdf().body_size, SIZE_MAX, "held at the top");
        for _ in 0..40 {
            press(&mut s, NamedKey::ArrowLeft);
        }
        assert_eq!(s.pdf().body_size, SIZE_MIN, "held at the bottom");
        assert_eq!(s.pdf().code_size, 9.0, "the other size did not move");
        select(&mut s, Row::PdfCodeSize);
        assert_eq!(pdf_step(&mut s, NamedKey::ArrowRight).code_size, 10.0);
        assert_eq!(s.body_size, 22.0, "nor did the size of the screen");
        assert!(
            matches!(press(&mut s, NamedKey::Enter), OverlayResult::Open),
            "a number has nothing to flip"
        );
    }

    /// The PDF's line spacing steps by ten between 40 and 200, and
    /// Enter and Space leave it.
    #[test]
    fn the_line_spacing_of_the_pdf_steps_by_ten_within_its_range() {
        let mut s = settings_with_table();
        select(&mut s, Row::PdfLineSpacing);
        assert!(matches!(s.shown(Row::PdfLineSpacing), Shown::Stepped(text) if text == "100%"));
        assert_eq!(pdf_step(&mut s, NamedKey::ArrowLeft).line_spacing, 90);
        assert!(matches!(s.shown(Row::PdfLineSpacing), Shown::Stepped(text) if text == "90%"));
        for _ in 0..30 {
            press(&mut s, NamedKey::ArrowRight);
        }
        assert_eq!(s.pdf().line_spacing, 200, "held at the top");
        for _ in 0..30 {
            press(&mut s, NamedKey::ArrowLeft);
        }
        assert_eq!(s.pdf().line_spacing, 40, "held at the bottom");
        for key in [NamedKey::Enter, NamedKey::Space] {
            assert!(matches!(press(&mut s, key), OverlayResult::Open));
        }
        assert!(s.pick.is_none(), "no list opens");
        assert_eq!(s.pdf().line_spacing, 40);
        assert_eq!(s.markdown_spacing, 100, "the screen's spacing did not move");
    }

    /// The page goes around its six sizes, the orientation between its
    /// two, and the look of the front matter around its three.
    #[test]
    fn the_page_the_orientation_and_the_front_matter_of_the_pdf_go_around() {
        let mut s = settings_with_table();
        select(&mut s, Row::PdfPage);
        let mut pages = Vec::new();
        for key in [
            NamedKey::ArrowRight,
            NamedKey::ArrowRight,
            NamedKey::ArrowRight,
            NamedKey::ArrowLeft,
        ] {
            pages.push(pdf_step(&mut s, key).page);
        }
        assert_eq!(
            pages,
            [
                PageSize::Letter,
                PageSize::Legal,
                PageSize::A5,
                PageSize::Legal
            ]
        );
        assert!(matches!(s.shown(Row::PdfPage), Shown::Stepped(text) if text == "Legal"));
        select(&mut s, Row::PdfOrientation);
        let mut turns = Vec::new();
        for key in [
            NamedKey::ArrowRight,
            NamedKey::ArrowRight,
            NamedKey::ArrowLeft,
        ] {
            turns.push(pdf_step(&mut s, key).orientation);
        }
        assert_eq!(
            turns,
            [
                Orientation::Landscape,
                Orientation::Portrait,
                Orientation::Landscape
            ]
        );
        select(&mut s, Row::PdfFrontMatter);
        assert!(
            matches!(s.shown(Row::PdfFrontMatter), Shown::Stepped(text) if text == "Table"),
            "the table with no key"
        );
        let mut looks = Vec::new();
        for key in [
            NamedKey::ArrowRight,
            NamedKey::ArrowRight,
            NamedKey::ArrowRight,
            NamedKey::ArrowLeft,
        ] {
            looks.push(pdf_step(&mut s, key).front_matter.name());
        }
        assert_eq!(looks, ["text", "hidden", "table", "hidden"]);
        assert_eq!(
            s.front_matter,
            FrontMatterLook::Table,
            "the screen's look did not move"
        );
    }

    /// "Page numbers" and "Justify" flip as each on/off row of the
    /// dialog: either arrow, Space and Enter. Both are on with no key.
    #[test]
    fn the_two_on_off_rows_of_the_pdf_flip_with_the_arrows_space_and_enter() {
        type Read = fn(&ExportSettings) -> bool;
        let rows: [(Row, Read); 2] = [
            (Row::PdfPageNumbers, |pdf| pdf.page_numbers),
            (Row::PdfJustify, |pdf| pdf.justify),
        ];
        for (row, read) in rows {
            let mut s = settings();
            select(&mut s, row);
            assert!(read(&s.pdf()), "{row:?} is on at install");
            let mut seen = Vec::new();
            for key in [
                NamedKey::ArrowRight,
                NamedKey::ArrowLeft,
                NamedKey::Space,
                NamedKey::Enter,
            ] {
                let before = held(&s);
                let pdf = pdf_step(&mut s, key);
                assert_eq!(changed(&before, &s), [row], "{key:?}");
                seen.push(read(&pdf));
            }
            assert_eq!(seen, [false, true, false, true], "{row:?}");
        }
    }

    /// Enter on the PDF's theme row opens the list of the themes under
    /// the row's name, on the theme the row holds. The theme chosen
    /// there is the PDF's, and the window's theme is not asked to
    /// change. Escape closes the list before the dialog.
    #[test]
    fn the_theme_row_of_the_pdf_opens_its_list_and_sets_its_theme() {
        let mut s = settings_with_table();
        select(&mut s, Row::PdfTheme);
        assert_eq!(Row::PdfTheme.hints(None)[0], ("Enter", "Change theme"));
        press(&mut s, NamedKey::Enter);
        let pick = s.pick.as_ref().expect("the list of themes is open");
        assert_eq!(pick.row, Row::PdfTheme);
        assert_eq!(s.option(Row::PdfTheme, pick.selected), Some("nord"));
        assert_eq!(s.options(Row::PdfTheme), themes().len());
        assert!(
            matches!(press(&mut s, NamedKey::Escape), OverlayResult::Open),
            "the list closes and the dialog stays"
        );
        assert!(s.pick.is_none());
        assert_eq!(s.pdf().theme, "nord");
        press(&mut s, NamedKey::Enter);
        for _ in 0..themes().len() {
            press(&mut s, NamedKey::ArrowUp);
        }
        let before = held(&s);
        let OverlayResult::Apply(Action::SetExport(pdf)) = press(&mut s, NamedKey::Enter) else {
            panic!("the list gives the table");
        };
        assert_eq!(pdf.theme, "paper");
        assert_eq!(changed(&before, &s), [Row::PdfTheme]);
        assert_eq!(s.theme, "dracula", "the window's theme is as it was");
        assert!(matches!(
            press(&mut s, NamedKey::Escape),
            OverlayResult::Close
        ));
        // A theme the list does not have, a file that is gone: the list
        // opens on its first name.
        let mut s = Settings::new(
            families(),
            Values {
                pdf: Some(ExportSettings {
                    theme: "gone".to_string(),
                    ..table()
                }),
                ..values()
            },
        );
        s.themes = Some(themes());
        select(&mut s, Row::PdfTheme);
        press(&mut s, NamedKey::Enter);
        assert_eq!(s.pick.as_ref().map(|pick| pick.selected), Some(0));
    }

    /// The themes are read from their directories when the list first
    /// opens, in the order of the theme browser. A list with no theme
    /// does not open.
    #[test]
    fn the_themes_are_read_when_their_list_first_opens() {
        let dir = std::env::temp_dir().join(format!("oryx-settings-themes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("night.toml"),
            "[surface]\nbackground = \"#000000\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("paper.toml"),
            "[surface]\nbackground = \"#ffffff\"\n",
        )
        .unwrap();
        let mut s = Settings::new(
            families(),
            Values {
                theme: "night".to_string(),
                theme_dirs: vec![dir.clone()],
                ..values()
            },
        );
        select(&mut s, Row::PdfTheme);
        assert!(s.themes.is_none(), "no file is read before the list opens");
        press(&mut s, NamedKey::Enter);
        std::fs::remove_dir_all(&dir).unwrap();
        let names: Vec<&str> = (0..s.options(Row::PdfTheme))
            .filter_map(|index| s.option(Row::PdfTheme, index))
            .collect();
        assert_eq!(
            names,
            ["paper", "night"],
            "the light one, then the dark one"
        );
        assert_eq!(s.pick.as_ref().map(|pick| pick.selected), Some(1));
        let mut none = Settings::new(families(), values());
        select(&mut none, Row::PdfTheme);
        assert!(matches!(
            press(&mut none, NamedKey::Enter),
            OverlayResult::Open
        ));
        assert!(none.pick.is_none(), "a list with no theme does not open");
    }

    /// The middle of the name at `index` of the open list, in the
    /// window, as the last frame placed the list.
    fn name_mid(s: &Settings, index: usize) -> f32 {
        let pick = s.pick.as_ref().expect("the list is open");
        let (_, top, _, _) = pick.list.place();
        top - pick.list.scroll() + s.shape(pick.row).row_top(index) + ROW_H / 2.0
    }

    /// A list is painted, clicked and scrolled from one scroll. A list
    /// opens with the name its row holds in the middle, or as near as
    /// its two ends allow: a click then chooses the name painted under
    /// it, and the first notch of the wheel moves the list by a row.
    #[test]
    fn a_click_in_a_list_chooses_the_name_painted_under_it() {
        let names: Vec<String> = (0..60).map(|i| format!("Name {i:02}")).collect();
        // The list of a row, open on the name at `held`, after a frame.
        let open = |row: Row, held: usize| {
            let name = names[held].clone();
            let mut s = Settings::new(
                names.clone(),
                Values {
                    body_family: name.clone(),
                    pdf: Some(ExportSettings {
                        theme: name.clone(),
                        code_family: name.clone(),
                        ..table()
                    }),
                    ..values()
                },
            );
            s.themes = Some(names.iter().map(|name| (name.clone(), None)).collect());
            select(&mut s, row);
            press(&mut s, NamedKey::Enter);
            assert_eq!(s.pick.as_ref().map(|pick| pick.selected), Some(held));
            seated(&mut s);
            s
        };
        let list = |s: &Settings| {
            let pick = s.pick.as_ref().expect("the list is open");
            (pick.list.place(), pick.list.rows_span(), pick.list.scroll())
        };
        for row in [Row::BodyFont, Row::PdfCodeFont, Row::PdfTheme] {
            for held in [0, 30, 59] {
                let mut s = open(row, held);
                let ((x, _, _, _), (rows_top, rows_end), scroll) = list(&s);
                let mid = name_mid(&s, held);
                assert!(
                    mid > rows_top && mid < rows_end,
                    "{row:?} on {held}: the name the row holds shows"
                );
                if held == 30 {
                    let middle = (rows_top + rows_end) / 2.0;
                    assert!((mid - middle).abs() < 0.5, "{row:?}: in the middle");
                }
                // A click on the name two rows from the one held.
                let other = if held == 59 { held - 2 } else { held + 2 };
                s.click(x + 100.0, name_mid(&s, other));
                assert!(s.pick.is_none(), "{row:?} on {held}: the click chooses");
                assert_eq!(
                    s.listed(row).as_deref(),
                    Some(names[other].as_str()),
                    "{row:?} on {held}: the click"
                );
                // A notch of the wheel.
                let mut s = open(row, held);
                s.scroll(-1.0);
                seated(&mut s);
                assert_eq!(
                    scroll - list(&s).2,
                    ROW_H.min(scroll),
                    "{row:?} on {held}: a notch of the wheel"
                );
            }
        }
    }

    /// The PDF tab and its three lists are painted: each theme of the
    /// list after the room of its chip, the chip where the file gave
    /// its colors, and a dot on the name the row holds.
    #[test]
    fn the_list_of_themes_shows_the_chip_of_a_theme() {
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let mut s = settings_with_table();
        for row in [Row::PdfBodyFont, Row::PdfCodeFont, Row::PdfTheme] {
            select(&mut s, row);
            let mut pixmap = Pixmap::new(1000, 700).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            s.draw(&mut painter, &theme, false);
            drop(painter);
            press(&mut s, NamedKey::Enter);
            assert_eq!(s.pick.as_ref().map(|pick| pick.row), Some(row));
            let mut pixmap = Pixmap::new(1000, 700).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            s.draw(&mut painter, &theme, false);
            drop(painter);
            let g = s.geometry;
            let at = |x: f32, index: usize| {
                let pixel = pixmap
                    .pixel((g.panel.0 + x) as u32, name_mid(&s, index) as u32)
                    .unwrap();
                (pixel.red(), pixel.green(), pixel.blue())
            };
            let rgb = |c: Rgba| (c.r, c.g, c.b);
            let held = s.pick.as_ref().map(|pick| pick.selected).unwrap();
            let dot = g.panel.2 - MARGIN - DOT_SLOT / 2.0;
            assert_eq!(at(dot, held), rgb(theme.ui.sidebar_dir), "{row:?}: the dot");
            let other = (0..s.options(row)).find(|index| *index != held).unwrap();
            assert_ne!(at(dot, other), rgb(theme.ui.sidebar_dir), "{row:?}: no dot");
            if row == Row::PdfTheme {
                assert_eq!(s.option(row, 0), Some("paper"));
                assert_eq!(at(MARGIN + 3.0, 0), rgb(PAPER), "the background");
                assert_eq!(at(MARGIN + 25.0, 0), rgb(INK), "the heading's dot");
                let plain = (1..s.options(row)).find(|index| *index != held).unwrap();
                let bg = theme.ui.overlay_bg;
                assert_eq!(at(MARGIN + 3.0, plain), rgb(bg), "a theme with no colors");
            }
            press(&mut s, NamedKey::Escape);
        }
    }

    #[test]
    fn a_click_off_the_font_list_chooses_no_font() {
        let families = (0..30).map(|i| format!("Family {i:02}")).collect();
        let mut s = Settings::new(
            families,
            Values {
                body_family: "Family 03".to_string(),
                code_family: "Family 04".to_string(),
                ..values()
            },
        );
        select(&mut s, Row::BodyFont);
        press(&mut s, NamedKey::Enter);
        assert!(s.pick.is_some(), "the font list is open");
        seated(&mut s);
        let (px, py, _, _) = s.geometry.panel;
        // The footer under the list and the air above it, and the
        // header: none is a row of the list.
        for y in [
            s.geometry.foot_top + 5.0,
            s.geometry.foot_top - 3.0,
            py + 20.0,
        ] {
            assert!(
                matches!(s.click(px + 200.0, y), OverlayResult::Open),
                "a click at y {y} chooses nothing"
            );
            assert!(s.pick.is_some(), "and the list stays open");
            s.release();
        }
        // A row of the list still answers.
        assert!(matches!(
            s.click(px + 200.0, name_mid(&s, 5)),
            OverlayResult::Apply(Action::SetView { .. })
        ));
    }

    /// The name under the pointer is lit, and the list asks for a frame
    /// when it changes. A press on the strip of the scrollbar takes the
    /// thumb and chooses nothing.
    #[test]
    fn the_pointer_and_the_bar_of_a_list() {
        let families = (0..60).map(|i| format!("Family {i:02}")).collect();
        let mut s = Settings::new(families, values());
        select(&mut s, Row::BodyFont);
        assert_eq!(s.bar_hides_at(), None, "no list, no bar");
        press(&mut s, NamedKey::Enter);
        seated(&mut s);
        let (px, _, pw, _) = s.geometry.panel;
        let shape = s.shape(Row::BodyFont);
        let y = name_mid(&s, 3);
        assert!(s.point(Some((px + 100.0, y))), "a name under the pointer");
        let pointed = |s: &Settings| s.pick.as_ref().and_then(|pick| pick.list.pointed(&shape));
        assert_eq!(pointed(&s), Some(3));
        assert!(!s.point(Some((px + 120.0, y + 2.0))), "the same name");
        assert!(s.point(Some((px + 100.0, y + ROW_H))), "the next name");
        let strip = px + pw - 5.0;
        s.point(Some((strip, y)));
        assert!(matches!(s.click(strip, y), OverlayResult::Open));
        assert!(s.pick.is_some(), "the strip chooses no name");
        s.drag(strip, y + 40.0);
        let scrolled = s.pick.as_ref().map(|pick| pick.list.scroll()).unwrap();
        assert!(scrolled > 0.0, "the thumb follows the pointer");
        s.release();
        assert!(
            s.bar_hides_at().is_some(),
            "the bar stays a time after a scroll"
        );
    }

    #[test]
    fn family_pick_emits_view_change() {
        let mut s = settings();
        select(&mut s, Row::BodyFont);
        press(&mut s, NamedKey::Enter);
        press(&mut s, NamedKey::ArrowUp);
        let result = press(&mut s, NamedKey::Enter);
        let OverlayResult::Apply(Action::SetView { body_family, .. }) = result else {
            panic!("expected a view change");
        };
        assert_eq!(body_family, "Courier Prime");
    }

    #[test]
    fn size_row_steps_and_emits_view_change() {
        let mut s = settings();
        select(&mut s, Row::BodySize);
        let result = press(&mut s, NamedKey::ArrowRight);
        let OverlayResult::Apply(Action::SetView { body_size, .. }) = result else {
            panic!("expected a view change");
        };
        assert!(near(body_size, 23.0));
        let result = press(&mut s, NamedKey::ArrowLeft);
        let OverlayResult::Apply(Action::SetView { body_size, .. }) = result else {
            panic!("expected a view change");
        };
        assert!(near(body_size, 22.0));
    }

    #[test]
    fn ui_scale_steps_and_clamps() {
        assert!(near(step_ui_scale(1.0, UI_SCALE_STEP), 1.05));
        assert!(near(
            step_ui_scale(UI_SCALE_MAX, UI_SCALE_STEP),
            UI_SCALE_MAX
        ));
        assert!(near(
            step_ui_scale(UI_SCALE_MIN, -UI_SCALE_STEP),
            UI_SCALE_MIN
        ));
    }

    /// A walk of steps comes back to the scale it left, bit for bit,
    /// and each value on the way is the one its percent reads as. A
    /// sum of steps in `f32` gave 0.99999994 after one step up and one
    /// down: with a display at 1.25, a scale at which a size of the
    /// interface rounds a pixel down.
    #[test]
    fn the_interface_scale_moves_by_whole_percents() {
        let up = step_ui_scale(1.0, UI_SCALE_STEP);
        assert_eq!(up, 1.05);
        assert_eq!(step_ui_scale(up, -UI_SCALE_STEP), 1.0);
        let mut scale = UI_SCALE_MIN;
        for percent in (50..=200).step_by(5) {
            assert_eq!(scale, percent as f32 / 100.0, "{percent}% on the way up");
            scale = step_ui_scale(scale, UI_SCALE_STEP);
        }
        for percent in (50..=200).rev().step_by(5) {
            assert_eq!(scale, percent as f32 / 100.0, "{percent}% on the way down");
            scale = step_ui_scale(scale, -UI_SCALE_STEP);
        }
        // The value under 1.0 that a file of before can hold.
        let drifted = f32::from_bits(1.0_f32.to_bits() - 1);
        assert_eq!(step_ui_scale(drifted, UI_SCALE_STEP), 1.05);
        assert_eq!(whole_percent(drifted), 1.0);
        // A value written by hand between two steps keeps its distance.
        assert_eq!(step_ui_scale(1.03, UI_SCALE_STEP), 1.08);
    }

    /// The zoom walks its range the same way: five steps down and five
    /// up gave 1.0000001.
    #[test]
    fn the_zoom_moves_by_whole_percents() {
        let mut zoom = ZOOM_MIN;
        for percent in (50..=300).step_by(10) {
            assert_eq!(zoom, percent as f32 / 100.0, "{percent}% on the way up");
            zoom = step_zoom(zoom, ZOOM_STEP);
        }
        for percent in (50..=300).rev().step_by(10) {
            assert_eq!(zoom, percent as f32 / 100.0, "{percent}% on the way down");
            zoom = step_zoom(zoom, -ZOOM_STEP);
        }
        // A zoom a pinch left between two percents lands on a percent.
        assert_eq!(step_zoom(1.234_5, ZOOM_STEP), 1.33);
    }

    /// An on/off row flips with either arrow, Space and Enter.
    #[test]
    fn an_on_off_row_flips_with_the_arrows_space_and_enter() {
        for row in [
            Row::LineNumbers,
            Row::StatusBar,
            Row::InputMethod,
            Row::CopyOnRightClick,
            Row::TypewriterMode,
            Row::SaveOnFocusLoss,
        ] {
            let mut s = settings();
            select(&mut s, row);
            let mut seen = Vec::new();
            for key in [
                NamedKey::ArrowRight,
                NamedKey::ArrowLeft,
                NamedKey::Space,
                NamedKey::Enter,
            ] {
                let before = held(&s);
                let OverlayResult::Apply(action) = press(&mut s, key) else {
                    panic!("{key:?} flips {row:?}");
                };
                assert!(action_of(row, &action, &s), "{key:?} on {row:?}");
                assert_eq!(changed(&before, &s), [row]);
                seen.push(match action {
                    Action::SetLineNumbers(on)
                    | Action::SetStatusBar(on)
                    | Action::SetInputMethod(on)
                    | Action::SetCopyOnRightClick(on)
                    | Action::SetTypewriterMode(on)
                    | Action::SetSaveOnFocusLoss(on) => on,
                    _ => panic!("{row:?} gives an on or an off"),
                });
            }
            assert_eq!(seen, [true, false, true, false], "{row:?}");
        }
    }

    #[test]
    fn the_pause_row_steps_through_its_choices_from_off() {
        let mut s = settings();
        select(&mut s, Row::SaveAfterPause);
        let mut seen = Vec::new();
        for key in [
            NamedKey::ArrowLeft,
            NamedKey::ArrowRight,
            NamedKey::ArrowRight,
            NamedKey::ArrowLeft,
        ] {
            let OverlayResult::Apply(Action::SetSaveAfterPause(seconds)) = press(&mut s, key)
            else {
                panic!("{key:?} steps the row");
            };
            seen.push(seconds);
        }
        assert_eq!(seen, [0, 5, 15, 5], "Left at off stays off");
        assert!(
            matches!(press(&mut s, NamedKey::Enter), OverlayResult::Open),
            "a number has nothing to flip"
        );
    }

    /// The row "Focus mode" goes from off through 1, 3, 5, 7 and 9
    /// lines, and its ends hold. Each step says the mode and the
    /// number, and off keeps the number it was left at.
    #[test]
    fn the_focus_row_steps_from_off_through_its_numbers() {
        let mut s = settings();
        select(&mut s, Row::FocusMode);
        assert!(matches!(s.shown(Row::FocusMode), Shown::Stepped(text) if text == "Off"));
        let mut seen = Vec::new();
        let keys = [NamedKey::ArrowLeft]
            .into_iter()
            .chain([NamedKey::ArrowRight; 6])
            .chain([NamedKey::ArrowLeft; 6]);
        for key in keys {
            let before = held(&s);
            let OverlayResult::Apply(action) = press(&mut s, key) else {
                panic!("{key:?} steps the row");
            };
            assert!(action_of(Row::FocusMode, &action, &s), "{key:?}");
            let Action::SetFocusMode { on, lines } = action else {
                panic!("the row gives the mode and its lines");
            };
            assert!(
                changed(&before, &s)
                    .iter()
                    .all(|row| *row == Row::FocusMode),
                "{key:?} changes no other row"
            );
            let Shown::Stepped(text) = s.shown(Row::FocusMode) else {
                panic!("the row shows a text");
            };
            seen.push((on, lines, text));
        }
        let wanted = [
            (false, 3, "Off"),
            (true, 1, "1 line"),
            (true, 3, "3 lines"),
            (true, 5, "5 lines"),
            (true, 7, "7 lines"),
            (true, 9, "9 lines"),
            (true, 9, "9 lines"),
            (true, 7, "7 lines"),
            (true, 5, "5 lines"),
            (true, 3, "3 lines"),
            (true, 1, "1 line"),
            (false, 1, "Off"),
            (false, 1, "Off"),
        ];
        let seen: Vec<(bool, u32, &str)> = seen
            .iter()
            .map(|(on, lines, text)| (*on, *lines, text.as_str()))
            .collect();
        assert_eq!(seen, wanted);
        assert!(
            matches!(press(&mut s, NamedKey::Enter), OverlayResult::Open),
            "a number has nothing to flip"
        );
        assert_eq!(
            Row::FocusMode.applies_to(),
            "In the editor, dims the text around the line you write"
        );
    }

    /// The rule of the arrows, on the cases of its table in the plan
    /// (Task 487).
    #[test]
    fn the_text_width_steps_by_five_under_what_the_page_holds() {
        /// The value, what fits, after Left, after Right.
        type Case = (Option<u32>, f32, Option<u32>, Option<u32>);
        let cases: [Case; 16] = [
            (None, 134.4, Some(130), None),
            (None, 130.0, Some(125), None),
            (None, 40.5, Some(40), None),
            (None, 40.0, None, None),
            (None, 38.0, None, None),
            (Some(130), 134.4, Some(125), None),
            (Some(125), 134.4, Some(120), Some(130)),
            (Some(70), 134.4, Some(65), Some(75)),
            (Some(72), 134.4, Some(70), Some(75)),
            (Some(42), 134.4, Some(40), Some(45)),
            (Some(40), 134.4, Some(40), Some(45)),
            // A value the page does not hold: 120 where 90 fit.
            (Some(120), 90.0, Some(85), None),
            (Some(85), 90.5, Some(80), Some(90)),
            (Some(90), 90.5, Some(85), None),
            (Some(70), 38.0, Some(70), None),
            (Some(1000), 2000.0, Some(995), None),
        ];
        for (chars, fits, left, right) in cases {
            assert_eq!(
                step_width(chars, fits, -1),
                left,
                "{chars:?} of {fits}, left"
            );
            assert_eq!(
                step_width(chars, fits, 1),
                right,
                "{chars:?} of {fits}, right"
            );
            assert_eq!(step_width(chars, fits, 0), chars);
        }
        assert_eq!(step_width(None, 5000.0, -1), Some(1000), "the widest value");
        // What fits is a division by a character's width: no value of
        // it takes the row out of its range.
        for fits in [f32::NAN, f32::INFINITY, f32::MAX, 0.0, -3.0] {
            for chars in [None, Some(40), Some(70), Some(1000)] {
                for delta in [-1, 1] {
                    let stepped = step_width(chars, fits, delta);
                    assert!(
                        stepped.is_none_or(|chars| (WIDTH_MIN..=WIDTH_MOST).contains(&chars)),
                        "{chars:?} of {fits}, {delta}: {stepped:?}"
                    );
                }
            }
        }
        assert_eq!(step_width(None, f32::INFINITY, -1), Some(1000));
        assert_eq!(width_label(None), "Max");
        assert_eq!(width_label(Some(70)), "70");
    }

    /// A spacing steps by ten between 40 and 200. A value written by
    /// hand between two tens steps to the nearest.
    #[test]
    fn a_spacing_steps_by_ten_between_its_two_ends() {
        // The value, after Left, after Right.
        let cases = [
            (100, 90, 110),
            (50, 40, 60),
            (40, 40, 50),
            (190, 180, 200),
            (200, 190, 200),
            (115, 110, 120),
            (41, 40, 50),
            (199, 190, 200),
        ];
        for (percent, left, right) in cases {
            assert_eq!(step_spacing(percent, -1), left, "{percent}, left");
            assert_eq!(step_spacing(percent, 1), right, "{percent}, right");
            assert_eq!(step_spacing(percent, 0), percent);
        }
        // A value out of the range, which the settings file holds
        // before the dialog reads it, comes back inside at a step.
        for percent in [0, 7, 39, 201, 5000, u32::MAX] {
            for delta in [-1, 1] {
                let stepped = step_spacing(percent, delta);
                assert!(
                    (SPACING_MIN..=SPACING_MAX).contains(&stepped),
                    "{percent}, {delta}: {stepped}"
                );
            }
        }
    }

    /// The row opens at 100%, walks up to 200% and down to 40%, and
    /// stays at each end.
    #[test]
    fn the_code_text_spacing_row_walks_its_range_and_stays_at_its_ends() {
        let mut s = settings();
        select(&mut s, Row::CodeTextSpacing);
        assert!(matches!(s.shown(Row::CodeTextSpacing), Shown::Stepped(text) if text == "100%"));
        let step = |s: &mut Settings, key| {
            let OverlayResult::Apply(Action::SetCodeTextSpacing(percent)) = press(s, key) else {
                panic!("{key:?} steps the row");
            };
            percent
        };
        let up: Vec<u32> = (0..12)
            .map(|_| step(&mut s, NamedKey::ArrowRight))
            .collect();
        assert_eq!(up[..10], [110, 120, 130, 140, 150, 160, 170, 180, 190, 200]);
        assert_eq!(up[10..], [200, 200], "the row stays at 200%");
        assert!(matches!(s.shown(Row::CodeTextSpacing), Shown::Stepped(text) if text == "200%"));
        let down: Vec<u32> = (0..18).map(|_| step(&mut s, NamedKey::ArrowLeft)).collect();
        let tens: Vec<u32> = (4..=19).rev().map(|ten| ten * 10).collect();
        assert_eq!(down[..16], tens[..], "190 down to 40 in 16 presses");
        assert_eq!(down[16..], [40, 40], "the row stays at 40%");
        assert!(matches!(s.shown(Row::CodeTextSpacing), Shown::Stepped(text) if text == "40%"));
        assert!(
            matches!(press(&mut s, NamedKey::Enter), OverlayResult::Open),
            "a number has nothing to flip"
        );
    }

    /// The row of the pages walks the same range, and its steps leave
    /// the row of the files of lines where it was.
    #[test]
    fn the_markdown_spacing_row_walks_its_range_and_stays_at_its_ends() {
        let mut s = settings();
        select(&mut s, Row::MarkdownSpacing);
        assert!(matches!(s.shown(Row::MarkdownSpacing), Shown::Stepped(text) if text == "100%"));
        let step = |s: &mut Settings, key| {
            let OverlayResult::Apply(Action::SetMarkdownSpacing(percent)) = press(s, key) else {
                panic!("{key:?} steps the row");
            };
            percent
        };
        let down: Vec<u32> = (0..8).map(|_| step(&mut s, NamedKey::ArrowLeft)).collect();
        assert_eq!(down[..6], [90, 80, 70, 60, 50, 40]);
        assert_eq!(down[6..], [40, 40], "the row stays at 40%");
        assert!(matches!(s.shown(Row::MarkdownSpacing), Shown::Stepped(text) if text == "40%"));
        let up: Vec<u32> = (0..18)
            .map(|_| step(&mut s, NamedKey::ArrowRight))
            .collect();
        let tens: Vec<u32> = (5..=20).map(|ten| ten * 10).collect();
        assert_eq!(up[..16], tens[..], "50 up to 200 in 16 presses");
        assert_eq!(up[16..], [200, 200], "the row stays at 200%");
        assert!(matches!(s.shown(Row::MarkdownSpacing), Shown::Stepped(text) if text == "200%"));
        assert!(
            matches!(s.shown(Row::CodeTextSpacing), Shown::Stepped(text) if text == "100%"),
            "the other row did not move"
        );
        assert!(
            matches!(press(&mut s, NamedKey::Enter), OverlayResult::Open),
            "a number has nothing to flip"
        );
    }

    /// Each step down from `max` narrows the column, down to the least
    /// value, and each step up widens it, back to `max`.
    #[test]
    fn the_text_width_row_walks_from_max_to_its_least_value_and_back() {
        let mut s = settings();
        select(&mut s, Row::TextWidth);
        assert!(matches!(s.shown(Row::TextWidth), Shown::Stepped(text) if text == "Max"));
        let step = |s: &mut Settings, key| {
            let OverlayResult::Apply(Action::SetTextWidth(chars)) = press(s, key) else {
                panic!("{key:?} steps the row");
            };
            chars
        };
        let mut down = Vec::new();
        for _ in 0..25 {
            down.push(step(&mut s, NamedKey::ArrowLeft));
        }
        let expected: Vec<Option<u32>> = (8..=26).rev().map(|n| Some(n * 5)).collect();
        assert_eq!(down[..19], expected[..], "130 down to 40 in 19 presses");
        assert!(down[19..].iter().all(|chars| *chars == Some(40)));
        assert!(matches!(s.shown(Row::TextWidth), Shown::Stepped(text) if text == "40"));
        let mut up = Vec::new();
        for _ in 0..20 {
            up.push(step(&mut s, NamedKey::ArrowRight));
        }
        assert_eq!(up[17], Some(130));
        assert_eq!(up[18..], [None, None], "past what the page holds is max");
        // The page gets narrower while the dialog is open: the steps
        // count from what it holds now.
        s.text_width = Some(120);
        s.column_fits(90.0);
        assert_eq!(step(&mut s, NamedKey::ArrowLeft), Some(85));
        assert!(
            matches!(press(&mut s, NamedKey::Enter), OverlayResult::Open),
            "a number has nothing to flip"
        );
    }

    #[test]
    fn scale_row_steps_and_emits_view_change() {
        let mut s = settings();
        select(&mut s, Row::InterfaceScale);
        let result = press(&mut s, NamedKey::ArrowRight);
        let OverlayResult::Apply(Action::SetView { ui_scale, .. }) = result else {
            panic!("expected a view change");
        };
        assert!(near(ui_scale, 1.05));
        let result = press(&mut s, NamedKey::ArrowLeft);
        let OverlayResult::Apply(Action::SetView { ui_scale, .. }) = result else {
            panic!("expected a view change");
        };
        assert!(near(ui_scale, 1.0));
    }

    #[test]
    fn ui_scale_labels_center_on_zero() {
        assert_eq!(ui_scale_label(1.0), "0");
        assert_eq!(ui_scale_label(1.05), "+5");
        assert_eq!(ui_scale_label(1.3), "+30");
        assert_eq!(ui_scale_label(0.85), "-15");
    }

    #[test]
    fn a_click_on_a_tab_selects_it() {
        let mut s = settings();
        press(&mut s, NamedKey::ArrowDown);
        seated(&mut s);
        let g = s.geometry;
        let y = g.tabs_top + TABS_H / 2.0;
        let middle = |slot: usize| (g.cells[slot].0 + g.cells[slot].1) / 2.0;
        // The selected tab keeps its row.
        assert!(matches!(s.click(middle(0), y), OverlayResult::Open));
        assert_eq!((s.tab, s.row), (Tab::General, 1));
        // The second tab opens on its first row, by its cell or by
        // the half gap on each side of it.
        let second = TABS[1];
        for x in [
            middle(1),
            g.cells[1].0 - TAB_GAP / 2.0 + 1.0,
            g.cells[1].1 + TAB_GAP / 2.0 - 1.0,
        ] {
            let mut s = settings();
            press(&mut s, NamedKey::ArrowDown);
            seated(&mut s);
            assert!(matches!(s.click(x, y), OverlayResult::Open), "{x}");
            assert_eq!((s.tab, s.row), (second, 0), "{x}");
        }
        // Under the row of tabs the same x is a row, not a tab.
        let mut s = settings();
        seated(&mut s);
        s.click(middle(1), g.rows_top + ROW_H * 2.5);
        assert_eq!((s.tab, s.row), (Tab::General, 2));
        // Above it, the header moves the panel.
        s.click(middle(1), g.tabs_top - 2.0);
        assert_eq!((s.tab, s.row), (Tab::General, 2));
    }

    /// Under the last row of a tab a click changes nothing. The panel
    /// is sized for the tab with the most rows.
    #[test]
    fn a_click_under_the_last_row_of_a_tab_changes_nothing() {
        let mut s = settings();
        select(&mut s, Row::SaveOnFocusLoss);
        let before = held(&s);
        seated(&mut s);
        let g = s.geometry;
        let rows = s.tab.rows().len();
        // The two rows under the last one: in a shorter tab the panel
        // has that room, and under the tallest one the footer is
        // there.
        for place in rows..rows + 2 {
            s.value_seats = vec![ValueSeat::default(); rows];
            let y = g.rows_top + (place as f32 + 0.5) * ROW_H;
            for x in [g.panel.0 + 40.0, g.values_end - 10.0, g.values_end + 10.0] {
                assert!(
                    matches!(s.click(x, y), OverlayResult::Open),
                    "place {place}, x {x}"
                );
            }
        }
        assert_eq!(s.current(), Some(Row::SaveOnFocusLoss));
        assert!(changed(&before, &s).is_empty());
    }

    /// Paints a frame of the dialog in a window of 1000 by 600.
    fn drawn(s: &mut Settings, fonts: &mut FontStore) -> Pixmap {
        let mut pixmap = Pixmap::new(1000, 600).unwrap();
        let mut painter = Painter::new(&mut pixmap, fonts, None, 1.0);
        s.draw(&mut painter, &Theme::default_dark(), false);
        drop(painter);
        pixmap
    }

    /// The middle of the selected row, and its value's seat.
    fn seat_of_row(s: &Settings) -> (f32, ValueSeat) {
        let y = s.geometry.rows_top + (s.row as f32 + 0.5) * ROW_H;
        (y, s.value_seats[s.row])
    }

    fn text_of(s: &Settings, row: Row) -> String {
        match s.shown(row) {
            Shown::Family(text) | Shown::Named(text) | Shown::Stepped(text) => text,
            Shown::Switch(on) => on.to_string(),
        }
    }

    #[test]
    fn a_click_on_a_value_steps_the_row_of_the_open_tab() {
        let mut fonts = FontStore::new();
        let mut s = settings();
        select(&mut s, Row::SaveAfterPause);
        drawn(&mut s, &mut fonts);
        let (y, seat) = seat_of_row(&s);
        let g = s.geometry;
        let mut seen = Vec::new();
        // The right arrow, the right half of the value, then the left
        // half and the left arrow.
        let at = [ARROW_GAP, -2.0, 2.0 - seat.width, -seat.width - ARROW_GAP];
        for dx in at {
            let OverlayResult::Apply(Action::SetSaveAfterPause(seconds)) =
                s.click(g.values_end + dx, y)
            else {
                panic!("a click at {dx} from the end of the value steps the pause");
            };
            seen.push(seconds);
        }
        assert_eq!(seen, [5, 15, 5, 0]);
        // A click on a label, or between a label and the left arrow,
        // selects the row and changes nothing.
        let before = held(&s);
        for (place, x) in [
            (0, g.panel.0 + MARGIN + 5.0),
            (7, g.values_end - seat.reach - 1.0),
        ] {
            let y = g.rows_top + (place as f32 + 0.5) * ROW_H;
            assert!(matches!(s.click(x, y), OverlayResult::Open));
            assert_eq!(s.row, place);
            assert!(changed(&before, &s).is_empty());
        }
    }

    /// The left arrow is beside the value, so it moves when the value
    /// gets wider or narrower. Two clicks at one place step the row the
    /// same way, as the arrow key does, from each value of each row.
    #[test]
    fn two_clicks_at_one_place_step_a_row_one_way() {
        let mut fonts = FontStore::new();
        let mut pixmap = Pixmap::new(8, 8).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        // The seat a frame gives the value of the selected row.
        let mut frame = |s: &mut Settings, row: Row| {
            let text = text_of(s, row);
            let width = painter.measure(&text, BODY_FAMILY, parts::TEXT, 400);
            let seat = ValueSeat::of(&mut painter, row, width);
            assert_eq!(
                seat.reach,
                ValueSeat::of(&mut painter, row, 0.0).reach,
                "{row:?}: {text} is wider than the widest value"
            );
            s.value_seats = vec![seat; s.tab.rows().len()];
            seat
        };
        for row in TABS.iter().flat_map(|tab| tab.rows()).copied() {
            let mut s = settings_with_table();
            select(&mut s, row);
            if !matches!(s.shown(row), Shown::Stepped(_)) {
                continue;
            }
            seated(&mut s);
            let y = s.geometry.rows_top + (s.row as f32 + 0.5) * ROW_H;
            let end = s.geometry.values_end;
            // Down to the first value, then up through each one.
            for _ in 0..40 {
                press(&mut s, NamedKey::ArrowLeft);
            }
            for _ in 0..40 {
                let from = text_of(&s, row);
                for key in [NamedKey::ArrowLeft, NamedKey::ArrowRight] {
                    let seat = frame(&mut s, row);
                    let x = match key {
                        NamedKey::ArrowLeft => end - seat.width - ARROW_GAP,
                        _ => end + ARROW_GAP,
                    };
                    let before = held(&s);
                    let mut by_key = Vec::new();
                    for _ in 0..2 {
                        press(&mut s, key);
                        by_key.push(text_of(&s, row));
                    }
                    restore(&mut s, &before);
                    let mut by_click = Vec::new();
                    for _ in 0..2 {
                        frame(&mut s, row);
                        s.click(x, y);
                        by_click.push(text_of(&s, row));
                    }
                    assert_eq!(by_click, by_key, "{row:?}, {key:?} from {from}");
                    restore(&mut s, &before);
                }
                press(&mut s, NamedKey::ArrowRight);
            }
        }
    }

    /// Puts the stepped values of the dialog back.
    fn restore(s: &mut Settings, values: &Values) {
        s.body_size = values.body_size;
        s.code_size = values.code_size;
        s.ui_scale = values.ui_scale;
        s.focus_mode = values.focus_mode;
        s.focus_lines = values.focus_lines;
        s.save_after_pause = values.save_after_pause;
        s.markdown_spacing = values.markdown_spacing;
        s.code_text_spacing = values.code_text_spacing;
        s.text_width = values.text_width;
        s.front_matter = values.front_matter;
        s.pdf = values.pdf.clone();
    }

    #[test]
    fn a_click_on_a_switch_flips_it_and_a_click_on_its_label_does_not() {
        let mut fonts = FontStore::new();
        let mut s = settings();
        select(&mut s, Row::StatusBar);
        drawn(&mut s, &mut fonts);
        let (y, _) = seat_of_row(&s);
        let (px, _, pw, _) = s.geometry.panel;
        let right = px + pw - MARGIN;
        for (x, on) in [(right - 2.0, true), (right - parts::SWITCH_W + 2.0, false)] {
            assert!(matches!(
                s.click(x, y),
                OverlayResult::Apply(Action::SetStatusBar(now)) if now == on
            ));
        }
        for x in [px + MARGIN + 5.0, right - parts::SWITCH_W - 40.0] {
            assert!(matches!(s.click(x, y), OverlayResult::Open));
            assert!(!s.status_bar);
        }
    }

    #[test]
    fn a_click_on_a_name_opens_its_list_and_a_click_on_its_label_does_not() {
        let mut fonts = FontStore::new();
        for row in [Row::BodyFont, Row::PdfTheme, Row::PdfCodeFont] {
            let mut s = settings_with_table();
            select(&mut s, row);
            drawn(&mut s, &mut fonts);
            let (y, seat) = seat_of_row(&s);
            let end = s.geometry.values_end;
            s.click(s.geometry.panel.0 + MARGIN + 5.0, y);
            assert!(s.pick.is_none(), "{row:?}, the label");
            for x in [end - seat.width + 2.0, end - 2.0, end + ARROW_GAP] {
                s.click(x, y);
                assert_eq!(s.pick.take().map(|pick| pick.row), Some(row), "{x}");
            }
        }
    }

    /// The frame works out the row under the pointer from the place it
    /// gives the panel: a panel moved under a pointer that rests is
    /// right in its own frame.
    #[test]
    fn the_row_under_the_pointer_follows_the_panel() {
        let mut fonts = FontStore::new();
        let mut s = settings();
        drawn(&mut s, &mut fonts);
        let g = s.geometry;
        let (px, py, pw, _) = g.panel;
        let x = px + pw / 2.0;
        let in_row = |place: f32| g.rows_top + (place + 0.5) * ROW_H;
        assert!(s.point(Some((x, in_row(3.0)))), "a row lights");
        assert_eq!(s.pointed(), Some(3));
        assert!(!s.point(Some((x + 9.0, in_row(3.0) + 4.0))), "the same row");
        assert!(s.point(Some((x, in_row(4.0)))), "the next row");
        // The panel dragged down by two rows, the pointer put back.
        s.click(px + 5.0, py + 5.0);
        s.drag(px + 5.0, py + 5.0 + 2.0 * ROW_H);
        s.release();
        let frame = drawn(&mut s, &mut fonts);
        assert_eq!(s.pointed(), Some(2));
        let lit = |place: f32| {
            let y = s.geometry.rows_top + place * ROW_H + 4.0;
            let pixel = frame.pixel(x as u32, y as u32).unwrap();
            (pixel.red(), pixel.green(), pixel.blue())
        };
        assert_ne!(lit(2.0), lit(3.0), "the pill is under the pointer");
        assert_eq!(lit(3.0), lit(4.0), "and on no other row");
        // Under the last row, beside the panel and out of the window.
        assert!(s.point(Some((x, s.geometry.rows_top + 8.5 * ROW_H))));
        assert_eq!(s.pointed(), None);
        assert!(!s.point(Some((px - 5.0, in_row(3.0)))));
        assert!(!s.point(None));
        // A list has no row of the dialog under the pointer.
        select(&mut s, Row::BodyFont);
        s.point(Some((x, in_row(3.0))));
        press(&mut s, NamedKey::Enter);
        assert_eq!(s.pointed(), None);
    }

    /// A value is right of its label in the dialog of a window 400 px
    /// wide, at its widest and with its left arrow. A family's name that
    /// is too long is cut.
    #[test]
    fn each_label_ends_before_its_value_in_a_window_400_wide() {
        let mut fonts = FontStore::new();
        let long = "A Family With A Very Long Name For A Row Of The Dialog";
        let mut s = Settings::new(
            vec![long.to_string()],
            Values {
                body_family: long.to_string(),
                pdf: Some(ExportSettings {
                    theme: long.to_string(),
                    code_family: long.to_string(),
                    ..table()
                }),
                ..values()
            },
        );
        for tab in TABS {
            let mut pixmap = Pixmap::new(400, 600).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            s.draw(&mut painter, &Theme::default_dark(), false);
            for (row, seat) in tab.rows().iter().zip(&s.value_seats) {
                let label_w = painter.measure(row.label(), BODY_FAMILY, parts::TEXT, 400);
                let label_end = s.geometry.panel.0 + MARGIN + label_w;
                let room = s.geometry.values_end - label_end;
                assert!(seat.width + 2.0 * ARROW_GAP <= room + 0.5, "{row:?}");
                if !row.widest().is_empty() {
                    assert!(seat.reach <= room, "{row:?}, at its widest");
                }
            }
            drop(painter);
            press(&mut s, NamedKey::Tab);
        }
    }

    #[test]
    fn the_panel_has_one_height_on_each_tab_and_room_for_its_rows() {
        let mut s = settings();
        let mut heights = Vec::new();
        for _ in 0..TABS.len() {
            seated(&mut s);
            let g = s.geometry;
            let (_, py, _, ph) = g.panel;
            heights.push(ph);
            let rows_bottom = g.rows_top + s.tab.rows().len() as f32 * ROW_H;
            assert!(
                rows_bottom + GAP <= g.foot_top,
                "{:?}: the rows end above the footer",
                s.tab
            );
            assert!(g.foot_top < py + ph);
            assert!(g.tabs_top + TABS_H <= g.rows_top);
            press(&mut s, NamedKey::Tab);
        }
        assert!(
            heights.windows(2).all(|pair| pair[0] == pair[1]),
            "{heights:?}"
        );
        // The eleven rows of the PDF tab. The first window is 600 px
        // high, 500 at an interface scale of +20%.
        assert_eq!(heights[0], 486.0);
    }

    /// The help texts and the keys each fit on one line in the dialog of
    /// a window 400 px wide, where the panel is 360. In a narrower one
    /// the keys go to a second line and the panel is higher by it.
    #[test]
    fn the_footer_fits_the_dialog_of_a_window_400_wide() {
        let mut fonts = FontStore::new();
        let mut pixmap = Pixmap::new(8, 8).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let room = PANEL_W.min(400.0 - 40.0) - 2.0 * MARGIN;
        let mut wide = Vec::new();
        for row in TABS.iter().flat_map(|tab| tab.rows()) {
            let line = row.applies_to();
            let width = painter.measure(line, BODY_FAMILY, parts::LINE_TEXT, 400);
            if width > room {
                wide.push((line, width));
            }
        }
        assert!(wide.is_empty(), "wider than {room}: {wide:?}");
        assert_eq!(most_hint_lines(&mut painter, room), 1);
        assert_eq!(most_hint_lines(&mut painter, 180.0), 2);
        assert!(rows_panel_h(2) > rows_panel_h(1));
    }

    /// The count of the footer's lines is kept with the room and the
    /// scale it was counted for (the hunt of Task 577, claim B5: each
    /// frame shaped the keys of each row). The kept count is the count
    /// made afresh, at each room and each scale, whatever was kept
    /// before it, and a frame with the same room and scale reads it.
    #[test]
    fn the_kept_count_of_the_footer_s_lines_is_the_count_made_afresh() {
        let mut fonts = FontStore::new();
        let mut s = settings();
        let mut counts = std::collections::BTreeSet::new();
        for scale in [1.0, 1.25, 2.0, 1.0] {
            let mut pixmap = Pixmap::new(8, 8).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, scale);
            for room in [388.0, 180.0, 388.0, 120.0, 300.0, 180.0] {
                let afresh = most_hint_lines(&mut painter, room);
                let said = format!("a room of {room} at a scale of {scale}");
                assert_eq!(s.footer_lines(&mut painter, room), afresh, "{said}");
                assert_eq!(s.hint_lines, Some((room, scale, afresh)), "{said}");
                assert_eq!(s.footer_lines(&mut painter, room), afresh, "{said}");
                counts.insert(afresh);
            }
        }
        assert!(counts.len() > 1, "the rooms give one count: {counts:?}");
        // The frame reads what is kept for its room and its scale.
        let mut pixmap = Pixmap::new(8, 8).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        s.hint_lines = Some((388.0, 1.0, 7));
        assert_eq!(s.footer_lines(&mut painter, 388.0), 7);
        assert_ne!(s.footer_lines(&mut painter, 387.0), 7, "another room");
        s.hint_lines = Some((388.0, 1.25, 7));
        assert_ne!(s.footer_lines(&mut painter, 388.0), 7, "another scale");
    }

    /// The selected tab has a line across its cell in the accent color,
    /// and no other tab has one.
    #[test]
    fn the_selected_tab_alone_has_a_line_under_it() {
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let accent = theme.ui.sidebar_dir;
        let mut s = settings();
        let mut lines = Vec::new();
        for _ in 0..TABS.len() {
            let mut pixmap = Pixmap::new(1000, 600).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            s.draw(&mut painter, &theme, false);
            drop(painter);
            let g = s.geometry;
            let y = (g.tabs_top + TABS_H - 2.0) as u32;
            let under: Vec<bool> = (0..TABS.len())
                .map(|slot| {
                    let (x0, x1) = g.cells[slot];
                    assert!(x1 > x0, "the cell of tab {slot} has a width");
                    let pixel = pixmap.pixel(((x0 + x1) / 2.0) as u32, y).unwrap();
                    (pixel.red(), pixel.green(), pixel.blue()) == (accent.r, accent.g, accent.b)
                })
                .collect();
            lines.push(under);
            press(&mut s, NamedKey::Tab);
        }
        let alone: Vec<Vec<bool>> = (0..TABS.len())
            .map(|open| (0..TABS.len()).map(|slot| slot == open).collect())
            .collect();
        assert_eq!(lines, alone);
    }

    #[test]
    fn each_label_starts_with_a_capital_letter_and_has_no_other() {
        let rows = TABS
            .iter()
            .flat_map(|tab| tab.rows())
            .map(|row| row.label());
        let tabs = TABS.iter().map(|tab| tab.label());
        // "PDF" is written as the name it is.
        for label in rows.chain(tabs).filter(|label| *label != "PDF") {
            let mut letters = label.chars();
            assert!(letters.next().is_some_and(char::is_uppercase), "{label}");
            assert!(letters.all(|c| !c.is_uppercase()), "{label}");
        }
    }

    /// The help text says what the selected row applies to, and the keys
    /// under it are those that act on that row.
    #[test]
    fn the_footer_is_that_of_the_selected_row() {
        assert_eq!(
            Row::InputMethod.applies_to(),
            "To type Chinese, Japanese or Korean"
        );
        assert_eq!(Row::BodyFont.applies_to(), Row::BodySize.applies_to());
        assert_eq!(Row::CodeFont.applies_to(), Row::CodeSize.applies_to());
        assert_ne!(Row::BodySize.applies_to(), Row::CodeSize.applies_to());
        // The spacing reaches the files that show line numbers.
        assert_eq!(
            Row::CodeTextSpacing.applies_to(),
            Row::LineNumbers.applies_to()
        );
        // The two spacings say which documents each one reaches.
        assert_ne!(
            Row::MarkdownSpacing.applies_to(),
            Row::CodeTextSpacing.applies_to()
        );
        for tab in TABS {
            for row in tab.rows() {
                assert!(!row.applies_to().is_empty(), "{row:?}");
                let first = row.applies_to().chars().next();
                assert!(first.is_some_and(char::is_uppercase), "{row:?}");
                let [act, tab, close] = row.hints(None);
                assert_eq!(tab, ("Tab", "Next tab"), "{row:?}");
                assert_eq!(close, ("Esc", "Close"), "{row:?}");
                let word = if row.is_font() {
                    "Change font"
                } else if *row == Row::PdfTheme {
                    "Change theme"
                } else {
                    "Adjust"
                };
                assert_eq!(act.1, word, "{row:?}");
            }
        }
        // A row of two states says what the key does to it.
        let mut s = settings();
        select(&mut s, Row::StatusBar);
        for word in ["Turn on", "Turn off"] {
            let hints = Row::StatusBar.hints(s.current_state());
            assert_eq!(hints[0], ("Enter", word));
            press(&mut s, NamedKey::Enter);
        }
        select(&mut s, Row::FocusMode);
        assert_eq!(s.current_state(), None);
        // The rows of the PDF tab say that they are the PDF's, and the
        // first one names the key that exports.
        for row in Tab::Pdf.rows() {
            let line = row.applies_to();
            assert!(line.contains("PDF") || line.contains("page"), "{line}");
        }
        assert!(Row::PdfTheme.applies_to().ends_with("+P exports"));
        assert_eq!(Row::PdfBodyFont.applies_to(), Row::PdfBodySize.applies_to());
        assert_eq!(Row::PdfCodeFont.applies_to(), Row::PdfCodeSize.applies_to());
    }

    /// Any order of keys, clicks, drags and wheel steps leaves the
    /// dialog on a row of its tab and an open list on its list row.
    /// What an event changes is the value of the selected row and no
    /// other, and its action is that row's. The export table is first
    /// kept by a change of a row of the PDF tab.
    #[test]
    #[ignore]
    fn fuzz_settings() {
        use proptest::prelude::*;

        #[derive(Debug, Clone)]
        enum Step {
            Key(NamedKey, bool, bool),
            Click(f32, f32),
            Drag(f32, f32),
            Release,
            Wheel(f32),
            Resize(f32, f32),
        }

        fn step() -> impl Strategy<Value = Step> {
            let key = prop::sample::select(vec![
                NamedKey::Tab,
                NamedKey::ArrowDown,
                NamedKey::ArrowUp,
                NamedKey::ArrowLeft,
                NamedKey::ArrowRight,
                NamedKey::Enter,
                NamedKey::Space,
                NamedKey::Escape,
                NamedKey::Home,
            ]);
            prop_oneof![
                6 => (key, any::<bool>(), prop::bool::weighted(0.05))
                    .prop_map(|(key, shift, ctrl)| Step::Key(key, shift, ctrl)),
                4 => (0.0f32..1.0, 0.0f32..1.0).prop_map(|(x, y)| Step::Click(x, y)),
                1 => (0.0f32..1.0, 0.0f32..1.0).prop_map(|(x, y)| Step::Drag(x, y)),
                1 => Just(Step::Release),
                1 => (-5.0f32..5.0).prop_map(Step::Wheel),
                1 => (0.0f32..1400.0, 0.0f32..900.0).prop_map(|(w, h)| Step::Resize(w, h)),
            ]
        }

        let pointer = (0.0f32..1.0, 0.0f32..1.0);
        proptest!(|(steps in prop::collection::vec(step(), 1..80), pointer in pointer)| {
            let mut s = settings();
            let (mut w, mut h) = (1000.0, 600.0);
            for step in steps {
                // A frame comes before each event, as in the window.
                s.seat(w, h, 1);
                // Each value is 40 px wide.
                let seat = ValueSeat {
                    width: 40.0,
                    reach: 80.0,
                };
                s.value_seats = vec![seat; s.tab.rows().len()];
                s.point(Some((pointer.0 * w, pointer.1 * h)));
                let (px, py, pw, ph) = s.geometry.panel;
                // A point of the unit square, over the panel and the
                // 20 px around it.
                let at = |fx: f32, fy: f32| {
                    (px - 20.0 + fx * (pw + 40.0), py - 20.0 + fy * (ph + 40.0))
                };
                let before = held(&s);
                let escape = matches!(step, Step::Key(NamedKey::Escape, _, false));
                let click = matches!(step, Step::Click(..));
                let listed = s.pick.is_some();
                let result = match step {
                    Step::Key(key, shift, ctrl) => s.key(&Key::Named(key), ctrl, shift),
                    Step::Click(fx, fy) => {
                        let (x, y) = at(fx, fy);
                        s.click(x, y)
                    }
                    Step::Drag(fx, fy) => {
                        let (x, y) = at(fx, fy);
                        s.drag(x, y)
                    }
                    Step::Release => {
                        s.release();
                        OverlayResult::Open
                    }
                    Step::Wheel(lines) => s.scroll(lines),
                    Step::Resize(nw, nh) => {
                        w = nw;
                        h = nh;
                        OverlayResult::Open
                    }
                };
                let row = s.current();
                prop_assert!(row.is_some(), "no row is selected in {:?}", s.tab);
                let row = row.unwrap();
                if let Some(pick) = &s.pick {
                    prop_assert_eq!(pick.row, row);
                    prop_assert!(row.is_list());
                    prop_assert!(pick.selected < s.options(row));
                }
                let now = changed(&before, &s);
                prop_assert!(
                    now.iter().all(|changed| *changed == row),
                    "{:?} changed on {:?}", now, row
                );
                prop_assert!((SIZE_MIN..=SIZE_MAX).contains(&s.body_size));
                prop_assert!((SIZE_MIN..=SIZE_MAX).contains(&s.code_size));
                prop_assert!((UI_SCALE_MIN..=UI_SCALE_MAX).contains(&s.ui_scale));
                prop_assert!((SPACING_MIN..=SPACING_MAX).contains(&s.code_text_spacing));
                prop_assert!((SPACING_MIN..=SPACING_MAX).contains(&s.markdown_spacing));
                prop_assert!((1..=focus::LINES_MAX).contains(&s.focus_lines));
                let pdf = s.pdf().into_owned();
                prop_assert!((SIZE_MIN..=SIZE_MAX).contains(&pdf.body_size));
                prop_assert!((SIZE_MIN..=SIZE_MAX).contains(&pdf.code_size));
                prop_assert!((SPACING_MIN..=SPACING_MAX).contains(&pdf.line_spacing));
                if before.pdf.is_none() && s.pdf.is_some() {
                    prop_assert!(
                        now.len() == 1 && Tab::Pdf.rows().contains(&row),
                        "a table kept on {:?}, with {:?} changed", row, now
                    );
                }
                match result {
                    OverlayResult::Open => prop_assert!(now.is_empty()),
                    OverlayResult::Apply(action) => {
                        prop_assert!(action_of(row, &action, &s), "on {:?}", row);
                    }
                    OverlayResult::Close => {
                        // Escape with no list open, or a click off the panel.
                        prop_assert!((escape && !listed) || click);
                        prop_assert!(now.is_empty());
                        break;
                    }
                    OverlayResult::ApplyAndClose(_) => prop_assert!(false, "the dialog closes on no action"),
                }
            }
        });
    }
}
