//! Line numbers in the left margin of a file of lines: a code file, a
//! text file, a markdown file in the editor.
//!
//! The numbers are painted with the band, from the block table's line
//! positions, and are no part of the layout: no run carries them, so
//! selection, copy, the caret and the PDF never see them, and an edit
//! renumbers them by repainting. A wrapped line has one position in the
//! table, its first row, so it gets one number. The layout's only part
//! is the room: `ViewConfig::gutter` widens the left margin when the
//! digits do not fit the margin the page already has.

use cosmic_text::{Attrs, Buffer, Color, Family, Metrics, Shaping};
use tiny_skia::Pixmap;

use crate::doc::model::{BlockKind, Document};
use crate::layout::{code_lines_in, metrics, relative_y, DocY, LayoutDoc, LineSeat};
use crate::paint::band::blend_buffer;
use crate::paint::painter::round_rect;
use crate::style::fonts::FontStore;
use crate::style::theme::{contrast, Rgba, Theme};

/// The numbers' size over the text's: a little smaller, so they read as
/// a margin note and five digits fit the usual margin.
pub const SCALE: f32 = 0.85;
/// Space between the numbers and the text, in ems of the numbers' size.
const GAP: f32 = 1.0;
/// Space between the window's edge and the widest number, in the same ems.
const INSET: f32 = 0.5;
/// The caret's line number stands in a box: its padding either side of
/// the digits, its height, and its corners, in the same ems. The padding
/// stays under the inset and under half the gap, so the box clears the
/// window's edge and the text.
const BOX_PAD: f32 = 0.35;
const BOX_HEIGHT: f32 = 1.25;
const BOX_RADIUS: f32 = 0.25;
/// The least contrast of the box against the page, WCAG's ratio. The
/// digits are in the page's color, so under it they are lost. The
/// shipped themes all read above it, the lowest at 2.89.
const BOX_CONTRAST: f32 = 2.0;

/// The color of the box behind the caret's line number on a page of
/// color `page`: the theme's punctuation color, a mid-tone, quieter than
/// the text. A theme that does not set it gets the default's, made for a
/// dark page, which is lost on a light one: the box then takes the
/// theme's text color, when that one reads better.
pub fn box_ink(theme: &Theme, page: Rgba) -> Rgba {
    let (quiet, text) = (theme.syntax.punctuation, theme.surface.foreground);
    let reads = contrast(quiet, page);
    if reads < BOX_CONTRAST && contrast(text, page) > reads {
        text
    } else {
        quiet
    }
}

/// True for a document whose rows are the lines of its file.
pub fn numbered(doc: &Document) -> bool {
    doc.code_file || doc.plain_file
}

/// The largest number the margin shows for `doc`: its last line's, or
/// one more when the text ends in a line break, where the editor's caret
/// can stand on the row after it and that row reads its own number.
pub fn last_number(doc: &Document) -> usize {
    let lines = match doc.blocks.first().map(|b| &b.kind) {
        Some(BlockKind::CodeBlock { lines, .. }) => lines.len(),
        _ => 0,
    };
    lines + usize::from(doc.source.ends_with('\n'))
}

/// The left margin the numbers of a file of `lines` lines need, the text
/// drawn in `family` at `text_size`: the widest number, the gap to the
/// text and the inset from the edge.
pub fn reserve(fonts: &mut FontStore, family: &str, text_size: f32, lines: usize) -> f32 {
    let size = SCALE * text_size;
    let digits = lines.max(1).to_string().len();
    // The width alone is read, which the height of a row does not
    // change: the digits are shaped in the standard row, whatever the
    // measures of the layout that will get this room.
    let row = metrics::Measures::STANDARD.row(size);
    // Digits share one width in most faces; where they do not, a zero
    // or an eight is the widest.
    let widest = ["0", "8"]
        .into_iter()
        .map(|digit| {
            let buffer = shaped(fonts, &digit.repeat(digits), family, size, row);
            line_metrics(&buffer).0
        })
        .fold(0.0, f32::max);
    widest + (GAP + INSET) * size
}

