//! The parts the dialogs are made of, and the tabs and the pills that
//! the sidebar shares with them. Each part is painted here and nowhere
//! else, so two dialogs cannot look apart. Sizes are in the painter's
//! logical pixels.

use crate::paint::painter::Painter;
use crate::style::fonts::BODY_FAMILY;
use crate::style::theme::{contrast, Preview, Rgba, Theme};
use crate::ui::overlay::{self, accent_fill, hover_pill, secondary, with_alpha, HEADER_H};

/// A dialog's width, in a window that has room for it.
pub const PANEL_W: f32 = 420.0;
/// The text of a dialog starts and ends this far from its two sides:
/// the title, the labels, the values, the lines and the keys.
pub const MARGIN: f32 = 16.0;
const RADIUS: f32 = 8.0;
/// The height of a row of the sidebar and of a dialog.
pub const ROW_H: f32 = 30.0;
/// The size of a row's text and of a tab's label.
pub const TEXT: f32 = 15.0;
/// The top of a row's text under the top of the row.
pub const ROW_TEXT_Y: f32 = 5.0;
/// Inset of a pill from both sides of its panel, and of the first and
/// the last tab from them.
pub const INSET: f32 = 6.0;
/// The bar at the left of the current row's pill.
const BAR_W: f32 = 3.0;
pub const TABS_H: f32 = 34.0;
/// The gap between two tabs.
pub const TAB_GAP: f32 = 12.0;
const TITLE: f32 = 16.0;
/// The text of a help line and of a key's word.
pub const LINE_TEXT: f32 = 12.0;
const CAP_TEXT: f32 = 11.0;
/// A key in its frame: the height, and the air at each side of the name.
const CAP_H: f32 = 18.0;
const CAP_PAD: f32 = 5.0;
/// Between a key's frame and its word, then between two keys of a line
/// and between two lines of keys.
const CAP_GAP: f32 = 6.0;
const HINT_GAP: f32 = 16.0;
const HINT_LEAD: f32 = 6.0;
/// A footer of keys alone: the place of the keys under its line, and
/// the air under them.
const KEYS_ALONE_Y: f32 = 12.0;
pub const FOOT_AIR: f32 = 12.0;
pub const SWITCH_W: f32 = 30.0;
const SWITCH_H: f32 = 16.0;
const KNOB: f32 = 12.0;
const CHIP_W: f32 = 34.0;
const CHIP_H: f32 = 20.0;

/// The fill of a key's frame and of a switch that is off, the outline
/// of a dialog and the line above its footer: the text's color at 12%.
/// The theme's `overlay_highlight` is 1.07 to 1 against the dialog in
/// one shipped theme, and 1.00 to 1 against the current row's pill in
/// another.
pub fn faint(fg: Rgba) -> Rgba {
    hover_pill(fg)
}

/// The least contrast of the accent on the current row's pill for the
/// row's text to take it.
const ACCENT_READS: f32 = 3.0;

/// The color of the text and the mark of the current row, over a panel
/// of the color `ground`: the accent, or the panel's own text color `fg`
/// in a theme whose accent is too faint on its pill. The pill and its
/// bar mark the row there.
pub fn current_text(accent: Rgba, fg: Rgba, ground: Rgba) -> Rgba {
    let pill = over(accent_fill(accent), ground);
    if contrast(accent, pill) < ACCENT_READS {
        fg
    } else {
        accent
    }
}

/// What marks a row of the sidebar or of a dialog.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pill {
    /// The current row, with a bar at its left, in this accent color.
    Current(Rgba),
    /// The row under the pointer, from this text color.
    Pointed(Rgba),
}

/// Marks the row at `y` of a panel that starts at `x` and is `w` wide.
pub fn pill(painter: &mut Painter, x: f32, y: f32, w: f32, pill: Pill) {
    pill_in(painter, x, y, w, ROW_H, pill);
}

/// Marks a row of the height `row_h`, as `pill` marks a dialog's row.
pub fn pill_in(painter: &mut Painter, x: f32, y: f32, w: f32, row_h: f32, pill: Pill) {
    let (left, width) = (x + INSET, w - 2.0 * INSET);
    let color = match pill {
        Pill::Current(accent) => accent_fill(accent),
        Pill::Pointed(fg) => hover_pill(fg),
    };
    painter.fill(left, y + 1.0, width, row_h - 2.0, 5.0, color);
    if let Pill::Current(accent) = pill {
        // The bar spans the pill's straight edge, between its rounded
        // corners.
        painter.fill(left, y + 6.0, BAR_W, row_h - 12.0, 1.5, accent);
    }
}

