//! Focus mode: in the editor, the rows around the caret are in full
//! color and the rest of the page is dimmed, so the eyes stay on the
//! line being written. The file is unaffected, and so is the layout:
//! the dim is made where a frame copies the page to the window.
//!
//! This module has the rules, each a pure function: the values of the
//! setting, whether a frame dims, the rows it leaves lit, and the copy
//! that dims the others. `App` keeps the one state, whether the
//! reader's hand had the page last, and asks the rules in `redraw`.

use std::ops::Range;

use crate::doc::model::Document;
use crate::edit::caret::{Caret, CaretBox};
use crate::layout::{DocY, LayoutDoc};
use crate::style::fonts::FontStore;

/// The numbers of rows the row of the settings offers.
pub const LINES: [u32; 5] = [1, 3, 5, 7, 9];

/// The number of rows with no key in the settings file.
pub const LINES_DEFAULT: u32 = 3;

/// The most rows, which a hand-written config value is held to.
pub const LINES_MAX: u32 = LINES[LINES.len() - 1];

/// How much of its color a dimmed pixel keeps, of 256: the rest is the
/// page's color.
pub const KEEP: u32 = 90;

/// One step of the row of the settings: off, then the numbers of
/// `LINES`. The ends hold. A step up from off turns the mode on at the
/// first number, and a step down from it turns the mode off and keeps
/// the number. A hand-written number between two of the list steps to
/// the next one of the list.
pub fn step(on: bool, lines: u32, delta: i32) -> (bool, u32) {
    if delta > 0 {
        if !on {
            return (true, LINES[0]);
        }
        let next = LINES.iter().copied().find(|&n| n > lines);
        (true, next.unwrap_or(lines.min(LINES_MAX)))
    } else if delta < 0 && on {
        match LINES.iter().rev().copied().find(|&n| n < lines) {
            Some(below) => (true, below),
            None => (false, lines),
        }
    } else {
        (on, lines)
    }
}

/// The value the row of the settings shows.
pub fn label(on: bool, lines: u32) -> String {
    match (on, lines) {
        (false, _) => "Off".to_string(),
        (true, 1) => "1 line".to_string(),
        (true, lines) => format!("{lines} lines"),
    }
}

/// What a frame is, for the rule of the dim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// The setting is on.
    pub on: bool,
    /// The editor is open.
    pub editing: bool,
    /// The reader's hand had the page last: the wheel, the scrollbar
    /// or a selection with the mouse, with no click and no key that
    /// types or moves the caret since.
    pub lifted: bool,
    /// The search bar is open: the view follows its matches, and the
    /// caret stays where it was.
    pub searching: bool,
    /// The frame shows the picture of the wait, which has no caret,
    /// and not the layout's own rows.
    pub pictured: bool,
}

impl Frame {
    /// Whether the frame dims the page around the caret's rows.
    pub fn dims(self) -> bool {
        self.on && self.editing && !self.lifted && !self.searching && !self.pictured
    }
}

/// The band of `lines` rows around the caret's row, in the document's
/// heights: the caret's row in its middle, and for an even number the
/// extra row under it. In a file of lines each row has the height of
/// the caret's box, so the rows are counted from it. The count is a
/// hair from the layout's own rows where a row has a fraction of a
/// pixel: `on_rows` puts each edge on the row that begins there.
pub fn band(caret: CaretBox, lines: u32) -> Range<DocY> {
    let lines = lines.max(1);
    let row = DocY::from(caret.h);
    let above = DocY::from((lines - 1) / 2);
    let under = DocY::from(lines / 2);
    (caret.y - above * row)..(caret.y + (under + 1.0) * row)
}

/// An end of the selection, for the band that grows to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum End {
    /// The row the end is on.
    Row(CaretBox),
    /// A row the layout does not hold, before the caret in the text:
    /// it is above the view.
    Above,
    /// A row the layout does not hold, after the caret in the text.
    Under,
}

/// The band grown to the rows of a selection's ends, so that selected
/// text is not dimmed. An end the layout does not hold reaches past
/// the view on its side.
pub fn grown(band: Range<DocY>, ends: [End; 2]) -> Range<DocY> {
    let mut grown = band;
    for end in ends {
        match end {
            End::Row(row) => {
                grown.start = grown.start.min(row.y);
                grown.end = grown.end.max(row.y + DocY::from(row.h));
            }
            End::Above => grown.start = DocY::NEG_INFINITY,
            End::Under => grown.end = DocY::INFINITY,
        }
    }
    grown
}

/// The lit heights with each edge on the top of the row of text that
/// begins there, as the layout placed it. The layout places the rows
/// of a wrapped line in `f32` and the band counts in `DocY`: where a
/// row begins on a whole pixel, which rows of 19.2 px do each five
/// rows, a hair between the two is a pixel on the screen. The
/// selection's boxes and the caret's bar are cut from the layout's
/// rows, and the band is cut as they are. An edge where no row of text
/// begins, a blank row or a row the layout does not hold, stays as
/// counted: no ink is there.
///
/// The run is looked for through the layout's index of heights
/// (`LayoutDoc::runs_in`), not by a walk of each run: a frame asks at
/// each key. The index holds a run from its top, and the runs not yet
/// in it are in the tail it answers, so the first run found is the
/// first of the layout's order.
pub fn on_rows(lit: Range<DocY>, lay: &LayoutDoc) -> Range<DocY> {
    let row = |edge: DocY| {
        let (head, tail) = lay.runs_in(edge - 0.5, edge + 0.5);
        head.chain(tail)
            .map(|at| lay.runs[at].y)
            .find(|top| (top - edge).abs() < 0.5)
            .unwrap_or(edge)
    };
    row(lit.start)..row(lit.end)
}

/// The rows of a view `view_px` tall, painted at `frame_y`, that the
/// heights `lit` of the document cover. An edge is cut to a whole
/// pixel by a floor, as the caret's bar and the painter of a row cut
/// theirs. None when no row of the view is lit: the frame then dims
/// nothing, since a page dimmed whole shows no place to write.
pub fn rows(lit: Range<DocY>, frame_y: DocY, view_px: u32) -> Option<Range<u32>> {
    let cut = |y: DocY| (y - frame_y).floor().clamp(0.0, DocY::from(view_px)) as u32;
    let (top, bottom) = (cut(lit.start), cut(lit.end));
    (top < bottom).then_some(top..bottom)
}

/// The caret of a frame that dims, with the box of its row, read once
/// for the frame: the band is counted from it, and the frame draws the
/// caret's bar from the same box. None for a frame that dims nothing
/// (`Frame::dims`), which reads its caret as it always did, and for a
/// caret on a row the layout does not hold.
pub fn caret_row(
    frame: Frame,
    caret: Option<Caret>,
    lay: &LayoutDoc,
    doc: &Document,
    fonts: &mut FontStore,
) -> Option<(Caret, CaretBox)> {
    if !frame.dims() {
        return None;
    }
    let caret = caret?;
    Some((caret, caret.geometry(lay, doc, fonts)?))
}

