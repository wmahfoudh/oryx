//! The parts the dialogs are made of, and the tabs and the pills that
//! the sidebar shares with them. Each part is painted here and nowhere
//! else, so two dialogs cannot look apart. Sizes are in the painter's
//! logical pixels.

use std::cell::RefCell;

use crate::paint::painter::{Drawn, Painter};
use crate::style::fonts::BODY_FAMILY;
use crate::style::theme::{contrast, Preview, Rgba, Theme};
use crate::ui::icons::{self, Sign};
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
pub const CAP_H: f32 = 18.0;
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
    centered_top_in(painter, BODY_FAMILY, y, h, size, weight)
}

/// The same for a line of `family`.
pub fn centered_top_in(
    painter: &mut Painter,
    family: &str,
    y: f32,
    h: f32,
    size: f32,
    weight: u16,
) -> f32 {
    let (top, bottom) = painter.cap_bounds(family, size, weight);
    y + (h - (bottom - top)) / 2.0 - top
}

/// A part over the page that keeps what it painted: each has a copy of
/// its own, since a notice shows beside an open panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// The search panel, the go to line field or the path field: one
    /// of them shows at a time.
    Panel,
    Notice,
}

/// What a part painted through `still`, with the painter's scale and
/// the key it was painted from.
type Kept = Option<(Vec<u32>, Drawn)>;

thread_local! {
    static STILL: RefCell<[Kept; 2]> = const { RefCell::new([None, None]) };
}

/// Paints what a part over the page shows that no typed key changes:
/// the frame, the boxes and the signs of a panel, a notice whole. Such
/// a part is painted at each frame while it shows, and its rounded
/// fills are most of its cost: 0.8 ms of 1.0 for the search panel at a
/// scale of 1.3. The pixels are kept with `key`, which holds each thing
/// they are painted from, and a frame with the same key copies them. A
/// painter that has drawn something paints the part itself: the copy
/// is the whole of what a painter drew. `paint` does not call `still`.
pub fn still(painter: &mut Painter, slot: Slot, key: &[u32], paint: impl FnOnce(&mut Painter)) {
    if painter.dirty().is_some() {
        paint(painter);
        return;
    }
    let scale = painter.scale().to_bits();
    let kept = STILL.with_borrow_mut(|slots| slots[slot as usize].take());
    if let Some((from, drawn)) = kept {
        if from.split_first() == Some((&scale, key)) && painter.put(&drawn) {
            STILL.with_borrow_mut(|slots| slots[slot as usize] = Some((from, drawn)));
            return;
        }
    }
    paint(painter);
    let from = std::iter::once(scale).chain(key.iter().copied()).collect();
    let kept = painter.drawn().map(|drawn| (from, drawn));
    STILL.with_borrow_mut(|slots| slots[slot as usize] = kept);
}

/// A color as a word of a key of `still`.
pub fn color_key(color: Rgba) -> u32 {
    u32::from_be_bytes([color.r, color.g, color.b, color.a])
}

/// The colors a panel's frame and its boxes are painted from, as words
/// of a key of `still`.
pub fn panel_key(theme: &Theme) -> [u32; 4] {
    let ui = &theme.ui;
    [
        ui.overlay_bg,
        ui.overlay_fg,
        ui.sidebar_dir,
        theme.alerts.caution,
    ]
    .map(color_key)
}

/// A rectangle as words of a key of `still`.
pub fn rect_key(rect: (f32, f32, f32, f32)) -> [u32; 4] {
    [rect.0, rect.1, rect.2, rect.3].map(f32::to_bits)
}

/// The height of a field's box in a panel.
pub const FIELD_H: f32 = 30.0;
/// The corners of such a box.
pub const FIELD_RADIUS: f32 = 6.0;
/// The fill of a field's box, a share of the text's color.
const FIELD_FILL: f32 = 0.06;

/// What the outline of a field's box says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// Another part has the keys: no outline.
    Rest,
    /// The field has the keys: the accent.
    Keys,
    /// The field's text is refused: a regex that does not compile, a
    /// name that is taken, a hex that is no color.
    Wrong,
}

/// The box of a field, over a panel: a faint fill, and the outline of
/// its state.
pub fn field_box(
    painter: &mut Painter,
    theme: &Theme,
    rect: (f32, f32, f32, f32),
    radius: f32,
    state: Field,
) {
    let (x, y, w, h) = rect;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let fill = with_alpha(theme.ui.overlay_fg, FIELD_FILL);
    painter.fill(x, y, w, h, radius, fill);
    let edge = match state {
        Field::Rest => return,
        Field::Keys => theme.ui.sidebar_dir,
        Field::Wrong => theme.alerts.caution,
    };
    // Half a pixel inside, as the frame of a dialog.
    painter.stroke(x + 0.5, y + 0.5, w - 1.0, h - 1.0, radius, 1.0, edge);
}