/// One tab in its cell, from `cell.0` to `cell.1`: the label centered,
/// the active one in full color with an accent underline across its
/// cell, another at 60%. A label wider than its cell is cut.
pub fn tab(
    painter: &mut Painter,
    label: &str,
    cell: (f32, f32),
    top: f32,
    active: bool,
    fg: Rgba,
    accent: Rgba,
) {
    let (x0, x1) = cell;
    let color = if active { fg } else { secondary(fg) };
    let text = truncated(painter, label, BODY_FAMILY, x1 - x0);
    let text_w = painter.measure(&text, BODY_FAMILY, TEXT, 400);
    let tx = (x0 + ((x1 - x0 - text_w) / 2.0).max(0.0)).floor();
    painter.text(tx, top + 7.0, &text, BODY_FAMILY, TEXT, 400, color);
    if active {
        painter.fill(x0, top + TABS_H - 2.0, x1 - x0, 2.0, 1.0, accent);
    }
}

/// The cells of `N` tabs of one width in a panel that starts at `x` and
/// is `w` wide.
pub fn cells<const N: usize>(x: f32, w: f32) -> [(f32, f32); N] {
    let gaps = TAB_GAP * N.saturating_sub(1) as f32;
    let cell = ((w - 2.0 * INSET - gaps) / N.max(1) as f32).max(0.0);
    std::array::from_fn(|slot| {
        let left = x + INSET + slot as f32 * (cell + TAB_GAP);
        (left, left + cell)
    })
}

/// A dialog's panel: its shadow, its fill and its outline.
pub fn frame(painter: &mut Painter, theme: &Theme, rect: (f32, f32, f32, f32)) {
    let (x, y, w, h) = rect;
    overlay::panel_shadow(painter, x, y, w, h, RADIUS);
    painter.fill(x, y, w, h, RADIUS, theme.ui.overlay_bg);
    let edge = faint(theme.ui.overlay_fg);
    // Half a pixel inside, so the line is on whole pixels at a scale
    // of 1.
    painter.stroke(x + 0.5, y + 0.5, w - 1.0, h - 1.0, RADIUS, 1.0, edge);
}

/// A title cut with an ellipsis to the `room` it has in its header.
pub fn fitted_title(painter: &mut Painter, text: &str, room: f32) -> String {
    fit(text, room, |text| {
        painter.advances(text, BODY_FAMILY, TITLE, 700)
    })
}

/// The width of a title.
pub fn title_width(painter: &mut Painter, text: &str) -> f32 {
    painter.measure(text, BODY_FAMILY, TITLE, 700)
}

/// A dialog's title, at the left of its header.
pub fn title(painter: &mut Painter, theme: &Theme, x: f32, y: f32, text: &str) {
    let top = centered_top(painter, y, HEADER_H, TITLE, 700);
    let color = theme.ui.overlay_fg;
    painter.text(x + MARGIN, top, text, BODY_FAMILY, TITLE, 700, color);
}

/// The line above a dialog's footer.
pub fn rule(painter: &mut Painter, theme: &Theme, x: f32, y: f32, w: f32) {
    painter.fill(x + 1.0, y, w - 2.0, 1.0, 0.0, faint(theme.ui.overlay_fg));
}

/// The top a line of body text takes so its capitals are centered in a
/// box of `h` starting at `y`, from the measured ink of a capital.
pub fn centered_top(painter: &mut Painter, y: f32, h: f32, size: f32, weight: u16) -> f32 {
    let (top, bottom) = painter.cap_bounds(BODY_FAMILY, size, weight);
    y + (h - (bottom - top)) / 2.0 - top
}

/// A key of a footer: the name in its frame, then what the key does.
pub type Hint = (&'static str, &'static str);

/// The width of a key's frame. A short name gets a square.
fn cap_width(painter: &mut Painter, name: &str) -> f32 {
    let name_w = painter.measure(name, BODY_FAMILY, CAP_TEXT, 400);
    (name_w + 2.0 * CAP_PAD).max(CAP_H).ceil()
}

