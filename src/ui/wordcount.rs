//! The count's rest and its text size, which the status bar uses, and
//! the busy dot's corner. With the status bar off, the dot is alone
//! at the page's bottom right, on a small plate of the page's own
//! color (`paint::paper`), so the text scrolling under it never
//! crosses it. With the bar on, the bar draws the count and the dot.
//! `ui::busy` says when the dot shows.

use std::time::Duration;

use crate::paint::painter::Painter;
use crate::style::theme::{Rgba, Theme};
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

/// The busy dot's width and height.
pub const DOT: f32 = 8.0;
/// How far the dot's middle is above the plate's.
const DOT_RISE: f32 = 2.0;

/// The plate's left, top and width in a window `width` by `height`.
pub fn plate(width: f32, height: f32) -> (f32, f32, f32) {
    let w = DOT + 2.0 * PAD;
    let x = (width - w - RIGHT).max(0.0);
    (x, height - HEIGHT - BOTTOM, w)
}

/// The dot's left and top. In a window narrower than the plate the dot
/// keeps to the window's right end, and to its left in a window too
/// narrow for the dot.
pub fn dot(width: f32, height: f32) -> (f32, f32) {
    let (x, y, w) = plate(width, height);
    let right = (x + w).min(width);
    (
        (right - PAD - DOT).max(0.0),
        y + (HEIGHT - DOT) / 2.0 - DOT_RISE,
    )
}

/// Draws the busy dot on its plate, in the theme's `strike` color.
pub fn draw(painter: &mut Painter, theme: &Theme, paper: Rgba, width: f32, height: f32) {
    let (x, y, w) = plate(width, height);
    painter.fill(x, y, w, HEIGHT, RADIUS, paper);
    let (dot_x, dot_y) = dot(width, height);
    painter.fill(dot_x, dot_y, DOT, DOT, DOT / 2.0, theme.text.strike);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dot_is_in_the_bottom_right_clear_of_the_scrollbar() {
        let (x, y, w) = plate(1200.0, 800.0);
        assert_eq!(w, DOT + 2.0 * PAD);
        assert_eq!(x + w, 1200.0 - STRIP_WIDTH - 4.0);
        assert_eq!(y + HEIGHT, 800.0 - BOTTOM);
        let (dot_x, dot_y) = dot(1200.0, 800.0);
        assert_eq!(dot_x + DOT, x + w - PAD);
        assert_eq!(dot_y + DOT / 2.0, y + HEIGHT / 2.0 - DOT_RISE);
        assert_eq!(DOT_RISE, 2.0);
    }

    /// The place the dot had beside a count, and alone, before the
    /// status bar took the count: `409-dot-read.py` reads it there.
    #[test]
    fn the_dot_is_where_it_was_with_the_corner_count() {
        assert_eq!(dot(1000.0, 600.0), (1000.0 - RIGHT - PAD - DOT, 575.0));
    }

    #[test]
    fn a_narrow_window_keeps_the_dot_in_view() {
        // Narrower than the plate: the dot at the window's right end.
        let (x, _, w) = plate(20.0, 800.0);
        assert_eq!((x, w), (0.0, 24.0));
        assert_eq!(dot(20.0, 800.0).0 + DOT, 20.0 - PAD);
        // Too narrow for the dot: at the left.
        assert_eq!(dot(10.0, 800.0).0, 0.0);
    }
}