/// Paints the number of every line whose first row starts inside the
/// pixmap, which shows the document from `y_top` down.
pub(crate) fn paint(
    pixmap: &mut Pixmap,
    fonts: &mut FontStore,
    layout: &LayoutDoc,
    doc: &Document,
    color: Rgba,
    y_top: DocY,
) {
    let bottom = y_top + pixmap.height() as DocY;
    let mut baseline = None;
    for (block, lines) in code_lines_in(layout, doc, y_top..bottom) {
        for line in lines {
            let Some(seat) = layout.code_line_seat(block, line) else {
                continue;
            };
            // Every row of a file of lines has one height, so the text's
            // baseline is looked up once for the whole band.
            let baseline =
                *baseline.get_or_insert_with(|| text_baseline(fonts, layout, seat.height));
            number(pixmap, fonts, layout, seat, line, color, baseline, y_top);
        }
    }
}

/// One line's stretch of the margin, painted apart from the band: the
/// page's color, and the line's number in the page's color on a box of
/// `ink`. The editor lays it over the band on the caret's line, so the
/// caret's number is found at a glance. The editor's ink is `box_ink`.
pub struct Strip {
    /// Packed as the band's pixels are.
    pub pixels: Vec<u32>,
    pub width: u32,
    pub height: u32,
    /// The strip's top in document space, a whole pixel.
    pub y: DocY,
}

/// The strip of line `line` of code block `block`, None before the pass
/// places the block. Its number lands on the pixels the band gave it:
/// both paint from a whole-pixel top, and `blend_buffer` takes the
/// floor of a place.
pub fn strip(
    fonts: &mut FontStore,
    layout: &LayoutDoc,
    doc: &Document,
    block: usize,
    line: usize,
    paper: Rgba,
    ink: Rgba,
) -> Option<Strip> {
    if !numbered(doc) {
        return None;
    }
    let seat = layout.code_line_seat(block, line)?;
    let y = seat.y.floor();
    // Up to the middle of the gap, clear of the text's first glyph, and
    // the row's own height, clear of the numbers above and below.
    let width = (seat.x - 0.5 * GAP * SCALE * layout.code_size)
        .floor()
        .max(1.0) as u32;
    let height = ((seat.y + DocY::from(seat.height)).floor() - y).max(1.0) as u32;
    let mut pixmap = Pixmap::new(width, height)?;
    pixmap.fill(tiny_skia::Color::from_rgba8(paper.r, paper.g, paper.b, 255));
    let size = SCALE * layout.code_size;
    let mut digits = shaped(
        fonts,
        &(line + 1).to_string(),
        &layout.code_family,
        size,
        layout.measures().row(size),
    );
    let (digits_w, own_baseline) = line_metrics(&digits);
    let right = seat.x - GAP * size;
    let origin_y = relative_y(
        seat.y + DocY::from(text_baseline(fonts, layout, seat.height)) - DocY::from(own_baseline),
        y,
    );
    let (pad, box_h) = (BOX_PAD * size, (BOX_HEIGHT * size).min(height as f32));
    // The box is centered on the digits' ink, not on the row: digits
    // stand on the baseline with nothing under it, so the row's middle
    // lies below theirs, by more as the size grows.
    let middle = ink_rows(fonts, &mut digits).map_or(
        relative_y(seat.y, y) + seat.height / 2.0,
        |(first, last)| origin_y.floor() + (first + last + 1) as f32 / 2.0,
    );
    let top = (middle - box_h / 2.0).clamp(0.0, height as f32 - box_h);
    let left = right - digits_w - pad;
    if let Some(path) = round_rect(left, top, right + pad - left, box_h, BOX_RADIUS * size) {
        let mut fill = tiny_skia::Paint::default();
        fill.set_color_rgba8(ink.r, ink.g, ink.b, 255);
        fill.anti_alias = true;
        pixmap.fill_path(
            &path,
            &fill,
            tiny_skia::FillRule::Winding,
            tiny_skia::Transform::identity(),
            None,
        );
    }
    blend_buffer(
        &mut pixmap,
        fonts,
        &mut digits,
        Color::rgba(paper.r, paper.g, paper.b, paper.a),
        right - digits_w,
        origin_y,
    );
    let pixels = pixmap
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| super::pixel(px[0], px[1], px[2]))
        .collect();
    Some(Strip {
        pixels,
        width,
        height,
        y,
    })
}

