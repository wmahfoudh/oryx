//! Scrollbar geometry, when a bar shows, and its drawing over the
//! presented frame. The page's bar and the sidebar's follow one rule
//! and have one look.

use std::time::{Duration, Instant};

use crate::layout::{length_f32, DocY};
use crate::style::theme::Rgba;

/// Total scrollbar strip width at the right window edge, in logical
/// units: a press there takes the page's bar.
pub const STRIP_WIDTH: f32 = 12.0;
pub const MIN_THUMB: f32 = 24.0;
/// The thumb's width while it shows, and while the pointer is in the
/// strip where a press takes it or holds it, in logical units.
pub const THIN: f32 = 3.0;
pub const WIDE: f32 = 6.0;
/// The thumb's distance from the edge it runs along.
pub const INSET: f32 = 2.0;
/// How long a bar stays after what it scrolls scrolled, while the
/// pointer is away and nothing holds it: between VS Code's 0.5 s,
/// followed by a fade, and GTK's 2 s.
pub const STAYS: Duration = Duration::from_secs(1);

/// What decides whether a bar shows and how wide: the pointer over
/// what it scrolls, the pointer in its strip, and the last scroll.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Bar {
    over: bool,
    strip: bool,
    scrolled_at: Option<Instant>,
}

impl Bar {
    /// Sets where the pointer is: over what the bar scrolls, and in
    /// its strip. Answers whether that changed, so the caller paints
    /// again only then.
    pub fn point(&mut self, over: bool, strip: bool) -> bool {
        let strip = over && strip;
        let changed = (over, strip) != (self.over, self.strip);
        self.over = over;
        self.strip = strip;
        changed
    }

    pub fn over(&self) -> bool {
        self.over
    }

    /// Notes a scroll at `now`: the bar stays `STAYS` from here.
    pub fn scrolled(&mut self, now: Instant) {
        self.scrolled_at = Some(now);
    }

    /// Whether the bar shows at `now`: while the pointer is over what
    /// it scrolls or `held` holds it, and for `STAYS` after a scroll.
    pub fn shown(&self, held: bool, now: Instant) -> bool {
        self.over
            || held
            || self
                .scrolled_at
                .is_some_and(|at| now.saturating_duration_since(at) < STAYS)
    }

    /// Whether the thumb is wide: while the pointer is in the strip or
    /// `held` holds it.
    pub fn wide(&self, held: bool) -> bool {
        held || self.strip
    }

    /// When a bar shown for a scroll is due to hide, while one is: the
    /// loop wakes then.
    pub fn hides_at(&self) -> Option<Instant> {
        self.scrolled_at.map(|at| at + STAYS)
    }

    /// Ends the time of a scroll that is over at `now`. Answers whether
    /// the bar then goes, so that the caller paints a frame.
    pub fn end(&mut self, held: bool, now: Instant) -> bool {
        match self.scrolled_at {
            Some(at) if now >= at + STAYS => {
                self.scrolled_at = None;
                !self.over && !held
            }
            _ => false,
        }
    }
}

/// Thumb `(y, height)` in track pixels. None when the document fits.
/// Geometry is proportional, so only the minimum height needs `scale`.
pub fn thumb(
    doc_height: DocY,
    viewport_h: f32,
    scroll_y: DocY,
    track_h: f32,
    scale: f32,
) -> Option<(f32, f32)> {
    if doc_height <= DocY::from(viewport_h) {
        return None;
    }
    let height = length_f32((DocY::from(viewport_h) / doc_height) * DocY::from(track_h))
        .max(MIN_THUMB * scale)
        .min(track_h);
    let max_scroll = (doc_height - DocY::from(viewport_h)).max(1.0);
    let y = length_f32((scroll_y / max_scroll).clamp(0.0, 1.0) * DocY::from(track_h - height));
    Some((y, height))
}

/// Maps a thumb y position back to a scroll offset.
pub fn scroll_for_thumb(
    thumb_y: f32,
    thumb_h: f32,
    track_h: f32,
    doc_height: DocY,
    viewport_h: f32,
) -> DocY {
    let span = (track_h - thumb_h).max(1.0);
    (DocY::from(thumb_y) / DocY::from(span)).clamp(0.0, 1.0)
        * (doc_height - DocY::from(viewport_h)).max(0.0)
}