/// Draws a key's name in a frame `w` wide whose top left is at `x`, `y`.
pub fn key_cap(painter: &mut Painter, x: f32, y: f32, w: f32, name: &str, fg: Rgba) {
    painter.fill(x, y, w, CAP_H, 4.0, faint(fg));
    let name_w = painter.measure(name, BODY_FAMILY, CAP_TEXT, 400);
    let top = centered_top(painter, y, CAP_H, CAP_TEXT, 400);
    let left = x + (w - name_w) / 2.0;
    painter.text(left, top, name, BODY_FAMILY, CAP_TEXT, 400, fg);
}

/// Where each key of a footer goes in a `room`: its line and its x. A
/// key that has no room left on a line starts the next one.
fn hint_places(widths: &[f32], room: f32) -> Vec<(usize, f32)> {
    let (mut line, mut x) = (0, 0.0);
    widths
        .iter()
        .map(|width| {
            if x > 0.0 && x + width > room {
                line += 1;
                x = 0.0;
            }
            let place = (line, x);
            x += width + HINT_GAP;
            place
        })
        .collect()
}

fn hint_widths(painter: &mut Painter, hints: &[Hint]) -> Vec<f32> {
    hints
        .iter()
        .map(|(key, does)| {
            let word = painter.measure(does, BODY_FAMILY, LINE_TEXT, 400);
            cap_width(painter, key) + CAP_GAP + word
        })
        .collect()
}

/// How many lines the keys of a footer take in a `room`.
pub fn hint_lines(painter: &mut Painter, hints: &[Hint], room: f32) -> usize {
    let widths = hint_widths(painter, hints);
    hint_places(&widths, room)
        .last()
        .map_or(0, |(line, _)| line + 1)
}

/// The height of `lines` lines of keys.
pub fn hints_h(lines: usize) -> f32 {
    lines as f32 * (CAP_H + HINT_LEAD) - if lines > 0 { HINT_LEAD } else { 0.0 }
}

/// The height of a footer of keys alone, from its line to the panel's
/// end, with `lines` lines of keys.
pub fn keys_footer_h(lines: usize) -> f32 {
    KEYS_ALONE_Y + hints_h(lines) + FOOT_AIR
}

/// Draws the keys of a footer of keys alone whose line is at `top`, in
/// a panel that starts at `x`.
pub fn keys_footer(painter: &mut Painter, x: f32, top: f32, room: f32, keys: &[Hint], fg: Rgba) {
    hints(painter, x + MARGIN, top + KEYS_ALONE_Y, room, keys, fg);
}

/// A footer with a line of text above its keys: the top of the text
/// under the footer's line, then the top of the keys.
const HELP_Y: f32 = 9.0;
const KEYS_Y: f32 = 32.0;

/// The height of a footer with a line of text above its keys, from its
/// line to the panel's end, with `lines` lines of keys.
pub fn help_footer_h(lines: usize) -> f32 {
    KEYS_Y + hints_h(lines) + FOOT_AIR
}

/// Draws the text of such a footer whose line is at `top`, in a panel
/// that starts at `x`, cut with an ellipsis to its `room`.
pub fn help_line(painter: &mut Painter, x: f32, top: f32, room: f32, text: &str, fg: Rgba) {
    let help = fit(text, room, |text| {
        painter.advances(text, BODY_FAMILY, LINE_TEXT, 400)
    });
    let color = secondary(fg);
    painter.text(
        x + MARGIN,
        top + HELP_Y,
        &help,
        BODY_FAMILY,
        LINE_TEXT,
        400,
        color,
    );
}

/// Draws the keys of such a footer, under its text.
pub fn help_keys(painter: &mut Painter, x: f32, top: f32, room: f32, keys: &[Hint], fg: Rgba) {
    hints(painter, x + MARGIN, top + KEYS_Y, room, keys, fg);
}

/// Draws the keys of a footer from `x`, `y`.
pub fn hints(painter: &mut Painter, x: f32, y: f32, room: f32, hints: &[Hint], fg: Rgba) {
    let widths = hint_widths(painter, hints);
    let places = hint_places(&widths, room);
    for ((key, does), (line, left)) in hints.iter().zip(places) {
        let (kx, ky) = (x + left, y + line as f32 * (CAP_H + HINT_LEAD));
        let cap_w = cap_width(painter, key);
        key_cap(painter, kx, ky, cap_w, key, fg);
        let top = centered_top(painter, ky, CAP_H, LINE_TEXT, 400);
        let word_x = kx + cap_w + CAP_GAP;
        painter.text(
            word_x,
            top,
            does,
            BODY_FAMILY,
            LINE_TEXT,
            400,
            secondary(fg),
        );
    }
}

