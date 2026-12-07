//! The count's rest and its text size, which the status bar uses, and
//! the busy sign's corner. With the status bar off, the sign is alone
//! at the page's bottom right, on a small plate of the page's own
//! color (`paint::paper`), so the text scrolling under it never
//! crosses it. With the bar on, the bar draws the count and the sign.
//! `ui::busy` says when the sign shows.

use std::time::Duration;

use crate::paint::painter::Painter;
use crate::style::theme::{Rgba, Theme};
use crate::ui::icons::{self, Icon, Icons};
use crate::ui::scrollbar::STRIP_WIDTH;

/// How long a change rests before the file is counted again, so a burst
/// of typing or a selection drag costs one count at its end.
pub const REST: Duration = Duration::from_millis(150);

/// The size of the count's text.
pub const SIZE: f32 = 12.0;
const PAD: f32 = 8.0;
const HEIGHT: f32 = 22.0;
const RADIUS: f32 = 6.0;
/// Clear of the scrollbar's strip on the right, close to the bottom.
const RIGHT: f32 = STRIP_WIDTH + 4.0;
const BOTTOM: f32 = 8.0;

/// The room of the busy sign, its width and height. The sign is a ring
/// open at the top (`Icon::Busy`), drawn in a square of `icons::SIDE`
/// centered on the room. The square is wider than the room: the ring's
/// ink is about 9 px wide, and the pads of the plate and of the status
/// bar hold what passes the room.
pub const BUSY: f32 = 8.0;
/// How far the room's middle is above the plate's.
const BUSY_RISE: f32 = 2.0;

/// The plate's left, top and width in a window `width` by `height`.
pub fn plate(width: f32, height: f32) -> (f32, f32, f32) {
    let w = BUSY + 2.0 * PAD;
    let x = (width - w - RIGHT).max(0.0);
    (x, height - HEIGHT - BOTTOM, w)
}

/// The left and the top of the sign's room. In a window narrower than
/// the plate the room keeps to the window's right end, and to its left
/// in a window too narrow for it.
pub fn busy(width: f32, height: f32) -> (f32, f32) {
    let (x, y, w) = plate(width, height);
    let right = (x + w).min(width);
    (
        (right - PAD - BUSY).max(0.0),
        y + (HEIGHT - BUSY) / 2.0 - BUSY_RISE,
    )
}

/// Draws the busy sign on its plate, in the theme's `strike` color.
/// `scale` is the painter's, for the size of the ring, and `icons`
/// keeps the ring as rendered, by size.
pub fn draw(
    painter: &mut Painter,
    theme: &Theme,
    icons: &mut Icons,
    paper: Rgba,
    width: f32,
    height: f32,
    scale: f32,
) {
    let (x, y, w) = plate(width, height);
    painter.fill(x, y, w, HEIGHT, RADIUS, paper);
    let side = (icons::SIDE * scale).round() as u32;
    let Some(mask) = icons.mask(Icon::Busy, side) else {
        return;
    };
    let (room_x, room_y) = busy(width, height);
    let lead = (side as f32 / scale - BUSY) / 2.0;
    let color = theme.text.strike;
    painter.mask(room_x - lead, room_y - lead, mask.width, &mask.alpha, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sign_is_in_the_bottom_right_clear_of_the_scrollbar() {
        let (x, y, w) = plate(1200.0, 800.0);
        assert_eq!(w, BUSY + 2.0 * PAD);
        assert_eq!(x + w, 1200.0 - STRIP_WIDTH - 4.0);
        assert_eq!(y + HEIGHT, 800.0 - BOTTOM);
        let (room_x, room_y) = busy(1200.0, 800.0);
        assert_eq!(room_x + BUSY, x + w - PAD);
        assert_eq!(room_y + BUSY / 2.0, y + HEIGHT / 2.0 - BUSY_RISE);
        assert_eq!(BUSY_RISE, 2.0);
    }

    /// The room in a window of 1000 by 600, where `409-busy-read.py`
    /// reads the sign with the status bar off.
    #[test]
    fn the_room_is_where_the_recipe_reads_it() {
        assert_eq!(busy(1000.0, 600.0), (1000.0 - RIGHT - PAD - BUSY, 575.0));
    }

    /// In the corner the busy sign is the ring of the status bar: the
    /// middle of its room is the plate's color, with ink on both sides
    /// and under it, and none above it.
    #[test]
    fn the_corner_shows_an_open_ring_centered_on_its_room() {
        use crate::style::fonts::FontStore;
        use tiny_skia::Pixmap;
        let mut fonts = FontStore::new();
        let mut icons = Icons::default();
        let theme = Theme::default_dark();
        let paper = Rgba {
            r: 250,
            g: 250,
            b: 250,
            a: 255,
        };
        for scale in [1.0_f32, 1.25, 1.3125, 2.0] {
            let (w, h) = ((200.0 * scale) as u32, (100.0 * scale) as u32);
            let mut pixmap = Pixmap::new(w, h).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, scale);
            draw(&mut painter, &theme, &mut icons, paper, 200.0, 100.0, scale);
            drop(painter);
            let (x, y) = busy(200.0, 100.0);
            let cx = ((x + BUSY / 2.0) * scale).floor() as i32;
            let cy = ((y + BUSY / 2.0) * scale).floor() as i32;
            let inked = |x: i32, y: i32| {
                let pixel = pixmap.pixel(x as u32, y as u32).unwrap();
                pixel.alpha() != 0
                    && (pixel.red(), pixel.green(), pixel.blue()) != (paper.r, paper.g, paper.b)
            };
            let reach = (7.0 * scale).ceil() as i32;
            assert!(
                !inked(cx, cy),
                "at {scale}: the middle of the ring is empty"
            );
            assert!(
                !(cy - reach..cy).any(|y| inked(cx, y)),
                "at {scale}: the ring is open at the top"
            );
            assert!(
                (cy + 1..=cy + reach).any(|y| inked(cx, y)),
                "at {scale}: the ring is closed at the bottom"
            );
            let row: Vec<i32> = (cx - reach..=cx + reach)
                .filter(|x| inked(*x, cy))
                .collect();
            let (first, last) = (row[0], row[row.len() - 1]);
            assert!(first < cx && cx < last, "at {scale}: {first} and {last}");
            assert!(
                ((cx - first) - (last - cx)).abs() <= 1,
                "at {scale}: {first}, {cx}, {last}"
            );
        }
    }

    /// A window too narrow for the sign: its room is at the left edge
    /// and the ring starts before the canvas. What is outside is not
    /// painted.
    #[test]
    fn a_window_too_narrow_for_the_sign_paints_what_fits() {
        use crate::style::fonts::FontStore;
        use tiny_skia::Pixmap;
        let mut fonts = FontStore::new();
        let mut icons = Icons::default();
        let theme = Theme::default_dark();
        let paper = Rgba {
            r: 250,
            g: 250,
            b: 250,
            a: 255,
        };
        for width in [1.0_f32, 6.0, 10.0, 20.0] {
            let mut pixmap = Pixmap::new(width as u32, 60).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            draw(&mut painter, &theme, &mut icons, paper, width, 60.0, 1.0);
        }
    }

    #[test]
    fn a_narrow_window_keeps_the_sign_in_view() {
        // Narrower than the plate: the room at the window's right end.
        let (x, _, w) = plate(20.0, 800.0);
        assert_eq!((x, w), (0.0, 24.0));
        assert_eq!(busy(20.0, 800.0).0 + BUSY, 20.0 - PAD);
        // Too narrow for the room: at the left.
        assert_eq!(busy(10.0, 800.0).0, 0.0);
    }
}