/// Draws `sign` in a square `side` wide whose top left is at `x`, `y`.
pub fn sign(painter: &mut Painter, which: Sign, x: f32, y: f32, side: f32, color: Rgba) {
    let pixels = (side * painter.scale()).round() as u32;
    if let Some(mask) = icons::sign(which, pixels) {
        painter.mask(x, y, mask.width, &mask.alpha, color);
    }
}

/// A key of a footer: the name in its frame, then what the key does.
pub type Hint = (&'static str, &'static str);

/// The width of a key's frame. A short name gets a square.
pub fn cap_width(painter: &mut Painter, name: &str) -> f32 {
    let name_w = painter.measure(name, BODY_FAMILY, CAP_TEXT, 400);
    (name_w + 2.0 * CAP_PAD).max(CAP_H).ceil()
}

/// Draws a key's name in a frame `w` wide whose top left is at `x`, `y`.
pub fn key_cap(painter: &mut Painter, x: f32, y: f32, w: f32, name: &str, fg: Rgba) {
    key_cap_in(painter, x, y, w, name, fg, fg);
}

/// The same with the name in a color of its own, `ink`: the frame
/// stays the one of the panel's text, `fg`.
pub fn key_cap_in(painter: &mut Painter, x: f32, y: f32, w: f32, name: &str, fg: Rgba, ink: Rgba) {
    painter.fill(x, y, w, CAP_H, 4.0, faint(fg));
    let name_w = painter.measure(name, BODY_FAMILY, CAP_TEXT, 400);
    let top = centered_top(painter, y, CAP_H, CAP_TEXT, 400);
    let left = x + (w - name_w) / 2.0;
    painter.text(left, top, name, BODY_FAMILY, CAP_TEXT, 400, ink);
}