/// Where the engine seats the text's baseline below a row's top: the
/// file's face at the text's size in a row `row_height` tall.
fn text_baseline(fonts: &mut FontStore, layout: &LayoutDoc, row_height: f32) -> f32 {
    let buffer = Buffer::new(
        &mut fonts.font_system,
        Metrics::new(layout.code_size, row_height),
    );
    let buffer = with_text(fonts, buffer, "0", &layout.code_family);
    line_metrics(&buffer).1
}

/// The first and last pixel rows a shaped buffer's glyphs cover, counted
/// from the buffer's origin; None for a buffer with no ink.
fn ink_rows(fonts: &mut FontStore, buffer: &mut Buffer) -> Option<(i32, i32)> {
    let mut rows: Option<(i32, i32)> = None;
    buffer.draw(
        &mut fonts.font_system,
        &mut fonts.swash,
        Color::rgb(0xFF, 0xFF, 0xFF),
        |_, y, _, h, c| {
            if c.a() > 0 {
                let (first, last) = (y, y + h as i32 - 1);
                rows = Some(rows.map_or((first, last), |(f, l)| (f.min(first), l.max(last))));
            }
        },
    );
    rows
}

/// Paints the number of line `line`, seated at `seat`, right-aligned
/// against the gap and on the baseline of the line's first row.
#[allow(clippy::too_many_arguments)]
fn number(
    pixmap: &mut Pixmap,
    fonts: &mut FontStore,
    layout: &LayoutDoc,
    seat: LineSeat,
    line: usize,
    color: Rgba,
    text_baseline: f32,
    y_top: DocY,
) {
    let size = SCALE * layout.code_size;
    let mut buffer = shaped(
        fonts,
        &(line + 1).to_string(),
        &layout.code_family,
        size,
        layout.measures().row(size),
    );
    let (width, own_baseline) = line_metrics(&buffer);
    let right = seat.x - GAP * size;
    blend_buffer(
        pixmap,
        fonts,
        &mut buffer,
        Color::rgba(color.r, color.g, color.b, color.a),
        right - width,
        relative_y(
            seat.y + DocY::from(text_baseline) - DocY::from(own_baseline),
            y_top,
        ),
    );
}

/// `text` shaped on one line at the numbers' own size, in a row `row`
/// high.
fn shaped(fonts: &mut FontStore, text: &str, family: &str, size: f32, row: f32) -> Buffer {
    let buffer = Buffer::new(&mut fonts.font_system, Metrics::new(size, row));
    with_text(fonts, buffer, text, family)
}

fn with_text(fonts: &mut FontStore, mut buffer: Buffer, text: &str, family: &str) -> Buffer {
    buffer.set_size(&mut fonts.font_system, None, None);
    buffer.set_text(
        &mut fonts.font_system,
        text,
        &Attrs::new().family(Family::Name(family)),
        Shaping::Advanced,
        None,
    );
    buffer.shape_until_scroll(&mut fonts.font_system, false);
    buffer
}