/// The switch of a row of two states, its right end at `right`, in the
/// row at `row_top`.
pub fn switch(painter: &mut Painter, theme: &Theme, right: f32, row_top: f32, on: bool) {
    let ui = &theme.ui;
    let (x, y) = (right - SWITCH_W, row_top + (ROW_H - SWITCH_H) / 2.0);
    let air = (SWITCH_H - KNOB) / 2.0;
    let (track, knob, knob_x) = if on {
        (ui.sidebar_dir, ui.sidebar_bg, right - air - KNOB)
    } else {
        (faint(ui.overlay_fg), secondary(ui.overlay_fg), x + air)
    };
    painter.fill(x, y, SWITCH_W, SWITCH_H, SWITCH_H / 2.0, track);
    painter.disc(knob_x + KNOB / 2.0, y + SWITCH_H / 2.0, KNOB / 2.0, knob);
}

/// The arrow beside a value, centered at `cx` in the row at `row_top`:
/// `‹` when `left`, else `›`. Its two strokes meet, so its color is
/// mixed beforehand: two strokes of a clear color are darker where they
/// meet.
pub fn arrow(painter: &mut Painter, theme: &Theme, cx: f32, row_top: f32, left: bool) {
    let cy = row_top + ROW_H / 2.0;
    let color = over(secondary(theme.ui.overlay_fg), theme.ui.overlay_bg);
    let reach = if left { 2.0 } else { -2.0 };
    let tip = (cx - reach, cy);
    for dy in [-4.0, 4.0] {
        painter.line(cx + reach, cy + dy, tip.0, tip.1, 1.3, color);
    }
}

/// `color` as it looks over an opaque `ground`.
fn over(color: Rgba, ground: Rgba) -> Rgba {
    let share = f32::from(color.a) / 255.0;
    let mix = |c: u8, g: u8| (f32::from(c) * share + f32::from(g) * (1.0 - share)).round() as u8;
    Rgba {
        r: mix(color.r, ground.r),
        g: mix(color.g, ground.g),
        b: mix(color.b, ground.b),
        a: 255,
    }
}

/// The room a chip takes before the name of its theme.
pub const CHIP_ROOM: f32 = CHIP_W + 9.0;

/// The outline of a chip and of a swatch, a share of the text's color:
/// it shows a color that is the dialog's own.
pub const SWATCH_EDGE: f32 = 0.25;

/// A color in a box with round corners and the outline of a swatch.
pub fn swatch(
    painter: &mut Painter,
    fg: Rgba,
    rect: (f32, f32, f32, f32),
    radius: f32,
    color: Rgba,
) {
    let (x, y, w, h) = rect;
    painter.fill(x, y, w, h, radius, color);
    let edge = with_alpha(fg, SWATCH_EDGE);
    painter.stroke(x + 0.5, y + 0.5, w - 1.0, h - 1.0, radius, 1.0, edge);
}

/// A theme in small, at `x` in the row at `row_top`: two letters in its
/// text color over its background, and a dot in the color of its first
/// heading. The outline shows a chip of the dialog's own color.
pub fn theme_chip(painter: &mut Painter, theme: &Theme, x: f32, row_top: f32, colors: Preview) {
    let y = row_top + (ROW_H - CHIP_H) / 2.0;
    painter.fill(x, y, CHIP_W, CHIP_H, 5.0, colors.background);
    let edge = with_alpha(theme.ui.overlay_fg, SWATCH_EDGE);
    painter.stroke(x + 0.5, y + 0.5, CHIP_W - 1.0, CHIP_H - 1.0, 5.0, 1.0, edge);
    let top = centered_top(painter, y, CHIP_H, 10.0, 700);
    painter.text(
        x + 6.0,
        top,
        "Aa",
        BODY_FAMILY,
        10.0,
        700,
        colors.foreground,
    );
    painter.disc(x + CHIP_W - 8.5, y + CHIP_H / 2.0, 2.75, colors.heading);
}