/// The width a key takes with its word.
pub fn hint_width(painter: &mut Painter, hint: Hint) -> f32 {
    hint_widths(painter, &[hint])[0]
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

    fn canvas(theme: &Theme, draw: impl FnOnce(&mut Painter)) -> Pixmap {
        let mut fonts = FontStore::new();
        let mut pixmap = Pixmap::new(120, 50).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        painter.fill(0.0, 0.0, 120.0, 50.0, 0.0, theme.ui.overlay_bg);
        draw(&mut painter);
        drop(painter);
        pixmap
    }

    fn rgb_at(pixmap: &Pixmap, x: u32, y: u32) -> (u8, u8, u8) {
        let p = pixmap.pixel(x, y).unwrap();
        (p.red(), p.green(), p.blue())
    }

    /// A field's box has its fill in each state, and the outline of
    /// its state: none at rest, the accent with the keys, the caution
    /// color for a text that is refused.
    #[test]
    fn a_fields_box_has_the_outline_of_its_state() {
        let theme = Theme::default_dark();
        let ui = &theme.ui;
        let rgb = |c: Rgba| (c.r, c.g, c.b);
        let rect = (10.0, 10.0, 100.0, FIELD_H);
        let shot =
            |state: Field| canvas(&theme, |p| field_box(p, &theme, rect, FIELD_RADIUS, state));
        let (rest, keys, wrong) = (shot(Field::Rest), shot(Field::Keys), shot(Field::Wrong));
        // The fill is the painter's own mix of the text's color over
        // the panel: read where it is painted.
        let fill = rgb_at(&rest, 60, 25);
        assert_ne!(fill, rgb(ui.overlay_bg), "the fill shows");
        for (name, pixmap) in [("rest", &rest), ("keys", &keys), ("wrong", &wrong)] {
            assert_eq!(rgb_at(pixmap, 60, 25), fill, "{name}: the fill");
            assert_eq!(rgb_at(pixmap, 60, 5), rgb(ui.overlay_bg), "{name}: outside");
        }
        // The top edge, at the middle of the box's width.
        assert_eq!(rgb_at(&rest, 60, 10), fill, "no outline at rest");
        assert_eq!(rgb_at(&keys, 60, 10), rgb(ui.sidebar_dir));
        assert_eq!(rgb_at(&wrong, 60, 10), rgb(theme.alerts.caution));
        // A box with no room paints nothing.
        let none = canvas(&theme, |p| {
            field_box(
                p,
                &theme,
                (10.0, 10.0, 0.0, FIELD_H),
                FIELD_RADIUS,
                Field::Keys,
            );
            field_box(
                p,
                &theme,
                (10.0, 10.0, -5.0, FIELD_H),
                FIELD_RADIUS,
                Field::Keys,
            );
        });
        assert_eq!(rgb_at(&none, 10, 25), rgb(ui.overlay_bg));
    }

    /// In each shipped theme the fill of a field's box shows on the
    /// panel, and the accent outline shows on the fill.
    #[test]
    fn a_fields_box_shows_in_each_shipped_theme() {
        for entry in theme::scan(std::path::Path::new("themes")) {
            let ui = theme::load_file(&entry.path).unwrap().ui;
            let fill = over(with_alpha(ui.overlay_fg, FIELD_FILL), ui.overlay_bg);
            let shows = contrast(fill, ui.overlay_bg);
            assert!(shows >= 1.05, "{}: the fill at {shows:.2}", entry.name);
            let edge = contrast(ui.sidebar_dir, fill);
            assert!(edge >= 1.9, "{}: the outline at {edge:.2}", entry.name);
        }
    }

    /// A key's name can have a color of its own, and its frame stays
    /// the one of the panel's text.
    #[test]
    fn a_keys_name_can_have_its_own_color() {
        let theme = Theme::default_dark();
        let fg = theme.ui.overlay_fg;
        let red = theme.alerts.caution;
        let plain = canvas(&theme, |p| key_cap(p, 10.0, 10.0, 34.0, "D", fg));
        let inked = canvas(&theme, |p| key_cap_in(p, 10.0, 10.0, 34.0, "D", fg, red));
        // A corner of the frame, clear of the letter.
        assert_eq!(rgb_at(&plain, 13, 12), rgb_at(&inked, 13, 12), "one frame");
        let reddest = |pixmap: &Pixmap| {
            (10..44)
                .flat_map(|x| (10..28).map(move |y| (x, y)))
                .map(|(x, y)| rgb_at(pixmap, x, y))
                .map(|(r, g, _)| i32::from(r) - i32::from(g))
                .max()
                .unwrap()
        };
        assert!(reddest(&inked) > reddest(&plain) + 60, "the letter is red");
    }

    /// A sign is drawn in the color asked, inside its square.
    #[test]
    fn a_sign_is_drawn_in_its_square() {
        let theme = Theme::default_dark();
        let fg = theme.ui.overlay_fg;
        for which in Sign::ALL {
            let shot = canvas(&theme, |p| sign(p, which, 20.0, 20.0, 12.0, fg));
            let ground = rgb_at(&shot, 2, 2);
            let mut inside = 0;
            for x in 0..120 {
                for y in 0..50 {
                    if rgb_at(&shot, x, y) != ground {
                        assert!(
                            (20..32).contains(&x) && (20..32).contains(&y),
                            "{which:?} at {x}, {y}"
                        );
                        inside += 1;
                    }
                }
            }
            assert!(inside > 10, "{which:?} has ink: {inside}");
        }
    }

    /// The still part of a panel is painted once for a key and copied
    /// after it, pixel for pixel. Another key, another scale, another
    /// canvas or a painter that has drawn already paints it again.
    #[test]
    fn the_still_part_is_painted_once_for_a_key() {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let rect = (10.0, 10.0, 80.0, 30.0);
        let paints = std::cell::Cell::new(0);
        let mut shot = |key: &[u32], scale: f32, size: (u32, u32), first: bool| {
            let mut pixmap = Pixmap::new(size.0, size.1).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, scale);
            if first {
                painter.fill(0.0, 0.0, 5.0, 5.0, 0.0, theme.ui.overlay_bg);
            }
            still(&mut painter, Slot::Panel, key, |p| {
                paints.set(paints.get() + 1);
                frame(p, &theme, rect);
                field_box(p, &theme, (16.0, 14.0, 60.0, 20.0), 5.0, Field::Keys);
            });
            let dirty = painter.dirty();
            drop(painter);
            (pixmap.data().to_vec(), dirty)
        };
        let a = shot(&[1, 7], 1.0, (120, 60), false);
        assert_eq!(paints.get(), 1);
        let b = shot(&[1, 7], 1.0, (120, 60), false);
        assert_eq!(paints.get(), 1, "the same key copies");
        assert!(a.0 == b.0, "the copy has the pixels of the paint");
        assert_eq!(a.1, b.1, "and its painted bounds");
        shot(&[1, 8], 1.0, (120, 60), false);
        assert_eq!(paints.get(), 2, "another key paints");
        shot(&[1, 8], 1.25, (120, 60), false);
        assert_eq!(paints.get(), 3, "another scale paints");
        shot(&[1, 8], 1.25, (130, 60), false);
        assert_eq!(paints.get(), 4, "another canvas paints");
        shot(&[1, 8], 1.25, (130, 60), false);
        assert_eq!(paints.get(), 4);
        shot(&[1, 8], 1.25, (130, 60), true);
        assert_eq!(paints.get(), 5, "a painter that has drawn paints");
        shot(&[1, 8], 1.25, (130, 60), false);
        assert_eq!(paints.get(), 5, "and the copy of before stays");
        // A notice beside the panel has a copy of its own.
        let notices = std::cell::Cell::new(0);
        let mut other = FontStore::new();
        for _ in 0..3 {
            let mut pixmap = Pixmap::new(130, 60).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut other, None, 1.25);
            still(&mut painter, Slot::Notice, &[4], |p| {
                notices.set(notices.get() + 1);
                frame(p, &theme, rect);
            });
            drop(painter);
            shot(&[1, 8], 1.25, (130, 60), false);
        }
        assert_eq!((notices.get(), paints.get()), (1, 5));
    }
}