/// Paints the thumb into a 0RGB frame of `width x height`: `wide` or
/// thin, with round ends, `INSET` from the frame's right edge, blended
/// over what the frame holds. `thumb` is its top and its height in
/// pixels.
pub fn draw(
    frame: &mut [u32],
    width: u32,
    height: u32,
    thumb: (f32, f32),
    color: Rgba,
    scale: f32,
    wide: bool,
) {
    let w = if wide { WIDE } else { THIN } * scale;
    let right = width as f32 - INSET * scale;
    let left = right - w;
    let radius = w / 2.0;
    let (top, bottom) = (thumb.0.max(0.0), (thumb.0 + thumb.1).min(height as f32));
    if bottom <= top || left < 0.0 {
        return;
    }
    let x0 = left.floor() as u32;
    let x1 = (right.ceil() as u32).min(width);
    let y0 = top.floor() as u32;
    let y1 = (bottom.ceil() as u32).min(height);
    let axis = left + radius;
    // The straight part between the two half discs; a thumb shorter
    // than its width is a disc.
    let (straight0, straight1) = (top + radius, (bottom - radius).max(top + radius));
    const SAMPLES: u32 = 4;
    for y in y0..y1 {
        let row = (y * width) as usize;
        let (py0, py1) = (y as f32, y as f32 + 1.0);
        let in_straight = py0 >= straight0 && py1 <= straight1;
        for x in x0..x1 {
            let (px0, px1) = (x as f32, x as f32 + 1.0);
            let cover = if in_straight {
                // Between the ends a pixel is covered by its overlap
                // with the thumb's two sides and with its top and bottom.
                (px1.min(right) - px0.max(left)).max(0.0)
                    * (py1.min(bottom) - py0.max(top)).max(0.0)
            } else {
                // At the ends, the share of samples inside the capsule.
                let mut inside = 0;
                for sy in 0..SAMPLES {
                    let cy = py0 + (sy as f32 + 0.5) / SAMPLES as f32;
                    if cy < top || cy >= bottom {
                        continue;
                    }
                    let near = cy.clamp(straight0, straight1);
                    for sx in 0..SAMPLES {
                        let cx = px0 + (sx as f32 + 0.5) / SAMPLES as f32;
                        let (dx, dy) = (cx - axis, cy - near);
                        if dx * dx + dy * dy <= radius * radius {
                            inside += 1;
                        }
                    }
                }
                inside as f32 / (SAMPLES * SAMPLES) as f32
            };
            if cover <= 0.0 {
                continue;
            }
            let a = cover.min(1.0) * color.a as f32 / 255.0;
            let at = row + x as usize;
            let under = frame[at];
            let mix = |src: u8, shift: u32| {
                let dst = ((under >> shift) & 0xFF) as f32;
                (src as f32 * a + dst * (1.0 - a)).round() as u8
            };
            frame[at] = crate::paint::pixel(mix(color.r, 16), mix(color.g, 8), mix(color.b, 0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn no_thumb_when_document_fits() {
        assert_eq!(thumb(200.0, 300.0, 0.0, 300.0, 1.0), None);
    }

    #[test]
    fn min_thumb_scales_with_the_display() {
        let (_, h) = thumb(1_000_000.0, 300.0, 0.0, 300.0, 2.0).unwrap();
        assert_eq!(h, 2.0 * MIN_THUMB);
    }

    /// The columns of a frame row that the thumb painted.
    fn painted_columns(frame: &[u32], width: u32, row: u32) -> Vec<u32> {
        (0..width)
            .filter(|x| frame[(row * width + x) as usize] != 0xFF00_0000)
            .collect()
    }

    fn white() -> Rgba {
        Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        }
    }

    #[test]
    fn the_thumb_is_thin_or_wide_and_clear_of_the_edge() {
        let (width, height) = (100u32, 40u32);
        for (scale, wide, columns) in [
            (1.0, false, 3..=3),
            (1.0, true, 6..=6),
            (2.0, false, 6..=6),
            (1.25, false, 4..=5),
        ] {
            let mut frame = vec![0xFF00_0000u32; (width * height) as usize];
            draw(&mut frame, width, height, (0.0, 40.0), white(), scale, wide);
            let painted = painted_columns(&frame, width, 20);
            assert!(
                columns.contains(&(painted.len() as u32)),
                "{scale} {wide}: {painted:?}"
            );
            let inset = (INSET * scale) as u32;
            assert!(
                painted.iter().all(|x| *x < width - inset),
                "{scale} {wide}: the inset stays clear, {painted:?}"
            );
        }
    }

    #[test]
    fn the_ends_of_the_thumb_are_round() {
        let (width, height) = (100u32, 40u32);
        let mut frame = vec![0xFF00_0000u32; (width * height) as usize];
        draw(&mut frame, width, height, (0.0, 40.0), white(), 2.0, true);
        let middle = painted_columns(&frame, width, 20);
        let first = painted_columns(&frame, width, 0);
        assert_eq!(middle.len(), 12, "{middle:?}");
        assert!(
            first.len() < middle.len(),
            "the top row is narrower: {first:?}"
        );
        let corner = frame[middle[0] as usize];
        let inner = frame[(20 * width + middle[0]) as usize];
        assert!(
            (corner & 0xFF) < (inner & 0xFF),
            "the top left pixel is partly covered: {corner:x} {inner:x}"
        );
    }

    /// The thumb's pixels carry 0xFF in their top byte, which KWin 6.8
    /// reads as the opacity, and it blends over what the frame holds.
    #[test]
    fn the_thumb_paints_opaque_pixels_over_the_frame() {
        let (width, height) = (100u32, 40u32);
        let mut frame = vec![0xFF10_2030u32; (width * height) as usize];
        let color = Rgba {
            r: 10,
            g: 20,
            b: 30,
            a: 255,
        };
        draw(&mut frame, width, height, (0.0, 40.0), color, 1.0, true);
        // Wide at a scale of 1: columns 92 to 97, the inset after them.
        let pixel = frame[(20 * width + 94) as usize];
        assert_eq!(pixel >> 24, 0xFF);
        assert_eq!(
            pixel & 0x00FF_FFFF,
            0x000A_141E,
            "a covered pixel is the color"
        );
    }

    #[test]
    fn a_bar_shows_while_pointed_held_or_just_scrolled() {
        let now = Instant::now();
        let mut bar = Bar::default();
        assert!(!bar.shown(false, now), "at rest it is hidden");
        assert!(bar.shown(true, now), "held");
        assert!(bar.point(true, false), "the pointer comes over");
        assert!(!bar.point(true, false), "the same place changes nothing");
        assert!(bar.shown(false, now) && !bar.wide(false));
        assert!(bar.point(true, true));
        assert!(bar.wide(false), "wide in its strip");
        assert!(bar.point(false, true), "away: the strip goes with it");
        assert!(!bar.wide(false) && !bar.shown(false, now));
        bar.scrolled(now);
        assert!(
            bar.shown(false, now + STAYS / 2),
            "for a while after a scroll"
        );
        assert!(!bar.shown(false, now + STAYS), "and no longer");
        assert_eq!(bar.hides_at(), Some(now + STAYS));
        assert!(!bar.end(false, now + STAYS / 2), "not due yet");
        assert!(bar.end(false, now + STAYS), "due: the bar goes");
        assert_eq!(bar.hides_at(), None, "nothing waits after it");
        bar.scrolled(now);
        bar.point(true, false);
        assert!(
            !bar.end(false, now + STAYS),
            "due while the pointer is over: the bar stays, no frame"
        );
        assert_eq!(bar.hides_at(), None);
    }

    #[test]
    fn thumb_is_proportional() {
        let (y, h) = thumb(1200.0, 300.0, 0.0, 300.0, 1.0).unwrap();
        assert_eq!(y, 0.0);
        assert!((h - 75.0).abs() < 0.5);
    }

    #[test]
    fn thumb_reaches_track_end_at_max_scroll() {
        let (y, h) = thumb(1200.0, 300.0, 900.0, 300.0, 1.0).unwrap();
        assert!((y + h - 300.0).abs() < 0.5);
    }

    #[test]
    fn thumb_round_trips_to_scroll() {
        let (y, h) = thumb(1200.0, 300.0, 450.0, 300.0, 1.0).unwrap();
        let back = scroll_for_thumb(y, h, 300.0, 1200.0, 300.0);
        assert!((back - 450.0).abs() < 1.0);
    }
}
