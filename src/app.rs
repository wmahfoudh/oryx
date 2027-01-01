use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use oryx::doc::count;
use oryx::doc::epub;
use oryx::doc::images::{self, MediaCache, Waker};
use oryx::doc::load;
use oryx::doc::model::{BlockKind, Document};
use oryx::doc::stream::{self, ParseWorker};
use oryx::edit::{
    self,
    autosave::{self, Verdict},
    caret::{self, Caret, CaretBox, Face, Motion},
    focus,
    splice::{self, Ledger, Placed, Replay},
    undo::{Kind, Undo},
};
use oryx::export::{self, ExportPass};
use oryx::input::{
    self,
    keymap::{self, Command, KeyOwner},
    log as input_log,
    method::{self, CommitTo, Gate, Typed},
    route::{self, After, Field, First},
    touch,
};
use oryx::layout::{
    self, layout_begin, layout_extend, layout_more, metrics, recolor_batch, window_to, ComicFit,
    DecoRect, DirectionMode, DocY, LayoutDoc, LayoutPass, ShapePool, ViewConfig, OPEN_SLICE, SLICE,
};
use oryx::paint;
use oryx::paint::painter::Painter;
use oryx::paint::scroll::{self, BandCache};
use oryx::platform::config::{self, Config, WindowState};
use oryx::platform::dialog::{self, Answer};
use oryx::platform::folders;
use oryx::platform::notes;
use oryx::platform::save;
#[cfg(target_os = "linux")]
use oryx::platform::wayland_drop;
use oryx::style::fonts::FontStore;
use oryx::style::highlight::{self, Highlighter, PendingBlock};
use oryx::style::seams::Table;
use oryx::style::theme::{self, Rgba, Theme};
use oryx::ui::busy::{self, Busy};
use oryx::ui::compose;
use oryx::ui::confirm;
use oryx::ui::export::ExportProgress;
use oryx::ui::goto::{self, GotoState};
use oryx::ui::help;
use oryx::ui::history::{self, History};
use oryx::ui::icons::{self, Icon};
use oryx::ui::notice::{
    self,
    Kind::{Done, Failed, Info},
    Notice,
};
use oryx::ui::occurrences::{self, Occurrences};
use oryx::ui::outline::{entry_offset, heading_anchor, heading_by_anchor, OutlineTree};
use oryx::ui::overlay::{Action, Overlay, OverlayResult};
use oryx::ui::pathfield::{self, Ask, PathState};
use oryx::ui::scrollbar;
use oryx::ui::search::{self, BarHit, ReplaceRow, SearchState};
use oryx::ui::selection::{self, window_rects, ModelPos, Selection};
use oryx::ui::settings::{self, Settings};
use oryx::ui::sidebar::{self, Sidebar};
use oryx::ui::statusbar;
use oryx::ui::textfield::{Edit, TextField};
use oryx::ui::theme_browser::ThemeBrowser;
use oryx::ui::theme_editor::ThemeEditor;
use oryx::ui::tooltip;
use oryx::ui::wordcount;
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{
    ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey, SmolStr};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::{CursorIcon, Window, WindowId};

mod view;

use view::{
    click_on_picture, match_after_caret, match_place, open_on_picture, waiting_place,
    wanted_scroll, By, ClickMark, Page, Place, PressReads, View, Wanted,
};
// The tests of the plain parts of the view are in this file.
#[cfg(test)]
use view::{
    caret_due, caret_line_edge, caret_line_in_view, caret_row, filed_height, keeps_scroll,
    kept_caret_height, line_landing, snap_still_owed, waiting_height, CaretDue, CaretRow,
    CaretSeat, Kept,
};

/// How often owed recolors land while highlights wash in.
const RECOLOR_WAVE: Duration = Duration::from_millis(400);

/// How often a fling advances the scroll.
const FLING_TICK: Duration = Duration::from_millis(16);

/// The caret's blink half-period; every caret action restarts the
/// visible half.
const CARET_BLINK: Duration = Duration::from_millis(530);

/// The rest before the worker re-colors the lines below a key that
/// changed the state after its lines, or whose walk fell short. Zero
/// since Task 327: the typed line is colored on the key by the walk, and
/// the editors read in that task start the rest at once. A named figure,
/// raised if the field shows instability.
const REHIGHLIGHT_REST: Duration = Duration::from_millis(0);

/// How far above the caret's line a trusted seam may be before the
/// worker is asked for one at the caret's line, so that the first key
/// there is colored in its frame: the lines a walk of the budget covers
/// on the slowest grammar measured.
const CARET_SEAM_REACH: usize = 8;

/// How long after a touch pan the emulated mouse stays ignored, long
/// enough to cover the click Windows synthesizes behind a lifted finger.
const MOUSE_MUTE: Duration = Duration::from_millis(150);
/// The pause after a keyboard selection before its other occurrences
/// are looked for, so a held Shift+Right scans once.
const OCCURRENCES_PAUSE: Duration = Duration::from_millis(150);

/// The window icon raster produced by the build script.
const ICON_64: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icon_64.rgba"));

/// Whether the chord modifier is held: Control on every platform, and
/// on macOS the Command key as well, which the F1 page and the README
/// show as Cmd.
fn chord_key(modifiers: ModifiersState) -> bool {
    chord_pressed(
        modifiers.control_key(),
        modifiers.super_key(),
        cfg!(target_os = "macos"),
    )
}

fn chord_pressed(control: bool, command: bool, macos: bool) -> bool {
    control || (macos && command)
}

/// Whole wheel notches out of a stream of deltas: the fraction left
/// over waits in `carry` for the next event, so a touchpad's many small
/// deltas add up to steps instead of vanishing. Positive is wheel up.
fn wheel_notches(carry: &mut f32, delta: f32) -> i32 {
    *carry += delta;
    let whole = carry.trunc();
    *carry -= whole;
    whole as i32
}

/// What the command line opened: nothing, a file, or a folder to
/// browse in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    Empty,
    File(PathBuf),
    /// A file and the line to open it at, `file:412:10` on the command
    /// line.
    FileAt(PathBuf, goto::Target),
    Folder(PathBuf),
    /// No file: the leftover note in this folder is taken over, the
    /// second window a recovery starts.
    Recover(PathBuf),
    /// No file: text piped in on standard input, and the kind asked
    /// for with `--as`, if any.
    Piped(Vec<u8>, Option<String>),
}

pub fn run(
    launch: Launch,
    theme_name: Option<String>,
    second: bool,
    beside: Option<(i32, i32)>,
) -> anyhow::Result<()> {
    let recover_at_start = match &launch {
        Launch::Recover(folder) => Some(folder.clone()),
        _ => None,
    };
    let mut piped_at_start = None;
    let (path, folder, launch_target) = match launch {
        Launch::Empty => (None, None, None),
        Launch::File(path) => (Some(path), None, None),
        Launch::FileAt(path, target) => (Some(path), None, Some(target)),
        Launch::Folder(dir) => (None, Some(dir.canonicalize().unwrap_or(dir)), None),
        Launch::Recover(_) => (None, None, None),
        Launch::Piped(bytes, kind) => {
            piped_at_start = Some((bytes, kind));
            (None, None, None)
        }
    };
    // One form of the path for the whole session. Everything keyed on
    // it, the edit marks, the resume note, the disk identity, has to
    // match what `open_file` stores for every later file, and that is
    // the canonical form; a path as typed on the command line would
    // key the first file differently from the same file reopened. A
    // file that does not exist yet takes the form it will have.
    let path = path.map(|p| load::canonical(&p));
    let mut config = config::load();
    let mut refused_at_start = false;
    let (document, pending, streamed, book, book_toc, lossy, opened_crlf, opened_cr, opened_bom) =
        match &path {
            Some(p) => {
                // A refused file is a page that says why, so that a
                // double click on it opens a window, as a later file
                // refused does (`open_file`).
                let opened = load::open(p, Some(Instant::now() + load::OPEN_BUDGET))
                    .unwrap_or_else(|err| {
                        refused_at_start = true;
                        load::refused(&err)
                    });
                (
                    opened.document,
                    opened.pending,
                    opened.streamed,
                    opened.book,
                    opened.toc,
                    opened.lossy,
                    opened.crlf,
                    opened.cr,
                    opened.bom,
                )
            }
            // No file: the welcome page fills the document area. With no
            // path behind it, nothing can be edited, saved or reloaded, and
            // the first file opened replaces it.
            None => (
                oryx::doc::markdown::parse(help::welcome(config.tip as usize)),
                Vec::new(),
                false,
                None,
                Vec::new(),
                false,
                Vec::new(),
                false,
                false,
            ),
        };
    // Absolute from here on, for a file that does not exist yet in a
    // folder that does: a bare relative name like `README.md` has the
    // empty string as parent, which breaks the sidebar root and the
    // dialog. A path the loader will refuse stays as given.
    let path = path.map(|p| load::canonical(&p));
    let doc_dir = path
        .as_ref()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .or_else(|| folder.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let event_loop = EventLoop::with_user_event().build()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    // Background fetches wake the loop so arrived pixels trigger a
    // relayout without polling.
    let waker: Waker = Arc::new(move || {
        let _ = proxy.send_event(());
    });
    let mut media = MediaCache::new(doc_dir.clone());
    media.set_waker(waker.clone());
    let mut highlighter = Highlighter::new();
    {
        let waker = waker.clone();
        highlighter.start(pending, move || waker());
    }
    let mut parser = ParseWorker::new();
    // A book starts its worker through `start_book` once the app owns
    // the media cache; only the markdown prefix starts here.
    if streamed && book.is_none() {
        let waker = waker.clone();
        parser.start(document.source.clone(), move || waker());
    }
    let mut changed = false;
    if path.is_none() && piped_at_start.is_none() {
        // The welcome page showed its tip; the next launch gets the next.
        config.tip = config.tip.wrapping_add(1);
        changed = true;
    }
    if path.is_some() || folder.is_some() {
        let dir_text = doc_dir.display().to_string();
        if !dir_text.is_empty() && config.last_dir != dir_text {
            config.last_dir = dir_text;
            changed = true;
        }
        // A folder on the command line is a request to browse it: the
        // sidebar opens there, on the welcome page, and stays open the
        // way the reader leaves it.
        if folder.is_some() && !config.sidebar_open {
            config.sidebar_open = true;
            changed = true;
        }
    }
    if config.follow_theme_renames(&theme_dirs()) {
        changed = true;
    }
    if changed {
        config::save(&config);
    }
    let cfg = ViewConfig {
        body_family: config.body_family.clone(),
        code_family: config.code_family.clone(),
        body_size: config.body_size,
        code_size: config.code_size,
        justify: justify_pref(&config, &document),
        measures: line_measures(&config, spaced_as(&document, refused_at_start)),
        front_matter: config.front_matter,
        ..ViewConfig::default()
    };
    let theme_choice = theme_name.as_deref().unwrap_or(&config.theme);
    // At least one theme file always exists: an emptied collection is
    // reseeded from the compiled palette before resolution runs.
    if let Some(target) = theme::user_dir() {
        if let Err(err) = theme::seed(&theme_dirs(), &target) {
            eprintln!("oryx: cannot seed themes: {err}");
        }
    }
    let fonts = FontStore::new();
    let pool_width = std::thread::available_parallelism()
        .map(|n| n.get().saturating_sub(1))
        .unwrap_or(1)
        .clamp(1, 8);
    let pool = Arc::new(ShapePool::new(pool_width, &fonts.seed()));
    let outline = if book_toc.is_empty() {
        OutlineTree::build(&document)
    } else {
        OutlineTree::from_toc(&book_toc, &document)
    };
    let mut app = App {
        gfx: None,
        document,
        path: path.clone(),
        theme: startup_theme(Some(theme_choice)),
        cfg,
        config,
        fonts,
        pool,
        media,
        waker,
        highlighter,
        parser,
        pending_recolor: Vec::new(),
        last_recolor: Instant::now(),
        parse_pending: streamed,
        layout: None,
        pass: None,
        last_pass: Duration::ZERO,
        settle_at: None,
        pass_spent: Duration::ZERO,
        view: View::default(),
        preview: None,
        page_picture: None,
        page_shown: false,
        history: History::default(),
        pending_step: None,
        held: route::Held::default(),
        search_origin: None,
        book_toc,
        positions: config::Positions::load(),
        layout_width: 0.0,
        scale: 1.0,
        os_scale: 1.0,
        user_zoom: 1.0,
        touch: touch::Tracker::new(1.0),
        pan_target: PanTarget::Document,
        fling: None,
        edge_scroll: scroll::EdgeScroll::default(),
        wheel_zoom: 0.0,
        #[cfg(target_os = "linux")]
        drops: None,
        mute_mouse_until: None,
        pinch_base: 1.0,
        band: None,
        band_rows: Vec::new(),
        modifiers: ModifiersState::empty(),
        cursor: PhysicalPosition::new(0.0, 0.0),
        drag: None,
        last_edge_click: None,
        hover_edge: false,
        hover_link: false,
        tooltip: None,
        sel_anchor: None,
        left_held: false,
        sel_grabbed: false,
        page_press: false,
        last_click: None,
        selection: None,
        clipboard: None,
        line_clip: None,
        overlay: None,
        overlay_mouse: false,
        export: None,
        export_warning: None,
        view_dirty: false,
        pre_edit: None,
        pre_browse: None,
        overlay_canvas: None,
        sidebar: None,
        key_pane: KeyPane::Document,
        outline,
        sidebar_canvas: None,
        search: None,
        occurrences: None,
        occurrences_at: None,
        goto: None,
        path_ask: None,
        pending_goto: launch_target,
        search_canvas: None,
        last_query: String::new(),
        last_regex: false,
        last_replace: String::new(),
        search_mouse: false,
        search_drag: false,
        pending_band_for: None,
        mode: edit::Mode::Read,
        caret: None,
        lossy,
        edit_marks: HashMap::new(),
        read_marks: HashMap::new(),
        direction_marks: HashMap::new(),
        ledger: None,
        undo: None,
        rehighlight_at: None,
        key_lines: 0..0,
        flush_first: false,
        caret_seam_for: None,
        seams: HashMap::new(),
        spec_band: None,
        guessed: HashMap::new(),
        confirm: None,
        help_stash: None,
        edit_park: None,
        resume_edit: HashSet::new(),
        note_file: None,
        note_from: None,
        disk_seen: None,
        new_file: false,
        disk_conflict: false,
        disk_check_at: Instant::now(),
        disk_misses: 0,
        file_deleted: false,
        second,
        beside,
        crlf: opened_crlf,
        cr: opened_cr,
        bom: opened_bom,
        focus_lifted: false,
        blink_visible: true,
        blink_flip: Instant::now(),
        caret_was: None,
        drawn_once: false,
        focused: true,
        input_method_on: false,
        composition: method::Composition::default(),
        text_caret: None,
        shown_rows: Rows::default(),
        caret_sent: method::Sent::default(),
        caret_point: false,
        input_log: open_input_log(),
        pause_save: autosave::Pause::default(),
        note_seat: None,
        note_copy: autosave::Pause::default(),
        note_copy_failed: false,
        leftovers: Vec::new(),
        recover_at_start,
        piped_at_start,
        piped_file: None,
        count_line: None,
        bar: statusbar::Kept::default(),
        count_key: None,
        count_at: None,
        count_inbox: std::sync::mpsc::channel(),
        count_asked: 0,
        count_live: Arc::new(()),
        busy: Busy::default(),
        busy_shown: false,
        page_bar: scrollbar::Bar::default(),
        page_scroll_asked: None,
        pointer_in: false,
        open_failed: refused_at_start,
        gutter_measured: None,
        column_measured: None,
        // A portable copy whose `data` folder refuses a file says at
        // each launch where the settings go.
        notice: folders::get()
            .notice()
            .map(|text| Notice::new(Info, text, Instant::now())),
        notice_canvas: None,
        display_lost: None,
    };
    // The launch file's identity, the reference the disk check compares
    // to; `open_file` records it for every later file. Without it the
    // check returned early and the first file never reloaded.
    app.note_disk_state();
    if let Some(job) = book {
        app.start_book(job);
    }
    app.view.pending_offset = app
        .document
        .book_id
        .as_deref()
        .and_then(|key| app.positions.lookup(key))
        .map(Place::top);
    if let Some(key) = app.document.book_id.as_deref() {
        app.cfg.direction = app.positions.direction(key);
    }
    let ended = event_loop.run_app(&mut app);
    // The drop thread ends here, while the window and its display are
    // alive: dropped with the app below, it would read the display the
    // app frees at that moment.
    #[cfg(target_os = "linux")]
    {
        app.drops = None;
    }
    // Without a display no window can explain the ending, so the
    // terminal gets it in plain words, from the frame that failed or
    // from winit, which leaves its loop with the error's number.
    // A loop that ended without the quit had no display to ask its save
    // question on: the note's last words go to its file, where the next
    // launch offers them back. After a quit the note is gone and nothing
    // waits.
    app.flush_note_copy();
    if let Some(reason) = app.display_lost.take() {
        anyhow::bail!("lost the connection to the display: {reason}");
    }
    if let Err(winit::error::EventLoopError::ExitFailure(code)) = &ended {
        // winit answers 1 when the failure carried no number of the
        // system's, so 1 names nothing.
        if *code > 1 {
            anyhow::bail!(
                "lost the connection to the display: {}",
                std::io::Error::from_raw_os_error(*code)
            );
        }
        anyhow::bail!("lost the connection to the display");
    }
    ended?;
    Ok(())
}

/// The innermost cause of an error, as text: a display library wraps
/// the system's error in layers of its own, and the terminal line wants
/// the one a person can read ("Connection reset by peer").
fn root_cause(err: &(dyn std::error::Error + 'static)) -> String {
    let mut cause = err;
    while let Some(next) = cause.source() {
        cause = next;
    }
    cause.to_string()
}

/// Starts the Wayland drop thread for a window whose handles are
/// Wayland's; None on X11, where winit delivers the drops itself.
#[cfg(target_os = "linux")]
fn wayland_drops(window: &Window, wake: Waker) -> Option<wayland_drop::Drops> {
    use winit::raw_window_handle::{
        HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    };
    let display = window.display_handle().ok()?.as_raw();
    let surface = window.window_handle().ok()?.as_raw();
    match (display, surface) {
        (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) => {
            wayland_drop::start(display.display.as_ptr(), surface.surface.as_ptr(), wake)
        }
        _ => None,
    }
}

/// The corner notice naming each direction state.
/// The corner notice after the hidden-files toggle, naming the new state.
fn hidden_notice(shown: bool) -> &'static str {
    if shown {
        "Showing hidden files"
    } else {
        "Hidden files out of the way"
    }
}

/// The corner notice after `F9`, naming the new state.
fn typewriter_notice(on: bool) -> &'static str {
    if on {
        "Typewriter mode on"
    } else {
        "Typewriter mode off"
    }
}

/// The corner notice after `F8`, naming the new state.
fn focus_notice(on: bool) -> &'static str {
    if on {
        "Focus mode on"
    } else {
        "Focus mode off"
    }
}

fn direction_notice(mode: DirectionMode) -> &'static str {
    match mode {
        DirectionMode::Auto => "Reading direction: automatic",
        DirectionMode::Rtl => "Reading direction: right to left",
        DirectionMode::Ltr => "Reading direction: left to right",
    }
}

/// The outline entry carrying the reading-position highlight, with a
/// minimal list scroll when the section changes. Free-standing so the
/// redraw can call it under its buffer borrows.
fn outline_current(
    outline: &mut OutlineTree,
    side: &Sidebar,
    lay: &LayoutDoc,
    scroll_y: DocY,
    view_h: f32,
    pending: bool,
) -> Option<usize> {
    if side.tab() != sidebar::Tab::Outline {
        return None;
    }
    let at_end = page_end_reached(scroll_y, view_h, lay.height, pending);
    let entry = outline
        .current_of(scroll_y, view_h, at_end, |b| {
            (b != usize::MAX).then(|| lay.approx_top(b, 0)).flatten()
        })
        .map(|e| outline.visible_entry(e));
    outline.track_current(entry, sidebar::ROW_H, side.list_h());
    entry
}

/// Whether a selection drag is live: the left button held since a press
/// that grabbed the anchor. A selection an editing key, a Shift+click's
/// release or the keyboard leaves standing keeps its anchor for the
/// highlight fold, and is not a drag: the pointer's move leaves it
/// alone, and no background work waits on it. A press that grabbed
/// nothing, on a row of the sidebar or a button, is no drag either.
fn selection_drag(left_held: bool, grabbed: bool) -> bool {
    left_held && grabbed
}

/// What a left release does, from the press's grab of an anchor,
/// whether the press was on the page, the selection the drag leaves
/// and the mode. `Settle` ends a drag that selected text. `Click` is a
/// release that selected nothing: it follows the link under the cursor
/// while reading. `Nothing` is the release of a press that grabbed
/// nothing elsewhere than on the page, a row of the sidebar or a
/// button: a selection and the anchor an editing key left stand.
#[derive(Debug, PartialEq, Eq)]
enum Release {
    Nothing,
    Settle,
    Click,
}

fn release_act(grabbed: bool, on_page: bool, selected: bool, reading: bool) -> Release {
    if grabbed && selected {
        Release::Settle
    } else if grabbed || (on_page && reading) {
        Release::Click
    } else {
        Release::Nothing
    }
}

/// Whether the view shows the end of the page: the scroll stops where
/// the page's end meets the view's bottom. While the layout is pending,
/// the height is the part placed so far, and its edge is not the end.
fn page_end_reached(scroll_y: DocY, view_h: f32, height: DocY, pending: bool) -> bool {
    !pending && scroll_y + DocY::from(view_h) >= height - 1.0
}

/// A link target naming a file on disk: resolved against the document's
/// folder and split from its `#fragment`. Anchors, URLs, schemes, and
/// paths that do not exist answer None. `%20` decodes, the one escape
/// README links carry.
fn file_link_target(target: &str, base: Option<&Path>) -> Option<(PathBuf, Option<String>)> {
    if target.starts_with('#') || target.contains("://") || target.contains(':') {
        return None;
    }
    let (path_part, fragment) = match target.split_once('#') {
        Some((p, f)) => (p, Some(f.to_string())),
        None => (target, None),
    };
    if path_part.is_empty() {
        return None;
    }
    let path = base?.join(path_part.replace("%20", " "));
    path.is_file().then_some((path, fragment))
}

/// The caret's bar on the frame, clipped to it. The box arrives in
/// document space; the frame starts at the sidebar inset and scrolls
/// by `scroll_y`. The caret paints it, and the system's input method
/// opens its candidates beside it.
fn caret_bar(
    width: u32,
    height: u32,
    inset: u32,
    scroll_y: DocY,
    scale: f32,
    caret: CaretBox,
) -> method::Area {
    let bar = ((1.5 * scale).round() as u32).max(1);
    let x0 = (caret.x.max(0.0) as u32).saturating_add(inset).min(width);
    let x1 = x0.saturating_add(bar).min(width);
    let top = layout::relative_y(caret.y, scroll_y);
    let y0 = (top.max(0.0) as u32).min(height);
    let y1 = ((top + caret.h).max(0.0) as u32).min(height);
    method::Area {
        x: x0 as i32,
        y: y0 as i32,
        w: x1 - x0,
        h: y1 - y0,
    }
}

/// Where the box of an input method's composing text is drawn in the
/// editor, in logical pixels: at the caret's bar (`caret_bar`), over
/// the caret's row, in the face of the text there. Its room is the
/// pane's text: from the end of the line numbers' room (`gutter`, zero
/// when they are off) to the scrollbar's strip. The text is centered
/// on the row, as the row's own text is.
#[allow(clippy::too_many_arguments)]
fn compose_spot<'a>(
    width: u32,
    inset: u32,
    scroll_y: DocY,
    scale: f32,
    gutter: f32,
    caret: CaretBox,
    face: Face<'a>,
    theme: &Theme,
) -> compose::Spot<'a> {
    let top = layout::relative_y(caret.y, scroll_y) / scale;
    let height = caret.h / scale;
    let size = face.size / scale;
    compose::Spot {
        x: (caret.x.max(0.0) + inset as f32) / scale,
        top,
        height,
        // The painter sets a line 1.25 times the size high.
        text_top: top + (height - 1.25 * size) / 2.0,
        room: (
            (inset as f32 + gutter) / scale,
            width as f32 / scale - scrollbar::STRIP_WIDTH,
        ),
        family: face.family,
        size,
        weight: face.weight,
        bg: theme.ui.overlay_bg,
        fg: theme.ui.overlay_fg,
        // On the page the box's color differs from what is around it.
        edged: false,
    }
}

/// Fills the caret bar into a 0RGB frame, clipped to the viewport
/// (`caret_bar`).
#[allow(clippy::too_many_arguments)]
fn draw_caret(
    frame: &mut [u32],
    width: u32,
    height: u32,
    inset: u32,
    scroll_y: DocY,
    scale: f32,
    caret: CaretBox,
    color: Rgba,
) {
    let value = oryx::paint::pixel(color.r, color.g, color.b);
    let bar = caret_bar(width, height, inset, scroll_y, scale, caret);
    let (x0, y0) = (bar.x as u32, bar.y as u32);
    for y in y0..y0 + bar.h {
        let row = (y * width) as usize;
        for x in x0..x0 + bar.w {
            frame[row + x as usize] = value;
        }
    }
}

/// Copies a line number strip onto the frame: at the page's left edge,
/// past the sidebar's `inset`, on the row the scroll puts it. The strip's
/// top and `scroll_y` are both whole pixels.
fn draw_strip(
    frame: &mut [u32],
    width: u32,
    height: u32,
    inset: u32,
    scroll_y: DocY,
    strip: &paint::gutter::Strip,
) {
    let top = (strip.y - scroll_y) as i64;
    let shown = strip.width.min(width.saturating_sub(inset)) as usize;
    // A sidebar at its minimum width can cover a narrow window whole;
    // the strip's left edge is then past the row it would start on.
    if shown == 0 {
        return;
    }
    for row in 0..strip.height as usize {
        let y = top + row as i64;
        if y < 0 || y >= height as i64 {
            continue;
        }
        let dst = y as usize * width as usize + inset as usize;
        let src = row * strip.width as usize;
        frame[dst..dst + shown].copy_from_slice(&strip.pixels[src..src + shown]);
    }
}

/// A preview and its picture, kept while the view asks for the same
/// lines at the same place.
struct PreviewFrame {
    preview: paint::preview::Preview,
    /// The rows and, inside a very long line, the pieces it was asked
    /// for.
    asked: (std::ops::Range<usize>, Option<std::ops::Range<usize>>),
    /// The colored lines the preview was built with, so that colors
    /// that arrive show.
    colored: usize,
    width: u32,
    /// The scroll and the height of `pixels`.
    painted: Option<(u64, u32)>,
    pixels: Vec<u32>,
}

/// The picture of a place of a page (`paint::preview::build_page`),
/// kept while the view asks for the same place in the same window.
struct PagePicture {
    place: scroll::TopPlace,
    /// The width of the layout, the width of the page in the window
    /// and the height of the view it was made for.
    laid: f32,
    width: u32,
    height: u32,
    /// The blocks of the page it shows, in the order of the source: a
    /// color that arrives for one of them makes it stale.
    blocks: Vec<usize>,
    /// None when no picture could be built for the place: the frame
    /// is the layout's.
    pixels: Option<Vec<u32>>,
}

/// The caret the editor takes when it opens while a landing waits: the
/// remembered offset when it lies on the line the landing shows, which
/// is a jump with its column, else the offset of the landing.
fn waiting_caret(source: &str, place: Place, remembered: Option<usize>) -> usize {
    let Some(mark) = remembered else {
        return place.offset;
    };
    let (low, high) = (mark.min(place.offset), mark.max(place.offset));
    // The same line when no line break stands between the two.
    match source.get(low..high) {
        Some(between) if !between.contains('\n') => mark,
        _ => place.offset,
    }
}

/// The offset the editor remembers after a step of the history made
/// while reading, so that it opens with its caret there while the line
/// is still in view, as after a jump to a line. Only a place that names
/// a line has one: a place taken in the editor is the caret itself. A
/// place taken while reading is the top of a view.
fn step_mark(place: &history::Entry) -> Option<usize> {
    place.editing.then_some(place.offset)
}

/// Whether a place of the history went with its file, removed from
/// disk since. A place of the document on screen (`open`) did not: its
/// text is in memory.
fn place_lost(place: &history::Entry, open: Option<&Path>) -> bool {
    place
        .file
        .as_deref()
        .is_some_and(|file| Some(file) != open && !file.exists())
}

/// The height of the row a jump or a step of the history lands: a file
/// of lines, the editor's source view among them, draws its rows in
/// the lines' face (`layout::line_face`), the code size unless the file
/// is plain text; a rendered page's rows are body text.
fn row_height(doc: &Document, cfg: &ViewConfig) -> f32 {
    let size = if doc.code_file || doc.plain_file {
        layout::line_face(doc, cfg).1
    } else {
        cfg.body_size * cfg.zoom
    };
    cfg.measures.row(size)
}

/// What a document set aside takes back from its stash before its
/// kept layout is weighed: its direction, which `Ctrl+D` can change on
/// the help page, and what its layout was made with and the help page
/// has none of, the room for line numbers and the cap on the text
/// column. The next frame weighs both against the settings of the
/// moment (`sync_gutter`, `sync_column`) and lays nothing out again
/// when they agree.
fn give_view_back(cfg: &mut ViewConfig, stashed: &ViewConfig) {
    cfg.direction = stashed.direction;
    cfg.gutter = stashed.gutter;
    cfg.column = stashed.column;
}

/// Whether a row of the settings dialog asks for fonts, sizes or an
/// interface scale other than those in use. A step that changes
/// nothing, a size or the scale at its end, or a font chosen again in
/// its list, lays nothing out again: on the 8 MB page a new layout is
/// seconds of processor.
fn view_changes(
    cfg: &ViewConfig,
    ui_scale: f32,
    fonts: (&str, &str),
    sizes: (f32, f32),
    asked_scale: f32,
) -> bool {
    cfg.body_family != fonts.0
        || cfg.code_family != fonts.1
        || cfg.body_size != sizes.0
        || cfg.code_size != sizes.1
        || ui_scale != asked_scale
}

/// Whether two view settings lay a page out the same: the fonts, their
/// sizes, the zoom, the reading direction, the justification and the
/// measures. Each can change while a page is set aside: the fonts in
/// the settings dialog, the direction with `Ctrl+D` in the editor, the
/// justification with `Ctrl+J` on the help page. A layout is read with
/// the measures it was made with, so a page set aside under other ones
/// is laid out again. The comic's fit does not move while the page is
/// away. The room for line numbers and the cap on the text column reach
/// a file of lines alone, and come back with the layout they made
/// (`give_view_back`).
fn same_layout(a: &ViewConfig, b: &ViewConfig) -> bool {
    a.body_family == b.body_family
        && a.code_family == b.code_family
        && a.body_size == b.body_size
        && a.code_size == b.code_size
        && a.zoom == b.zoom
        && a.direction == b.direction
        && a.justify == b.justify
        && a.measures == b.measures
        && a.front_matter == b.front_matter
}

/// A page set aside, behind the editor or the help page, keeps its
/// layout on return while its view settings lay it out the same
/// (`same_layout`). Under another theme the rows around the view are
/// refilled in the new colors, a theme being colors only, provided the
/// page was measured to its end; a page still being measured, or under
/// other settings, is laid out again.
fn kept_layout(
    layout: Option<LayoutDoc>,
    pass: Option<LayoutPass>,
    same_layout: bool,
    same_theme: bool,
) -> (Option<LayoutDoc>, Option<LayoutPass>) {
    if !same_layout {
        return (None, None);
    }
    if same_theme {
        return (layout, pass);
    }
    let mut layout = layout;
    let settled = pass.as_ref().is_some_and(LayoutPass::is_complete);
    if settled && layout.as_mut().is_some_and(LayoutDoc::rematerialize) {
        (layout, pass)
    } else {
        (None, None)
    }
}

/// What the guess asks for among the code lines near the view: the
/// first block with a language whose exact mark has not reached the end
/// of its lines in view, from that mark to that end. Nothing while a
/// guess is in flight, or the new one would drop it before it lands. A
/// band that a landed guess covers (`guessed`, the ranges each block's
/// guesses colored) asks for nothing either, or two cold blocks near
/// the view alternate without end (issue #9). A band covered in part is
/// asked whole, as after a jump to the end and a scroll back up.
/// Nothing while a re-coloring is owed (`owed`): the lines below a
/// keystroke keep the colors they had, shifted by the edit, until the
/// sweep corrects them, and a cold guess there would flash its colors
/// below the caret for a frame or two. Nothing over a block with a seam
/// past its frontier: a sweep resumed against the table could converge
/// there and vouch for the guess's lines in place of the exact colors.
/// A first coloring leaves no seam past the frontier, so its band is
/// guessed, after F1 and back as at an open.
fn speculation_target(
    doc: &Document,
    visible: &[(usize, std::ops::Range<usize>)],
    in_flight: bool,
    guessed: &HashMap<usize, Vec<std::ops::Range<usize>>>,
    owed: bool,
    seams: &HashMap<usize, Table>,
) -> Option<(usize, std::ops::Range<usize>)> {
    if in_flight || owed {
        return None;
    }
    for (block, lines) in visible {
        let Some(BlockKind::CodeBlock {
            language, exact, ..
        }) = doc.blocks.get(*block).map(|b| &b.kind)
        else {
            continue;
        };
        if language.is_none() || *exact >= lines.end {
            continue;
        }
        if seams
            .get(block)
            .is_some_and(|table| table.past_frontier(*exact))
        {
            continue;
        }
        let band = (*exact).max(lines.start)..lines.end;
        if guessed.get(block).is_some_and(|ranges| {
            ranges
                .iter()
                .any(|r| r.start <= band.start && r.end >= band.end)
        }) {
            continue;
        }
        return Some((*block, band));
    }
    None
}

/// Records a landed guess among a block's ranges, merged with the ones
/// it touches, so a scroll ahead of the sweep keeps one range per block.
fn note_guess(ranges: &mut Vec<std::ops::Range<usize>>, landed: std::ops::Range<usize>) {
    let mut merged = landed;
    ranges.retain(|r| {
        if r.start <= merged.end && merged.start <= r.end {
            merged = merged.start.min(r.start)..merged.end.max(r.end);
            false
        } else {
            true
        }
    });
    ranges.push(merged);
}

/// The line count of a document's first block, zero without a code
/// block.
fn line_count(doc: &Document) -> usize {
    match doc.blocks.first().map(|b| &b.kind) {
        Some(BlockKind::CodeBlock { lines, .. }) => lines.len(),
        _ => 0,
    }
}

/// The lines that a key leaves on screen with colors older than the
/// model's, beside its own lines.
#[derive(Debug, PartialEq)]
struct StaleAfterKey {
    /// Shaped again in the window at the next flush.
    owed: Vec<(usize, std::ops::Range<usize>)>,
    /// Their rows are painted again in a band that is kept.
    band: Vec<(usize, std::ops::Range<usize>)>,
    /// Whether the flush is made at the key.
    flush: bool,
}

/// What a key that the layout took leaves to repaint beside its own
/// lines: the recolors still `owed`, and the lines `above` the key
/// that its walk recolored. A window kept still has their old runs:
/// they are owed, and when the key itself recolored some the flush is
/// made at once, since no arrival will name them. A window cleared is
/// filled again from the model, so they are owed nothing there, and
/// only a band that is kept has their old pixels.
fn stale_after_key(
    window_kept: bool,
    owed: Vec<(usize, std::ops::Range<usize>)>,
    above: std::ops::Range<usize>,
) -> StaleAfterKey {
    let walked = !above.is_empty();
    let mut lines = owed;
    if walked {
        lines.push((0, above));
    }
    if window_kept {
        StaleAfterKey {
            owed: lines,
            band: Vec::new(),
            flush: walked,
        }
    } else {
        StaleAfterKey {
            owed: Vec::new(),
            band: lines,
            flush: false,
        }
    }
}

/// Whether the first chunk of a resumed sweep has landed: an exact
/// chunk whose rows reach the end of the key's lines. The chunks above
/// it, from a walk that fell short, and a caret seam landing first do
/// not count, so the immediate flush waits for the key's lines.
fn first_flush_due(arrivals: &[highlight::Arrival], key_lines: &std::ops::Range<usize>) -> bool {
    arrivals.iter().any(|a| {
        !a.speculative && !a.spans.is_empty() && a.start_line + a.spans.len() >= key_lines.end
    })
}

/// The rendered page set aside while its source is edited. A return
/// that changed no byte puts it back whole, so looking at the source
/// and coming out costs nothing at any file size.
struct Parked {
    document: Document,
    layout: Option<LayoutDoc>,
    pass: Option<LayoutPass>,
    scroll_y: DocY,
    layout_width: f32,
    /// The edits since the page was rendered, over the page's own
    /// text: the outline's offsets are the page's, and this ledger
    /// places them in the current text. Whether the page is still the
    /// buffer's render is read from the bytes themselves.
    edits: Ledger,
    /// The look the parked layout was built under: a change of font,
    /// of size, of zoom or of direction while editing drops the layout
    /// and keeps the model, a theme change refills its colors
    /// (`kept_layout`).
    cfg: ViewConfig,
    theme: Theme,
}

/// Everything the help page displaces, moved back verbatim on return.
struct Stash {
    path: Option<PathBuf>,
    history: History,
    document: Document,
    ledger: Option<Ledger>,
    undo: Option<Undo>,
    crlf: Vec<u32>,
    cr: bool,
    bom: bool,
    lossy: bool,
    mode: edit::Mode,
    caret: Option<Caret>,
    scroll_y: DocY,
    /// The steps of the history that waited for the file's measure
    /// (`View::steps_held`): the help page has the view meanwhile, and
    /// a scroll on it would drop them.
    steps_held: i32,
    layout: Option<LayoutDoc>,
    pass: Option<LayoutPass>,
    layout_width: f32,
    media: MediaCache,
    book_toc: Vec<epub::TocEntry>,
    disk_seen: Option<(std::time::SystemTime, u64)>,
    new_file: bool,
    /// The selection anchors on the model, which returns untouched, so
    /// it survives the trip whole.
    selection: Option<Selection>,
    /// The look the stashed layout was built under, weighed on return
    /// as the parked page's is (`kept_layout`). Its direction is the
    /// document's own, and the return gives it back.
    cfg: ViewConfig,
    theme: Theme,
    /// A parse was still streaming at the swap, so the model is
    /// partial; the return reopens from disk instead of restoring it.
    reopen: bool,
    /// The document's seam tables, for the return to resume from.
    seams: HashMap<usize, Table>,
}

/// The help document, parsed from the generated page.
fn markdown_help() -> Document {
    oryx::doc::markdown::parse(help::page())
}

/// The math page of the help, `MATH.md` with its way back.
fn markdown_math() -> Document {
    oryx::doc::markdown::parse(help::math_page())
}

/// The viewer's justification for a document: the book preference on a
/// book, the markdown preference on other prose, never on code and
/// text files.
fn justify_pref(config: &Config, doc: &Document) -> bool {
    doc.justifiable()
        && if doc.book_id.is_some() {
            config.justify
        } else {
            config.justify_markdown
        }
}

/// Whether the "Text width" setting caps the text column: on a text
/// file, read or edited, and in the editor of a markdown file. A text
/// file shows the same lines in the same face either way, so it has
/// one column and nothing is laid out again between the two. A
/// markdown page that is read keeps the page's width, and so does a
/// code file, where a cap would wrap the lines. The notice of a file
/// that did not open is a text of Oryx, not that file.
fn column_capped(markdown_source: bool, text_file: bool, notice: bool) -> bool {
    !notice && (markdown_source || text_file)
}

/// What a document is, for the space between its lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spaced {
    /// A file of lines: a code file, a text file or the editor of a
    /// markdown file.
    Lines,
    /// A page: a markdown page, a book, the help page, the welcome
    /// page, and the notice of a file that did not open, a page of
    /// Oryx and not that file.
    Page,
    /// A comic: pictures, and no line of text.
    Pictures,
}

/// How `document` is spaced (`line_measures`).
fn spaced_as(document: &Document, notice: bool) -> Spaced {
    if notice {
        Spaced::Page
    } else if document.comic_file {
        Spaced::Pictures
    } else if paint::gutter::numbered(document) {
        Spaced::Lines
    } else {
        Spaced::Page
    }
}

/// The measures a document is laid out with. A file of lines takes the
/// "Plain text spacing" setting, read or edited: it shows the same lines
/// in the same face either way, so nothing is laid out again between
/// the two. A page takes the "Markdown spacing" setting. A comic has
/// the standard measures: it has no line to space, and the step of the
/// wheel and of the arrows, which is counted in rows (`line_step`),
/// stays what it was whatever the two settings.
fn line_measures(config: &Config, kind: Spaced) -> metrics::Measures {
    match kind {
        Spaced::Lines => metrics::Measures::spaced(config.code_text_spacing),
        Spaced::Page => metrics::Measures::spaced(config.markdown_spacing),
        Spaced::Pictures => metrics::Measures::STANDARD,
    }
}

/// The comic display ladder, ordered by magnification: page width,
/// full page, two pages. Down shows more at smaller size, up shows
/// less at larger size, and the ends stand still.
fn comic_fit_step(fit: ComicFit, dir: i32, height: f32) -> ComicFit {
    match fit {
        ComicFit::Width if dir < 0 => ComicFit::Page { height },
        ComicFit::Page { .. } if dir < 0 => ComicFit::Two { height },
        ComicFit::Page { .. } if dir > 0 => ComicFit::Width,
        ComicFit::Two { .. } if dir > 0 => ComicFit::Page { height },
        other => other,
    }
}

/// The next page top in the given direction, from the sorted tops of a
/// comic layout. None past the last top going down; going up from
/// anywhere below the first page answers the start.
fn page_step_target(tops: &[DocY], current: DocY, dir: i32) -> Option<DocY> {
    if dir > 0 {
        tops.iter().copied().find(|&t| t > current + 1.0)
    } else {
        tops.iter()
            .rev()
            .copied()
            .find(|&t| t < current - 1.0)
            .or(Some(0.0))
    }
}

/// Window title: the open file's name, path stripped. A book's
/// `dc:title` wins over the file name; files have no title. A dirty
/// buffer carries the leading dot, the editor its mode word.
/// The open file's on-disk identity: its modified time and its length.
type DiskState = (std::time::SystemTime, u64);

/// What one disk check found about the open file.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum DiskVerdict {
    /// As seen, or still missing after the reader was told.
    Same,
    /// Another identity: reload, or tell the reader when edits are unsaved.
    Changed,
    /// Missing for the first time: an editor's save may be mid-flight,
    /// the original gone for the instant before the temporary file is
    /// renamed over it. Nothing yet.
    MissingOnce,
    /// Missing again, a second later: deleted or moved away.
    Deleted,
    /// Back after being declared deleted: the mark clears, the file reloads.
    Back,
}

/// The verdict for one check: `seen` is the identity recorded at the
/// last read or write, `now` what the stat answers, `misses` the
/// consecutive checks the file was missing at, `deleted` whether the
/// reader was already told.
fn disk_verdict(seen: DiskState, now: Option<DiskState>, misses: u8, deleted: bool) -> DiskVerdict {
    match now {
        None if deleted => DiskVerdict::Same,
        None if misses == 0 => DiskVerdict::MissingOnce,
        None => DiskVerdict::Deleted,
        Some(_) if deleted => DiskVerdict::Back,
        Some(state) if state == seen => DiskVerdict::Same,
        Some(_) => DiskVerdict::Changed,
    }
}

/// The size the status bar shows for the open file: the one the disk
/// gave at the last look (`disk_seen`). None for a file deleted on the
/// disk, and for the note, whose file is a copy Oryx keeps and not a
/// save.
fn shown_size(seen: Option<DiskState>, deleted: bool, note: bool) -> Option<u64> {
    seen.filter(|_| !deleted && !note).map(|(_, len)| len)
}

/// What the disk answers for a file: its identity, `None` when the file
/// is not there, an error when the disk cannot tell (a folder that
/// refuses the look, a share that stopped answering). An error is no
/// news, never a deletion: the reader is not told their file is gone,
/// and nothing is written on the strength of it.
fn disk_state(path: &Path) -> std::io::Result<Option<DiskState>> {
    use std::io::ErrorKind;
    match std::fs::metadata(path) {
        Ok(meta) => Ok(Some((meta.modified()?, meta.len()))),
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

/// Where the live caret stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaretAt {
    Text,
    Field,
}

/// Where the caret is live: in the text field that has the keys, or in
/// the editor's text, the way a native text box behaves. No caret is
/// live while the window is in the background, in reading mode, or
/// while the keys go to a list or a question. Only the live caret is
/// painted and blinks, so a caret on screen shows where the next key
/// lands.
fn live_caret(owner: KeyOwner, editing: bool, focused: bool) -> Option<CaretAt> {
    if !focused {
        return None;
    }
    match owner {
        KeyOwner::Question | KeyOwner::Dialog { field: false } => None,
        KeyOwner::Dialog { field: true } | KeyOwner::Path | KeyOwner::GoTo | KeyOwner::Search => {
            Some(CaretAt::Field)
        }
        KeyOwner::Text | KeyOwner::Code => editing.then_some(CaretAt::Text),
    }
}

/// Whether the window's display takes a point for the caret of the
/// input method, and no area: X11 (winit, `x11/window.rs`).
fn takes_a_point(window: &Window) -> bool {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    matches!(
        window.window_handle().map(|handle| handle.as_raw()),
        Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_))
    )
}

/// Opens the input log, in a build made with the `input-log` feature,
/// when `ORYX_INPUT_LOG` names a file. The log has the keys typed: a
/// release is built without the feature, and does not read the
/// variable.
///
/// The first line says the version, the system, and on Linux which of
/// Wayland and X11 the variables name (`log_session`). The log is
/// opened after the event loop is built. By then the Wayland client
/// has taken `WAYLAND_SOCKET` out of the environment, so a launch on a
/// socket that a launcher passed is named by `DISPLAY`, or not at all.
fn open_input_log() -> Option<input_log::InputLog> {
    if !cfg!(feature = "input-log") {
        return None;
    }
    let path = std::env::var_os("ORYX_INPUT_LOG").filter(|path| !path.is_empty())?;
    let session = log_session(
        cfg!(target_os = "linux"),
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        std::env::var_os("WAYLAND_SOCKET").as_deref(),
        std::env::var_os("DISPLAY").as_deref(),
    );
    let header = format!(
        "oryx {} {}{session}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS
    );
    match input_log::InputLog::open(Path::new(&path), &header) {
        Ok(log) => Some(log),
        Err(err) => {
            eprintln!("oryx: no input log: {err}");
            None
        }
    }
}

/// Which of Wayland and X11 winit opens the window on, for the first
/// line of the input log. winit picks Wayland on `WAYLAND_DISPLAY`,
/// else on `WAYLAND_SOCKET`, and X11 on `DISPLAY` after both. A
/// variable that is set and empty names nothing. On Windows and on a
/// Mac the answer is empty, whatever the variables say.
fn log_session(
    linux: bool,
    wayland: Option<&std::ffi::OsStr>,
    socket: Option<&std::ffi::OsStr>,
    display: Option<&std::ffi::OsStr>,
) -> &'static str {
    let named = |name: Option<&std::ffi::OsStr>| name.is_some_and(|name| !name.is_empty());
    if !linux {
        ""
    } else if named(wayland) || named(socket) {
        " wayland"
    } else if named(display) {
        " x11"
    } else {
        ""
    }
}

fn log_mods(state: ModifiersState) -> input_log::Mods {
    input_log::Mods {
        ctrl: state.control_key(),
        shift: state.shift_key(),
        alt: state.alt_key(),
        logo: state.super_key(),
    }
}

/// The loop's next wake, rebuilt at every pass: each timer still
/// running asks for its deadline and the soonest wins. A timer that
/// stopped asks for nothing, so no lapsed deadline stays behind to spin
/// the loop, and no timer's wake replaces a nearer one.
#[derive(Debug, Default)]
struct Wake(Option<Instant>);

impl Wake {
    fn by(&mut self, at: Instant) {
        self.0 = Some(self.0.map_or(at, |soonest| soonest.min(at)));
    }

    fn control_flow(&self) -> ControlFlow {
        self.0.map_or(ControlFlow::Wait, ControlFlow::WaitUntil)
    }
}

/// The arguments a second copy is started with: the private `--beside`
/// flag, carrying the position to open at when the first window knows
/// its own and `none` when it does not (Wayland tells no window where
/// it stands), then the file. The flag is what makes the copy a second
/// window, whatever it carries.
fn beside_args(path: &Path, at: Option<(i32, i32)>) -> Vec<std::ffi::OsString> {
    let mut args = beside_flag(at);
    args.push(path.as_os_str().to_owned());
    args
}

fn beside_flag(at: Option<(i32, i32)>) -> Vec<std::ffi::OsString> {
    let value = match at {
        Some((x, y)) => format!("{x},{y}"),
        None => "none".to_string(),
    };
    vec!["--beside".into(), value.into()]
}

/// A step down and right of a window's corner, where its second window
/// opens so both stay visible.
fn beside_step((x, y): (i32, i32)) -> (i32, i32) {
    (x + 40, y + 40)
}

/// The program to start for a second window: the AppImage file when
/// running from one, so the copy gets its own mount and survives the
/// first quitting; else this executable.
fn own_executable() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
}

/// Starts a second Oryx and lets it go. A child that ends is kept by
/// the system, as a process that no longer runs, until its parent asks
/// how it ended: a thread asks, and ends with the answer. Nothing else
/// ties the two, and the child outlives this Oryx.
fn start_second(exe: &Path, args: Vec<std::ffi::OsString>) -> std::io::Result<()> {
    let mut child = std::process::Command::new(exe).args(args).spawn()?;
    // The window is open whether or not the thread starts.
    let _ = std::thread::Builder::new()
        .name("second-window".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

/// The notice for a deleted file, naming the way back: a save recreates
/// the file where its folder still is; elsewhere when the folder went too.
fn deleted_notice(folder_exists: bool) -> &'static str {
    if folder_exists {
        "The file was deleted on disk; Ctrl+S writes it back"
    } else {
        "The file and its folder were deleted; Save As writes it elsewhere"
    }
}

/// The status bar's height in physical pixels, a whole number of
/// them, in a window `window_h` rows high: none while the setting is
/// off, and none in a window under three bars high, which has no rows
/// to give.
fn bar_rows(on: bool, scale: f32, window_h: u32) -> u32 {
    let bar = (statusbar::HEIGHT * scale).round() as u32;
    if on && window_h >= 3 * bar {
        bar
    } else {
        0
    }
}

/// The margin above and under the page, in logical pixels: the pad the
/// sidebar has under its list. A row the view cuts then ends before the
/// title bar and before the status bar, not against them.
const PAGE_MARGIN: f32 = 10.0;

/// A window's rows from top to bottom: a margin, the page, a margin,
/// the status bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Rows {
    /// Each of the two margins, filled with the page's color.
    margin: u32,
    /// The page's rows: the view's height.
    view: u32,
    bar: u32,
}

impl Rows {
    /// The rows of a window `window_h` rows high. `margins` is false
    /// for a comic, whose pictures take the height. A window with
    /// fewer than eight margins above its status bar has none: it
    /// keeps its rows for the page.
    fn of(status_bar: bool, margins: bool, scale: f32, window_h: u32) -> Rows {
        let bar = bar_rows(status_bar, scale, window_h);
        let above = window_h - bar;
        let margin = (PAGE_MARGIN * scale).round() as u32;
        let margin = if margins && above >= 8 * margin {
            margin
        } else {
            0
        };
        Rows {
            margin,
            view: above - 2 * margin,
            bar,
        }
    }

    /// The rows above the status bar: the sidebar's height, and where
    /// a notice and the status bar's top are counted from.
    fn above_bar(self) -> u32 {
        self.view + 2 * self.margin
    }
}

/// Whether a press of the right button copies the selection, as
/// `Ctrl+C` does: the row "Copy on right click" is on, the document
/// has a selection, and the press is on the page, wherever on it.
/// `target` is where a wheel step at the pointer would land
/// (`pan_target`), and `on_field` whether the pointer is on the search
/// bar, the go to line field or the path field. With nothing selected
/// nothing is copied: in the editor `Ctrl+C` then copies the caret's
/// line, and a right click does not.
fn right_click_copies(setting: bool, selected: bool, target: PanTarget, on_field: bool) -> bool {
    setting && selected && target == PanTarget::Document && !on_field
}

/// What the notice of a copy by right click says.
const COPIED: &str = "Copied";

/// Whether a copy by right click shows its notice: when no notice is
/// up, or when the one up is its own, which starts over. Another
/// notice stays. One that warns, a file changed on disk for one, is
/// told once, and a press of the mouse must not take it away.
fn copied_is_told(up: Option<&str>) -> bool {
    up.is_none_or(|text| text == COPIED)
}

/// The text of the notice that is up at `now`. A notice whose time is
/// over is not up, whether or not the loop has taken it away yet.
fn notice_up(notice: Option<&Notice>, now: Instant) -> Option<&str> {
    notice
        .filter(|notice| notice.shown(now))
        .map(|notice| notice.text())
}

/// Whether a place of the pointer, in the window's pixels, is inside
/// a window of `size`. While a button is held, winit reports the moves
/// outside the window too, on X11, Windows and macOS.
fn inside(position: PhysicalPosition<f64>, size: PhysicalSize<u32>) -> bool {
    position.x >= 0.0
        && position.y >= 0.0
        && position.x < f64::from(size.width)
        && position.y < f64::from(size.height)
}

/// The pointer's height on the page, from its height in the window:
/// less the margin above the page, and held on the page's rows, so
/// that a press in a margin acts on the nearest row.
fn page_y(pointer_y: f32, margin: f32, view_h: f32) -> f32 {
    (pointer_y - margin).clamp(0.0, (view_h - 1.0).max(0.0))
}

/// What the wheel or a swipe acts on, by where it is. An open dialog
/// takes each of them. The status bar takes none, and shows nothing of
/// the sidebar or of the page under it. Then the sidebar, or the page.
fn pan_target(dialog: bool, on_bar: bool, on_sidebar: bool) -> PanTarget {
    if dialog {
        PanTarget::Overlay
    } else if on_bar {
        PanTarget::Nothing
    } else if on_sidebar {
        PanTarget::Sidebar
    } else {
        PanTarget::Document
    }
}

/// The reader's home folder, asked once: the status bar writes it `~`.
fn home_folder() -> Option<&'static Path> {
    static HOME: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    HOME.get_or_init(std::env::home_dir).as_deref()
}

fn window_title(book: Option<&str>, path: Option<&Path>, dirty: bool, editing: bool) -> String {
    let dot = if dirty { "\u{25CF} " } else { "" };
    let mode = if editing { "editing \u{00B7} " } else { "" };
    // A book shows its metadata title, which two containers of the same
    // book share; the extension keeps the editions apart on screen. A
    // file's name already carries its own.
    if let Some(title) = book {
        let container = path
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        return match container {
            Some(ext) => format!("{dot}{title} \u{00B7} {ext} \u{00B7} {mode}oryx"),
            None => format!("{dot}{title} \u{00B7} {mode}oryx"),
        };
    }
    match path.and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
        Some(name) => format!("{dot}{name} \u{00B7} {mode}oryx"),
        None => "oryx".to_string(),
    }
}

/// Where the note folders live on this machine, when the platform
/// names a home for Oryx at all.
fn notes_root() -> Option<PathBuf> {
    folders::get().folders.notes.clone()
}

/// The line under the recovery question's title.
const RECOVER_LINE: &str = "A note from your last session was not saved.";

/// The arguments of the second window that takes a leftover note over:
/// the position through `--beside` when the first knows its own, then
/// the note's folder through the private `--recover`.
fn recover_args(folder: &Path, at: Option<(i32, i32)>) -> Vec<std::ffi::OsString> {
    let mut args = beside_flag(at);
    args.push("--recover".into());
    args.push(folder.as_os_str().to_owned());
    args
}

/// The folder a system dialog starts on, in a form the dialog reads.
/// The real path of a folder on a network share is `\\?\UNC\server\share`
/// on Windows, and the dialog library drops the `\\?\` and hands the
/// system `UNC\server\share`, which names nothing: the dialog then
/// opens on the system's default folder. The plain form
/// `\\server\share` is read. Any other path is unchanged.
fn dialog_start(dir: PathBuf) -> PathBuf {
    match dir.to_str().and_then(|text| text.strip_prefix(r"\\?\UNC\")) {
        Some(share) => PathBuf::from(format!(r"\\{share}")),
        None => dir,
    }
}

/// Where the Save As dialog opens: the open file's folder; on the
/// untitled note, the folder of the file that was open before it,
/// else the home folder, never the note's own.
fn save_dialog_dir(
    on_note: bool,
    note_from: Option<&Path>,
    path: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if on_note {
        note_from.or(home).map(Path::to_path_buf)
    } else {
        path.and_then(Path::parent).map(Path::to_path_buf)
    }
}

/// The system data directories when `XDG_DATA_DIRS` is unset or empty,
/// per the XDG base directory specification.
#[cfg(unix)]
const DEFAULT_DATA_DIRS: &str = "/usr/local/share:/usr/share";
#[cfg(not(unix))]
const DEFAULT_DATA_DIRS: &str = "";

/// Theme directories in lookup order: next to the binary, the user's
/// themes folder (`theme::user_dir`: a per-user install, the browser
/// and the editor write there), each system data directory of
/// `XDG_DATA_DIRS` (a package's `/usr/share`, a Flatpak's `/app/share`,
/// an AppImage's bundled share through its AppRun), then the working
/// directory.
fn theme_dirs() -> Vec<PathBuf> {
    theme_dirs_from(std::env::var_os("XDG_DATA_DIRS").as_deref())
}

fn theme_dirs_from(xdg_data_dirs: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.join("themes"));
            if cfg!(target_os = "macos") {
                dirs.extend(bundle_themes(dir));
            }
        }
    }
    dirs.extend(theme::user_dir());
    let system = match xdg_data_dirs {
        Some(value) if !value.is_empty() => value.to_os_string(),
        _ => std::ffi::OsString::from(DEFAULT_DATA_DIRS),
    };
    dirs.extend(
        std::env::split_paths(&system)
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(|dir| dir.join("oryx/themes")),
    );
    dirs.push(PathBuf::from("themes"));
    dirs
}

/// The themes of a Mac app bundle: `Contents/Resources/themes`, beside
/// the `Contents/MacOS` folder the binary runs from. The data cannot
/// sit beside the binary there, since `codesign` takes every file
/// under `MacOS` for code and refuses the bundle over a theme file.
fn bundle_themes(exe_dir: &Path) -> Option<PathBuf> {
    let contents = exe_dir.parent()?;
    Some(contents.join("Resources").join("themes"))
}

/// Resolves the launch theme by name, falling back to the dracula file,
/// then to the compiled default when no theme file is found.
fn startup_theme(name: Option<&str>) -> Theme {
    let dirs = theme_dirs();
    if let Some(name) = name {
        match theme::find(&dirs, name) {
            Some(theme) => return theme,
            None => eprintln!("oryx: theme {name:?} not found, using the default"),
        }
    }
    theme::find(&dirs, "dracula").unwrap_or_else(Theme::default_dark)
}

struct App {
    /// Files dropped on the window under Wayland, where winit delivers
    /// no drop event; the drop thread fills it and wakes the loop.
    /// Declared before the window: the fields drop in this order, so an
    /// unwind ends the thread before the window frees the display
    /// (`run` ends it first on a plain exit).
    #[cfg(target_os = "linux")]
    drops: Option<wayland_drop::Drops>,
    gfx: Option<Gfx>,
    document: Document,
    /// The file shown in the document area, None on an empty launch.
    path: Option<PathBuf>,
    theme: Theme,
    cfg: ViewConfig,
    config: Config,
    fonts: FontStore,
    /// The shaping pool every layout pass and export attaches to.
    pool: Arc<ShapePool>,
    media: MediaCache,
    /// Handed to every media cache so fetch threads can wake the loop.
    waker: Waker,
    /// Background syntax highlighting worker and its arrivals queue.
    highlighter: Highlighter,
    /// Background full-parse worker behind a streamed open.
    parser: ParseWorker,
    /// Recolors owed to arrived highlights, applied in throttled waves.
    pending_recolor: Vec<(usize, std::ops::Range<usize>)>,
    /// When the last wave ran, pacing the next.
    last_recolor: Instant,
    /// True from a streamed open until the worker's document lands.
    parse_pending: bool,
    layout: Option<LayoutDoc>,
    /// The pass while a layout exists. It outlives completion so the
    /// parse swap can extend it over the appended tail. Positions already
    /// placed never move, so everything that indexes the layout stays
    /// valid as it grows.
    pass: Option<LayoutPass>,
    /// How long the last complete pass took, which decides whether a
    /// resize reflows live or waits for the size to settle.
    last_pass: Duration,
    /// A relayout deferred during a live resize, and when to run it.
    settle_at: Option<Instant>,
    /// Slice time the running pass has spent, which becomes `last_pass`.
    pass_spent: Duration,
    /// Where the view is and what it still waits for (`view::View`).
    view: View,
    /// The picture shown in the page's place while a big file is
    /// measured (`preview_frame`).
    preview: Option<PreviewFrame>,
    /// The picture shown in the page's place while a step lays a big
    /// page out again (`page_frame`).
    page_picture: Option<PagePicture>,
    /// The last frame painted that picture. A color or pixels that
    /// arrive drop `page_picture` between two frames, and the screen
    /// shows the picture until the next one.
    page_shown: bool,
    /// The places jumps left behind, in this file and in the ones open
    /// before it; Alt+Left and Alt+Right walk them as a browser does.
    history: History,
    /// A step into another file that is waiting on the unsaved question:
    /// the history moves only once that file really opens.
    pending_step: Option<bool>,
    /// The keys that are down, each with what had the keys at its
    /// first press. A repeat that arrives under another is dropped.
    held: route::Held,
    /// Where the reader stood when the search bar opened, filed as a
    /// place at the first hit taken with Enter.
    search_origin: Option<history::Entry>,
    /// A book's table of contents as authored; empty for files, whose
    /// outline scans headings instead.
    book_toc: Vec<epub::TocEntry>,
    /// Where reading stopped per book, written on switch and close.
    positions: config::Positions,
    layout_width: f32,
    /// Physical pixels per logical unit: the monitor's factor times the
    /// configured manual adjustment. The chrome multiplies by it in the
    /// painter; the document folds it into the zoom product.
    scale: f32,
    /// The display's own factor as winit reported it.
    os_scale: f32,
    /// The reader's own zoom step, 1.0 at rest. What the layout sees is
    /// always `user_zoom * scale`.
    user_zoom: f32,
    /// Touch gesture state: pans, taps, pinches.
    touch: touch::Tracker,
    /// Which pane the active touch pan scrolls.
    pan_target: PanTarget,
    /// A running fling: its velocity and when it last stepped.
    fling: Option<(f32, Instant)>,
    /// The edge scroll of a selection drag held at or past the view's
    /// top or bottom edge.
    edge_scroll: scroll::EdgeScroll,
    /// The wheel's fraction of a zoom notch not yet spent, while the
    /// chord key is held.
    wheel_zoom: f32,
    /// Emulated mouse events are dropped until then after a touch pan.
    mute_mouse_until: Option<Instant>,
    /// The reader zoom captured when a pinch began.
    pinch_base: f32,
    band: Option<BandCache>,
    /// Rows of the band to paint again at the next frame: the lines an
    /// edit or a recolor changed, where no row moved. The frame paints
    /// them once the layout holds the band's rows again, which an edit
    /// drops, and a band that cannot take them is dropped.
    band_rows: Vec<std::ops::Range<DocY>>,
    modifiers: ModifiersState,
    cursor: PhysicalPosition<f64>,
    /// Pointer gesture on the app's own chrome, if any.
    drag: Option<Drag>,
    /// When the sidebar edge was last clicked, for the double click that
    /// restores the default width.
    last_edge_click: Option<Instant>,
    /// Cursor currently over the sidebar's drag zone.
    hover_edge: bool,
    /// Whether the cursor currently sits over a link, for the pointer icon.
    hover_link: bool,
    /// The expansion of the abbreviation under the cursor, shown in a
    /// tooltip beside it.
    tooltip: Option<String>,
    /// The anchor of the selection: grabbed at the mouse's press, or set
    /// by an editing key that leaves the new text selected, so that the
    /// highlight fold re-cuts it. A drag is live only while the left
    /// button is held (`selecting`).
    sel_anchor: Option<ModelPos>,
    /// The left button is held, from its press to its release.
    left_held: bool,
    /// The press that is held grabbed the anchor: a drag or a Shift+click
    /// is live while the button stays down (`selection_drag`). An
    /// editing key sets the anchor and not this mark.
    sel_grabbed: bool,
    /// The press that is held was on the page, with or without text
    /// under it: its release is a click while reading, which follows
    /// the link under the cursor (`release_act`), as a linked picture
    /// alone on a page needs. Dropped with the grab wherever the release
    /// goes elsewhere.
    page_press: bool,
    /// The last document-area press, for the double and triple click
    /// chain: when, where, and how many clicks it had reached.
    last_click: Option<(Instant, f32, f32, u8)>,
    /// Current selection, kept after the mouse releases.
    selection: Option<Selection>,
    /// Created on first copy and kept alive so the content outlives the
    /// call on X11.
    clipboard: Option<arboard::Clipboard>,
    /// The text of the last line Ctrl+C or Ctrl+X took with nothing
    /// selected. While the clipboard still holds it, a paste puts it
    /// above the caret's line; any other copy from here forgets it.
    line_clip: Option<String>,
    /// The single active modal overlay; receives keys, clicks, and wheel
    /// while open.
    overlay: Option<Box<dyn Overlay>>,
    /// Left button held while an overlay is open, for drag routing.
    overlay_mouse: bool,
    /// Theme to restore when the editor closes without saving.
    pre_edit: Option<Theme>,
    /// The confirmed theme while the browser is open: keyboard stepping
    /// previews live, and a close without Enter or a click puts this back.
    pre_browse: Option<Theme>,
    /// Reused overlay canvas and the region the last frame painted.
    overlay_canvas: Option<OverlayCanvas>,
    /// A running export, driven a slice at a time from the redraw.
    export: Option<ExportPass>,
    /// Set when the export's chosen theme no longer resolves, so the
    /// result line can say the active one was used instead.
    export_warning: Option<String>,
    /// A view change waiting for its dialog to close before it writes
    /// the config, so a held arrow key is not a disk write per repeat.
    view_dirty: bool,
    /// Folder sidebar while open; the document lays out beside it.
    sidebar: Option<Sidebar>,
    /// The pane Up, Down, and Enter act on: the pane last acted on.
    key_pane: KeyPane,
    /// The document's heading outline, behind the sidebar's second tab.
    /// Rebuilt with the document, extended as the parse worker delivers.
    outline: OutlineTree,
    /// The sidebar's canvas, with what it holds: a frame where the
    /// panel shows what it showed paints nothing on it.
    sidebar_canvas: Option<sidebar::Kept>,
    /// Find session while the search bar is open.
    search: Option<SearchState>,
    /// The other places a double-clicked word stands at, lit while the
    /// word stays selected and the search bar is closed.
    occurrences: Option<Occurrences>,
    /// A keyboard selection is looked up for its occurrences once the
    /// keys have paused: when.
    occurrences_at: Option<Instant>,
    /// The go to line field while it is open; never beside the search
    /// bar, since both stand in the same corner and take the keys.
    goto: Option<GotoState>,
    /// The path field while it is open: a file dialog that could not
    /// appear asks for the path in the window instead. Never beside the
    /// search bar or the go to line field, which take the same corner.
    path_ask: Option<PathState>,
    /// A line asked for while the file's text was still arriving, from
    /// the command line or the field: the jump waits for the whole
    /// source, since a line is counted from the top of it.
    pending_goto: Option<goto::Target>,
    /// Reused search bar canvas, mirroring the overlay canvas mechanics.
    search_canvas: Option<OverlayCanvas>,
    /// Query of the last closed search, restored when the bar reopens.
    last_query: String,
    /// Matching mode of the last search, restored the same way.
    last_regex: bool,
    /// Replacement text of the last closed replace row, restored the
    /// same way.
    last_replace: String,
    /// The press that opened or hit the search bar's toggle; its release
    /// must not click the document underneath.
    search_mouse: bool,
    /// A press on a search field that may grow into a drag: the pointer
    /// moving with the button held selects in that field.
    search_drag: bool,
    /// Deferred band rebuild, tagged with the window size it was scheduled
    /// at. Interactive frames (drag, live resize) paint the viewport
    /// directly; the expensive band builds one frame later, once stable.
    pending_band_for: Option<(u32, u32)>,
    /// Reading or editing; the door is Ctrl+E, through `edit::toggle`.
    mode: edit::Mode,
    /// The caret while editing, anchored to a source offset.
    caret: Option<Caret>,
    /// The open file decoded only through lossy UTF-8 replacement, so
    /// the editing door refuses it.
    lossy: bool,
    /// Caret offsets remembered per file for this session, feeding the
    /// landing precedence on re-entry.
    edit_marks: HashMap<PathBuf, usize>,
    /// The reading position a file switch left behind, the top block's
    /// source offset by canonical path. In memory only: a revisit in
    /// the same session resumes there, a new session starts at the top.
    read_marks: HashMap<PathBuf, usize>,
    /// Session memory of each plain file's reading direction; a book's
    /// rides the persisted positions store instead.
    direction_marks: HashMap<PathBuf, DirectionMode>,
    /// The splice ledger, from the first edit-mode entry until the file
    /// closes or saves; unsaved edits survive mode flips inside it.
    ledger: Option<Ledger>,
    /// The undo stack, living and dying with the ledger; the save point
    /// inside it drives the title asterisk.
    undo: Option<Undo>,
    /// When the worker re-colors the lines below a key: set by a key
    /// that changed the state after its lines, or whose walk fell
    /// short, and fired after the rest.
    rehighlight_at: Option<Instant>,
    /// The lines of the last key, where the worker's resumed sweep cuts
    /// a chunk so that seams are filed there for the next key.
    key_lines: std::ops::Range<usize>,
    /// The first chunk of a resumed sweep lands at once, ahead of the
    /// wave: the lines below the key wait one chunk, not 400 ms.
    flush_first: bool,
    /// The caret's line a seam was asked for, so that one ask is in
    /// flight; cleared when it lands and at every kill.
    caret_seam_for: Option<usize>,
    /// The live generation's seam table per block, from the exact
    /// sweep's arrivals and the keys' walks: what a later sweep resumes
    /// from and converges against (`seams::Table`).
    seams: HashMap<usize, Table>,
    /// The guess in flight, cleared when its arrival lands; nothing
    /// else is asked meanwhile, or the new guess would drop it.
    spec_band: Option<(usize, std::ops::Range<usize>)>,
    /// Per block, the line ranges the landed guesses colored, kept until
    /// the text changes. A band they cover is not asked again, or two
    /// cold blocks near the view alternate without end (issue #9).
    guessed: HashMap<usize, Vec<std::ops::Range<usize>>>,
    /// The unsaved-changes modal and the action it guards.
    confirm: Option<confirm::Confirm>,
    /// The document stashed whole while the help page shows, edits and
    /// layout included, so F1 out and back never touches the disk.
    help_stash: Option<Box<Stash>>,
    /// The rendered page held while its own source is edited. Only the
    /// kinds that render to something other than their bytes park one.
    edit_park: Option<Box<Parked>>,
    /// Files left while they were being edited, which reopen in the
    /// editor. Switching away is not a decision to stop editing;
    /// Escape is, and it clears the entry.
    resume_edit: HashSet<PathBuf>,
    /// The untitled note's file while one is open: `untitled.md` in
    /// Oryx's own folder, removed when the note is saved elsewhere,
    /// discarded or the app quits.
    note_file: Option<PathBuf>,
    /// The folder of the file that was open when the note started,
    /// where its save dialog opens; home when there was none.
    note_from: Option<PathBuf>,
    /// The open file's on-disk identity at last read or write, for the
    /// external-change check.
    disk_seen: Option<(std::time::SystemTime, u64)>,
    /// The open file was not on disk at its open and is not saved yet:
    /// `oryx notes.md` on a name that did not exist. Its first save
    /// creates it, and the disk check watches its path for a file that
    /// someone else puts there first.
    new_file: bool,
    /// The file changed on disk under unsaved edits and the reader was
    /// told. Autosave holds while this stands; a write or a read of our
    /// own clears it.
    disk_conflict: bool,
    /// The earliest next disk check; the check runs on focus and on
    /// interaction frames, never on a timer, so idle stays idle.
    disk_check_at: Instant,
    /// Consecutive checks the open file was missing at. One may be an
    /// editor's save in flight (a temporary file renamed over the
    /// original); the second declares the file deleted.
    disk_misses: u8,
    /// The open file was deleted on disk and the reader was told. For a
    /// file Oryx can write back it is the unsaved mark too: the title's
    /// dot, the question before closing, `Ctrl+S` writing the text back.
    file_deleted: bool,
    /// Started by a running copy as its second window: it never asks
    /// about leftover notes, the first window's question.
    second: bool,
    /// Where to open, when the copy that started this one knew its own
    /// place: taken over the saved position, and never maximized. On
    /// Wayland the desktop places every window and this stays None.
    beside: Option<(i32, i32)>,
    /// Normalized-text offsets of the open file's CRLF endings, for the
    /// ledger's byte-exact emission.
    crlf: Vec<u32>,
    /// The open file breaks its lines with CR alone, which the ledger
    /// writes back for every line.
    cr: bool,
    /// The open file began with a byte order mark, which the ledger
    /// writes back first.
    bom: bool,
    /// Focus mode: the reader's hand had the page last, the wheel, the
    /// scrollbar or a selection with the mouse, and the caret has not
    /// moved since. The page is then in full color (`focus::Frame`).
    /// Set with the editor open alone (`focus_lift`). Cleared when the
    /// caret moves (`focus_back`), when the editor opens and when the
    /// mode comes on.
    focus_lifted: bool,
    /// The blink's current half and when it flips, driven by the timer;
    /// every caret action restarts the visible half.
    blink_visible: bool,
    blink_flip: Instant,
    /// Where the caret was live at the previous frame. The blink stands
    /// still while no caret is live, so a caret that comes back, or that
    /// moves between the text and a field, restarts on the visible half.
    caret_was: Option<CaretAt>,
    /// False until the first frame is drawn.
    drawn_once: bool,
    /// Whether the window has the keyboard focus. In the background the
    /// caret is not painted and its blink timer does not run.
    focused: bool,
    /// What Oryx told the window last about the system's input method.
    /// A window starts with it off, and the mark goes back to off when
    /// the window is made. `sync_input_method` alone sets it after.
    input_method_on: bool,
    /// The composing text of the system's input method, at the caret
    /// of what has the keys.
    composition: method::Composition,
    /// The text caret's bar in the last frame drawn, for the system's
    /// input method. None when that frame placed no text caret.
    text_caret: Option<method::Area>,
    /// The rows of the last frame drawn: where its page began and how
    /// many rows it had. A place of the pointer is read against them.
    shown_rows: Rows,
    /// The caret's area the system was last given.
    caret_sent: method::Sent,
    /// The window's display takes a point for the caret and no area:
    /// X11.
    caret_point: bool,
    /// The input log, open when `ORYX_INPUT_LOG` names a file.
    input_log: Option<input_log::InputLog>,
    /// The pause save's deadline, armed by every edit.
    pause_save: autosave::Pause,
    /// This Oryx's note folder, claimed at the first note and held to
    /// the quit; its lock tells a later launch that this note is alive.
    note_seat: Option<notes::Seat>,
    /// The deadline of the note's safety copy, armed by every edit of
    /// the note. The copy is a net under the save question, never a
    /// save: the unsaved mark and the question stay as they are.
    note_copy: autosave::Pause,
    /// A failed copy was told once for this note.
    note_copy_failed: bool,
    /// Notes left by an Oryx that ended without its save question, the
    /// newest first, their locks held while the question stands.
    leftovers: Vec<notes::Leftover>,
    /// The leftover folder a recovery's second window was started on.
    recover_at_start: Option<PathBuf>,
    /// Text piped in at the launch and the kind asked for, opened once
    /// the window exists.
    piped_at_start: Option<(Vec<u8>, Option<String>)>,
    /// The temporary file piped text lives in, in the note's folder,
    /// gone with it at quit. Saving it asks for a name, as a note does.
    piped_file: Option<PathBuf>,
    /// The transient corner notice, while one holds or fades.
    notice: Option<Notice>,
    /// Reused notice canvas, mirroring the overlay canvas mechanics.
    notice_canvas: Option<OverlayCanvas>,
    /// Set when a frame could not reach the display, with the error's
    /// text: the connection is gone (a compositor that died or refused
    /// the client), no window can say so, and the loop leaves in order
    /// at its next turn so the settings and positions are saved as at
    /// any quit.
    display_lost: Option<String>,
    /// The count's text for the status bar, while the bar is on and
    /// the open file is one that gets a count.
    count_line: Option<String>,
    /// What the status bar keeps between two frames: its icons, and
    /// the place of its texts.
    bar: statusbar::Kept,
    /// What the shown count was taken from; a frame that finds it
    /// changed schedules the next count.
    count_key: Option<CountKey>,
    /// When the next count runs. A change rests first, so a burst of
    /// typing or a selection drag costs one count at its end.
    count_at: Option<Instant>,
    /// The counts run on a thread of their own and come back here with
    /// the number of the count that asked; only the latest one lands.
    count_inbox: (
        std::sync::mpsc::Sender<CountResult>,
        std::sync::mpsc::Receiver<CountResult>,
    ),
    count_asked: u64,
    /// Each count that is out holds a clone, and lets it go when its
    /// figures are ready: more than one owner means a count runs.
    count_live: Arc<()>,
    /// Since when work has run in the background, for the busy sign.
    busy: Busy,
    /// Whether the busy sign showed at the last frame, or at the last frame
    /// asked for it: a frame is asked once when the answer changes.
    busy_shown: bool,
    /// When the page's scrollbar shows and how wide: the pointer over
    /// the page and over the bar's strip, and the page's last scroll.
    page_bar: scrollbar::Bar,
    /// The page's scroll when the reader last asked for a scroll
    /// (`reader_scrolls`), until the next frame takes it: the bar's
    /// time starts there when the scroll then differs. A note no frame
    /// took is dropped when the window goes idle (`about_to_wait`).
    /// Another file, a zoom step, a landing and the view that follows
    /// typing show no bar.
    page_scroll_asked: Option<DocY>,
    /// Whether the pointer is in the window, at `cursor`. Set by a move
    /// inside the window and by `CursorEntered`, cleared by
    /// `CursorLeft` and by a move outside the window.
    pointer_in: bool,
    /// The page shows an open error's message, not the file's text.
    open_failed: bool,
    /// The room the line numbers were last measured to need, with what
    /// it was measured for: the face, the size and the digits. The
    /// measure shapes text, so a frame repeats it only on a change.
    gutter_measured: Option<((String, u32, usize), f32)>,
    /// The width of a character of the editor's column, with the face
    /// and the size it was measured for (`column_char`).
    column_measured: Option<((String, u32), f32)>,
}

/// A finished count: the number of the count that asked, and the
/// corner's line, None for a page that shows no count.
type CountResult = (u64, Option<String>);

/// What a count was taken from. The source's address and length
/// stand for its text: an open or an edit allocates the new text while
/// the old still lives, so the address moves with it.
#[derive(Debug, Clone, PartialEq)]
struct CountKey {
    path: Option<PathBuf>,
    source: (usize, usize),
    selection: Option<Selection>,
    mode: edit::Mode,
    /// The help page or an open error's message stands in the page.
    other_page: bool,
}

/// The pane owning Up, Down, and Enter. There is no focus system: the
/// owner is the pane last acted on, and every ownership-moving event
/// funnels through `owner_after`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyPane {
    Document,
    Sidebar,
}

/// An act that can move key ownership.
#[derive(Debug, Clone, Copy)]
enum PaneAct {
    OpenSidebar,
    CloseSidebar,
    ClickSidebar,
    ClickDocument,
    WheelSidebar,
    WheelDocument,
    /// The keyboard tab switch, an act on the panel.
    SwitchTab,
    /// Activation inside the sidebar; navigation flows keep their keys.
    Enter,
    /// The explicit transfer keys. Left claims only an existing sidebar.
    Left,
    Right,
}

/// The owner after an act. Pure, so the transition table is testable on
/// its own.
fn owner_after(owner: KeyPane, act: PaneAct, sidebar_open: bool) -> KeyPane {
    match act {
        PaneAct::OpenSidebar
        | PaneAct::ClickSidebar
        | PaneAct::WheelSidebar
        | PaneAct::SwitchTab => KeyPane::Sidebar,
        PaneAct::CloseSidebar
        | PaneAct::ClickDocument
        | PaneAct::WheelDocument
        | PaneAct::Right => KeyPane::Document,
        PaneAct::Left if sidebar_open => KeyPane::Sidebar,
        PaneAct::Left | PaneAct::Enter => owner,
    }
}

/// A pointer gesture on the app's own chrome.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    /// Scrollbar thumb, holding the cursor offset from the thumb top.
    Scrollbar(f32),
    /// The sidebar's right edge, holding the cursor offset from it.
    SidebarEdge(f32),
    /// The sidebar's scrollbar thumb; the panel holds the grab.
    SidebarThumb,
}

fn drag_is_edge(drag: Drag) -> bool {
    matches!(drag, Drag::SidebarEdge(_))
}

/// Which pane a touch pan scrolls, fixed where the gesture began.
#[derive(Clone, Copy, PartialEq)]
enum PanTarget {
    Document,
    Sidebar,
    Overlay,
    /// The status bar: a wheel or a swipe on it moves nothing.
    Nothing,
}

struct Gfx {
    window: Arc<Window>,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    /// The window's size in pixels, read at its creation, at each
    /// `Resized` and `ScaleFactorChanged`, and once by each frame. Under
    /// X11 a read of the window's size is a request to the server and
    /// its answer: the events and the helpers read this one
    /// (`App::window_size`).
    size: PhysicalSize<u32>,
}

/// Reused overlay pixmap plus the region the last frame painted.
type OverlayCanvas = (tiny_skia::Pixmap, Option<(f32, f32, f32, f32)>);

impl App {
    fn line_step(&self) -> f32 {
        self.cfg.measures.row(self.cfg.body_size) * self.cfg.zoom
    }

    fn row_h(&self) -> f32 {
        row_height(&self.document, &self.cfg)
    }

    fn doc_height(&self) -> DocY {
        self.layout.as_ref().map(|l| l.height).unwrap_or(0.0)
    }

    /// The window's size as last read (`Gfx::size`). None before the
    /// window exists.
    fn window_size(&self) -> Option<PhysicalSize<u32>> {
        self.gfx.as_ref().map(|g| g.size)
    }

    /// The page's rows: the view's height.
    fn viewport_h(&self) -> f32 {
        self.window_size()
            .map_or(0.0, |size| self.rows(size.height).view as f32)
    }

    /// The rows of a window `window_h` rows high.
    fn rows(&self, window_h: u32) -> Rows {
        Rows::of(
            self.config.status_bar,
            !self.document.comic_file,
            self.scale,
            window_h,
        )
    }

    /// The margin above the page: the page's first row in the window,
    /// as the last frame drew it. The pointer is read against that
    /// frame, which is what it points at.
    fn page_top(&self) -> f32 {
        self.shown_rows.margin as f32
    }

    /// The pointer's height on the page of the last frame (`page_y`).
    fn pointer_y(&self) -> f32 {
        let rows = self.shown_rows;
        page_y(self.cursor.y as f32, rows.margin as f32, rows.view as f32)
    }

    /// The status bar's rows in a window `window_h` rows high.
    fn bar_px(&self, window_h: u32) -> u32 {
        bar_rows(self.config.status_bar, self.scale, window_h)
    }

    /// Whether the pointer is on the status bar, which takes no click
    /// and shows nothing of the page or of the sidebar under it.
    fn over_status_bar(&self) -> bool {
        self.on_status_bar(self.cursor.y)
    }

    /// Whether a height of the window is on the status bar.
    fn on_status_bar(&self, y: f64) -> bool {
        let Some(height) = self.window_size().map(|size| size.height) else {
            return false;
        };
        let bar = self.bar_px(height);
        bar > 0 && y >= f64::from(height - bar)
    }

    /// Whether a press of the right button at the pointer copies the
    /// selection (`right_click_copies`). A dialog owns the mouse as it
    /// does for the other buttons, and a touch pan mutes it. With the
    /// setting off nothing else is read.
    fn right_press_copies(&self) -> bool {
        if !self.config.copy_on_right_click || self.mouse_muted() {
            return false;
        }
        let selected = self.selection.is_some_and(|sel| !sel.is_empty());
        let on_sidebar = self.sidebar.is_some() && (self.cursor.x as f32) < self.inset();
        let target = pan_target(
            self.overlay.is_some() || self.confirm.is_some(),
            self.over_status_bar(),
            on_sidebar,
        );
        let (x, y) = self.ui_cursor();
        let on_field = self.logical_width().is_some_and(|width| {
            let search = self.search.as_ref().is_some_and(|state| {
                search::bar_hit(width, state.replace.is_some(), x, y).is_some()
            });
            search
                || (self.goto.is_some() && goto::bar_hit(width, x, y))
                || (self.path_ask.is_some() && pathfield::bar_hit(width, x, y))
        });
        right_click_copies(self.config.copy_on_right_click, selected, target, on_field)
    }

    /// The caret's line, and its column when it is counted, both from
    /// 1, for the status bar. None when the editor is closed.
    fn caret_place(&self) -> Option<(usize, Option<usize>)> {
        if self.mode != edit::Mode::Edit {
            return None;
        }
        let offset = self.caret?.offset;
        let BlockKind::CodeBlock { lines, .. } = &self.document.blocks.first()?.kind else {
            return None;
        };
        let source = &self.document.source;
        let row = lines.row_at(source, offset)?;
        // The row after the last line break has no line of its own:
        // it starts at the text's end.
        let start = lines.line_start(row).unwrap_or(source.len());
        Some((row + 1, statusbar::column(source, start, offset)))
    }

    /// What the status bar shows, but for the path, the count and the
    /// sign, which the frame hands over.
    fn bar_facts(&self) -> statusbar::Facts<'static> {
        let active = if self.sidebar.is_none() {
            statusbar::Active::Alone
        } else if self.key_pane == KeyPane::Sidebar && self.mode == edit::Mode::Read {
            statusbar::Active::Sidebar
        } else {
            statusbar::Active::Document
        };
        let modified = self.undo.as_ref().is_some_and(Undo::is_dirty)
            || (self.file_deleted && self.writable());
        let direction = match self.cfg.direction {
            DirectionMode::Auto => None,
            DirectionMode::Ltr => Some(statusbar::Forced::Ltr),
            DirectionMode::Rtl => Some(statusbar::Forced::Rtl),
        };
        let percent = (self.user_zoom * 100.0).round() as u32;
        // The room of the count, by the file's name alone: the frame
        // builds no count job, which would copy a selection's text.
        let counted = self.help_stash.is_none() && !self.open_failed;
        let count_scope = self
            .path
            .as_deref()
            .filter(|_| counted)
            .and_then(|path| count::scope(load::detect(path)));
        statusbar::Facts {
            active,
            editing: self.mode == edit::Mode::Edit,
            modified,
            path: "",
            size: shown_size(self.disk_seen, self.file_deleted, self.on_note()),
            focus: self.config.focus_mode,
            typewriter: self.config.typewriter_mode,
            direction,
            zoom: (percent != 100).then_some(percent),
            caret: self.caret_place(),
            count: None,
            count_scope,
            busy: false,
        }
    }

    /// Notes a scroll the reader asked for, from the scroll the page
    /// stands at: the next frame shows the page's bar when the view
    /// moved (`page_scroll_asked`).
    fn reader_scrolls(&mut self) {
        self.page_scroll_asked.get_or_insert(self.view.scroll_y);
    }

    /// Reads what is under the pointer after an event that can change
    /// it and draws no frame of its own, and asks for a frame when the
    /// answer changed. A tooltip follows the pointer, so each event
    /// with one up asks for a frame.
    fn point(&mut self) {
        if self.read_pointer() || self.tooltip.is_some() {
            self.request_redraw();
        }
    }

    /// Whether nothing holds the mouse: no dialog, no drag, no
    /// selection and no touch.
    fn hover_free(&self) -> bool {
        !self.mouse_muted()
            && self.confirm.is_none()
            && self.overlay.is_none()
            && !self.search_drag
            && self.drag.is_none()
            && !self.selecting()
    }

    fn scroll_to(&mut self, y: DocY) {
        let (view, page) = self.page();
        view.scroll_to(&page, y);
        self.after_scroll();
    }

    /// What a rule of the view that scrolled the page leaves to the
    /// window: a frame, which reads what came under the pointer.
    fn after_scroll(&mut self) {
        if !std::mem::take(&mut self.view.moved) {
            return;
        }
        if let Some(gfx) = self.gfx.as_ref() {
            gfx.window.request_redraw();
        }
    }

    /// The view and what its rules read of the page (`view::Page`).
    fn page(&mut self) -> (&mut View, Page<'_>) {
        let view_h = self.viewport_h();
        self.page_at(view_h)
    }

    /// As `page`, in a view `view_h` tall: a frame reads the height of
    /// the window once.
    fn page_at(&mut self, view_h: f32) -> (&mut View, Page<'_>) {
        // A drag of the scrollbar's thumb names its own landing
        // (`drag_to`): the view follows the hand to it.
        let pointing = self.drag.is_some() && !matches!(self.drag, Some(Drag::Scrollbar(_)));
        let gesture = pointing || self.selecting() || self.overlay_mouse;
        (
            &mut self.view,
            Page {
                doc: &self.document,
                lay: self.layout.as_ref(),
                pass: self.pass.as_ref(),
                theme: &self.theme,
                fonts: &mut self.fonts,
                media: &mut self.media,
                cfg: &self.cfg,
                width: self.layout_width,
                view_h,
                editing: self.mode == edit::Mode::Edit,
                caret: self.caret,
                parse_pending: self.parse_pending,
                exporting: self.export.is_some(),
                searching: self.search.is_some(),
                gesture,
                on_dialog: self.overlay_mouse,
                typewriter: self.config.typewriter_mode,
            },
        )
    }

    /// The height the scroll is held against in a view `view_h` tall
    /// (`Page::limit`): the page's, and in typewriter mode the empty
    /// space under it. The caller gives the view's height.
    fn scroll_limit(&mut self, view_h: f32) -> DocY {
        self.page_at(view_h).1.limit()
    }

    fn scroll_by(&mut self, delta: f32) {
        self.reader_scrolls();
        // A sideways step of the wheel or of a touchpad comes as a step
        // of zero: the view does not move, and the band stays.
        if delta != 0.0 {
            self.focus_lift();
        }
        let (view, page) = self.page();
        view.scroll_by(&page, delta);
        self.after_scroll();
    }

    fn page_step(&self) -> f32 {
        (self.viewport_h() - self.line_step()).max(self.line_step())
    }

    /// Executes a shortcut resolved by the keymap.
    fn run_command(&mut self, cmd: Command, event_loop: &ActiveEventLoop) {
        match cmd {
            Command::OpenFile => self.open_dialog(),
            Command::Export => self.export_now(),
            Command::Reload => self.reload(),
            Command::Refetch => self.refetch(),
            Command::Sidebar => self.toggle_sidebar(),
            Command::HiddenFiles => self.toggle_hidden_files(),
            Command::GoToLine => self.open_goto(),
            Command::Help => self.toggle_help(),
            Command::Settings => self.toggle_settings(),
            Command::ThemeBrowser => self.toggle_theme_browser(),
            // In a comic the zoom triad walks the display states
            // instead: the same keys, discrete fits.
            Command::ZoomIn => {
                if self.document.comic_file {
                    self.step_comic_fit(1);
                } else {
                    self.user_zoom = settings::step_zoom(self.user_zoom, settings::ZOOM_STEP);
                    self.apply_zoom();
                }
            }
            Command::ZoomOut => {
                if self.document.comic_file {
                    self.step_comic_fit(-1);
                } else {
                    self.user_zoom = settings::step_zoom(self.user_zoom, -settings::ZOOM_STEP);
                    self.apply_zoom();
                }
            }
            Command::ZoomReset => {
                if self.document.comic_file {
                    let height = self.viewport_h();
                    self.set_comic_fit(ComicFit::Page { height });
                } else {
                    self.user_zoom = 1.0;
                    self.apply_zoom();
                }
            }
            Command::Justify => self.toggle_justify(),
            Command::Direction => self.cycle_direction(),
            Command::Typewriter => {
                let on = !self.config.typewriter_mode;
                self.set_typewriter(on);
                config::save(&self.config);
                self.show_notice(Info, typewriter_notice(on));
            }
            Command::Focus => {
                let on = !self.config.focus_mode;
                self.set_focus(on, self.config.focus_lines);
                config::save(&self.config);
                self.show_notice(Info, focus_notice(on));
            }
            Command::SelectAll => self.select_all(),
            Command::CopyText => {
                self.copy_selection(false);
            }
            Command::CopyMarkdown => {
                self.copy_selection(true);
            }
            Command::Find => self.open_search(),
            Command::FindNext => self.step_search(true),
            Command::FindPrev => self.step_search(false),
            Command::Replace => self.open_replace(),
            Command::Regex => self.toggle_search_regex(),
            // The page states fit whole pages, so the vertical keys turn
            // them; the strip scrolls freely but its page keys snap to
            // page tops, so a page turn always means the drawn page.
            Command::LineUp => {
                if self.comic_paged() {
                    self.comic_page_step(-1);
                } else {
                    self.scroll_by(-self.line_step());
                }
            }
            Command::LineDown => {
                if self.comic_paged() {
                    self.comic_page_step(1);
                } else {
                    self.scroll_by(self.line_step());
                }
            }
            Command::PaneLeft => {
                self.move_ownership(PaneAct::Left);
                // The keyboard's row comes into view: the sign that the
                // keys are in the panel, beside the status bar's pill.
                if self.sidebar_owns_keys() {
                    if let Some(side) = self.sidebar.as_mut() {
                        side.reveal_keys(&mut self.outline);
                    }
                    self.request_redraw();
                }
            }
            Command::PaneRight => self.move_ownership(PaneAct::Right),
            Command::SidebarTab => self.switch_sidebar_tab(),
            Command::PageUp => {
                if self.document.comic_file {
                    self.comic_page_step(-1);
                } else {
                    self.scroll_by(-self.page_step());
                }
            }
            Command::PageDown => {
                if self.document.comic_file {
                    self.comic_page_step(1);
                } else {
                    self.scroll_by(self.page_step());
                }
            }
            Command::Back => self.step_history(false),
            Command::Forward => self.step_history(true),
            Command::Top => {
                self.push_jump();
                self.reader_scrolls();
                let (view, page) = self.page();
                view.go_top(&page);
                self.after_scroll();
            }
            Command::Bottom => {
                self.push_jump();
                self.reader_scrolls();
                let (view, page) = self.page();
                view.go_bottom(&page);
                self.after_scroll();
            }
            Command::Edit => self.toggle_edit(),
            Command::Cut => self.cut_selection(),
            Command::BulletList => self.list_lines(edit::manners::ListKind::Bullet),
            Command::NumberedList => self.list_lines(edit::manners::ListKind::Numbered),
            Command::TaskList => self.list_lines(edit::manners::ListKind::Task),
            Command::Quote => self.quote_lines(),
            Command::Heading(level) => self.heading_lines(level),
            Command::TaskToggle => self.toggle_tasks(),
            Command::Bold => self.toggle_mark("**"),
            Command::Italic => self.toggle_mark("*"),
            Command::Code => self.toggle_mark("`"),
            Command::Link => self.insert_link(),
            Command::Case => self.cycle_case(),
            Command::MoveLineUp => self.move_lines(true),
            Command::MoveLineDown => self.move_lines(false),
            Command::DuplicateLines => self.duplicate_lines(),
            Command::DeleteLines => self.delete_lines(),
            Command::Comment => self.comment_lines(),
            Command::Paste => self.paste_clipboard(false),
            Command::PasteFull => self.paste_clipboard(true),
            Command::Undo => self.undo_edit(),
            Command::Redo => self.redo_edit(),
            Command::Save => {
                self.save();
            }
            Command::SaveAs => {
                self.save_as();
            }
            Command::NewFile => {
                if self.guard_unsaved(confirm::Pending::New) {
                    self.new_file();
                }
            }
            Command::NewNote => self.new_note(),
            // The Escape ladder, innermost out. The overlay branch
            // catches it upstream; the find bar rung is normally spent
            // there too and stands here for totality.
            Command::Quit => {
                let act = edit::escape(
                    self.mode,
                    self.path_ask.is_some() || self.goto.is_some(),
                    self.search.is_some(),
                    self.selection.is_some_and(|s| !s.is_empty()),
                );
                match act {
                    // The dispatch gives the path field the keys before
                    // the go to line field, so it is the inner of the two.
                    edit::EscapeAct::CloseField => {
                        if self.path_ask.is_some() {
                            self.close_path_ask();
                        } else {
                            self.close_goto();
                        }
                    }
                    edit::EscapeAct::CloseFind => self.close_search(),
                    edit::EscapeAct::ClearSelection => {
                        self.selection = None;
                        self.sel_anchor = None;
                        self.band = None;
                        self.request_redraw();
                    }
                    edit::EscapeAct::LeaveEdit => self.leave_edit(),
                    edit::EscapeAct::Quit => {
                        // While the help page shows, Escape means
                        // leaving it; the sidebar stays as it stands
                        // either way, hiding belongs to Ctrl+Shift+B.
                        if self.help_stash.is_some() {
                            self.help_return();
                        } else if self.guard_unsaved(confirm::Pending::Quit) {
                            self.quit(event_loop);
                        }
                    }
                }
            }
        }
    }

    /// Answers Ctrl+E through the door table; a refusal shows the
    /// notice instead of the mode.
    fn toggle_edit(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        match edit::toggle(self.mode, load::detect(&path), self.lossy) {
            Ok(edit::Mode::Edit) => self.enter_edit(),
            Ok(edit::Mode::Read) => self.leave_edit(),
            Err(refusal) => self.show_notice(Failed, refusal.message()),
        }
    }

    /// Opens the editor on the file's own bytes. A code or text file
    /// already shows them, so nothing swaps and the caret appears;
    /// markdown parks its rendered page and puts its source on screen
    /// in its place.
    fn enter_edit(&mut self) {
        let Some(kind) = self.path.as_deref().map(load::detect) else {
            return;
        };
        // A page parked mid-stream would be a prefix, and the worker's
        // delivery would swap it under the return. Landing it first
        // costs nothing on the kinds that never stream.
        self.finish_parse();
        let view_h = self.viewport_h();
        let remembered = self
            .path
            .as_ref()
            .and_then(|p| self.edit_marks.get(p))
            .copied();
        let sel = self.selection.filter(|s| !s.is_empty());
        // A landing that still waits for the layout is where the reader
        // stands: the editor opens there, not on the view the landing
        // has not reached yet, and the landing is dropped, or it would
        // move the view away from the caret later.
        let waiting = waiting_place(self.view.pending_row, self.view.pending_offset, None)
            .filter(|_| sel.is_none());
        // A jump to the end that still waits is the reader's last
        // movement, and opening the editor is not one.
        let end_waits = self.view.end_waits();
        // The picture of the wait shows rows the layout does not hold:
        // the caret is read on it, as a click there is.
        let pictured = if sel.is_none() {
            self.caret_on_picture(remembered, view_h)
        } else {
            None
        };
        self.view.drop_waits_keep_steps();
        let (offset, below, image_bottom) = match (pictured, waiting, self.layout.as_ref()) {
            (Some((caret, mark)), ..) => (caret.offset, mark.place.below, None),
            (None, Some(place), _) => {
                let caret = waiting_caret(&self.document.source, place, remembered);
                (caret::clamp(&self.document, caret), place.below, None)
            }
            (None, None, Some(lay)) => {
                let offset = caret::landing(
                    lay,
                    &self.document,
                    sel.as_ref(),
                    remembered,
                    self.view.scroll_y,
                    view_h,
                );
                let below = caret::place_box(lay, &self.document, offset, view_h)
                    .map_or(0.0, |(y, h)| caret::held(y, h, self.view.scroll_y, view_h));
                let bottom = caret::image_bottom(lay, &self.document, offset, self.view.scroll_y);
                (offset, below, bottom)
            }
            // The path a reload and a file switch take: the layout is
            // fresh and the file may have shrunk since the mark was set.
            (None, None, None) => (
                caret::clamp(&self.document, remembered.unwrap_or(0)),
                0.0,
                None,
            ),
        };
        let page_scroll = self.view.scroll_y;
        self.mode = edit::Mode::Edit;
        self.caret = Some(Caret::at(offset));
        // The editor opens on its caret: focus mode shows its band.
        self.focus_lifted = false;
        self.ensure_ledger();
        self.refresh_title();
        let text = Arc::clone(&self.document.source);
        if let Some(source) = edit::source_document(kind, &text) {
            let parked = Parked {
                document: std::mem::replace(&mut self.document, source),
                layout: self.layout.take(),
                pass: self.pass.take(),
                scroll_y: self.view.scroll_y,
                layout_width: self.layout_width,
                edits: Ledger::new(Arc::clone(&text), Vec::new()),
                cfg: self.cfg.clone(),
                theme: self.theme.clone(),
            };
            self.edit_park = Some(Box::new(parked));
            // The justification is the page's: the source view has none,
            // and its rows are those of a file of lines.
            self.cfg.justify = justify_pref(&self.config, &self.document);
            self.cfg.measures = self.wanted_measures();
            self.swapped_document(None, None);
            // The reading scroll means nothing in the source view: the
            // two documents share no coordinate but the bytes. The row
            // the caret landed on takes the height its line had on the
            // page, so the line does not move under the reader's eyes.
            // A tall image the page is scrolled into has no line in view
            // to hold: its row ends where the image's bottom was, so the
            // text under the image keeps its place instead.
            let below = image_bottom.map_or(below, |bottom| {
                let row_h = row_height(&self.document, &self.cfg);
                caret::held(bottom - DocY::from(row_h), row_h, page_scroll, view_h)
            });
            self.seat_editor_on(Place {
                offset,
                below,
                line: false,
            });
        } else if let Some((_, mark)) = pictured {
            // The caret's row is seated where the picture shows it,
            // and the picture stays until the measure reaches the row.
            let (view, mut page) = self.page();
            view.opened_on_picture(&mut page, mark);
            self.after_scroll();
        } else if waiting.is_some() {
            // A code or text file keeps its document, and the landing
            // that waited is now the caret's.
            self.seat_editor_on(Place {
                offset,
                below,
                line: false,
            });
        } else if end_waits && sel.is_none() {
            // The end that waited is where the reader stands: the
            // caret goes there as `Ctrl+End` puts it in the editor, and
            // its line is seated when the measure reaches it. The
            // caret put there is not a caret key of the reader: the
            // steps of the history that wait stay.
            let steps = self.view.steps_held;
            self.step_caret(Motion::DocEnd);
            self.view.steps_held = steps;
        } else if end_waits {
            // The caret is on the selection, and the view still goes
            // to the end when the measure reaches it.
            self.view.hold_end();
        }
        // The caret owns the keys; a sidebar holding them would strand
        // the arrows. Same funnel as the Right key's explicit handoff.
        self.move_ownership(PaneAct::Right);
        self.wake_caret();
        self.request_redraw();
    }

    /// The caret and the seat of its row when `Ctrl+E` is read on the
    /// picture of the wait the last frame painted
    /// (`View::opens_on_picture`, `open_on_picture`). `remembered` is
    /// the caret the file was left with. None when the editor opens on
    /// the layout or on a place that waits.
    fn caret_on_picture(
        &mut self,
        remembered: Option<usize>,
        view_h: f32,
    ) -> Option<(Caret, ClickMark)> {
        let painted = self.preview.as_ref().and_then(|frame| frame.painted);
        let opens = {
            let (view, page) = self.page();
            view.opens_on_picture(&page, painted.is_some())
        };
        let (frame, (top, _)) = (self.preview.as_ref()?, painted.filter(|_| opens)?);
        open_on_picture(&frame.preview, remembered, DocY::from_bits(top), view_h)
    }

    /// The state that belongs to a document rather than to the file,
    /// reset after either crossing swaps one for the other: the layout
    /// and its pass, the painted band, a selection that anchors on the
    /// old model, and the highlight worker. A restored page brings its
    /// own layout back; a fresh one passes None and the next frame
    /// places it. The outline is not reset here: it describes the
    /// rendered page and outlives the trip into the source.
    fn swapped_document(&mut self, layout: Option<LayoutDoc>, pass: Option<LayoutPass>) {
        self.layout = layout;
        self.pass = pass;
        self.band = None;
        self.pending_band_for = None;
        self.view.pending_row = None;
        self.selection = None;
        self.sel_anchor = None;
        self.occurrences = None;
        // Every comic opens in the strip; the state never follows a
        // document swap.
        self.cfg.comic = ComicFit::Width;
        self.close_search();
        self.close_goto();
        self.start_highlight(load::pending(&self.document));
    }

    /// Puts the row holding the place's offset at its height in the
    /// editor: at the top the way an outline jump lands, in the middle
    /// for a jump to a line, or where a crossing found the line on the
    /// page, never the way a typed caret is kept in view. A placed row
    /// answers exactly; past the placed height the block table answers
    /// by line index, which is what a source view is indexed by, and
    /// inside a very long line the row is read in its piece
    /// (`Page::row_landing`).
    fn seat_editor_on(&mut self, place: Place) {
        let (view, mut page) = self.page();
        view.seat_editor_on(&mut page, place);
        self.after_scroll();
    }

    /// Rebuilds the page held behind the editor from the buffer, which
    /// a save makes the file, when its bytes moved. The outline
    /// refreshes with it, and the next return costs no parse, since the
    /// parked page is the buffer's own render again.
    fn refresh_parked_page(&mut self) {
        let Some(kind) = self
            .path
            .as_deref()
            .map(|path| load::detect_with_text(path, &self.document.source))
        else {
            return;
        };
        let Some(parked) = self.edit_park.as_mut() else {
            return;
        };
        // A clean ledger of the edits since the park means the page's
        // own bytes; a dirty one may still, after edits that cancelled,
        // and the bytes then say.
        if !parked.edits.is_dirty() || parked.document.source == self.document.source {
            return;
        }
        let page = edit::rendered_document(kind, &self.document.source);
        self.outline = OutlineTree::build(&page);
        parked.edits = Ledger::new(Arc::clone(&page.source), Vec::new());
        parked.document = page;
        parked.layout = None;
        parked.pass = None;
    }

    /// Back to reading; the caret offset is remembered for this file so
    /// re-entry lands where editing stopped. A parked page returns
    /// whole when no byte changed, and is rebuilt from the buffer when
    /// one did, so unsaved edits show on the page and not just on disk.
    fn leave_edit(&mut self) {
        // A re-coloring the editor still owed: a markdown page starts
        // its coloring afresh below, so its timer is dropped (firing on
        // the page, it would restart the worker with nothing and kill
        // that coloring between chunks). A code file keeps its document
        // and gets its resumed sweep now; dropped, the re-coloring
        // never came, and the frontier stayed at the edit.
        if self.edit_park.is_some() {
            self.rehighlight_at = None;
        } else if self.rehighlight_at.take().is_some() {
            self.rehighlight_edited();
        }
        // The replace row is an editor tool; reading keeps the plain bar.
        let dropped = self.search.as_mut().and_then(|state| state.replace.take());
        if let Some(row) = dropped {
            self.last_replace = row.field.text().to_string();
        }
        let left_at = self.caret.map(|c| c.offset);
        // Read in the editor, before the page returns: the height of
        // the caret's row on the screen, which its line keeps.
        let below = left_at
            .zip(self.layout.as_ref())
            .and_then(|(offset, lay)| {
                caret::place_box(lay, &self.document, offset, self.viewport_h())
            })
            .map_or(0.0, |(y, h)| {
                caret::held(y, h, self.view.scroll_y, self.viewport_h())
            });
        // A landing on the caret that still waits for the layout: the
        // view has not followed the caret yet, so the height the
        // landing asked for answers, not the screen.
        let waiting =
            left_at.and_then(|caret| waiting_place(self.view.pending_row, None, Some(caret)));
        let below = waiting.map_or(below, |place| place.below);
        if let (Some(path), Some(c)) = (self.path.clone(), self.caret) {
            self.edit_marks.insert(path, c.offset);
        }
        self.mode = edit::Mode::Read;
        self.caret = None;
        self.refresh_title();
        if let Some(path) = self.path.as_ref() {
            self.resume_edit.remove(path);
        }
        if let Some(parked) = self.edit_park.take() {
            // Every edit of the editor goes through the park's ledger: a
            // clean one means the bytes are the page's, and the bytes are
            // compared only behind a dirty one.
            debug_assert!(
                parked.edits.is_dirty() || parked.document.source == self.document.source,
                "an edit reached the buffer past the park's ledger"
            );
            let unchanged =
                !parked.edits.is_dirty() || parked.document.source == self.document.source;
            if unchanged {
                // The held outline describes this very page; rebuilding
                // it here would cost a parse of the whole page for nothing.
                self.document = parked.document;
                self.layout_width = parked.layout_width;
                // The page takes its justification and its measures back
                // before its kept layout is weighed against the settings
                // of the moment.
                self.cfg.justify = justify_pref(&self.config, &self.document);
                self.cfg.measures = self.wanted_measures();
                let (layout, pass) = kept_layout(
                    parked.layout,
                    parked.pass,
                    same_layout(&self.cfg, &parked.cfg),
                    self.theme == parked.theme,
                );
                self.swapped_document(layout, pass);
            } else {
                let text = Arc::clone(&self.document.source);
                let kind = self
                    .path
                    .as_deref()
                    .map(|path| load::detect_with_text(path, &text));
                if let Some(kind) = kind {
                    self.document = edit::rendered_document(kind, &text);
                }
                self.cfg.justify = justify_pref(&self.config, &self.document);
                self.cfg.measures = self.wanted_measures();
                self.swapped_document(None, None);
                self.outline = OutlineTree::build(&self.document);
            }
            // The page the reader came in from, then the row they are
            // leaving on, at the height it had in the editor: a restored
            // layout answers exactly, and a page still to be laid out
            // answers through the pending target once it reaches that
            // far. A line the page shows no row for, an image or a
            // blank line, goes through the pending target too, which
            // stands its block at that height.
            // What waited in the source view, a view kept at an edit
            // among it, counts the rows of the editor: it goes with it.
            self.view.drop_waits_keep_steps();
            self.view.scroll_y = parked.scroll_y;
            if let Some(offset) = left_at {
                match self
                    .layout
                    .as_ref()
                    .and_then(|lay| caret::row_top(lay, &self.document, offset))
                {
                    Some(y) => self.scroll_to(caret::seated(y, below)),
                    None => {
                        self.view.pending_offset = Some(Place {
                            offset,
                            below,
                            line: true,
                        })
                    }
                }
            }
        } else {
            // No parked page: a code or text file, which keeps its
            // document, or an editor left for another file or a
            // reload. A row that waits still lands while reading, and
            // so does the row of a caret kept at its height.
            let (view, mut page) = self.page();
            view.caret_left(&mut page, left_at);
            self.after_scroll();
        }
        self.request_redraw();
    }

    /// Restarts the blink at full visibility, as every caret action
    /// does, so the caret never blinks away mid-motion.
    fn wake_caret(&mut self) {
        self.blink_visible = true;
        self.blink_flip = Instant::now() + CARET_BLINK;
    }

    /// What has the keys: the first that is open in the order of the
    /// route of a press (`route::Open::owner`), then the text.
    fn key_owner(&self) -> KeyOwner {
        route::Open {
            question: self.confirm.is_some(),
            dialog: self
                .overlay
                .as_ref()
                .map(|overlay| overlay.field_has_keys()),
            path: self.path_ask.is_some(),
            goto: self.goto.is_some(),
            search: self.search.is_some(),
            editing: self.mode == edit::Mode::Edit,
            markdown_source: self.markdown_source(),
        }
        .owner()
    }

    fn caret_now(&self) -> Option<CaretAt> {
        live_caret(
            self.key_owner(),
            self.mode == edit::Mode::Edit,
            self.focused,
        )
    }

    /// Where the caret is live for this frame. A caret that comes back
    /// (a dialog closed, the window focused again, the editor opened) or
    /// moves between the text and a field starts on the visible half,
    /// since the blink stood still or belonged to the other caret.
    fn follow_caret(&mut self, owner: KeyOwner) -> Option<CaretAt> {
        let live = live_caret(owner, self.mode == edit::Mode::Edit, self.focused);
        let was = std::mem::replace(&mut self.caret_was, live);
        if live.is_some() && live != was {
            self.wake_caret();
        }
        live
    }

    /// What an event of the input method is read in: the setting, what
    /// has the keys, the mode, and whether the keys take text there.
    fn method_at(&self) -> method::At {
        let dialog_text = self
            .overlay
            .as_ref()
            .is_some_and(|overlay| overlay.field_takes_text());
        method::At::new(
            self.config.input_method,
            self.key_owner(),
            self.mode == edit::Mode::Edit,
            self.caret.is_some(),
            dialog_text,
        )
    }

    /// Turns the system's input method on or off for the window when
    /// the rule's answer changes. It runs once per pass of the loop, so
    /// the answer follows what the last events left: a field opened,
    /// the editor entered. With the setting off the answer is always
    /// off, and the window is never asked.
    ///
    /// The focus is not in the rule. The system takes the input method
    /// from a window that loses the focus by itself, and under X11 an
    /// off and an on make a new input context, which starts on the
    /// first keyboard of the input method.
    fn sync_input_method(&mut self) {
        let wanted = self.method_at().wanted();
        if wanted == self.input_method_on {
            return;
        }
        let Some(gfx) = self.gfx.as_ref() else {
            return;
        };
        gfx.window.set_ime_allowed(wanted);
        self.input_method_on = wanted;
        // The system forgets the caret's place at each turn on.
        self.caret_sent.forget();
        if let Some(log) = self.input_log.as_mut() {
            log.write(&input_log::Record::Allowed(wanted));
        }
    }

    /// Forgets a composing text that no longer shows: what has the
    /// keys or the mode changed, or the rule's answer went off. It
    /// runs before each event of the window and before the rule is
    /// read, so each reader of the composition finds it settled, and
    /// the code that moves the keys has no call to make.
    fn settle_composition(&mut self) {
        if self.composition.is_empty() {
            return;
        }
        if self.composition.settle(self.method_at()) {
            self.request_redraw();
        }
    }

    /// Forgets the composing text whatever has the keys: the window
    /// lost the focus, or another document took the open one's place.
    fn drop_composition(&mut self) {
        if self.composition.clear() {
            self.request_redraw();
        }
    }

    /// An event of the system's input method. With the setting off it
    /// does nothing.
    fn method_event(&mut self, event: &Ime, event_loop: &ActiveEventLoop) {
        let at = self.method_at();
        let event = match event {
            Ime::Enabled => {
                // On Wayland the protocol resets the caret's place at
                // each enable. The other platforms get the same area
                // once more.
                self.caret_sent.forget();
                method::Event::Enabled
            }
            Ime::Disabled => method::Event::Disabled,
            Ime::Preedit(text, cursor) => method::Event::Composing {
                text,
                cursor: *cursor,
            },
            Ime::Commit(text) => method::Event::Commit(text),
        };
        let showed = self.composition.shown(at).is_some();
        let outcome = self.composition.event(at, event);
        if outcome.redraw {
            self.request_redraw();
        }
        // Under X11 ibus takes the caret's point only from an input
        // context that a key has reached, so the point given at the
        // turn on is lost when the caret has not moved since: it is
        // given again when a composition opens.
        if self.caret_point && !showed && self.composition.shown(at).is_some() {
            self.caret_sent.forget();
        }
        // A letter of a composition is typing. In the editor it does
        // what a typed key does to the view: a fling stops, the view
        // goes to the caret, and what waited for another place is
        // dropped.
        if outcome.composed && matches!(self.key_owner(), KeyOwner::Text | KeyOwner::Code) {
            self.fling = None;
            self.view.owe_caret();
            self.focus_back();
        }
        if let Some((to, text)) = outcome.commit {
            self.type_commit(to, text, event_loop);
        }
    }

    /// Types committed text: its reader gets it as a character key
    /// with no modifier, so the reader's own guards apply and the text
    /// does there what the key does. The search bar searches again, a
    /// selection in the editor is replaced or wrapped, the go to line
    /// field refuses what is neither a digit nor a colon. In the
    /// editor, a text with a line break or a tab is typed as a paste
    /// types it, under the key's guard of a caret
    /// (`method::typed_in_editor`).
    fn type_commit(&mut self, to: CommitTo, text: &str, event_loop: &ActiveEventLoop) {
        self.fling = None;
        let key = Key::Character(SmolStr::new(text));
        match to {
            CommitTo::Editor => match method::typed_in_editor(text) {
                Typed::Key(typed) => {
                    let typed = Key::Character(SmolStr::new(typed));
                    self.edit_key(&typed, false, false, false);
                }
                Typed::Text(typed) => {
                    if self.caret.is_some() {
                        self.type_over(&typed, Kind::Structural);
                    }
                }
                Typed::Nothing => {}
            },
            CommitTo::Field(Field::Search) => {
                self.search_key(&key, false, false, false);
            }
            CommitTo::Field(Field::Path) => {
                self.path_key(&key, false, false, false, false, event_loop);
            }
            CommitTo::Field(Field::GoTo) => {
                self.goto_key(&key, false, false, false);
            }
            CommitTo::Dialog => {
                if let Some(overlay) = self.overlay.as_mut() {
                    let result = overlay.key(&key, false, false);
                    self.overlay_result(result);
                }
            }
        }
        self.wake_field_caret();
    }

    /// The caret's bar of what has the keys, in the window's physical
    /// pixels: the text caret of the last frame, or the caret of the
    /// field's last paint.
    fn caret_area(&self) -> Option<method::Area> {
        let field = match self.key_owner() {
            KeyOwner::Text | KeyOwner::Code => return self.text_caret,
            KeyOwner::Search => {
                let state = self.search.as_ref()?;
                if state.replace_focused() {
                    state.replace_view.caret
                } else {
                    state.query_view.caret
                }
            }
            KeyOwner::Path => self.path_ask.as_ref()?.view.caret,
            KeyOwner::Dialog { field: true } => self.overlay.as_ref()?.caret_area()?,
            KeyOwner::GoTo | KeyOwner::Question | KeyOwner::Dialog { field: false } => {
                return None;
            }
        };
        let [x, y, w, h] = field.map(|side| (side * self.scale).round());
        Some(method::Area {
            x: x as i32,
            y: y as i32,
            w: (w as u32).max(1),
            h: h as u32,
        })
    }

    /// Gives the system the caret's area while the input method is on,
    /// when it is not the one it has. It runs after `sync_input_method`:
    /// an area given while the input method is off is dropped.
    fn sync_caret_area(&mut self) {
        if !self.input_method_on {
            return;
        }
        let area = self.caret_area();
        let renewed = self.caret_sent.is_forgotten();
        let Some(area) = self.caret_sent.due(true, area) else {
            return;
        };
        let Some(gfx) = self.gfx.as_ref() else {
            return;
        };
        let ((x, y), (w, h)) = method::caret_spot(area, self.caret_point);
        let size = PhysicalSize::new(w, h);
        // winit keeps the point of an X11 input context and drops one
        // equal to it: a point given again goes one pixel off first.
        if renewed && self.caret_point {
            gfx.window
                .set_ime_cursor_area(PhysicalPosition::new(x, y + 1), size);
        }
        gfx.window
            .set_ime_cursor_area(PhysicalPosition::new(x, y), size);
    }

    /// Writes an event of the keyboard or of the input method to the
    /// input log, as it arrives and before the window acts on it.
    fn log_input(&mut self, event: &WindowEvent) {
        let record = match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => input_log::Record::Key(input_log::KeyRecord {
                pressed: event.state == ElementState::Pressed,
                logical: input_log::key_name(&event.logical_key),
                keycap: input_log::key_name(&event.key_without_modifiers()),
                code: input_log::code_name(event.physical_key),
                text: event.text.as_ref().map(|text| text.to_string()),
                repeat: event.repeat,
                synthetic: *is_synthetic,
                mods: log_mods(self.modifiers),
                owner: self.key_owner(),
                editing: self.mode == edit::Mode::Edit,
            }),
            WindowEvent::Ime(Ime::Enabled) => input_log::Record::Enabled,
            WindowEvent::Ime(Ime::Disabled) => input_log::Record::Disabled,
            WindowEvent::Ime(Ime::Preedit(text, cursor)) => input_log::Record::Preedit {
                text: text.clone(),
                cursor: *cursor,
            },
            WindowEvent::Ime(Ime::Commit(text)) => input_log::Record::Commit(text.clone()),
            WindowEvent::Focused(on) => input_log::Record::Focus(*on),
            WindowEvent::ModifiersChanged(modifiers) => {
                input_log::Record::Mods(log_mods(modifiers.state()))
            }
            _ => return,
        };
        if let Some(log) = self.input_log.as_mut() {
            log.write(&record);
        }
    }

    /// A key or a press while a field has the keys shows its caret at
    /// once, the way a caret action in the text does.
    fn wake_field_caret(&mut self) {
        if self.caret_now() == Some(CaretAt::Field) {
            self.wake_caret();
            self.request_redraw();
        }
    }

    fn show_notice(&mut self, kind: notice::Kind, text: &str) {
        self.notice = Some(Notice::new(kind, text, Instant::now()));
        self.request_redraw();
    }

    /// One caret motion: step through the runs, restart the blink, and
    /// bring the view back to the caret.
    fn step_caret(&mut self, motion: Motion) {
        let page = self.page_step();
        let (Some(caret), Some(lay)) = (self.caret, self.layout.as_ref()) else {
            return;
        };
        let stepped = caret.step(motion, lay, &self.document, &mut self.fonts, page);
        self.caret = Some(stepped);
        self.wake_caret();
        self.show_caret(By::Key);
        self.request_redraw();
    }

    /// Brings the view to the caret after it moved. A row the layout
    /// holds answers exactly. A caret on a line the layout does not
    /// hold has no row to read, the case of Ctrl+End in a long file:
    /// its line is seated like a jump, and the frame that lays its rows
    /// out finishes on the caret's own row (`caret_snap`). A snap that
    /// an edit still owes the frame stays owed (`snap_still_owed`).
    /// While a caret's row kept at its height waits (`Kept::Caret`),
    /// that landing is the caret's: the view stays owed until it has
    /// landed. `by` says what moved the caret: in typewriter mode a key
    /// puts its row at the middle of the window, and the mouse moves no
    /// view.
    fn show_caret(&mut self, by: By) {
        // A key moved the caret: focus mode shows its band there. The
        // mouse put it at the end of a selection: the page is in full
        // color, as while the selection was made. A Shift+click on the
        // caret's own place selects nothing, and lights the line as a
        // click does.
        match by {
            By::Mouse if self.selection.is_some_and(|sel| !sel.is_empty()) => self.focus_lift(),
            By::Key | By::Mouse => self.focus_back(),
        }
        let (view, mut page) = self.page();
        view.show_caret(&mut page, by);
        self.after_scroll();
    }

    /// Focus mode: the reader's hand has the page, the wheel, the
    /// scrollbar or a selection with the mouse. The page is in full
    /// color until the caret moves (`focus_back`). Nothing is written
    /// with the editor closed: the wheel on the help page lifts
    /// nothing of the editor behind it.
    fn focus_lift(&mut self) {
        if self.mode == edit::Mode::Edit && !self.focus_lifted {
            self.focus_lifted = true;
            if self.config.focus_mode {
                self.request_redraw();
            }
        }
    }

    /// Focus mode: the caret moved, by a key that types or moves it,
    /// a click, a jump to a line or to a place. The band shows around
    /// its row again.
    fn focus_back(&mut self) {
        if self.focus_lifted {
            self.focus_lifted = false;
            if self.config.focus_mode {
                self.request_redraw();
            }
        }
    }

    /// `F8` and the row "Focus mode" of the settings: the mode on or
    /// off, with the rows it leaves in full color. When it comes on,
    /// the band shows at once, whatever had the page last. No view
    /// moves and nothing is laid out: the frame dims the page as it
    /// copies it to the window.
    fn set_focus(&mut self, on: bool, lines: u32) {
        self.config.focus_mode = on;
        self.config.focus_lines = lines;
        if on {
            self.focus_lifted = false;
        }
        self.request_redraw();
    }

    /// `F9` and the row "Typewriter mode" of the settings: the mode on
    /// or off. When it comes on in the editor, the caret's row goes to
    /// the middle of the window at once, as at a key. When it goes
    /// off, the frame holds the view inside the page again
    /// (`View::clamp`), and nothing else moves.
    fn set_typewriter(&mut self, on: bool) {
        self.config.typewriter_mode = on;
        if self.mode == edit::Mode::Edit {
            // The row can move in the frame that follows: the caret
            // is lit there, as after a caret key.
            self.wake_caret();
            if on {
                self.show_caret(By::Key);
            }
        }
        self.request_redraw();
    }

    /// Bare keys the caret owns while editing. Chords fall through and
    /// keep their app-wide meaning; the typing keys are consumed and
    /// inert until the splice ledger arrives. Escape stays a command so
    /// the ladder handles it, and the function keys keep their rows.
    fn edit_key(&mut self, key: &Key, ctrl: bool, shift: bool, alt: bool) -> bool {
        // Alt chords belong to the desktop, never to typing; a character
        // typed with Option comes with Alt off (`alt_typing`).
        if alt {
            return false;
        }
        if ctrl {
            // The familiar editor chords the caret answers: document
            // jumps, word jumps, and word deletion, growing the
            // selection under Shift. Everything else keeps its
            // app-wide meaning.
            let jump = match key {
                Key::Named(NamedKey::Home) => Some(Motion::DocStart),
                Key::Named(NamedKey::End) => Some(Motion::DocEnd),
                Key::Named(NamedKey::ArrowLeft) => Some(Motion::WordLeft),
                Key::Named(NamedKey::ArrowRight) => Some(Motion::WordRight),
                _ => None,
            };
            if let Some(jump) = jump {
                if matches!(jump, Motion::DocStart | Motion::DocEnd) {
                    self.push_jump();
                }
                self.move_caret(jump, shift);
                return true;
            }
            let at = self.caret.map(|c| c.offset);
            match (key, at) {
                (Key::Named(NamedKey::Backspace), Some(at)) => {
                    if !self.delete_selection() {
                        let to = caret::word_left(&self.document.source, at);
                        if to < at {
                            self.type_edit(to..at, "", Kind::Structural);
                        }
                    }
                    return true;
                }
                (Key::Named(NamedKey::Delete), Some(at)) => {
                    if !self.delete_selection() {
                        let to = caret::word_right(&self.document.source, at);
                        if to > at {
                            self.type_edit(at..to, "", Kind::Structural);
                        }
                    }
                    return true;
                }
                _ => {}
            }
            return false;
        }
        let motion = match key {
            Key::Named(NamedKey::ArrowLeft) => Some(Motion::Left),
            Key::Named(NamedKey::ArrowRight) => Some(Motion::Right),
            Key::Named(NamedKey::ArrowUp) => Some(Motion::Up),
            Key::Named(NamedKey::ArrowDown) => Some(Motion::Down),
            Key::Named(NamedKey::Home) => Some(Motion::Home),
            Key::Named(NamedKey::End) => Some(Motion::End),
            Key::Named(NamedKey::PageUp) => Some(Motion::PageUp),
            Key::Named(NamedKey::PageDown) => Some(Motion::PageDown),
            _ => None,
        };
        if let Some(motion) = motion {
            self.move_caret(motion, shift);
            return true;
        }
        let Some(at) = self.caret.map(|c| c.offset) else {
            return false;
        };
        match key {
            // Enter is a structural edit: a line split never joins a
            // typing unit.
            Key::Named(NamedKey::Enter) => {
                self.press_enter(shift);
                true
            }
            Key::Named(NamedKey::Tab) => {
                self.press_tab(shift);
                true
            }
            Key::Named(NamedKey::Space) => {
                self.type_over(" ", Kind::Insert);
                true
            }
            Key::Named(NamedKey::Backspace) => {
                if !self.delete_selection() {
                    let prev = self.document.source[..at]
                        .chars()
                        .next_back()
                        .map(|c| at - c.len_utf8());
                    if let Some(prev) = prev {
                        self.type_edit(prev..at, "", Kind::Delete);
                    }
                }
                true
            }
            Key::Named(NamedKey::Delete) => {
                if !self.delete_selection() {
                    let next = self.document.source[at..]
                        .chars()
                        .next()
                        .map(|c| at + c.len_utf8());
                    if let Some(next) = next {
                        self.type_edit(at..next, "", Kind::Delete);
                    }
                }
                true
            }
            Key::Character(s) if !s.chars().any(char::is_control) && !s.is_empty() => {
                let text = s.clone();
                if !self.wrap_selection(&text) {
                    self.type_over(&text, Kind::Insert);
                }
                true
            }
            Key::Character(_) => true,
            _ => false,
        }
    }

    /// One typing edit: the history records it, the ledger applies it,
    /// and the caret lands after the inserted text.
    fn type_edit(&mut self, range: std::ops::Range<usize>, text: &str, kind: Kind) {
        let caret_after = range.start + text.len();
        self.type_edit_at(range, text, kind, caret_after);
    }

    /// `type_edit` with the caret seated at a chosen offset instead of
    /// the end of the inserted text: a splice that reaches past where
    /// typing continues, such as the renumbered items below a new one,
    /// or a shortcut with a seat of its own. The history records the
    /// seat, so a redo lands the caret where the shortcut did.
    fn type_edit_at(
        &mut self,
        range: std::ops::Range<usize>,
        text: &str,
        kind: Kind,
        caret_after: usize,
    ) {
        let replaced = self
            .document
            .source
            .get(range.clone())
            .unwrap_or_default()
            .to_string();
        let caret_before = self.caret.map_or(range.start, |c| c.offset);
        if !self.apply_edit(&Replay::single(range.clone(), text), caret_after) {
            return;
        }
        if let Some(hist) = self.undo.as_mut() {
            hist.record(
                range,
                text,
                &replaced,
                (caret_before, caret_after),
                kind,
                Instant::now(),
            );
        }
        self.seat_caret_after_edit(caret_after);
    }

    /// Arms the splice ledger and the undo stack when none stand: the
    /// first edit fixes the baseline, whichever door asks, Ctrl+E or
    /// the rendered page's checkbox click. Re-entry keeps the ledger
    /// and the unsaved edits inside it, and the undo stack with them.
    fn ensure_ledger(&mut self) {
        if self.ledger.is_none() {
            self.ledger = Some(
                Ledger::new(self.document.source.clone(), self.crlf.clone())
                    .with_cr(self.cr)
                    .with_bom(self.bom),
            );
            self.undo = Some(Undo::new());
        }
    }

    /// The unsaved edits of `ledger` dropped, the document still on
    /// screen: the text goes back to the ledger's base, the file as
    /// last read or written, when a byte differs. The line ending
    /// record is the base's in every case, since the record of the
    /// open does not follow the saves, and the next ledger is built
    /// from it. The editor gets that ledger at once, so that it types.
    fn discard_edits(&mut self, ledger: Ledger) {
        let dirty = ledger.is_dirty();
        let (base, crlf) = ledger.into_base();
        self.crlf = crlf;
        if dirty {
            self.restore_text(&base);
        }
        if self.mode == edit::Mode::Edit {
            self.ensure_ledger();
        }
        self.refresh_title();
    }

    /// The document built again from `text`, in whatever the reader is
    /// looking at: the page, or the source view with its parked page
    /// and the outline behind it, or a code file's own lines. The caret
    /// stays where it was, held inside the text; the layout and the
    /// colors start afresh.
    fn restore_text(&mut self, text: &str) {
        let Some(kind) = self
            .path
            .as_deref()
            .map(|path| load::detect_with_text(path, text))
        else {
            return;
        };
        let page = edit::rendered_document(kind, text);
        self.drop_composition();
        self.outline = OutlineTree::build(&page);
        match (self.edit_park.as_mut(), edit::source_document(kind, text)) {
            (Some(parked), Some(source)) => {
                parked.edits = Ledger::new(Arc::clone(&page.source), Vec::new());
                parked.document = page;
                parked.layout = None;
                parked.pass = None;
                self.document = source;
            }
            _ => self.document = page,
        }
        if let Some(caret) = self.caret {
            self.caret = Some(Caret::at(caret::clamp(&self.document, caret.offset)));
        }
        self.rehighlight_at = None;
        self.view.drop_waits();
        self.swapped_document(None, None);
        self.request_redraw();
    }

    /// A click on a rendered task checkbox, the one edit reading
    /// allows. The flip replaces one byte with one byte, so nothing on
    /// the page moves: the model flips in place and the band
    /// re-materializes at its recorded positions. Books and lossy
    /// reads refuse the way the editor's door does, quietly.
    fn click_checkbox(&mut self, block: usize) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if edit::toggle(edit::Mode::Read, load::detect(&path), self.lossy).is_err() {
            return;
        }
        self.ensure_ledger();
        let Some((range, text)) = self.document.flip_task(block) else {
            return;
        };
        let replaced = if text == "x" { " " } else { "x" };
        if let Some(ledger) = self.ledger.as_mut() {
            ledger.edit(range.clone(), text);
        }
        self.arm_pause_save();
        if let Some(hist) = self.undo.as_mut() {
            hist.record(
                range.clone(),
                text,
                replaced,
                (range.start, range.start),
                Kind::Structural,
                Instant::now(),
            );
        }
        let settled = self.pass.as_ref().is_some_and(LayoutPass::is_complete);
        let refilled = settled
            && self
                .layout
                .as_mut()
                .is_some_and(layout::LayoutDoc::rematerialize);
        if refilled {
            self.band = None;
            self.pending_band_for = None;
            self.request_redraw();
        } else {
            self.restart_layout();
        }
        self.refresh_title();
    }

    /// Steps the history one unit back and applies its inverse; the
    /// one view move being the snap to the restored caret. In
    /// read mode the checkbox flips are undoable without entering the
    /// editor; deeper text units are legal too and pay the rendered
    /// rebuild.
    fn undo_edit(&mut self) {
        let Some((step, caret)) = self.undo.as_mut().and_then(Undo::undo) else {
            return;
        };
        match self.mode {
            edit::Mode::Edit => {
                if self.apply_edit(&step, caret) {
                    self.seat_caret_after_edit(caret);
                }
            }
            edit::Mode::Read => self.apply_read_edit(&step, caret),
        }
    }

    /// A read-mode undo or redo applied: the ledger replays the
    /// edit, the rendered page rebuilds from the buffer, and the
    /// view stays put unless the restored edit is off screen, where
    /// its block seats through the pending target.
    fn apply_read_edit(&mut self, step: &Replay, caret: usize) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let Some(ledger) = self.ledger.as_mut() else {
            return;
        };
        ledger.replay(step);
        let current = ledger.current();
        let visible = self
            .layout
            .as_ref()
            .and_then(|l| caret::row_top(l, &self.document, caret))
            .is_some_and(|y| {
                y >= self.view.scroll_y && y < self.view.scroll_y + DocY::from(self.viewport_h())
            });
        self.document = edit::rendered_document(load::detect_with_text(&path, &current), &current);
        self.restart_layout();
        self.outline = OutlineTree::build(&self.document);
        // The rebuilt page has no colors past the load's deadline, and a
        // sweep resumed against the old seam table would converge at
        // once and vouch for lines that have none: the coloring starts
        // afresh, as at an open, and the table with it.
        self.start_highlight(load::pending(&self.document));
        self.rehighlight_at = None;
        self.selection = None;
        self.sel_anchor = None;
        if let Some(state) = self.search.as_mut() {
            state.matches.clear();
            state.rects.clear();
            state.stale = true;
        }
        if !visible {
            self.view.land_at(Place::top(caret));
        }
        self.count_after_edit();
        self.arm_pause_save();
        self.refresh_title();
    }

    /// Steps the history one unit forward and reapplies its splice.
    /// Inert outside edit mode.
    fn redo_edit(&mut self) {
        let Some((step, caret)) = self.undo.as_mut().and_then(Undo::redo) else {
            return;
        };
        match self.mode {
            edit::Mode::Edit => {
                if self.apply_edit(&step, caret) {
                    self.seat_caret_after_edit(caret);
                }
            }
            edit::Mode::Read => self.apply_read_edit(&step, caret),
        }
    }

    /// The caret after an edit or an undo step: seated, blink woken,
    /// the next placed frame snapping the view to it.
    fn seat_caret_after_edit(&mut self, offset: usize) {
        // An offset inside a character would be sliced by the next frame.
        debug_assert!(
            self.document.source.is_char_boundary(offset),
            "a caret seated inside a character, at byte {offset}"
        );
        self.caret = Some(Caret::at(offset));
        self.wake_caret();
        self.view.owe_caret();
        self.focus_back();
        self.refresh_title();
    }

    /// One edit applied: the ledger splices it, the document and the
    /// layout splice in place on the fast path, the touched lines take
    /// their colors on the key (`color_on_key`), and the lines below
    /// re-color by the worker when the key changed the state after
    /// them. The full reparse and relayout survive as the fallback: a
    /// pass still measuring, or a splice the model declines, where the
    /// worker colors the touched lines too. An edit of several pieces
    /// (Replace All) reaches the ledger as its pieces and the page as the
    /// one range that covers them. `caret` is where the edit leaves the
    /// caret, in the text after it: the view an edit keeps shows the
    /// caret's row (`View::edit_view`). False when no ledger stands.
    fn apply_edit(&mut self, step: &Replay, caret: usize) -> bool {
        let (range, text) = (step.range.clone(), step.text.as_str());
        let Some(path) = self.path.clone() else {
            return false;
        };
        let exact0 = self.frontier(0);
        let grammar = matches!(
            self.document.blocks.first().map(|b| &b.kind),
            Some(BlockKind::CodeBlock {
                language: Some(_),
                ..
            })
        );
        // Read before the text changes under the layout.
        let edit_view = {
            let (view, page) = self.page();
            view.edit_view(&page, range.start, text, caret)
        };
        let Some(ledger) = self.ledger.as_mut() else {
            return false;
        };
        let removed = self
            .document
            .source
            .get(range.clone())
            .map_or(0, |cut| cut.matches('\n').count());
        let touched = ledger.replay(step);
        // The outline's offsets are the parked page's: the park's ledger
        // follows the edit so they can be placed in the current text.
        if let Some(parked) = self.edit_park.as_mut() {
            parked.edits.splice(range.clone(), text);
        }
        let old_touched = touched.start..touched.start + removed + 1;
        let current = ledger.current();
        let settled =
            self.pass.as_ref().is_some_and(LayoutPass::is_complete) && self.layout.is_some();
        let spliced = settled
            .then(|| {
                edit::splice_document(&mut self.document, &current, range.clone(), touched.clone())
            })
            .flatten();
        let owed = match spliced {
            Some((old_lines, new_lines)) => {
                self.key_lines = new_lines.clone();
                let colors = self.color_on_key(exact0, &old_lines, &new_lines);
                // The model spliced; the layout follows in place, or a
                // restart re-measures the already-correct model.
                let lay = self.layout.as_mut().expect("settled layout");
                // Where the edit's lines stood, read before the layout
                // follows: the band keeps its place when they stand
                // there still and no line came or went, since the
                // numbers of the lines below would change.
                let count = line_count(&self.document);
                let same_lines = old_lines.len() == new_lines.len();
                let stood = (lay.height, lay.code_rows(0, old_lines.clone(), count));
                let edited = new_lines.clone();
                let placed = layout::edit_code_lines(
                    lay,
                    &self.document,
                    &self.theme,
                    &mut self.fonts,
                    &self.cfg,
                    0,
                    old_lines,
                    new_lines,
                    range.start..range.start + text.len(),
                );
                if placed != layout::KeySplice::Declined {
                    // The layout holds the edit's rows, shaped in place,
                    // or the next frame's window slide re-materializes
                    // the band's rows from the corrected table. That
                    // frame paints the edit's rows into the band.
                    let stand = lay.code_rows(0, edited, count);
                    match stand {
                        Some(rows)
                            if same_lines
                                && self.band.is_some()
                                && stood == (lay.height, Some(rows.clone())) =>
                        {
                            self.band_rows.push(rows);
                        }
                        _ => {
                            self.band = None;
                            self.band_rows.clear();
                        }
                    }
                    self.pending_band_for = None;
                    let stale = stale_after_key(
                        placed == layout::KeySplice::InPlace,
                        std::mem::take(&mut self.pending_recolor),
                        colors.above.clone(),
                    );
                    self.pending_recolor = stale.owed;
                    if self.band.is_some() && !stale.band.is_empty() {
                        self.recolor_band(&stale.band);
                    }
                    if stale.flush {
                        self.flush_recolor();
                    }
                    self.request_redraw();
                } else {
                    self.restart_layout();
                }
                colors.owed
            }
            None => {
                let old_len = line_count(&self.document);
                self.document = edit::reparse(
                    load::detect(&path),
                    &current,
                    &self.document,
                    old_touched.clone(),
                    touched.clone(),
                );
                // The ledger's ranges count the row after a final line
                // break, which the line table does not have: the seam
                // table shifts by the lines the tables count, as the
                // splice arm does.
                let (old_eff, new_eff) = edit::effective_lines(
                    old_len,
                    line_count(&self.document),
                    &old_touched,
                    &touched,
                );
                self.seams.entry(0).or_default().shift(&old_eff, &new_eff);
                self.key_lines = new_eff;
                self.restart_layout();
                grammar
            }
        };
        // The edit dropped the layout, as in a file still measured:
        // the new pass brings back the view of an edit made in view.
        if self.layout.is_none() {
            self.view.keep_edit_view(edit_view);
        }
        // The outline belongs to the rendered page. While a park
        // stands, the document on screen is the source view, whose
        // build would empty the panel; the held outline refreshes on
        // save and on the crossing back.
        if self.edit_park.is_none() {
            self.outline = OutlineTree::build(&self.document);
        }
        // The keystroke kills in-flight highlight work, so stale spans
        // never fold against shifted lines; the worker's resume needs
        // the shifted seam table, so only the worker cancels. The lines
        // below are owed a re-coloring unless the walk found the state
        // after the touched lines unchanged. A block with no grammar
        // owes nothing.
        self.cancel_highlight();
        self.rehighlight_at = owed.then(|| Instant::now() + REHIGHLIGHT_REST);
        self.selection = None;
        self.sel_anchor = None;
        self.count_after_edit();
        self.arm_pause_save();
        // The match set holds positions of the text that just changed;
        // the next frame recomputes it against the edit. The lit
        // occurrences go with it: an editing key that selects the new
        // text again lights nothing.
        if let Some(state) = self.search.as_mut() {
            state.matches.clear();
            state.rects.clear();
            state.stale = true;
        }
        self.occurrences = None;
        true
    }

    /// True when the page shows line numbers: the setting on, and a
    /// file whose rows are its lines.
    fn numbers_shown(&self) -> bool {
        self.config.line_numbers && !self.open_failed && paint::gutter::numbered(&self.document)
    }

    /// The numbers' color for the band, None when they are off.
    fn numbers_color(&self) -> Option<Rgba> {
        self.numbers_shown().then_some(self.theme.syntax.comment)
    }

    /// Keeps the layout's room for the line numbers in step with the
    /// setting, the face, the zoom and the file's digits. The page's
    /// margin usually holds the numbers, and then nothing is laid out
    /// again; only a need past the margin, or back under it, moves the
    /// lines and restarts the layout. A rendered page ignores the room,
    /// so its layout is never restarted here.
    fn sync_gutter(&mut self, avail: f32) {
        let needed = if self.numbers_shown() {
            let lines = paint::gutter::last_number(&self.document);
            let digits = lines.max(1).ilog10() as usize + 1;
            let (family, size) = layout::line_face(&self.document, &self.cfg);
            let measured = self
                .gutter_measured
                .as_ref()
                .filter(|((face, bits, count), _)| {
                    face == family && *bits == size.to_bits() && *count == digits
                })
                .map(|(_, room)| *room);
            match measured {
                Some(room) => room,
                None => {
                    let room = paint::gutter::reserve(&mut self.fonts, family, size, lines);
                    self.gutter_measured =
                        Some(((family.to_string(), size.to_bits(), digits), room));
                    room
                }
            }
        } else {
            0.0
        };
        if needed == self.cfg.gutter {
            return;
        }
        let margin = metrics::MARGIN_RATIO * avail;
        let moved = needed.max(margin) != self.cfg.gutter.max(margin);
        self.cfg.gutter = needed;
        if moved && paint::gutter::numbered(&self.document) {
            self.keep_view();
            self.layout = None;
            self.band = None;
        }
    }

    /// The width of a character of the text column
    /// (`layout::average_char`), in the face and at the size the lines
    /// of the open file are drawn in. A markdown page that is read has
    /// the face of its editor, the code face. Measured once per face
    /// and size.
    fn column_char(&mut self) -> f32 {
        let (family, size) = layout::line_face(&self.document, &self.cfg);
        let measured = self
            .column_measured
            .as_ref()
            .filter(|((face, bits), _)| face == family && *bits == size.to_bits())
            .map(|(_, width)| *width);
        match measured {
            Some(width) => width,
            None => {
                let width = layout::average_char(&mut self.fonts, family, size);
                self.column_measured = Some(((family.to_string(), size.to_bits()), width));
                width
            }
        }
    }

    /// The whole characters a row of the text column holds at the
    /// page's width, with no cap: what the "Text width" row counts its steps
    /// from. A cap of that many characters leaves each row as it is, so
    /// the part of a character the page has beside them is not counted.
    /// Zero for a face that shapes nothing, where the row offers `max`
    /// alone. `avail` is the page's width: a frame has it, and the
    /// opening of the dialog asks `page_width`.
    fn column_fits(&mut self, avail: f32) -> f32 {
        let character = self.column_char();
        if character <= 0.0 {
            return 0.0;
        }
        let (_, width) = layout::column_geometry(true, self.cfg.gutter, None, avail);
        (width / character).floor()
    }

    /// Keeps the layout's cap on the text column in step with the
    /// "Text width" setting, the kind of the file, the editor of a
    /// markdown file, the face and the zoom: the setting's characters
    /// as pixels, where the cap applies (`column_capped`). The layout
    /// is restarted only when the cap moves the text of a file of
    /// lines, and the view keeps its place as it does at a new width of
    /// the window. Called in each frame before a pass starts, and
    /// `layout_begin` alone reads the cap: a pass has the cap of the
    /// frame that starts it.
    fn sync_column(&mut self, avail: f32) {
        // With the setting at `max`, nothing is asked of the file.
        let text_file = self.document.plain_file;
        let wanted = match self.config.text_width {
            Some(chars) if column_capped(self.markdown_source(), text_file, self.open_failed) => {
                let character = self.column_char();
                (character > 0.0).then_some(chars as f32 * character + layout::COLUMN_SLACK)
            }
            _ => None,
        };
        if wanted == self.cfg.column {
            return;
        }
        let lines = paint::gutter::numbered(&self.document);
        let gutter = self.cfg.gutter;
        let geometry = |cap| layout::column_geometry(lines, gutter, cap, avail);
        if geometry(wanted) != geometry(self.cfg.column) {
            self.keep_view();
            self.layout = None;
            self.band = None;
        }
        self.cfg.column = wanted;
    }

    /// The measures the document on screen is laid out with
    /// (`line_measures`).
    fn wanted_measures(&self) -> metrics::Measures {
        line_measures(&self.config, spaced_as(&self.document, self.open_failed))
    }

    /// Keeps the rows of the document in step with its spacing setting,
    /// "Plain text spacing" or "Markdown spacing". A document gets its
    /// measures where it takes the screen, so what this finds is a step
    /// of the dialog's row. It is a zoom step for the view, by the
    /// ratio of the two heights of a row: the caret's row keeps its
    /// height on the screen in the editor, and the line or the block at
    /// the top of the view stays there while reading. Called in each
    /// frame before a pass starts, and `layout_begin` takes the
    /// measures for the layout: a pass has those of the frame that
    /// starts it.
    ///
    /// A step waits while the view is kept as a distance
    /// (`View::step_waits`), and the answer is then true: the measures
    /// stay as they are, the pass under way lands the distance, and
    /// the frame after the landing makes the step (`redraw` asks for
    /// it).
    fn sync_measures(&mut self) -> bool {
        let wanted = self.wanted_measures();
        if wanted == self.cfg.measures {
            return false;
        }
        if self.view.step_waits() {
            return true;
        }
        if self.layout.is_some() {
            let ratio = wanted.line / self.cfg.measures.line;
            let (view, page) = self.page();
            view.zoom_step(&page, ratio);
            self.layout = None;
            self.band = None;
        }
        self.cfg.measures = wanted;
        false
    }

    /// An edit schedules its count itself. Two edits inside one frame
    /// can hand the second text the first one's address, which the
    /// frame's own check would read as no change; and a count still out
    /// read the older text, so its figures are not for this page.
    fn count_after_edit(&mut self) {
        if self.config.status_bar {
            self.count_asked += 1;
            self.count_at = Some(Instant::now() + wordcount::REST);
        }
    }

    /// Schedules the count when what it was taken from changed:
    /// the file, its text, the selection or the surface. The same file
    /// rests first and keeps its figures meanwhile. Another file's
    /// figures never stand over this one: they clear, and the count
    /// runs right after the frame, so the frame itself stays cheap.
    fn watch_count(&mut self) {
        if !self.config.status_bar {
            return;
        }
        let source = (
            self.document.source.as_ptr() as usize,
            self.document.source.len(),
        );
        let other_page = self.help_stash.is_some() || self.open_failed;
        let same_page = self
            .count_key
            .as_ref()
            .is_some_and(|key| key.path == self.path && key.other_page == other_page);
        let unchanged = same_page
            && self.count_key.as_ref().is_some_and(|key| {
                key.source == source && key.selection == self.selection && key.mode == self.mode
            });
        if unchanged {
            return;
        }
        // A count still out read what is no longer there: the page
        // being left, or this page's older text or selection.
        self.count_asked += 1;
        let now = Instant::now();
        self.count_at = Some(if same_page {
            now + wordcount::REST
        } else {
            self.count_line = None;
            now
        });
        self.count_key = Some(CountKey {
            path: self.path.clone(),
            source,
            selection: self.selection,
            mode: self.mode,
            other_page,
        });
    }

    /// Counts the open file, or the selection when text is selected,
    /// on a thread of its own, so a large file never holds the window;
    /// `fold_count` lands the line. A page with no count clears at once.
    fn recount(&mut self) {
        self.count_asked += 1;
        let Some(job) = self.count_job() else {
            self.count_line = None;
            self.request_redraw();
            return;
        };
        let asked = self.count_asked;
        let inbox = self.count_inbox.0.clone();
        let waker = self.waker.clone();
        let live = Arc::clone(&self.count_live);
        // A thread the system refuses leaves the line as it stands;
        // the next change asks again.
        let _ = std::thread::Builder::new()
            .name("oryx-count".to_string())
            .spawn(move || {
                let line = job.line();
                // Let go before the wake, so that the loop it wakes
                // reads the count as ended.
                drop(live);
                if inbox.send((asked, line)).is_ok() {
                    waker();
                }
            });
    }

    /// The work that runs in the background, for the busy sign.
    fn work(&self) -> busy::Work {
        busy::Work {
            parse: self.parse_pending,
            measure: self.pass_active(),
            // A key cancels the sweep and the loop's next turn starts
            // it again: the coloring it owes is work between the two.
            // This holds while `REHIGHLIGHT_REST` is shorter than the
            // sign's delay: a longer rest would light the sign after a
            // key in a small file, with nothing running.
            coloring: self.highlighter.is_running() || self.rehighlight_at.is_some(),
            count: Arc::strong_count(&self.count_live) > 1,
            export: self.export.is_some(),
        }
    }

    /// What the status bar counts. Books, comics, the welcome page, the
    /// help page and an open error's message get no count.
    fn count_job(&self) -> Option<count::Job> {
        if !self.config.status_bar || self.help_stash.is_some() || self.open_failed {
            return None;
        }
        let kind = load::detect(self.path.as_ref()?);
        count::scope(kind)?;
        let selected = self
            .selection
            .filter(|sel| !sel.is_empty())
            .map(|sel| selection::plain_text(&sel, &self.document));
        Some(count::Job {
            kind,
            editing: self.mode == edit::Mode::Edit,
            source: Arc::clone(&self.document.source),
            selected,
        })
    }

    /// Lands the counts that came back. A count an edit, a selection or
    /// another file has overtaken is dropped.
    fn fold_count(&mut self) {
        while let Ok((asked, line)) = self.count_inbox.1.try_recv() {
            if asked == self.count_asked && self.config.status_bar {
                self.count_line = line;
                self.request_redraw();
            }
        }
    }

    /// Unsaved edits stand: the undo head is away from the save point,
    /// or the ledger holds splices the stack cannot see.
    fn edits_unsaved(&self) -> bool {
        self.undo.as_ref().is_some_and(Undo::is_dirty)
            || self.ledger.as_ref().is_some_and(Ledger::is_dirty)
            || (self.file_deleted && self.writable())
    }

    /// Ctrl+S: the ledger's emission written atomically, the baseline
    /// re-fixed on the written bytes, the save point marked, and the
    /// receipt shown with its lines-changed figure. True when nothing
    /// was left unsaved.
    fn save(&mut self) -> bool {
        // The note and piped text have no place of their own: the save
        // names them.
        if self.unnamed() {
            return self.save_as();
        }
        let Some(path) = self.path.clone() else {
            return false;
        };
        // A file deleted on disk while read: its own bytes go back whole,
        // through the ledger the checkbox click arms the same way. A file
        // not yet on disk, `oryx notes.md` on a name that did not exist,
        // is created by its first save, with nothing typed too.
        // A file that appeared at the path of a new file meanwhile: with
        // nothing typed the page takes it, and nothing is written. Over
        // typed text Ctrl+S is the reader's word, as over any file that
        // changed on disk.
        if self.new_file && matches!(disk_state(&path), Ok(Some(_))) {
            if !self.edits_unsaved() {
                self.new_file_arrived(&path);
                return false;
            }
            self.new_file = false;
        }
        let on_disk = !self.new_file;
        if self.ledger.is_none() && (self.file_deleted || !on_disk) && self.writable() {
            self.ensure_ledger();
        }
        let Some(ledger) = self.ledger.as_ref() else {
            return false;
        };
        if !self.edits_unsaved() && on_disk {
            self.show_notice(Info, "No unsaved changes");
            return true;
        }
        let back = self.file_deleted;
        let lines = ledger.touched_lines();
        match self.write_edits(&path) {
            Ok(()) => {
                let receipt = if back {
                    "Saved, the file is back".to_string()
                } else if !on_disk {
                    "Saved, the file is created".to_string()
                } else if lines == 1 {
                    "Saved, 1 line changed".to_string()
                } else {
                    format!("Saved, {lines} lines changed")
                };
                self.show_notice(Done, &receipt);
                true
            }
            Err(err) => {
                self.show_notice(Failed, &format!("Save failed: {err}"));
                false
            }
        }
    }

    /// The write every save shares: the ledger's emission lands
    /// atomically, the baseline is re-fixed on the written bytes, the
    /// save point marked, the disk identity recorded and the title's
    /// dot cleared. The caller tells the reader.
    fn write_edits(&mut self, path: &Path) -> std::io::Result<()> {
        let Some(ledger) = self.ledger.as_ref() else {
            return Ok(());
        };
        save::write_atomic(path, &ledger.emit())?;
        if let Some(ledger) = self.ledger.as_mut() {
            ledger.commit();
        }
        if let Some(undo) = self.undo.as_mut() {
            undo.mark_saved();
        }
        self.refresh_parked_page();
        self.note_disk_state();
        self.refresh_title();
        // The status bar shows the dot of modified and the size of the
        // file, so a save needs a frame. A save after a pause comes
        // from `about_to_wait` with none, and in a window in the
        // background no caret blinks.
        self.request_redraw();
        Ok(())
    }

    /// An edit landed: the pause save waits anew, when the setting is
    /// on, and so does the note's copy, on the note.
    fn arm_pause_save(&mut self) {
        let now = Instant::now();
        self.pause_save.edited(now, self.config.save_after_pause);
        if self.on_note() {
            let rest = autosave::copy_rest(self.document.source.len());
            self.note_copy.rest(now, rest);
        }
    }

    /// An automatic save, at a focus loss or after a pause. It writes
    /// without a receipt, the title's dot clearing being the sign, and
    /// only while the file on disk is the one last read or written: a
    /// change made elsewhere is never overwritten without the reader's
    /// own Ctrl+S. The note has no place of its own and is left alone.
    fn autosave(&mut self) {
        if self.autosave_waits() {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        // A disk that cannot tell holds the save, as a change would.
        let Ok(now) = disk_state(&path) else {
            return;
        };
        let facts = autosave::Facts {
            unsaved: self.edits_unsaved(),
            note: self.unnamed(),
            deleted: self.file_deleted,
            conflict: self.disk_conflict,
            new: self.new_file,
            seen: self.disk_seen,
            now,
        };
        match autosave::verdict(facts) {
            Verdict::Nothing => {}
            Verdict::Hold => {
                // A deleted file has its own notice and its own question
                // at the quit; a change found here first is told once.
                if !self.disk_conflict && !self.file_deleted && now.is_some() {
                    self.new_file = false;
                    self.disk_seen = now;
                    self.tell_disk_conflict();
                }
            }
            Verdict::Write => {
                if let Err(err) = self.write_edits(&path) {
                    self.show_notice(Failed, &format!("Autosave failed: {err}"));
                }
            }
        }
    }

    /// Two moments when an automatic save stands back. The help page
    /// stands in the document's place, the open file stashed behind it.
    /// The unsaved-changes question is on screen: the edits are the
    /// reader's to save or discard, and a write behind the question
    /// would turn Discard into a save.
    fn autosave_waits(&self) -> bool {
        self.help_stash.is_some() || self.confirm.is_some()
    }

    /// The file changed on disk under unsaved edits: the reader is told,
    /// and autosave, when one of its settings is on, holds from here.
    fn tell_disk_conflict(&mut self) {
        self.disk_conflict = true;
        let autosaving = self.config.save_on_focus_loss || self.config.save_after_pause > 0;
        self.show_notice(
            Info,
            if autosaving {
                "The file changed on disk, autosave waits for your Ctrl+S"
            } else {
                "The file changed on disk"
            },
        );
    }

    /// Ctrl+Shift+S: the current text written to a chosen path, which
    /// becomes the open file, the sidebar on its folder; the mode, the
    /// caret and the scroll survive the move. True once the file is
    /// written; false when the dialog is dismissed or the write fails.
    fn save_as(&mut self) -> bool {
        // A file only read so far has no ledger yet: its own bytes are
        // what goes under the new name, as the editor would hold them.
        // Text piped in is the case that matters, saved without ever
        // being edited; a book or a text that did not read cleanly
        // stays out, as it stays out of the editor.
        if self.ledger.is_none() && self.writable() {
            self.ensure_ledger();
        }
        if self.ledger.is_none() {
            if self.document.book_id.is_some() {
                self.show_notice(Failed, "A book cannot be saved as a text file");
            } else if self.path.is_some() {
                self.show_notice(
                    Failed,
                    "This file did not read cleanly, so Oryx will not write it back",
                );
            }
            return false;
        }
        let home = config::home_dir();
        let folder = save_dialog_dir(
            self.unnamed(),
            self.note_from.as_deref(),
            self.path.as_deref(),
            home.as_deref(),
        )
        .map(dialog_start);
        let name = self
            .path
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .map(str::to_string);
        let mut dialog = rfd::FileDialog::new();
        if let Some(dir) = folder.clone() {
            dialog = dialog.set_directory(dir);
        }
        if let Some(name) = name.as_deref() {
            dialog = dialog.set_file_name(name);
        }
        let target = match dialog::save_file(dialog) {
            Answer::Path(target) => target,
            Answer::Cancel => return false,
            Answer::NoDialog(why) => {
                self.open_path_ask(Ask::SaveAs, folder, name.as_deref(), &why);
                return false;
            }
        };
        self.save_as_to(target)
    }

    /// The current text written to `target`, which becomes the open
    /// file, as `save_as` says; the ledger is read here, at the moment
    /// of the write, since the path field answers later than the key.
    fn save_as_to(&mut self, target: PathBuf) -> bool {
        if self.ledger.is_none() && self.writable() {
            self.ensure_ledger();
        }
        let Some(ledger) = self.ledger.as_ref() else {
            return false;
        };
        let bytes = ledger.emit();
        match save::write_atomic(&target, &bytes) {
            Ok(()) => {
                let editing = self.mode == edit::Mode::Edit;
                let scroll = self.view.scroll_y;
                let outgoing = self.path.clone();
                // The text just written is the buffer, so the caret's
                // offset holds in the new file; filed under its path
                // before the switch, it is what `enter_edit` lands on.
                let target = target.canonicalize().unwrap_or(target);
                if let Some(offset) = self.caret.map(|c| c.offset) {
                    self.edit_marks.insert(target.clone(), offset);
                }
                // The file lives in the chosen folder now, and the
                // sidebar moves there, as it does for a new file.
                self.open_file(&target, true);
                // `open_file` notes the outgoing file for a resumed edit,
                // as for any switch; a Save As is done with that file,
                // which reopens to read like any other. Saving onto the
                // open path itself resumes through that note, so the
                // editor is entered only when the switch left it.
                if let Some(path) = outgoing {
                    self.resume_edit.remove(&path);
                }
                if editing && self.mode != edit::Mode::Edit {
                    self.toggle_edit();
                }
                // Same text, same rows: the scroll puts the view back
                // where it was, in place of the seat a fresh editor
                // gives its caret row and of a reading position the
                // target may have from an earlier visit.
                self.view.pending_row = None;
                self.view.pending_offset = None;
                self.view.scroll_y = scroll;
                self.show_notice(Done, "Saved");
                true
            }
            Err(err) => {
                self.show_notice(Failed, &format!("Save as failed: {err}"));
                false
            }
        }
    }

    /// Ctrl+N: the save dialog first, name and extension choosing the
    /// type, then the empty file created, opened with the sidebar moved
    /// to its folder, and edit mode entered on the blank page.
    fn new_file(&mut self) {
        // The document's folder, which for the note and piped text is
        // the one they came from, never Oryx's own folder that goes at
        // quit with anything saved into it.
        let folder = self.document_dir().map(dialog_start);
        let mut dialog = rfd::FileDialog::new().set_file_name("untitled.txt");
        if let Some(dir) = folder.clone() {
            dialog = dialog.set_directory(dir);
        }
        let target = match dialog::save_file(dialog) {
            Answer::Path(target) => target,
            Answer::Cancel => return,
            Answer::NoDialog(why) => {
                self.open_path_ask(Ask::New, folder, Some("untitled.txt"), &why);
                return;
            }
        };
        self.create_new_file(target);
    }

    /// The empty file created at `target` and opened in the editor, the
    /// sidebar on its folder. False when the file could not be written.
    fn create_new_file(&mut self, target: PathBuf) -> bool {
        if let Err(err) = save::write_atomic(&target, b"") {
            self.show_notice(Failed, &format!("Could not create the file: {err}"));
            return false;
        }
        self.open_file(&target, true);
        // An empty file lands in the editor by `open_file`'s own rule; a
        // flip here would take it back out.
        if self.mode != edit::Mode::Edit {
            self.toggle_edit();
        }
        true
    }

    /// True while the open file is the untitled note.
    fn on_note(&self) -> bool {
        self.note_file.is_some() && self.note_file == self.path
    }

    /// True while the open file is the text piped in at the launch.
    fn on_piped(&self) -> bool {
        self.piped_file.is_some() && self.piped_file == self.path
    }

    /// True while the open file has no place of its own, the note or
    /// piped text: a save names it, and no automatic save writes it,
    /// which would clear the unsaved dot over a file that goes at quit.
    fn unnamed(&self) -> bool {
        self.on_note() || self.on_piped()
    }

    /// Text piped in (`git diff | oryx`) becomes a real file in this
    /// Oryx's own folder, named by what the text is, so every rule that
    /// hangs off the open file holds and the ordinary open path colors
    /// it. The file stays until quit, so a reload, another file opened
    /// and Alt+Left all find it again; it is a note in one way only, a
    /// save asks for a name. The save dialog opens where the command
    /// was typed.
    fn open_piped(&mut self, bytes: &[u8], kind: Option<&str>) {
        let Some(root) = notes_root() else {
            self.show_notice(Failed, "No folder for the piped text");
            return;
        };
        let seat = match self.note_seat.take() {
            Some(seat) => Ok(seat),
            None => notes::Seat::claim(&root),
        };
        let seat = match seat {
            Ok(seat) => seat,
            Err(err) => {
                self.show_notice(Failed, &format!("Could not keep the piped text: {err}"));
                return;
            }
        };
        // The head is enough to tell what the text is, and a lossy
        // reading of it is enough for the telling.
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(64 * 1024)]);
        let path = seat.file(&load::piped_name(kind, &head));
        self.note_seat = Some(seat);
        if let Err(err) = save::write_atomic(&path, bytes) {
            self.show_notice(Failed, &format!("Could not keep the piped text: {err}"));
            return;
        }
        self.note_from = std::env::current_dir().ok();
        self.piped_file = Some(path.clone());
        self.open_file(&path, false);
    }

    /// Ctrl+M: an empty markdown page in the editor at once, named at
    /// the first save. Unsaved edits, the note's own included, ask the
    /// unsaved-changes question first; a clean note already open is
    /// the note asked for.
    fn new_note(&mut self) {
        if self.on_note() && !self.edits_unsaved() {
            return;
        }
        if self.guard_unsaved(confirm::Pending::Note) {
            self.open_note();
        }
    }

    /// The note is a real empty file in a folder of this Oryx's own, so
    /// every rule that hangs off the open file holds; the sidebar stays
    /// where it is, the browse folder is not moved, and the file goes
    /// when the note is saved elsewhere, discarded or the app quits.
    /// While the note is typed, its text is copied to that file, the net
    /// under an ending that skips the save question. The save dialog
    /// remembers the folder of the file open before.
    fn open_note(&mut self) {
        self.close_path_ask();
        let Some(root) = notes_root() else {
            self.show_notice(Failed, "No folder for a note");
            return;
        };
        let seat = match self.note_seat.take() {
            Some(seat) => Ok(seat),
            None => notes::Seat::claim(&root),
        };
        let path = match seat {
            Ok(seat) => {
                let path = seat.note();
                self.note_seat = Some(seat);
                path
            }
            Err(err) => {
                self.show_notice(Failed, &format!("Could not create the note: {err}"));
                return;
            }
        };
        if let Err(err) = save::write_atomic(&path, b"") {
            self.show_notice(Failed, &format!("Could not create the note: {err}"));
            return;
        }
        if !self.on_note() {
            // Piped text keeps the folder its command was typed in, so
            // the note's dialog opens there too, never in the seat.
            self.note_from = self.document_dir();
        }
        // A fresh note starts on its first line, whatever an earlier
        // one left under the same path.
        self.edit_marks.remove(&path);
        self.read_marks.remove(&path);
        self.direction_marks.remove(&path);
        self.note_file = Some(path.clone());
        self.open_file(&path, false);
        if self.mode != edit::Mode::Edit {
            self.toggle_edit();
        }
    }

    /// The note's file goes with the note, and so does every mark
    /// filed under its path.
    fn remove_note(&mut self) {
        let Some(path) = self.note_file.take() else {
            return;
        };
        let _ = std::fs::remove_file(&path);
        self.note_copy.clear();
        self.note_copy_failed = false;
        self.note_from = None;
        self.edit_marks.remove(&path);
        self.read_marks.remove(&path);
        self.direction_marks.remove(&path);
        self.resume_edit.remove(&path);
    }

    /// The way out: the reading position kept, the note's file and its
    /// folder gone, so the next launch finds nothing to offer.
    fn quit(&mut self, event_loop: &ActiveEventLoop) {
        self.remember_position();
        self.remove_note();
        if let Some(seat) = self.note_seat.take() {
            seat.release();
        }
        event_loop.exit();
    }

    /// The note's text copied to the note's own file, where a later
    /// launch finds it if this Oryx ends without its save question. A
    /// parallel net and never a save: the ledger, the save point and
    /// the title's dot stay untouched. The disk identity follows the
    /// write, or the change check would read our own copy as someone
    /// else's. True when the text is on disk.
    fn copy_note(&mut self) -> bool {
        self.note_copy.clear();
        if !self.on_note() {
            return false;
        }
        let (Some(path), Some(ledger)) = (self.note_file.clone(), self.ledger.as_ref()) else {
            return false;
        };
        match save::write_atomic(&path, &ledger.emit()) {
            Ok(()) => {
                // A later failure is news again.
                self.note_copy_failed = false;
                self.disk_misses = 0;
                self.disk_seen = std::fs::metadata(&path)
                    .ok()
                    .and_then(|meta| Some((meta.modified().ok()?, meta.len())));
                true
            }
            Err(err) => {
                if !self.note_copy_failed {
                    self.note_copy_failed = true;
                    self.show_notice(Failed, &format!("Could not keep a copy of the note: {err}"));
                }
                false
            }
        }
    }

    /// The copy taken now when one is waiting: the focus leaves, or the
    /// display is lost.
    fn flush_note_copy(&mut self) {
        if self.note_copy.wake().is_some() && self.help_stash.is_none() {
            self.copy_note();
        }
    }

    /// A launch looks for notes an earlier Oryx left behind and asks
    /// about the newest; the others follow, one question each.
    fn offer_leftovers(&mut self) {
        let Some(root) = notes_root() else {
            return;
        };
        self.leftovers = notes::leftovers(&root);
        self.ask_next_leftover();
    }

    fn ask_next_leftover(&mut self) {
        self.confirm = (!self.leftovers.is_empty())
            .then(|| confirm::Confirm::new(confirm::Pending::Recover, RECOVER_LINE.to_string()));
        self.request_redraw();
    }

    /// An answer to the recovery question. "Not now" lets every
    /// leftover go back to disk untouched, its lock freed, for the next
    /// launch to ask again.
    fn recover_decide(&mut self, decision: confirm::Decision) {
        if decision == confirm::Decision::Hold {
            return;
        }
        if decision == confirm::Decision::Cancel || self.leftovers.is_empty() {
            self.leftovers.clear();
            self.confirm = None;
            self.request_redraw();
            return;
        }
        let leftover = self.leftovers.remove(0);
        match decision {
            confirm::Decision::Discard => leftover.discard(),
            // A window with no file takes the note; a launch on a file
            // keeps its file and the note opens beside it.
            _ if self.path.is_none() => self.recover_here(leftover),
            _ => self.recover_beside(leftover),
        }
        self.ask_next_leftover();
    }

    /// The leftover's text in a fresh note of this Oryx, put in as one
    /// edit: unsaved, the dot on, the question at the quit. The
    /// leftover's folder goes only once the new note's own copy is on
    /// disk, so no moment holds the text in memory alone.
    fn recover_here(&mut self, leftover: notes::Leftover) {
        self.open_note();
        if !self.on_note() || self.mode != edit::Mode::Edit {
            return;
        }
        let text = load::without_returns(leftover.text());
        self.type_edit(0..0, &text, Kind::Structural);
        // A copy that failed has told its own reason, and the leftover
        // stays for the next launch to offer again.
        if self.copy_note() {
            leftover.discard();
            self.show_notice(Done, "Note recovered");
        }
    }

    /// The leftover handed to a second window, which takes its folder
    /// over by name; the lock is freed first, since the taking needs it.
    fn recover_beside(&mut self, leftover: notes::Leftover) {
        let folder = leftover.folder().to_path_buf();
        drop(leftover);
        let at = self
            .gfx
            .as_ref()
            .and_then(|g| g.window.outer_position().ok())
            .map(|p| beside_step((p.x, p.y)));
        let Some(exe) = own_executable() else {
            self.show_notice(Failed, "Cannot open a second window: no program path");
            return;
        };
        if let Err(err) = start_second(&exe, recover_args(&folder, at)) {
            self.show_notice(Failed, &format!("Cannot open a second window: {err}"));
        }
    }

    /// Records the open file's on-disk identity after a read or a
    /// write of our own, the reference the change check compares to.
    /// Nothing is unsaved at either moment, so the pause save has
    /// nothing left to wait for.
    fn note_disk_state(&mut self) {
        self.disk_misses = 0;
        self.file_deleted = false;
        self.disk_conflict = false;
        self.pause_save.clear();
        self.disk_seen = self.path.as_deref().and_then(|path| {
            let meta = std::fs::metadata(path).ok()?;
            Some((meta.modified().ok()?, meta.len()))
        });
        // Not there, said by the disk itself: a disk that cannot tell
        // is no news, and such a file is not a new one.
        self.new_file = self.writable()
            && self
                .path
                .as_deref()
                .is_some_and(|path| matches!(disk_state(path), Ok(None)));
    }

    /// A file stands at the path of a new file before its first save:
    /// someone else put it there. With nothing typed the page takes it,
    /// as a file changed on disk is reloaded; over typed text the reader
    /// is told, and Ctrl+S is their word. True when one was found.
    fn new_file_arrived(&mut self, path: &Path) -> bool {
        let Ok(Some(state)) = disk_state(path) else {
            return false;
        };
        self.new_file = false;
        self.disk_misses = 0;
        self.disk_seen = Some(state);
        if self.edits_unsaved() {
            self.tell_disk_conflict();
        } else {
            self.reload_now();
        }
        true
    }

    /// The external-change check, run on focus and rate-limited on
    /// interaction frames: a changed file reloads under a clean
    /// document and reports through the notice over unsaved edits.
    fn check_disk(&mut self) {
        let now = Instant::now();
        if now < self.disk_check_at {
            return;
        }
        self.disk_check_at = now + Duration::from_secs(1);
        // The sidebar's folders first: with no file open, the welcome
        // page beside an open sidebar is where a new file should show.
        if self
            .sidebar
            .as_mut()
            .is_some_and(|side| side.refresh_if_changed())
        {
            self.request_redraw();
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.new_file {
            self.new_file_arrived(&path);
            return;
        }
        let Some(seen) = self.disk_seen else {
            return;
        };
        let Ok(state) = disk_state(&path) else {
            return;
        };
        match disk_verdict(seen, state, self.disk_misses, self.file_deleted) {
            DiskVerdict::Same => self.disk_misses = 0,
            DiskVerdict::MissingOnce => self.disk_misses += 1,
            DiskVerdict::Deleted => self.declare_deleted(&path),
            DiskVerdict::Back | DiskVerdict::Changed => {
                self.disk_misses = 0;
                self.file_deleted = false;
                self.disk_seen = state;
                if self.edits_unsaved() {
                    self.tell_disk_conflict();
                } else {
                    self.reload_now();
                }
            }
        }
    }

    /// A file opened in a second Oryx window, a step down and right of
    /// this one, this window untouched: a second copy of the program on
    /// the file, sharing the settings file, the last to write winning.
    fn open_beside(&mut self, path: &Path) {
        let at = self
            .gfx
            .as_ref()
            .and_then(|g| g.window.outer_position().ok())
            .map(|p| beside_step((p.x, p.y)));
        let Some(exe) = own_executable() else {
            self.show_notice(Failed, "Cannot open a second window: no program path");
            return;
        };
        if let Err(err) = start_second(&exe, beside_args(path, at)) {
            self.show_notice(Failed, &format!("Cannot open a second window: {err}"));
        }
    }

    /// Ctrl+Enter with the sidebar's keys: the highlighted file in a
    /// second window.
    fn open_selected_beside(&mut self) {
        if let Some(path) = self.sidebar.as_ref().and_then(Sidebar::selected_file) {
            self.open_beside(&path);
        }
    }

    /// The open file is gone: the reader told, and for a file Oryx can
    /// write back, the unsaved mark raised, the title with it.
    fn declare_deleted(&mut self, path: &Path) {
        self.disk_misses = 0;
        self.file_deleted = true;
        if self.writable() {
            let folder = path.parent().is_some_and(Path::is_dir);
            self.refresh_title();
            self.show_notice(Info, deleted_notice(folder));
        } else {
            self.show_notice(Info, "The file was deleted on disk");
        }
    }

    /// A file gone right now, at a moment that would discard its text:
    /// declared deleted at once, without the second check. Coming back
    /// to the window and quitting inside a second reached only the
    /// first check (the user's test, 17/09/2026). The cost of asking
    /// is a question; the cost of not asking is the text.
    fn settle_deleted(&mut self) {
        if self.file_deleted || self.disk_seen.is_none() {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        if !matches!(disk_state(&path), Ok(None)) {
            return;
        }
        self.declare_deleted(&path);
    }

    /// Whether the open file is one Oryx could write back: not a book,
    /// not a text that did not read cleanly; the editor's own door.
    fn writable(&self) -> bool {
        self.path.as_deref().is_some_and(|path| {
            edit::toggle(edit::Mode::Read, load::detect(path), self.lossy).is_ok()
        })
    }

    /// Guards an action that would discard unsaved edits behind the
    /// confirm modal; answers whether the action may run now. From
    /// inside the help page the stash restores first, so the check and
    /// the action both see the real document.
    fn guard_unsaved(&mut self, pending: confirm::Pending) -> bool {
        if self.help_stash.is_some() {
            self.help_return();
        }
        self.settle_deleted();
        if !self.edits_unsaved() {
            return true;
        }
        self.confirm = Some(confirm::Confirm::new(pending, self.file_name()));
        self.request_redraw();
        false
    }

    /// The open file's name, for the confirm's header; empty with no
    /// file open.
    fn file_name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Runs the action the confirm was holding.
    fn resolve_confirm(&mut self, event_loop: &ActiveEventLoop) {
        let Some(confirm) = self.confirm.take() else {
            return;
        };
        self.run_pending(confirm.into_pending(), event_loop);
    }

    /// Runs a step the unsaved-changes question held, once nothing is
    /// left unsaved or the edits are given up.
    fn run_pending(&mut self, pending: confirm::Pending, event_loop: &ActiveEventLoop) {
        match pending {
            confirm::Pending::Quit => self.quit(event_loop),
            confirm::Pending::Reload => self.reload_now(),
            confirm::Pending::Refetch => self.refetch_now(),
            confirm::Pending::Open(path, reroot) => self.open_file(&path, reroot),
            confirm::Pending::New => self.new_file(),
            confirm::Pending::Note => self.open_note(),
            // Answered through `recover_decide`, never resolved here.
            confirm::Pending::Recover => {}
        }
        self.request_redraw();
    }

    /// One key against the open confirm modal.
    fn confirm_key(&mut self, key: &Key, event_loop: &ActiveEventLoop) {
        let Some(confirm) = self.confirm.as_mut() else {
            return;
        };
        let before = confirm.focus();
        let decision = confirm.key(key);
        // A moved focus shows at once, not at the next mouse move.
        if confirm.focus() != before {
            self.request_redraw();
        }
        self.confirm_decide(decision, event_loop);
    }

    /// Acts on a decision taken on the modal, by key or by click.
    fn confirm_decide(&mut self, decision: confirm::Decision, event_loop: &ActiveEventLoop) {
        if self
            .confirm
            .as_ref()
            .is_some_and(confirm::Confirm::is_recovery)
        {
            self.recover_decide(decision);
            return;
        }
        match decision {
            // A question put aside unanswered gives the window back, or
            // gives the place back to a recovery question it covered:
            // the close button can raise the quit's question over one.
            confirm::Decision::Save => {
                // An unnamed note is saved through `save_as`. With no
                // dialog of the system that opens the path field and
                // answers at once: the field then holds the step, which
                // follows its save.
                if let Some(state) = self.path_ask.as_mut() {
                    state.asked = false;
                }
                if self.save() {
                    self.resolve_confirm(event_loop);
                } else if self
                    .path_ask
                    .as_ref()
                    .is_some_and(|state| state.asked && state.ask == Ask::SaveAs)
                {
                    // The history step goes with the open it waits on,
                    // so that no other open takes it meanwhile. A
                    // recovery question the quit's question covered
                    // comes back now, as after any answer.
                    let step = self.pending_step.take();
                    let pending = self.confirm.take().map(confirm::Confirm::into_pending);
                    if let Some(state) = self.path_ask.as_mut() {
                        state.then = pending.map(|pending| (pending, step));
                    }
                    self.ask_next_leftover();
                } else {
                    // The open the question held does not happen, so a
                    // step that waited on it is given up, as on Cancel:
                    // left standing, it would turn the next open of that
                    // file into the step.
                    self.pending_step = None;
                    self.ask_next_leftover();
                }
            }
            // The edits leave before the step the question held, so that
            // nothing between the decision and the step's end saves them
            // (the pause save runs in the same pass once the question is
            // gone). A step that opened a file has a document of its own
            // and a ledger of its own; a quit has no next frame. A step
            // that came back without either, a cancelled dialog or a
            // folder missing, left the document in place: the text then
            // goes back to the file's.
            confirm::Decision::Discard => {
                let edits = self.ledger.take();
                self.undo = None;
                self.rehighlight_at = None;
                self.refresh_title();
                let shown = Arc::clone(&self.document.source);
                self.resolve_confirm(event_loop);
                if let Some(edits) = edits {
                    if !event_loop.exiting() && Arc::ptr_eq(&shown, &self.document.source) {
                        self.discard_edits(edits);
                    }
                }
            }
            confirm::Decision::Cancel => {
                self.pending_step = None;
                self.ask_next_leftover();
            }
            confirm::Decision::Hold => {}
        }
    }

    /// The exact frontier of a block: the lines verified for the current
    /// text, zero for a block without colors.
    fn frontier(&self, block: usize) -> usize {
        match self.document.blocks.get(block).map(|b| &b.kind) {
            Some(BlockKind::CodeBlock { exact, .. }) => *exact,
            _ => 0,
        }
    }

    /// Colors the lines of a key on the window's thread (Task 327): the
    /// table's walk from the nearest trusted seam, at or before the
    /// frontier, toward the end of the touched lines, within
    /// `KEY_COLOR_BUDGET` (`seams::Table::on_key`). Its spans go into
    /// the block before the layout shapes the touched lines, so the
    /// colors are in the frame of the key. Answers whether the lines
    /// below are owed a re-coloring by the worker: not when the walk
    /// reached the end of the touched lines and found the state there
    /// unchanged, and never for a block with no grammar.
    fn color_on_key(
        &mut self,
        exact0: usize,
        old: &std::ops::Range<usize>,
        new: &std::ops::Range<usize>,
    ) -> oryx::style::seams::KeyColors {
        let source = Arc::clone(&self.document.source);
        let Some(BlockKind::CodeBlock {
            language,
            lines,
            highlights,
            exact,
        }) = self.document.blocks.first_mut().map(|b| &mut b.kind)
        else {
            return oryx::style::seams::KeyColors {
                owed: false,
                above: new.start..new.start,
            };
        };
        self.seams.entry(0).or_default().on_key(
            &source,
            lines,
            language.as_deref(),
            highlights,
            exact,
            exact0,
            old,
            new,
            highlight::KEY_COLOR_BUDGET,
            || true,
        )
    }

    /// Restarts the highlight worker over the lines below a key, the
    /// rest timer's due action. The sweep resumes from the nearest
    /// stored seam at or before the exact frontier, the end of the key's
    /// lines when its walk reached it, and converges against the seams
    /// past the frontier, cutting a chunk at the key's lines so that
    /// seams stand there for the next key: typing anywhere re-colors
    /// about one chunk, not the block.
    fn rehighlight_edited(&mut self) {
        let cuts = [self.key_lines.start, self.key_lines.end];
        let pending = load::pending_from(&self.document, &self.seams, &cuts);
        if pending.is_empty() {
            return;
        }
        // The resumed sweep converges against the stored table, which
        // therefore survives the start; its arrivals upsert their own
        // lines. A guess still in flight is dropped by the start, and
        // none is asked while a seam stands past the frontier
        // (`speculation_target`).
        self.spec_band = None;
        self.flush_first = true;
        let waker = self.waker.clone();
        self.highlighter.start(pending, move || waker());
    }

    /// Repaints the title; the unsaved dot follows the undo head
    /// against the save point, correct through undo past a save, and
    /// the mode word follows the editor.
    fn refresh_title(&mut self) {
        let dirty = self.undo.as_ref().is_some_and(Undo::is_dirty)
            || (self.file_deleted && self.writable());
        if let (Some(gfx), Some(path)) = (self.gfx.as_ref(), self.path.as_deref()) {
            gfx.window.set_title(&window_title(
                self.document.title.as_deref(),
                Some(path),
                dirty,
                self.mode == edit::Mode::Edit,
            ));
        }
    }

    /// The source range the standing selection covers, when one does.
    fn selection_source_range(&self) -> Option<std::ops::Range<usize>> {
        let sel = self.selection.filter(|s| !s.is_empty())?;
        caret::selection_range(&self.document, &sel)
    }

    /// The anchor a growing selection keeps: its non-active end.
    fn selection_anchor_offset(&self) -> Option<usize> {
        let sel = self.selection.filter(|s| !s.is_empty())?;
        caret::model_offset(&self.document, &sel.start)
    }

    /// Enter: the markdown continuation when the source view speaks
    /// markdown and no selection stands, else the plain indent carry.
    /// The split point is the selection start when one stands, since
    /// the replacement happens in the same splice and the caret lands
    /// on that line. Structural either way. With Shift in a markdown
    /// source the line takes a hard break instead and the construct is
    /// not continued; where a hard break means nothing, and in every
    /// other kind of file, Shift+Enter is Enter.
    fn press_enter(&mut self, shift: bool) {
        let selected = self.selection_source_range();
        let at = selected
            .clone()
            .map_or_else(|| self.caret.map_or(0, |c| c.offset), |r| r.start);
        let markdown = self.markdown_source();
        let (start, decision, plain, hard) = {
            let source = &self.document.source;
            let start = source[..at].rfind('\n').map_or(0, |i| i + 1);
            let end = source[at..].find('\n').map_or(source.len(), |i| at + i);
            let line = &source[start..end];
            let col = at - start;
            let decision = (selected.is_none() && markdown)
                .then(|| edit::manners::markdown_enter(line, col))
                .flatten();
            let hard = (shift && markdown)
                .then(|| edit::manners::hard_break(line, col))
                .flatten();
            (start, decision, edit::manners::enter_text(line, col), hard)
        };
        if let Some(text) = hard {
            self.type_over(&text, Kind::Structural);
            return;
        }
        match decision {
            Some(edit::manners::MarkdownEnter::Insert(text)) => {
                // The items below a numbered item count on from the new
                // one, in the same splice and the same undo unit.
                match edit::manners::renumber_tail(&self.document.source, at, &text) {
                    Some((end, tail)) => {
                        let full = format!("{text}{tail}");
                        self.type_edit_at(at..end, &full, Kind::Structural, at + text.len());
                    }
                    None => self.type_over(&text, Kind::Structural),
                }
            }
            Some(edit::manners::MarkdownEnter::Unwind(len)) => {
                self.type_edit(start..start + len, "", Kind::Structural);
            }
            None => self.type_over(&plain, Kind::Structural),
        }
    }

    /// Tab and Shift+Tab: the file's indent unit inserted at the
    /// caret, or the touched lines moved whole. A selection spanning
    /// more than one line indents and outdents every line it touches
    /// in one structural unit, and survives the edit.
    fn press_tab(&mut self, outdent: bool) {
        let multi = self
            .selection_source_range()
            .is_some_and(|r| self.document.source[r].contains('\n'));
        if !outdent && !multi {
            // On a markdown list item with the caret at or before the
            // content, where Enter's continuation leaves it, Tab nests
            // the item instead of typing into it.
            if self.selection_source_range().is_none() && self.markdown_source() {
                let at = self.caret.map_or(0, |c| c.offset);
                let source = &self.document.source;
                let start = source[..at].rfind('\n').map_or(0, |i| i + 1);
                let end = source[at..].find('\n').map_or(source.len(), |i| at + i);
                if edit::manners::tab_nests(&source[start..end], at - start) {
                    self.indent_lines(false);
                    return;
                }
            }
            let unit = edit::manners::indent_unit(&self.document.source, self.markdown_source());
            self.type_over(&unit.text(), Kind::Insert);
            return;
        }
        self.indent_lines(outdent);
    }

    /// The line burst behind press_tab: the lines the selection
    /// touches, or the caret's line alone, re-indented in one undo unit
    /// (`rewrite_lines`). In markdown an indent that would stop list
    /// items being list items is refused with the reason.
    fn indent_lines(&mut self, outdent: bool) {
        if !outdent && self.markdown_source() {
            let (start, end) = self.line_span();
            if let Some(refusal) = edit::manners::nest_refusal(&self.document.source, start, end) {
                self.show_notice(Failed, refusal.message());
                return;
            }
        }
        let markdown = self.markdown_source();
        let unit = edit::manners::indent_unit(&self.document.source, markdown);
        self.rewrite_lines(|region| {
            if markdown {
                return edit::manners::reindent_markdown(region, &unit, outdent);
            }
            let (text, deltas) = edit::manners::reindent(region, &unit, outdent);
            (text, deltas.into_iter().map(|d| (0, d)).collect())
        });
    }

    /// The list keys: the selected lines, or the caret's line, made a
    /// list of `kind`, cleared when they already are one, or converted
    /// from another kind. Markdown files only.
    fn list_lines(&mut self, kind: edit::manners::ListKind) {
        if !self.markdown_source() {
            return;
        }
        self.rewrite_lines(|region| edit::manners::list_lines(region, kind));
    }

    /// The quote key: the selected lines, or the caret's line, quoted,
    /// or unquoted when they already are. Markdown files only.
    fn quote_lines(&mut self) {
        if !self.markdown_source() {
            return;
        }
        self.rewrite_lines(edit::manners::quote_lines);
    }

    /// The heading keys: the selected lines, or the caret's line, set
    /// to a level, or cleared when they already sit at it. Markdown
    /// files only.
    fn heading_lines(&mut self, level: u8) {
        if !self.markdown_source() {
            return;
        }
        self.rewrite_lines(|region| edit::manners::heading_lines(region, level));
    }

    /// Ctrl+L: the task box of the caret's line, or of every selected
    /// line that has one, flipped. Markdown files only.
    fn toggle_tasks(&mut self) {
        if !self.markdown_source() {
            return;
        }
        self.rewrite_lines(edit::manners::toggle_tasks);
    }

    /// Ctrl+B, Ctrl+I and Ctrl+`: the mark toggled around the selection
    /// or the word under the caret, one undo unit; the inner text stays
    /// selected when a selection stood, the caret keeps its letter when
    /// none did. Markdown files only.
    fn toggle_mark(&mut self, mark: &str) {
        if !self.markdown_source() {
            return;
        }
        let selection = self.selection_source_range();
        let had_selection = selection.is_some();
        let caret = self.caret.map_or(0, |c| c.offset);
        let edit = edit::manners::toggle_mark(&self.document.source, selection, caret, mark);
        // A step over a closing mark changes no text: the caret moves,
        // and the file is as clean, the undo history as long, as before.
        if edit.replace.is_empty() && edit.text.is_empty() {
            self.place_caret_at(edit.caret, By::Key);
            return;
        }
        self.type_edit_at(edit.replace, &edit.text, Kind::Structural, edit.caret);
        if had_selection && !edit.inner.is_empty() {
            if let Some(s) = caret::span_selection(&self.document, edit.inner.start, edit.inner.end)
            {
                self.sel_anchor = Some(s.start);
                self.selection = Some(s);
            }
        }
        self.rehighlight_now();
    }

    /// Ctrl+U: the next case of the selection, or of the word under the
    /// caret. The new text stays selected, so the key cycles on. Editor
    /// only, as the other editing keys.
    fn cycle_case(&mut self) {
        if self.mode != edit::Mode::Edit {
            return;
        }
        let selection = self.selection_source_range();
        let had_selection = selection.is_some();
        let caret = self.caret.map_or(0, |c| c.offset);
        let markdown = self.markdown_source();
        let Some(edit) =
            edit::manners::case_edit(&self.document.source, selection, caret, markdown)
        else {
            return;
        };
        self.type_edit_at(edit.replace, &edit.text, Kind::Structural, edit.caret);
        if had_selection {
            if let Some(s) = caret::span_selection(&self.document, edit.inner.start, edit.inner.end)
            {
                self.sel_anchor = Some(s.start);
                self.selection = Some(s);
            }
        }
        self.rehighlight_now();
    }

    /// Ctrl+K: a link around the selection, or an empty one, the caret
    /// where the next thing gets typed. Markdown files only.
    fn insert_link(&mut self) {
        if !self.markdown_source() {
            return;
        }
        let selection = self.selection_source_range();
        let caret = self.caret.map_or(0, |c| c.offset);
        let edit = edit::manners::link_edit(&self.document.source, selection, caret);
        self.type_edit_at(edit.replace, &edit.text, Kind::Structural, edit.caret);
        self.rehighlight_now();
    }

    /// The whole lines the selection touches, or the caret's line: the
    /// start and the end without the trailing newline. A selection
    /// ending at a line start leaves that line alone.
    fn line_span(&self) -> (usize, usize) {
        let caret = self.caret.map_or(0, |c| c.offset);
        let (from, to) = self
            .selection_source_range()
            .map_or((caret, caret), |r| (r.start, r.end));
        let source = &self.document.source;
        let start = source[..from].rfind('\n').map_or(0, |i| i + 1);
        let last = if to > from && source[..to].ends_with('\n') {
            to - 1
        } else {
            to
        };
        let end = source[last..].find('\n').map_or(source.len(), |i| last + i);
        (start, end)
    }

    /// Alt+Up and Alt+Down: the selected lines, or the caret's line,
    /// swapped with the line above or below, one undo unit; the caret
    /// and the selection ride along. Every file kind.
    fn move_lines(&mut self, up: bool) {
        if self.mode != edit::Mode::Edit {
            return;
        }
        let (start, end) = self.line_span();
        let Some((replace, text, delta)) =
            edit::manners::move_lines(&self.document.source, start..end, up)
        else {
            return;
        };
        let caret_before = self.caret.map_or(0, |c| c.offset);
        let anchor_before = self.selection_anchor_offset();
        // A move keeps the file's length. A selection ending at the
        // next line's start rides past the block when the block becomes
        // the file's last line, which has no line after it: it stops at
        // the end.
        let len = self.document.source.len();
        let shift = |p: usize| ((p as i64 + delta) as usize).min(len);
        let caret_after = shift(caret_before);
        self.type_edit_at(replace, &text, Kind::Structural, caret_after);
        if let Some(anchor) = anchor_before.map(shift).filter(|a| *a != caret_after) {
            if let Some(s) = caret::span_selection(&self.document, anchor, caret_after) {
                self.sel_anchor = Some(s.start);
                self.selection = Some(s);
            }
        }
        self.rehighlight_now();
    }

    /// Ctrl+Shift+D: the selected lines, or the caret's line, copied
    /// below themselves, the caret and the selection on the copy. Every
    /// file kind.
    fn duplicate_lines(&mut self) {
        if self.mode != edit::Mode::Edit {
            return;
        }
        let (start, end) = self.line_span();
        let (replace, text, delta) =
            edit::manners::duplicate_lines(&self.document.source, start..end);
        let caret_before = self.caret.map_or(0, |c| c.offset);
        let anchor_before = self.selection_anchor_offset();
        let shift = |p: usize| (p as i64 + delta) as usize;
        let caret_after = shift(caret_before);
        self.type_edit_at(replace, &text, Kind::Structural, caret_after);
        if let Some(anchor) = anchor_before.map(shift).filter(|a| *a != caret_after) {
            if let Some(s) = caret::span_selection(&self.document, anchor, caret_after) {
                self.sel_anchor = Some(s.start);
                self.selection = Some(s);
            }
        }
        self.rehighlight_now();
    }

    /// Ctrl+Shift+K: the selected lines, or the caret's line, removed
    /// whole, the caret on the line that follows at its old column, or
    /// at the file's new end. Every file kind.
    fn delete_lines(&mut self) {
        if self.mode != edit::Mode::Edit {
            return;
        }
        let (start, end) = self.line_span();
        let caret_before = self.caret.map_or(0, |c| c.offset);
        let column = caret_before
            - self.document.source[..caret_before]
                .rfind('\n')
                .map_or(0, |i| i + 1);
        let (replace, landing) = edit::manners::delete_lines(&self.document.source, start..end);
        self.type_edit(replace, "", Kind::Structural);
        let source = &self.document.source;
        let landing = landing.min(source.len());
        let line_end = source[landing..]
            .find('\n')
            .map_or(source.len(), |i| landing + i);
        let caret_after =
            landing + edit::manners::seat_at_column(&source[landing..line_end], column);
        self.seat_caret_after_edit(caret_after);
        self.rehighlight_now();
    }

    /// Ctrl+/: the selected lines, or the caret's line, commented in
    /// the file's language, or uncommented when they already are; a
    /// markdown source takes the HTML comment. Nothing in a language
    /// without comments or in plain text.
    fn comment_lines(&mut self) {
        if self.mode != edit::Mode::Edit {
            return;
        }
        let language = match self.document.blocks.first().map(|b| &b.kind) {
            Some(BlockKind::CodeBlock { language, .. }) if !self.document.plain_file => {
                language.clone()
            }
            _ => None,
        };
        let Some(style) = edit::manners::comment_style(language.as_deref(), self.markdown_source())
        else {
            return;
        };
        self.rewrite_lines(|region| edit::manners::comment_lines(region, style));
    }

    /// A shortcut's edit is not typing: the re-coloring the rest timer
    /// owes after a keystroke starts at once, so moved or rewritten
    /// lines never sit plain while the keys keep coming.
    fn rehighlight_now(&mut self) {
        if self.rehighlight_at.take().is_some() {
            self.rehighlight_edited();
        }
    }

    /// Rewrites the lines the selection touches, or the caret's line
    /// alone, in one undo unit, each changed line an edit of its own. `rewrite` answers the
    /// new region and, per line, the byte column where the line
    /// changed and the delta. Caret and selection ride the per-line
    /// deltas rather than the splice's own seat, by `ride_rewrite`'s
    /// rule; both stand at or after the region's start, and a selection
    /// may end at the start of the line after it.
    fn rewrite_lines(&mut self, rewrite: impl FnOnce(&str) -> (String, Vec<(usize, i64)>)) {
        let caret_before = self.caret.map_or(0, |c| c.offset);
        let anchor_before = self.selection_anchor_offset();
        let (start, end) = self.line_span();
        let source = self.document.source.clone();
        let (text, edits) = rewrite(&source[start..end]);
        if text == source[start..end] {
            return;
        }
        let map = |p: usize| -> usize {
            let rel = p.max(start) - start;
            start + edit::manners::ride_rewrite(&source[start..end], &text, &edits, rel)
        };
        let caret_after = map(caret_before);
        let anchor_after = anchor_before.map(map);
        // Each changed line is an edit of its own for the ledger and the
        // history, so no edit holds a line break, and each line keeps
        // the ending it has in the file.
        let pieces = splice::line_pieces(&source[start..end], &text, start);
        debug_assert!(pieces.is_some(), "a line command keeps the number of lines");
        let pieces = pieces.unwrap_or_else(|| vec![(start..end, text.clone())]);
        let Some((range, joined)) = splice::combine(&source, &pieces) else {
            return;
        };
        let step = Replay {
            range,
            text: joined,
            pieces,
        };
        if !self.apply_edit(&step, caret_after) {
            return;
        }
        if let Some(hist) = self.undo.as_mut() {
            hist.record_each(
                &source,
                &step.pieces,
                (caret_before, caret_after),
                Instant::now(),
            );
        }
        self.seat_caret_after_edit(caret_after);
        // The selection apply_edit cleared comes back, its ends mapped.
        if let Some(anchor) = anchor_after.filter(|a| *a != caret_after) {
            if let Some(s) = caret::span_selection(&self.document, anchor, caret_after) {
                self.sel_anchor = Some(s.start);
                self.selection = Some(s);
            }
        }
        self.rehighlight_now();
    }

    /// True while the editor shows a markdown file's own bytes, the
    /// one kind whose Enter continues lists and quotes.
    fn markdown_source(&self) -> bool {
        self.mode == edit::Mode::Edit
            && self
                .path
                .as_deref()
                .is_some_and(|p| load::detect(p) == load::FileKind::Markdown)
    }

    /// Typing a bracket, a quote or, in markdown, a star, an underscore
    /// or a backtick over a selection wraps it in the pair instead of
    /// replacing it, one undo unit, and keeps the inner text selected
    /// so a second star makes bold. False when nothing was wrapped.
    fn wrap_selection(&mut self, typed: &str) -> bool {
        let Some(range) = self.selection_source_range() else {
            return false;
        };
        let Some((open, close)) = edit::manners::wrap_pair(typed, self.markdown_source()) else {
            return false;
        };
        let inner = self.document.source[range.clone()].to_string();
        let text = format!("{open}{inner}{close}");
        let start = range.start + open.len();
        let end = start + inner.len();
        self.type_edit_at(range, &text, Kind::Structural, end);
        if let Some(s) = caret::span_selection(&self.document, start, end) {
            self.sel_anchor = Some(s.start);
            self.selection = Some(s);
        }
        self.rehighlight_now();
        true
    }

    /// Typing consumes the selection when one stands, else the caret
    /// point. Replacing a selection is structural whatever the key.
    fn type_over(&mut self, text: &str, kind: Kind) {
        match self.selection_source_range() {
            Some(range) => self.type_edit(range, text, Kind::Structural),
            None => {
                let at = self.caret.map_or(0, |c| c.offset);
                self.type_edit(at..at, text, kind);
            }
        }
    }

    /// Deletes the standing selection; false when there is none.
    fn delete_selection(&mut self) -> bool {
        match self.selection_source_range() {
            Some(range) => {
                self.type_edit(range, "", Kind::Structural);
                true
            }
            None => false,
        }
    }

    /// Seats the caret at an offset, blink restarted, view snapped.
    /// `by` says what put it there (`show_caret`).
    fn place_caret_at(&mut self, offset: usize, by: By) {
        self.caret = Some(Caret::at(offset));
        self.wake_caret();
        self.show_caret(by);
        self.request_redraw();
    }

    /// One caret motion: growing the selection while Shift holds, and
    /// otherwise collapsing it, plain Left and Right to its edges the
    /// way every editor does.
    fn move_caret(&mut self, motion: Motion, shift: bool) {
        self.reader_scrolls();
        if shift {
            let anchor = self
                .selection_anchor_offset()
                .or_else(|| self.caret.map(|c| c.offset));
            self.step_caret(motion);
            let caret_off = self.caret.map(|c| c.offset);
            self.selection = match (anchor, caret_off) {
                (Some(a), Some(c)) if a != c => caret::span_selection(&self.document, a, c),
                _ => None,
            };
            self.occurrences_at = self
                .selection
                .is_some()
                .then(|| Instant::now() + OCCURRENCES_PAUSE);
            self.band = None;
            self.request_redraw();
            return;
        }
        if let Some(range) = self.selection_source_range() {
            self.selection = None;
            self.sel_anchor = None;
            self.band = None;
            match motion {
                Motion::Left => self.place_caret_at(range.start, By::Key),
                Motion::Right => self.place_caret_at(range.end, By::Key),
                _ => self.step_caret(motion),
            }
        } else {
            self.step_caret(motion);
        }
    }

    /// After a mouse selection, the caret takes the active end. The
    /// mouse moves no view in typewriter mode: the view makes the
    /// smallest move that shows the caret, as with the mode off.
    fn caret_to_selection_edge(&mut self) {
        if let Some(sel) = self.selection {
            if let Some(off) = caret::model_offset(&self.document, &sel.end) {
                self.place_caret_at(off, By::Mouse);
            }
        }
    }

    /// Cut is copy plus a delete splice; inert outside edit mode. With
    /// nothing selected it takes the caret's line, ending included, as
    /// one undo unit.
    fn cut_selection(&mut self) {
        if self.mode != edit::Mode::Edit {
            return;
        }
        let Some(range) = self.selection_source_range().filter(|r| !r.is_empty()) else {
            if let Some(take) = self.caret_line() {
                self.set_clipboard(take.text.clone());
                self.line_clip = Some(take.text);
                self.type_edit_at(take.cut, "", Kind::Structural, take.caret);
            }
            return;
        };
        self.copy_selection(false);
        self.type_edit(range, "", Kind::Structural);
    }

    /// The caret's line for a copy or a cut with nothing selected; the
    /// editor only.
    fn caret_line(&self) -> Option<edit::manners::LineTake> {
        if self.mode != edit::Mode::Edit {
            return None;
        }
        let caret = self.caret?.offset;
        edit::manners::line_take(&self.document.source, caret)
    }

    /// Pastes the clipboard as source bytes at the caret, replacing the
    /// selection when one stands; inert outside edit mode.
    fn paste_clipboard(&mut self, full: bool) {
        if self.mode != edit::Mode::Edit {
            return;
        }
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new()
                .map_err(|err| eprintln!("oryx: no clipboard: {err}"))
                .ok();
        }
        // Clipboard line endings normalize like the load; the ledger
        // writes the file's own ending back on save. Text wins; with no
        // text to paste, a picture on the clipboard is looked for.
        let text = self
            .clipboard
            .as_mut()
            .and_then(|c| c.get_text().ok())
            .map(|text| load::without_returns(&text))
            .filter(|text| !text.is_empty());
        let Some(text) = text else {
            self.paste_picture(full);
            return;
        };
        // A line taken whole goes back whole, above the caret's line. The
        // clipboard may have changed hands since, so its text is compared
        // with the line's; a selection is replaced like any paste.
        let selected = self.selection_source_range().is_some_and(|r| !r.is_empty());
        if !selected && self.line_clip.as_deref() == Some(&*text) {
            let caret = self.caret.map_or(0, |c| c.offset);
            let (at, after) = edit::manners::line_paste(&self.document.source, caret, &text);
            self.type_edit_at(at..at, &text, Kind::Structural, after);
            return;
        }
        // An address pasted over selected markdown text links the text.
        if self.markdown_source() {
            let selection = self.selection_source_range();
            if let Some(edit) = edit::manners::link_paste(&self.document.source, selection, &text) {
                self.type_edit_at(edit.replace, &edit.text, Kind::Structural, edit.caret);
                return;
            }
        }
        self.type_over(&text, Kind::Structural);
    }

    /// Ctrl+V with a picture and no text on the clipboard, in a markdown
    /// file: the picture is written beside the file and linked at the
    /// caret, which lands between the brackets for the description. A
    /// picture above `attach::LIMIT` is reduced to it; Ctrl+Shift+V asks
    /// for every pixel with `full`.
    fn paste_picture(&mut self, full: bool) {
        // The clipboard offers a picture as PNG or not at all: a program
        // that puts only a JPEG there gives nothing here, and the reader
        // is told rather than left with a key that did nothing.
        let Some(picture) = self.clipboard.as_mut().and_then(|c| c.get_image().ok()) else {
            self.show_notice(
                Failed,
                "The clipboard holds no text and no picture Oryx can paste",
            );
            return;
        };
        if !self.markdown_source() {
            self.show_notice(Failed, "A picture pastes into a markdown file");
            return;
        }
        let Some(file) = self.pictures_home() else {
            return;
        };
        let stamp = edit::attach::stamp(std::time::SystemTime::now());
        let saved = edit::attach::save_pasted(
            &file,
            &stamp,
            picture.width as u32,
            picture.height as u32,
            &picture.bytes,
            full,
        );
        match saved {
            Ok(saved) => {
                self.link_picture(&saved.relative, true);
                // A paste writes a file the reader did not name, and a
                // reduced one has lost pixels for good: both are said.
                self.show_notice(Done, &match saved.resized {
                    Some((_, to)) => format!(
                        "Oryx made the picture smaller ({}x{}). Ctrl+Shift+V pastes it without resizing.",
                        to.0, to.1
                    ),
                    None => format!("Picture saved as {}", saved.relative.display()),
                });
            }
            Err(err) => {
                self.show_notice(Failed, &format!("Oryx could not save the picture: {err}"))
            }
        }
    }

    /// An image file dropped on a markdown file being edited: linked
    /// where it lies under the file's folder, copied beside the file
    /// otherwise, the copy of a big JPEG or PNG reduced to
    /// `attach::LIMIT`.
    fn drop_picture(&mut self, image: &Path) {
        let Some(file) = self.pictures_home() else {
            return;
        };
        match edit::attach::adopt_dropped(&file, image) {
            Ok(saved) => {
                self.link_picture(&saved.relative, false);
                if let Some((_, to)) = saved.resized {
                    self.show_notice(Done, &format!(
                        "Oryx saved a smaller copy ({}x{}) in images. The source file was not changed.",
                        to.0, to.1
                    ));
                }
            }
            Err(err) => {
                self.show_notice(Failed, &format!("Oryx could not copy the picture: {err}"))
            }
        }
    }

    /// The file pictures are kept beside. An untitled note and piped
    /// text live in a folder of Oryx's own until their first save, no
    /// place for pictures, so they answer None and say what to do.
    fn pictures_home(&mut self) -> Option<PathBuf> {
        if self.unnamed() {
            self.show_notice(
                Failed,
                "Save this file first with Ctrl+S, so Oryx knows where to keep its pictures.",
            );
            return None;
        }
        self.path.clone()
    }

    /// Types the link of a picture already on disk. A pasted picture
    /// leaves the caret between the brackets, for its description; a
    /// dropped one leaves it after the link, where the next file of the
    /// same drop goes.
    fn link_picture(&mut self, relative: &Path, describe: bool) {
        let destinations = [edit::attach::destination(relative)];
        let at = self.caret.map_or(0, |c| c.offset);
        let replace = self.selection_source_range().unwrap_or(at..at);
        let insert = edit::attach::insertion(&self.document.source, replace, &destinations);
        let caret = if describe {
            insert.inside
        } else {
            insert.after
        };
        self.type_edit_at(insert.replace, &insert.text, Kind::Structural, caret);
    }

    /// A click while editing places the caret at the character.
    fn place_caret(&mut self) {
        let x = self.cursor.x as f32 - self.inset();
        let y = DocY::from(self.pointer_y()) + self.view.scroll_y;
        let Some(lay) = self.layout.as_ref() else {
            return;
        };
        if let Some(placed) = caret::place(lay, &self.document, &mut self.fonts, x, y) {
            self.caret = Some(placed);
            self.view.caret_clicked();
            // Focus mode lights the clicked row.
            self.focus_back();
            if self.selection.take().is_some() {
                self.band = None;
            }
            self.sel_anchor = None;
            self.wake_caret();
            self.request_redraw();
        }
    }

    /// A press in the text of the editor while the view asks for the
    /// picture of the wait, read on what the frame shows
    /// (`View::press_reads`). On the picture, the caret goes to the
    /// character under the pointer, and the editor is seated on its row
    /// where the picture shows it (`View::caret_clicked_on_picture`).
    /// On a frame that is blank under the pointer, the press moves
    /// nothing. The file's layout does not hold those rows, so nothing
    /// of the press is read there: a double click, a press with Shift
    /// and a drag select nothing, and act as one click does. Answers
    /// false when the frame shows the page there, and the press is read
    /// on the layout as ever.
    fn press_on_picture(&mut self) -> bool {
        let x = self.cursor.x as f32 - self.inset();
        let y = self.pointer_y();
        let painted = self.preview.as_ref().and_then(|frame| frame.painted);
        let reads = {
            let (view, page) = self.page();
            view.press_reads(&page, painted.is_some(), y)
        };
        match reads {
            PressReads::Page => return false,
            PressReads::Nothing => {
                self.last_click = None;
                return true;
            }
            PressReads::Picture => {}
        }
        let (Some(frame), Some((top, _))) = (self.preview.as_ref(), painted) else {
            return false;
        };
        let top = DocY::from_bits(top);
        let placed = click_on_picture(&frame.preview, &mut self.fonts, top, x, y);
        if let Some((placed, mark)) = placed {
            debug_assert!(
                self.document.source.is_char_boundary(placed.offset),
                "a click on a picture put the caret at {}, not a place of a text of {} bytes",
                placed.offset,
                self.document.source.len()
            );
            self.caret = Some(placed);
            self.focus_back();
            let (view, mut page) = self.page();
            view.caret_clicked_on_picture(&mut page, mark);
            if self.selection.take().is_some() {
                self.band = None;
            }
            self.sel_anchor = None;
            self.last_click = None;
            self.wake_caret();
            self.request_redraw();
        }
        true
    }

    /// A press on a page that is read while the frame shows the
    /// picture of a place (`page_pictured`). The layout holds another
    /// place of the page under the pointer, so the press is read on
    /// nothing: it starts no selection, joins no chain of clicks, and
    /// its release follows no link. Answers false when the frame is
    /// the layout's.
    fn press_on_page_picture(&mut self) -> bool {
        if !self.page_pictured() {
            return false;
        }
        self.last_click = None;
        true
    }

    /// Opens the search bar with the last query standing selected, so
    /// typing replaces it; Ctrl+F on an open bar reselects the same way.
    fn open_search(&mut self) {
        self.close_goto();
        self.close_path_ask();
        if let Some(state) = self.search.as_mut() {
            state.query.select_all();
            if let Some(row) = state.replace.as_mut() {
                row.focused = false;
            }
            state.doc_intent = false;
            self.request_redraw();
            return;
        }
        self.search_origin = self.here();
        // The reader looks at the page and its matches from here on: a
        // seat of the editor that waits for the measure would take the
        // view from them when it lands. The origin above keeps its
        // place for the way back.
        self.view.drop_parked_row();
        let mut query = TextField::new(self.last_query.clone());
        query.select_all();
        self.search = Some(SearchState {
            query,
            query_view: search::FieldView::default(),
            replace_view: search::FieldView::default(),
            regex: self.last_regex,
            error: false,
            replace: None,
            seek: None,
            doc_intent: false,
            matches: Vec::new(),
            rects: Vec::new(),
            rects_scroll: 0.0,
            current: 0,
            stale: true,
            asked: false,
            settle: false,
        });
        self.band = None;
        self.request_redraw();
    }

    /// Opens find and replace: the search bar with the replace row,
    /// editing only. On an already open bar the focus moves to the
    /// replace field; a fresh open starts in the query.
    fn open_replace(&mut self) {
        if self.mode != edit::Mode::Edit {
            return;
        }
        let was_open = self.search.is_some();
        self.open_search();
        let Some(state) = self.search.as_mut() else {
            return;
        };
        if state.replace.is_none() {
            state.replace = Some(ReplaceRow {
                field: TextField::new(self.last_replace.clone()),
                focused: false,
            });
        }
        let row = state.replace.as_mut().expect("row just ensured");
        row.focused = was_open;
        if was_open {
            row.field.select_all();
        }
        self.request_redraw();
    }

    fn close_search(&mut self) {
        self.search_mouse = false;
        self.search_drag = false;
        if let Some(state) = self.search.take() {
            self.last_query = state.query.text().to_string();
            self.last_regex = state.regex;
            if let Some(row) = state.replace.as_ref() {
                self.last_replace = row.field.text().to_string();
            }
            self.band = None;
            self.request_redraw();
        }
    }

    /// True when the page is a file of lines a number can name: not a
    /// book, not a comic, and not a page of Oryx's own.
    fn has_lines(&self) -> bool {
        self.path.is_some()
            && !self.open_failed
            && self.document.book_id.is_none()
            && !self.document.comic_file
    }

    /// Ctrl+G: the go to line field in the search bar's corner, empty
    /// each time. A second press closes it, and a page without lines
    /// leaves the key quiet.
    fn open_goto(&mut self) {
        if self.goto.is_some() {
            self.close_goto();
            return;
        }
        if !self.has_lines() {
            return;
        }
        self.close_search();
        self.close_path_ask();
        self.goto = Some(GotoState::new(goto::line_count(&self.document.source)));
        self.request_redraw();
    }

    /// A file dialog could not appear: the path field opens in its
    /// place, on the folder and the name the dialog would have offered,
    /// and the library's reason goes to the terminal. The folder falls
    /// back to the home folder, then to the working directory.
    fn open_path_ask(&mut self, ask: Ask, folder: Option<PathBuf>, name: Option<&str>, why: &str) {
        eprintln!("oryx: no file dialog ({why}); asking for the path in the window");
        // The same chord again keeps what was typed.
        if let Some(state) = self.path_ask.as_mut().filter(|state| state.ask == ask) {
            state.asked = true;
            self.wake_field_caret();
            return;
        }
        let folder = folder
            .or_else(config::home_dir)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        self.close_search();
        self.close_goto();
        self.path_ask = Some(PathState::new(ask, folder, name));
        self.wake_field_caret();
        self.request_redraw();
    }

    fn close_path_ask(&mut self) {
        if self.path_ask.take().is_some() {
            self.search_mouse = false;
            self.request_redraw();
        }
    }

    /// A press on the path field puts its caret under the pointer; the
    /// press is the field's, so the page under it stays as it was.
    fn path_bar_press(&mut self) -> bool {
        let Some(width) = self.logical_width() else {
            return false;
        };
        let (x, y) = self.ui_cursor();
        let Some(state) = self
            .path_ask
            .as_mut()
            .filter(|_| pathfield::bar_hit(width, x, y))
        else {
            return false;
        };
        let (left, offsets) = (state.view.left, state.view.offsets.clone());
        state.field.click(x - left, &offsets, Instant::now());
        self.search_mouse = true;
        self.request_redraw();
        true
    }

    /// Keys the open path field consumes: Enter answers, Escape closes,
    /// a character types, and the field's own editing keys act on it.
    /// Everything else falls through to the app-wide commands, never to
    /// the document.
    fn path_key(
        &mut self,
        key: &Key,
        ctrl: bool,
        shift: bool,
        alt: bool,
        repeat: bool,
        event_loop: &ActiveEventLoop,
    ) -> bool {
        if self.path_ask.is_none() || alt {
            return false;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                self.close_path_ask();
                true
            }
            // A held Enter is one Enter: its repeats must not pass for
            // the second Enter that replaces a file.
            Key::Named(NamedKey::Enter) => {
                if !repeat {
                    self.path_enter(event_loop);
                }
                true
            }
            Key::Named(NamedKey::Tab) => true,
            Key::Character(s) if ctrl && s.eq_ignore_ascii_case("v") => {
                if self.clipboard.is_none() {
                    self.clipboard = arboard::Clipboard::new()
                        .map_err(|err| eprintln!("oryx: no clipboard: {err}"))
                        .ok();
                }
                let text = self.clipboard.as_mut().and_then(|c| c.get_text().ok());
                let state = self.path_ask.as_mut().expect("path field open");
                if let Some(text) = text
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| pathfield::accepts(t))
                {
                    state.field.insert(text);
                    self.request_redraw();
                }
                true
            }
            Key::Character(s)
                if ctrl
                    && (s.eq_ignore_ascii_case("c") || s.eq_ignore_ascii_case("x"))
                    && !shift =>
            {
                let state = self.path_ask.as_mut().expect("path field open");
                let text = state.field.selected_text().to_string();
                if !text.is_empty() {
                    if s.eq_ignore_ascii_case("x") {
                        state.field.delete_selection();
                    }
                    self.set_clipboard(text);
                    self.request_redraw();
                }
                true
            }
            key => {
                let state = self.path_ask.as_mut().expect("path field open");
                match state.field.key(key, ctrl, shift) {
                    Edit::Ignored => false,
                    Edit::Handled | Edit::Changed => {
                        self.request_redraw();
                        true
                    }
                }
            }
        }
    }

    /// Enter on the path field: the flow that asked goes on with the
    /// path. An existing file is named once and replaced on the next
    /// Enter; a path that leads nowhere for an open, or a write that
    /// fails, gets the flow's notice and the field stays open.
    fn path_enter(&mut self, event_loop: &ActiveEventLoop) {
        let Some(state) = self.path_ask.as_mut() else {
            return;
        };
        let ask = state.ask;
        // A folder at the path is no file to replace: the write fails
        // with its own notice, and an open is refused below.
        let exists = state.path().is_some_and(|path| path.is_file());
        match state.enter(exists) {
            pathfield::Verdict::Nothing => {}
            pathfield::Verdict::Exists(path) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.show_notice(
                    Info,
                    &format!("{name} exists. Press Enter again to replace it"),
                );
            }
            pathfield::Verdict::Go(path) => match ask {
                Ask::Open => {
                    if path.is_dir() {
                        self.show_notice(Failed, "This path is a folder: add the file's name");
                        return;
                    }
                    if !path.exists() {
                        self.show_notice(Failed, "Nothing is at this path");
                        return;
                    }
                    if load::not_a_file(&path) {
                        self.show_notice(Failed, "This path is not a file");
                        return;
                    }
                    self.close_path_ask();
                    self.open_chosen(path);
                }
                Ask::SaveAs => {
                    // The step leaves the field before the save, which
                    // may close the field itself, and goes back to it
                    // when the write fails.
                    let then = self.path_ask.as_mut().and_then(|state| state.then.take());
                    if self.save_as_to(path) {
                        self.close_path_ask();
                        if let Some((pending, step)) = then {
                            self.pending_step = step;
                            self.run_pending(pending, event_loop);
                        }
                    } else if let Some(state) = self.path_ask.as_mut() {
                        state.then = then;
                    }
                }
                Ask::New => {
                    if self.create_new_file(path) {
                        self.close_path_ask();
                    }
                }
                Ask::Export => {
                    self.close_path_ask();
                    self.export_to(path);
                }
            },
        }
    }

    /// A press on the go to line field puts its caret under the
    /// pointer; the press is the field's, so the page under it stays
    /// as it was.
    fn goto_bar_press(&mut self) -> bool {
        let Some(width) = self.logical_width() else {
            return false;
        };
        let (x, y) = self.ui_cursor();
        let Some(state) = self.goto.as_mut().filter(|_| goto::bar_hit(width, x, y)) else {
            return false;
        };
        let (left, offsets) = (state.view.left, state.view.offsets.clone());
        state.field.click(x - left, &offsets, Instant::now());
        self.search_mouse = true;
        self.request_redraw();
        true
    }

    fn close_goto(&mut self) {
        if self.goto.take().is_some() {
            self.search_mouse = false;
            self.request_redraw();
        }
    }

    /// Keys the open go to line field consumes: Enter goes and closes,
    /// Escape closes, digits and the colon type, and the field's own
    /// editing keys act on it. Everything else falls through to the
    /// app-wide commands, never to the document.
    fn goto_key(&mut self, key: &Key, ctrl: bool, shift: bool, alt: bool) -> bool {
        if self.goto.is_none() || alt {
            return false;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                self.close_goto();
                true
            }
            Key::Named(NamedKey::Enter) => {
                let target = self.goto.as_ref().and_then(GotoState::target);
                self.close_goto();
                if let Some(target) = target {
                    self.reader_scrolls();
                    self.go_to(target);
                }
                true
            }
            Key::Named(NamedKey::Tab) => true,
            Key::Character(s) if ctrl && s.eq_ignore_ascii_case("v") => {
                if self.clipboard.is_none() {
                    self.clipboard = arboard::Clipboard::new()
                        .map_err(|err| eprintln!("oryx: no clipboard: {err}"))
                        .ok();
                }
                let text = self.clipboard.as_mut().and_then(|c| c.get_text().ok());
                let state = self.goto.as_mut().expect("goto open");
                if let Some(text) = text.as_deref().map(str::trim).filter(|t| goto::accepts(t)) {
                    state.field.insert(text);
                    self.request_redraw();
                }
                true
            }
            Key::Character(s)
                if ctrl
                    && (s.eq_ignore_ascii_case("c") || s.eq_ignore_ascii_case("x"))
                    && !shift =>
            {
                let state = self.goto.as_mut().expect("goto open");
                let text = state.field.selected_text().to_string();
                if !text.is_empty() {
                    if s.eq_ignore_ascii_case("x") {
                        state.field.delete_selection();
                    }
                    self.set_clipboard(text);
                    self.request_redraw();
                }
                true
            }
            // A typed character enters only when the field takes it;
            // a letter is swallowed, so nothing reaches the page.
            Key::Character(s) if !ctrl && !goto::accepts(s) => true,
            key => {
                let state = self.goto.as_mut().expect("goto open");
                match state.field.key(key, ctrl, shift) {
                    Edit::Ignored => false,
                    Edit::Handled | Edit::Changed => {
                        self.request_redraw();
                        true
                    }
                }
            }
        }
    }

    /// Goes to a line of the open file. In the editor the caret lands
    /// on the line, at the column when one was given, and the row comes
    /// to the middle of the view. While reading, the row of a code or
    /// text file comes to the middle, or the block of a rendered page
    /// that holds the line; the place left is kept for Back.
    fn go_to(&mut self, target: goto::Target) {
        if !self.has_lines() {
            return;
        }
        if self.parse_pending {
            self.pending_goto = Some(target);
            return;
        }
        let offset = goto::offset(&self.document.source, target);
        self.push_jump();
        self.view.drop_waits();
        if self.mode == edit::Mode::Edit {
            self.selection = None;
            self.sel_anchor = None;
            self.band = None;
            self.caret = Some(Caret::at(offset));
            self.focus_back();
            self.wake_caret();
        } else {
            // The editor opened after the jump puts its caret on the
            // line of the jump, while that line is still in view.
            if let Some(path) = self.path.clone() {
                self.edit_marks.insert(path, offset);
            }
            // A rendered page is indexed by blocks, and a line mostly
            // opens on markup no drawn row holds (`#`, `-`, `|`), so the
            // block's own top is the landing, through the outline's
            // pending path, a folded section opened first. A block's
            // range starts after that markup: the line's end is the
            // offset sure to lie inside the block the line belongs to.
            if !self.document.code_file && !self.document.plain_file {
                let source = &self.document.source;
                let line_end = source[offset..]
                    .find('\n')
                    .map_or(source.len(), |at| offset + at);
                let folded = self
                    .document
                    .block_at_offset(line_end)
                    .is_some_and(|block| self.document.reveal(block));
                if folded {
                    self.restart_layout();
                }
                let place = Place::centered(line_end, self.viewport_h(), self.row_h());
                self.view.land_at(place.by_line(true));
                self.request_redraw();
                return;
            }
        }
        let place = self.page().1.jump_place(offset);
        self.seat_editor_on(place);
        self.request_redraw();
    }

    /// Flips the search bar between plain and regex matching.
    fn toggle_search_regex(&mut self) {
        let Some(state) = self.search.as_mut() else {
            return;
        };
        state.regex = !state.regex;
        state.stale = true;
        state.asked = true;
        let regex = state.regex;
        self.last_regex = regex;
        self.band = None;
        self.request_redraw();
    }

    /// The source edits a replace acts on, in match order: the current
    /// match alone or every match, plain text literal, regex expanded
    /// with each match's own captures. `None` when replacing cannot
    /// proceed: not editing, no bar or row, an invalid or stale pattern,
    /// no matches, or a match list that no longer describes this text.
    fn replacement_edits(&mut self, all: bool) -> Option<Vec<(std::ops::Range<usize>, String)>> {
        if self.mode != edit::Mode::Edit {
            return None;
        }
        self.sync_search();
        let state = self.search.as_ref()?;
        if state.error || state.stale || state.matches.is_empty() {
            return None;
        }
        let template = state.replace.as_ref()?.field.text().to_string();
        let pairs: Vec<(Selection, String)> = if state.regex {
            let pairs = search::regex_replacements(&self.document, state.query.text(), &template)?;
            // The pairs mirror the match list; a length drift means the
            // matches no longer describe this text, so the replace waits.
            if pairs.len() != state.matches.len() {
                return None;
            }
            pairs
        } else {
            state
                .matches
                .iter()
                .map(|sel| (*sel, template.clone()))
                .collect()
        };
        let index = state.current.min(pairs.len() - 1);
        let picked = if all {
            pairs
        } else {
            vec![pairs.into_iter().nth(index).expect("index bounded")]
        };
        let edits: Vec<(std::ops::Range<usize>, String)> = picked
            .into_iter()
            .filter_map(|(sel, text)| {
                caret::selection_range(&self.document, &sel).map(|range| (range, text))
            })
            .collect();
        (!edits.is_empty()).then_some(edits)
    }

    /// Splices the edits as one structural undo unit and seats the
    /// search past them: the recompute honors the seek once the relayout
    /// lets it run, and the splice was a document act, so Ctrl+Z right
    /// after takes it back.
    fn apply_replacements(
        &mut self,
        edits: Vec<(std::ops::Range<usize>, String)>,
        next: bool,
    ) -> Option<usize> {
        let count = edits.len();
        let source = self.document.source.clone();
        let (range, text) = splice::combine(&source, &edits)?;
        self.selection = None;
        let after = range.start + text.len();
        let caret_before = self.caret.map_or(range.start, |c| c.offset);
        // Each match is an edit of its own for the ledger and the
        // history, so the lines between the matches keep their bytes.
        let step = Replay {
            range,
            text,
            pieces: edits,
        };
        if self.apply_edit(&step, after) {
            if let Some(hist) = self.undo.as_mut() {
                hist.record_each(&source, &step.pieces, (caret_before, after), Instant::now());
            }
            self.seat_caret_after_edit(after);
        }
        if let Some(state) = self.search.as_mut() {
            state.seek = Some(search::Seek {
                offset: after,
                next,
            });
            state.doc_intent = true;
        }
        self.request_redraw();
        Some(count)
    }

    /// Replaces the current match and advances to the first match at or
    /// after the splice.
    fn replace_current(&mut self) {
        if let Some(edits) = self.replacement_edits(false) {
            // The view goes on to the next match: the reader's act, as
            // a step of the search is.
            self.reader_scrolls();
            self.apply_replacements(edits, true);
        }
    }

    /// Replaces every match, each an edit of its own for the ledger, in
    /// one undo unit and one relayout, and reports the count in the
    /// corner notice.
    fn replace_all(&mut self) {
        if let Some(edits) = self.replacement_edits(true) {
            if let Some(count) = self.apply_replacements(edits, false) {
                self.show_notice(Done, &format!("{count} replaced"));
            }
        }
    }

    /// A left press anywhere on the search bar, consumed before the
    /// document sees the click: the toggle flips the mode, and a row
    /// click focuses that row's field, a bar act either way.
    fn search_bar_press(&mut self) -> bool {
        let Some(replace_row) = self.search.as_ref().map(|state| state.replace.is_some()) else {
            return false;
        };
        let Some(width) = self.logical_width() else {
            return false;
        };
        let (x, y) = self.ui_cursor();
        let Some(hit) = search::bar_hit(width, replace_row, x, y) else {
            return false;
        };
        self.search_mouse = true;
        match hit {
            BarHit::Toggle => self.toggle_search_regex(),
            BarHit::Query | BarHit::Replace => {
                let on_replace = matches!(hit, BarHit::Replace);
                let state = self.search.as_mut().expect("search open");
                if let Some(row) = state.replace.as_mut() {
                    row.focused = on_replace;
                }
                state.doc_intent = false;
                // The caret goes under the pointer, a second click
                // takes the word and a third the text; the press may
                // grow into a drag.
                let view = if on_replace {
                    &state.replace_view
                } else {
                    &state.query_view
                };
                let (left, offsets) = (view.left, view.offsets.clone());
                state
                    .focused_mut()
                    .click(x - left, &offsets, Instant::now());
                self.search_drag = true;
                self.request_redraw();
            }
        }
        true
    }

    /// The pointer moving with the button held after a press on a
    /// search field: that field's selection follows it.
    fn search_drag_to(&mut self) {
        let (x, _) = self.ui_cursor();
        let Some(state) = self.search.as_mut() else {
            return;
        };
        let view = if state.replace_focused() {
            &state.replace_view
        } else {
            &state.query_view
        };
        let (left, offsets) = (view.left, view.offsets.clone());
        state.focused_mut().drag_to(x - left, &offsets);
        self.request_redraw();
    }

    /// Window width in logical units, the space bar geometry lives in.
    fn logical_width(&self) -> Option<f32> {
        self.window_size()
            .map(|size| size.width as f32 / self.scale)
    }

    /// Moves to the neighboring match; with the bar closed, reopens it.
    fn step_search(&mut self, forward: bool) {
        let Some(state) = self.search.as_mut() else {
            self.open_search();
            return;
        };
        state.query.set_caret(usize::MAX);
        if state.matches.is_empty() {
            return;
        }
        state.current = search::step(state.current, state.matches.len(), forward);
        let found = state.matches[state.current];
        // The first hit taken leaves the place the search began at; the
        // hits after it are steps of the search, not places.
        if let Some(origin) = self.search_origin.take() {
            self.history.jump(origin);
        }
        self.band = None;
        if self.document.reveal(found.ordered().0.block) {
            // The match is inside a closed details group, which opens.
            // The view lands on it once the new pass places it, as a
            // link into a closed group does.
            self.reader_scrolls();
            if let Some(state) = self.search.as_mut() {
                state.settle = true;
            }
            let place = match_place(&self.document, &found, self.viewport_h(), self.row_h());
            self.restart_layout();
            self.view.land_at(place);
        } else {
            // A step of the search is the reader's movement, whether
            // or not the match is already in view. A match that the
            // bar finds again by itself, after an edit or a new
            // layout, moves the view and drops nothing.
            self.scroll_match_into_view(true);
        }
        self.request_redraw();
    }

    /// Keys the open search bar consumes: query edits, Enter stepping,
    /// Escape closing. Everything else falls through to the document, so
    /// scrolling and shortcuts stay live under the bar.
    fn search_key(&mut self, key: &Key, ctrl: bool, shift: bool, alt: bool) -> bool {
        if self.search.is_none() {
            return false;
        }
        // Alt chords belong to the desktop; the bar's own `Alt+R` is a
        // row of the keymap, run as a command.
        if alt {
            return false;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                self.close_search();
                true
            }
            // While the replace row is open, Enter replaces from either
            // field, since Ctrl+H announced the intent, and Ctrl+Enter
            // replaces every match; F3 and Shift+Enter still step
            // without replacing.
            Key::Named(NamedKey::Enter) => {
                let replacing = self
                    .search
                    .as_ref()
                    .is_some_and(|state| state.replace.is_some());
                if replacing && ctrl {
                    self.replace_all();
                } else if replacing && !shift {
                    self.replace_current();
                } else {
                    self.step_search(!shift);
                }
                true
            }
            // Tab moves between the two fields while the replace row is
            // shown; without it the key is the bar's to keep, since a
            // Tab must never indent the document under an open field.
            Key::Named(NamedKey::Tab) => {
                let state = self.search.as_mut().expect("search open");
                if let Some(row) = state.replace.as_mut() {
                    row.focused = !row.focused;
                    state.doc_intent = false;
                    self.request_redraw();
                }
                true
            }
            Key::Character(s) if ctrl && s.eq_ignore_ascii_case("v") => {
                if self.clipboard.is_none() {
                    self.clipboard = arboard::Clipboard::new()
                        .map_err(|err| eprintln!("oryx: no clipboard: {err}"))
                        .ok();
                }
                let text = self.clipboard.as_mut().and_then(|c| c.get_text().ok());
                if let Some(text) = text {
                    self.push_query(&text);
                }
                true
            }
            // Copy and cut act on the focused field's own selection;
            // without one they do nothing, as in any text box, and the
            // document's selection stays out of it.
            Key::Character(s) if ctrl && s.eq_ignore_ascii_case("c") && !shift => {
                if let Some(text) = self
                    .search
                    .as_ref()
                    .and_then(SearchState::focused_selection)
                {
                    self.set_clipboard(text);
                }
                true
            }
            Key::Character(s) if ctrl && s.eq_ignore_ascii_case("x") && !shift => {
                match self
                    .search
                    .as_ref()
                    .and_then(SearchState::focused_selection)
                {
                    Some(text) => {
                        self.set_clipboard(text);
                        let state = self.search.as_mut().expect("search open");
                        let on_query = !state.replace_focused();
                        state.focused_mut().delete_selection();
                        state.doc_intent = false;
                        if on_query {
                            state.stale = true;
                            state.asked = true;
                            self.band = None;
                        }
                        self.request_redraw();
                        true
                    }
                    None => true,
                }
            }
            key => {
                // With intent on the document, undo and redo go to it
                // and take the replacement back, by the bar's own hand:
                // the document's chords are otherwise quiet under it.
                let doc_intent = self.search.as_ref().is_some_and(|s| s.doc_intent);
                if doc_intent && ctrl {
                    if let Key::Character(s) = key {
                        if s.eq_ignore_ascii_case("z") {
                            if shift {
                                self.redo_edit();
                            } else {
                                self.undo_edit();
                            }
                            return true;
                        }
                        if s.eq_ignore_ascii_case("y") {
                            self.redo_edit();
                            return true;
                        }
                    }
                }
                let state = self.search.as_mut().expect("search open");
                let on_query = !state.replace_focused();
                match state.focused_mut().key(key, ctrl, shift) {
                    Edit::Ignored => false,
                    // A claimed key is a bar act either way, so the
                    // intent turns back to the field.
                    Edit::Handled => {
                        state.doc_intent = false;
                        self.request_redraw();
                        true
                    }
                    Edit::Changed => {
                        state.doc_intent = false;
                        if on_query {
                            state.stale = true;
                            state.asked = true;
                            self.band = None;
                        }
                        self.request_redraw();
                        true
                    }
                }
            }
        }
    }

    /// Inserts into the focused field at its caret, replacing the
    /// selection. The field drops control characters a paste may carry,
    /// since a tab or newline could otherwise cross line boundaries.
    fn push_query(&mut self, text: &str) {
        let Some(state) = self.search.as_mut() else {
            return;
        };
        let on_query = !state.replace_focused();
        if state.focused_mut().insert(text) != Edit::Changed {
            return;
        }
        state.doc_intent = false;
        if on_query {
            state.stale = true;
            state.asked = true;
            self.band = None;
        }
        self.request_redraw();
    }

    /// Recomputes stale matches against the current layout, then keeps
    /// the reading position: the current match becomes the first at or
    /// below the viewport top. Runs inside redraw once layout exists, so
    /// query edits and relayouts from zoom, resize, or reload all land
    /// here. True when the current match is the one after a replace of
    /// one match (`search::Seek::next`).
    fn sync_search(&mut self) -> bool {
        if !self.search.as_ref().is_some_and(|s| s.stale) {
            return false;
        }
        // The picture of the wait says where the last view starts
        // while the end of the text waits.
        let picture = self.preview.take();
        let waiting = {
            let (view, page) = self.page();
            view.waiting_offset(&page, picture.as_ref().map(|frame| &frame.preview))
        };
        self.preview = picture;
        let Some(lay) = self.layout.as_ref() else {
            return false;
        };
        let scroll = self.view.scroll_y;
        let state = self.search.as_mut().expect("search open");
        let prev = state.matches.get(state.current).copied();
        let found = if state.regex {
            search::regex_matches(&self.document, state.query.text())
        } else {
            Some(search::matches(&self.document, state.query.text()))
        };
        state.error = found.is_none();
        state.matches = found.unwrap_or_default();
        state.stale = false;
        let asked = std::mem::take(&mut state.asked);
        // A query the reader typed while a request waits for the layout
        // is looked for from the place that request names: the view has
        // not moved yet. The place of a replace comes first.
        let replaced = state.seek.take();
        let seek = replaced
            .map(|seek| seek.offset)
            .or(waiting.filter(|_| asked));
        // When the recompute yields the same match (a recolor or layout
        // growth went stale, not the text or the query), the current one
        // keeps its identity and the view stays put. Otherwise a replace
        // seek beats the viewport rule, so the current match moves past
        // the splice instead of re-seating at the top of the screen.
        let kept = match seek {
            Some(_) => None,
            None => prev.and_then(|p| state.matches.iter().position(|s| *s == p)),
        };
        if let Some(index) = kept {
            state.current = index;
        } else {
            let document = &self.document;
            state.current = match seek {
                Some(offset) => {
                    search::first_from_offset(lay, document, &state.matches, offset).unwrap_or(0)
                }
                None => search::first_from_view(lay, document, &state.matches, scroll).unwrap_or(0),
            };
            // A query the reader typed is a movement of theirs, as a
            // step of the search is (`View::show_match`).
            self.scroll_match_into_view(asked);
        }
        self.refresh_search_rects();
        replaced.is_some_and(|seek| seek.next)
    }

    /// Recomputes the highlight rects for the matches inside the band
    /// window around the current scroll. Bounding the geometry is what
    /// keeps a keystroke over thousands of matches cheap; scrolling past
    /// the window refreshes it.
    fn refresh_search_rects(&mut self) {
        let vh = self.viewport_h();
        let (lo, hi) = (
            self.view.scroll_y - 2.0 * DocY::from(vh),
            self.view.scroll_y + 3.0 * DocY::from(vh),
        );
        let scroll = self.view.scroll_y;
        let Some(lay) = self.layout.as_ref() else {
            return;
        };
        let Some(state) = self.search.as_mut() else {
            return;
        };
        if state.stale {
            return;
        }
        state.rects = window_rects(lay, &self.document, &mut self.fonts, &state.matches, lo, hi);
        state.rects_scroll = scroll;
    }

    /// Keeps the lit occurrences true to the frame about to paint. The
    /// set leaves with the selection it was found for, whatever ended
    /// it, and while the search bar is open, so two sets of matches
    /// never tint the same text. Its rectangles are rebuilt when the
    /// layout moved under them or the view scrolled past their window.
    fn sync_occurrences(&mut self, partial_window: bool) {
        let Some(found) = self.occurrences.as_ref() else {
            return;
        };
        if self.search.is_some() || self.selection != Some(found.word) {
            if !found.draws_nothing() {
                self.band = None;
            }
            self.occurrences = None;
            return;
        }
        let vh = self.viewport_h();
        let scroll = self.view.scroll_y;
        let (due, moved) = found.rects_due(scroll, vh, partial_window);
        if !due {
            return;
        }
        let (Some(lay), Some(found)) = (self.layout.as_ref(), self.occurrences.as_mut()) else {
            return;
        };
        let (lo, hi) = Occurrences::window(scroll, vh, lay.height);
        // A one-block document: the matches of the text the layout
        // holds now, the only ones a rectangle can be built for.
        let had_none = found.draws_nothing();
        let held = selection::held_parts(lay, &self.document);
        // A part that starts inside its line is scanned from there,
        // which the whole file's scan need not agree with for a text
        // that overlaps itself.
        #[cfg(debug_assertions)]
        let comparable =
            found.matched == occurrences::Match::Word || held.iter().all(|&(_, from, _)| from == 0);
        found.search_held(&self.document, held);
        found.rects = window_rects(lay, &self.document, &mut self.fonts, &found.matches, lo, hi)
            .into_iter()
            .map(|(_, rect)| rect)
            .collect();
        #[cfg(debug_assertions)]
        if comparable && self.document.source.len() < 1 << 20 {
            let all = found.all_matches(&self.document);
            let whole: Vec<_> = window_rects(lay, &self.document, &mut self.fonts, &all, lo, hi)
                .into_iter()
                .map(|(_, rect)| rect)
                .collect();
            debug_assert_eq!(
                found.rects, whole,
                "the held lines' matches draw the file's"
            );
        }
        // The matches in one diagram have the same box.
        found.rects.dedup();
        found.rects_scroll = scroll;
        found.rects_view = vh;
        found.stale = false;
        found.partial = partial_window;
        // A band painted before the layout moved holds the old places.
        // A scroll past a view needs no repaint of its own: the
        // rectangles covered the band painted meanwhile
        // (`Occurrences::window`). A set that drew nothing and draws
        // nothing left the band as it is.
        if moved && !(had_none && found.draws_nothing()) {
            self.band = None;
        }
    }

    /// The layout moved under the lit occurrences: a recolor, a new
    /// width, a finished pass. The matches anchor on the model and
    /// stand; the next frame rebuilds their rectangles.
    fn occurrences_moved(&mut self) {
        if let Some(found) = self.occurrences.as_mut() {
            found.stale = true;
        }
    }

    /// Puts the current match in the middle of the view when it is out
    /// of view (`View::show_match`). `asked` says the reader asked for
    /// it, by a query typed or a step of the search. A match whose rows
    /// the layout does not hold is placed by the block table, and
    /// `settle_search_anchor` centers it once its rows are drawn.
    fn scroll_match_into_view(&mut self, asked: bool) {
        if asked {
            self.reader_scrolls();
        }
        let Some((top, height, exact)) = self.match_top() else {
            return;
        };
        let (view, page) = self.page();
        if !view.show_match(&page, top, height, asked) {
            return;
        }
        if !exact {
            if let Some(state) = self.search.as_mut() {
                state.settle = true;
            }
        }
        self.after_scroll();
    }

    /// The top of the current match, its height, and whether the layout holds its rows: a cold match answers its recorded top
    /// from the block table. None when there is no match, or the layout
    /// has no place for it yet.
    fn match_top(&self) -> Option<(DocY, f32, bool)> {
        let (lay, state) = (self.layout.as_ref()?, self.search.as_ref()?);
        let m = state.matches.get(state.current)?;
        match selection::match_anchor(lay, &self.document, m) {
            Some((top, height)) => Some((top, height, true)),
            None => {
                let pos = m.ordered().0;
                let top = lay.approx_top_at(pos.block, pos.span, pos.byte)?;
                let size = self.cfg.body_size * self.cfg.zoom;
                Some((top, self.cfg.measures.row(size), false))
            }
        }
    }

    /// Finishes a cold match's landing: once the slide materializes the
    /// region, the exact anchor centers it and the settle flag clears.
    fn settle_search_anchor(&mut self) {
        if !self.search.as_ref().is_some_and(|s| s.settle && !s.stale) {
            return;
        }
        let Some(lay) = self.layout.as_ref() else {
            return;
        };
        let state = self.search.as_ref().expect("search open");
        let Some(m) = state.matches.get(state.current) else {
            self.search.as_mut().expect("search open").settle = false;
            return;
        };
        let Some((top, height)) = selection::match_anchor(lay, &self.document, m) else {
            // The rows of the match are drawn once the view is at it.
            // With nothing that waits and the view elsewhere, the reader
            // has moved on, and the match is not to pull the view back
            // when they come near it.
            let pos = m.ordered().0;
            let near = lay
                .approx_top_at(pos.block, pos.span, pos.byte)
                .is_some_and(|top| {
                    (top - self.view.scroll_y).abs() <= DocY::from(self.viewport_h())
                });
            if !near && !self.view.waits() {
                self.search.as_mut().expect("search open").settle = false;
            }
            return;
        };
        self.search.as_mut().expect("search open").settle = false;
        let vh = self.viewport_h();
        let line_h = height.min(vh);
        if top < self.view.scroll_y
            || top + DocY::from(line_h) > self.view.scroll_y + DocY::from(vh)
        {
            self.scroll_to(top - DocY::from((vh - line_h) / 2.0));
        }
    }

    /// The scrollbar's thumb. While a code or text file is measured its
    /// height is not known, and the thumb stands for a share of the
    /// file's bytes: the place a landing waits for, else the top of
    /// the view. Its height is the measured part's until the measure
    /// ends.
    fn thumb(&mut self) -> Option<(f32, f32)> {
        let vh = self.viewport_h();
        let limit = self.scroll_limit(vh);
        let (y, height) = scrollbar::thumb(limit, vh, self.view.scroll_y, vh, self.scale)?;
        match self.measured_share() {
            Some(share) => Some((share * (vh - height).max(0.0), height)),
            None => Some((y, height)),
        }
    }

    /// Whether the document is a code or text file of one block whose
    /// pass still measures it: the case the preview shows a place for
    /// (`View::wanted`).
    fn file_measured(&mut self) -> bool {
        self.page().1.measured()
    }

    /// The share of the file the thumb stands at while the file is
    /// measured. None once it is, and for any other document.
    fn measured_share(&mut self) -> Option<f32> {
        let (view, page) = self.page();
        if !page.measured() {
            return None;
        }
        let lay = page.lay?;
        // The place the frame shows: the preview's when a preview
        // stands, else the top of the page.
        let offset = match view.wanted(&page) {
            Some((.., anchor)) => anchor,
            None => scroll::top_offset(lay, page.doc, view.scroll_y),
        };
        Some(scroll::share_of_offset(page.doc, offset))
    }

    fn drag_to(&mut self, cursor_y: f32) {
        self.reader_scrolls();
        let (Some(Drag::Scrollbar(grab)), Some((_, thumb_h))) = (self.drag, self.thumb()) else {
            return;
        };
        let vh = self.viewport_h();
        if self.file_measured() {
            // The thumb names a place in the file, not in the part
            // measured so far: the view lands there when the measure
            // reaches it, and the preview shows it meanwhile. The page
            // goes to the end of the measured part, which the layout
            // does not hold, so that the preview stands on an empty
            // page.
            let share = ((cursor_y - grab) / (vh - thumb_h).max(1.0)).clamp(0.0, 1.0);
            let Some(lay) = self.layout.as_ref() else {
                return;
            };
            let offset = scroll::offset_at_share(lay, &self.document, share);
            self.view.thumb_names(offset);
            self.resolve_pending();
            let (view, page) = self.page();
            view.thumb_waits(&page);
            self.after_scroll();
            self.request_redraw();
            return;
        }
        let limit = self.scroll_limit(vh);
        let target = scrollbar::scroll_for_thumb(cursor_y - grab, thumb_h, vh, limit, vh);
        let (view, page) = self.page();
        view.jump_to(&page, target);
        self.after_scroll();
    }

    /// Advances the multi-click chain for a document-area press and
    /// answers the click count it reached.
    fn register_click(&mut self) -> u8 {
        // Logical coordinates keep the chain's slop radius the same
        // size on every display.
        let (x, y) = self.ui_cursor();
        let now = Instant::now();
        let prev = self.last_click.map(|(t, px, py, count)| {
            (
                now.duration_since(t) <= Duration::from_millis(400),
                px,
                py,
                count,
            )
        });
        let count = selection::click_chain(
            prev.map(|(_, px, py, count)| (count, px, py)),
            prev.is_some_and(|(within, ..)| within),
            x,
            y,
        );
        self.last_click = Some((now, x, y, count));
        count
    }

    /// Selects the word (double click) or the paragraph, code line, or
    /// table cell (triple click) under the cursor. No anchor is set, so
    /// a following cursor move does not re-extend character-wise.
    fn select_unit(&mut self, paragraph: bool) {
        let x = self.cursor.x as f32 - self.inset();
        let y = DocY::from(self.pointer_y()) + self.view.scroll_y;
        let Some(lay) = self.layout.as_ref() else {
            return;
        };
        let Some(pos) = selection::pos_at(lay, &self.document, &mut self.fonts, x, y) else {
            return;
        };
        self.sel_anchor = None;
        // A diagram has no word to take and no text to light elsewhere.
        if lay.draws(pos.block) {
            self.selection = selection::whole_block(&self.document, pos.block);
            self.occurrences = None;
            self.band = None;
            self.request_redraw();
            return;
        }
        let sel = if paragraph {
            selection::paragraph_at(&self.document, pos)
        } else {
            selection::word_at(&self.document, pos)
        };
        if let Some(sel) = sel {
            self.selection = Some(sel);
            // A double-clicked word lights its whole-word matches; a
            // triple-clicked paragraph, line of code or table cell lights
            // its text as a selection does, a line of code its identical
            // lines among them.
            let matched = if paragraph {
                occurrences::Match::Text
            } else {
                occurrences::Match::Word
            };
            self.occurrences = occurrences::find(&self.document, sel, matched);
            self.band = None;
            self.request_redraw();
        }
    }

    /// Whether a selection drag is live (`selection_drag`).
    fn selecting(&self) -> bool {
        selection_drag(self.left_held, self.sel_grabbed)
    }

    /// Grabs a selection anchor at the cursor and clears any previous
    /// selection.
    fn begin_selection(&mut self) {
        let x = self.cursor.x as f32 - self.inset();
        let y = DocY::from(self.pointer_y()) + self.view.scroll_y;
        let Some(lay) = self.layout.as_ref() else {
            return;
        };
        self.sel_anchor = selection::pos_at(lay, &self.document, &mut self.fonts, x, y);
        self.sel_grabbed = self.sel_anchor.is_some();
        self.page_press = true;
        if self.selection.take().is_some() {
            self.band = None;
            if let Some(gfx) = self.gfx.as_ref() {
                gfx.window.request_redraw();
            }
        }
    }

    /// Extends the selection from the anchor to the cursor during a
    /// drag. The end stays within the view: a pointer held past an edge
    /// places it on the edge row, where the edge scroll brings the text.
    fn extend_selection(&mut self) {
        let Some(start) = self.sel_anchor else {
            return;
        };
        let x = self.cursor.x as f32 - self.inset();
        let y = DocY::from(scroll::edge_clamp(
            self.cursor.y as f32 - self.page_top(),
            self.viewport_h(),
        )) + self.view.scroll_y;
        let Some(lay) = self.layout.as_ref() else {
            return;
        };
        let Some(end) = selection::pos_at(lay, &self.document, &mut self.fonts, x, y) else {
            return;
        };
        let sel = Selection { start, end };
        if self.selection != Some(sel) {
            self.selection = Some(sel);
            self.band = None;
            // A selection made with the mouse: focus mode shows the
            // page in full color while the hand looks for its end.
            if !sel.is_empty() {
                self.focus_lift();
            }
            if let Some(gfx) = self.gfx.as_ref() {
                gfx.window.request_redraw();
            }
        }
    }

    /// A press with Shift held: the selection keeps its start and its
    /// end moves to the cursor, from the editor's caret when nothing is
    /// selected. The anchor stays grabbed until the release, so a drag
    /// goes on extending, and in the editor the caret follows the end.
    /// The press joins no click chain: a fast second Shift+click must
    /// not select a word. False while reading with nothing selected,
    /// where the press is a plain click.
    fn shift_press(&mut self) -> bool {
        let caret = (self.mode == edit::Mode::Edit)
            .then(|| {
                self.caret
                    .and_then(|c| caret::model_pos(&self.document, c.offset))
            })
            .flatten();
        let Some(anchor) = selection::shift_anchor(self.selection, caret) else {
            return false;
        };
        self.last_click = None;
        self.sel_anchor = Some(anchor);
        self.sel_grabbed = true;
        self.extend_selection();
        if self.mode == edit::Mode::Edit {
            self.caret_to_selection_edge();
        }
        true
    }

    /// The other occurrences of a selection that settled: a drag's or a
    /// Shift+click's release, or a keyboard selection after its pause.
    /// A selection already looked up keeps its set, and the search bar's
    /// own matches rule while it is open.
    fn light_selection(&mut self) {
        let Some(sel) = self.selection.filter(|s| !s.is_empty()) else {
            return;
        };
        if self.search.is_some() || self.occurrences.as_ref().is_some_and(|f| f.word == sel) {
            return;
        }
        self.occurrences = occurrences::find(&self.document, sel, occurrences::Match::Text);
        if let Some(found) = self.occurrences.as_ref() {
            // A one-block document's set has no match yet: the frame
            // searches the held text, and drops the band if any is lit.
            if !found.draws_nothing() {
                self.band = None;
            }
            self.request_redraw();
        }
    }

    /// Ends a selection drag at the button's release (`release_act`): a
    /// drag that selected text settles, a release that selected nothing
    /// on the page is a click and follows the link under the cursor
    /// while reading, and the release of a press that grabbed nothing
    /// elsewhere, on a row of the sidebar or a button, changes nothing:
    /// a selection and the anchor an editing key left stand as they are.
    fn end_selection(&mut self) {
        // A double or a triple click dropped the anchor at its press and
        // found its own occurrences; a drag or a Shift+click kept it.
        let grabbed = std::mem::take(&mut self.sel_grabbed);
        let on_page = std::mem::take(&mut self.page_press);
        let selected = self.selection.is_some_and(|s| !s.is_empty());
        match release_act(grabbed, on_page, selected, self.mode == edit::Mode::Read) {
            Release::Nothing => return,
            Release::Settle => {
                self.sel_anchor = None;
                // The drag's release point is where editing continues.
                if self.mode == edit::Mode::Edit {
                    self.caret_to_selection_edge();
                }
                self.light_selection();
                if let Some(gfx) = self.gfx.as_ref() {
                    gfx.window.request_redraw();
                }
            }
            Release::Click => {
                self.sel_anchor = None;
                self.selection = None;
                // Focus mode: a drag that came back to its press and
                // selected nothing is a click, which lights the line of
                // the caret it placed.
                if self.mode == edit::Mode::Edit {
                    self.focus_back();
                }
                // While editing, a click already placed the caret; a link
                // never follows. Nor does it under the picture of a
                // place, for a press made before the picture showed.
                if self.mode == edit::Mode::Read && !self.page_pictured() {
                    self.link_press();
                }
            }
        }
        self.fold_highlights();
    }

    /// The press that is held ends elsewhere than in a release on the
    /// page: its grab and its mark go, so that a later release does not
    /// end a drag that never was.
    fn drop_grab(&mut self) {
        self.sel_grabbed = false;
        self.page_press = false;
    }

    /// A left button press at the current cursor, from the mouse or a
    /// synthesized tap.
    fn left_press(&mut self) {
        // A stale latch from a lost release must not eat this press's
        // own release.
        self.search_mouse = false;
        self.search_drag = false;
        // The pause of a keyboard selection ends with the press: a drag
        // looks its selection up at its own release.
        self.occurrences_at = None;
        if let Some(overlay) = self.overlay.as_mut() {
            self.overlay_mouse = true;
            let (x, y) = (
                self.cursor.x as f32 / self.scale,
                self.cursor.y as f32 / self.scale,
            );
            let result = overlay.click(x, y);
            self.overlay_result(result);
        } else if self.search_bar_press() || self.goto_bar_press() || self.path_bar_press() {
        } else {
            // A click anywhere off the bar closes it, the panels' own
            // outside-click manner; the click still acts on what it hit,
            // and the document owns every key again.
            self.close_search();
            self.close_goto();
            self.close_path_ask();
            if self.over_status_bar() {
                // The status bar takes no click, and a press on it
                // reaches nothing of the sidebar or of the page under
                // it.
            } else if self.sidebar_edge_press() {
            } else if (self.cursor.x as f32) < self.inset() && self.sidebar.is_some() {
                let (x, y) = self.ui_cursor();
                self.sidebar_click(x, y);
                self.move_ownership(PaneAct::ClickSidebar);
            } else {
                self.move_ownership(PaneAct::ClickDocument);
                self.scrollbar_press();
                // While the view asks for the picture of the wait, a
                // press is read on what the frame shows, before any
                // reading of the layout.
                let on_picture = self.drag.is_none()
                    && match self.mode {
                        edit::Mode::Edit => self.press_on_picture(),
                        edit::Mode::Read => self.press_on_page_picture(),
                    };
                let taken = on_picture
                    || (self.drag.is_none() && self.modifiers.shift_key() && self.shift_press());
                if taken {
                } else if self.drag.is_none() {
                    if self.mode == edit::Mode::Edit {
                        match self.register_click() {
                            2 => {
                                self.select_unit(false);
                                self.caret_to_selection_edge();
                            }
                            3 => {
                                self.select_unit(true);
                                self.caret_to_selection_edge();
                            }
                            _ => {
                                self.place_caret();
                                self.begin_selection();
                            }
                        }
                    } else {
                        match self.register_click() {
                            2 => self.select_unit(false),
                            3 => self.select_unit(true),
                            _ => self.begin_selection(),
                        }
                    }
                }
            }
        }
        self.wake_field_caret();
    }

    /// The matching release.
    fn left_release(&mut self) {
        self.overlay_mouse = false;
        self.search_drag = false;
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.release();
            // An overlay opened while the button was held on the page
            // takes the release: the press's grab ends here.
            self.drop_grab();
        } else if self.search_mouse {
            self.search_mouse = false;
        } else if let Some(drag) = self.drag.take() {
            if drag_is_edge(drag) {
                self.save_sidebar_state();
            }
            if let Some(side) = self.sidebar.as_mut() {
                side.release();
            }
            if let Some(gfx) = self.gfx.as_ref() {
                gfx.window.request_redraw();
            }
        } else {
            self.end_selection();
        }
        // The gesture held the pass off, and possibly a parked parse
        // delivery. A release that changed nothing else still has to
        // hand the loop back to them.
        self.fold_parse();
        if self.layout_pending() {
            self.request_redraw();
        }
    }

    /// Emulated mouse events shadowing an active or just-finished touch
    /// pan are dropped; a tap's emulated click passes through.
    fn mouse_muted(&self) -> bool {
        self.touch.panning()
            || self
                .mute_mouse_until
                .is_some_and(|until| Instant::now() < until)
    }

    /// Routes a raw touch event: a swipe scrolls the pane under the
    /// gesture's origin, a pinch drives the reader zoom, and a tap
    /// clicks where the platform does not emulate one.
    fn on_touch(&mut self, event: winit::event::Touch) {
        let phase = match event.phase {
            TouchPhase::Started => touch::Phase::Started,
            TouchPhase::Moved => touch::Phase::Moved,
            TouchPhase::Ended => touch::Phase::Ended,
            TouchPhase::Cancelled => touch::Phase::Cancelled,
        };
        if matches!(phase, touch::Phase::Started) {
            // A landing finger catches a flinging page.
            self.fling = None;
        }
        let (x, y) = (event.location.x as f32, event.location.y as f32);
        let act = self.touch.on(event.id, phase, x, y, Instant::now());
        match act {
            touch::Act::None => {}
            touch::Act::PanStart => {
                let (start_x, start_y) = self.touch.start().unwrap_or((x, y));
                self.pan_target = pan_target(
                    self.overlay.is_some(),
                    self.on_status_bar(f64::from(start_y)),
                    self.sidebar.is_some() && start_x < self.inset(),
                );
                // The pre-slop tail of the gesture may have pressed the
                // emulated mouse button; a swipe selects nothing, and the
                // button counts as up, its release being muted.
                self.sel_anchor = None;
                self.drop_grab();
                self.left_held = false;
                self.drag = None;
                match self.pan_target {
                    PanTarget::Sidebar => self.move_ownership(PaneAct::WheelSidebar),
                    PanTarget::Document => self.move_ownership(PaneAct::WheelDocument),
                    PanTarget::Overlay | PanTarget::Nothing => {}
                }
            }
            touch::Act::Pan { dy } => match self.pan_target {
                PanTarget::Document => self.scroll_by(dy),
                PanTarget::Sidebar => {
                    let lines = dy / (sidebar::ROW_H * self.scale);
                    if let Some(side) = self.sidebar.as_mut() {
                        side.wheel(lines, &mut self.outline);
                        self.request_redraw();
                    }
                }
                PanTarget::Overlay => {
                    let lines = dy / self.line_step();
                    if let Some(overlay) = self.overlay.as_mut() {
                        let result = overlay.scroll(lines);
                        self.overlay_result(result);
                    }
                }
                PanTarget::Nothing => {}
            },
            touch::Act::Tap { x, y } => {
                // Windows emulates a mouse click for every tap;
                // synthesizing another would double it. Linux delivers
                // only the touch, so the tap clicks here.
                #[cfg(windows)]
                let _ = (x, y);
                #[cfg(not(windows))]
                {
                    self.cursor = PhysicalPosition::new(x as f64, y as f64);
                    self.left_press();
                    self.left_release();
                }
            }
            touch::Act::Fling { velocity } => {
                if self.pan_target == PanTarget::Document {
                    self.fling = Some((velocity, Instant::now()));
                }
                self.mute_mouse_until = Some(Instant::now() + MOUSE_MUTE);
            }
            touch::Act::PinchStart => {
                self.pinch_base = self.user_zoom;
                // As at a pan's start: the pre-slop tail of the gesture
                // may have pressed the emulated mouse button, and a pinch
                // selects nothing, so the button counts as up, or the
                // layout would wait until the fingers lift.
                self.sel_anchor = None;
                self.drop_grab();
                self.left_held = false;
                self.drag = None;
            }
            touch::Act::Pinch { factor } => {
                if self.overlay.is_none() {
                    self.user_zoom =
                        (self.pinch_base * factor).clamp(settings::ZOOM_MIN, settings::ZOOM_MAX);
                    self.apply_zoom();
                }
            }
            touch::Act::End => {
                self.mute_mouse_until = Some(Instant::now() + MOUSE_MUTE);
            }
        }
    }

    /// Advances a running fling and keeps the loop ticking while it
    /// lasts. Friction or the document's edge retires it.
    fn step_fling(&mut self, wake: &mut Wake) {
        let Some((velocity, at)) = self.fling else {
            return;
        };
        let now = Instant::now();
        let dt = now.duration_since(at).as_secs_f32();
        if dt > 0.0 {
            let (delta, next) = touch::fling_step(velocity, dt);
            let before = self.view.scroll_y;
            self.scroll_by(delta);
            let walled = delta.abs() >= 0.5 && self.view.scroll_y == before;
            if touch::fling_done(next, self.scale) || walled {
                self.fling = None;
                return;
            }
            self.fling = Some((next, now));
        }
        wake.by(now + FLING_TICK);
    }

    /// Advances the edge scroll of a selection drag held at or past the
    /// view's edge, and keeps the loop waking while it runs: at each tick
    /// the view steps toward the edge and the selection's end follows
    /// onto the edge row. A pass between two ticks, the frame's own,
    /// arms the wake and steps nothing. The drag's end stops it.
    fn step_edge_scroll(&mut self, wake: &mut Wake) {
        if !self.selecting() {
            self.edge_scroll.stop();
            return;
        }
        let now = Instant::now();
        if let Some(step) = self.edge_scroll.tick(now, self.row_h(), self.viewport_h()) {
            self.scroll_by(step);
            self.extend_selection();
        }
        if let Some(due) = self.edge_scroll.due() {
            wake.by(due);
        }
    }

    /// Hands pending highlight work to the worker. An empty list still
    /// bumps the generation, so arrivals from the previous document are
    /// dropped at the next drain. Every start here sweeps blocks from
    /// their first line, so the seam table rebuilds from its arrivals.
    fn start_highlight(&mut self, pending: Vec<PendingBlock>) {
        self.seams.clear();
        self.key_lines = 0..0;
        self.caret_seam_for = None;
        self.spec_band = None;
        self.guessed.clear();
        let waker = self.waker.clone();
        self.highlighter.start(pending, move || waker());
    }

    /// Cancels in-flight highlight work without touching the seam
    /// table: a keystroke kills the worker between chunks, and the
    /// rest timer's resumed sweep still needs the seams the old
    /// generation recorded. Stale arrivals drop at the drain, so the
    /// table only ever learns from the live generation.
    fn cancel_highlight(&mut self) {
        self.spec_band = None;
        self.caret_seam_for = None;
        self.guessed.clear();
        let waker = self.waker.clone();
        self.highlighter.start(Vec::new(), move || waker());
    }

    /// Asks the worker for the state before the caret's line when no
    /// trusted seam stands within the walk's reach above it, so that
    /// the first key on a line far from a seam is colored in its frame
    /// as any other (Task 327, rule 6). One ask is in flight; the next
    /// is made when it lands, for the caret's line of that moment, so a
    /// held arrow key starts one walk at a time and not one per line.
    /// The job carries the window of lines it reads, not the block's
    /// whole table. On the one block of a code file or of the source
    /// view, in the editor.
    fn ask_caret_seam(&mut self) {
        if self.mode != edit::Mode::Edit || self.caret_seam_for.is_some() {
            return;
        }
        let Some(caret) = self.caret else {
            return;
        };
        let [block] = &self.document.blocks[..] else {
            return;
        };
        let BlockKind::CodeBlock {
            language,
            lines,
            exact,
            ..
        } = &block.kind
        else {
            return;
        };
        let Some(line) = lines.line_at(caret.offset) else {
            return;
        };
        if language.is_none() {
            return;
        }
        let empty = Table::default();
        let table = self.seams.get(&0).unwrap_or(&empty);
        let Some((start_line, seam)) = table.caret_ask(*exact, line, CARET_SEAM_REACH) else {
            return;
        };
        self.caret_seam_for = Some(line);
        let job = highlight::SeamJob {
            block: 0,
            language: language.clone(),
            source: Arc::clone(&self.document.source),
            lines: lines.window(start_line..line),
            start_line,
            seam,
            line,
        };
        let waker = self.waker.clone();
        self.highlighter.seam_at(job, move || waker());
    }

    /// Colors the visible band ahead of the exact sweep when the view
    /// rests on lines the sweep has not reached, so a jump into a huge
    /// file does not sit on plain text for the length of the wash. The
    /// band is padded a screen each way; one guess is in flight at a
    /// time, and a band a landed guess covers asks for nothing
    /// (`speculation_target`).
    fn maybe_speculate(&mut self) {
        if self.document.plain_file || self.drag.is_some() || self.selecting() {
            return;
        }
        let Some(lay) = self.layout.as_ref() else {
            return;
        };
        let view_h = self.viewport_h();
        let visible = layout::code_lines_in(
            lay,
            &self.document,
            self.view.scroll_y - DocY::from(view_h)..self.view.scroll_y + 2.0 * DocY::from(view_h),
        );
        let Some((block, band)) = speculation_target(
            &self.document,
            &visible,
            self.spec_band.is_some(),
            &self.guessed,
            self.rehighlight_at.is_some(),
            &self.seams,
        ) else {
            return;
        };
        let Some(BlockKind::CodeBlock {
            language,
            lines: body,
            ..
        }) = self.document.blocks.get(block).map(|b| &b.kind)
        else {
            return;
        };
        let job = highlight::SpecJob {
            block,
            language: language.clone(),
            source: Arc::clone(&self.document.source),
            lines: body.clone(),
            range: band.clone(),
        };
        self.spec_band = Some((block, band));
        let waker = self.waker.clone();
        self.highlighter.speculate(job, move || waker());
    }

    /// Hands the full source to the parse worker; the prefix on screen
    /// grows into its delivery when it lands.
    fn start_parse(&mut self) {
        self.parse_pending = true;
        let waker = self.waker.clone();
        self.parser
            .start(self.document.source.clone(), move || waker());
    }

    /// Continues a book past its prefix on the parse worker. The
    /// prefix's image sources adopt here, before the first layout, so
    /// every prefix size is known from the first frame; pixels decode
    /// on demand as paint reaches them.
    fn start_book(&mut self, mut job: load::BookJob) {
        self.media.adopt(job.take_sources());
        if job.has_chapters() {
            let sources = self.media.source_sink();
            self.parse_pending = true;
            let waker = self.waker.clone();
            self.parser
                .start_with(move |bail| job.run(bail, sources), move || waker());
        }
    }

    /// Lands a parked parse delivery. Deferred while any drag is live: a
    /// replace would pull the layout out from under it.
    fn fold_parse(&mut self) {
        if self.selecting() || self.drag.is_some() {
            return;
        }
        if let Some(delivered) = self.parser.drain() {
            self.land_parse(delivered);
        }
    }

    /// Joins the parse worker and lands its document now, for the
    /// completions that need the whole model.
    fn finish_parse(&mut self) {
        if let Some(delivered) = self.parser.finish() {
            self.land_parse(delivered);
        }
    }

    /// Lands the worker's blocks. A splice appends behind the kept prefix
    /// and the pass resumes over the tail, moving nothing on screen; a
    /// replace swaps the model and relayouts from scratch with the scroll
    /// held. Either way the highlight worker restarts over the whole
    /// document.
    fn land_parse(&mut self, delivered: stream::Delivered) {
        // Owed recolors index the pre-swap model; they apply while every
        // index is still valid.
        self.flush_recolor();
        self.parse_pending = false;
        let stream::Delivered {
            blocks,
            details,
            source,
            anchors,
            abbreviations,
        } = delivered;
        // The full table serves the kept prefix too: the scan keeps
        // source order, so the prefix's indices point at the same rows.
        self.document.abbreviations = abbreviations;
        // A book's delivery grows the source; the prefix is its head bit
        // for bit, so every kept range stays valid on the longer text.
        if let Some(source) = source {
            self.document.source = source;
            self.document.anchors = anchors.into_iter().collect();
        }
        let spliced = match stream::swap(&self.document.blocks, blocks) {
            stream::Swap::Splice(tail) => {
                self.document.blocks.extend(tail);
                // The tail's group ids index the full parse's vector;
                // toggles already made on prefix groups carry over.
                self.document.details = stream::adopt_details(&self.document.details, details);
                if self.book_toc.is_empty() {
                    self.outline.extend(&self.document);
                } else {
                    self.outline.re_resolve(&self.document);
                }
                self.pass
                    .as_mut()
                    .is_some_and(|pass| layout_extend(&self.document, pass))
            }
            stream::Swap::Replace(blocks) => {
                self.document.blocks = blocks;
                self.document.details = details;
                self.outline = OutlineTree::build(&self.document);
                false
            }
        };
        if spliced {
            // Append-only growth: placed positions and the painted band
            // stay valid and the selection keeps its runs. Search grows
            // stale to pick up the tail, and a lit word is looked for
            // again in the longer text.
            if let Some(state) = self.search.as_mut() {
                state.stale = true;
            }
            if let Some(found) = self.occurrences.take() {
                self.occurrences = occurrences::find(&self.document, found.word, found.matched);
            }
        } else {
            self.layout = None;
            self.pass = None;
            self.band = None;
            self.pending_band_for = None;
            self.selection = None;
            self.sel_anchor = None;
        }
        self.start_highlight(load::pending(&self.document));
        if let Some(pass) = self.pass.as_mut() {
            pass.invalidate_pool();
        }
        self.request_redraw();
    }

    /// Folds queued highlight chunks into the document and recolors the
    /// affected laid-out lines in one batch: a backlog costs one pass
    /// over the run vector however many arrivals it holds. A standing
    /// selection rides the fold as source offsets, since the fold
    /// re-cuts the spans its positions name; a selection that has no
    /// source offsets (rendered prose) defers the fold until it clears.
    fn fold_highlights(&mut self) {
        let carried = match self.sel_anchor {
            None => None,
            Some(anchor) => {
                let anchor = caret::model_offset(&self.document, &anchor);
                let ends = self.selection.map(|s| {
                    (
                        caret::model_offset(&self.document, &s.start),
                        caret::model_offset(&self.document, &s.end),
                    )
                });
                match (anchor, ends) {
                    (Some(a), None) => Some((a, None)),
                    (Some(a), Some((Some(x), Some(y)))) => Some((a, Some((x, y)))),
                    _ => return,
                }
            }
        };
        let arrivals = self.highlighter.drain();
        if arrivals.is_empty() {
            // The worker's last chunk can land between wakes; the wave
            // timer in about_to_wait picks the leftovers up.
            if !self.pending_recolor.is_empty() && !self.highlighter.is_running() {
                self.flush_recolor();
            }
            return;
        }
        // The picture of a place holds copies of its blocks: a color
        // for one of them makes it stale, and the next frame builds it
        // again.
        let pictured = self.page_picture.as_ref().is_some_and(|kept| {
            arrivals
                .iter()
                .any(|arrival| kept.blocks.binary_search(&arrival.block).is_ok())
        });
        if pictured {
            self.page_picture = None;
            self.request_redraw();
        }
        // The lines each arrival draws otherwise, read before its fold:
        // only those are shaped again.
        let mut changed: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
        for arrival in &arrivals {
            changed.extend(
                arrival
                    .changed_lines(&self.document)
                    .into_iter()
                    .map(|lines| (arrival.block, lines)),
            );
            // The table folds the arrival: a chunk's rows and seams, a
            // caret seam (a state and no spans), or a guess's rows. The
            // caret ask that landed is done, whatever the table made of
            // it, and the next may be made.
            if arrival.spans.is_empty()
                && !arrival.speculative
                && self.caret_seam_for == Some(arrival.start_line)
            {
                self.caret_seam_for = None;
            }
            self.seams
                .entry(arrival.block)
                .or_default()
                .fold(&mut self.document, arrival);
            if arrival.speculative {
                // The guess in flight landed: the next cold block may be
                // asked, and this band is not asked again.
                self.spec_band = None;
                note_guess(
                    self.guessed.entry(arrival.block).or_default(),
                    arrival.start_line..arrival.start_line + arrival.spans.len(),
                );
            }
        }
        if let Some((anchor, ends)) = carried {
            self.sel_anchor = caret::model_pos(&self.document, anchor);
            if let Some((x, y)) = ends {
                self.selection = caret::span_selection(&self.document, x, y);
            }
        }
        self.pending_recolor.extend(changed);
        // Recolors land in waves: the model folds immediately, but the
        // run vector rebuilds at most once per wave, so a trickling
        // wash-in pays a handful of ranged rebuilds, not hundreds. The
        // first chunk of a resumed sweep lands at once, when it reaches
        // the end of the key's lines: the lines below a key wait one
        // chunk, not a wave, and a caret seam landing first does not
        // spend the flush.
        let due = self.flush_first && first_flush_due(&arrivals, &self.key_lines);
        let running = self.highlighter.is_running();
        if due || !running || self.last_recolor.elapsed() >= RECOLOR_WAVE {
            if due || !running {
                self.flush_first = false;
            }
            self.flush_recolor();
        }
    }

    /// Applies the owed recolors in one ranged rebuild and resets the
    /// relayout contract state.
    fn flush_recolor(&mut self) {
        self.last_recolor = Instant::now();
        if self.pending_recolor.is_empty() {
            return;
        }
        let patches = std::mem::take(&mut self.pending_recolor);
        if let Some(lay) = self.layout.as_mut() {
            let spliced = recolor_batch(
                lay,
                &self.document,
                &self.theme,
                &mut self.fonts,
                &self.cfg,
                &patches,
                self.pass.as_mut(),
            );
            if spliced.is_some() {
                // Selection and matches anchor on the model, which the
                // recolor does not touch; only geometry refreshes.
                if let Some(state) = self.search.as_mut() {
                    state.stale = true;
                }
                self.occurrences_moved();
                self.recolor_band(&patches);
            }
        }
        // Seeded jobs cloned the model before the fold; the reseed reads
        // it fresh.
        if let Some(pass) = self.pass.as_mut() {
            pass.invalidate_pool();
        }
        self.request_redraw();
    }

    /// After a recolor, which moves no row: the band keeps its place,
    /// and the rows of the recolored lines are painted into it at the
    /// next frame. The band is dropped when a line has no rows to name,
    /// and when the rows are taller than the view, where a whole paint
    /// costs no more.
    fn recolor_band(&mut self, patches: &[(usize, std::ops::Range<usize>)]) {
        let lines_of = |block: usize| match self.document.blocks.get(block).map(|b| &b.kind) {
            Some(BlockKind::CodeBlock { lines, .. }) => lines.len(),
            _ => 0,
        };
        let rows: Option<Vec<std::ops::Range<DocY>>> = match (&self.band, &self.layout) {
            (Some(_), Some(lay)) => patches
                .iter()
                .map(|(block, lines)| lay.code_rows(*block, lines.clone(), lines_of(*block)))
                .collect(),
            _ => None,
        };
        let limit = DocY::from(self.viewport_h());
        match rows {
            Some(rows) if rows.iter().map(|r| r.end - r.start).sum::<DocY>() <= limit => {
                self.band_rows.extend(rows);
            }
            _ => {
                self.band = None;
                self.band_rows.clear();
                self.pending_band_for = None;
            }
        }
    }

    fn request_redraw(&self) {
        if let Some(gfx) = self.gfx.as_ref() {
            gfx.window.request_redraw();
        }
    }

    /// Opens the theme browser, or closes the active overlay. Nothing
    /// while a PDF is written (`export_runs`).
    fn toggle_theme_browser(&mut self) {
        if self.export_runs() {
            return;
        }
        if self.overlay.is_some() {
            self.overlay_result(OverlayResult::Close);
        } else {
            self.pre_browse = Some(self.theme.clone());
            self.overlay = Some(Box::new(ThemeBrowser::new(
                theme_dirs(),
                theme::user_dir(),
                &self.config.theme,
            )));
            self.request_redraw();
        }
    }

    /// Whether a PDF is being written. The overlay is then the
    /// export's progress, and closing it cancels the export: Escape
    /// does, as the progress says. The chord of another dialog would
    /// cancel it with no word, minutes into a long file.
    fn export_runs(&self) -> bool {
        self.export.is_some()
    }

    /// Opens the settings dialog, or closes the active overlay. Nothing
    /// while a PDF is written (`export_runs`).
    fn toggle_settings(&mut self) {
        if self.export_runs() {
            return;
        }
        if self.overlay.is_some() {
            self.overlay_result(OverlayResult::Close);
        } else {
            // A window with no size offers `max` alone.
            let fits = self
                .page_width()
                .map_or(0.0, |avail| self.column_fits(avail));
            self.overlay = Some(Box::new(Settings::new(
                self.fonts.families(),
                settings::Values {
                    body_family: self.cfg.body_family.clone(),
                    code_family: self.cfg.code_family.clone(),
                    body_size: self.cfg.body_size,
                    code_size: self.cfg.code_size,
                    ui_scale: self.config.ui_scale,
                    line_numbers: self.config.line_numbers,
                    status_bar: self.config.status_bar,
                    input_method: self.config.input_method,
                    copy_on_right_click: self.config.copy_on_right_click,
                    typewriter_mode: self.config.typewriter_mode,
                    focus_mode: self.config.focus_mode,
                    focus_lines: self.config.focus_lines,
                    save_on_focus_loss: self.config.save_on_focus_loss,
                    save_after_pause: self.config.save_after_pause,
                    markdown_spacing: self.config.markdown_spacing,
                    code_text_spacing: self.config.code_text_spacing,
                    text_width: self.config.text_width,
                    front_matter: self.config.front_matter,
                    theme: self.config.theme.clone(),
                    pdf: self.config.export.clone(),
                    theme_dirs: theme_dirs(),
                    fits,
                },
            )));
            self.request_redraw();
        }
    }

    /// Grabs the sidebar's right edge when the cursor is on it, and
    /// restores the default width on a double click. Reports whether the
    /// press belonged to the edge.
    fn sidebar_edge_press(&mut self) -> bool {
        let (Some(side), x) = (self.sidebar.as_ref(), self.cursor.x as f32 / self.scale) else {
            return false;
        };
        if !sidebar::on_edge(side.width(), x) {
            return false;
        }
        let now = Instant::now();
        let again = self
            .last_edge_click
            .is_some_and(|at| now.duration_since(at) < input::DOUBLE_CLICK);
        if again {
            self.last_edge_click = None;
            self.resize_sidebar(sidebar::DEFAULT_WIDTH);
            // No drag release follows a double click, so the reset
            // persists here or not at all.
            self.save_sidebar_state();
        } else {
            self.last_edge_click = Some(now);
            self.drag = Some(Drag::SidebarEdge(x - side.width()));
        }
        true
    }

    /// Applies a dragged width, in logical units, and relays out the
    /// document under it.
    fn resize_sidebar(&mut self, want: f32) {
        let window_w = self
            .window_size()
            .map(|size| size.width as f32 / self.scale)
            .unwrap_or(want + sidebar::MIN_WIDTH);
        let before = self.inset();
        if let Some(side) = self.sidebar.as_mut() {
            side.set_width(want, window_w);
        }
        if self.inset() != before {
            self.band = None;
            self.sidebar_canvas = None;
            // The same deferral a window resize gets: restarting a
            // slow pass on every dragged frame would strand the reader
            // at the top for the whole drag.
            if self.layout.is_some() && scroll::defer_relayout(self.last_pass, SLICE) {
                self.settle_at = Some(Instant::now() + scroll::SETTLE);
            }
        }
        self.request_redraw();
    }

    /// Folder of the open document, if it has one.
    fn document_dir(&self) -> Option<PathBuf> {
        // The note and piped text lie in a folder of Oryx's own, nothing
        // to browse: their folder is the one they came from, the file
        // open before the note, or where the pipe's command was typed.
        if self.unnamed() {
            return self.note_from.clone();
        }
        self.path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .filter(|d| !d.as_os_str().is_empty())
    }

    /// Folder the last run was left browsing, if one was recorded.
    fn remembered_dir(&self) -> Option<PathBuf> {
        (!self.config.last_dir.is_empty()).then(|| PathBuf::from(&self.config.last_dir))
    }

    /// Records a folder as where the reader was last looking. Called when a
    /// file opens and when the sidebar re-roots, so browsing away without
    /// opening anything is still remembered.
    fn remember_dir(&mut self, dir: &Path) {
        let text = dir.display().to_string();
        if text.is_empty() || self.config.last_dir == text {
            return;
        }
        self.config.last_dir = text;
        config::save(&self.config);
    }

    /// Routes a click inside the panel: a tab switch persists, a file
    /// open runs the browse bookkeeping, an outline jump rides the
    /// anchor path.
    fn sidebar_click(&mut self, x: f32, y: f32) {
        let Some(side) = self.sidebar.as_mut() else {
            return;
        };
        let before = side.root().to_path_buf();
        let click = side.click(x, y, &mut self.outline);
        let after = side.root().to_path_buf();
        let tab = side.tab();
        if after != before {
            self.remember_dir(&after);
        }
        match click {
            sidebar::SideClick::Open(path) => {
                if self.guard_unsaved(confirm::Pending::Open(path.clone(), false)) {
                    self.open_file(&path, false);
                }
            }
            sidebar::SideClick::Jump(block) => self.jump_to_heading(block),
            sidebar::SideClick::Tab => {
                self.config.sidebar_tab = tab;
                config::save(&self.config);
            }
            sidebar::SideClick::Thumb => self.drag = Some(Drag::SidebarThumb),
            sidebar::SideClick::Show(place) => {
                let dir = match place {
                    sidebar::Place::Here => self.document_dir(),
                    sidebar::Place::Home => config::home_dir(),
                };
                if let Some(dir) = dir {
                    self.show_folder(&dir);
                }
            }
            sidebar::SideClick::None => {}
        }
        self.request_redraw();
    }

    /// Toggles the sidebar between its two tabs, the caption click's
    /// keyboard twin: same persistence, and the act takes the keys for
    /// the panel. A closed sidebar stays closed.
    fn switch_sidebar_tab(&mut self) {
        let Some(side) = self.sidebar.as_mut() else {
            return;
        };
        let tab = match side.tab() {
            sidebar::Tab::Files => sidebar::Tab::Outline,
            sidebar::Tab::Outline => sidebar::Tab::Files,
        };
        side.set_tab(tab);
        self.config.sidebar_tab = tab;
        config::save(&self.config);
        self.move_ownership(PaneAct::SwitchTab);
        self.request_redraw();
    }

    /// Moves the active tab's keyboard selection.
    fn sidebar_move(&mut self, delta: i32) {
        let Some(side) = self.sidebar.as_mut() else {
            return;
        };
        match side.tab() {
            sidebar::Tab::Files => side.move_selection(delta),
            sidebar::Tab::Outline => {
                let list_h = side.list_h();
                let before = self.outline.scroll;
                self.outline.move_selection(delta, sidebar::ROW_H, list_h);
                if self.outline.scroll != before {
                    side.note_scroll();
                }
            }
        }
        self.request_redraw();
    }

    /// Where the reader stands, as the history files it: the caret
    /// while editing, else what shows at the top of the view. A landing
    /// that still waits for the layout answers before the screen, which
    /// has not moved yet (`waiting_place`). An untitled note is no place
    /// to come back to, since it goes when another file opens.
    fn here(&mut self) -> Option<history::Entry> {
        if self.on_note() {
            return None;
        }
        let (view, mut page) = self.page();
        let (offset, below, editing, away) = view.standing(&mut page)?;
        Some(history::Entry {
            file: self.path.clone(),
            offset,
            below,
            editing,
            away,
        })
    }

    /// Remembers where the reader is standing, so Alt+Left can bring
    /// them back after a jump carries them away.
    fn push_jump(&mut self) {
        if let Some(here) = self.here() {
            self.history.jump(here);
        }
    }

    /// Alt+Left and Alt+Right: one place back or forward. Inside the
    /// open file the view or the caret goes there. A place in another
    /// file reopens it, through the unsaved question when there are
    /// edits, and the history moves only once the file really opens.
    fn step_history(&mut self, forward: bool) {
        // While the layout still owes places, a step inside the open
        // file waits for the end of the measure (`View::hold_step`),
        // and so does a step asked after one that waits. A step to
        // another file opens it now. The place the step goes to is
        // read as the step will read it, past the place the reader
        // stands on. During the measure the view is clamped to what
        // is placed, and that place can wrongly equal the only one
        // the history has: the history is then read with no place.
        if !self.page().1.whole() {
            let waits = self.view.steps_held != 0 || {
                let here = self.here();
                self.history
                    .peek(forward, here.as_ref())
                    .or_else(|| self.history.peek(forward, None))
                    .is_some_and(|target| target.file == self.path)
            };
            if waits {
                self.view.hold_step(forward);
                self.request_redraw();
                return;
            }
        }
        let here = self.here();
        // A place whose file is gone is dropped, with every other place
        // of that file, and the walk goes on to the next; only the one
        // stepped to is looked up on disk, since a stat of every place
        // held is slow on a network folder. The page that says a file
        // cannot be opened is not that file's document.
        let open = self.path.clone().filter(|_| !self.open_failed);
        let target = loop {
            let Some(target) = self.history.peek(forward, here.as_ref()).cloned() else {
                return;
            };
            if !place_lost(&target, open.as_deref()) {
                break target;
            }
            self.history.retain(|place| place.file != target.file);
        };
        if target.file == self.path {
            self.history.step(forward, here);
            self.reader_scrolls();
            self.land_on(&target);
            return;
        }
        let Some(path) = target.file else {
            return;
        };
        self.pending_step = Some(forward);
        if self.guard_unsaved(confirm::Pending::Open(path.clone(), false)) {
            self.open_file(&path, false);
        }
    }

    /// Shows a place of the open file at the height its line stood:
    /// the caret goes there while editing, the page while reading, a
    /// folded section opened first. A caret's place shown on the page
    /// stands its block there instead, fitted to the view.
    fn land_on(&mut self, place: &history::Entry) {
        self.view.drop_waits();
        let (offset, below) = (place.offset, place.below);
        let editing = self.mode == edit::Mode::Edit;
        let (view_h, row_h) = (self.viewport_h(), self.row_h());
        if editing {
            let offset = caret::clamp(&self.document, offset);
            self.selection = None;
            self.sel_anchor = None;
            self.band = None;
            self.caret = Some(Caret::at(offset));
            self.focus_back();
            self.seat_editor_on(Place::returned(
                offset, below, place.away, view_h, row_h, true,
            ));
            self.wake_caret();
        } else {
            let folded = self
                .document
                .block_at_offset(offset)
                .is_some_and(|block| self.document.reveal(block));
            if folded {
                self.restart_layout();
            }
            if let Some((path, mark)) = self.path.clone().zip(step_mark(place)) {
                self.edit_marks.insert(path, mark);
            }
            self.view.land_at(
                Place::returned(offset, below, place.away, view_h, row_h, false)
                    .by_line(place.editing),
            );
        }
        self.request_redraw();
    }

    /// Files what an open leaves behind, and answers the place to land
    /// on when the open is a step of the history. Any other open is a
    /// jump like a link's: the place left is one to come back to.
    fn history_at_open(
        &mut self,
        step: Option<bool>,
        here: Option<history::Entry>,
        path: &Path,
    ) -> Option<history::Entry> {
        if self.path.as_deref() == Some(path) {
            return None;
        }
        if self.path.is_none() {
            // The welcome page cannot be reopened, so its places go.
            self.history.clear();
        }
        let step = step.filter(|&forward| {
            self.history
                .peek(forward, here.as_ref())
                .is_some_and(|place| place.file.as_deref() == Some(path))
        });
        match step {
            Some(forward) => self.history.step(forward, here),
            None => {
                if let Some(here) = here {
                    self.history.jump(here);
                }
                None
            }
        }
    }

    /// Scrolls to a heading block: a placed anchor jumps now; a folded
    /// or unplaced one reveals and lands through the pending target.
    fn jump_to_heading(&mut self, block: usize) {
        self.reader_scrolls();
        // While the source is on screen the outline still describes the
        // page parked behind it: the entry resolves against that model,
        // and the edits since the park place its offset in the current
        // text. A heading whose own region was replaced is not placed by
        // them: the page is rebuilt from the current text, as a save
        // does, and the heading found again on it by its anchor, else
        // the region's start. The clamp holds the caret inside the text
        // and on a character. The help page keeps the park behind its
        // stash and has an outline of its own: its entries resolve
        // against the page on screen, below.
        if self.edit_park.is_some() && self.help_stash.is_none() {
            let placed = self.edit_park.as_ref().and_then(|parked| {
                entry_offset(&parked.document, block).map(|offset| parked.edits.place_of(offset))
            });
            let offset = match placed {
                Some(Placed::Exact(at)) => Some(at),
                Some(Placed::Replaced(start)) => {
                    let anchor = self
                        .edit_park
                        .as_ref()
                        .and_then(|parked| heading_anchor(&parked.document, block));
                    self.refresh_parked_page();
                    let found = anchor.and_then(|anchor| {
                        self.edit_park
                            .as_ref()
                            .and_then(|parked| heading_by_anchor(&parked.document, &anchor))
                    });
                    Some(found.unwrap_or(start))
                }
                None => None,
            };
            if let Some(offset) = offset.map(|at| caret::clamp(&self.document, at)) {
                self.push_jump();
                self.view.drop_waits();
                self.caret = Some(Caret::at(offset));
                self.focus_back();
                self.seat_editor_on(Place::top(offset));
                self.wake_caret();
            }
            self.request_redraw();
            return;
        }
        match self.document.blocks.get(block).map(|b| &b.kind) {
            Some(BlockKind::Heading { anchor, .. }) => {
                let target = format!("#{anchor}");
                self.push_jump();
                if let Some(y) = self.layout.as_ref().and_then(|l| l.anchor_y(&target)) {
                    let (view, page) = self.page();
                    view.jump_to(&page, y);
                    self.after_scroll();
                    return;
                }
                if self.document.reveal(block) {
                    self.restart_layout();
                }
                self.view.land_at_anchor(target);
                self.request_redraw();
            }
            // A book outline entry lands on any block kind; the jump
            // goes by source offset through the pending path, which
            // covers placed and not-yet-placed alike. An unresolved
            // entry has no block and goes nowhere.
            Some(_) => {
                self.push_jump();
                let offset = self.document.blocks[block].range.start;
                if self.document.reveal(block) {
                    self.restart_layout();
                }
                self.view.land_at(Place::top(offset));
                self.request_redraw();
            }
            None => {}
        }
    }

    /// Files the reading position the screen is leaving: a book's into
    /// the persisted store, a plain file's into the session's map. A
    /// file resting in edit mode is skipped, since it returns through
    /// its caret rather than through a reading position.
    fn remember_position(&mut self) {
        // A place the view still waits for is where the reader is, not
        // the scroll, which a drop of the thumb leaves at the end of
        // the measured part.
        let waiting = self.view.pending_offset.map(|place| place.offset);
        let Some(offset) = waiting.or_else(|| self.top_offset()) else {
            return;
        };
        if let Some(key) = self.document.book_id.clone() {
            self.positions.file(&key, offset, self.cfg.direction);
        } else if self.mode == edit::Mode::Read {
            if let Some(path) = self.path.clone() {
                self.read_marks.insert(path.clone(), offset);
                self.direction_marks.insert(path, self.cfg.direction);
            }
        }
    }

    /// The source offset of what stands at the viewport top: a block,
    /// or a line of a code or text file.
    fn top_offset(&self) -> Option<usize> {
        let lay = self.layout.as_ref()?;
        Some(scroll::top_offset(lay, &self.document, self.view.scroll_y))
    }

    /// Runs a sidebar action and persists the tree's root when it moved.
    fn sidebar_action(&mut self, act: impl FnOnce(&mut Sidebar) -> Option<PathBuf>) {
        let Some(side) = self.sidebar.as_mut() else {
            return;
        };
        let before = side.root().to_path_buf();
        let opened = act(side);
        let after = self.sidebar.as_ref().map(|s| s.root().to_path_buf());
        if let Some(after) = after.filter(|after| *after != before) {
            self.remember_dir(&after);
        }
        if let Some(path) = opened {
            if self.guard_unsaved(confirm::Pending::Open(path.clone(), false)) {
                self.open_file(&path, false);
            }
        }
        self.request_redraw();
    }

    /// Persists whether the panel is open and how wide, after a gesture
    /// ends or the panel is toggled, never per frame.
    fn save_sidebar_state(&mut self) {
        self.config.sidebar_open = self.sidebar.is_some();
        if let Some(side) = self.sidebar.as_ref() {
            self.config.sidebar_width = side.width();
        }
        config::save(&self.config);
    }

    /// Document area x offset in physical pixels: the sidebar width
    /// while it is open. The sidebar itself thinks in logical units.
    fn inset(&self) -> f32 {
        self.sidebar
            .as_ref()
            .map_or(0.0, |side| side.width() * self.scale)
    }

    /// The cursor in the chrome's logical coordinates.
    fn ui_cursor(&self) -> (f32, f32) {
        (
            self.cursor.x as f32 / self.scale,
            self.cursor.y as f32 / self.scale,
        )
    }

    fn toggle_sidebar(&mut self) {
        let opening = self.sidebar.is_none();
        self.open_sidebar(opening);
        self.move_ownership(if opening {
            PaneAct::OpenSidebar
        } else {
            PaneAct::CloseSidebar
        });
        self.save_sidebar_state();
    }

    /// Whether the sidebar owns Up, Down, and Enter right now.
    fn sidebar_owns_keys(&self) -> bool {
        self.key_pane == KeyPane::Sidebar && self.sidebar.is_some()
    }

    /// Feeds an ownership-moving act through the transition table. A
    /// change re-renders the panel, whose live marks dim with ownership.
    fn move_ownership(&mut self, act: PaneAct) {
        let owner = owner_after(self.key_pane, act, self.sidebar.is_some());
        if owner != self.key_pane {
            self.key_pane = owner;
            self.sidebar_canvas = None;
            self.request_redraw();
        }
    }

    /// Ctrl+Shift+H: the dot entries in or out of the sidebar, the
    /// choice saved, an open panel read again, the corner notice
    /// naming the new state.
    fn toggle_hidden_files(&mut self) {
        self.config.show_hidden = !self.config.show_hidden;
        config::save(&self.config);
        if let Some(side) = self.sidebar.as_mut() {
            side.set_show_hidden(self.config.show_hidden);
        }
        self.show_notice(Info, hidden_notice(self.config.show_hidden));
        self.request_redraw();
    }

    /// Opens or closes the panel, restoring the persisted width when it
    /// comes back. A first run, with no document and nothing remembered,
    /// roots at home rather than where the process started.
    fn open_sidebar(&mut self, open: bool) {
        if open && self.sidebar.is_none() {
            let dir = config::browse_dir([
                self.document_dir(),
                self.remembered_dir(),
                config::home_dir(),
            ]);
            self.sidebar_at(&dir);
        } else {
            self.sidebar = None;
            self.sidebar_canvas = None;
        }
        self.keep_view();
        self.layout = None;
        self.band = None;
        self.request_redraw();
    }

    /// A fresh sidebar rooted at `dir`, at the saved width and tab, the
    /// open file marked current.
    fn sidebar_at(&mut self, dir: &Path) {
        let mut side = Sidebar::new(dir);
        side.set_show_hidden(self.config.show_hidden);
        side.set_tab(self.config.sidebar_tab);
        if let Some(path) = &self.path {
            side.set_current(path);
        }
        let window_w = self
            .window_size()
            .map(|size| size.width as f32 / self.scale)
            .unwrap_or(f32::MAX);
        side.set_width(self.config.sidebar_width, window_w);
        self.sidebar = Some(side);
    }

    /// A file or folder dropped on the window: the folder roots the
    /// sidebar, the file opens as the dialog would, the unsaved guard
    /// in front of it. An image dropped on a markdown file being edited
    /// is linked in it instead.
    fn drop_path(&mut self, path: &Path) {
        if path.is_dir() {
            self.show_folder(path);
        } else if self.markdown_source() && edit::attach::is_image(path) {
            self.drop_picture(path);
        } else if self.guard_unsaved(confirm::Pending::Open(path.to_path_buf(), true)) {
            self.open_file(path, true);
        }
    }

    /// Shows a folder in the sidebar, opening the panel when it is
    /// closed and re-rooting it when it is open; the folder is
    /// remembered as where the reader is browsing. When the folder lists
    /// the open file, its row takes the selection and comes into view,
    /// in a folder shown already too: the icon of the open document's
    /// folder brings the file back. The page is laid out again only when
    /// the panel opens, which takes its width from the page: a panel
    /// moved to another folder keeps its width.
    fn show_folder(&mut self, dir: &Path) {
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        self.remember_dir(&dir);
        let opened = match self.sidebar.as_mut() {
            Some(side) if side.shows(&dir) => false,
            Some(side) => {
                *side = side.moved_to(&dir);
                if let Some(path) = &self.path {
                    side.set_current(path);
                }
                false
            }
            None => {
                self.sidebar_at(&dir);
                self.move_ownership(PaneAct::OpenSidebar);
                self.save_sidebar_state();
                true
            }
        };
        if let (Some(side), Some(_)) = (self.sidebar.as_mut(), self.path.as_ref()) {
            side.reveal_current();
        }
        if opened {
            self.keep_view();
            self.layout = None;
            self.band = None;
        }
        self.request_redraw();
    }

    /// Shows a file in the document area. A failure renders the error
    /// message instead and the app stays up. Dialog opens re-root the
    /// sidebar; sidebar clicks keep the tree in place.
    fn open_file(&mut self, path: &Path, reroot: bool) {
        // A path asked for the outgoing document would name the incoming
        // one: the field goes with the swap, as the export does.
        self.close_path_ask();
        // An in-flight export steps against the document it was built
        // for; it cannot survive the swap. Its progress overlay dies
        // with it, since nothing would ever advance it again.
        if self.export.take().is_some() {
            self.overlay = None;
        }
        self.export_warning = None;
        // Read before the editor is left, while the caret still stands.
        let here = self.here();
        let step = self.pending_step.take();
        self.remember_position();
        // The mark is stored against the outgoing path, which `leave_edit`
        // reads before the new one lands below. The parked page goes
        // first: rebuilding a page this call is about to replace would
        // cost a full parse of the outgoing file for nothing.
        if self.mode == edit::Mode::Edit {
            self.edit_park = None;
            self.leave_edit();
            // Switching files is not a decision to stop editing, so the
            // outgoing file is noted and comes back the way it was left.
            // Escape is that decision, and `leave_edit` clears the note,
            // which is why this stands after it.
            if let Some(path) = self.path.clone() {
                self.resume_edit.insert(path);
            }
        }
        self.ledger = None;
        self.undo = None;
        self.rehighlight_at = None;
        self.notice = None;
        let path = load::canonical(path);
        let landing = self.history_at_open(step, here, &path);
        // The note left for another file is done with; reopened, it is
        // the fresh note `open_note` just wrote.
        if self.on_note() && self.note_file.as_deref() != Some(path.as_path()) {
            self.remove_note();
        }
        // A missing name is a new file at the launch and at the reload
        // of the new file already open; anywhere else the file is gone.
        let budget = Some(Instant::now() + load::OPEN_BUDGET);
        let still_new = self.new_file && self.path.as_deref() == Some(path.as_path());
        let loaded = if still_new {
            load::open(&path, budget)
        } else {
            load::open_existing(&path, budget)
        };
        let opened = loaded.is_ok();
        self.open_failed = !opened;
        // A refused file is a page that says why, in the file's place.
        let o = loaded.unwrap_or_else(|err| load::refused(&err));
        self.drop_composition();
        self.document = o.document;
        self.lossy = o.lossy;
        self.crlf = o.crlf;
        self.cr = o.cr;
        self.bom = o.bom;
        let book_job = o.book;
        self.book_toc = o.toc;
        self.start_highlight(o.pending);
        if o.streamed && book_job.is_none() {
            self.start_parse();
        } else {
            // A book's worker starts through `start_book` below, once
            // the fresh media cache exists for its sink; a refused file
            // has nothing to parse.
            self.parser.cancel();
            self.parse_pending = false;
        }
        self.outline = if self.book_toc.is_empty() {
            OutlineTree::build(&self.document)
        } else {
            OutlineTree::from_toc(&self.book_toc, &self.document)
        };
        self.path = Some(path.to_path_buf());
        self.note_disk_state();
        let dir = path
            .parent()
            .map(Path::to_path_buf)
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("."));
        if opened && !self.unnamed() {
            self.remember_dir(&dir);
        }
        self.media = MediaCache::new(dir.clone());
        self.media.set_waker(self.waker.clone());
        if let Some(job) = book_job {
            self.start_book(job);
        }
        self.view.scroll_y = 0.0;
        self.selection = None;
        self.sel_anchor = None;
        self.pending_recolor.clear();
        self.cfg.justify = justify_pref(&self.config, &self.document);
        self.cfg.measures = self.wanted_measures();
        // Another window may have filed this book's place since this one
        // read the list.
        if self.document.book_id.is_some() {
            self.positions.refresh();
        }
        // The reading direction is per file: a book's from the store, a
        // plain file's from the session map, automatic for a fresh one.
        self.cfg.direction = match self.document.book_id.as_deref() {
            Some(key) => self.positions.direction(key),
            None => self.direction_marks.get(&path).copied().unwrap_or_default(),
        };
        self.layout = None;
        self.band = None;
        // Both hold targets in the old document's coordinates; left
        // alone they fire against the new one once its layout grows.
        // The bottom jump is the third, and it would seat a fresh
        // reader at the end of a file they just opened.
        self.view.kept_view = None;
        self.view.pending_anchor = None;
        self.view.pending_row = None;
        self.view.click_mark = None;
        self.pending_goto = None;
        self.view.bottom_hold.clear();
        self.view.steps_held = 0;
        // A remembered file resumes where reading stopped, once placed:
        // a book from the persisted store, a plain file from the
        // session's map. A file about to resume editing returns through
        // its caret instead, so no offset target competes with the seat.
        self.view.pending_offset = self
            .document
            .book_id
            .as_deref()
            .and_then(|key| self.positions.lookup(key))
            .or_else(|| {
                if self.resume_edit.contains(&path) {
                    None
                } else {
                    self.read_marks.get(&path).copied()
                }
            })
            .map(Place::top);
        if let Some(side) = self.sidebar.as_mut() {
            if reroot && !side.shows(&dir) {
                *side = side.moved_to(&dir);
            }
            side.set_current(&path);
        }
        if let Some(gfx) = self.gfx.as_ref() {
            gfx.window.set_title(&window_title(
                self.document.title.as_deref(),
                Some(&path),
                false,
                false,
            ));
        }
        // A file left mid-edit reopens in the editor at the caret it
        // was left on. The layout is fresh, so the seat waits for the
        // row to be placed. The swap kinds seat inside `enter_edit`;
        // the in-place kinds keep the scroll, which is right for a
        // same-file crossing and wrong here, the reopened file having
        // arrived with the scroll at zero, so they get the same seat.
        // A file with nothing to read takes the same road: its page
        // would be blank, and the editor is what it was opened for.
        let resumed = self.resume_edit.remove(&path);
        let blank = edit::opens_in_editor(load::detect(&path), self.lossy, &self.document.source);
        if opened && (resumed || blank) {
            self.enter_edit();
            if self.edit_park.is_none() {
                if let Some(offset) = self.caret.map(|c| c.offset) {
                    self.seat_editor_on(Place::top(offset));
                }
            }
        }
        // A step of the history lands on its own place, over the one
        // the file remembered.
        if let Some(place) = landing.filter(|_| opened) {
            self.land_on(&place);
        }
        self.request_redraw();
    }

    /// Holds again the steps of the history that waited before the
    /// open document was read from disk again, unless the open failed:
    /// the page that says why is not a place the reader asked to leave.
    fn give_steps_back(&mut self, steps: i32) {
        if !self.open_failed {
            self.view.steps_held = steps;
        }
    }

    /// F5 and Ctrl+R: a reload discards the buffer, so unsaved edits
    /// put the confirm in front of it.
    fn reload(&mut self) {
        if self.guard_unsaved(confirm::Pending::Reload) {
            self.reload_now();
        }
    }

    /// Re-reads the open file from disk, keeping the scroll position, for
    /// documents being edited in parallel.
    fn reload_now(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        // The note's file holds a copy of the text, a net and never a
        // save: a reload of the note returns to the empty page the note
        // started as, not to the copy.
        if self.on_note() {
            self.note_copy.clear();
            let _ = save::write_atomic(&path, b"");
        }
        // A reload is not another document: the request that waits for
        // the layout is still the reader's, a go to line typed while
        // the page was parsed among them, and so are the steps of the
        // history, places of this file and of the ones before it.
        let reload = {
            let (view, page) = self.page();
            view.before_reload(&page)
        };
        let goto = self.pending_goto;
        let steps = self.view.steps_held;
        self.open_file(&path, false);
        if self.open_failed {
            // The page that says why is not a place the reader asked
            // to leave, nor one a request can land on.
            return;
        }
        self.view.steps_held = steps;
        self.pending_goto = goto;
        let (view, mut page) = self.page();
        view.after_reload(&mut page, reload);
        self.after_scroll();
    }

    /// Ctrl+Shift+R: a reload that also discards the remote images this
    /// document shows from the fetch cache, so they are downloaded
    /// again. The same unsaved guard as a reload.
    fn refetch(&mut self) {
        if self.guard_unsaved(confirm::Pending::Refetch) {
            self.refetch_now();
        }
    }

    /// Drops the cache files of the document's remote images, the
    /// rendered page's when the source view is showing, then reloads;
    /// the fresh cache that comes with the reload finds nothing on disk
    /// and fetches.
    fn refetch_now(&mut self) {
        let page = self
            .edit_park
            .as_ref()
            .map_or(&self.document, |parked| &parked.document);
        let remote: Vec<String> = page
            .image_sources()
            .into_iter()
            .filter(|src| src.starts_with("http://") || src.starts_with("https://"))
            .map(str::to_string)
            .collect();
        for src in &remote {
            self.media.forget_remote(src);
        }
        self.reload_now();
    }

    /// Starts an export with the PDF's settings: the rows of the PDF
    /// tab of the settings dialog, or the ones seeded from the
    /// appearance settings while none of them was ever changed. Does
    /// nothing without a document, since there would be nothing to write.
    fn export_now(&mut self) {
        if self.path.is_none() {
            return;
        }
        self.start_export();
    }

    /// Asks where the file goes, then starts the pass that writes it.
    fn start_export(&mut self) {
        let stem = self
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| String::from("document"));
        let start = config::browse_dir([
            self.document_dir(),
            self.sidebar.as_ref().map(|side| side.root().to_path_buf()),
            self.remembered_dir(),
            config::home_dir(),
        ]);
        let folder = dialog_start(start);
        let name = format!("{stem}.pdf");
        let dialog = rfd::FileDialog::new()
            .set_file_name(&name)
            .set_directory(&folder)
            .add_filter("PDF", &["pdf"]);
        let target = match dialog::save_file(dialog) {
            Answer::Path(target) => target,
            Answer::Cancel => return,
            Answer::NoDialog(why) => {
                self.open_path_ask(Ask::Export, Some(folder), Some(&name), &why);
                return;
            }
        };
        self.export_to(target);
    }

    /// The pass that writes the PDF at `target`, its progress shown.
    /// The PDF's settings are read here, when the pass is built: a row
    /// of the PDF tab changed while the path field waited for a name
    /// is in the PDF.
    fn export_to(&mut self, target: PathBuf) {
        let settings = self.config.export_settings();
        // The export steps against the document it is built for; a
        // prefix would write a truncated file.
        self.finish_parse();
        let (theme, fell_back) = export::resolve_theme(&theme_dirs(), &settings.theme, &self.theme);
        let pass = ExportPass::new(&settings, theme, target)
            .with_toc(self.book_toc.clone())
            .with_direction(self.cfg.direction);
        self.overlay = Some(Box::new(ExportProgress::new(pass.progress())));
        self.export_warning = fell_back.then(|| format!("theme {} is gone", settings.theme));
        self.export = Some(pass);
        self.request_redraw();
    }

    /// Gives the export its slice of the frame and reports where it got
    /// to. The document's own pass waits while one is running.
    fn export_slice(&mut self) {
        let Some(pass) = self.export.as_mut() else {
            return;
        };
        let deadline = Instant::now() + SLICE;
        let progress = pass.step(
            deadline,
            &self.document,
            &mut self.fonts,
            &mut self.media,
            self.highlighter.is_running(),
            Some(&self.pool),
        );
        let done = pass.is_done();
        self.overlay = Some(Box::new(ExportProgress::new(progress)));
        if done {
            let pass = self.export.take().expect("checked");
            // The reader chose the folder a moment ago in the dialog, so
            // the name is what the line is for. A failure keeps the whole
            // path, which is what makes it diagnosable.
            let name = pass
                .target()
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| pass.target().display().to_string());
            let target = pass.target().display().to_string();
            // A finished export closes its overlay: the file on disk is
            // the confirmation. A failure keeps it up, since a message
            // that dismissed itself would be a message nobody read.
            match pass.finish(&self.document, &self.fonts) {
                Ok(pages) => {
                    self.overlay = match self.export_warning.take() {
                        Some(warning) => Some(Box::new(ExportProgress::settled(format!(
                            "{pages} pages to {name}, {warning}"
                        )))),
                        None => None,
                    };
                }
                Err(err) => {
                    self.overlay = Some(Box::new(ExportProgress::settled(format!(
                        "Cannot write {target}: {err}"
                    ))));
                }
            }
        }
        self.request_redraw();
    }

    /// Native open dialog filtered to the recognized extensions.
    fn open_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Supported files", &load::recognized_extensions())
            .add_filter("All files", &["*"]);
        // The open document's folder anchors the dialog. The sidebar's root
        // carries a session with no file open, where the first candidate is
        // absent and the panel is the only record of where the reader is.
        let start = config::browse_dir([
            self.document_dir(),
            self.sidebar.as_ref().map(|side| side.root().to_path_buf()),
            self.remembered_dir(),
            config::home_dir(),
        ]);
        let folder = dialog_start(start);
        dialog = dialog.set_directory(&folder);
        match dialog::pick_file(dialog) {
            Answer::Path(path) => self.open_chosen(path),
            Answer::Cancel => {}
            Answer::NoDialog(why) => self.open_path_ask(Ask::Open, Some(folder), None, &why),
        }
    }

    /// The file the open dialog or the path field named, opened with
    /// the sidebar on its folder once any unsaved edits are settled.
    fn open_chosen(&mut self, path: PathBuf) {
        if load::not_a_file(&path) {
            self.show_notice(Failed, "This path is not a file");
            return;
        }
        if self.guard_unsaved(confirm::Pending::Open(path.clone(), true)) {
            self.open_file(&path, true);
        }
    }

    /// The link under the welcome page's tip: the page again with the
    /// next tip, the rotation advanced and saved, so the next launch
    /// carries on from here. Only the welcome page carries the link,
    /// and only while no file is open.
    fn next_tip(&mut self) {
        if self.path.is_some() || self.help_stash.is_some() {
            return;
        }
        self.drop_composition();
        self.document = oryx::doc::markdown::parse(help::welcome(self.config.tip as usize));
        self.config.tip = self.config.tip.wrapping_add(1);
        config::save(&self.config);
        self.outline = OutlineTree::build(&self.document);
        self.selection = None;
        self.sel_anchor = None;
        self.restart_layout();
    }

    /// F1: the help page in the document's place and back. The open
    /// document is stashed whole, edits, undo and layout included, and
    /// nothing touches the disk in either direction.
    fn toggle_help(&mut self) {
        // The help page is another document under the field, which would
        // save or export it under the file's name.
        self.close_path_ask();
        if self.help_stash.is_some() {
            self.help_return();
            return;
        }
        // A parse still streaming would deliver into the help page's
        // document; the return reopens from disk instead, where the
        // position memory already knows the place.
        let reopen = self.parse_pending;
        if reopen {
            self.parser.cancel();
            self.parse_pending = false;
        }
        // The document's seam tables go with it, so that the return
        // resumes from them instead of sweeping the file again from
        // line 0.
        let seams = std::mem::take(&mut self.seams);
        self.start_highlight(Vec::new());
        self.rehighlight_at = None;
        self.close_search();
        self.sel_anchor = None;
        self.remember_position();
        // The note's copy cannot be taken from behind the help page: a
        // copy still waiting is taken now, before the note is set aside.
        self.flush_note_copy();
        let mode = std::mem::replace(&mut self.mode, edit::Mode::Read);
        self.help_stash = Some(Box::new(Stash {
            path: self.path.take(),
            history: std::mem::take(&mut self.history),
            document: std::mem::take(&mut self.document),
            ledger: self.ledger.take(),
            undo: self.undo.take(),
            crlf: std::mem::take(&mut self.crlf),
            cr: std::mem::replace(&mut self.cr, false),
            bom: std::mem::replace(&mut self.bom, false),
            lossy: std::mem::replace(&mut self.lossy, false),
            mode,
            caret: self.caret.take(),
            scroll_y: self.view.scroll_y,
            steps_held: std::mem::take(&mut self.view.steps_held),
            layout: self.layout.take(),
            pass: self.pass.take(),
            layout_width: self.layout_width,
            media: std::mem::replace(&mut self.media, MediaCache::new(PathBuf::from("."))),
            book_toc: std::mem::take(&mut self.book_toc),
            disk_seen: self.disk_seen.take(),
            new_file: std::mem::take(&mut self.new_file),
            selection: self.selection.take(),
            cfg: self.cfg.clone(),
            theme: self.theme.clone(),
            reopen,
            seams,
        }));
        self.pin_help_icons();
        self.show_help_document(markdown_help(), "Oryx quick reference");
    }

    /// The icons of the help page's legend, in the color of its text.
    /// They have no file to be read from: they are pinned in the
    /// page's pictures before its first layout, and again when the
    /// theme changes under the page.
    fn pin_help_icons(&mut self) {
        for icon in Icon::ALL {
            if let Some(picture) = icons::picture(icon, help::ICON_SIDE, self.theme.text.body) {
                self.media.pin(help::icon_address(icon), picture);
            }
        }
    }

    /// A page of the help on the screen, the quick reference or the math
    /// page, the document set aside kept in the stash. The page's code
    /// blocks get the exact sweep a file gets at open. Left cold, they
    /// are colored by the guess of the band in view alone, and two of
    /// them near the view keep the guess running without end (issue #9).
    fn show_help_document(&mut self, document: Document, title: &str) {
        self.drop_composition();
        self.document = document;
        self.start_highlight(load::pending(&self.document));
        self.outline = OutlineTree::build(&self.document);
        self.cfg.justify = justify_pref(&self.config, &self.document);
        self.cfg.measures = self.wanted_measures();
        // The help opens in automatic direction. The direction of the
        // document set aside is its own: the stash keeps it, and
        // `help_return` gives it back.
        self.cfg.direction = DirectionMode::Auto;
        self.view.other_document();
        self.band = None;
        self.pending_band_for = None;
        self.pending_recolor.clear();
        if let Some(gfx) = self.gfx.as_ref() {
            gfx.window.set_title(title);
        }
        self.request_redraw();
    }

    /// From one page of the help to the other, on a `help:` link: the
    /// page shown goes with its layout, its seams, its selection, its
    /// search and its places. The stash is not touched, so the return
    /// is the same from either page. Outside the help the link does
    /// nothing.
    fn swap_help_page(&mut self, document: Document, title: &str) {
        if self.help_stash.is_none() {
            return;
        }
        self.start_highlight(Vec::new());
        self.rehighlight_at = None;
        self.seams.clear();
        self.close_search();
        self.sel_anchor = None;
        self.selection = None;
        std::mem::take(&mut self.history);
        self.view.steps_held = 0;
        self.layout = None;
        self.pass = None;
        self.show_help_document(document, title);
    }

    /// Back from the help page: the stashed document returns as it
    /// was, in its own direction, whatever `Ctrl+D` did on the help
    /// page. A font, a size, the zoom or the justification changed
    /// while help showed drops the stashed layout, and the streaming
    /// pass lays the document out again; a theme changed refills its
    /// colors.
    fn help_return(&mut self) {
        let Some(stash) = self.help_stash.take() else {
            return;
        };
        if stash.reopen {
            if let Some(path) = stash.path {
                self.open_file(&path, false);
            }
            // After the open, which files nothing from the help page
            // and would clear the places of a page without a file.
            self.history = stash.history;
            self.give_steps_back(stash.steps_held);
            return;
        }
        self.history = stash.history;
        self.view.steps_held = stash.steps_held;
        self.drop_composition();
        self.document = stash.document;
        self.path = stash.path;
        self.ledger = stash.ledger;
        self.undo = stash.undo;
        self.crlf = stash.crlf;
        self.cr = stash.cr;
        self.bom = stash.bom;
        self.lossy = stash.lossy;
        self.mode = stash.mode;
        self.caret = stash.caret;
        self.view.scroll_y = stash.scroll_y;
        self.layout_width = stash.layout_width;
        self.media = stash.media;
        self.book_toc = stash.book_toc;
        self.disk_seen = stash.disk_seen;
        self.new_file = stash.new_file;
        // The document takes its direction, its justification and its
        // measures back before its kept layout is weighed against the
        // settings of the moment, with the room and the cap that layout
        // was made with.
        give_view_back(&mut self.cfg, &stash.cfg);
        self.cfg.justify = justify_pref(&self.config, &self.document);
        self.cfg.measures = self.wanted_measures();
        // A view that the help page still kept is not this document's.
        self.view.kept_view = None;
        self.layout = stash.layout;
        self.pass = stash.pass;
        let same = same_layout(&self.cfg, &stash.cfg);
        if !same {
            // The page is laid out again under the settings of the
            // moment, and keeps the place its old layout shows.
            self.keep_view_with(row_height(&self.document, &stash.cfg));
        }
        (self.layout, self.pass) = kept_layout(
            self.layout.take(),
            self.pass.take(),
            same,
            self.theme == stash.theme,
        );
        // The outline belongs to the rendered page. A return into a
        // parked markdown edit must read the parked page, not the
        // source view on screen, or the panel blanks to "No headings"
        // and holds blank for the rest of the edit.
        self.outline = if let Some(parked) = self.edit_park.as_deref() {
            OutlineTree::build(&parked.document)
        } else if self.book_toc.is_empty() {
            OutlineTree::build(&self.document)
        } else {
            OutlineTree::from_toc(&self.book_toc, &self.document)
        };
        self.selection = stash.selection;
        self.sel_anchor = None;
        self.band = None;
        self.pending_band_for = None;
        self.close_search();
        // Recolors still owed name the help page's blocks, not this
        // document's. Its seam tables come back with it, and the blocks
        // still to color resume from them: a key after the help page
        // re-colors from the edit, not the file from line 0. The band in
        // view is guessed again while no seam stands past the frontier,
        // as a first coloring leaves it; a table a sweep could converge
        // on holds the guess (`speculation_target`).
        self.pending_recolor.clear();
        self.seams = stash.seams;
        self.spec_band = None;
        self.guessed.clear();
        let pending = load::pending_from(&self.document, &self.seams, &[]);
        let waker = self.waker.clone();
        self.highlighter.start(pending, move || waker());
        if self.mode == edit::Mode::Edit {
            self.wake_caret();
        }
        if let (Some(side), Some(path)) = (self.sidebar.as_mut(), self.path.as_deref()) {
            side.set_current(path);
        }
        self.refresh_title();
        self.request_redraw();
    }

    /// Adopts the display's own factor, as reported at window creation
    /// or when the window changes monitors.
    fn rescale(&mut self, os_scale: f32) {
        self.os_scale = os_scale;
        self.refresh_scale();
    }

    /// Recomputes the effective scale from the display factor and the
    /// configured manual adjustment: the chrome painter picks it up on
    /// the next frame, the document folds it into the zoom product.
    fn refresh_scale(&mut self) {
        let manual = self
            .config
            .ui_scale
            .clamp(settings::UI_SCALE_MIN, settings::UI_SCALE_MAX);
        let scale = self.os_scale * manual;
        if (scale - self.scale).abs() < 0.001 {
            return;
        }
        self.scale = scale;
        self.touch = touch::Tracker::new(scale);
        self.band = None;
        self.sidebar_canvas = None;
        self.search_canvas = None;
        self.overlay_canvas = None;
        self.apply_zoom();
        self.request_redraw();
    }

    /// What the layout sees is always the reader's zoom step times the
    /// display scale, so Ctrl+0 lands on the display's density, not
    /// under it.
    fn apply_zoom(&mut self) {
        self.set_zoom(self.user_zoom * self.scale);
    }

    /// Whether the open comic is in a page state, where the vertical
    /// keys turn pages instead of scrolling.
    fn comic_paged(&self) -> bool {
        self.document.comic_file && !matches!(self.cfg.comic, ComicFit::Width)
    }

    /// One rung on the comic display ladder; the ends do nothing.
    fn step_comic_fit(&mut self, dir: i32) {
        let height = self.viewport_h();
        let next = comic_fit_step(self.cfg.comic, dir, height);
        self.set_comic_fit(next);
    }

    /// Switches the comic display state, holding the page being read
    /// across the relayout through the pending target.
    fn set_comic_fit(&mut self, fit: ComicFit) {
        if fit == self.cfg.comic {
            return;
        }
        if let Some(offset) = self.top_offset() {
            self.view.land_at(Place::top(offset));
        }
        self.cfg.comic = fit;
        self.layout = None;
        self.band = None;
        self.request_redraw();
    }

    /// The page states carry the viewport height inside the fit; a
    /// resize refreshes it and the stale layout drops.
    fn sync_comic_viewport(&mut self, height: f32) {
        if !self.document.comic_file {
            return;
        }
        let refreshed = match self.cfg.comic {
            ComicFit::Page { height: h } if h != height => Some(ComicFit::Page { height }),
            ComicFit::Two { height: h } if h != height => Some(ComicFit::Two { height }),
            _ => None,
        };
        if let Some(fit) = refreshed {
            self.cfg.comic = fit;
            self.layout = None;
            self.band = None;
        }
    }

    /// Steps to a neighboring page top: the turn in the page states,
    /// the snap in the strip. Past the last page top, down means the
    /// end of the book.
    fn comic_page_step(&mut self, dir: i32) {
        self.reader_scrolls();
        let Some(lay) = self.layout.as_ref() else {
            return;
        };
        let mut tops: Vec<DocY> = (0..self.document.blocks.len())
            .filter_map(|i| lay.approx_top(i, 0))
            .collect();
        // Pair members share their row's top.
        tops.dedup();
        match page_step_target(&tops, self.view.scroll_y, dir) {
            Some(y) => self.scroll_to(y),
            None if dir > 0 => self.scroll_to(self.doc_height()),
            None => {}
        }
    }

    /// Asks decodes for the pages around the viewport ahead of paint,
    /// so a page turn meets pixels instead of a decode; the book LRU
    /// bounds what this can accumulate.
    fn prefetch_comic(&mut self) {
        if !self.document.comic_file {
            return;
        }
        let Some(lay) = self.layout.as_ref() else {
            return;
        };
        let vh = self.viewport_h();
        let (lo, hi) = (
            self.view.scroll_y - DocY::from(vh),
            self.view.scroll_y + 2.0 * DocY::from(vh),
        );
        let keys: Vec<String> = self
            .document
            .blocks
            .iter()
            .enumerate()
            .filter(|(i, _)| lay.approx_top(*i, 0).is_some_and(|y| y >= lo && y <= hi))
            .filter_map(|(_, b)| match &b.kind {
                BlockKind::Image { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect();
        for key in keys {
            self.media.prefetch(&key);
        }
    }

    /// Notes what the view shows before its layout is dropped for a new
    /// one of the same text, so that the pass brings it back
    /// (`resolve_pending`): a zoom step, a new width of the window or
    /// of the sidebar, a font or a size of the settings, the room of
    /// the line numbers, the justification, the direction, a picture
    /// that arrives from the network with its size. Called
    /// before the setting changes, since the caret's row is measured at
    /// the size the layout was made with. Nothing is taken while a
    /// landing waits, which says where the view goes, or while an
    /// earlier kept view waits, which is still the place of the reader.
    fn keep_view(&mut self) {
        let (view, page) = self.page();
        view.keep_view(&page);
    }

    /// As `keep_view`, for a layout made with rows of `row_h`: a page
    /// set aside comes back under the settings of the moment.
    fn keep_view_with(&mut self, row_h: f32) {
        let (view, page) = self.page();
        view.keep_view_with(&page, row_h);
    }

    /// Session zoom, never persisted. The view keeps its place: the
    /// caret's row in the editor, the top of the view on the page.
    fn set_zoom(&mut self, zoom: f32) {
        if (zoom - self.cfg.zoom).abs() < f32::EPSILON {
            return;
        }
        let ratio = zoom / self.cfg.zoom;
        let (view, page) = self.page();
        view.zoom_step(&page, ratio);
        self.cfg.zoom = zoom;
        self.layout = None;
        self.band = None;
        self.request_redraw();
    }

    /// Flips prose justification and relayouts, a no-op on code and
    /// text files. Books and markdown each remember their own choice,
    /// and both persist across sessions.
    fn toggle_justify(&mut self) {
        if !self.document.justifiable() {
            return;
        }
        let pref = if self.document.book_id.is_some() {
            &mut self.config.justify
        } else {
            &mut self.config.justify_markdown
        };
        *pref = !*pref;
        let value = *pref;
        config::save(&self.config);
        self.cfg.justify = value;
        self.keep_view();
        self.layout = None;
        self.band = None;
        self.request_redraw();
    }

    /// Ctrl+D cycles the file's reading direction: automatic, right to
    /// left, left to right. The state is per file, a book's in the
    /// persisted positions store and a plain file's in the session map,
    /// and the corner notice names each state as it lands.
    fn cycle_direction(&mut self) {
        let next = self.cfg.direction.step();
        self.cfg.direction = next;
        if let Some(key) = self.document.book_id.clone() {
            let offset = self.top_offset().unwrap_or(0);
            self.positions.file(&key, offset, next);
        } else if let Some(path) = self.path.clone() {
            self.direction_marks.insert(path, next);
        }
        self.show_notice(Info, direction_notice(next));
        self.keep_view();
        self.layout = None;
        self.band = None;
        self.request_redraw();
    }

    /// Applies what an overlay asked for after handling an event.
    fn overlay_result(&mut self, result: OverlayResult) {
        match result {
            OverlayResult::Open => {}
            // The apply moves the revert point forward, so the close
            // that follows restores nothing.
            OverlayResult::ApplyAndClose(action) => {
                self.overlay_result(OverlayResult::Apply(action));
                self.overlay_result(OverlayResult::Close);
            }
            OverlayResult::Close => {
                self.overlay = None;
                if self.view_dirty {
                    config::save(&self.config);
                    self.view_dirty = false;
                }
                // Closing the progress overlay cancels the export, and
                // nothing has reached the disk yet.
                self.export = None;
                self.export_warning = None;
                // An editor closed without saving: back to the last
                // applied state.
                if let Some(previous) = self.pre_edit.take() {
                    self.set_live_theme(previous);
                }
                // A browser closed on an unconfirmed keyboard preview:
                // back to the confirmed theme.
                if let Some(previous) = self.pre_browse.take() {
                    if previous != self.theme {
                        self.set_live_theme(previous);
                    }
                }
            }
            OverlayResult::Apply(Action::SetTheme(path)) => {
                self.apply_theme(&path);
                // A save from the editor or a confirm from the browser
                // moves the revert point forward.
                if self.pre_edit.is_some() {
                    self.pre_edit = Some(self.theme.clone());
                }
                if self.pre_browse.is_some() {
                    self.pre_browse = Some(self.theme.clone());
                }
            }
            OverlayResult::Apply(Action::RenamedTheme { from, to }) => {
                if self.config.follow_rename(&from, &to) {
                    config::save(&self.config);
                }
            }
            OverlayResult::Apply(Action::Notice(text)) => self.show_notice(Failed, &text),
            OverlayResult::Apply(Action::EditTheme(path)) => {
                if let Some(editor) = ThemeEditor::new(&path, theme::user_dir()) {
                    // Opened from the browser, the revert point is the
                    // confirmed theme, not a preview the arrows left live.
                    self.pre_edit = Some(match self.pre_browse.take() {
                        Some(confirmed) => confirmed,
                        None => self.theme.clone(),
                    });
                    let preview = editor.current();
                    self.overlay = Some(Box::new(editor));
                    self.set_live_theme(preview);
                }
            }
            OverlayResult::Apply(Action::SetExport(settings)) => {
                // The next export reads the table (`export_now`), and
                // so does a copy for its colors (`selection_html`). The
                // window shows nothing of it.
                self.config.export = Some(*settings);
                self.view_dirty = true;
            }
            OverlayResult::Apply(Action::PreviewTheme(theme)) => {
                self.set_live_theme(*theme);
            }
            OverlayResult::Apply(Action::SetView {
                body_family,
                code_family,
                body_size,
                code_size,
                ui_scale,
            }) => {
                if view_changes(
                    &self.cfg,
                    self.config.ui_scale,
                    (&body_family, &code_family),
                    (body_size, code_size),
                    ui_scale,
                ) {
                    self.keep_view();
                    self.cfg.body_family = body_family.clone();
                    self.cfg.code_family = code_family.clone();
                    self.cfg.body_size = body_size;
                    self.cfg.code_size = code_size;
                    self.config.body_family = body_family;
                    self.config.code_family = code_family;
                    self.config.body_size = body_size;
                    self.config.code_size = code_size;
                    self.config.ui_scale = ui_scale;
                    self.refresh_scale();
                    // A held arrow key repeats this apply dozens of
                    // times a second; the disk write waits for the
                    // dialog to close.
                    self.view_dirty = true;
                    self.layout = None;
                    self.band = None;
                }
            }
            OverlayResult::Apply(Action::SetLineNumbers(on)) => {
                self.config.line_numbers = on;
                self.view_dirty = true;
                // The numbers paint with the band; the next frame also
                // checks whether they need more room than the margin.
                self.band = None;
            }
            OverlayResult::Apply(Action::SetStatusBar(on)) => {
                self.config.status_bar = on;
                self.view_dirty = true;
                // The next frame finds no count taken and runs one; a
                // count still out is overtaken.
                self.count_key = None;
                self.count_line = None;
                self.count_at = None;
                self.count_asked += 1;
            }
            OverlayResult::Apply(Action::SetSaveOnFocusLoss(on)) => {
                self.config.save_on_focus_loss = on;
                self.view_dirty = true;
            }
            OverlayResult::Apply(Action::SetInputMethod(on)) => {
                self.config.input_method = on;
                self.view_dirty = true;
            }
            OverlayResult::Apply(Action::SetCopyOnRightClick(on)) => {
                self.config.copy_on_right_click = on;
                self.view_dirty = true;
            }
            OverlayResult::Apply(Action::SetTypewriterMode(on)) => {
                self.set_typewriter(on);
                self.view_dirty = true;
            }
            OverlayResult::Apply(Action::SetFocusMode { on, lines }) => {
                self.set_focus(on, lines);
                self.view_dirty = true;
            }
            OverlayResult::Apply(Action::SetTextWidth(chars)) => {
                // The next frame gives the column its cap (`sync_column`).
                self.config.text_width = chars;
                self.view_dirty = true;
            }
            OverlayResult::Apply(Action::SetMarkdownSpacing(percent)) => {
                // The next frame gives a page its rows and its gaps
                // (`sync_measures`).
                self.config.markdown_spacing = percent;
                self.view_dirty = true;
            }
            OverlayResult::Apply(Action::SetFrontMatter(look)) => {
                self.config.front_matter = look;
                self.view_dirty = true;
                if look != self.cfg.front_matter {
                    // On a page with a front matter the panel changes
                    // height or leaves the page. Any other document
                    // looks the same and keeps its layout.
                    let (view, page) = self.page();
                    let changes = view.keep_across_front_matter(&page);
                    self.cfg.front_matter = look;
                    if changes {
                        self.layout = None;
                        self.band = None;
                    }
                }
            }
            OverlayResult::Apply(Action::SetCodeTextSpacing(percent)) => {
                // The next frame gives a file of lines its rows
                // (`sync_measures`).
                self.config.code_text_spacing = percent;
                self.view_dirty = true;
            }
            OverlayResult::Apply(Action::SetSaveAfterPause(seconds)) => {
                self.config.save_after_pause = seconds;
                self.view_dirty = true;
                // Edits already waiting count from this moment; at zero
                // the standing deadline goes.
                if seconds == 0 || self.edits_unsaved() {
                    self.arm_pause_save();
                }
            }
        }
        self.request_redraw();
    }

    /// Switches to a theme file, persists the choice, and restyles.
    fn apply_theme(&mut self, path: &std::path::Path) {
        let Some(theme) = theme::load_file(path) else {
            return;
        };
        if let Some(name) = path.file_stem().and_then(|s| s.to_str()) {
            self.config.theme = name.to_string();
            config::save(&self.config);
        }
        self.set_live_theme(theme);
    }

    /// Restyles with an in-memory theme, persisting nothing.
    /// A theme is colors only, so a page already measured keeps every
    /// position and refills the rows around the view in the new colors:
    /// the view stays on its line, however deep in the file. A page still
    /// being measured is laid out again.
    fn set_live_theme(&mut self, theme: Theme) {
        self.theme = theme;
        self.band = None;
        if self.help_stash.is_some() {
            self.pin_help_icons();
        }
        let settled = self.pass.as_ref().is_some_and(LayoutPass::is_complete);
        let refilled = settled
            && self
                .layout
                .as_mut()
                .is_some_and(layout::LayoutDoc::rematerialize);
        if refilled {
            self.pending_band_for = None;
            self.request_redraw();
        } else {
            self.layout = None;
        }
    }

    /// Selects the whole document, placing the rest of it first so the
    /// selection covers what a copy will read.
    fn select_all(&mut self) {
        // The whole model first: a selection over a prefix would copy a
        // truncated document. The layout is not needed; the selection
        // anchors on the model.
        self.finish_parse();
        let Some(sel) = selection::all(&self.document) else {
            return;
        };
        if self.selection != Some(sel) {
            self.selection = Some(sel);
            self.band = None;
            if let Some(gfx) = self.gfx.as_ref() {
                gfx.window.request_redraw();
            }
        }
    }

    /// Puts the selection on the clipboard, as markdown or plain text.
    /// In the editor with nothing selected, the caret's line goes, the
    /// same bytes under either key since the editor shows the source.
    /// True when the clipboard took a text.
    fn copy_selection(&mut self, as_markdown: bool) -> bool {
        let Some(sel) = self.selection.filter(|s| !s.is_empty()) else {
            let Some(take) = self.caret_line() else {
                return false;
            };
            let taken = self.set_clipboard_with(take.text.clone(), None);
            self.line_clip = Some(take.text);
            return taken;
        };
        let text = if as_markdown {
            selection::markdown(&sel, &self.document)
        } else {
            selection::plain_text(&sel, &self.document)
        };
        if text.is_empty() {
            return false;
        }
        // The page copies with an HTML version beside the text, so a
        // mail client or a word processor pastes it with its
        // formatting and a terminal takes the text; the editor copies
        // the bytes it shows, text alone.
        let html =
            (!as_markdown && self.mode == edit::Mode::Read).then(|| self.selection_html(&sel));
        self.set_clipboard_with(text, html)
    }

    /// The selection as HTML in the export theme, its pictures from the
    /// image cache and its formulas painted by the layout.
    fn selection_html(&mut self, sel: &Selection) -> String {
        let settings = self.config.export_settings();
        let (theme, _) = export::resolve_theme(&theme_dirs(), &settings.theme, &self.theme);
        let mut pictures = export::html::PagePictures {
            theme: &theme,
            cfg: &self.cfg,
            fonts: &mut self.fonts,
            media: &mut self.media,
        };
        export::html::selection_html(sel, &self.document, &theme, &mut pictures)
    }

    fn set_clipboard(&mut self, text: String) {
        self.set_clipboard_with(text, None);
    }

    /// Puts the text on the clipboard, with an HTML version beside it
    /// when there is one; the receiving program picks. True when the
    /// clipboard took it.
    fn set_clipboard_with(&mut self, text: String, html: Option<String>) -> bool {
        self.line_clip = None;
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new()
                .map_err(|err| eprintln!("oryx: no clipboard: {err}"))
                .ok();
        }
        let Some(clipboard) = self.clipboard.as_mut() else {
            return false;
        };
        let result = match html {
            Some(html) => clipboard.set().html(html, Some(text)),
            None => clipboard.set_text(text),
        };
        if let Err(err) = &result {
            eprintln!("oryx: clipboard copy failed: {err}");
        }
        result.is_ok()
    }

    /// Restarts the streaming layout in place: the scroll position holds
    /// and the pass rebuilds behind it, the zoom contract. Fold toggles
    /// and reveals come through here.
    fn restart_layout(&mut self) {
        self.layout = None;
        self.band = None;
        self.request_redraw();
    }

    /// The block a `#anchor` target names, wherever it sits in the model,
    /// placed or not.
    fn anchor_block(&self, target: &str) -> Option<usize> {
        let slug = target.strip_prefix('#')?;
        self.document
            .blocks
            .iter()
            .position(|b| matches!(&b.kind, BlockKind::Heading { anchor, .. } if anchor == slug))
    }

    /// Follow the link under the cursor: anchors scroll, http links open
    /// in the system browser. A click on a summary row with no link under
    /// it toggles the row's details group.
    fn link_press(&mut self) {
        let Some(lay) = self.layout.as_ref() else {
            return;
        };
        let x = self.cursor.x as f32 - self.inset();
        let y = DocY::from(self.pointer_y()) + self.view.scroll_y;
        if let Some(block) = lay.checkbox_at(x, y) {
            self.click_checkbox(block);
            return;
        }
        let Some(target) = lay.link_at(&self.document, x, y).map(str::to_owned) else {
            if let Some(group) = lay.summary_at(&self.document, x, y) {
                self.document.toggle_details(group);
                self.restart_layout();
            }
            return;
        };
        if let Some(anchor) = lay.anchor_y(&target) {
            self.push_jump();
            self.reader_scrolls();
            let (view, page) = self.page();
            view.jump_to(&page, anchor);
            self.after_scroll();
        } else if target == help::NEXT_TIP_LINK {
            self.next_tip();
        } else if target == help::MATH_LINK {
            self.swap_help_page(markdown_math(), "Oryx math reference");
        } else if target == help::QUICK_LINK {
            self.swap_help_page(markdown_help(), "Oryx quick reference");
        } else if let Some(rest) = target.strip_prefix("book:") {
            // An internal book link: the whole model first, so a forward
            // reference resolves, then the anchor map answers.
            self.finish_parse();
            let (path, fragment) = match rest.split_once('#') {
                Some((p, f)) => (p, Some(f)),
                None => (rest, None),
            };
            if let Some(offset) = epub::resolve_target(&self.document, path, fragment) {
                self.push_jump();
                self.reader_scrolls();
                if let Some(block) = self.document.block_at_offset(offset) {
                    if self.document.reveal(block) {
                        self.restart_layout();
                    }
                }
                self.view.land_at(Place::top(offset));
                self.request_redraw();
            }
        } else if target.starts_with("http://") || target.starts_with("https://") {
            if let Err(err) = open::that_detached(&target) {
                eprintln!("oryx: cannot open {target}: {err}");
            }
        } else if let Some((path, fragment)) =
            file_link_target(&target, self.path.as_ref().and_then(|p| p.parent()))
        {
            // A relative link to a sibling file: displayable files open
            // in place, anything else goes to the system handler. A
            // fragment lands once the new document's layout reaches it.
            if load::is_text_file(&path) {
                if self.guard_unsaved(confirm::Pending::Open(path.clone(), false)) {
                    self.open_file(&path, false);
                    // The link names its place: the heading, not the
                    // place the file was left at on an earlier visit.
                    // A file that opens in its editor again has no
                    // heading to land on, and the seat of its caret
                    // stays.
                    if let Some(fragment) = fragment {
                        if self.mode == edit::Mode::Read {
                            self.view.land_at_anchor(format!("#{fragment}"));
                        }
                    }
                }
            } else if let Err(err) = open::that_detached(&path) {
                eprintln!("oryx: cannot open {}: {err}", path.display());
            }
        } else if let Some(block) = self.anchor_block(&target) {
            // The heading exists but is not placed: folded away, beyond
            // the pass, or both. Reveal opens the chain and the pending
            // target lands once the pass places it.
            self.push_jump();
            self.reader_scrolls();
            if self.document.reveal(block) {
                self.restart_layout();
            }
            self.view.land_at_anchor(target);
            self.request_redraw();
        } else if self.layout_pending() {
            // Not in the model yet either; the parse may still deliver
            // it, so the jump waits instead of doing nothing.
            self.push_jump();
            self.reader_scrolls();
            self.view.land_at_anchor(target);
        }
    }

    /// Reads what is under the pointer: the row or the icon of the
    /// sidebar, the two scrollbars, the tooltip, the button of the
    /// confirm, the row of a dialog, and the pointer's shape. Answers
    /// whether what a frame paints changed. Each frame calls it once
    /// the layout, the scroll and the sidebar's list are settled, so a
    /// change of any of them needs no call of its own.
    ///
    /// While something holds the mouse, no row, no icon and no tooltip
    /// is pointed, and the bars and the shape stay as they were.
    fn read_pointer(&mut self) -> bool {
        let (ux, uy) = self.ui_cursor();
        let at = self.pointer_in.then_some((ux, uy));
        let mut changed = self
            .confirm
            .as_mut()
            .is_some_and(|confirm| confirm.hover_at(at));
        // A dialog holds the mouse, and what is under the pointer is its
        // own. A touch points at nothing.
        let on_dialog = at.filter(|_| !self.mouse_muted());
        changed |= self
            .overlay
            .as_mut()
            .is_some_and(|overlay| overlay.point(on_dialog));
        if !self.pointer_in {
            changed |= self.sidebar.as_mut().is_some_and(Sidebar::clear_hover);
            changed |= self.page_bar.point(false, false);
            return changed | self.tooltip.take().is_some();
        }
        if !self.hover_free() {
            changed |= self.sidebar.as_mut().is_some_and(Sidebar::drop_hover);
            return changed | self.tooltip.take().is_some();
        }
        // The status bar covers the rows under it: no edge, no row of
        // the sidebar, no link and no word of the page is under the
        // pointer there.
        let barred = self.over_status_bar();
        let on_edge = !barred
            && self
                .sidebar
                .as_ref()
                .is_some_and(|side| sidebar::on_edge(side.width(), ux));
        changed |= match self.sidebar.as_mut() {
            Some(side) if !on_edge && !barred && ux < side.width() => {
                side.hover_at(ux, uy, &self.outline)
            }
            Some(side) => side.clear_hover(),
            None => false,
        };
        // The page's bar shows while the pointer is over the page, and
        // is wide while it is in the bar's strip.
        let over_page =
            !barred && !on_edge && self.sidebar.as_ref().is_none_or(|side| ux >= side.width());
        let in_strip = self
            .logical_width()
            .is_some_and(|width| ux >= width - scrollbar::STRIP_WIDTH);
        changed |= self.page_bar.point(over_page, in_strip);
        let side_tip = self
            .sidebar
            .as_ref()
            .and_then(|side| side.pointed_place())
            .map(|place| place.name().to_owned());
        let x = self.cursor.x as f32 - self.inset();
        let y = DocY::from(self.pointer_y()) + self.view.scroll_y;
        let on_toggle = self.search.is_some()
            && self
                .logical_width()
                .is_some_and(|width| search::toggle_hit(width, ux, uy));
        // Under the picture of a place the layout holds another place
        // of the page: no link and no word is read there.
        let on_page = !on_edge && !barred && !self.page_pictured();
        let hovering = on_toggle
            || (on_page
                && self.layout.as_ref().is_some_and(|l| {
                    l.link_at(&self.document, x, y).is_some()
                        || l.summary_at(&self.document, x, y).is_some()
                        || (self.mode == edit::Mode::Read && l.checkbox_at(x, y).is_some())
                }));
        let tip = on_page
            .then(|| {
                self.layout
                    .as_ref()
                    .and_then(|l| l.abbr_at(&self.document, x, y).map(str::to_owned))
            })
            .flatten();
        let tip = side_tip.or(tip);
        changed |= tip != self.tooltip;
        self.tooltip = tip;
        if hovering != self.hover_link || on_edge != self.hover_edge {
            self.hover_link = hovering;
            self.hover_edge = on_edge;
            if let Some(gfx) = self.gfx.as_ref() {
                let icon = if on_edge {
                    CursorIcon::ColResize
                } else if hovering {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                };
                gfx.window.set_cursor(icon);
            }
        }
        changed
    }

    fn scrollbar_press(&mut self) {
        let Some((thumb_y, thumb_h)) = self.thumb() else {
            return;
        };
        let (x, y) = (self.cursor.x as f32, self.pointer_y());
        let width = self
            .window_size()
            .map(|size| size.width as f32)
            .unwrap_or(0.0);
        if x < width - scrollbar::STRIP_WIDTH * self.scale {
            return;
        }
        // The hand takes the page by its scrollbar: focus mode shows
        // it in full color, as under the wheel.
        self.focus_lift();
        if y >= thumb_y && y <= thumb_y + thumb_h {
            self.drag = Some(Drag::Scrollbar(y - thumb_y));
        } else {
            // Track click: jump so the thumb centers on the cursor.
            self.drag = Some(Drag::Scrollbar(thumb_h / 2.0));
            self.drag_to(y);
        }
    }

    /// Starts a pass when the layout is missing or the content width
    /// changed, and reports whether one began. Everything that indexes the
    /// layout is dropped here, as a full relayout always did.
    fn start_pass(&mut self, avail: f32) -> bool {
        if self.layout.is_some() && (self.layout_width == avail || self.settle_at.is_some()) {
            return false;
        }
        // The layout of the old pass is still here when there is one:
        // the view reads its place in it.
        let (view, page) = self.page();
        view.pass_starts(&page);
        let (out, mut pass) = layout_begin(&self.document, &self.cfg, avail);
        pass.attach_pool(Arc::clone(&self.pool));
        // A fresh pass shapes with the model's current colors; owed
        // recolors have nothing left to patch.
        self.pending_recolor.clear();
        self.layout = Some(out);
        self.pass = Some(pass);
        // A new pass is a new document, a new width, a new size or a
        // new theme: a preview of the last one shows none of them.
        self.preview = None;
        self.page_picture = None;
        self.pass_spent = Duration::ZERO;
        self.layout_width = avail;
        self.band = None;
        // The new width obsoletes every resized image buffer.
        self.media.clear_scaled();
        self.pending_band_for = None;
        // The selection anchors on the model and survives the restart;
        // search matches do too, but their geometry is stale.
        if let Some(state) = self.search.as_mut() {
            state.stale = true;
        }
        self.occurrences_moved();
        true
    }

    /// The width a frame gives the page: the window's, less the
    /// sidebar's (`redraw`). None for a window with no size, which no
    /// frame draws.
    fn page_width(&self) -> Option<f32> {
        let size = self.window_size()?;
        if size.width == 0 || size.height == 0 {
            return None;
        }
        let inset = self.inset() as u32;
        Some(size.width.saturating_sub(inset).max(1) as f32)
    }

    /// Whether a pass exists with blocks still to place.
    fn pass_active(&self) -> bool {
        self.pass.as_ref().is_some_and(|p| !p.is_complete())
    }

    /// Whether the layout still owes places: the pass has blocks left, or
    /// the parse worker owes a document that will grow it.
    fn layout_pending(&self) -> bool {
        self.pass_active() || self.parse_pending
    }

    /// Advances the pass by one slice. A pointer gesture holds it off so
    /// selection and scrollbar dragging stay smooth; the queue resumes on
    /// release.
    fn slice(&mut self, budget: Duration) {
        if !self.pass_active() || self.drag.is_some() || self.selecting() || self.overlay_mouse {
            return;
        }
        let before = self.doc_height();
        let started = Instant::now();
        let viewport_h = self.viewport_h();
        let done = {
            let lay = self.layout.as_mut().expect("a pass has a layout");
            let pass = self.pass.as_mut().expect("a pass is running");
            pass.retain_around(self.view.scroll_y, viewport_h);
            layout_more(
                &self.document,
                &self.theme,
                &mut self.fonts,
                &mut self.media,
                &self.cfg,
                lay,
                pass,
                Some(started + budget),
            )
        };
        self.pass_spent += started.elapsed();
        if done {
            self.last_pass = self.pass_spent;
            // Matches were found against the prefix; the whole document
            // is searchable now.
            if let Some(state) = self.search.as_mut() {
                state.stale = true;
            }
            self.occurrences_moved();
        } else {
            self.request_redraw();
        }
        self.grow_band(before);
        let (view, page) = self.page_at(viewport_h);
        view.pass_sliced(&page);
        self.after_scroll();
    }

    /// Content appended below the painted band leaves its pixels valid,
    /// and only its document height has to follow. Appending into the band
    /// drops it.
    fn grow_band(&mut self, before: DocY) {
        let after = self.doc_height();
        if after == before {
            return;
        }
        match self.band.as_mut() {
            Some(band) if before < band.y_top + band.height as DocY => {
                self.band = None;
                self.pending_band_for = None;
            }
            Some(band) => band.doc_height = after,
            None => {}
        }
    }

    /// The picture of the place the view is going to, while the layout
    /// of a big code or text file cannot show the view: the pass is
    /// still measuring, and the lines at the scroll are among those it
    /// measured and dropped. A view the layout does show is left alone,
    /// whatever landing waits: the page under the picture takes the
    /// clicks and the keys, so the picture stands only where that page
    /// is empty. The one exception is a seat of the editor that waits
    /// (`row_parked`): the keys go to the caret, so the caret's place
    /// is shown over the view, and a press of the pointer brings the
    /// page back. The place shown is the landing that waits, in the
    /// order `resolve_pending` spends them, then a jump to the end that
    /// is held, then the scroll's own place; during a gesture of the
    /// pointer, the scroll's place alone, since the view follows the
    /// hand. The lines around it are laid out as a preview
    /// (`paint::preview`) and painted where the landing will put them.
    /// None in any other case: the frame is then the layout's, as it is
    /// without this function.
    fn preview_frame(&mut self, width: u32, height: u32) -> Option<Vec<u32>> {
        let found = {
            let (view, page) = self.page_at(height as f32);
            view.wanted(&page)
        };
        if found.is_none() {
            self.preview = None;
        }
        let (wanted, row, total, piece, _) = found?;
        let view_h = height as f32;
        let row_h = self.row_h();
        let doc = &self.document;
        let rows = paint::preview::rows_around(total, row, view_h, row_h);
        // The colored lines among the preview's rows: colors that
        // arrive above them change nothing in it.
        let colored = match &doc.blocks[0].kind {
            BlockKind::CodeBlock { highlights, .. } => highlights.len().clamp(rows.start, rows.end),
            _ => 0,
        };
        // A preview built by rows shows its rows whatever the piece
        // the place is in.
        let fresh = self.preview.as_ref().is_some_and(|frame| {
            frame.asked.0 == rows
                && (frame.preview.piece.is_none() || frame.asked.1 == piece)
                && frame.colored == colored
                && frame.width == width
        });
        let asked = (rows.clone(), piece.clone());
        if !fresh {
            // The rows around the place, where they are a few tens of
            // kilobytes. Rows of very long lines are not: the place is
            // then shown by the pieces around it of its own line.
            let by_rows = paint::preview::build(
                &self.document,
                &self.theme,
                &mut self.fonts,
                &mut self.media,
                &self.cfg,
                width as f32,
                rows,
            );
            let preview = match (by_rows, piece) {
                (Some(preview), _) => Some(preview),
                (None, Some(bytes)) => paint::preview::build_pieces(
                    &self.document,
                    &self.theme,
                    &mut self.fonts,
                    &mut self.media,
                    &self.cfg,
                    width as f32,
                    row,
                    bytes,
                ),
                (None, None) => None,
            };
            // A picture that cannot be built leaves none: the frame is
            // the page's, and a press is read there where the layout
            // holds the row (`View::press_reads`).
            let Some(preview) = preview else {
                self.preview = None;
                return None;
            };
            self.preview = Some(PreviewFrame {
                preview,
                asked,
                colored,
                width,
                painted: None,
                pixels: Vec::new(),
            });
        }
        let frame = self.preview.as_mut()?;
        let (lay, doc) = (&frame.preview.lay, &frame.preview.doc);
        let Some(y) = wanted_scroll(&wanted, lay, doc, view_h, row_h) else {
            frame.painted = None;
            return None;
        };
        let key = (y.to_bits(), height);
        if frame.painted != Some(key) {
            frame.pixels = paint::band_numbered(
                lay,
                doc,
                &self.theme,
                &mut self.fonts,
                &mut self.media,
                &[],
                // The page has no line numbers while its block is
                // measured, and the preview stands in for that page.
                None,
                y,
                width,
                height,
            );
            frame.painted = Some(key);
        }
        Some(frame.pixels.clone())
    }

    /// The picture of the place the view keeps on a page that is read,
    /// while a step lays the page out again and the pass has not
    /// reached that place (`View::wanted_page`): a zoom step, a step of
    /// the spacing, a new width, a font. The scroll is held inside what
    /// the pass has placed meanwhile, so the layout shows another place
    /// of the page. The blocks around the kept place are laid out as a
    /// small document, at the width the layout was made for, and
    /// painted where the landing will put them. None in any other
    /// case, and for a place no picture can be built for: the frame is
    /// then the layout's.
    fn page_frame(&mut self, width: u32, height: u32) -> Option<Vec<u32>> {
        let view_h = height as f32;
        let place = {
            let (view, page) = self.page_at(view_h);
            view.wanted_page(&page)
        };
        let Some(place) = place else {
            self.page_picture = None;
            return None;
        };
        let laid = self.layout_width;
        let fresh = self.page_picture.as_ref().is_some_and(|kept| {
            kept.place == place && kept.laid == laid && kept.width == width && kept.height == height
        });
        if !fresh {
            let order = self.pass.as_ref()?.order();
            let part = paint::preview::build_page(
                &self.document,
                &self.theme,
                &mut self.fonts,
                &mut self.media,
                &self.cfg,
                laid,
                order,
                &place,
                view_h,
            );
            let row_h = row_height(&self.document, &self.cfg);
            let pixels = part.as_ref().and_then(|part| {
                let top = Wanted::Top(place);
                let y = wanted_scroll(&top, &part.lay, &part.doc, view_h, row_h)?;
                Some(paint::band_numbered(
                    &part.lay,
                    &part.doc,
                    &self.theme,
                    &mut self.fonts,
                    &mut self.media,
                    &[],
                    None,
                    y,
                    width,
                    height,
                ))
            });
            self.page_picture = Some(PagePicture {
                place,
                laid,
                width,
                height,
                blocks: part.map(|part| part.blocks).unwrap_or_default(),
                pixels,
            });
        }
        self.page_picture.as_ref()?.pixels.clone()
    }

    /// Whether the frame shows the picture of a place of a page
    /// (`View::page_pictured`): a press and the pointer then read
    /// nothing of the layout.
    fn page_pictured(&mut self) -> bool {
        let painted = self.page_shown;
        if !painted {
            return false;
        }
        let view_h = self.shown_rows.view as f32;
        let (view, page) = self.page_at(view_h);
        view.page_pictured(&page, painted)
    }

    /// Applies a scroll position or an anchor asked for before the pass
    /// had placed it.
    fn resolve_pending(&mut self) {
        self.view.release_thumb_landing();
        self.view.release_parked_row();
        if !self.parse_pending {
            if let Some(target) = self.pending_goto.take() {
                self.go_to(target);
            }
        }
        if !self.view.waits() {
            return;
        }
        let (view, mut page) = self.page();
        view.land(&mut page);
        self.after_scroll();
    }

    /// Makes the steps of the history that waited for the measure
    /// (`View::hold_step`), once the layout is whole and what waited
    /// before them has landed. Asked by the event loop between two
    /// frames, never from inside one: a step can open another file or
    /// a folded section, which drops the layout a frame is drawing.
    /// Nothing while a question, a dialog or the path field is open:
    /// the steps wait for it to close, or a step to another file would
    /// replace the question on screen. A step that starts a measure,
    /// in another file or in a section it opened, ends the walk, and
    /// the steps after it wait for that measure: they are places of
    /// the history, which crosses files. A step that raises the
    /// unsaved-changes question ends the walk too, and the steps after
    /// it are dropped: the reader answers first.
    fn make_held_steps(&mut self) {
        let busy = self.confirm.is_some() || self.overlay.is_some() || self.path_ask.is_some();
        if self.view.steps_held == 0 || busy {
            return;
        }
        let steps = {
            let (view, page) = self.page();
            view.take_steps(&page)
        };
        let (count, forward) = (steps.map_or(0, i32::abs), steps > Some(0));
        for made in 0..count {
            if self.confirm.is_some() {
                break;
            }
            if !self.page().1.whole() {
                let left = count - made;
                self.view.steps_held = if forward { left } else { -left };
                break;
            }
            self.step_history(forward);
        }
    }

    fn redraw(&mut self) {
        // A notice raised while Oryx was starting is older than the
        // window; its hold starts with the first frame, or it would be
        // half spent before anyone could read it.
        if !std::mem::replace(&mut self.drawn_once, true) {
            if let Some(notice) = self.notice.as_mut() {
                notice.restart(Instant::now());
            }
        }
        // Frames mean interaction; idle draws nothing, so the disk
        // check rides them without ever waking the loop itself.
        self.check_disk();
        self.watch_count();
        let owner = self.key_owner();
        let live = self.follow_caret(owner);
        // A field paints its caret on the blink's lit half while it has
        // the keys; the owner says which of the bars and the dialog it is.
        // An input method's composing text shows where a caret is live,
        // so a window in the background draws no box. Its box has the
        // input method's own cursor: Oryx's caret is not drawn with it.
        let composing = live
            .and_then(|_| self.composition.shown(self.method_at()))
            .map(|shown| (shown.text.to_string(), shown.cursor));
        let composing = composing.as_ref().map(|(text, cursor)| method::Shown {
            text,
            cursor: *cursor,
        });
        let field_lit = live == Some(CaretAt::Field) && self.blink_visible && composing.is_none();
        let inset = self.inset() as u32;
        // The frame reads the window's size once and keeps it: the
        // helpers of this frame, and the events until the next one,
        // read the kept size (`window_size`).
        let Some(size) = self.gfx.as_mut().map(|g| {
            g.size = g.window.inner_size();
            g.size
        }) else {
            return;
        };
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return;
        };
        let avail_px = size.width.saturating_sub(inset).max(1);
        let avail = avail_px as f32;
        // The window's rows: a margin, the page, a margin, the status
        // bar. Each read of the view's height in this frame takes it
        // from here, and so does what is counted from the bar's top.
        let rows = self.rows(size.height);
        self.shown_rows = rows;
        let (top_px, view_px, bar_px) = (rows.margin, rows.view, rows.bar);
        let above_px = rows.above_bar();
        self.sync_gutter(avail);
        self.sync_column(avail);
        let step_waited = self.sync_measures();
        // What the page's width holds, for a dialog whose choices count
        // from it.
        let column_fits = self.overlay.is_some().then(|| self.column_fits(avail));
        self.sync_comic_viewport(view_px as f32);
        let budget = if self.start_pass(avail) {
            OPEN_SLICE
        } else {
            SLICE
        };
        // An export owns the slice while it runs; the document's own pass
        // picks up where it left off once the file is written.
        if self.export.is_some() {
            self.export_slice();
        } else {
            self.slice(budget);
        }
        self.resolve_pending();
        // A go to line that waited for the parse, or the line a file
        // was opened at, is made in `resolve_pending`. When its line
        // is in a folded section, it opens the section and drops the
        // layout: the frame lays the page out again and lands, before
        // it reads the layout below.
        if self.layout.is_none() {
            self.start_pass(avail);
            if self.export.is_none() {
                self.slice(OPEN_SLICE);
            }
            self.resolve_pending();
        }
        self.prefetch_comic();
        // An open search counts as interactive: every keystroke edits the
        // highlights, so frames paint direct and the expensive band
        // rebuild waits until the bar closes.
        let interactive =
            self.drag.is_some() || self.selecting() || self.overlay_mouse || self.search.is_some();
        // The materialized window slides to the scroll position before
        // anything reads geometry: the full band when settled, only the
        // viewport under a live gesture.
        let mut slid = false;
        {
            let (view, page) = self.page_at(view_px as f32);
            view.clamp(&page);
        }
        if let Some(lay) = self.layout.as_mut() {
            slid = window_to(
                &self.document,
                &self.theme,
                &mut self.fonts,
                &mut self.media,
                &self.cfg,
                lay,
                Some(&self.pool),
                self.view.scroll_y,
                view_px as f32,
                !interactive,
            );
            // Anything the slide, the pass or a recolor left unindexed
            // joins the y index before this frame queries it.
            lay.index_more();
            // A band painted while the pass was inside a code block
            // lacks what the layout could not give then. The block has
            // closed and the window has slid, so the band goes.
            if self.band.as_ref().is_some_and(|band| band.outdated(lay)) {
                self.band = None;
                self.pending_band_for = None;
            }
        }
        let before_search = self.view.scroll_y;
        let next_match = self.sync_search();
        self.settle_search_anchor();
        {
            let (view, page) = self.page_at(view_px as f32);
            view.settle_landing(&page);
        }
        self.after_scroll();
        // A typing edit landed under a fresh layout, or the caret moved
        // to a line the layout did not hold: snap the view to the caret
        // once its line is placed, inside the same re-window the search
        // landing uses. A landing that still waits comes first.
        if self.view.caret_snap && self.view.pending_row.is_none() {
            let (view, mut page) = self.page_at(view_px as f32);
            let paid = view.settle_caret(&mut page);
            view.caret_snap = !paid;
            let match_again = match_after_caret(&page, next_match, paid);
            self.after_scroll();
            // A replace left the caret at the replaced place, and its
            // view came after the search's. Where both fit, showing
            // the match again moves nothing.
            if match_again {
                self.scroll_match_into_view(false);
            }
        }
        // A search step that scrolled re-slides the window so this
        // frame paints the landing, not a cold viewport.
        let stepped = self.view.scroll_y != before_search;
        if stepped {
            if let Some(lay) = self.layout.as_mut() {
                window_to(
                    &self.document,
                    &self.theme,
                    &mut self.fonts,
                    &mut self.media,
                    &self.cfg,
                    lay,
                    Some(&self.pool),
                    self.view.scroll_y,
                    view_px as f32,
                    !interactive,
                );
                lay.index_more();
            }
        }
        // The match rects exist only for the blocks the layout holds when
        // they are built, so they are rebuilt when the window slid (with
        // the search open only the viewport is filled, and each slide
        // brings blocks that had none), after a search step, and when the
        // view left the band they were built over.
        let drifted = self.search.as_ref().is_some_and(|state| {
            !state.stale
                && (self.view.scroll_y - state.rects_scroll).abs() > DocY::from(self.viewport_h())
        });
        if slid || stepped || drifted {
            self.refresh_search_rects();
        }
        self.sync_occurrences(interactive);
        // The page paints at one whole pixel per frame, read once here
        // by the direct paint, the band, its slice and the caret: a
        // keystroke's direct frame and the band frame after it would
        // otherwise land a pixel apart at a fractional scroll, the
        // seat of a caret row at a fractional display scale.
        let frame_y = scroll::frame_offset(self.view.scroll_y);
        self.view.release_thumb_landing();
        self.view.release_parked_row();
        {
            let (view, page) = self.page_at(view_px as f32);
            view.show_waiting_row(&page);
        }
        // The distance a step of the spacing waited for has landed or
        // was dropped in this frame. A pass that ends asks for no
        // frame, and the step is made in the next one.
        if step_waited && !self.view.step_waits() {
            self.request_redraw();
        }
        let lines_picture = self.preview_frame(avail_px, view_px);
        let page_picture = self.page_frame(avail_px, view_px);
        let page_pictured = page_picture.is_some();
        self.page_shown = page_pictured;
        // Whether the pinned row of the sidebar has the icon of the open
        // document's folder.
        let here = self.document_dir().is_some();
        // The outline's end of the page waits for a layout still pending.
        let pending = self.layout_pending();
        let mut outline_at = None;
        if let (Some(side), Some(lay)) = (self.sidebar.as_mut(), self.layout.as_ref()) {
            side.set_here(here);
            // The outline describes the rendered page, so while the
            // source is on screen it holds the mark it had rather than
            // tracking a layout of a different model. It holds it too
            // while the picture of a place shows: the scroll is then
            // at another place of the page.
            outline_at = if self.mode == edit::Mode::Read && !page_pictured {
                outline_current(
                    &mut self.outline,
                    side,
                    lay,
                    self.view.scroll_y,
                    view_px as f32,
                    pending,
                )
            } else {
                self.outline.last_current()
            };
            side.settle(&mut self.outline, above_px as f32 / self.scale);
        }
        // The layout, the scroll and the panel's list stand: what is
        // under the pointer is read here, before anything is painted.
        self.read_pointer();
        let preview = lines_picture.or(page_picture);
        let pictured = preview.is_some();
        let thumb = self.thumb();
        // The empty space typewriter mode shows under the end of the
        // page: the band reaches that far down.
        let tail = self.page_at(view_px as f32).1.tail();
        let lay = self.layout.as_ref().expect("layout exists");
        let numbers = self.numbers_color();
        // The rows an edit or a recolor changed are painted into the
        // band, which then serves the frame as it stands. A band that
        // cannot take them is dropped, and so is one whose rows the
        // layout did not bring back: a live gesture fills the view alone.
        if !self.band_rows.is_empty() {
            let rows = std::mem::take(&mut self.band_rows);
            let reach = self.cfg.measures.tallest_line(
                self.cfg.body_size,
                self.cfg.code_size,
                self.cfg.zoom,
            );
            let (document, theme) = (&self.document, &self.theme);
            let (fonts, media) = (&mut self.fonts, &mut self.media);
            let taken = !interactive
                && self.band.as_mut().is_some_and(|band| {
                    band.width == avail_px
                        && band.height == view_px * 5
                        && rows.into_iter().all(|rows| {
                            band.patch(lay, document, theme, fonts, media, numbers, rows, reach)
                        })
                });
            if !taken {
                self.band = None;
                self.pending_band_for = None;
            }
        }
        let band_usable = self.band.as_ref().is_some_and(|b| {
            b.width == avail_px
                && b.height == view_px * 5
                && !b.needs_repaint(frame_y, view_px as f32)
        });
        // The selection's boxes for a frame that paints, on the lines a
        // band can cover: it starts at most four views above the view,
        // at the document's end, and ends at most five below its top.
        // A run is found by its own height and boxed at its line's, so
        // the runs are read a tallest line further, in a window of a
        // few pixels too.
        let view_h = view_px as f32;
        let reach = view_h.max(self.cfg.measures.tallest_line(
            self.cfg.body_size,
            self.cfg.code_size,
            self.cfg.zoom,
        ));
        let mut highlight: Vec<DecoRect> = match &self.selection {
            Some(sel) if !band_usable => selection::rects_between(
                sel,
                lay,
                &self.document,
                &mut self.fonts,
                frame_y - 4.0 * DocY::from(view_h),
                frame_y + 5.0 * DocY::from(view_h),
                reach,
            )
            .into_iter()
            .map(|(x, y, w, h)| DecoRect::fill(x, y, w, DocY::from(h), self.theme.ui.selection_bg))
            .collect(),
            _ => Vec::new(),
        };
        if let Some(state) = self.search.as_ref() {
            for (current, (x, y, w, h)) in selection::match_boxes(&state.rects, state.current) {
                let color = if current {
                    self.theme.ui.search_current_bg
                } else {
                    self.theme.ui.search_match_bg
                };
                highlight.push(DecoRect::fill(x, y, w, DocY::from(h), color));
            }
        }
        if let Some(found) = self.occurrences.as_ref() {
            let color = self.theme.ui.search_match_bg;
            highlight.extend(
                found
                    .rects
                    .iter()
                    .map(|&(x, y, w, h)| DecoRect::fill(x, y, w, DocY::from(h), color)),
            );
        }

        let size_tag = (size.width, view_px);
        let mut direct: Option<Vec<u32>> = None;
        if !band_usable {
            let build_now = !interactive && self.pending_band_for == Some(size_tag);
            if build_now {
                self.band = Some(BandCache::repaint(
                    lay,
                    &self.document,
                    &self.theme,
                    &mut self.fonts,
                    &mut self.media,
                    &highlight,
                    numbers,
                    frame_y,
                    avail_px,
                    view_px,
                    tail,
                ));
                self.pending_band_for = None;
            } else {
                direct = Some(paint::band_numbered(
                    lay,
                    &self.document,
                    &self.theme,
                    &mut self.fonts,
                    &mut self.media,
                    &highlight,
                    numbers,
                    frame_y,
                    avail_px,
                    view_px,
                ));
                self.pending_band_for = (!interactive).then_some(size_tag);
            }
        }
        // While a big file is measured, or a big page laid out again,
        // the place the view is going to is shown before the layout
        // can show it.
        if preview.is_some() {
            direct = preview;
        }
        let view: &[u32] = match &direct {
            Some(pixels) => pixels,
            None => self
                .band
                .as_ref()
                .expect("band exists")
                .view(frame_y, view_px),
        };
        // Focus mode: the rows of the view that stay in full color,
        // around the caret's row. The copy of the page below dims the
        // others. None in any other frame, whose copy is the one of a
        // window with the mode off.
        let frame = focus::Frame {
            on: self.config.focus_mode,
            editing: self.mode == edit::Mode::Edit,
            lifted: self.focus_lifted,
            searching: self.search.is_some(),
            pictured,
        };
        let selected = frame
            .dims()
            .then(|| self.selection_source_range())
            .flatten();
        // The caret's row is read once for such a frame: the band is
        // counted from it, and the caret's bar is drawn from it below.
        let focus_caret = focus::caret_row(frame, self.caret, lay, &self.document, &mut self.fonts);
        let lit = focus::lit_rows(
            self.config.focus_lines,
            focus_caret,
            selected,
            lay,
            &self.document,
            &mut self.fonts,
            frame_y,
            view_px,
        );

        // The busy sign, read before the frame borrows the graphics and
        // after its slice: a pass that ended in this frame shows no sign.
        let working = self.work().any();
        let now = Instant::now();
        self.busy.note(working, now);
        let busy = self.busy.shows(now);
        self.busy_shown = busy;
        let bar_facts = (bar_px > 0).then(|| self.bar_facts());
        let bar_path = self
            .path
            .as_deref()
            .filter(|_| bar_px > 0 && self.help_stash.is_none())
            .map(|path| statusbar::home_short(path, home_folder()));
        let Some(gfx) = self.gfx.as_mut() else {
            return;
        };
        // A frame that cannot reach the display is the display gone,
        // not a bug to stop on: the loop leaves at its next turn.
        if let Err(err) = gfx.surface.resize(width, height) {
            self.display_lost = Some(root_cause(&err));
            return;
        }
        let mut buffer = match gfx.surface.buffer_mut() {
            Ok(buffer) => buffer,
            Err(err) => {
                self.display_lost = Some(root_cause(&err));
                return;
            }
        };
        // The page begins under the margin above it: its copy, the
        // number strip, the scrollbar and the caret are drawn on the
        // frame from that row, each for the page's rows alone.
        let page_at = (top_px * size.width) as usize;
        {
            let page = &mut buffer[page_at..];
            if let Some(lit) = lit {
                // Focus mode: the same copy, the rows outside the lit
                // ones mixed with the page's color on their way.
                let paper = paint::paper(&self.document, &self.theme);
                focus::copy(
                    page,
                    size.width as usize,
                    inset as usize,
                    view,
                    avail_px as usize,
                    lit,
                    oryx::paint::pixel(paper.r, paper.g, paper.b),
                    focus::KEEP,
                );
            } else if inset == 0 {
                let len = view.len().min(page.len());
                page[..len].copy_from_slice(&view[..len]);
            } else {
                // The band is narrower than the window: copy it row by
                // row at the sidebar offset.
                let bw = avail_px as usize;
                let stride = size.width as usize;
                for row in 0..view_px as usize {
                    let src = row * bw;
                    let dst = row * stride + inset as usize;
                    if src + bw > view.len() || dst + bw > page.len() {
                        break;
                    }
                    page[dst..dst + bw].copy_from_slice(&view[src..src + bw]);
                }
            }
        }
        // The two margins and the status bar's rows, in the page's
        // color and on whole pixels, across the window. The sidebar is
        // composited over the margins further down, and the bar over
        // its rows, its top on a fraction of a pixel at some scales.
        {
            let paper = paint::paper(&self.document, &self.theme);
            let value = oryx::paint::pixel(paper.r, paper.g, paper.b);
            let stride = size.width as usize;
            let under = (top_px + view_px) as usize;
            for row in (0..top_px as usize).chain(under..size.height as usize) {
                if let Some(cells) = buffer.get_mut(row * stride..(row + 1) * stride) {
                    cells.fill(value);
                }
            }
        }
        // The caret's line shows its number in a box, so it is found at
        // a glance: that line's stretch of the margin is painted again
        // over the band.
        if self.mode == edit::Mode::Edit && numbers.is_some() {
            let line =
                self.caret.and_then(
                    |caret| match self.document.blocks.first().map(|b| &b.kind) {
                        Some(BlockKind::CodeBlock { lines, .. }) => {
                            lines.row_at(&self.document.source, caret.offset)
                        }
                        _ => None,
                    },
                );
            let paper = paint::paper(&self.document, &self.theme);
            let ink = paint::gutter::box_ink(&self.theme, paper);
            let strip = line.and_then(|line| {
                paint::gutter::strip(&mut self.fonts, lay, &self.document, 0, line, paper, ink)
            });
            if let Some(strip) = strip {
                draw_strip(
                    &mut buffer[page_at..],
                    size.width,
                    view_px,
                    inset,
                    frame_y,
                    &strip,
                );
            }
        }
        if let Some(asked) = self.page_scroll_asked.take() {
            if self.view.scroll_y != asked {
                self.page_bar.scrolled(Instant::now());
            }
        }
        let held = matches!(self.drag, Some(Drag::Scrollbar(_)));
        if let Some(thumb) = thumb.filter(|_| self.page_bar.shown(held, Instant::now())) {
            scrollbar::draw(
                &mut buffer[page_at..],
                size.width,
                view_px,
                thumb,
                self.theme.ui.scrollbar_hover,
                self.scale,
                self.page_bar.wide(held),
            );
        }
        // The editing cue: a hairline in the selection role along the
        // document's top edge, the title's mode word visible in the
        // canvas, fullscreen included.
        if self.mode == edit::Mode::Edit {
            let color = self.theme.ui.selection_bg;
            let value = oryx::paint::pixel(color.r, color.g, color.b);
            let h = (self.scale as u32).max(1).min(view_px);
            for y in 0..h {
                let row = (y * size.width) as usize;
                for x in inset as usize..size.width as usize {
                    buffer[row + x] = value;
                }
            }
        }
        // The caret is placed on the lit half of its blink, and on
        // the other half too while the input method is on or a
        // composing text shows: the system opens its candidates beside
        // the caret, and the box is drawn at it.
        self.text_caret = None;
        let mut composing_at = None;
        let placed = self.blink_visible || self.input_method_on || composing.is_some();
        if live == Some(CaretAt::Text) && placed {
            if let Some(c) = self.caret {
                // A frame of focus mode has read the row of this caret.
                let read = focus_caret.map(|(_, at)| at);
                let at = read.or_else(|| c.geometry(lay, &self.document, &mut self.fonts));
                if let Some(b) = at {
                    let (w, h) = (size.width, view_px);
                    // The bar is counted from the page's first row, and
                    // the input method reads it in the window.
                    let bar = caret_bar(w, h, inset, frame_y, self.scale, b);
                    self.text_caret = Some(method::Area {
                        y: bar.y + top_px as i32,
                        ..bar
                    });
                    if composing.is_some() {
                        composing_at = Some((c, b));
                    } else if self.blink_visible {
                        draw_caret(
                            &mut buffer[page_at..],
                            size.width,
                            view_px,
                            inset,
                            frame_y,
                            self.scale,
                            b,
                            self.theme.text.body,
                        );
                    }
                }
            }
        }
        // The composing text in the editor, over the page and under
        // the panels. It borrows the notices' canvas.
        if let (Some(shown), Some((c, b))) = (composing, composing_at) {
            let fits = self
                .notice_canvas
                .as_ref()
                .is_some_and(|(p, _)| p.width() == size.width && p.height() == size.height);
            if !fits {
                self.notice_canvas =
                    tiny_skia::Pixmap::new(size.width, size.height).map(|pixmap| (pixmap, None));
            }
            if let Some((canvas, stale)) = self.notice_canvas.as_mut() {
                let face = c.face(lay, &self.document);
                let gutter = self.cfg.gutter;
                let mut spot = compose_spot(
                    size.width,
                    inset,
                    frame_y,
                    self.scale,
                    gutter,
                    b,
                    face,
                    &self.theme,
                );
                // The spot is counted from the page's first row, and
                // the canvas is the window's.
                let top = top_px as f32 / self.scale;
                spot.top += top;
                spot.text_top += top;
                let mut painter = Painter::new(canvas, &mut self.fonts, stale.take(), self.scale);
                compose::draw(&mut painter, shown, spot);
                painter.composite(&mut buffer, size.width);
                *stale = painter.dirty();
            }
        }
        // While editing the caret owns every bare key, so the panel's
        // live marks stay dimmed whatever the recorded owner; the
        // ownership machine is a read-mode concept.
        let owns_keys = self.key_pane == KeyPane::Sidebar && self.mode == edit::Mode::Read;
        if let Some(side) = self.sidebar.as_mut() {
            let fits = self
                .sidebar_canvas
                .as_ref()
                .is_some_and(|kept| kept.fits(size.width, size.height));
            if !fits {
                self.sidebar_canvas = sidebar::Kept::new(size.width, size.height);
            }
            if let Some(kept) = self.sidebar_canvas.as_mut() {
                let scene = side.scene(
                    &self.theme,
                    &mut self.outline,
                    outline_at,
                    owns_keys,
                    above_px as f32 / self.scale,
                    Instant::now(),
                );
                kept.show(scene, &mut self.fonts, self.scale, &mut buffer, size.width);
            }
        }
        if let Some(state) = self.search.as_mut() {
            let fits = self
                .search_canvas
                .as_ref()
                .is_some_and(|(p, _)| p.width() == size.width && p.height() == size.height);
            if !fits {
                self.search_canvas =
                    tiny_skia::Pixmap::new(size.width, size.height).map(|pixmap| (pixmap, None));
            }
            if let Some((canvas, stale)) = self.search_canvas.as_mut() {
                let mut painter = Painter::new(canvas, &mut self.fonts, stale.take(), self.scale);
                search::draw_bar(
                    &mut painter,
                    &self.theme,
                    state,
                    size.width as f32 / self.scale,
                    field_lit && owner == KeyOwner::Search,
                    composing.filter(|_| owner == KeyOwner::Search),
                );
                painter.composite(&mut buffer, size.width);
                *stale = painter.dirty();
            }
        }
        // The go to line field borrows the search bar's canvas: the
        // two are never open together and stand in the same corner.
        if let Some(state) = self.goto.as_mut() {
            let fits = self
                .search_canvas
                .as_ref()
                .is_some_and(|(p, _)| p.width() == size.width && p.height() == size.height);
            if !fits {
                self.search_canvas =
                    tiny_skia::Pixmap::new(size.width, size.height).map(|pixmap| (pixmap, None));
            }
            if let Some((canvas, stale)) = self.search_canvas.as_mut() {
                let mut painter = Painter::new(canvas, &mut self.fonts, stale.take(), self.scale);
                goto::draw_bar(
                    &mut painter,
                    &self.theme,
                    state,
                    size.width as f32 / self.scale,
                    field_lit && owner == KeyOwner::GoTo,
                );
                painter.composite(&mut buffer, size.width);
                *stale = painter.dirty();
            }
        }
        // The path field borrows the same canvas, for the same reason.
        if let Some(state) = self.path_ask.as_mut() {
            let fits = self
                .search_canvas
                .as_ref()
                .is_some_and(|(p, _)| p.width() == size.width && p.height() == size.height);
            if !fits {
                self.search_canvas =
                    tiny_skia::Pixmap::new(size.width, size.height).map(|pixmap| (pixmap, None));
            }
            if let Some((canvas, stale)) = self.search_canvas.as_mut() {
                let mut painter = Painter::new(canvas, &mut self.fonts, stale.take(), self.scale);
                pathfield::draw_bar(
                    &mut painter,
                    &self.theme,
                    state,
                    size.width as f32 / self.scale,
                    field_lit && owner == KeyOwner::Path,
                    composing.filter(|_| owner == KeyOwner::Path),
                );
                painter.composite(&mut buffer, size.width);
                *stale = painter.dirty();
            }
        }
        // The status bar, across the window. With the bar off the busy
        // sign alone is in the corner, where a notice takes its place
        // for its two seconds.
        let noticed = self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.shown(Instant::now()));
        if bar_facts.is_some() || (!noticed && busy) {
            let fits = self
                .notice_canvas
                .as_ref()
                .is_some_and(|(p, _)| p.width() == size.width && p.height() == size.height);
            if !fits {
                self.notice_canvas =
                    tiny_skia::Pixmap::new(size.width, size.height).map(|pixmap| (pixmap, None));
            }
            if let Some((canvas, stale)) = self.notice_canvas.as_mut() {
                let mut painter = Painter::new(canvas, &mut self.fonts, stale.take(), self.scale);
                match bar_facts {
                    Some(facts) => {
                        let facts = statusbar::Facts {
                            path: bar_path.as_deref().unwrap_or(""),
                            count: self.count_line.as_deref(),
                            busy,
                            ..facts
                        };
                        let row = (
                            0.0,
                            above_px as f32 / self.scale,
                            size.width as f32 / self.scale,
                        );
                        statusbar::draw(
                            &mut painter,
                            &self.theme,
                            &mut self.bar,
                            &facts,
                            row,
                            paint::paper(&self.document, &self.theme),
                            self.scale,
                        );
                    }
                    None => wordcount::draw(
                        &mut painter,
                        &self.theme,
                        self.bar.icons(),
                        paint::paper(&self.document, &self.theme),
                        size.width as f32 / self.scale,
                        size.height as f32 / self.scale,
                        self.scale,
                    ),
                }
                painter.composite(&mut buffer, size.width);
                *stale = painter.dirty();
            }
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.shown(Instant::now()))
        {
            let fits = self
                .notice_canvas
                .as_ref()
                .is_some_and(|(p, _)| p.width() == size.width && p.height() == size.height);
            if !fits {
                self.notice_canvas =
                    tiny_skia::Pixmap::new(size.width, size.height).map(|pixmap| (pixmap, None));
            }
            if let (Some((canvas, stale)), Some(n)) =
                (self.notice_canvas.as_mut(), self.notice.as_ref())
            {
                let mut painter = Painter::new(canvas, &mut self.fonts, stale.take(), self.scale);
                notice::draw(
                    &mut painter,
                    &self.theme,
                    n.kind(),
                    n.text(),
                    size.width as f32 / self.scale,
                    above_px as f32 / self.scale,
                );
                painter.composite(&mut buffer, size.width);
                *stale = painter.dirty();
            }
        }
        if let Some(text) = self.tooltip.as_deref() {
            let fits = self
                .notice_canvas
                .as_ref()
                .is_some_and(|(p, _)| p.width() == size.width && p.height() == size.height);
            if !fits {
                self.notice_canvas =
                    tiny_skia::Pixmap::new(size.width, size.height).map(|pixmap| (pixmap, None));
            }
            if let Some((canvas, stale)) = self.notice_canvas.as_mut() {
                let mut painter = Painter::new(canvas, &mut self.fonts, stale.take(), self.scale);
                let (cx, cy) = (
                    self.cursor.x as f32 / self.scale,
                    self.cursor.y as f32 / self.scale,
                );
                tooltip::draw(
                    &mut painter,
                    &self.theme,
                    text,
                    cx,
                    cy,
                    size.width as f32 / self.scale,
                    size.height as f32 / self.scale,
                );
                painter.composite(&mut buffer, size.width);
                *stale = painter.dirty();
            }
        }
        if self.confirm.is_some() {
            let fits = self
                .notice_canvas
                .as_ref()
                .is_some_and(|(p, _)| p.width() == size.width && p.height() == size.height);
            if !fits {
                self.notice_canvas =
                    tiny_skia::Pixmap::new(size.width, size.height).map(|pixmap| (pixmap, None));
            }
            if let Some((canvas, stale)) = self.notice_canvas.as_mut() {
                let mut painter = Painter::new(canvas, &mut self.fonts, stale.take(), self.scale);
                if let Some(confirm) = self.confirm.as_mut() {
                    confirm.draw(
                        &mut painter,
                        &self.theme,
                        size.width as f32 / self.scale,
                        size.height as f32 / self.scale,
                    );
                }
                painter.composite(&mut buffer, size.width);
                *stale = painter.dirty();
            }
        }
        if let Some(overlay) = self.overlay.as_mut() {
            if let Some(chars) = column_fits {
                overlay.column_fits(chars);
            }
            let fits = self
                .overlay_canvas
                .as_ref()
                .is_some_and(|(p, _)| p.width() == size.width && p.height() == size.height);
            if !fits {
                self.overlay_canvas =
                    tiny_skia::Pixmap::new(size.width, size.height).map(|pixmap| (pixmap, None));
            }
            if let Some((canvas, stale)) = self.overlay_canvas.as_mut() {
                let mut painter = Painter::new(canvas, &mut self.fonts, stale.take(), self.scale);
                overlay.draw(
                    &mut painter,
                    &self.theme,
                    field_lit && matches!(owner, KeyOwner::Dialog { .. }),
                );
                // The dialog's text field, painted just above, says
                // where its box goes.
                let in_field = owner == (KeyOwner::Dialog { field: true });
                if let Some(shown) = composing.filter(|_| in_field) {
                    if let Some(spot) = overlay.compose_spot(&self.theme) {
                        compose::draw(&mut painter, shown, spot);
                    }
                }
                painter.composite(&mut buffer, size.width);
                *stale = painter.dirty();
            }
        }
        if let Err(err) = buffer.present() {
            self.display_lost = Some(root_cause(&err));
            return;
        }
        // A direct frame leaves the band stale: build it in a follow-up
        // frame so the visible one stayed cheap. Skipped during drags.
        if direct.is_some() && self.pending_band_for.is_some() {
            gfx.window.request_redraw();
        }
    }
}

impl ApplicationHandler for App {
    /// A relayout deferred by a live resize waits for the size to hold
    /// still, and the timer is the only thing that wakes an idle loop.
    /// The wake is rebuilt at every pass from the timers still running:
    /// one that stopped, the caret's blink on leaving the editor, leaves
    /// nothing behind.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.display_lost.is_some() {
            event_loop.exit();
            return;
        }
        // The frame of the batch took the note of a scroll the reader
        // asked for. A note left is a scroll that moved nothing and
        // asked for no frame: a later frame drawn for another change
        // would read it and show the bar. The held steps, the fling and
        // the edge's scroll below write notes of their own.
        self.page_scroll_asked = None;
        self.make_held_steps();
        let mut wake = Wake::default();
        // A scrollbar shown for a scroll goes `scrollbar::STAYS` after
        // it, in a frame of its own.
        let now = Instant::now();
        let held = matches!(self.drag, Some(Drag::Scrollbar(_)));
        let mut bar_went = self.page_bar.end(held, now);
        if let Some(at) = self.page_bar.hides_at() {
            wake.by(at);
        }
        if let Some(side) = self.sidebar.as_mut() {
            bar_went |= side.end_bar_time(now);
            if let Some(at) = side.bar_hides_at() {
                wake.by(at);
            }
        }
        if let Some(overlay) = self.overlay.as_mut() {
            bar_went |= overlay.end_bar_time(now);
            if let Some(at) = overlay.bar_hides_at() {
                wake.by(at);
            }
        }
        if bar_went {
            self.request_redraw();
        }
        // The end of a touch draws no frame, and the mouse is read again
        // from there.
        if let Some(until) = self.mute_mouse_until {
            if now < until {
                wake.by(until);
            } else {
                self.mute_mouse_until = None;
                self.point();
            }
        }
        if !self.pending_recolor.is_empty() {
            let due = self.last_recolor + RECOLOR_WAVE;
            if Instant::now() >= due {
                self.flush_recolor();
            } else {
                wake.by(due);
            }
        }
        if let Some(at) = self.settle_at {
            if Instant::now() < at {
                wake.by(at);
            } else {
                self.settle_at = None;
                if scroll::relayout_after_resize(self.layout_width, self.page_width()) {
                    self.keep_view();
                    self.layout = None;
                    self.pass = None;
                }
                self.request_redraw();
            }
        }
        if let Some(at) = self.rehighlight_at {
            if Instant::now() >= at {
                self.rehighlight_at = None;
                self.rehighlight_edited();
            } else {
                wake.by(at);
            }
        }
        if let Some(at) = self.occurrences_at {
            if Instant::now() >= at {
                self.occurrences_at = None;
                self.light_selection();
            } else {
                wake.by(at);
            }
        }
        self.settle_composition();
        self.sync_input_method();
        self.sync_caret_area();
        let blinking = match self.caret_now() {
            Some(CaretAt::Text) => self.caret.is_some(),
            Some(CaretAt::Field) => true,
            None => false,
        };
        if blinking {
            let now = Instant::now();
            if now >= self.blink_flip {
                self.blink_visible = !self.blink_visible;
                self.blink_flip = now + CARET_BLINK;
                self.request_redraw();
            }
            wake.by(self.blink_flip);
        }
        if let Some(notice) = self.notice.as_ref() {
            if notice.shown(Instant::now()) {
                wake.by(notice.ends());
            } else {
                self.notice = None;
                self.request_redraw();
            }
        }
        if let Some(at) = self.count_at {
            if Instant::now() >= at {
                self.count_at = None;
                self.recount();
            } else {
                wake.by(at);
            }
        }
        // The pause save. While it stands back, its deadline is kept
        // without a wake and taken at the first pass after.
        if !self.autosave_waits() {
            if self.pause_save.take_due(Instant::now()) {
                self.autosave();
            } else if let Some(at) = self.pause_save.wake() {
                wake.by(at);
            }
        }
        // The note's copy; behind the help page its deadline is kept.
        if self.help_stash.is_none() {
            if self.note_copy.take_due(Instant::now()) {
                self.copy_note();
            } else if let Some(at) = self.note_copy.wake() {
                wake.by(at);
            }
        }
        self.maybe_speculate();
        self.ask_caret_seam();
        self.step_fling(&mut wake);
        self.step_edge_scroll(&mut wake);
        // The busy sign: one frame when its answer changes, and a
        // wake while work runs, since the end of the coloring sends no
        // sure one.
        let now = Instant::now();
        self.busy.note(self.work().any(), now);
        let busy = self.busy.shows(now);
        if busy != self.busy_shown {
            self.busy_shown = busy;
            self.request_redraw();
        }
        if let Some(at) = self.busy.wake(now) {
            wake.by(at);
        }
        event_loop.set_control_flow(wake.control_flow());
    }

    /// A background fetch, parse delivery or highlight chunk landed: fold
    /// it in. Fetches relayout; highlights only recolor. The parse lands
    /// first so a stale highlight generation dies before it recolors.
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: ()) {
        #[cfg(target_os = "linux")]
        {
            let dropped = self.drops.as_ref().map(|d| d.take()).unwrap_or_default();
            for path in dropped {
                self.drop_path(&path);
            }
        }
        match self.media.drain_remote() {
            images::Folded::Relayout => {
                // A picture that arrives takes its size, and the page
                // above the view grows with it: the view keeps its
                // place, or the text would move under the reader.
                self.keep_view();
                self.layout = None;
                self.band = None;
                self.request_redraw();
            }
            images::Folded::Repaint => {
                self.band = None;
                self.page_picture = None;
                self.request_redraw();
            }
            images::Folded::Nothing => {}
        }
        self.fold_parse();
        self.fold_highlights();
        self.fold_count();
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        // X11 and Windows take the icon here; Wayland resolves it from the
        // desktop entry matching the app_id instead.
        let icon = winit::window::Icon::from_rgba(ICON_64.to_vec(), 64, 64).ok();
        let mut attributes = Window::default_attributes()
            .with_title(window_title(
                self.document.title.as_deref(),
                self.path.as_deref(),
                false,
                false,
            ))
            .with_window_icon(icon);
        // Reopen as last closed: size, position when it still lands on a
        // monitor, and the maximized state on top so unmaximizing falls
        // back to the floating geometry. Wayland ignores the position.
        if let Some(win) = self.config.window.filter(|w| w.width > 0 && w.height > 0) {
            attributes = attributes.with_inner_size(PhysicalSize::new(win.width, win.height));
            let monitors: Vec<(i32, i32, u32, u32)> = event_loop
                .available_monitors()
                .map(|m| {
                    (
                        m.position().x,
                        m.position().y,
                        m.size().width,
                        m.size().height,
                    )
                })
                .collect();
            if let Some((x, y)) = win.position_on(&monitors) {
                attributes = attributes.with_position(PhysicalPosition::new(x, y));
            }
            attributes = attributes.with_maximized(win.maximized);
        }
        if let Some((x, y)) = self.beside {
            attributes = attributes
                .with_position(PhysicalPosition::new(x, y))
                .with_maximized(false);
        }
        // Wayland compositors resolve the window icon from a desktop entry
        // matching this app_id; the same call sets WM_CLASS on X11.
        #[cfg(target_os = "linux")]
        let attributes = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attributes.with_name(oryx::platform::register::APP_ID, "oryx")
        };
        let window = Arc::new(
            event_loop
                .create_window(attributes)
                .expect("window creation failed"),
        );
        let context = softbuffer::Context::new(window.clone()).expect("display context failed");
        let surface =
            softbuffer::Surface::new(&context, window.clone()).expect("surface creation failed");
        let scale = window.scale_factor() as f32;
        #[cfg(target_os = "linux")]
        {
            self.drops = wayland_drops(&window, self.waker.clone());
        }
        self.caret_point = takes_a_point(&window);
        let size = window.inner_size();
        self.gfx = Some(Gfx {
            window,
            surface,
            size,
        });
        self.input_method_on = false;
        self.caret_sent.forget();
        self.rescale(scale);
        // The panel comes back the way it was left, at its saved width.
        if self.config.sidebar_open {
            self.open_sidebar(true);
        }
        // The launch file was read before there was a window and never
        // went through `open_file`; its rule for a file with nothing to
        // read applies here, after the sidebar, which would keep the keys.
        if let Some(path) = self.path.clone() {
            if edit::opens_in_editor(load::detect(&path), self.lossy, &self.document.source) {
                self.enter_edit();
            }
        }
        // The window of a recovery takes its note over. Any other first
        // window asks about the notes an earlier Oryx left behind; a
        // second window of a running Oryx (`--beside`) is no new
        // session and asks nothing.
        if let Some(folder) = self.recover_at_start.take() {
            match notes::adopt(&folder) {
                Some(leftover) => self.recover_here(leftover),
                None => self.show_notice(Failed, "The note could not be recovered"),
            }
        } else if !self.second {
            self.offer_leftovers();
        }
        if let Some((bytes, kind)) = self.piped_at_start.take() {
            self.open_piped(&bytes, kind.as_deref());
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if self.input_log.is_some() {
            self.log_input(&event);
        }
        self.settle_composition();
        match event {
            WindowEvent::CloseRequested => {
                if self.guard_unsaved(confirm::Pending::Quit) {
                    self.quit(event_loop);
                }
            }
            WindowEvent::Focused(true) => {
                self.focused = true;
                self.wake_caret();
                self.request_redraw();
                // Coming back to the window is when an external change
                // is most likely to have landed.
                self.disk_check_at = Instant::now();
                self.check_disk();
            }
            WindowEvent::Focused(false) => {
                // The caret goes with the focus, as in a native text box.
                // The button's release goes elsewhere too, and so do
                // the releases of the keys that are down.
                self.focused = false;
                self.held.clear();
                self.drop_composition();
                self.left_held = false;
                self.drop_grab();
                self.request_redraw();
                self.flush_note_copy();
                if self.config.save_on_focus_loss {
                    self.autosave();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::Ime(event) => self.method_event(&event, event_loop),
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } if event.state == ElementState::Pressed => {
                // The keycap, the key's own character with no modifier,
                // is what a chord with Option is matched by on a Mac.
                let keycap = event.key_without_modifiers();
                let KeyEvent {
                    logical_key,
                    physical_key,
                    repeat,
                    ..
                } = event;
                let owner = self.key_owner();
                let at = route::HeldAt {
                    owner,
                    mode: self.mode,
                    help: self.help_stash.is_some(),
                };
                let gate = method::gate(
                    &mut self.held,
                    self.config.input_method,
                    &logical_key,
                    physical_key,
                    at,
                    repeat,
                    is_synthetic,
                );
                // With the setting on, a key the system's input method
                // uses arrives as `Process` on Windows, a shortcut
                // included: it is the input method's.
                if gate == Gate::Method {
                    return;
                }
                self.fling = None;
                // What is not a keystroke stops here: a synthetic
                // press, and a repeat of a key that was pressed under
                // another owner of the keys.
                if gate == Gate::Stale {
                    return;
                }
                // On a layout that types another script, a chord is
                // matched with the Latin letter of the key's place, and
                // so is a dialog's answer. A bare press keeps its
                // character, which a field types, and so does a press
                // with Ctrl and Alt both held, an AltGr character on
                // Windows.
                let latin = keymap::latin_key(&logical_key, physical_key);
                let ctrl = chord_key(self.modifiers);
                let shift = self.modifiers.shift_key();
                let alt = self.modifiers.alt_key();
                let resolved = keymap::command(
                    keymap::Press {
                        typed: &logical_key,
                        keycap: &keycap,
                        code: physical_key,
                        ctrl,
                        shift,
                        alt,
                    },
                    owner,
                );
                // A command with no receiver in what has the keys
                // claims nothing (`Command::live`).
                let route::Keys {
                    alt,
                    key,
                    panel_key,
                } = route::keys(
                    &logical_key,
                    &latin,
                    ctrl,
                    alt,
                    resolved.is_some(),
                    cfg!(target_os = "macos"),
                );
                let editing = self.mode == edit::Mode::Edit;
                let reader = route::first(owner, editing, repeat, resolved);
                let taken = match reader {
                    First::Nobody => return,
                    First::Question => {
                        self.confirm_key(&latin, event_loop);
                        return;
                    }
                    First::Toggle(cmd) => {
                        self.run_command(cmd, event_loop);
                        true
                    }
                    First::Dialog => {
                        let overlay = self.overlay.as_mut().expect("overlay open");
                        let result = overlay.key(panel_key, ctrl, shift);
                        self.overlay_result(result);
                        true
                    }
                    First::Field(Field::Path) => {
                        self.path_key(key, ctrl, shift, alt, repeat, event_loop)
                    }
                    First::Field(Field::GoTo) => self.goto_key(key, ctrl, shift, alt),
                    First::Field(Field::Search) => self.search_key(key, ctrl, shift, alt),
                    First::Editor => self.edit_key(key, ctrl, shift, alt),
                    First::Page => false,
                };
                if !taken {
                    // A key function that leaves a press has changed
                    // nothing, so the rest goes by the owner read
                    // before it.
                    debug_assert_eq!(self.key_owner(), owner);
                    let enter = matches!(logical_key, Key::Named(NamedKey::Enter));
                    match route::after(reader, resolved, self.sidebar_owns_keys(), ctrl, enter) {
                        After::Nothing => {}
                        After::Command(cmd) => self.run_command(cmd, event_loop),
                        After::SidebarMove(by) => self.sidebar_move(by),
                        After::OpenBeside => self.open_selected_beside(),
                        After::SidebarEnter => {
                            let outline_tab = self
                                .sidebar
                                .as_ref()
                                .is_some_and(|s| s.tab() == sidebar::Tab::Outline);
                            if outline_tab {
                                if let Some(block) = self.outline.selected_block() {
                                    self.jump_to_heading(block);
                                }
                            } else {
                                self.sidebar_action(|side| side.enter());
                            }
                            // Activation keeps the keys: the table says
                            // Enter holds, so arrow-and-enter stepping
                            // stays a flow.
                            self.move_ownership(PaneAct::Enter);
                        }
                    }
                }
                self.wake_field_caret();
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Released => {
                self.held.release(event.physical_key);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.fling = None;
                if self.confirm.is_some() {
                    return;
                }
                // With the chord key held the wheel zooms, one step per
                // notch, wheel up zooming in; a touchpad's pixel deltas
                // count a notch per three lines, the distance a notch
                // scrolls. A comic steps its fits the way the keys do.
                if chord_key(self.modifiers) && self.overlay.is_none() {
                    let notches = match delta {
                        MouseScrollDelta::LineDelta(_, lines) => lines,
                        MouseScrollDelta::PixelDelta(p) => p.y as f32 / (3.0 * self.line_step()),
                    };
                    let steps = wheel_notches(&mut self.wheel_zoom, notches);
                    let command = if steps > 0 {
                        Command::ZoomIn
                    } else {
                        Command::ZoomOut
                    };
                    for _ in 0..steps.abs() {
                        self.run_command(command, event_loop);
                    }
                    return;
                }
                self.wheel_zoom = 0.0;
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, lines) => -lines,
                    MouseScrollDelta::PixelDelta(p) => -p.y as f32 / self.line_step(),
                };
                let on_sidebar = self.sidebar.is_some() && (self.cursor.x as f32) < self.inset();
                match pan_target(self.overlay.is_some(), self.over_status_bar(), on_sidebar) {
                    PanTarget::Overlay => {
                        if let Some(overlay) = self.overlay.as_mut() {
                            let result = overlay.scroll(lines);
                            self.overlay_result(result);
                        }
                    }
                    PanTarget::Nothing => {}
                    PanTarget::Sidebar => {
                        if let Some(side) = self.sidebar.as_mut() {
                            side.wheel(lines * 3.0, &mut self.outline);
                        }
                        self.move_ownership(PaneAct::WheelSidebar);
                        self.request_redraw();
                    }
                    PanTarget::Document => {
                        self.scroll_by(lines * 3.0 * self.line_step());
                        self.move_ownership(PaneAct::WheelDocument);
                    }
                }
            }
            // A drop opens the way the dialog does, unsaved edits guarded;
            // a folder opens the sidebar on it.
            WindowEvent::DroppedFile(path) => self.drop_path(&path),
            WindowEvent::CursorEntered { .. } => {
                // It gives no place. On Windows no move follows when the
                // pointer comes back where it was, from under a dialog
                // of the system: the last place is then its place.
                let at = self.cursor;
                self.pointer_in = self.window_size().is_none_or(|size| inside(at, size));
                self.point();
            }
            WindowEvent::CursorLeft { .. } => {
                self.pointer_in = false;
                self.point();
            }
            WindowEvent::CursorMoved { position, .. } => {
                // A held button reports moves outside the window too:
                // the pointer is out there, and points at nothing.
                self.pointer_in = self.window_size().is_none_or(|size| inside(position, size));
                if self.mouse_muted() {
                    return;
                }
                self.cursor = position;
                self.point();
                // The confirm holds the mouse: only its button lights.
                if self.confirm.is_some() {
                    return;
                }
                if self.overlay.is_some() {
                    if self.overlay_mouse {
                        let (x, y) = (
                            position.x as f32 / self.scale,
                            position.y as f32 / self.scale,
                        );
                        let result = self.overlay.as_mut().expect("overlay open").drag(x, y);
                        self.overlay_result(result);
                    }
                } else if self.search_drag {
                    self.search_drag_to();
                } else if let Some(Drag::SidebarEdge(grab)) = self.drag {
                    self.resize_sidebar(position.x as f32 / self.scale - grab);
                } else if let Some(Drag::SidebarThumb) = self.drag {
                    let y = position.y as f32 / self.scale;
                    if let Some(side) = self.sidebar.as_mut() {
                        side.drag_thumb(y, &mut self.outline);
                    }
                    self.request_redraw();
                } else if self.drag.is_some() {
                    self.drag_to(position.y as f32 - self.page_top());
                } else if self.selecting() {
                    self.edge_scroll.moved(
                        position.y as f32 - self.page_top(),
                        self.viewport_h(),
                        Instant::now(),
                    );
                    self.extend_selection();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Middle,
                ..
            } => {
                // The file manager's gesture: a middle click on a file
                // row opens it in a new window, this one untouched. A
                // dialog owns the mouse as it does for the left button,
                // and the status bar covers the rows under it.
                if self.mouse_muted()
                    || self.confirm.is_some()
                    || self.overlay.is_some()
                    || self.over_status_bar()
                {
                    return;
                }
                if (self.cursor.x as f32) < self.inset() && self.sidebar.is_some() {
                    let (x, y) = self.ui_cursor();
                    if let Some(path) = self.sidebar.as_ref().and_then(|s| s.file_at(x, y)) {
                        self.open_beside(&path);
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                // The one thing the right button does: with the row
                // "Copy on right click" on, what `Ctrl+C` does to the
                // selection. The selection, the bars and the keys stay
                // as they are, so a notice says that the text was
                // copied: nothing else on the page shows it. A notice
                // of another kind that is up stays up.
                if self.right_press_copies() && self.copy_selection(false) {
                    let up = notice_up(self.notice.as_ref(), Instant::now());
                    if copied_is_told(up) {
                        self.show_notice(Done, COPIED);
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: button @ (MouseButton::Back | MouseButton::Forward),
                ..
            } => {
                // The side buttons of a mouse, as in a browser. A dialog
                // owns the mouse as it does for the other buttons.
                if self.mouse_muted() || self.confirm.is_some() || self.overlay.is_some() {
                    return;
                }
                self.step_history(button == MouseButton::Forward);
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => {
                    if self.mouse_muted() {
                        return;
                    }
                    self.left_held = true;
                    self.fling = None;
                    if self.confirm.is_some() {
                        let (x, y) = self.ui_cursor();
                        let decision = self
                            .confirm
                            .as_mut()
                            .map_or(confirm::Decision::Hold, |confirm| confirm.click(x, y));
                        self.confirm_decide(decision, event_loop);
                        return;
                    }
                    self.left_press();
                }
                ElementState::Released => {
                    // The release counts even when a touch pan mutes it:
                    // the button is up, and the press it ends may have
                    // passed before the pan was told from a tap.
                    self.left_held = false;
                    if self.mouse_muted() {
                        self.drop_grab();
                        return;
                    }
                    self.left_release();
                    // What the button held is free, and a release can
                    // draw no frame.
                    self.point();
                }
            },
            WindowEvent::Resized(size) => {
                // A drag delivers a width per frame. When a full pass
                // outlasts a slice, restarting it on each one would strand
                // the reader at the top for the whole drag, so the current
                // layout keeps painting until the size holds still.
                if self.layout.is_some() && scroll::defer_relayout(self.last_pass, SLICE) {
                    self.settle_at = Some(Instant::now() + scroll::SETTLE);
                }
                if let Some(gfx) = self.gfx.as_mut() {
                    gfx.size = size;
                    // Track only the floating geometry; a maximized or
                    // restored-maximized window must not overwrite it.
                    if !gfx.window.is_maximized() {
                        let win = self.config.window.get_or_insert_with(WindowState::default);
                        win.width = size.width;
                        win.height = size.height;
                    }
                    gfx.window.request_redraw();
                }
            }
            WindowEvent::Moved(position) => {
                if let Some(gfx) = self.gfx.as_ref() {
                    if !gfx.window.is_maximized() {
                        let win = self.config.window.get_or_insert_with(WindowState::default);
                        win.x = Some(position.x);
                        win.y = Some(position.y);
                    }
                }
            }
            WindowEvent::Touch(t) => self.on_touch(t),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(gfx) = self.gfx.as_mut() {
                    gfx.size = gfx.window.inner_size();
                }
                self.rescale(scale_factor as f32);
            }
            WindowEvent::RedrawRequested => self.redraw(),
            _ => {}
        }
    }

    /// Both exit paths, the close button and the quit key, land here.
    /// One save stamps the maximized flag; when floating, a direct query
    /// beats the tracked values for the final geometry. Wayland reports
    /// no position, so x and y keep their earlier state there.
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        let Some(gfx) = self.gfx.as_ref() else { return };
        let maximized = gfx.window.is_maximized();
        let mut win = self.config.window.unwrap_or_default();
        if !maximized {
            let size = gfx.window.inner_size();
            win.width = size.width;
            win.height = size.height;
            if let Ok(pos) = gfx.window.outer_position() {
                win.x = Some(pos.x);
                win.y = Some(pos.y);
            }
        }
        win.maximized = maximized;
        self.config.window = Some(win);
        config::save(&self.config);
    }
}

#[cfg(test)]
mod tests {
    use oryx::layout::DocY;

    /// Two code blocks with a language, one line each, both cold: the
    /// shape of the help page's syntax section near the view.
    fn two_cold_blocks() -> super::Document {
        let doc =
            oryx::doc::markdown::parse("```rust\nlet a = 1;\n```\n\n```rust\nlet b = 2;\n```\n");
        assert_eq!(doc.blocks.len(), 2, "two blocks, both code");
        for block in &doc.blocks {
            assert!(matches!(
                block.kind,
                super::BlockKind::CodeBlock { exact: 0, .. }
            ));
        }
        doc
    }

    /// One code block of ten lines, cold: a code file, windowed by lines.
    fn one_cold_block() -> super::Document {
        let body: String = (0..10).map(|i| format!("let x{i} = {i};\n")).collect();
        let doc = oryx::doc::markdown::parse(format!("```rust\n{body}```\n"));
        assert_eq!(doc.blocks.len(), 1);
        doc
    }

    type Guessed = std::collections::HashMap<usize, Vec<std::ops::Range<usize>>>;

    /// The map of landed guesses, from pairs of a block and a range.
    fn landed(entries: &[(usize, std::ops::Range<usize>)]) -> Guessed {
        let mut map = Guessed::new();
        for (block, range) in entries {
            map.entry(*block).or_default().push(range.clone());
        }
        map
    }

    #[test]
    fn the_guess_takes_the_first_cold_block_near_the_view() {
        let doc = two_cold_blocks();
        let visible = [(0, 0..1), (1, 0..1)];
        assert_eq!(
            super::speculation_target(
                &doc,
                &visible,
                false,
                &Guessed::new(),
                false,
                &std::collections::HashMap::new()
            ),
            Some((0, 0..1))
        );
    }

    #[test]
    fn nothing_is_asked_while_a_guess_is_in_flight() {
        let doc = two_cold_blocks();
        let visible = [(0, 0..1), (1, 0..1)];
        // The first block's guess is out: the second waits for it, or
        // the second would drop the first before it lands.
        assert_eq!(
            super::speculation_target(
                &doc,
                &visible,
                true,
                &Guessed::new(),
                false,
                &std::collections::HashMap::new()
            ),
            None
        );
    }

    /// A keystroke lowers the frontier to its line, and the lines below
    /// keep the colors they had: no guess over them while the
    /// re-coloring is owed or its sweep runs, or the cold colors would
    /// flash below the caret until the sweep corrects them.
    #[test]
    fn nothing_is_asked_while_a_re_coloring_is_owed() {
        let doc = one_cold_block();
        let visible = [(0, 0..10)];
        assert_eq!(
            super::speculation_target(
                &doc,
                &visible,
                false,
                &Guessed::new(),
                true,
                &std::collections::HashMap::new()
            ),
            None
        );
    }

    /// A guess is asked while no seam stands past the frontier, as a
    /// first coloring leaves the table, after F1 and back as at an
    /// open; a seam past the frontier, which a resumed sweep could
    /// converge on and vouch for the guess's lines, holds it (claim 32
    /// of the hunt of Task 328).
    #[test]
    fn the_guess_waits_only_while_a_seam_stands_past_the_frontier() {
        use oryx::style::seams::Table;
        let mut doc = one_cold_block();
        if let super::BlockKind::CodeBlock { exact, .. } = &mut doc.blocks[0].kind {
            *exact = 5;
        }
        let visible = [(0, 0..10)];
        let (lines, language) = match &doc.blocks[0].kind {
            super::BlockKind::CodeBlock {
                lines, language, ..
            } => (lines.clone(), language.clone()),
            _ => unreachable!(),
        };
        let table_cut_at = |at: usize| {
            let mut table = Table::default();
            oryx::style::highlight::spans_chunked(
                &doc.source,
                &lines,
                language.as_deref(),
                1,
                std::time::Duration::MAX,
                None,
                || true,
                |c| {
                    let end = c.start_line + c.spans.len();
                    table.fold_chunk(c.start_line, end, &c.seam, &c.slow);
                    end < at
                },
            );
            table
        };
        let seams = std::collections::HashMap::from([(0, table_cut_at(5))]);
        assert_eq!(
            super::speculation_target(&doc, &visible, false, &Guessed::new(), false, &seams),
            Some((0, 5..10)),
            "a first coloring's table, nothing past the frontier: asked"
        );
        let seams = std::collections::HashMap::from([(0, table_cut_at(8))]);
        assert_eq!(
            super::speculation_target(&doc, &visible, false, &Guessed::new(), false, &seams),
            None,
            "a seam past the frontier: the sweep could converge on it"
        );
    }

    /// The first chunk of a resumed sweep is flushed at once when it
    /// reaches the end of the key's lines; a caret seam, a chunk above
    /// the key from a walk that fell short, and a guess do not spend
    /// the flush (claim 25 of the hunt of Task 328).
    #[test]
    fn the_first_flush_waits_for_the_chunk_that_reaches_the_key_s_lines() {
        use super::first_flush_due;
        use oryx::style::highlight::Arrival;
        let arrival = |start: usize, n: usize, speculative: bool| Arrival {
            block: 0,
            start_line: start,
            spans: vec![Vec::new(); n],
            seam: None,
            converged: false,
            reach: 0,
            speculative,
            slow: Vec::new(),
        };
        let key = 600..601;
        assert!(
            !first_flush_due(&[arrival(600, 0, false)], &key),
            "a caret seam"
        );
        assert!(
            !first_flush_due(&[arrival(100, 400, false)], &key),
            "a chunk above the key"
        );
        assert!(
            !first_flush_due(&[arrival(500, 200, true)], &key),
            "a guess"
        );
        assert!(
            first_flush_due(&[arrival(500, 101, false)], &key),
            "a chunk ending at the key's end"
        );
        assert!(
            first_flush_due(&[arrival(100, 400, false), arrival(500, 200, false)], &key),
            "the chunk that reaches it, with the ones above"
        );
        assert!(
            first_flush_due(&[arrival(601, 50, false)], &key),
            "a chunk from the key's end"
        );
    }

    /// After a key, the lines whose colors on screen are older than the
    /// model's reach the layout or the band, whichever still has them.
    /// The readers of Phase 42 found two ways they were lost: the lines
    /// a key's walk recolored above it, and the recolors still owed at
    /// a key that cleared the window and kept the band.
    #[test]
    fn a_key_leaves_no_line_with_colors_older_than_the_model_s() {
        use super::{stale_after_key, StaleAfterKey};
        let nothing = || StaleAfterKey {
            owed: Vec::new(),
            band: Vec::new(),
            flush: false,
        };
        for window_kept in [true, false] {
            assert_eq!(
                stale_after_key(window_kept, Vec::new(), 7..7),
                nothing(),
                "a key alone"
            );
        }
        assert_eq!(
            stale_after_key(true, vec![(0, 40..60)], 7..7),
            StaleAfterKey {
                owed: vec![(0, 40..60)],
                ..nothing()
            },
            "a window kept: the owed lines stay owed, for the wave"
        );
        assert_eq!(
            stale_after_key(true, vec![(0, 40..60)], 4..7),
            StaleAfterKey {
                owed: vec![(0, 40..60), (0, 4..7)],
                band: Vec::new(),
                flush: true,
            },
            "a window kept: the lines the key recolored are shaped at once"
        );
        assert_eq!(
            stale_after_key(false, vec![(0, 40..60)], 7..7),
            StaleAfterKey {
                band: vec![(0, 40..60)],
                ..nothing()
            },
            "a window cleared: the owed lines are painted again in the band"
        );
        assert_eq!(
            stale_after_key(false, Vec::new(), 4..7),
            StaleAfterKey {
                band: vec![(0, 4..7)],
                ..nothing()
            },
            "a window cleared: so are the lines the key recolored"
        );
    }

    /// The release of a press on the page that found no text under it
    /// is a click while reading: it follows the link under the cursor,
    /// which a linked picture alone on a page needs. A release that
    /// grabbed nothing elsewhere, on a row of the sidebar or a button,
    /// changes nothing, and so does one while editing, where the click
    /// already placed the caret.
    #[test]
    fn a_release_on_the_page_that_grabbed_nothing_is_a_click_while_reading() {
        use super::{release_act, Release};
        assert_eq!(release_act(false, true, false, true), Release::Click);
        assert_eq!(
            release_act(false, true, false, false),
            Release::Nothing,
            "while editing the click placed the caret"
        );
        assert_eq!(release_act(false, false, false, true), Release::Nothing);
        assert_eq!(release_act(true, true, true, true), Release::Settle);
        assert_eq!(release_act(true, true, false, false), Release::Click);
    }

    #[test]
    fn the_next_cold_block_is_asked_once_a_guess_landed() {
        let doc = two_cold_blocks();
        let visible = [(0, 0..1), (1, 0..1)];
        let landed = landed(&[(0, 0..1)]);
        assert_eq!(
            super::speculation_target(
                &doc,
                &visible,
                false,
                &landed,
                false,
                &std::collections::HashMap::new()
            ),
            Some((1, 0..1))
        );
    }

    #[test]
    fn a_guess_that_landed_is_not_asked_again() {
        let doc = two_cold_blocks();
        let visible = [(0, 0..1), (1, 0..1)];
        let landed = landed(&[(0, 0..1), (1, 0..1)]);
        // Both landed: nothing to ask. Issue #9 asked for the first
        // again, without end.
        assert_eq!(
            super::speculation_target(
                &doc,
                &visible,
                false,
                &landed,
                false,
                &std::collections::HashMap::new()
            ),
            None
        );
    }

    #[test]
    fn a_band_above_a_landed_guess_is_asked() {
        let doc = one_cold_block();
        // The bottom of the block was guessed after a jump to the end.
        let landed = landed(&[(0, 6..10)]);
        // A scroll back up shows lines the guess never colored.
        assert_eq!(
            super::speculation_target(
                &doc,
                &[(0, 0..4)],
                false,
                &landed,
                false,
                &std::collections::HashMap::new()
            ),
            Some((0, 0..4))
        );
        // A band inside the landed guess asks for nothing.
        assert_eq!(
            super::speculation_target(
                &doc,
                &[(0, 7..10)],
                false,
                &landed,
                false,
                &std::collections::HashMap::new()
            ),
            None
        );
        // A band the guess covers in part is asked whole.
        assert_eq!(
            super::speculation_target(
                &doc,
                &[(0, 3..8)],
                false,
                &landed,
                false,
                &std::collections::HashMap::new()
            ),
            Some((0, 3..8))
        );
    }

    #[test]
    fn landed_guesses_merge_when_they_touch() {
        let mut ranges: Vec<std::ops::Range<usize>> = std::iter::once(6..10).collect();
        super::note_guess(&mut ranges, 0..3);
        assert_eq!(ranges, [6..10, 0..3], "apart, both kept");
        super::note_guess(&mut ranges, 3..7);
        assert_eq!(ranges.len(), 1, "the one that joins them");
        assert_eq!(ranges[0], 0..10);
    }

    #[test]
    fn the_help_page_has_code_blocks_for_the_exact_sweep() {
        // F1 starts the sweep with them, as a file is swept at open;
        // a page with none would leave its blocks to the guess alone.
        let pending = oryx::doc::load::pending(&super::markdown_help());
        let with_language = pending
            .iter()
            .filter(|block| block.language.is_some())
            .count();
        assert!(with_language >= 2, "the syntax section has many");
    }

    #[test]
    fn the_guess_leaves_an_exact_block_and_a_block_without_language_alone() {
        let mut doc = oryx::doc::markdown::parse("```rust\nlet a = 1;\n```\n\n```\nplain\n```\n");
        if let super::BlockKind::CodeBlock { exact, .. } = &mut doc.blocks[0].kind {
            *exact = 1;
        }
        let visible = [(0, 0..1), (1, 0..1)];
        assert_eq!(
            super::speculation_target(
                &doc,
                &visible,
                false,
                &Guessed::new(),
                false,
                &std::collections::HashMap::new()
            ),
            None
        );
    }

    /// While a long document loads, the layout's height is the part
    /// placed so far, and a view at that edge is not at the page's end.
    #[test]
    fn the_end_of_the_page_waits_for_the_layout() {
        assert!(super::page_end_reached(600.0, 400.0, 1000.0, false));
        assert!(
            !super::page_end_reached(600.0, 400.0, 1000.0, true),
            "still loading"
        );
        assert!(!super::page_end_reached(0.0, 400.0, 1000.0, false));
        assert!(
            super::page_end_reached(0.0, 400.0, 300.0, false),
            "shorter than the view"
        );
        assert!(
            !super::page_end_reached(0.0, 400.0, 300.0, true),
            "shorter so far"
        );
    }

    #[test]
    fn a_jump_to_a_line_stands_it_in_the_middle() {
        let place = super::Place::centered(7, 600.0, 20.0);
        assert_eq!(
            place,
            super::Place {
                offset: 7,
                below: 290.0,
                line: false,
            }
        );
        let scroll = super::caret::seated(1000.0, place.below);
        assert_eq!(1000.0 - scroll, 290.0, "as much room above the line");
        assert_eq!(scroll + 600.0 - (1000.0 + 20.0), 290.0, "as below it");
    }

    /// A complete or a started windowed layout of a page of sections.
    fn kept_page(complete: bool) -> (super::LayoutDoc, super::LayoutPass) {
        use oryx::doc::images::MediaCache;
        use oryx::layout::{layout_begin, layout_more, ViewConfig};
        let source: String = (0..200)
            .map(|i| format!("## Part {i}\n\nA paragraph for part {i}.\n\n"))
            .collect();
        let doc = oryx::doc::markdown::parse(source.as_str());
        let cfg = ViewConfig::default();
        let mut fonts = oryx::style::fonts::FontStore::new();
        let mut media = MediaCache::offline(std::path::PathBuf::from("."));
        let (mut lay, mut pass) = layout_begin(&doc, &cfg, 900.0);
        pass.retain_around(0.0, 600.0);
        if complete {
            layout_more(
                &doc,
                &super::Theme::default_dark(),
                &mut fonts,
                &mut media,
                &cfg,
                &mut lay,
                &mut pass,
                None,
            );
        }
        (lay, pass)
    }

    #[test]
    fn a_page_set_aside_comes_back_in_the_new_colors() {
        use super::kept_layout;
        let (lay, pass) = kept_page(true);
        let (lay, pass) = kept_layout(Some(lay), Some(pass), true, true);
        assert!(
            lay.is_some() && pass.is_some(),
            "the same look comes back as is"
        );
        assert_ne!(lay.unwrap().window_span(), Some(0.0..0.0));
        let (lay, pass) = kept_page(true);
        let (lay, pass) = kept_layout(Some(lay), Some(pass), true, false);
        assert!(pass.is_some(), "another theme keeps the measured page");
        assert_eq!(
            lay.unwrap().window_span(),
            Some(0.0..0.0),
            "with its rows emptied for the new colors"
        );
        let (lay, pass) = kept_page(false);
        let (lay, pass) = kept_layout(Some(lay), Some(pass), true, false);
        assert!(
            lay.is_none() && pass.is_none(),
            "a page still measuring starts over"
        );
        let (lay, pass) = kept_page(true);
        let (lay, pass) = kept_layout(Some(lay), Some(pass), false, true);
        assert!(lay.is_none() && pass.is_none(), "another zoom starts over");
    }

    #[test]
    fn a_landing_row_is_as_tall_as_the_text_it_stands_on() {
        use oryx::doc::load::FileKind;
        use oryx::layout::{metrics, ViewConfig};
        let cfg = ViewConfig {
            body_size: 16.0,
            code_size: 12.0,
            zoom: 1.5,
            ..ViewConfig::default()
        };
        let text = "# Title\n\nSome words.\n";
        let page = oryx::doc::markdown::parse(text);
        let source = oryx::edit::source_document(FileKind::Markdown, text).unwrap();
        let opened = |name: &str, text: &str| {
            let path = std::env::temp_dir().join(name);
            std::fs::write(&path, text).unwrap();
            let doc = oryx::doc::load::open(&path, None).unwrap().document;
            std::fs::remove_file(&path).ok();
            doc
        };
        let code = opened("oryx_row_height_test.rs", "fn main() {}\n");
        let plain = opened("oryx_row_height_test.txt", "some words\n");
        let body = metrics::LINE_HEIGHT * 16.0 * 1.5;
        let lines = metrics::LINE_HEIGHT * 12.0 * 1.5;
        assert_eq!(super::row_height(&page, &cfg), body, "a rendered page");
        assert_eq!(
            super::row_height(&source, &cfg),
            lines,
            "the editor's source view"
        );
        assert_eq!(super::row_height(&code, &cfg), lines, "a code file");
        assert_eq!(super::row_height(&plain, &cfg), body, "a text file");
        // The row follows the measures of the settings.
        let loose = ViewConfig {
            measures: metrics::Measures {
                line: 2.0,
                gap: 2.0,
            },
            ..cfg.clone()
        };
        assert_eq!(super::row_height(&page, &loose), 2.0 * 16.0 * 1.5);
        assert_eq!(super::row_height(&code, &loose), 2.0 * 12.0 * 1.5);
    }

    #[test]
    fn a_view_shorter_than_a_line_lands_it_at_the_top() {
        assert_eq!(super::Place::centered(7, 10.0, 20.0).below, 0.0);
    }

    #[test]
    fn a_step_back_lands_at_its_height_inside_the_view() {
        use super::Place;
        let (view_h, row_h) = (600.0, 20.0);
        assert_eq!(
            Place::returned(5, 400.0, false, view_h, row_h, true).below,
            400.0
        );
        assert_eq!(
            Place::returned(5, 700.0, false, view_h, row_h, true).below,
            580.0,
            "a window that shrank keeps the caret's row inside"
        );
        assert_eq!(
            Place::returned(5, -8.0, false, view_h, row_h, true).below,
            0.0
        );
        assert_eq!(
            Place::returned(5, -8.0, false, view_h, row_h, false).below,
            -8.0,
            "while reading, a line cut by the top edge keeps its cut"
        );
        assert_eq!(
            Place::returned(5, 700.0, false, view_h, row_h, false).below,
            580.0
        );
    }

    #[test]
    fn a_landing_that_waits_is_where_the_reader_stands() {
        use super::{waiting_place, Place};
        let row = Place {
            offset: 900,
            below: 290.0,
            line: false,
        };
        let page = Place {
            offset: 400,
            below: 120.0,
            line: true,
        };
        assert_eq!(
            waiting_place(Some(row), None, Some(900)),
            Some(row),
            "the editor, a landing on the caret"
        );
        assert_eq!(
            waiting_place(Some(row), None, Some(50)),
            None,
            "the caret moved since"
        );
        assert_eq!(
            waiting_place(None, Some(page), Some(900)),
            None,
            "the editor has no landing of a page"
        );
        assert_eq!(waiting_place(None, None, Some(900)), None);
        assert_eq!(
            waiting_place(Some(row), None, None),
            Some(row),
            "a code file read"
        );
        assert_eq!(
            waiting_place(None, Some(page), None),
            Some(page),
            "a rendered page"
        );
        assert_eq!(
            waiting_place(Some(row), Some(page), None),
            Some(page),
            "the landing of a page is applied last"
        );
        assert_eq!(waiting_place(None, None, None), None);
    }

    #[test]
    fn a_landing_that_waits_on_a_caret_out_of_view_is_filed_as_scrolled_away() {
        use super::{waiting_height, Place};
        let (view_h, row_h) = (600.0, 20.0);
        let at = |below| Place {
            offset: 900,
            below,
            line: false,
        };
        assert_eq!(
            waiting_height(at(290.0), row_h, view_h),
            (290.0, false),
            "a jump to a line, in the middle of the view"
        );
        assert_eq!(
            waiting_height(at(1600.0), row_h, view_h),
            (1600.0, true),
            "a step back to a caret that was below the view"
        );
        assert_eq!(
            waiting_height(at(-1120.0), row_h, view_h),
            (-1120.0, true),
            "a step back to a caret that was above the view"
        );
    }

    #[test]
    fn a_new_layout_keeps_the_scroll_only_when_no_landing_waits() {
        use super::keeps_scroll;
        assert!(keeps_scroll(2400.0, false), "a zoom change keeps the view");
        assert!(!keeps_scroll(0.0, false), "the top needs no keeping");
        assert!(
            !keeps_scroll(2400.0, true),
            "a landing that waits replaces the scroll"
        );
    }

    /// A place at the top of a view, taken from a real layout.
    fn a_top_place() -> oryx::paint::scroll::TopPlace {
        let source = "one\n\ntwo\n\nthree\n".repeat(40);
        let doc = oryx::doc::markdown::parse(source.as_str());
        let mut fonts = oryx::style::fonts::FontStore::new();
        let mut media = oryx::doc::images::MediaCache::offline(std::path::PathBuf::from("."));
        let lay = oryx::layout::layout(
            &doc,
            &oryx::style::theme::Theme::default_dark(),
            &mut fonts,
            &mut media,
            &oryx::layout::ViewConfig::default(),
            800.0,
        );
        oryx::paint::scroll::TopPlace::of(&lay, &doc, 900.0).expect("a block stands at the top")
    }

    #[test]
    fn a_new_layout_keeps_the_caret_row_in_view_and_else_the_top_of_the_view() {
        use super::Kept;
        let top = a_top_place();
        let (row_h, view_h) = (20.0, 600.0);
        assert_eq!(
            Kept::of(Some(2300.0), row_h, 2000.0, view_h, || Some(top)),
            Some(Kept::Caret(300.0)),
            "the caret in view: its row keeps its height on the screen"
        );
        assert_eq!(
            Kept::of(Some(100.0), row_h, 2000.0, view_h, || Some(top)),
            Some(Kept::Top(top)),
            "the caret scrolled out of view: the view is kept, not the caret"
        );
        assert_eq!(
            Kept::of(Some(1992.0), row_h, 2000.0, view_h, || Some(top)),
            Some(Kept::Top(top)),
            "a caret row that an edge cuts: the view is kept"
        );
        assert_eq!(
            Kept::of(None, row_h, 2000.0, view_h, || Some(top)),
            Some(Kept::Top(top)),
            "the page has no caret"
        );
        assert_eq!(
            Kept::of(None, row_h, 0.0, view_h, || None),
            None,
            "the top of the file names no place"
        );
    }

    #[test]
    fn an_edit_that_owes_the_view_to_its_caret_keeps_no_other_view() {
        use super::Kept;
        let top = a_top_place();
        assert_eq!(Kept::Top(top).under_snap(true), None);
        assert_eq!(Kept::Distance(2000.0, None).under_snap(true), None);
        assert_eq!(
            Kept::Caret(300.0).under_snap(true),
            Some(Kept::Caret(300.0)),
            "the caret's row at its height agrees with the edit"
        );
        assert_eq!(
            Kept::Edit(2000.0, None).under_snap(true),
            Some(Kept::Edit(2000.0, None)),
            "the view of an edit made in view agrees with the edit"
        );
        assert_eq!(Kept::Top(top).under_snap(false), Some(Kept::Top(top)));
        assert_eq!(
            Kept::Distance(2000.0, None).under_snap(false),
            Some(Kept::Distance(2000.0, None))
        );
    }

    #[test]
    fn an_edit_in_view_keeps_the_scroll_and_an_edit_out_of_view_keeps_nothing() {
        use super::view::Stood;
        use super::Kept;
        let (row_h, view_h) = (20.0, 600.0);
        let place = |below: DocY| Stood::Caret(below, None);
        assert_eq!(
            Kept::of_edit(Some(2300.0), row_h, 2000.0, view_h, place),
            Some(Kept::Edit(2000.0, Some(Stood::Caret(300.0, None)))),
            "the row of the edit stands in the view, and its height is the place"
        );
        assert_eq!(
            Kept::of_edit(Some(100.0), row_h, 2000.0, view_h, place),
            None,
            "an edit above the view: the view goes to the caret"
        );
        assert_eq!(
            Kept::of_edit(Some(9000.0), row_h, 2000.0, view_h, place),
            None,
            "an edit under the view"
        );
        assert_eq!(
            Kept::of_edit(Some(1992.0), row_h, 2000.0, view_h, place),
            None,
            "a row the top edge cuts is brought into view"
        );
        assert_eq!(
            Kept::of_edit(None, row_h, 2000.0, view_h, place),
            None,
            "no row to read"
        );
        assert_eq!(
            Kept::of_edit(Some(100.0), row_h, 0.0, view_h, place),
            None,
            "at the top of the file the view stays"
        );
        assert_eq!(
            Kept::Edit(2000.0, None).zoomed(1.5),
            Kept::Edit(3000.0, None)
        );
        let row = |y: DocY| oryx::edit::caret::CaretBox {
            x: 80.0,
            y,
            h: row_h,
        };
        assert_eq!(
            Kept::Edit(2000.0, None).brings_row(row(2300.0), view_h),
            Some(true)
        );
        assert_eq!(
            Kept::Edit(2000.0, None).brings_row(row(40.0), view_h),
            Some(false),
            "the caret ended far from the edit"
        );
        assert_eq!(
            Kept::Edit(2000.0, None).brings_row(row(2590.0), view_h),
            Some(false),
            "a row the bottom edge cuts"
        );
        assert_eq!(
            Kept::Caret(300.0).brings_row(row(40.0), view_h),
            Some(true),
            "a kept caret lands by the caret's own row, wherever it is"
        );
        assert_eq!(
            Kept::Distance(2000.0, None).brings_row(row(2300.0), view_h),
            None
        );
        assert!(Kept::Edit(2000.0, None).shows_caret() && Kept::Caret(300.0).shows_caret());
        assert!(!Kept::Distance(2000.0, None).shows_caret());
    }

    #[test]
    fn a_zoom_step_on_a_view_that_waits_grows_a_distance_and_holds_a_place() {
        use super::view::Stood;
        use super::Kept;
        let top = a_top_place();
        assert_eq!(
            Kept::Distance(2000.0, None).zoomed(1.5),
            Kept::Distance(3000.0, None)
        );
        assert_eq!(Kept::Caret(300.0).zoomed(1.5), Kept::Caret(300.0));
        assert_eq!(Kept::Top(top).zoomed(1.5), Kept::Top(top));
        // A distance a reload read a place for: the place, which the
        // step leaves as it is.
        assert_eq!(
            Kept::Distance(2000.0, Some(Stood::Caret(300.0, None))).zoomed(1.5),
            Kept::Caret(300.0)
        );
        assert_eq!(
            Kept::Distance(2000.0, Some(Stood::Top(top))).zoomed(1.5),
            Kept::Top(top)
        );
        // The view of an edit has its place too, and takes it.
        assert_eq!(
            Kept::Edit(2000.0, Some(Stood::Caret(300.0, None))).zoomed(1.5),
            Kept::Caret(300.0)
        );
        assert_eq!(
            Kept::Edit(2000.0, Some(Stood::Top(top))).zoomed(1.5),
            Kept::Top(top)
        );
    }

    #[test]
    fn a_kept_caret_row_stays_whole_in_the_view_when_its_rows_grow() {
        use super::kept_caret_height;
        assert_eq!(kept_caret_height(300.0, 600.0, 32.0), 300.0);
        assert_eq!(
            kept_caret_height(580.0, 600.0, 32.0),
            568.0,
            "a taller row on the last row of the view moves up to show whole"
        );
    }

    #[test]
    fn the_line_of_a_far_caret_comes_to_the_edge_it_was_beyond() {
        use super::{caret_line_edge, caret_line_in_view};
        let (row_h, view_h, scroll_y) = (20.0, 600.0, 5000.0);
        assert_eq!(
            caret_line_edge(44_000.0, row_h, scroll_y, view_h),
            580.0,
            "Ctrl+End: a line under the view comes to the bottom edge"
        );
        assert_eq!(
            caret_line_edge(0.0, row_h, scroll_y, view_h),
            0.0,
            "Ctrl+Home: a line above the view comes to the top edge"
        );
        assert!(caret_line_in_view(5300.0, row_h, scroll_y, view_h));
        assert!(
            !caret_line_in_view(5590.0, row_h, scroll_y, view_h),
            "a row that the bottom edge cuts is not in view"
        );
        assert!(
            !caret_line_in_view(4990.0, row_h, scroll_y, view_h),
            "a row that the top edge cuts is not in view"
        );
    }

    #[test]
    fn a_caret_key_keeps_the_snap_that_an_edit_owes() {
        use super::snap_still_owed;
        // Until the frame after an edit lays the rows out again, the
        // box of the caret is the first row of its line.
        assert!(
            snap_still_owed(true, true),
            "a letter typed, then a caret key before the frame: the frame still snaps"
        );
        assert!(
            snap_still_owed(false, false),
            "a far caret whose line waits owes its row"
        );
        assert!(
            !snap_still_owed(false, true),
            "a caret key alone on a row the layout holds owes nothing"
        );
    }

    #[test]
    fn a_box_past_the_placed_height_is_a_guess_while_the_pass_runs() {
        use super::{caret_row, CaretRow};
        use oryx::edit::caret::CaretBox;
        let row = |y: DocY| CaretBox {
            x: 80.0,
            y,
            h: 33.0,
        };
        // The placed height is 288,281, as in the trace of the fault.
        let placed = 288_281.0;
        assert_eq!(
            caret_row(Some(row(1_243_757.0)), placed, true),
            CaretRow::Guess,
            "the table's seat for a line the pass has not reached"
        );
        assert_eq!(
            caret_row(Some(row(placed - 20.0)), placed, true),
            CaretRow::Guess,
            "a row the placed height cuts is not placed yet"
        );
        assert_eq!(
            caret_row(Some(row(placed - 33.0)), placed, true),
            CaretRow::Placed(row(placed - 33.0)),
            "the last placed row"
        );
        assert_eq!(
            caret_row(Some(row(5_000.0)), placed, true),
            CaretRow::Placed(row(5_000.0))
        );
        assert_eq!(
            caret_row(Some(row(1_243_757.0)), placed, false),
            CaretRow::Placed(row(1_243_757.0)),
            "the pass has ended: the table is whole"
        );
        assert_eq!(caret_row(None, placed, true), CaretRow::Unknown);
        assert_eq!(caret_row(None, placed, false), CaretRow::Unknown);
    }

    #[test]
    fn a_seated_caret_line_leaves_the_view_to_the_wheel() {
        use super::{caret_due, CaretDue, CaretSeat};
        let seat = Some(CaretSeat {
            offset: 40,
            scroll: 5000.0,
        });
        // The row of the caret answers, the seat, the offset of the
        // caret, the scroll, the pass still runs.
        let rule = [
            (
                (false, None, 40, 5000.0, true),
                CaretDue::Seat,
                "a far caret with no seat yet is seated",
            ),
            (
                (false, seat, 40, 5000.0, true),
                CaretDue::Wait,
                "while the pass runs, a seated line is not seated again",
            ),
            (
                (false, seat, 40, 4700.0, true),
                CaretDue::Drop,
                "the wheel moved the view: nothing more is owed",
            ),
            (
                (true, seat, 40, 4700.0, false),
                CaretDue::Drop,
                "at the end of the pass either",
            ),
            (
                (true, seat, 40, 5000.0, false),
                CaretDue::Snap,
                "the view stayed: the row of the caret comes into it",
            ),
            (
                (true, None, 40, 5000.0, false),
                CaretDue::Snap,
                "after an edit the frame snaps to the caret",
            ),
            (
                (false, seat, 41, 5000.0, true),
                CaretDue::Seat,
                "a seat made for another place of the caret does not count",
            ),
            (
                (false, seat, 40, 5000.0, false),
                CaretDue::Drop,
                "no row, and no pass left to bring one",
            ),
        ];
        // The rows are judged together, so that a wrong row does not
        // hide the rows after it.
        let wrong: Vec<String> = rule
            .iter()
            .filter_map(|&((has_box, seat, offset, scroll_y, pending), due, what)| {
                let got = caret_due(has_box, seat, offset, scroll_y, pending);
                (got != due).then(|| format!("{what}: {got:?}, not {due:?}"))
            })
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn a_line_landing_inside_a_long_line_stands_on_its_row() {
        use super::{caret, line_landing, scroll};
        let long: String = (0..3_000).map(|i| format!("word{i} ")).collect();
        assert!(long.len() > 2 * oryx::style::highlight::LONG_LINE);
        let base = format!("first\n{long}\nlast line\n");
        let path =
            std::env::temp_dir().join(format!("oryx-line-landing-{}.txt", std::process::id()));
        std::fs::write(&path, &base).unwrap();
        let doc = oryx::doc::load::open(&path, None).unwrap().document;
        std::fs::remove_file(&path).ok();
        let mut fonts = super::FontStore::new();
        let mut media = super::MediaCache::offline(std::path::PathBuf::from("."));
        let lay = oryx::layout::layout(
            &doc,
            &super::Theme::default_dark(),
            &mut fonts,
            &mut media,
            &oryx::layout::ViewConfig::default(),
            600.0,
        );
        let (below, view_h) = (100.0, 400.0);
        // Deep in the second piece of the long line.
        let at = "first\n".len() + 14_000;
        let row = caret::row_top(&lay, &doc, at).expect("the layout holds the row");
        let piece = scroll::offset_top(&lay, &doc, at).expect("the table places the piece");
        assert!(
            row > piece + 40.0,
            "the row {row} is under its piece's top {piece}"
        );
        assert_eq!(
            line_landing(&lay, &doc, at, below, view_h),
            Some(caret::seated(row, below)),
            "the row itself stands at the height asked, not the top of its piece"
        );
        // A line of at most `LONG_LINE` is placed by the block table.
        let last = base.len() - 3;
        assert_eq!(
            line_landing(&lay, &doc, last, below, view_h),
            scroll::offset_top(&lay, &doc, last).map(|y| caret::seated(y, below)),
        );
    }

    #[test]
    fn a_line_landing_in_a_fenced_long_line_of_a_page_is_placed_by_the_table() {
        use super::{caret, line_landing, scroll};
        let long: String = (0..3_000).map(|i| format!("word{i} ")).collect();
        let head = "# Title\n\nA paragraph.\n\n```\n";
        let doc = oryx::doc::markdown::parse(format!("{head}{long}\n```\n\nAfter.\n"));
        assert!(!doc.code_file && !doc.plain_file);
        let mut fonts = super::FontStore::new();
        let mut media = super::MediaCache::offline(std::path::PathBuf::from("."));
        let lay = oryx::layout::layout(
            &doc,
            &super::Theme::default_dark(),
            &mut fonts,
            &mut media,
            &oryx::layout::ViewConfig::default(),
            600.0,
        );
        let (below, view_h) = (100.0, 400.0);
        // Deep in the second piece of the fenced line, and the closing
        // fence, which the table gives to the block's last line.
        let inside = head.len() + 14_000;
        let fence = head.len() + long.len() + 2;
        assert!(scroll::offset_piece(&lay, &doc, inside).is_some());
        for at in [inside, fence] {
            let fitted = scroll::fitted_below(&lay, &doc, at, below, view_h);
            assert_eq!(
                line_landing(&lay, &doc, at, below, view_h),
                scroll::offset_top(&lay, &doc, at).map(|y| caret::seated(y, fitted)),
                "a rendered page lands the place {at} as the block table places it"
            );
        }
    }

    #[test]
    fn the_editor_opens_on_the_line_of_a_landing_that_waits() {
        use super::{waiting_caret, Place};
        let source = "one\ntwo words\nthree\n";
        // A jump on a page names the end of its line.
        let place = Place {
            offset: source.find("\nthree").unwrap(),
            below: 290.0,
            line: true,
        };
        let column = source.find("words").unwrap();
        assert_eq!(
            waiting_caret(source, place, Some(column)),
            column,
            "the remembered column of the jump, on the same line"
        );
        assert_eq!(
            waiting_caret(source, place, Some(1)),
            place.offset,
            "a remembered place on another line is not the jump"
        );
        assert_eq!(waiting_caret(source, place, None), place.offset);
        let last = Place {
            offset: source.len() + 40,
            below: 0.0,
            line: false,
        };
        assert_eq!(
            waiting_caret(source, last, Some(2)),
            last.offset,
            "a place past the text is left to the clamp of the caller"
        );
    }

    #[test]
    fn a_caret_out_of_view_is_filed_at_its_true_height() {
        let (view_h, row_h) = (600.0, 20.0);
        assert_eq!(
            super::filed_height(1300.0, row_h, 1000.0, view_h),
            (300.0, false),
            "a row in view"
        );
        assert_eq!(
            super::filed_height(200.0, row_h, 1320.0, view_h),
            (-1120.0, true),
            "a row above the view"
        );
        assert_eq!(
            super::filed_height(40000.0, row_h, 38400.0, view_h),
            (1600.0, true),
            "a row below the view"
        );
        assert_eq!(
            super::filed_height(992.0, row_h, 1000.0, view_h),
            (-8.0, true),
            "a row cut by the top edge"
        );
        assert_eq!(
            super::filed_height(1580.0, row_h, 1000.0, view_h),
            (580.0, false),
            "the last whole row"
        );
    }

    #[test]
    fn a_step_back_to_a_caret_out_of_view_brings_the_view_back() {
        use super::Place;
        let (view_h, row_h) = (600.0, 20.0);
        assert_eq!(
            Place::returned(5, -1120.0, true, view_h, row_h, true).below,
            -1120.0,
            "the caret stays above the view"
        );
        assert_eq!(
            Place::returned(5, 1600.0, true, view_h, row_h, true).below,
            1600.0,
            "the caret stays below the view"
        );
    }

    #[test]
    fn a_step_back_on_the_page_shows_the_line_of_a_caret_that_was_out_of_view() {
        use super::Place;
        let (view_h, row_h) = (600.0, 20.0);
        assert_eq!(
            Place::returned(5, -1120.0, true, view_h, row_h, false).below,
            290.0,
            "a caret that was above the view: its line in the middle"
        );
        assert_eq!(
            Place::returned(5, 1600.0, true, view_h, row_h, false).below,
            290.0,
            "a caret that was below the view: its line in the middle"
        );
        assert_eq!(
            Place::returned(5, -8.0, true, view_h, row_h, false).below,
            0.0,
            "a caret row that the top edge cut shows whole at that edge"
        );
        assert_eq!(
            Place::returned(5, 592.0, true, view_h, row_h, false).below,
            580.0,
            "a caret row that the bottom edge cut shows whole at that edge"
        );
    }

    #[test]
    fn a_step_to_a_place_of_the_editor_is_where_the_editor_opens() {
        let place = |editing| super::history::Entry {
            file: Some(std::path::PathBuf::from("/notes/a.md")),
            offset: 742,
            below: 290.0,
            editing,
            away: false,
        };
        assert_eq!(
            super::step_mark(&place(true)),
            Some(742),
            "the caret of the place, at its character"
        );
        assert_eq!(
            super::step_mark(&place(false)),
            None,
            "a place taken while reading is a view, with no caret"
        );
    }

    #[test]
    fn a_dialog_starts_on_a_network_folder_in_the_form_the_system_reads() {
        use std::path::PathBuf;
        assert_eq!(
            super::dialog_start(PathBuf::from(r"\\?\UNC\server\share\notes")),
            PathBuf::from(r"\\server\share\notes"),
            "the long form of a network folder"
        );
        for kept in [
            r"\\?\C:\Work",
            r"C:\Work",
            r"\\server\share",
            "/home/a/notes",
        ] {
            assert_eq!(
                super::dialog_start(PathBuf::from(kept)),
                PathBuf::from(kept),
                "{kept}"
            );
        }
    }

    #[test]
    fn a_step_of_the_dialog_that_changes_nothing_lays_nothing_out() {
        use super::view_changes;
        use oryx::layout::ViewConfig;
        let cfg = ViewConfig {
            body_family: "DejaVu Sans".into(),
            code_family: "Courier Prime".into(),
            body_size: 15.0,
            code_size: 14.0,
            ..ViewConfig::default()
        };
        let (fonts, sizes, scale) = (("DejaVu Sans", "Courier Prime"), (15.0, 14.0), 1.05);
        assert!(
            !view_changes(&cfg, scale, fonts, sizes, scale),
            "the values in use"
        );
        let asks = [
            ("the body font", ("Other", fonts.1), sizes, scale),
            ("the code font", (fonts.0, "Other"), sizes, scale),
            ("the body size", fonts, (16.0, sizes.1), scale),
            ("the code size", fonts, (sizes.0, 13.0), scale),
            ("the interface scale", fonts, sizes, 1.1),
        ];
        for (what, fonts, sizes, asked_scale) in asks {
            assert!(
                view_changes(&cfg, scale, fonts, sizes, asked_scale),
                "{what}"
            );
        }
    }

    #[test]
    fn a_page_set_aside_is_measured_again_when_its_type_changes() {
        use super::same_layout;
        use oryx::layout::ViewConfig;
        let kept = ViewConfig::default();
        assert!(same_layout(&kept, &kept.clone()));
        type Change = fn(&mut ViewConfig);
        let changes: [(&str, Change); 7] = [
            ("the body font", |cfg| cfg.body_family = "Other".into()),
            ("the code font", |cfg| cfg.code_family = "Other".into()),
            ("the body size", |cfg| cfg.body_size += 1.0),
            ("the code size", |cfg| cfg.code_size += 1.0),
            ("the zoom", |cfg| cfg.zoom *= 1.1),
            ("the height of a row", |cfg| cfg.measures.line = 2.0),
            ("the space between blocks", |cfg| cfg.measures.gap = 2.0),
        ];
        for (what, change) in changes {
            let mut now = kept.clone();
            change(&mut now);
            assert!(!same_layout(&kept, &now), "{what}");
        }
        // The editor's room for line numbers is not the page's: a page
        // parked behind the editor comes back as it was.
        let mut now = kept.clone();
        now.gutter = 40.0;
        assert!(same_layout(&kept, &now));
    }

    #[test]
    fn a_page_set_aside_is_laid_out_again_when_its_direction_or_justification_changes() {
        use super::same_layout;
        use oryx::layout::{DirectionMode, ViewConfig};
        let kept = ViewConfig::default();
        // `Ctrl+D` in the editor turns the file while its page is parked.
        let mut now = kept.clone();
        now.direction = DirectionMode::Rtl;
        assert!(!same_layout(&kept, &now), "the direction");
        // `Ctrl+J` on the help page justifies the markdown page behind it.
        let mut now = kept.clone();
        now.justify = true;
        assert!(!same_layout(&kept, &now), "the justification");
    }

    #[test]
    fn wheel_deltas_add_up_to_whole_notches() {
        let mut carry = 0.0;
        assert_eq!(
            super::wheel_notches(&mut carry, 1.0),
            1,
            "a mouse notch is one step"
        );
        assert_eq!(super::wheel_notches(&mut carry, -1.0), -1);
        assert_eq!(
            super::wheel_notches(&mut carry, 0.4),
            0,
            "a touchpad delta waits"
        );
        assert_eq!(super::wheel_notches(&mut carry, 0.4), 0);
        assert_eq!(
            super::wheel_notches(&mut carry, 0.4),
            1,
            "three add up to one"
        );
        assert!((carry - 0.2).abs() < 1e-6, "the rest carries over");
        assert_eq!(
            super::wheel_notches(&mut carry, 2.3),
            2,
            "a fast swipe is several"
        );
        assert_eq!(
            super::wheel_notches(&mut carry, -0.5),
            0,
            "the half left from the swipe cancels"
        );
        assert_eq!(super::wheel_notches(&mut carry, -0.5), 0);
        assert_eq!(super::wheel_notches(&mut carry, -0.5), -1);
    }

    #[test]
    fn a_line_number_strip_lands_at_the_page_edge_on_its_row() {
        let strip = oryx::paint::gutter::Strip {
            pixels: vec![7; 6],
            width: 3,
            height: 2,
            y: 4.0,
        };
        let (width, height) = (10u32, 10u32);
        let mut frame = vec![0u32; (width * height) as usize];
        super::draw_strip(&mut frame, width, height, 2, 1.0, &strip);
        for y in 0..height {
            for x in 0..width {
                let inside = (3..5).contains(&y) && (2..5).contains(&x);
                assert_eq!(
                    frame[(y * width + x) as usize],
                    if inside { 7 } else { 0 },
                    "row {y}, column {x}"
                );
            }
        }
        // A strip scrolled half out of the window paints the rows left.
        let mut frame = vec![0u32; (width * height) as usize];
        super::draw_strip(&mut frame, width, height, 0, 5.0, &strip);
        assert_eq!(
            frame.iter().filter(|&&p| p == 7).count(),
            3,
            "one row of three"
        );
        assert_eq!(frame[0..3], [7, 7, 7]);
    }

    #[test]
    fn a_line_number_strip_is_skipped_when_the_sidebar_covers_the_window() {
        // The sidebar keeps its minimum width on a window narrower than
        // it; the strip's left edge then falls past the frame's width.
        let (width, height) = (50u32, 50u32);
        let strip = oryx::paint::gutter::Strip {
            pixels: vec![7; 10 * 50],
            width: 10,
            height: 50,
            y: 0.0,
        };
        let mut frame = vec![0u32; (width * height) as usize];
        super::draw_strip(&mut frame, width, height, 160, 0.0, &strip);
        assert!(frame.iter().all(|&p| p == 0), "nothing of it is shown");
        // An edge inside the last columns paints what fits of each row.
        let mut frame = vec![0u32; (width * height) as usize];
        super::draw_strip(&mut frame, width, height, 46, 0.0, &strip);
        assert_eq!(frame.iter().filter(|&&p| p == 7).count(), 4 * 50);
    }

    #[test]
    fn the_caret_paints_on_the_frame_offset() {
        use oryx::paint::scroll::frame_offset;
        let (width, height) = (8u32, 80u32);
        let caret = oryx::edit::caret::CaretBox {
            x: 1.0,
            y: 100.0,
            h: 10.0,
        };
        let color = oryx::style::theme::Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        let scroll = 50.6;
        let mut frame = vec![0u32; (width * height) as usize];
        super::draw_caret(
            &mut frame,
            width,
            height,
            0,
            frame_offset(scroll),
            1.0,
            caret,
            color,
        );
        let first = frame
            .iter()
            .position(|p| *p != 0)
            .map(|i| i / width as usize)
            .expect("the caret painted");
        // The band paints document y 100 at row 100 - floor(50.6); the
        // caret lands on that same row instead of one above it.
        assert_eq!(first as DocY, caret.y - frame_offset(scroll));
        assert_ne!(
            first as DocY,
            (caret.y - scroll).floor(),
            "the raw position sat a pixel off"
        );
    }

    /// The caret's pixels carry 0xFF in their top byte, which KWin 6.8
    /// reads as the opacity.
    #[test]
    fn the_caret_paints_opaque_pixels() {
        let (width, height) = (20u32, 20u32);
        let caret = oryx::edit::caret::CaretBox {
            x: 5.0,
            y: 5.0,
            h: 10.0,
        };
        let color = oryx::style::theme::Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        let mut frame = vec![0u32; (width * height) as usize];
        super::draw_caret(&mut frame, width, height, 0, 0.0, 1.0, caret, color);
        let painted = frame.iter().find(|p| **p != 0).expect("the caret painted");
        assert_eq!(painted >> 24, 0xFF);
    }

    /// The box of a composing text stands on the caret's bar: its text
    /// starts at the bar's x, the box covers the caret's row, and its
    /// room is the pane right of the sidebar. The text has the size of
    /// the face and is centered on the row. With the sidebar's inset,
    /// a scrolled page and a scale of one and a half and of two.
    #[test]
    fn the_composing_box_stands_on_the_carets_bar() {
        use oryx::edit::caret::{CaretBox, Face};
        let (width, height) = (600u32, 400u32);
        let theme = oryx::style::theme::Theme::default_dark();
        let cases = [
            (0u32, 0.0, 1.0f32, 50.0f32, 90.0, 30.0f32, 20.0f32),
            (120, 0.0, 1.0, 50.0, 90.0, 30.0, 20.0),
            (120, 60.0, 1.5, 50.4, 90.0, 45.0, 30.0),
            (0, 30.0, 2.0, 7.0, 150.0, 60.0, 40.0),
        ];
        for (inset, scroll, scale, x, y, h, size) in cases {
            let caret = CaretBox { x, y: y as DocY, h };
            let face = Face {
                family: "Hack",
                size,
                weight: 700,
            };
            let bar = super::caret_bar(width, height, inset, scroll, scale, caret);
            let gutter = inset as f32 / 3.0;
            let spot =
                super::compose_spot(width, inset, scroll, scale, gutter, caret, face, &theme);
            let state = format!("inset {inset}, scroll {scroll}, scale {scale}: {spot:?}");
            assert!((spot.x * scale - bar.x as f32).abs() < 1.0, "{state}");
            assert!((spot.top * scale - bar.y as f32).abs() < 1.0, "{state}");
            assert!((spot.height * scale - bar.h as f32).abs() < 1.0, "{state}");
            // From the end of the line numbers' room to the scrollbar's
            // strip.
            assert_eq!(
                spot.room,
                (
                    (inset as f32 + gutter) / scale,
                    width as f32 / scale - oryx::ui::scrollbar::STRIP_WIDTH
                ),
                "{state}"
            );
            assert_eq!((spot.family, spot.weight), ("Hack", 700), "{state}");
            assert!((spot.size * scale - size).abs() < 0.01, "{state}");
            let (row, line) = (
                spot.top + spot.height / 2.0,
                spot.text_top + spot.size * 0.625,
            );
            assert!(
                (row - line).abs() < 0.01,
                "the text centered on the row: {state}"
            );
            assert_eq!(
                (spot.bg, spot.fg),
                (theme.ui.overlay_bg, theme.ui.overlay_fg)
            );
            assert!(!spot.edged, "on the page the box's color is its edge");
        }
    }

    /// The bar given to the system's input method is the one the
    /// caret paints: with the sidebar's inset, a scrolled page, a
    /// scale of two, and a caret cut by the frame's edges.
    #[test]
    fn the_carets_bar_is_what_the_caret_paints() {
        use oryx::edit::caret::CaretBox;
        use oryx::input::method::Area;
        let (width, height) = (60u32, 40u32);
        let color = oryx::style::theme::Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        let cases = [
            (0u32, 0.0, 1.0f32, 5.0f32, 5.0, 10.0f32),
            (12, 0.0, 1.0, 5.0, 5.0, 10.0),
            (12, 30.6, 1.0, 5.0, 40.0, 10.0),
            (0, 0.0, 2.0, 7.4, 3.0, 20.0),
            (0, 0.0, 1.0, 59.0, 35.0, 10.0),
            (0, 20.0, 1.0, 5.0, 15.0, 10.0),
            (50, 0.0, 2.0, 9.5, 0.0, 12.0),
        ];
        for (inset, scroll, scale, x, y, h) in cases {
            let caret = CaretBox { x, y: y as DocY, h };
            let mut frame = vec![0u32; (width * height) as usize];
            super::draw_caret(
                &mut frame, width, height, inset, scroll, scale, caret, color,
            );
            let lit: Vec<(u32, u32)> = (0..height)
                .flat_map(|py| (0..width).map(move |px| (px, py)))
                .filter(|&(px, py)| frame[(py * width + px) as usize] != 0)
                .collect();
            assert!(!lit.is_empty(), "the case paints: {x} {y} {inset}");
            let (x0, x1) = (
                lit.iter().map(|p| p.0).min().unwrap(),
                lit.iter().map(|p| p.0).max().unwrap(),
            );
            let (y0, y1) = (
                lit.iter().map(|p| p.1).min().unwrap(),
                lit.iter().map(|p| p.1).max().unwrap(),
            );
            assert_eq!(
                lit.len() as u32,
                (x1 - x0 + 1) * (y1 - y0 + 1),
                "a full bar"
            );
            assert_eq!(
                super::caret_bar(width, height, inset, scroll, scale, caret),
                Area {
                    x: x0 as i32,
                    y: y0 as i32,
                    w: x1 - x0 + 1,
                    h: y1 - y0 + 1,
                },
                "inset {inset}, scroll {scroll}, scale {scale}, caret {x} {y} {h}"
            );
        }
        // A caret below the frame paints nothing, and its bar is empty.
        let below = CaretBox {
            x: 5.0,
            y: 500.0,
            h: 10.0,
        };
        assert_eq!(super::caret_bar(width, height, 0, 0.0, 1.0, below).h, 0);
    }

    #[test]
    fn the_command_key_is_a_chord_key_on_macos_only() {
        assert!(super::chord_pressed(true, false, false));
        assert!(super::chord_pressed(true, false, true));
        assert!(super::chord_pressed(false, true, true));
        assert!(!super::chord_pressed(false, true, false));
        assert!(!super::chord_pressed(false, false, true));
    }

    #[test]
    fn the_direction_notice_names_each_state() {
        use oryx::layout::DirectionMode;
        assert_eq!(
            super::direction_notice(DirectionMode::Auto),
            "Reading direction: automatic"
        );
        assert_eq!(
            super::direction_notice(DirectionMode::Rtl),
            "Reading direction: right to left"
        );
        assert_eq!(
            super::direction_notice(DirectionMode::Ltr),
            "Reading direction: left to right"
        );
    }

    #[test]
    fn the_root_cause_is_the_innermost_error() {
        #[derive(Debug)]
        struct Wrapped(std::io::Error);
        impl std::fmt::Display for Wrapped {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "Platform error: {}", self.0)
            }
        }
        impl std::error::Error for Wrapped {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let inner = std::io::Error::from_raw_os_error(104);
        let text = inner.to_string();
        assert_eq!(super::root_cause(&Wrapped(inner)), text);
        let alone = std::io::Error::from_raw_os_error(12);
        assert_eq!(super::root_cause(&alone), alone.to_string());
    }

    #[test]
    fn key_ownership_follows_the_last_touched_pane() {
        use super::{owner_after, KeyPane, PaneAct};
        let d = KeyPane::Document;
        let s = KeyPane::Sidebar;
        assert_eq!(owner_after(d, PaneAct::OpenSidebar, true), s, "open grants");
        assert_eq!(
            owner_after(s, PaneAct::CloseSidebar, false),
            d,
            "close returns"
        );
        assert_eq!(
            owner_after(s, PaneAct::ClickDocument, true),
            d,
            "a document click returns"
        );
        assert_eq!(
            owner_after(d, PaneAct::ClickSidebar, true),
            s,
            "a sidebar click grants"
        );
        assert_eq!(
            owner_after(s, PaneAct::WheelDocument, true),
            d,
            "a wheel over the text returns"
        );
        assert_eq!(
            owner_after(d, PaneAct::WheelSidebar, true),
            s,
            "a wheel over the panel grants"
        );
        assert_eq!(owner_after(s, PaneAct::Enter, true), s, "enter holds");
        assert_eq!(
            owner_after(d, PaneAct::Enter, true),
            d,
            "enter holds for the document too"
        );
        assert_eq!(
            owner_after(d, PaneAct::Left, true),
            s,
            "left claims an open sidebar"
        );
        assert_eq!(
            owner_after(d, PaneAct::Left, false),
            d,
            "left without a sidebar does nothing"
        );
        assert_eq!(owner_after(s, PaneAct::Right, true), d, "right hands back");
        assert_eq!(
            owner_after(d, PaneAct::SwitchTab, true),
            s,
            "a tab switch grants"
        );
    }

    #[test]
    fn file_links_resolve_against_the_document_folder() {
        use std::path::{Path, PathBuf};
        let dir = std::env::temp_dir().join(format!("oryx-link-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("SYNTAX.md"), "# s").unwrap();
        std::fs::write(dir.join("docs/deep guide.md"), "# g").unwrap();
        let base = Some(dir.as_path());

        let (path, fragment) = super::file_link_target("SYNTAX.md", base).expect("a sibling file");
        assert_eq!(path, dir.join("SYNTAX.md"));
        assert_eq!(fragment, None);

        let (path, fragment) =
            super::file_link_target("docs/deep%20guide.md#tables", base).expect("nested, spaced");
        assert_eq!(path, dir.join("docs/deep guide.md"));
        assert_eq!(fragment.as_deref(), Some("tables"));

        assert_eq!(
            super::file_link_target("#anchor", base),
            None,
            "anchors pass"
        );
        assert_eq!(
            super::file_link_target("https://example.com/a.md", base),
            None,
            "urls pass"
        );
        assert_eq!(
            super::file_link_target("mailto:x@y.z", base),
            None,
            "schemes pass"
        );
        assert_eq!(
            super::file_link_target("missing.md", base),
            None,
            "a file that is not there stays a dead link"
        );
        assert_eq!(
            super::file_link_target("SYNTAX.md", None::<&Path>.map(PathBuf::from).as_deref()),
            None,
            "no document folder, no resolution"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_book_title_names_its_container() {
        use std::path::Path;
        assert_eq!(
            super::window_title(
                Some("Flutter in Action"),
                Some(Path::new("/books/flutter.mobi")),
                false,
                false
            ),
            "Flutter in Action · mobi · oryx",
            "the container keeps two editions of one book apart"
        );
        assert_eq!(
            super::window_title(
                Some("Flutter in Action"),
                Some(Path::new("/books/flutter.epub")),
                false,
                false
            ),
            "Flutter in Action · epub · oryx"
        );
    }

    #[test]
    fn the_comic_ladder_steps_and_stops_at_the_ends() {
        use super::comic_fit_step;
        use oryx::layout::ComicFit;
        let h = 700.0;
        assert_eq!(
            comic_fit_step(ComicFit::Width, -1, h),
            ComicFit::Page { height: h }
        );
        assert_eq!(
            comic_fit_step(ComicFit::Page { height: h }, -1, h),
            ComicFit::Two { height: h }
        );
        assert_eq!(
            comic_fit_step(ComicFit::Two { height: h }, 1, h),
            ComicFit::Page { height: h }
        );
        assert_eq!(
            comic_fit_step(ComicFit::Page { height: h }, 1, h),
            ComicFit::Width
        );
        assert_eq!(comic_fit_step(ComicFit::Width, 1, h), ComicFit::Width);
        assert_eq!(
            comic_fit_step(ComicFit::Two { height: h }, -1, h),
            ComicFit::Two { height: h }
        );
    }

    #[test]
    fn page_steps_snap_to_neighboring_tops() {
        use super::page_step_target;
        let tops = [0.0, 700.0, 1400.0];
        assert_eq!(page_step_target(&tops, 0.0, 1), Some(700.0));
        assert_eq!(page_step_target(&tops, 350.0, 1), Some(700.0));
        assert_eq!(
            page_step_target(&tops, 1400.0, 1),
            None,
            "past the last top"
        );
        assert_eq!(page_step_target(&tops, 1400.0, -1), Some(700.0));
        assert_eq!(page_step_target(&tops, 350.0, -1), Some(0.0));
        assert_eq!(
            page_step_target(&tops, 0.0, -1),
            Some(0.0),
            "up from the top holds the start"
        );
    }

    /// A window's rows: a margin above and under the page, as high as
    /// the sidebar's pad at each scale, then the status bar. They add
    /// up to the window. A comic has no margin, and neither has a
    /// window too low for them.
    #[test]
    fn a_window_has_a_margin_above_and_under_the_page() {
        use super::Rows;
        let rows = Rows::of(false, true, 1.0, 600);
        assert_eq!((rows.margin, rows.view, rows.bar), (10, 580, 0));
        assert_eq!(rows.above_bar(), 600);
        let rows = Rows::of(true, true, 1.0, 600);
        assert_eq!((rows.margin, rows.view, rows.bar), (10, 556, 24));
        assert_eq!(rows.above_bar(), 576, "the sidebar ends at the bar");
        let rows = Rows::of(true, true, 1.25, 600);
        assert_eq!(
            (rows.margin, rows.view, rows.bar),
            (13, 544, 30),
            "12.5 rows of margin, rounded"
        );
        assert_eq!(Rows::of(false, false, 1.0, 600).view, 600, "a comic");
        assert_eq!(Rows::of(true, false, 1.0, 600).view, 576, "a comic");
        assert_eq!(Rows::of(false, true, 1.0, 80).margin, 10, "eight margins");
        assert_eq!(Rows::of(false, true, 1.0, 79).margin, 0);
        assert_eq!(Rows::of(false, true, 1.0, 79).view, 79);
        for window_h in 0..700 {
            for scale in [1.0, 1.1, 1.25, 1.4375, 2.0] {
                for (bar, margins) in [(false, false), (false, true), (true, false), (true, true)] {
                    let rows = Rows::of(bar, margins, scale, window_h);
                    assert_eq!(
                        2 * rows.margin + rows.view + rows.bar,
                        window_h,
                        "{window_h} rows at {scale}"
                    );
                }
            }
        }
    }

    /// The pointer on the page: its height less the margin, and on the
    /// nearest row of the page when it is in a margin.
    #[test]
    fn the_pointer_in_a_margin_is_on_the_nearest_row_of_the_page() {
        assert_eq!(super::page_y(10.0, 10.0, 580.0), 0.0);
        assert_eq!(super::page_y(110.0, 10.0, 580.0), 100.0);
        assert_eq!(super::page_y(3.0, 10.0, 580.0), 0.0, "the margin above");
        assert_eq!(super::page_y(589.0, 10.0, 580.0), 579.0, "the last row");
        assert_eq!(super::page_y(597.0, 10.0, 580.0), 579.0, "the margin under");
        assert_eq!(super::page_y(42.0, 0.0, 600.0), 42.0, "no margin");
        assert_eq!(super::page_y(5.0, 0.0, 0.0), 0.0, "no row");
    }

    /// The help page has no line numbers and no cap. With numbers wider
    /// than the page's margin, a return that left their room at zero
    /// laid the whole file out again.
    #[test]
    fn a_return_from_the_help_page_gives_back_what_the_layout_was_made_with() {
        use oryx::layout::{DirectionMode, ViewConfig};
        let stashed = ViewConfig {
            direction: DirectionMode::Rtl,
            gutter: 96.0,
            column: Some(600.5),
            ..ViewConfig::default()
        };
        let mut cfg = ViewConfig::default();
        assert_eq!((cfg.gutter, cfg.column), (0.0, None), "the help page's");
        super::give_view_back(&mut cfg, &stashed);
        assert_eq!(cfg.gutter, 96.0, "the room for line numbers");
        assert_eq!(cfg.column, Some(600.5), "the cap on the text column");
        assert_eq!(cfg.direction, DirectionMode::Rtl);
    }

    #[test]
    fn the_text_width_caps_a_text_file_and_the_editor_of_a_markdown_file() {
        // The markdown source in the editor, a text file, a notice.
        assert!(
            super::column_capped(false, true, false),
            "a text file, read or edited"
        );
        assert!(
            super::column_capped(true, false, false),
            "the editor of a markdown file"
        );
        assert!(
            !super::column_capped(false, false, false),
            "a markdown page that is read and a code file keep the page's width"
        );
        assert!(
            !super::column_capped(false, true, true),
            "the notice of a file that did not open is not that file"
        );
    }

    #[test]
    fn a_document_takes_the_spacing_of_its_kind() {
        use super::{line_measures, spaced_as, Spaced};
        use oryx::doc::model::Document;
        use oryx::layout::metrics;
        use oryx::platform::config::Config;
        let config = Config {
            code_text_spacing: 150,
            markdown_spacing: 70,
            ..Config::default()
        };
        let lines = metrics::Measures::spaced(150);
        let page = metrics::Measures::spaced(70);
        assert_ne!(lines, page);
        assert_eq!(line_measures(&config, Spaced::Lines), lines);
        assert_eq!(line_measures(&config, Spaced::Page), page);
        assert_eq!(
            line_measures(&config, Spaced::Pictures),
            metrics::Measures::STANDARD,
            "a comic has no line to space"
        );
        // At install each document has the rows of before.
        for kind in [Spaced::Lines, Spaced::Page, Spaced::Pictures] {
            assert_eq!(
                line_measures(&Config::default(), kind),
                metrics::Measures::STANDARD
            );
        }

        // The kind of each document.
        let code = Document {
            code_file: true,
            ..Document::default()
        };
        let text = Document {
            plain_file: true,
            ..Document::default()
        };
        let comic = Document {
            comic_file: true,
            ..Document::default()
        };
        let markdown = Document::default();
        assert_eq!(spaced_as(&code, false), Spaced::Lines, "a code file");
        assert_eq!(spaced_as(&text, false), Spaced::Lines, "a text file");
        assert_eq!(
            spaced_as(&markdown, false),
            Spaced::Page,
            "a markdown page, a book, the help page"
        );
        assert_eq!(spaced_as(&comic, false), Spaced::Pictures, "a comic");
        // The notice of a file that did not open is a page of Oryx,
        // whatever the file was.
        for document in [&code, &text, &comic, &markdown] {
            assert_eq!(spaced_as(document, true), Spaced::Page);
        }
    }

    /// The wheel and a swipe: an open dialog takes them wherever they
    /// are, the status bar takes none, even over the sidebar's column,
    /// then the sidebar or the page.
    #[test]
    fn the_status_bar_takes_no_wheel_and_no_swipe() {
        use super::{pan_target, PanTarget};
        assert!(pan_target(false, true, true) == PanTarget::Nothing);
        assert!(pan_target(false, true, false) == PanTarget::Nothing);
        assert!(pan_target(false, false, true) == PanTarget::Sidebar);
        assert!(pan_target(false, false, false) == PanTarget::Document);
        for (on_bar, on_sidebar) in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(pan_target(true, on_bar, on_sidebar) == PanTarget::Overlay);
        }
    }

    /// The status bar takes a whole number of pixels from the view, at
    /// each scale, none while it is off, and none in a window under
    /// three bars high.
    #[test]
    fn the_status_bar_takes_whole_rows_from_a_window_with_room_for_it() {
        assert_eq!(super::bar_rows(false, 1.0, 600), 0, "off");
        assert_eq!(super::bar_rows(true, 1.0, 600), 24);
        assert_eq!(super::bar_rows(true, 1.25, 600), 30);
        assert_eq!(super::bar_rows(true, 1.1, 600), 26, "26.4 rows, rounded");
        assert_eq!(super::bar_rows(true, 2.0, 600), 48);
        assert_eq!(super::bar_rows(true, 1.0, 72), 24, "three bars high");
        assert_eq!(super::bar_rows(true, 1.0, 71), 0);
        assert_eq!(super::bar_rows(true, 1.0, 0), 0);
        for height in 0..200 {
            assert!(
                super::bar_rows(true, 1.25, height) < height.max(1),
                "{height}"
            );
        }
    }

    #[test]
    fn window_title_carries_the_file_name() {
        use std::path::Path;
        assert_eq!(
            super::window_title(None, Some(Path::new("/docs/notes/README.md")), false, false),
            "README.md · oryx"
        );
        assert_eq!(super::window_title(None, None, false, false), "oryx");
    }

    /// The second window of a recovery is told where to open and which
    /// note folder to take over.
    #[test]
    fn a_recovery_window_gets_its_position_and_the_notes_folder() {
        use std::path::Path;
        let folder = Path::new("/state/oryx/notes/7-1-0");
        assert_eq!(
            super::recover_args(folder, Some((40, 60))),
            ["--beside", "40,60", "--recover", "/state/oryx/notes/7-1-0"]
        );
        assert_eq!(
            super::recover_args(folder, None),
            ["--beside", "none", "--recover", "/state/oryx/notes/7-1-0"],
            "no place known, a second window still"
        );
    }

    /// The save dialog opens in the open file's folder; on the note,
    /// in the folder of the file that was open before, else at home.
    #[test]
    fn the_save_dialog_starts_where_the_file_is_or_where_the_note_came_from() {
        use std::path::{Path, PathBuf};
        let dir = |on_note: bool, from: Option<&str>, path: Option<&str>, home: Option<&str>| {
            super::save_dialog_dir(
                on_note,
                from.map(Path::new),
                path.map(Path::new),
                home.map(Path::new),
            )
        };
        assert_eq!(
            dir(false, None, Some("/docs/a.md"), Some("/home/x")),
            Some(PathBuf::from("/docs"))
        );
        assert_eq!(
            dir(
                true,
                Some("/docs"),
                Some("/state/untitled.md"),
                Some("/home/x")
            ),
            Some(PathBuf::from("/docs")),
            "the note: where it came from, not its own folder"
        );
        assert_eq!(
            dir(true, None, Some("/state/untitled.md"), Some("/home/x")),
            Some(PathBuf::from("/home/x")),
            "no file before the note: home"
        );
        assert_eq!(dir(true, None, Some("/state/untitled.md"), None), None);
    }

    #[test]
    fn a_dirty_buffer_carries_the_dot() {
        use std::path::Path;
        assert_eq!(
            super::window_title(None, Some(Path::new("/docs/notes.txt")), true, false),
            "● notes.txt · oryx"
        );
    }

    #[test]
    fn the_title_names_the_editing_mode() {
        use std::path::Path;
        assert_eq!(
            super::window_title(None, Some(Path::new("/docs/notes.txt")), false, true),
            "notes.txt · editing · oryx"
        );
        assert_eq!(
            super::window_title(None, Some(Path::new("/docs/notes.txt")), true, true),
            "● notes.txt · editing · oryx"
        );
    }

    #[test]
    fn window_title_prefers_the_book_title() {
        use std::path::Path;
        assert_eq!(
            super::window_title(
                Some("Test Book"),
                Some(Path::new("/books/b.epub")),
                false,
                false
            ),
            "Test Book · epub · oryx"
        );
    }

    #[test]
    fn theme_dirs_include_the_xdg_data_dir() {
        let dirs = super::theme_dirs();
        assert!(
            dirs.iter().any(|d| d.ends_with("oryx/themes")),
            "installed themes must resolve from the data dir, got {dirs:?}"
        );
    }

    #[test]
    fn theme_dirs_from_adds_the_system_data_dirs_after_the_user_dir() {
        use std::path::PathBuf;
        let dirs = super::theme_dirs_from(None);
        let user = directories::BaseDirs::new()
            .unwrap()
            .data_dir()
            .join("oryx/themes");
        let at = dirs
            .iter()
            .position(|d| *d == user)
            .expect("the user data dir");
        assert_eq!(dirs[at + 1], PathBuf::from("/usr/local/share/oryx/themes"));
        assert_eq!(dirs[at + 2], PathBuf::from("/usr/share/oryx/themes"));
        assert_eq!(dirs.last().unwrap(), &PathBuf::from("themes"));
    }

    #[test]
    fn a_mac_bundle_keeps_its_themes_under_resources() {
        let dir = std::path::Path::new("/Applications/Oryx.app/Contents/MacOS");
        assert_eq!(
            super::bundle_themes(dir),
            Some(std::path::PathBuf::from(
                "/Applications/Oryx.app/Contents/Resources/themes"
            ))
        );
    }

    /// The pin of Task 442: the notes are under the state folder the
    /// system names, or the local data folder where it names none.
    #[test]
    fn the_notes_root_is_the_folder_the_system_names() {
        let dirs = directories::ProjectDirs::from("", "", "oryx").expect("a home folder");
        assert_eq!(
            super::notes_root(),
            Some(super::notes::root(dirs.state_dir(), dirs.data_local_dir()))
        );
    }

    #[test]
    fn theme_dirs_from_reads_each_xdg_data_dirs_entry_in_order() {
        use std::path::PathBuf;
        let dirs = super::theme_dirs_from(Some(std::ffi::OsStr::new("/a:/b:")));
        let at = dirs
            .iter()
            .position(|d| d.as_path() == std::path::Path::new("/a/oryx/themes"))
            .expect("the first entry");
        assert_eq!(dirs[at + 1], PathBuf::from("/b/oryx/themes"));
        assert_eq!(
            dirs[at + 2],
            PathBuf::from("themes"),
            "an empty entry adds nothing"
        );
        assert!(
            !dirs.contains(&PathBuf::from("/usr/share/oryx/themes")),
            "the defaults apply only when the variable is unset"
        );
    }

    #[test]
    fn icon_pipeline_produces_rgba_and_ico() {
        assert_eq!(super::ICON_64.len(), 64 * 64 * 4);
        let ico: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/oryx.ico"));
        assert_eq!(&ico[..4], &[0, 0, 1, 0], "ICO header magic");
    }

    /// The loop wakes for the soonest timer, whatever order they ask
    /// in, and a pass where none runs sleeps until the next event: a
    /// stopped timer must not leave a wake behind.
    #[test]
    fn the_loop_wakes_for_the_soonest_timer_and_sleeps_without_one() {
        use winit::event_loop::ControlFlow;
        let now = std::time::Instant::now();
        let near = now + std::time::Duration::from_millis(500);
        let far = now + std::time::Duration::from_secs(2);
        assert_eq!(super::Wake::default().control_flow(), ControlFlow::Wait);
        for order in [[near, far], [far, near]] {
            let mut wake = super::Wake::default();
            for at in order {
                wake.by(at);
            }
            assert_eq!(wake.control_flow(), ControlFlow::WaitUntil(near));
        }
    }

    /// The features a build with no flag turns on, by a manifest's
    /// table: the default ones, and those they name.
    fn default_features(manifest: &str) -> Vec<String> {
        let manifest: toml::Table = manifest.parse().expect("the manifest is TOML");
        let features = manifest
            .get("features")
            .and_then(|features| features.as_table())
            .expect("the manifest has a table of features");
        let mut on = vec!["default".to_string()];
        let mut at = 0;
        while at < on.len() {
            let named = features.get(&on[at]).and_then(|list| list.as_array());
            for name in named.into_iter().flatten().filter_map(|name| name.as_str()) {
                if !on.iter().any(|seen| seen == name) {
                    on.push(name.to_string());
                }
            }
            at += 1;
        }
        on
    }

    /// The input log has the keys typed. It is in a build only when the
    /// build asks for it, and a release asks for nothing.
    #[test]
    fn the_input_log_is_a_build_option_that_is_off_by_default() {
        let manifest = include_str!("../Cargo.toml");
        assert!(
            manifest.contains("\ninput-log = []\n"),
            "the option exists and turns nothing else on"
        );
        let on = default_features(manifest);
        assert!(
            !on.iter().any(|name| name == "input-log"),
            "a release is built with the default features: {on:?}"
        );
        let through_another =
            "[features]\ndefault = [\"probe\"]\nprobe = [\"input-log\"]\ninput-log = []\n";
        assert!(
            default_features(through_another)
                .iter()
                .any(|name| name == "input-log"),
            "a default feature that names the option turns it on"
        );
    }

    #[test]
    fn the_input_log_names_the_session_winit_opens() {
        use super::log_session;
        use std::ffi::OsStr;
        let s = |text: &'static str| Some(OsStr::new(text));
        assert_eq!(log_session(true, s("wayland-1"), None, s(":0")), " wayland");
        assert_eq!(
            log_session(true, s(""), None, s(":99")),
            " x11",
            "an empty name is no display"
        );
        assert_eq!(
            log_session(true, None, s("5"), s(":0")),
            " wayland",
            "a launcher's socket"
        );
        assert_eq!(log_session(true, None, s(""), s(":0")), " x11");
        assert_eq!(log_session(true, None, None, s(":0")), " x11");
        assert_eq!(log_session(true, None, None, s("")), "");
        assert_eq!(log_session(true, None, None, None), "");
        assert_eq!(
            log_session(false, None, None, s(":0")),
            "",
            "a Mac with an X server"
        );
    }

    /// The input method is wanted only where a focused window would
    /// have a live caret: in the editor with a caret, and in a field
    /// that takes text. The rule is `method::takes_text`, with its
    /// tests, and it does not read the focus: a window in the
    /// background keeps the answer of what has the keys.
    #[test]
    fn the_input_method_is_wanted_only_where_a_caret_is_live() {
        use super::{live_caret, KeyOwner};
        use oryx::input::method::At;
        let owners = [
            KeyOwner::Question,
            KeyOwner::Dialog { field: false },
            KeyOwner::Dialog { field: true },
            KeyOwner::Path,
            KeyOwner::GoTo,
            KeyOwner::Search,
            KeyOwner::Text,
            KeyOwner::Code,
        ];
        let both = [true, false];
        let mut on = 0;
        for owner in owners {
            for editing in both {
                for has_caret in both {
                    for dialog_text in both {
                        let wanted = |setting| {
                            At::new(setting, owner, editing, has_caret, dialog_text).wanted()
                        };
                        let state = format!(
                            "{owner:?}, editing {editing}, caret {has_caret}, text {dialog_text}"
                        );
                        assert!(!wanted(false), "the setting off: {state}");
                        if live_caret(owner, editing, true).is_none() {
                            assert!(!wanted(true), "no live caret: {state}");
                        }
                        assert!(
                            live_caret(owner, editing, false).is_none(),
                            "no caret is live in the background: {state}"
                        );
                        on += usize::from(wanted(true));
                    }
                }
            }
        }
        assert!(on > 0, "the walk reaches a state where it is on");
    }

    /// The live caret is where the next key lands: in the text field
    /// that has the keys, or in the editor's text, and nowhere while the
    /// window is in the background or the keys go to a list or a
    /// question.
    #[test]
    fn the_live_caret_is_where_the_keys_go() {
        use super::{live_caret, CaretAt, KeyOwner};
        let owners = [
            (KeyOwner::Question, None),
            (KeyOwner::Dialog { field: false }, None),
            (KeyOwner::Dialog { field: true }, Some(CaretAt::Field)),
            (KeyOwner::Path, Some(CaretAt::Field)),
            (KeyOwner::GoTo, Some(CaretAt::Field)),
            (KeyOwner::Search, Some(CaretAt::Field)),
        ];
        for editing in [true, false] {
            for (owner, at) in owners {
                assert_eq!(
                    live_caret(owner, editing, true),
                    at,
                    "{owner:?}, editing {editing}"
                );
                assert_eq!(
                    live_caret(owner, editing, false),
                    None,
                    "{owner:?}, editing {editing}, the window in the background"
                );
            }
        }
        assert_eq!(live_caret(KeyOwner::Text, true, true), Some(CaretAt::Text));
        assert_eq!(
            live_caret(KeyOwner::Text, true, false),
            None,
            "the editor in the background"
        );
        assert_eq!(live_caret(KeyOwner::Text, false, true), None, "reading");
        assert_eq!(
            live_caret(KeyOwner::Text, false, false),
            None,
            "reading in the background"
        );
    }

    /// The disk check's verdict on the open file: a file missing once
    /// may be an editor's save in flight, missing twice it is deleted,
    /// and a file back after either is a change to reload.
    #[test]
    fn a_missing_file_is_deleted_only_on_the_second_check() {
        use std::time::{Duration, UNIX_EPOCH};
        let seen = (UNIX_EPOCH + Duration::from_secs(10), 42);
        let later = (UNIX_EPOCH + Duration::from_secs(11), 43);
        assert_eq!(
            super::disk_verdict(seen, Some(seen), 0, false),
            super::DiskVerdict::Same
        );
        assert_eq!(
            super::disk_verdict(seen, Some(later), 0, false),
            super::DiskVerdict::Changed
        );
        assert_eq!(
            super::disk_verdict(seen, None, 0, false),
            super::DiskVerdict::MissingOnce,
            "an atomic save may be mid-flight"
        );
        assert_eq!(
            super::disk_verdict(seen, None, 1, false),
            super::DiskVerdict::Deleted
        );
        assert_eq!(
            super::disk_verdict(seen, None, 1, true),
            super::DiskVerdict::Same,
            "told once, not again"
        );
        assert_eq!(
            super::disk_verdict(seen, Some(later), 1, false),
            super::DiskVerdict::Changed,
            "back after one miss: the save landed"
        );
        assert_eq!(
            super::disk_verdict(seen, Some(seen), 1, false),
            super::DiskVerdict::Same,
            "back unchanged after one miss"
        );
        assert_eq!(
            super::disk_verdict(seen, Some(later), 0, true),
            super::DiskVerdict::Back,
            "back after the mark: the mark clears and the file reloads"
        );
    }

    /// A right click copies with the setting on, a selection in the
    /// document and the pointer on the page: not on a dialog, the
    /// status bar, the sidebar or a field's bar.
    #[test]
    fn a_right_click_copies_the_selection_on_the_page_alone() {
        use super::{right_click_copies, PanTarget};
        assert!(right_click_copies(true, true, PanTarget::Document, false));
        assert!(
            !right_click_copies(false, true, PanTarget::Document, false),
            "the setting is off"
        );
        assert!(
            !right_click_copies(true, false, PanTarget::Document, false),
            "nothing is selected"
        );
        for target in [PanTarget::Overlay, PanTarget::Nothing, PanTarget::Sidebar] {
            assert!(!right_click_copies(true, true, target, false));
        }
        assert!(
            !right_click_copies(true, true, PanTarget::Document, true),
            "on a field's bar"
        );
    }

    /// A notice is up for its time. Past it, a right click that copies
    /// shows "Copied", before the loop has taken the old notice away.
    #[test]
    fn a_notice_past_its_time_is_not_up() {
        use super::{copied_is_told, notice_up};
        use oryx::ui::notice::{Kind, Notice, HOLD};
        let born = std::time::Instant::now();
        let saved = Notice::new(Kind::Done, "Saved", born);
        assert_eq!(notice_up(None, born), None);
        assert_eq!(notice_up(Some(&saved), born), Some("Saved"));
        let late = born + HOLD - std::time::Duration::from_millis(1);
        assert_eq!(notice_up(Some(&saved), late), Some("Saved"));
        assert!(!copied_is_told(notice_up(Some(&saved), late)));
        assert_eq!(notice_up(Some(&saved), born + HOLD), None);
        assert!(copied_is_told(notice_up(Some(&saved), born + HOLD)));
    }

    /// "Copied" is shown over nothing and over itself. A notice of
    /// another kind stays up: the copy is made without its sign.
    #[test]
    fn copied_is_told_when_no_other_notice_is_up() {
        use super::{copied_is_told, COPIED};
        assert!(copied_is_told(None));
        assert!(copied_is_told(Some(COPIED)), "a second copy starts it over");
        for up in [
            "The file changed on disk",
            "The file changed on disk, autosave waits for your Ctrl+S",
            "The file was deleted on disk",
            "Saved",
        ] {
            assert!(!copied_is_told(Some(up)), "{up:?} stays up");
        }
    }

    /// A move outside the window, which a held button reports, is not
    /// in it: past the right and the bottom edges, and left of and
    /// above the window. The last pixel row and column are in it.
    #[test]
    fn a_move_outside_the_window_is_not_in_it() {
        use super::inside;
        use winit::dpi::{PhysicalPosition, PhysicalSize};
        let size = PhysicalSize::new(1000, 600);
        let at = |x: f64, y: f64| inside(PhysicalPosition::new(x, y), size);
        assert!(at(0.0, 0.0), "the top-left pixel");
        assert!(at(999.5, 599.5), "the last pixel");
        assert!(at(500.0, 300.0));
        assert!(!at(1000.0, 300.0), "past the right edge");
        assert!(!at(500.0, 600.0), "past the bottom edge");
        assert!(!at(-1.0, 300.0), "left of the window");
        assert!(!at(500.0, -0.5), "above the window");
        assert!(!at(1100.0, 300.0), "a drag let go outside");
    }

    /// The status bar shows the size the disk gave at the last look,
    /// none for a file deleted on the disk and none for the note.
    #[test]
    fn the_bar_s_size_is_the_one_last_seen_on_the_disk() {
        use std::time::{Duration, UNIX_EPOCH};
        let seen = Some((UNIX_EPOCH + Duration::from_secs(10), 12_345));
        assert_eq!(super::shown_size(seen, false, false), Some(12_345));
        assert_eq!(super::shown_size(seen, true, false), None, "deleted");
        assert_eq!(super::shown_size(seen, false, true), None, "the note");
        assert_eq!(super::shown_size(None, false, false), None, "not saved yet");
    }

    /// A folder that refuses the look is not a deletion: the stat's
    /// error kind decides, and only an absent file answers `None`.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_refuses_the_look_is_no_deletion() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("oryx-disk-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("kept.txt");
        std::fs::write(&file, "still here\n").unwrap();
        let seen = super::disk_state(&file).unwrap();
        assert_eq!(seen.map(|(_, len)| len), Some(11));
        assert_eq!(super::disk_state(&dir.join("absent.txt")).unwrap(), None);
        assert_eq!(
            super::disk_state(&file.join("under-a-file")).unwrap(),
            None,
            "a path through a file is an absence too"
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let locked = super::disk_state(&file);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(locked.is_err(), "no news, not an absence: {locked:?}");
    }

    #[test]
    fn the_deletion_notice_names_the_way_back() {
        assert_eq!(
            super::deleted_notice(true),
            "The file was deleted on disk; Ctrl+S writes it back"
        );
        assert_eq!(
            super::deleted_notice(false),
            "The file and its folder were deleted; Save As writes it elsewhere"
        );
    }

    /// The second copy gets the file and, when the first knows where it
    /// stands, the position to open at, a step down and right.
    #[test]
    fn the_second_window_is_launched_with_the_file_and_its_place() {
        use std::ffi::OsString;
        use std::path::Path;
        assert_eq!(
            super::beside_args(Path::new("/docs/notes.md"), Some((40, 60))),
            vec![
                OsString::from("--beside"),
                OsString::from("40,60"),
                OsString::from("/docs/notes.md")
            ]
        );
        assert_eq!(
            super::beside_args(Path::new("/docs/notes.md"), None),
            vec![
                OsString::from("--beside"),
                OsString::from("none"),
                OsString::from("/docs/notes.md")
            ],
            "on Wayland the compositor places it, and the copy is still a second window"
        );
        assert_eq!(super::beside_step((100, 200)), (140, 240));
    }

    #[test]
    fn a_place_of_the_open_document_needs_no_file_on_disk() {
        let place = |file: Option<&str>| super::history::Entry {
            file: file.map(std::path::PathBuf::from),
            offset: 0,
            below: 0.0,
            editing: false,
            away: false,
        };
        let gone = "/no/such/folder/gone.md";
        let kept = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let open = Some(std::path::Path::new(gone));
        assert!(
            !super::place_lost(&place(Some(gone)), open),
            "the file was removed while its document is on screen: the text is in memory"
        );
        assert!(
            super::place_lost(&place(Some(gone)), None),
            "the page that says the file is gone is on screen, not its document"
        );
        assert!(
            super::place_lost(&place(Some(gone)), Some(std::path::Path::new(kept))),
            "a place of another file, removed"
        );
        assert!(!super::place_lost(&place(Some(kept)), open));
        assert!(
            !super::place_lost(&place(None), open),
            "a page with no file"
        );
    }

    #[test]
    fn the_hidden_files_notice_names_the_new_state() {
        assert_eq!(super::hidden_notice(true), "Showing hidden files");
        assert_eq!(super::hidden_notice(false), "Hidden files out of the way");
    }

    #[test]
    fn a_standing_selection_is_not_a_drag() {
        assert!(
            !super::selection_drag(false, false),
            "an editing key left the selection and its anchor, the button up"
        );
        assert!(
            super::selection_drag(true, true),
            "the button held since the press that grabbed the anchor"
        );
        assert!(
            !super::selection_drag(true, false),
            "the button held by a press that grabbed nothing, a row of the sidebar after an editing key"
        );
        assert!(!super::selection_drag(false, false));
    }
}