/// Shortens a text of a row with an ellipsis to fit the width it has.
pub fn truncated(painter: &mut Painter, text: &str, family: &str, avail: f32) -> String {
    fit(text, avail, |text| {
        painter.advances(text, family, TEXT, 400)
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::fonts::FontStore;
    use crate::style::theme;
    use tiny_skia::Pixmap;

    #[test]
    fn a_key_with_no_room_left_starts_the_next_line() {
        assert_eq!(hint_places(&[], 100.0), []);
        let one = [(0, 0.0), (0, 40.0 + HINT_GAP)];
        assert_eq!(hint_places(&[40.0, 40.0], 80.0 + HINT_GAP), one);
        let two = [(0, 0.0), (1, 0.0), (1, 40.0 + HINT_GAP)];
        assert_eq!(hint_places(&[60.0, 40.0, 10.0], 70.0), two);
        // A key wider than the room has a line of its own, the first
        // one with no empty line above it.
        assert_eq!(hint_places(&[90.0, 90.0], 70.0), [(0, 0.0), (1, 0.0)]);
        assert_eq!(hints_h(0), 0.0);
        assert_eq!(hints_h(1), CAP_H);
        assert_eq!(hints_h(2), 2.0 * CAP_H + HINT_LEAD);
    }

    #[test]
    fn the_cells_of_the_tabs_have_one_width_between_the_insets() {
        let cells = cells::<3>(100.0, 420.0);
        assert_eq!(cells[0].0, 100.0 + INSET);
        assert_eq!(cells[2].1, 520.0 - INSET);
        for (left, right) in cells {
            assert_eq!(right - left, (420.0 - 2.0 * INSET - 2.0 * TAB_GAP) / 3.0);
        }
        // A panel with no room for them gives cells with no width.
        for (left, right) in super::cells::<3>(0.0, 10.0) {
            assert_eq!(left, right);
        }
    }

    /// The text of the current row reads in each shipped theme: at 3 to
    /// 1 where the accent has it, else in the text color of the panel.
    #[test]
    fn the_current_rows_text_is_the_accent_where_it_reads() {
        let mut plain = Vec::new();
        for entry in theme::scan(std::path::Path::new("themes")) {
            let ui = theme::load_file(&entry.path).unwrap().ui;
            let color = current_text(ui.sidebar_dir, ui.overlay_fg, ui.overlay_bg);
            let pill = over(accent_fill(ui.sidebar_dir), ui.overlay_bg);
            if color == ui.sidebar_dir {
                assert!(contrast(color, pill) >= ACCENT_READS, "{}", entry.name);
            } else {
                assert_eq!(color, ui.overlay_fg, "{}", entry.name);
                assert!(
                    contrast(color, pill) > contrast(ui.sidebar_dir, pill),
                    "{}",
                    entry.name
                );
                plain.push(entry.name);
            }
        }
        assert_eq!(
            plain,
            [
                "ayu-light",
                "everforest-light",
                "rose-pine-dawn",
                "solarized-dark",
                "solarized-light"
            ]
        );
    }

    /// A switch has its knob at the right over the accent when it is
    /// on, and at the left over a faint track when it is off.
    #[test]
    fn a_switch_shows_its_state() {
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let mut at = |on: bool, x: u32| {
            let mut pixmap = Pixmap::new(60, 30).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            painter.fill(0.0, 0.0, 60.0, 30.0, 0.0, theme.ui.overlay_bg);
            switch(&mut painter, &theme, 45.0, 0.0, on);
            drop(painter);
            let pixel = pixmap.pixel(x, 15).unwrap();
            (pixel.red(), pixel.green(), pixel.blue())
        };
        let rgb = |c: Rgba| (c.r, c.g, c.b);
        let ui = &theme.ui;
        assert_eq!(at(true, 23), rgb(ui.sidebar_dir), "on: the track");
        assert_eq!(at(true, 37), rgb(ui.sidebar_bg), "on: the knob");
        let off = at(false, 37);
        assert_ne!(off, rgb(ui.sidebar_dir), "off: the track");
        assert_ne!(off, rgb(ui.overlay_bg), "off: the track shows");
        assert_ne!(at(false, 23), off, "off: the knob");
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
        let cut = truncated(&mut painter, title, BODY_FAMILY, 200.0);
        assert!(cut.ends_with('\u{2026}'), "the title is cut: {cut}");
        assert!(
            title.starts_with(cut.trim_end_matches('\u{2026}')),
            "cut at its end in reading order, so the beginning shows: {cut}"
        );
        let width = painter.measure(&cut, BODY_FAMILY, TEXT, 400);
        assert!(width <= 200.0, "the cut title fits the row: {width}");
    }
}