/// A one-line buffer's width and its baseline below the line's top.
fn line_metrics(buffer: &Buffer) -> (f32, f32) {
    buffer
        .layout_runs()
        .next()
        .map_or((0.0, 0.0), |run| (run.line_w, run.line_y))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::doc::images::MediaCache;
    use crate::doc::load;
    use crate::layout::{layout, ViewConfig};
    use crate::paint::band::{band_numbered, paper};

    const WIDTH: u32 = 1000;
    const HEIGHT: u32 = 400;

    fn packed(c: Rgba) -> u32 {
        crate::paint::pixel(c.r, c.g, c.b)
    }

    fn lay(doc: &Document, cfg: &ViewConfig, fonts: &mut FontStore) -> LayoutDoc {
        let mut media = MediaCache::offline(PathBuf::from("."));
        layout(
            doc,
            &Theme::default_dark(),
            fonts,
            &mut media,
            cfg,
            WIDTH as f32,
        )
    }

    fn painted(doc: &Document, lay: &LayoutDoc, fonts: &mut FontStore, numbers: bool) -> Vec<u32> {
        let theme = Theme::default_dark();
        let mut media = MediaCache::offline(PathBuf::from("."));
        band_numbered(
            lay,
            doc,
            &theme,
            fonts,
            &mut media,
            &[],
            numbers.then_some(theme.syntax.comment),
            0.0,
            WIDTH,
            HEIGHT,
        )
    }

    /// Whether any pixel of the margin left of `x`, on the rows from
    /// `top` to `bottom`, differs from the page's color.
    fn inked(pixels: &[u32], paper: u32, x: f32, top: DocY, bottom: DocY) -> bool {
        (top as usize..bottom as usize).any(|row| {
            let start = row * WIDTH as usize;
            pixels[start..start + x as usize]
                .iter()
                .any(|&p| p != paper)
        })
    }

    #[test]
    fn every_line_gets_its_number_in_the_margin_blank_ones_too() {
        let doc = load::code_document(Some("rust"), "let a = 1;\n\nlet b = 2;\n");
        let mut fonts = FontStore::new();
        let lay = lay(&doc, &ViewConfig::default(), &mut fonts);
        let paper = packed(paper(&doc, &Theme::default_dark()));
        let plain = painted(&doc, &lay, &mut fonts, false);
        let numbered = painted(&doc, &lay, &mut fonts, true);
        for line in 0..3 {
            let seat = lay.code_line_seat(0, line).expect("placed");
            let (top, bottom) = (seat.y, seat.y + DocY::from(seat.height));
            assert!(
                !inked(&plain, paper, seat.x, top, bottom),
                "line {line}: an empty margin without the setting"
            );
            assert!(
                inked(&numbered, paper, seat.x, top, bottom),
                "line {line}: its number in the margin"
            );
        }
    }

    #[test]
    fn the_text_itself_paints_the_same_with_and_without_numbers() {
        let doc = load::code_document(Some("rust"), "let a = 1;\nlet b = 2;\n");
        let mut fonts = FontStore::new();
        let lay = lay(&doc, &ViewConfig::default(), &mut fonts);
        let plain = painted(&doc, &lay, &mut fonts, false);
        let numbered = painted(&doc, &lay, &mut fonts, true);
        let x0 = lay.code_line_seat(0, 0).unwrap().x as usize;
        for row in 0..HEIGHT as usize {
            let start = row * WIDTH as usize + x0;
            let end = (row + 1) * WIDTH as usize;
            assert_eq!(plain[start..end], numbered[start..end], "row {row}");
        }
    }

    #[test]
    fn a_wrapped_line_gets_one_number_on_its_first_row() {
        let long = "word ".repeat(120);
        let doc = load::text_document(&format!("{long}\nshort\n"));
        let mut fonts = FontStore::new();
        let lay = lay(&doc, &ViewConfig::default(), &mut fonts);
        let paper = packed(paper(&doc, &Theme::default_dark()));
        let numbered = painted(&doc, &lay, &mut fonts, true);
        let first = lay.code_line_seat(0, 0).unwrap();
        let second = lay.code_line_seat(0, 1).unwrap();
        assert!(
            second.y - first.y > DocY::from(2.5 * first.height),
            "the long line wraps over several rows"
        );
        assert!(inked(
            &numbered,
            paper,
            first.x,
            first.y,
            first.y + DocY::from(first.height)
        ));
        assert!(
            !inked(
                &numbered,
                paper,
                first.x,
                first.y + DocY::from(first.height),
                second.y
            ),
            "the rows a line wraps onto carry no number"
        );
    }

    #[test]
    fn a_rendered_page_gets_no_numbers() {
        let doc = crate::doc::markdown::parse("Text.\n\n```rust\nlet a = 1;\n```\n");
        let mut fonts = FontStore::new();
        let lay = lay(&doc, &ViewConfig::default(), &mut fonts);
        assert_eq!(
            painted(&doc, &lay, &mut fonts, false),
            painted(&doc, &lay, &mut fonts, true),
            "a fenced block on the page stays as it renders"
        );
    }

    #[test]
    fn the_reserve_grows_with_the_digits() {
        let mut fonts = FontStore::new();
        let family = ViewConfig::default().code_family;
        let two = reserve(&mut fonts, &family, 20.0, 99);
        let three = reserve(&mut fonts, &family, 20.0, 100);
        let six = reserve(&mut fonts, &family, 20.0, 288_026);
        assert!(two > 0.0);
        assert!(three > two && six > three);
        let digit = three - two;
        assert!(
            (six - three - 3.0 * digit).abs() < 0.5,
            "each digit adds its width: {two} {three} {six}"
        );
        assert_eq!(
            reserve(&mut fonts, &family, 20.0, 0),
            reserve(&mut fonts, &family, 20.0, 9),
            "an empty file keeps room for one digit"
        );
    }

    #[test]
    fn a_gutter_the_margin_already_holds_moves_nothing() {
        let doc = load::code_document(Some("rust"), "let a = 1;\nlet b = 2;\n");
        let mut fonts = FontStore::new();
        let without = lay(&doc, &ViewConfig::default(), &mut fonts);
        let margin = metrics::MARGIN_RATIO * WIDTH as f32;
        let cfg = ViewConfig {
            gutter: margin - 10.0,
            ..ViewConfig::default()
        };
        let with = lay(&doc, &cfg, &mut fonts);
        assert_eq!(without.runs, with.runs);
    }

    #[test]
    fn a_gutter_wider_than_the_margin_steps_the_lines_right() {
        let doc = load::code_document(Some("rust"), "let a = 1;\nlet b = 2;\n");
        let mut fonts = FontStore::new();
        let without = lay(&doc, &ViewConfig::default(), &mut fonts);
        let margin = metrics::MARGIN_RATIO * WIDTH as f32;
        let cfg = ViewConfig {
            gutter: margin + 40.0,
            ..ViewConfig::default()
        };
        let with = lay(&doc, &cfg, &mut fonts);
        assert_eq!(with.runs.len(), without.runs.len());
        for (a, b) in without.runs.iter().zip(&with.runs) {
            assert!((b.x - a.x - 40.0).abs() < 0.01, "{} then {}", a.x, b.x);
        }
        let seat = with.code_line_seat(0, 0).unwrap();
        assert!((seat.x - without.code_line_seat(0, 0).unwrap().x - 40.0).abs() < 0.01);
    }

    #[test]
    fn a_rendered_page_keeps_its_margin_whatever_the_gutter() {
        let doc = crate::doc::markdown::parse("# Title\n\nText.\n");
        let mut fonts = FontStore::new();
        let without = lay(&doc, &ViewConfig::default(), &mut fonts);
        let cfg = ViewConfig {
            gutter: 300.0,
            ..ViewConfig::default()
        };
        assert_eq!(without.runs, lay(&doc, &cfg, &mut fonts).runs);
    }

    #[test]
    fn the_margin_makes_room_for_the_number_of_the_row_after_the_final_newline() {
        let text = "x\n".repeat(999);
        let doc = load::code_document(None, &text);
        assert_eq!(last_number(&doc), 1000, "the caret's row after line 999");
        let doc = load::code_document(None, text.trim_end());
        assert_eq!(last_number(&doc), 999, "no row after a last line left open");
        let doc = load::text_document("");
        assert_eq!(last_number(&doc), 0);
    }

    #[test]
    fn the_row_after_the_final_newline_gets_a_strip_of_its_own() {
        let doc = load::code_document(Some("rust"), "let a = 1;\nlet b = 2;\n");
        let mut fonts = FontStore::new();
        let lay = lay(&doc, &ViewConfig::default(), &mut fonts);
        let theme = Theme::default_dark();
        let page = paper(&doc, &theme);
        let last = lay.code_line_seat(0, 1).unwrap();
        let strip = strip(&mut fonts, &lay, &doc, 0, 2, page, theme.surface.foreground)
            .expect("the row below the last line");
        assert_eq!(strip.y, (last.y + DocY::from(last.height)).floor());
        assert!(
            strip.pixels.iter().any(|&p| p != packed(page)),
            "the strip carries the number 3"
        );
    }

    /// The columns the band inked for a line's number, on the rows of
    /// that line's strip: the number's left and right edges.
    fn band_number_edges(numbered: &[u32], page: u32, strip: &Strip) -> (usize, usize) {
        let mut edges = (usize::MAX, 0);
        for row in 0..strip.height as usize {
            for x in 0..strip.width as usize {
                if numbered[(strip.y as usize + row) * WIDTH as usize + x] != page {
                    edges = (edges.0.min(x), edges.1.max(x));
                }
            }
        }
        edges
    }

    /// The strip's pixels go into the frame as they are: each carries
    /// 0xFF in its top byte, as the band's do (KWin 6.8 reads the byte
    /// as the pixel's opacity).
    #[test]
    fn every_pixel_of_a_strip_is_opaque() {
        let doc = load::code_document(Some("rust"), "let a = 1;\nlet b = 2;\n");
        let mut fonts = FontStore::new();
        let lay = lay(&doc, &ViewConfig::default(), &mut fonts);
        let theme = Theme::default_dark();
        let strip = strip(
            &mut fonts,
            &lay,
            &doc,
            0,
            1,
            paper(&doc, &theme),
            theme.syntax.punctuation,
        )
        .expect("the line is placed");
        let clear = strip.pixels.iter().find(|px| *px >> 24 != 0xFF);
        assert_eq!(clear, None, "a strip pixel without 0xFF in its top byte");
        let numbered = painted(&doc, &lay, &mut fonts, true);
        let clear = numbered.iter().find(|px| *px >> 24 != 0xFF);
        assert_eq!(
            clear, None,
            "a numbered band pixel without 0xFF in its top byte"
        );
    }

    #[test]
    fn the_strip_puts_the_number_on_the_pixels_the_band_gave_it() {
        let doc = load::code_document(Some("rust"), "let a = 1;\nlet b = 2;\nlet c = 3;\n");
        let mut fonts = FontStore::new();
        let lay = lay(&doc, &ViewConfig::default(), &mut fonts);
        let theme = Theme::default_dark();
        let (page, ink) = (paper(&doc, &theme), theme.syntax.punctuation);
        let numbered = painted(&doc, &lay, &mut fonts, true);
        let strip = strip(&mut fonts, &lay, &doc, 0, 1, page, ink).expect("the line is placed");
        let seat = lay.code_line_seat(0, 1).unwrap();
        assert_eq!(strip.y, seat.y.floor());
        assert!(
            (strip.width as f32) < seat.x,
            "the strip stays left of the text"
        );
        assert_eq!(strip.pixels.len(), (strip.width * strip.height) as usize);
        // The digits are the page's color cut out of the box: on the rows
        // the band drew them, and within the box's padding, whatever is
        // not the box is a digit, and its columns are the band's.
        let (left, right) = band_number_edges(&numbered, packed(page), &strip);
        let rows = (0..strip.height as usize).filter(|&row| {
            (left..=right)
                .any(|x| numbered[(strip.y as usize + row) * WIDTH as usize + x] != packed(page))
        });
        let mut digits = (usize::MAX, 0);
        for row in rows {
            for x in left - 3..=right + 3 {
                if strip.pixels[row * strip.width as usize + x] != packed(ink) {
                    digits = (digits.0.min(x), digits.1.max(x));
                }
            }
        }
        assert!(
            digits.0.abs_diff(left) <= 1,
            "left edge {digits:?} against {left}"
        );
        assert!(
            digits.1.abs_diff(right) <= 1,
            "right edge {digits:?} against {right}"
        );
    }

    #[test]
    fn the_digits_stand_in_the_middle_of_their_box() {
        let doc = load::code_document(Some("rust"), "let a = 1;\nlet b = 2;\nlet c = 3;\n");
        let mut fonts = FontStore::new();
        let theme = Theme::default_dark();
        let (page, ink) = (paper(&doc, &theme), theme.syntax.punctuation);
        for zoom in [1.0, 1.25, 1.5, 2.0] {
            // The margin the app makes for the digits at this zoom.
            let base = ViewConfig {
                zoom,
                ..ViewConfig::default()
            };
            let (family, size) = crate::layout::line_face(&doc, &base);
            let family = family.to_string();
            let cfg = ViewConfig {
                gutter: reserve(&mut fonts, &family, size, last_number(&doc)),
                ..base
            };
            let lay = lay(&doc, &cfg, &mut fonts);
            let numbered = painted(&doc, &lay, &mut fonts, true);
            let strip = strip(&mut fonts, &lay, &doc, 0, 1, page, ink).expect("the line is placed");
            let (left, right) = band_number_edges(&numbered, packed(page), &strip);
            let at = |x: usize, row: usize| strip.pixels[row * strip.width as usize + x];
            // The box's solid rows, read in its padding, its soft edges
            // left out; the digits' rows, the ones where the number's
            // columns are not the box.
            let boxed: Vec<usize> = (0..strip.height as usize)
                .filter(|&row| at(left - 2, row) == packed(ink))
                .collect();
            let (top, bottom) = (boxed[0], *boxed.last().unwrap());
            let digits: Vec<usize> = (top..=bottom)
                .filter(|&row| (left..=right).any(|x| at(x, row) != packed(ink)))
                .collect();
            let above = digits[0] - top;
            let below = bottom - digits.last().unwrap();
            assert!(
                above.abs_diff(below) <= 1,
                "zoom {zoom}: {above} rows above the digits, {below} below"
            );
        }
    }

    #[test]
    fn the_active_number_stands_in_a_box_of_the_ink() {
        let doc = load::code_document(Some("rust"), "let a = 1;\nlet b = 2;\nlet c = 3;\n");
        let mut fonts = FontStore::new();
        let lay = lay(&doc, &ViewConfig::default(), &mut fonts);
        let theme = Theme::default_dark();
        let (page, ink) = (paper(&doc, &theme), theme.syntax.punctuation);
        let numbered = painted(&doc, &lay, &mut fonts, true);
        let strip = strip(&mut fonts, &lay, &doc, 0, 1, page, ink).expect("the line is placed");
        let (left, right) = band_number_edges(&numbered, packed(page), &strip);
        let middle = strip.height as usize / 2;
        let at = |x: usize, row: usize| strip.pixels[row * strip.width as usize + x];
        assert_eq!(at(left - 2, middle), packed(ink), "padded on the left");
        assert_eq!(at(right + 2, middle), packed(ink), "padded on the right");
        assert_eq!(at(0, middle), packed(page), "the box hugs the number");
        assert_eq!(at(right + 2, 0), packed(page), "and stays inside the row");
        assert_eq!(
            at(right + 2, strip.height as usize - 1),
            packed(page),
            "at both ends"
        );
    }

    fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r, g, b, a: 255 }
    }

    #[test]
    fn the_box_takes_the_text_color_when_the_punctuation_color_is_lost_on_the_page() {
        // A theme with a white page and no syntax colors: its punctuation
        // color is the default's, made for a dark page.
        let mut theme = Theme::default_dark();
        let (white, dark) = (rgb(0xFF, 0xFF, 0xFF), rgb(0x22, 0x22, 0x22));
        theme.surface.background = white;
        theme.surface.foreground = dark;
        assert_eq!(box_ink(&theme, white), dark);
        // A text color that reads no better leaves the box as it is.
        theme.surface.foreground = white;
        assert_eq!(box_ink(&theme, white), theme.syntax.punctuation);
    }

    #[test]
    fn the_box_keeps_the_punctuation_color_on_the_shipped_themes() {
        use crate::style::theme::{load_file, scan};
        let themes = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("themes");
        let entries = scan(&themes);
        assert!(entries.len() >= 30, "the collection was found");
        for entry in entries {
            let theme = load_file(&entry.path).unwrap();
            for page in [theme.surface.background, theme.blocks.code_bg] {
                assert_eq!(
                    box_ink(&theme, page),
                    theme.syntax.punctuation,
                    "{}",
                    entry.name
                );
            }
        }
    }
}