/// The rows of the view that a frame leaves in full color, None for a
/// frame that dims nothing: the rule of the dim, whole. `caret` is the
/// caret of a frame that dims, on a row the layout holds
/// (`caret_row`). The lit rows are the band of `lines` rows around
/// that row, grown to the rows of the ends of `selected`, the
/// selection's range in the source, each edge on the layout's own
/// row. A caret the layout does not hold, or a band out of the view,
/// leaves the page as it is: the view is then away from the caret,
/// and a page dimmed whole shows no place to write.
#[allow(clippy::too_many_arguments)]
pub fn lit_rows(
    lines: u32,
    caret: Option<(Caret, CaretBox)>,
    selected: Option<Range<usize>>,
    lay: &LayoutDoc,
    doc: &Document,
    fonts: &mut FontStore,
    frame_y: DocY,
    view_px: u32,
) -> Option<Range<u32>> {
    let (caret, at) = caret?;
    let mut lit = band(at, lines);
    if let Some(selected) = selected {
        // The end that is the caret has its box, read for the frame: a
        // selection made with the keys ends at the caret, and
        // `Caret::geometry` builds the table of the layout's lines at
        // each call.
        let mut end = |offset: usize| {
            let row = if offset == caret.offset {
                Some(at)
            } else {
                Caret::at(offset).geometry(lay, doc, fonts)
            };
            match row {
                Some(row) => End::Row(row),
                None if offset < caret.offset => End::Above,
                None => End::Under,
            }
        };
        lit = grown(lit, [end(selected.start), end(selected.end)]);
    }
    rows(on_rows(lit, lay), frame_y, view_px)
}

/// One row of pixels mixed with the page's color: `keep` of 256 of
/// each channel, the rest the page's. The page's color mixed with
/// itself is itself. The top byte stays `0xFF`, as `paint::pixel`
/// packs it: a compositor reads it as the pixel's opacity.
///
/// A frame mixes nearly each pixel of the page, at each key, so the
/// pixels go four at a time (`mix_fours`) where the build has SSE2,
/// which each x86-64 processor has.
fn mix_row(dst: &mut [u32], src: &[u32], paper: u32, keep: u32) {
    let keep = keep.min(256);
    let len = dst.len().min(src.len());
    let (dst, src) = (&mut dst[..len], &src[..len]);
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    {
        let (to, to_rest) = dst.as_chunks_mut::<4>();
        let (from, from_rest) = src.as_chunks::<4>();
        // SAFETY: `mix_fours` needs SSE2, and this block is compiled
        // only into a build made for it.
        unsafe { mix_fours(to, from, paper, keep) };
        mix_each(to_rest, from_rest, paper, keep);
    }
    #[cfg(not(all(target_arch = "x86_64", target_feature = "sse2")))]
    mix_each(dst, src, paper, keep);
}

/// The mix, a pixel at a time: the rule the other form is held to.
/// `keep` is 256 at most.
fn mix_each(dst: &mut [u32], src: &[u32], paper: u32, keep: u32) {
    let rest = 256 - keep;
    let paper_rb = (paper & 0x00FF_00FF) * rest;
    let paper_g = (paper & 0x0000_FF00) * rest;
    for (to, &from) in dst.iter_mut().zip(src) {
        let rb = (((from & 0x00FF_00FF) * keep + paper_rb) >> 8) & 0x00FF_00FF;
        let g = (((from & 0x0000_FF00) * keep + paper_g) >> 8) & 0x0000_FF00;
        *to = 0xFF00_0000 | rb | g;
    }
}

/// The mix of `mix_each`, four pixels at a time: their sixteen bytes
/// widened to sixteen bits each, multiplied by `keep`, the page's share
/// added, and the high byte of each kept. A channel times `keep` plus
/// the page's times the rest is 255 times 256 at most, which sixteen
/// bits hold, so each byte is the one `mix_each` computes. `keep` is
/// 256 at most.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "sse2")]
fn mix_fours(dst: &mut [[u32; 4]], src: &[[u32; 4]], paper: u32, keep: u32) {
    use std::arch::x86_64::{
        __m128i, _mm_add_epi16, _mm_loadu_si128, _mm_mullo_epi16, _mm_or_si128, _mm_packus_epi16,
        _mm_set1_epi16, _mm_set1_epi32, _mm_setzero_si128, _mm_srli_epi16, _mm_storeu_si128,
        _mm_unpackhi_epi8, _mm_unpacklo_epi8,
    };
    let zero = _mm_setzero_si128();
    let keep16 = _mm_set1_epi16(keep as i16);
    let rest16 = _mm_set1_epi16((256 - keep) as i16);
    // The page's four bytes, twice, each as sixteen bits.
    let page = _mm_unpacklo_epi8(_mm_set1_epi32(paper as i32), zero);
    let add = _mm_mullo_epi16(page, rest16);
    let opaque = _mm_set1_epi32(0xFF00_0000_u32 as i32);
    for (to, from) in dst.iter_mut().zip(src) {
        // SAFETY: `from` is sixteen bytes that can be read, and the
        // load asks no alignment.
        let pixels = unsafe { _mm_loadu_si128(from.as_ptr().cast::<__m128i>()) };
        let low = _mm_unpacklo_epi8(pixels, zero);
        let high = _mm_unpackhi_epi8(pixels, zero);
        let low = _mm_srli_epi16(_mm_add_epi16(_mm_mullo_epi16(low, keep16), add), 8);
        let high = _mm_srli_epi16(_mm_add_epi16(_mm_mullo_epi16(high, keep16), add), 8);
        let mixed = _mm_or_si128(_mm_packus_epi16(low, high), opaque);
        // SAFETY: `to` is sixteen bytes that can be written, and the
        // store asks no alignment.
        unsafe { _mm_storeu_si128(to.as_mut_ptr().cast::<__m128i>(), mixed) };
    }
}

/// Copies the rows of the page to the window's buffer, the rows
/// outside `lit` dimmed. `frame` is the buffer from the page's first
/// row, `stride` pixels a row; the page starts `inset` pixels into a
/// row, past the sidebar, and its rows are in `view`, `width` pixels
/// each. A row that `view` or `frame` does not hold whole ends the
/// copy, as it ends the copy of a frame that dims nothing.
#[allow(clippy::too_many_arguments)]
pub fn copy(
    frame: &mut [u32],
    stride: usize,
    inset: usize,
    view: &[u32],
    width: usize,
    lit: Range<u32>,
    paper: u32,
    keep: u32,
) {
    if width == 0 {
        return;
    }
    for (row, from) in view.chunks_exact(width).enumerate() {
        let start = row * stride + inset;
        let Some(to) = frame.get_mut(start..start + width) else {
            break;
        };
        if lit.contains(&(row as u32)) {
            to.copy_from_slice(from);
        } else {
            mix_row(to, from, paper, keep);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::images::MediaCache;
    use crate::doc::load;
    use crate::layout::metrics::Measures;
    use crate::layout::{layout, ViewConfig};
    use crate::style::fonts::FontStore;
    use crate::style::theme::Theme;
    use std::path::PathBuf;

    fn caret_box(y: DocY, h: f32) -> CaretBox {
        CaretBox { x: 0.0, y, h }
    }

    /// The lit rows as `App::redraw` asks them: the caret's row read
    /// once for the frame, then the rule.
    #[allow(clippy::too_many_arguments)]
    fn lit_of(
        frame: Frame,
        lines: u32,
        caret: Option<Caret>,
        selected: Option<Range<usize>>,
        lay: &LayoutDoc,
        doc: &Document,
        fonts: &mut FontStore,
        frame_y: DocY,
        view_px: u32,
    ) -> Option<Range<u32>> {
        let seen = caret_row(frame, caret, lay, doc, fonts);
        lit_rows(lines, seen, selected, lay, doc, fonts, frame_y, view_px)
    }

    /// The mix of a row of any length is the mix of each of its
    /// pixels, channel by channel: the form that goes four pixels at a
    /// time and the pixels left after the last four, for each share
    /// kept and each page color, a top byte of any value in the row,
    /// and four extreme pixels at each end of the row. The row is
    /// given a canvas two pixels longer, which stays as it was.
    #[test]
    fn the_mix_of_a_row_is_the_mix_of_each_pixel_at_each_length() {
        const EXTREMES: [u32; 4] = [0xFFFF_FFFF, 0x0000_0000, 0xFF00_0000, 0x00FF_FFFF];
        let (mut rows, mut extremes) = (0, 0);
        for len in 0usize..41 {
            let mut src: Vec<u32> = (0..len as u32)
                .map(|i| (i + 11).wrapping_mul(2_654_435_761) ^ (i << 27))
                .collect();
            for (i, extreme) in EXTREMES.into_iter().enumerate().take(len) {
                src[i] = extreme;
                src[len - 1 - i] = extreme;
            }
            extremes += src.iter().filter(|pixel| EXTREMES.contains(pixel)).count();
            for keep in [0u32, 1, 64, 90, 115, 128, 255, 256, 300] {
                for paper in [
                    0xFF28_2A36u32,
                    0xFFFF_FFFF,
                    0xFF00_0000,
                    0x0012_3456,
                    0xFFFA_F0E6,
                ] {
                    let mut got = vec![0x5555_5555u32; len + 2];
                    mix_row(&mut got, &src, paper, keep);
                    let held = keep.min(256);
                    for (at, (&from, &to)) in src.iter().zip(&got).enumerate() {
                        let channel = |shift: u32| {
                            let (c, p) = ((from >> shift) & 0xFF, (paper >> shift) & 0xFF);
                            ((c * held + p * (256 - held)) >> 8) << shift
                        };
                        assert_eq!(
                            to,
                            0xFF00_0000 | channel(16) | channel(8) | channel(0),
                            "pixel {at} of {len}, {keep} kept, on {paper:08x}"
                        );
                    }
                    assert_eq!(&got[len..], [0x5555_5555; 2], "nothing past the row");
                    rows += 1;
                }
            }
        }
        assert_eq!(rows, 41 * 9 * 5);
        assert!(extremes > 4 * 40, "{extremes} extreme pixels in the rows");
        // A row longer than its source is mixed as far as the source.
        let mut long = [7u32; 9];
        mix_row(&mut long, &[0xFF00_0000; 5], 0xFF00_0000, 90);
        assert_eq!(
            long,
            [
                0xFF00_0000,
                0xFF00_0000,
                0xFF00_0000,
                0xFF00_0000,
                0xFF00_0000,
                7,
                7,
                7,
                7
            ]
        );
    }

    #[test]
    fn the_row_steps_through_off_and_the_five_numbers() {
        let mut value = (false, LINES_DEFAULT);
        let mut seen = vec![label(value.0, value.1)];
        for _ in 0..7 {
            value = step(value.0, value.1, 1);
            seen.push(label(value.0, value.1));
        }
        assert_eq!(
            seen,
            ["Off", "1 line", "3 lines", "5 lines", "7 lines", "9 lines", "9 lines", "9 lines"]
        );
        let mut back = Vec::new();
        for _ in 0..7 {
            value = step(value.0, value.1, -1);
            back.push(label(value.0, value.1));
        }
        assert_eq!(
            back,
            ["7 lines", "5 lines", "3 lines", "1 line", "Off", "Off", "Off"]
        );
        assert_eq!(value, (false, 1), "off keeps the number it was left at");
    }

    #[test]
    fn a_number_written_by_hand_steps_to_the_next_of_the_list() {
        assert_eq!(step(true, 4, 1), (true, 5));
        assert_eq!(step(true, 4, -1), (true, 3));
        assert_eq!(step(true, 2, -1), (true, 1));
        assert_eq!(
            step(false, 7, -1),
            (false, 7),
            "off stays off, the number kept"
        );
        assert_eq!(
            step(false, 7, 1),
            (true, 1),
            "a step up from off is the first"
        );
        assert_eq!(step(true, 3, 0), (true, 3));
    }

    #[test]
    fn a_frame_dims_in_the_editor_after_a_key_alone() {
        let writing = Frame {
            on: true,
            editing: true,
            lifted: false,
            searching: false,
            pictured: false,
        };
        assert!(writing.dims());
        for other in [
            Frame {
                on: false,
                ..writing
            },
            Frame {
                editing: false,
                ..writing
            },
            Frame {
                lifted: true,
                ..writing
            },
            Frame {
                searching: true,
                ..writing
            },
            Frame {
                pictured: true,
                ..writing
            },
        ] {
            assert!(!other.dims(), "{other:?}");
        }
    }

    #[test]
    fn the_band_has_its_rows_around_the_caret_s_row() {
        let caret = caret_box(1000.0, 30.0);
        for (lines, above, under) in [
            (1, 0.0, 0.0),
            (3, 1.0, 1.0),
            (5, 2.0, 2.0),
            (7, 3.0, 3.0),
            (9, 4.0, 4.0),
            // An even number has its extra row under the caret's.
            (4, 1.0, 2.0),
            // No band of no row: the caret's row is lit.
            (0, 0.0, 0.0),
        ] {
            let band = band(caret, lines);
            assert_eq!(band.start, 1000.0 - above * 30.0, "{lines} lines");
            assert_eq!(band.end, 1030.0 + under * 30.0, "{lines} lines");
        }
    }

    #[test]
    fn the_lit_rows_are_cut_to_the_view_on_whole_pixels() {
        // Rows 27.3 px tall, a view painted at 512: the band of three
        // rows around a row at 600.4.
        let band = band(caret_box(600.4, 27.3), 3);
        let lit = rows(band.clone(), 512.0, 400).unwrap();
        assert_eq!(
            lit.start,
            (600.4f64 - f64::from(27.3f32) - 512.0).floor() as u32
        );
        assert_eq!(
            lit.end,
            (600.4f64 + 2.0 * f64::from(27.3f32) - 512.0).floor() as u32
        );
        // A band that begins above the view, and one that ends under it.
        assert_eq!(rows(band.clone(), 590.0, 400), Some(0..64));
        assert_eq!(rows(band.clone(), 300.0, 300), Some(273..300));
        // No row of the view: nothing is lit, and the frame dims nothing.
        assert_eq!(rows(band.clone(), 700.0, 400), None);
        assert_eq!(rows(band.clone(), 100.0, 400), None);
        assert_eq!(rows(band, 512.0, 0), None);
    }

    #[test]
    fn the_band_grows_to_the_rows_of_a_selection() {
        let caret = caret_box(900.0, 30.0);
        let band = band(caret, 3);
        assert_eq!(band, 870.0..960.0);
        // A selection made upward, its other end ten rows higher.
        let up = grown(
            band.clone(),
            [End::Row(caret_box(600.0, 30.0)), End::Row(caret)],
        );
        assert_eq!(up, 600.0..960.0);
        // A selection made downward.
        let down = grown(
            band.clone(),
            [End::Row(caret), End::Row(caret_box(1200.0, 30.0))],
        );
        assert_eq!(down, 870.0..1230.0);
        // An end inside the band changes nothing.
        let inside = grown(
            band.clone(),
            [End::Row(caret), End::Row(caret_box(930.0, 30.0))],
        );
        assert_eq!(inside, band);
        // Ends the layout does not hold: the view is lit to its edges.
        let all = grown(band.clone(), [End::Above, End::Under]);
        assert_eq!(rows(all, 500.0, 600), Some(0..600));
        let above = grown(band, [End::Above, End::Row(caret)]);
        assert_eq!(rows(above, 500.0, 600), Some(0..460));
    }

    /// The copy as it is defined: a pixel of a lit row is the view's,
    /// and any other is the mix of its channels with the page's.
    #[allow(clippy::too_many_arguments)]
    fn model(
        frame: &[u32],
        stride: usize,
        inset: usize,
        view: &[u32],
        width: usize,
        lit: &Range<u32>,
        paper: u32,
        keep: u32,
    ) -> Vec<u32> {
        let mut out = frame.to_vec();
        if width == 0 {
            return out;
        }
        for row in 0..view.len() / width {
            let start = row * stride + inset;
            if start + width > out.len() {
                break;
            }
            for x in 0..width {
                let from = view[row * width + x];
                out[start + x] = if lit.contains(&(row as u32)) {
                    from
                } else {
                    let channel = |shift: u32| {
                        let (c, p) = ((from >> shift) & 0xFF, (paper >> shift) & 0xFF);
                        ((c * keep + p * (256 - keep)) >> 8) << shift
                    };
                    0xFF00_0000 | channel(16) | channel(8) | channel(0)
                };
            }
        }
        out
    }

    #[test]
    fn a_dimmed_copy_keeps_the_lit_rows_and_mixes_the_others() {
        let paper = crate::paint::pixel(40, 42, 54);
        let ink = crate::paint::pixel(248, 248, 242);
        let (width, rows_n, inset, stride) = (6usize, 5usize, 3usize, 10usize);
        let view: Vec<u32> = (0..width * rows_n)
            .map(|i| if i % 2 == 0 { ink } else { paper })
            .collect();
        let side = crate::paint::pixel(1, 2, 3);
        let mut frame = vec![side; stride * rows_n];
        copy(&mut frame, stride, inset, &view, width, 1..3, paper, KEEP);
        for row in 0..rows_n {
            let line = &frame[row * stride..(row + 1) * stride];
            assert!(
                line[..inset].iter().all(|&p| p == side),
                "the sidebar's columns of row {row} are as they were"
            );
            assert!(
                line[inset + width..].iter().all(|&p| p == side),
                "nothing is written past the page on row {row}"
            );
            let page = &line[inset..inset + width];
            let from = &view[row * width..(row + 1) * width];
            if (1..3).contains(&row) {
                assert_eq!(page, from, "row {row} is lit");
            } else {
                for (x, (&got, &was)) in page.iter().zip(from).enumerate() {
                    assert_eq!(got >> 24, 0xFF, "an opaque pixel at {x} of row {row}");
                    if was == paper {
                        assert_eq!(got, paper, "the page's color is itself");
                    } else {
                        assert_ne!(got, was, "ink is dimmed at {x} of row {row}");
                        // Toward the page's color on each channel.
                        for shift in [16, 8, 0] {
                            let (g, w, p) = (
                                (got >> shift) & 255,
                                (was >> shift) & 255,
                                (paper >> shift) & 255,
                            );
                            assert!(g <= w && g >= p, "{g} between {p} and {w}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_copy_with_each_row_lit_is_the_plain_copy() {
        let (width, rows_n) = (7usize, 4usize);
        let view: Vec<u32> = (0..(width * rows_n) as u32)
            .map(|i| 0xFF00_0000 | i.wrapping_mul(2_654_435_761) >> 8)
            .collect();
        let mut frame = vec![0u32; width * rows_n];
        copy(
            &mut frame,
            width,
            0,
            &view,
            width,
            0..rows_n as u32,
            0xFF28_2A36,
            KEEP,
        );
        assert_eq!(frame, view);
    }

    /// The copy of a frame that dims nothing, as `App::redraw` makes
    /// it: its lines, kept here as the reference.
    fn copy_of_before(
        page: &mut [u32],
        stride: usize,
        inset: usize,
        view: &[u32],
        bw: usize,
        view_px: usize,
    ) {
        if inset == 0 {
            let len = view.len().min(page.len());
            page[..len].copy_from_slice(&view[..len]);
        } else {
            for row in 0..view_px {
                let src = row * bw;
                let dst = row * stride + inset;
                if src + bw > view.len() || dst + bw > page.len() {
                    break;
                }
                page[dst..dst + bw].copy_from_slice(&view[src..src + bw]);
            }
        }
    }

    /// With each row lit, the dimmed copy writes what the copy of a
    /// frame with the mode off writes, in the shapes a window gives:
    /// a page as wide as the window less the sidebar, one pixel wide
    /// under a sidebar that covers the window, and a view with fewer
    /// rows than the window has under the page's top.
    #[test]
    fn a_copy_with_each_row_lit_is_the_copy_of_a_frame_with_the_mode_off() {
        let mut shapes = 0;
        for window_w in 1usize..9 {
            for inset in 0usize..11 {
                for view_px in 0usize..6 {
                    for rows_under in 0usize..3 {
                        for missing in 0usize..2 {
                            // `avail_px` in `App::redraw`.
                            let bw = window_w.saturating_sub(inset).max(1);
                            if inset == 0 && bw != window_w {
                                continue;
                            }
                            let held = view_px.saturating_sub(missing);
                            let view: Vec<u32> = (0..(bw * held) as u32)
                                .map(|i| 0xFF00_0000 | (i + 3).wrapping_mul(2_654_435_761) >> 8)
                                .collect();
                            let blank = vec![9u32; window_w * (view_px + rows_under)];
                            let mut before = blank.clone();
                            copy_of_before(&mut before, window_w, inset, &view, bw, view_px);
                            let mut now = blank.clone();
                            copy(
                                &mut now,
                                window_w,
                                inset,
                                &view,
                                bw,
                                0..view_px as u32,
                                0xFF10_2030,
                                KEEP,
                            );
                            assert_eq!(
                                now, before,
                                "a window {window_w} wide, a sidebar of {inset}, {held} rows of {view_px}"
                            );
                            shapes += 1;
                        }
                    }
                }
            }
        }
        assert!(shapes > 2_000, "{shapes} shapes");
    }

    #[test]
    fn nothing_kept_is_the_page_s_color_and_all_kept_is_the_view() {
        let paper = crate::paint::pixel(250, 250, 250);
        let view = [crate::paint::pixel(10, 200, 30), paper, 0x0012_3456];
        let mut gone = [0u32; 3];
        copy(&mut gone, 3, 0, &view, 3, 0..0, paper, 0);
        assert_eq!(gone, [paper; 3]);
        let mut whole = [0u32; 3];
        copy(&mut whole, 3, 0, &view, 3, 0..0, paper, 256);
        assert_eq!(
            whole,
            [view[0], paper, 0xFF12_3456],
            "opaque, the channels kept"
        );
    }

    #[test]
    fn a_frame_shorter_than_the_view_ends_the_copy_at_its_last_whole_row() {
        let paper = crate::paint::pixel(0, 0, 0);
        let view = vec![crate::paint::pixel(200, 200, 200); 4 * 5];
        // Three rows and a half of a frame eight wide, the page from
        // the third column.
        let mut frame = vec![7u32; 8 * 3 + 4];
        let before = frame.clone();
        copy(&mut frame, 8, 2, &view, 4, 0..1, paper, KEEP);
        assert_eq!(frame, model(&before, 8, 2, &view, 4, &(0..1), paper, KEEP));
        assert_eq!(
            &frame[8 * 3..],
            &before[8 * 3..],
            "the cut row is not written"
        );
        // A page of no width: nothing is written.
        let mut none = vec![7u32; 8];
        copy(&mut none, 8, 0, &view, 0, 0..1, paper, KEEP);
        assert_eq!(none, vec![7u32; 8]);
    }

    /// The dimmed copy against its model, pixel by pixel, on each
    /// small shape: a page of any width beside a sidebar of any
    /// width, a view and a frame of any length, each run of lit rows.
    #[test]
    fn a_dimmed_copy_is_its_model_on_each_small_shape() {
        let paper = crate::paint::pixel(40, 42, 54);
        let mut shapes = 0;
        for width in 0usize..5 {
            for extra in 0usize..3 {
                for inset in 0usize..4 {
                    for view_rows in 0usize..5 {
                        for frame_len in [0, 1, 7, 12, 23, 40] {
                            for (top, bottom) in [(0, 0), (0, 1), (1, 3), (0, 9), (3, 4)] {
                                let stride = width + extra;
                                let view: Vec<u32> = (0..(width * view_rows) as u32)
                                    .map(|i| (i + 1).wrapping_mul(2_654_435_761))
                                    .collect();
                                let before: Vec<u32> = (0..frame_len as u32)
                                    .map(|i| i.wrapping_mul(40_503))
                                    .collect();
                                let mut frame = before.clone();
                                copy(
                                    &mut frame,
                                    stride,
                                    inset,
                                    &view,
                                    width,
                                    top..bottom,
                                    paper,
                                    KEEP,
                                );
                                assert_eq!(
                                    frame,
                                    model(
                                        &before,
                                        stride,
                                        inset,
                                        &view,
                                        width,
                                        &(top..bottom),
                                        paper,
                                        KEEP
                                    ),
                                    "a page {width} wide, {inset} in, in rows of {stride}, \
                                     {view_rows} rows into {frame_len} pixels, lit {top}..{bottom}"
                                );
                                shapes += 1;
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(shapes, 5 * 3 * 4 * 5 * 6 * 5);
    }

    /// A file of lines laid out whole, with the top of each of its
    /// rows, read as the frame reads the caret's row, and the height of
    /// the caret's box there.
    fn rows_of(doc: &Document, cfg: &ViewConfig, width: f32) -> (LayoutDoc, Vec<DocY>, f32) {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let lay = layout(
            doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            cfg,
            width,
        );
        let mut tops: Vec<DocY> = Vec::new();
        let mut height = None;
        for offset in 0..=doc.source.len() {
            if !doc.source.is_char_boundary(offset) {
                continue;
            }
            let Some(caret) = Caret::at(offset).geometry(&lay, doc, &mut fonts) else {
                continue;
            };
            let h = *height.get_or_insert(caret.h);
            assert_eq!(caret.h, h, "one height for each row, at byte {offset}");
            if tops.last().is_none_or(|&last| caret.y > last + 0.5) {
                tops.push(caret.y);
            }
        }
        (lay, tops, height.expect("the file has a row"))
    }

    /// The editor's documents, each with rows that wrap and blank rows.
    fn files_of_lines() -> [(&'static str, Document); 3] {
        let prose: String = (1..=12)
            .map(|i| {
                format!(
                    "Paragraph {i}: {}\n\n",
                    "the reader follows this text across the page ".repeat(4)
                )
            })
            .collect();
        let source = "# A title\n\nSome *words* and a [link](https://example.org) that wraps, with `code` and more words after it to reach the edge.\n\n\n- an item\n- another\n\n```rust\nfn main() {}\n```\n";
        let code = "fn main() {\n    let long = \"a string long enough to wrap in a narrow window, word after word after word\";\n\n\n    println!(\"{long}\");\n}\n";
        [
            ("text", load::text_document(&prose)),
            ("markdown source", load::code_document(Some("md"), source)),
            ("code", load::code_document(Some("rs"), code)),
        ]
    }

    /// The zooms and the line spacings of the tests: rows of a whole
    /// number of pixels, and rows with a fraction.
    const LOOKS: [(f32, u32); 6] = [
        (1.0, 100),
        (1.1, 100),
        (1.25, 100),
        (1.0, 40),
        (1.3, 70),
        (0.9, 130),
    ];

    /// The band counts its rows from the caret's box: a row above or
    /// under the caret's is a whole number of heights from it, within
    /// a hair. That holds for the editor's documents, a text file, the
    /// source of a markdown file and a code file, whose rows are in
    /// one face: a wrapped row and a blank row are rows like another.
    #[test]
    fn the_rows_of_a_file_of_lines_are_one_height_apart() {
        for (name, doc) in &files_of_lines() {
            for (zoom, percent) in LOOKS {
                let cfg = ViewConfig {
                    zoom,
                    measures: Measures::spaced(percent),
                    ..ViewConfig::default()
                };
                let (_, tops, h) = rows_of(doc, &cfg, 420.0);
                assert!(tops.len() > 8, "{name}: {} rows", tops.len());
                for pair in tops.windows(2) {
                    assert!(
                        (pair[1] - pair[0] - DocY::from(h)).abs() < 1e-3,
                        "{name} at zoom {zoom}, {percent}%: rows at {} and {}, {h} px a row",
                        pair[0],
                        pair[1]
                    );
                }
            }
        }
    }

    /// The edges of the lit rows are the pixel rows where the layout's
    /// own rows begin: the row at the band's top and the row under its
    /// last one, for the band around each row and each number of rows.
    /// An edge on a row of text is that row's to the pixel, since its
    /// boxes are cut there. An edge on a blank row is within a pixel.
    #[test]
    fn the_edges_of_the_band_are_on_the_rows_of_the_layout() {
        let (mut on_text, mut on_blank, mut moved) = (0, 0, 0);
        for (name, doc) in &files_of_lines() {
            for (zoom, percent) in LOOKS {
                let cfg = ViewConfig {
                    zoom,
                    measures: Measures::spaced(percent),
                    ..ViewConfig::default()
                };
                let (lay, tops, h) = rows_of(doc, &cfg, 420.0);
                let text_row = |top: DocY| lay.runs.iter().any(|run| (run.y - top).abs() < 0.5);
                // A frame is painted at a whole pixel
                // (`scroll::frame_offset`).
                let frame_y = (tops[0] - 600.0).floor();
                let pixel = |y: DocY| (y - frame_y).floor() as i64;
                for (at, &top) in tops.iter().enumerate() {
                    for lines in LINES {
                        let half = (lines / 2) as usize;
                        let (Some(first), Some(&after)) =
                            (at.checked_sub(half), tops.get(at + half + 1))
                        else {
                            continue;
                        };
                        let counted = band(caret_box(top, h), lines);
                        let lit = on_rows(counted.clone(), &lay);
                        let got = rows(lit, frame_y, 100_000).expect("the band is in the view");
                        if rows(counted, frame_y, 100_000) != Some(got.clone()) {
                            moved += 1;
                        }
                        for (edge, row) in [(got.start, tops[first]), (got.end, after)] {
                            let (edge, wanted) = (i64::from(edge), pixel(row));
                            if text_row(row) {
                                assert_eq!(
                                    edge, wanted,
                                    "{name} at zoom {zoom}, {percent}%: {lines} rows around row {at}"
                                );
                                on_text += 1;
                            } else {
                                assert!(
                                    (edge - wanted).abs() <= 1,
                                    "{name} at zoom {zoom}, {percent}%: {lines} rows around row {at}"
                                );
                                on_blank += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(
            on_text > 2_000 && on_blank > 500,
            "{on_text} and {on_blank} edges"
        );
        // The edges that the count alone puts a pixel off: the test
        // has some, or it would not show what `on_rows` is for.
        assert!(moved > 0, "no band of the test needs its edges moved");
    }

    const WRITING: Frame = Frame {
        on: true,
        editing: true,
        lifted: false,
        searching: false,
        pictured: false,
    };

    /// A text file of 60 short lines, laid out whole, with its fonts.
    fn sixty_lines() -> (Document, LayoutDoc, FontStore) {
        let source: String = (1..=60).map(|i| format!("line {i}\n")).collect();
        let doc = load::text_document(&source);
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let lay = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            900.0,
        );
        (doc, lay, fonts)
    }

    /// The offset of the start of line `number`, from 1.
    fn line_start(doc: &Document, number: usize) -> usize {
        doc.source.find(&format!("line {number}\n")).unwrap()
    }

    /// The rows of the view the caret's bar is painted on, as
    /// `caret_bar` cuts them in the window.
    fn bar_rows(caret: CaretBox, frame_y: DocY) -> Range<u32> {
        let top = crate::layout::relative_y(caret.y, frame_y);
        (top.max(0.0) as u32)..((top + caret.h).max(0.0) as u32)
    }

    #[test]
    fn a_frame_lights_the_band_around_the_caret_s_row() {
        let (doc, lay, mut fonts) = sixty_lines();
        let caret = Caret::at(line_start(&doc, 20) + 2);
        let at = caret.geometry(&lay, &doc, &mut fonts).unwrap();
        let frame_y = (at.y - 300.0).floor();
        let mut ask = |frame: Frame, lines: u32, frame_y: DocY| {
            lit_of(
                frame,
                lines,
                Some(caret),
                None,
                &lay,
                &doc,
                &mut fonts,
                frame_y,
                700,
            )
        };
        // One line: the rows of the caret's bar, to the pixel.
        let one = ask(WRITING, 1, frame_y).unwrap();
        assert_eq!(one, bar_rows(at, frame_y));
        // Each number more lights a row above and a row under.
        let row = one.end - one.start;
        for (lines, rows_lit) in [(3, 3), (5, 5), (7, 7), (9, 9)] {
            let lit = ask(WRITING, lines, frame_y).unwrap();
            assert_eq!(lit.end - lit.start, rows_lit * row, "{lines} lines");
            let half = (rows_lit - 1) / 2 * row;
            assert_eq!(lit, one.start - half..one.end + half, "{lines} lines");
        }
        // A frame that does not dim lights no band: it is the frame of
        // before.
        for other in [
            Frame {
                on: false,
                ..WRITING
            },
            Frame {
                editing: false,
                ..WRITING
            },
            Frame {
                lifted: true,
                ..WRITING
            },
            Frame {
                searching: true,
                ..WRITING
            },
            Frame {
                pictured: true,
                ..WRITING
            },
        ] {
            assert_eq!(ask(other, 3, frame_y), None, "{other:?}");
        }
        // The view scrolled away from the caret: nothing is dimmed.
        assert_eq!(ask(WRITING, 3, frame_y + 2_000.0), None);
        assert_eq!(
            ask(WRITING, 3, (frame_y - 2_000.0).max(0.0) - 5_000.0),
            None
        );
        // A band cut by the top of the view.
        let cut = ask(WRITING, 9, at.y.floor()).unwrap();
        assert_eq!(cut.start, 0);
        assert_eq!(cut.end, 5 * row);
    }

    #[test]
    fn a_frame_with_no_caret_dims_nothing() {
        let (doc, lay, mut fonts) = sixty_lines();
        assert_eq!(
            lit_of(WRITING, 3, None, None, &lay, &doc, &mut fonts, 0.0, 700),
            None
        );
    }

    #[test]
    fn the_band_of_the_first_and_of_the_last_row_is_cut_by_the_file() {
        let (doc, lay, mut fonts) = sixty_lines();
        let first = Caret::at(0);
        let top = first.geometry(&lay, &doc, &mut fonts).unwrap();
        let row = top.h as u32;
        // The view at the top of the page: two rows of the band of
        // five would be above the first row, where the page is empty.
        let lit = lit_of(
            WRITING,
            5,
            Some(first),
            None,
            &lay,
            &doc,
            &mut fonts,
            0.0,
            700,
        )
        .unwrap();
        assert_eq!(
            lit.start,
            (top.y - 2.0 * DocY::from(top.h)).max(0.0).floor() as u32
        );
        assert_eq!(lit.end, (top.y + 3.0 * DocY::from(top.h)).floor() as u32);
        // The row after the last line break is a row like another.
        let last = Caret::at(doc.source.len());
        let at = last.geometry(&lay, &doc, &mut fonts).unwrap();
        let frame_y = (at.y - 300.0).floor();
        let lit = lit_of(
            WRITING,
            3,
            Some(last),
            None,
            &lay,
            &doc,
            &mut fonts,
            frame_y,
            700,
        )
        .unwrap();
        assert_eq!(lit.end - lit.start, 3 * row);
        assert_eq!(lit.start + row, bar_rows(at, frame_y).start);
    }

    #[test]
    fn a_selection_made_with_the_keys_is_lit() {
        let (doc, lay, mut fonts) = sixty_lines();
        // The caret on line 30, the selection from line 22 to it.
        let (anchor, head) = (line_start(&doc, 22), line_start(&doc, 30) + 3);
        let caret = Caret::at(head);
        let at = caret.geometry(&lay, &doc, &mut fonts).unwrap();
        let from = Caret::at(anchor).geometry(&lay, &doc, &mut fonts).unwrap();
        let frame_y = (at.y - 400.0).floor();
        let alone = lit_of(
            WRITING,
            3,
            Some(caret),
            None,
            &lay,
            &doc,
            &mut fonts,
            frame_y,
            700,
        )
        .unwrap();
        let grown = lit_of(
            WRITING,
            3,
            Some(caret),
            Some(anchor..head),
            &lay,
            &doc,
            &mut fonts,
            frame_y,
            700,
        )
        .unwrap();
        assert_eq!(
            grown.start,
            bar_rows(from, frame_y).start,
            "from the row of its start"
        );
        assert_eq!(grown.end, alone.end, "to the row under the caret's");
        // A selection inside the band changes nothing.
        let small = lit_of(
            WRITING,
            3,
            Some(caret),
            Some(head - 2..head),
            &lay,
            &doc,
            &mut fonts,
            frame_y,
            700,
        );
        assert_eq!(small, Some(alone));
    }

    #[test]
    fn a_selection_to_a_row_the_layout_does_not_hold_lights_the_view_to_its_edge() {
        use crate::layout::{layout_begin, layout_more};
        // 400 lines, laid out around a view at the top: the rows far
        // under it are measured and dropped, as in the window.
        let source: String = (1..=400).map(|i| format!("line {i}\n")).collect();
        let doc = load::text_document(&source);
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig::default();
        let (mut lay, mut pass) = layout_begin(&doc, &cfg, 900.0);
        pass.retain_around(0.0, 600.0);
        assert!(layout_more(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            &mut lay,
            &mut pass,
            None,
        ));
        let caret = Caret::at(line_start(&doc, 5));
        let far = doc.source.len();
        assert!(Caret::at(far).geometry(&lay, &doc, &mut fonts).is_none());
        // Select all from line 5: the end of the file is not laid out.
        let lit = lit_of(
            WRITING,
            3,
            Some(caret),
            Some(0..far),
            &lay,
            &doc,
            &mut fonts,
            0.0,
            600,
        )
        .unwrap();
        assert_eq!(lit.end, 600, "the view is lit to its bottom edge");
        let first = Caret::at(0).geometry(&lay, &doc, &mut fonts).unwrap();
        assert_eq!(lit.start, bar_rows(first, 0.0).start);
    }

    /// The rule with the box of each end of the selection asked of the
    /// layout, the caret's end among them: the model `lit_rows` is held
    /// to.
    #[allow(clippy::too_many_arguments)]
    fn lit_rows_each_end_asked(
        lines: u32,
        caret: Option<(Caret, CaretBox)>,
        selected: Option<Range<usize>>,
        lay: &LayoutDoc,
        doc: &Document,
        fonts: &mut FontStore,
        frame_y: DocY,
        view_px: u32,
    ) -> Option<Range<u32>> {
        let (caret, at) = caret?;
        let mut lit = band(at, lines);
        if let Some(selected) = selected {
            let mut end = |offset: usize| match Caret::at(offset).geometry(lay, doc, fonts) {
                Some(row) => End::Row(row),
                None if offset < caret.offset => End::Above,
                None => End::Under,
            };
            lit = grown(lit, [end(selected.start), end(selected.end)]);
        }
        rows(on_rows(lit, lay), frame_y, view_px)
    }

    /// The end of a selection that is the caret takes the caret's box,
    /// read once for the frame, where each end asked the layout for
    /// its own (the hunt of Task 577, claim A3). The lit rows are the
    /// same: for selections of files whose lines wrap, with the caret
    /// at the start, at the end and at neither, and for a selection
    /// to a row the layout does not hold.
    #[test]
    fn the_caret_s_end_of_a_selection_has_the_caret_s_box() {
        let compared = std::cell::Cell::new(0);
        let same = |caret: usize,
                    selected: Range<usize>,
                    lay: &LayoutDoc,
                    doc: &Document,
                    fonts: &mut FontStore,
                    said: &str| {
            let seen = caret_row(WRITING, Some(Caret::at(caret)), lay, doc, fonts);
            let Some((_, at)) = seen else {
                return;
            };
            let frame_y = (at.y - 250.0).floor();
            let range = Some(selected.clone());
            let lit = lit_rows(3, seen, range.clone(), lay, doc, fonts, frame_y, 600);
            let model = lit_rows_each_end_asked(3, seen, range, lay, doc, fonts, frame_y, 600);
            assert_eq!(lit, model, "{said}, caret {caret}, selection {selected:?}");
            compared.set(compared.get() + 1);
        };
        for (name, doc) in &files_of_lines() {
            let cfg = ViewConfig {
                zoom: 1.1,
                ..ViewConfig::default()
            };
            let mut fonts = FontStore::new();
            let mut media = MediaCache::offline(PathBuf::from("."));
            let lay = layout(
                doc,
                &Theme::default_dark(),
                &mut fonts,
                &mut media,
                &cfg,
                420.0,
            );
            let len = doc.source.len();
            let offsets: Vec<usize> = (0..=len)
                .filter(|&at| doc.source.is_char_boundary(at))
                .step_by((len / 14).max(1))
                .collect();
            for (i, &start) in offsets.iter().enumerate() {
                for &end in &offsets[i + 1..] {
                    let between = offsets[i + (offsets.len() - i) / 2];
                    for caret in [start, end, between] {
                        same(caret, start..end, &lay, doc, &mut fonts, name);
                    }
                }
            }
        }
        let wrapped = compared.get();
        assert!(wrapped > 500, "{wrapped} selections compared");

        // A selection from the caret to the end of a file laid out
        // around its top: the far end has no row.
        use crate::layout::{layout_begin, layout_more};
        let source: String = (1..=400).map(|i| format!("line {i}\n")).collect();
        let doc = load::text_document(&source);
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig::default();
        let (mut lay, mut pass) = layout_begin(&doc, &cfg, 900.0);
        pass.retain_around(0.0, 600.0);
        assert!(layout_more(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            &mut lay,
            &mut pass,
            None,
        ));
        let (near, far) = (line_start(&doc, 5), doc.source.len());
        assert!(Caret::at(far).geometry(&lay, &doc, &mut fonts).is_none());
        same(near, near..far, &lay, &doc, &mut fonts, "to a row not held");
        same(near, 0..near, &lay, &doc, &mut fonts, "from the top");
        assert_eq!(compared.get(), wrapped + 2);
    }

    /// The band of one line is the rows of the caret's bar at each
    /// place of a file whose lines wrap: the end of a row, the start
    /// of the next one, a blank row. The band is around the row the
    /// caret is drawn on, never the one beside it.
    #[test]
    fn the_band_is_around_the_row_the_caret_is_drawn_on() {
        for (name, doc) in &files_of_lines() {
            let cfg = ViewConfig {
                zoom: 1.1,
                ..ViewConfig::default()
            };
            let mut fonts = FontStore::new();
            let mut media = MediaCache::offline(PathBuf::from("."));
            let lay = layout(
                doc,
                &Theme::default_dark(),
                &mut fonts,
                &mut media,
                &cfg,
                420.0,
            );
            let mut places = 0;
            for offset in 0..=doc.source.len() {
                if !doc.source.is_char_boundary(offset) {
                    continue;
                }
                let caret = Caret::at(offset);
                let Some(at) = caret.geometry(&lay, doc, &mut fonts) else {
                    continue;
                };
                let frame_y = (at.y - 250.0).floor();
                let lit = lit_of(
                    WRITING,
                    1,
                    Some(caret),
                    None,
                    &lay,
                    doc,
                    &mut fonts,
                    frame_y,
                    600,
                );
                assert_eq!(lit, Some(bar_rows(at, frame_y)), "{name}, byte {offset}");
                places += 1;
            }
            assert!(places > 100, "{name}: {places} places");
        }
    }

    /// A file with no text, and a file of blank lines alone: the caret
    /// has a row, and the frame lights it.
    #[test]
    fn an_empty_file_and_a_file_of_blank_lines_have_a_lit_row() {
        for source in ["", "\n", "\n\n\n\n"] {
            for doc in [
                load::text_document(source),
                load::code_document(Some("md"), source),
            ] {
                let mut fonts = FontStore::new();
                let mut media = MediaCache::offline(PathBuf::from("."));
                let lay = layout(
                    &doc,
                    &Theme::default_dark(),
                    &mut fonts,
                    &mut media,
                    &ViewConfig::default(),
                    600.0,
                );
                for offset in 0..=source.len() {
                    let caret = Caret::at(offset);
                    let at = caret.geometry(&lay, &doc, &mut fonts);
                    let lit = lit_of(
                        WRITING,
                        3,
                        Some(caret),
                        None,
                        &lay,
                        &doc,
                        &mut fonts,
                        0.0,
                        400,
                    );
                    match at {
                        Some(at) => {
                            let lit = lit.expect("a caret with a row has its band");
                            let bar = bar_rows(at, 0.0);
                            assert!(
                                lit.start <= bar.start && lit.end >= bar.end,
                                "{source:?} at {offset}"
                            );
                        }
                        None => assert_eq!(lit, None, "{source:?} at {offset}"),
                    }
                }
            }
        }
    }

    /// The dim mixes a pixel with the page's color, so the empty part
    /// of a page is unchanged by it. That holds when the empty part of
    /// the editor's page is `paint::paper`: a text file, the source of
    /// a markdown file and a code file, with and without line numbers.
    #[test]
    fn the_empty_part_of_the_editor_s_page_is_the_paper() {
        use crate::style::theme::Rgba;
        let numbers = Rgba {
            r: 120,
            g: 130,
            b: 140,
            a: 255,
        };
        // The code's own background differs from the page's in this
        // theme: a page painted on the other one would show.
        let theme = Theme::default_dark();
        assert_ne!(theme.blocks.code_bg, theme.surface.background);
        {
            for (name, doc) in &files_of_lines() {
                for numbers in [None, Some(numbers)] {
                    let mut fonts = FontStore::new();
                    let mut media = MediaCache::offline(PathBuf::from("."));
                    let cfg = ViewConfig::default();
                    let lay = layout(doc, &theme, &mut fonts, &mut media, &cfg, 420.0);
                    let (width, height) = (420u32, 300u32);
                    let pixels = crate::paint::band_numbered(
                        &lay,
                        doc,
                        &theme,
                        &mut fonts,
                        &mut media,
                        &[],
                        numbers,
                        0.0,
                        width,
                        height,
                    );
                    let paper = crate::paint::paper(doc, &theme);
                    let paper = crate::paint::pixel(paper.r, paper.g, paper.b);
                    let blank = pixels.iter().filter(|&&p| p == paper).count();
                    assert!(
                        blank * 2 > pixels.len(),
                        "{name}, numbers {}: {blank} of {} pixels are the paper",
                        numbers.is_some(),
                        pixels.len()
                    );
                    // The first row of the picture is above the first
                    // line of the text: each of its pixels is the
                    // page's, the room of the line numbers too.
                    assert!(
                        pixels[..width as usize].iter().all(|&p| p == paper),
                        "{name}, numbers {}: the row above the text",
                        numbers.is_some()
                    );
                    // A dimmed copy of the picture differs from it in
                    // ink alone: no pixel of the paper moves. The
                    // faintest edge of a letter can join the paper.
                    let mut dimmed = vec![0u32; pixels.len()];
                    copy(
                        &mut dimmed,
                        width as usize,
                        0,
                        &pixels,
                        width as usize,
                        0..0,
                        paper,
                        KEEP,
                    );
                    let mut inked = 0;
                    for (was, now) in pixels.iter().zip(&dimmed) {
                        if *was == paper {
                            assert_eq!(*now, paper, "{name}: the paper stays");
                        } else if *now != paper {
                            assert_ne!(now, was, "{name}: ink is dimmed");
                            inked += 1;
                        }
                    }
                    assert!(
                        inked > 500,
                        "{name}: {inked} pixels of ink in the dimmed copy"
                    );
                }
            }
        }
    }

    /// `on_rows` finds an edge's run through the layout's index of
    /// heights: the run that a walk of each run finds, kept here as the
    /// reference, for edges a hair above, on and under the top of each
    /// run, on each look. A layout made whole has its runs in the tail
    /// of the index, then in the index once it is brought up to date.
    #[test]
    fn an_edge_is_put_on_the_run_a_walk_of_each_run_finds() {
        let walk = |edge: DocY, lay: &LayoutDoc| {
            lay.runs
                .iter()
                .map(|run| run.y)
                .find(|top| (top - edge).abs() < 0.5)
                .unwrap_or(edge)
        };
        let mut edges = 0;
        for (name, doc) in &files_of_lines() {
            for (zoom, percent) in LOOKS {
                let cfg = ViewConfig {
                    zoom,
                    measures: Measures::spaced(percent),
                    ..ViewConfig::default()
                };
                let mut fonts = FontStore::new();
                let mut media = MediaCache::offline(PathBuf::from("."));
                let mut lay = layout(
                    doc,
                    &Theme::default_dark(),
                    &mut fonts,
                    &mut media,
                    &cfg,
                    420.0,
                );
                for indexed in [false, true] {
                    if indexed {
                        lay.index_more();
                    }
                    let tops: Vec<DocY> = lay.runs.iter().map(|run| run.y).collect();
                    for top in tops {
                        for edge in [top - 0.7, top - 0.3, top, top + 0.3, top + 0.7] {
                            let lit = on_rows(edge..edge + 1.0, &lay);
                            assert_eq!(
                                (lit.start, lit.end),
                                (walk(edge, &lay), walk(edge + 1.0, &lay)),
                                "{name} at a zoom of {zoom} and {percent}%, an edge at {edge}, \
                                 the index up to date: {indexed}"
                            );
                            edges += 1;
                        }
                    }
                }
            }
        }
        assert!(edges > 1000, "{edges} edges");
    }
}
