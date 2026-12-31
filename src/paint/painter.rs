//! Overlay painter: rounded panels and single-line text drawn into a
//! transparent pixmap, composited over the finished frame. Text assumes an
//! opaque panel beneath it; glyphs over transparent pixels are undefined.
//!
//! Callers draw in logical units; the painter multiplies by the display
//! scale, so chrome code never sees the monitor's density. Text is shaped
//! at the physical size, never upscaled from a smaller raster.

use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Weight};

use crate::style::fonts::{line_width, shapable};
use tiny_skia::{FillRule, Mask, Path, PathBuilder, Pixmap, Transform};

use crate::style::fonts::FontStore;
use crate::style::theme::Rgba;

pub struct Painter<'a> {
    pixmap: &'a mut Pixmap,
    fonts: &'a mut FontStore,
    /// Bounds of everything painted, in physical pixels, so composite
    /// touches only those rows.
    dirty: Option<(f32, f32, f32, f32)>,
    /// Physical pixels per logical unit.
    scale: f32,
    /// The clip in physical pixels, `(x0, y0, x1, y1)` with the far
    /// edges exclusive; nothing paints outside it while it is set.
    clip: Option<(i32, i32, i32, i32)>,
    /// The clip as a coverage mask, built by the first shape that
    /// crosses the clip's edge and kept until the clip changes.
    mask: Option<Mask>,
}

/// What a painter drew, copied so that a later frame can draw it again
/// as it was: the rows of its painted bounds.
pub struct Drawn {
    /// The size of the canvas it was copied from.
    canvas: (u32, u32),
    /// The painted bounds, as `Painter::dirty` gives them.
    dirty: (f32, f32, f32, f32),
    /// The copied rows' place and width, in physical pixels.
    left: usize,
    top: usize,
    width: usize,
    rows: Vec<u8>,
}

/// How much of a shape's bounding box the clip lets through.
enum Reach {
    /// No clip, or the shape lies inside it: painted as it is.
    Whole,
    /// The shape lies outside the clip: nothing to paint.
    None,
    /// The shape crosses the clip's edge: painted through the mask.
    Edge,
}

impl<'a> Painter<'a> {
    /// Wraps a reused canvas; `stale` is the region the previous frame
    /// painted, in physical pixels, wiped back to transparent before
    /// drawing starts.
    pub fn new(
        pixmap: &'a mut Pixmap,
        fonts: &'a mut FontStore,
        stale: Option<(f32, f32, f32, f32)>,
        scale: f32,
    ) -> Painter<'a> {
        if let Some((x0, y0, x1, y1)) = stale {
            let width = pixmap.width() as usize;
            let height = pixmap.height() as usize;
            let x0 = (x0.floor().max(0.0) as usize).min(width);
            let y0 = (y0.floor().max(0.0) as usize).min(height);
            let x1 = (x1.ceil().max(0.0) as usize).min(width);
            let y1 = (y1.ceil().max(0.0) as usize).min(height);
            let data = pixmap.data_mut();
            for y in y0..y1 {
                let row = (y * width + x0) * 4..(y * width + x1) * 4;
                data[row].fill(0);
            }
        }
        Painter {
            pixmap,
            fonts,
            dirty: None,
            scale,
            clip: None,
            mask: None,
        }
    }

    /// Wraps a canvas that still holds what the last frame painted,
    /// `painted` its bounds. Nothing is wiped, and the bounds are this
    /// frame's too: `composite` blends the same pixels again. For a
    /// canvas one panel owns, in a frame where the panel shows what it
    /// showed.
    pub fn holding(
        pixmap: &'a mut Pixmap,
        fonts: &'a mut FontStore,
        painted: Option<(f32, f32, f32, f32)>,
        scale: f32,
    ) -> Painter<'a> {
        Painter {
            pixmap,
            fonts,
            dirty: painted,
            scale,
            clip: None,
            mask: None,
        }
    }

    /// Limits every following paint to `rect`, given in logical units
    /// as origin, width and height, until the next call; `None` lifts
    /// the limit. The edges land on whole physical pixels.
    pub fn clip(&mut self, rect: Option<(f32, f32, f32, f32)>) {
        let s = self.scale;
        let (width, height) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
        self.clip = rect.map(|(x, y, w, h)| {
            (
                ((x * s).round() as i32).clamp(0, width),
                ((y * s).round() as i32).clamp(0, height),
                (((x + w) * s).round() as i32).clamp(0, width),
                (((y + h) * s).round() as i32).clamp(0, height),
            )
        });
        self.mask = None;
    }

    /// The painted area in physical pixels, `(x0, y0, x1, y1)`: the
    /// pixmap, cut down to the clip when one is set.
    fn bounds(&self) -> (i32, i32, i32, i32) {
        self.clip.unwrap_or((
            0,
            0,
            self.pixmap.width() as i32,
            self.pixmap.height() as i32,
        ))
    }

    fn reach(&self, x: f32, y: f32, w: f32, h: f32) -> Reach {
        let Some((cx0, cy0, cx1, cy1)) = self.clip else {
            return Reach::Whole;
        };
        // An empty clip has no mask to build; nothing crosses it.
        if cx0 >= cx1 || cy0 >= cy1 {
            return Reach::None;
        }
        let (cx0, cy0, cx1, cy1) = (cx0 as f32, cy0 as f32, cx1 as f32, cy1 as f32);
        if x + w <= cx0 || x >= cx1 || y + h <= cy0 || y >= cy1 {
            Reach::None
        } else if x >= cx0 && y >= cy0 && x + w <= cx1 && y + h <= cy1 {
            Reach::Whole
        } else {
            Reach::Edge
        }
    }

    /// Fills `path` with `paint`, through the clip's mask when the
    /// shape's bounding box crosses the clip's edge.
    fn fill_shape(&mut self, path: &Path, paint: &tiny_skia::Paint, reach: Reach) {
        let mask = match reach {
            Reach::Edge => clip_mask(
                &mut self.mask,
                self.clip,
                self.pixmap.width(),
                self.pixmap.height(),
            ),
            _ => None,
        };
        self.pixmap
            .fill_path(path, paint, FillRule::Winding, Transform::identity(), mask);
    }

    fn stroke_shape(
        &mut self,
        path: &Path,
        paint: &tiny_skia::Paint,
        stroke: &tiny_skia::Stroke,
        reach: Reach,
    ) {
        let mask = match reach {
            Reach::Edge => clip_mask(
                &mut self.mask,
                self.clip,
                self.pixmap.width(),
                self.pixmap.height(),
            ),
            _ => None,
        };
        self.pixmap
            .stroke_path(path, paint, stroke, Transform::identity(), mask);
    }

    /// The painted bounds of this frame, to pass back as `stale` next time.
    pub fn dirty(&self) -> Option<(f32, f32, f32, f32)> {
        self.dirty
    }

    /// The scale from logical units to the canvas's pixels.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn width(&self) -> f32 {
        self.pixmap.width() as f32 / self.scale
    }

    pub fn height(&self) -> f32 {
        self.pixmap.height() as f32 / self.scale
    }

    fn mark(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let mut region = (x, y, x + w, y + h);
        if let Some((cx0, cy0, cx1, cy1)) = self.clip {
            region = (
                region.0.max(cx0 as f32),
                region.1.max(cy0 as f32),
                region.2.min(cx1 as f32),
                region.3.min(cy1 as f32),
            );
            if region.0 >= region.2 || region.1 >= region.3 {
                return;
            }
        }
        self.dirty = Some(match self.dirty {
            None => region,
            Some((x0, y0, x1, y1)) => (
                x0.min(region.0),
                y0.min(region.1),
                x1.max(region.2),
                y1.max(region.3),
            ),
        });
    }

    pub fn fill(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Rgba) {
        let s = self.scale;
        let (x, y, w, h, radius) = (x * s, y * s, w * s, h * s, radius * s);
        let Some(path) = round_rect(x, y, w, h, radius) else {
            return;
        };
        let reach = self.reach(x, y, w, h);
        if matches!(reach, Reach::None) {
            return;
        }
        self.mark(x, y, w, h);
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
        self.fill_shape(&path, &paint, reach);
    }

    /// Fills a rectangle with `color` going to clear from one edge to
    /// the other: opaque at the top edge when `opaque_top`, else at the
    /// bottom edge.
    pub fn fade(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgba, opaque_top: bool) {
        let s = self.scale;
        let (x, y, w, h) = (x * s, y * s, w * s, h * s);
        let Some(path) = round_rect(x, y, w, h, 0.0) else {
            return;
        };
        let reach = self.reach(x, y, w, h);
        if matches!(reach, Reach::None) {
            return;
        }
        let solid = tiny_skia::Color::from_rgba8(color.r, color.g, color.b, color.a);
        let clear = tiny_skia::Color::from_rgba8(color.r, color.g, color.b, 0);
        let (top, bottom) = if opaque_top {
            (solid, clear)
        } else {
            (clear, solid)
        };
        let Some(shader) = tiny_skia::LinearGradient::new(
            tiny_skia::Point::from_xy(x, y),
            tiny_skia::Point::from_xy(x, y + h),
            vec![
                tiny_skia::GradientStop::new(0.0, top),
                tiny_skia::GradientStop::new(1.0, bottom),
            ],
            tiny_skia::SpreadMode::Pad,
            tiny_skia::Transform::identity(),
        ) else {
            return;
        };
        self.mark(x, y, w, h);
        let paint = tiny_skia::Paint {
            shader,
            ..tiny_skia::Paint::default()
        };
        self.fill_shape(&path, &paint, reach);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stroke(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, line: f32, color: Rgba) {
        let s = self.scale;
        let (x, y, w, h, radius, line) = (x * s, y * s, w * s, h * s, radius * s, line * s);
        let Some(path) = round_rect(x, y, w, h, radius) else {
            return;
        };
        let reach = self.reach(x - line, y - line, w + 2.0 * line, h + 2.0 * line);
        if matches!(reach, Reach::None) {
            return;
        }
        self.mark(x - line, y - line, w + 2.0 * line, h + 2.0 * line);
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
        let stroke = tiny_skia::Stroke {
            width: line,
            ..tiny_skia::Stroke::default()
        };
        self.stroke_shape(&path, &paint, &stroke, reach);
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Rgba) {
        let s = self.scale;
        let (x0, y0, x1, y1, width) = (x0 * s, y0 * s, x1 * s, y1 * s, width * s);
        let mut pb = PathBuilder::new();
        pb.move_to(x0, y0);
        pb.line_to(x1, y1);
        let Some(path) = pb.finish() else {
            return;
        };
        let (bx, by) = (x0.min(x1) - width, y0.min(y1) - width);
        let (bw, bh) = ((x1 - x0).abs() + 2.0 * width, (y1 - y0).abs() + 2.0 * width);
        let reach = self.reach(bx, by, bw, bh);
        if matches!(reach, Reach::None) {
            return;
        }
        self.mark(bx, by, bw, bh);
        let mut paint = tiny_skia::Paint {
            anti_alias: true,
            ..tiny_skia::Paint::default()
        };
        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
        let stroke = tiny_skia::Stroke {
            width,
            line_cap: tiny_skia::LineCap::Round,
            ..tiny_skia::Stroke::default()
        };
        self.stroke_shape(&path, &paint, &stroke, reach);
    }

    /// Fills a disc of `radius` around `cx`, `cy`. The round corners of
    /// `fill` are wider than a circle's, which shows on a small disc.
    pub fn disc(&mut self, cx: f32, cy: f32, radius: f32, color: Rgba) {
        let s = self.scale;
        let (cx, cy, radius) = (cx * s, cy * s, radius * s);
        let Some(path) = PathBuilder::from_circle(cx, cy, radius) else {
            return;
        };
        let (x, y, side) = (cx - radius, cy - radius, 2.0 * radius);
        let reach = self.reach(x, y, side, side);
        if matches!(reach, Reach::None) {
            return;
        }
        self.mark(x, y, side, side);
        let mut paint = tiny_skia::Paint {
            anti_alias: true,
            ..tiny_skia::Paint::default()
        };
        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
        self.fill_shape(&path, &paint, reach);
    }

    /// Fills the triangle through three points, anti-aliased.
    pub fn triangle(&mut self, points: [(f32, f32); 3], color: Rgba) {
        let s = self.scale;
        let p = points.map(|(x, y)| (x * s, y * s));
        let mut pb = PathBuilder::new();
        pb.move_to(p[0].0, p[0].1);
        pb.line_to(p[1].0, p[1].1);
        pb.line_to(p[2].0, p[2].1);
        pb.close();
        let Some(path) = pb.finish() else {
            return;
        };
        let x0 = p.iter().map(|q| q.0).fold(f32::MAX, f32::min);
        let y0 = p.iter().map(|q| q.1).fold(f32::MAX, f32::min);
        let x1 = p.iter().map(|q| q.0).fold(f32::MIN, f32::max);
        let y1 = p.iter().map(|q| q.1).fold(f32::MIN, f32::max);
        let reach = self.reach(x0, y0, x1 - x0, y1 - y0);
        if matches!(reach, Reach::None) {
            return;
        }
        self.mark(x0, y0, x1 - x0, y1 - y0);
        let mut paint = tiny_skia::Paint {
            anti_alias: true,
            ..tiny_skia::Paint::default()
        };
        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
        self.fill_shape(&path, &paint, reach);
    }

    /// Fills a rectangle with round corners from a per-pixel callback
    /// over coordinates normalized to [0, 1], 0 on its first pixel and
    /// 1 on its last. The colors are opaque. A pixel the shape covers
    /// in part is mixed with what the canvas holds, so its edges are
    /// where `fill` and `stroke` put theirs.
    pub fn shade(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        f: impl Fn(f32, f32) -> Rgba,
    ) {
        let s = self.scale;
        let (x, y, w, h) = (x * s, y * s, w * s, h * s);
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let radius = (radius * s).min(w / 2.0).min(h / 2.0).max(0.0);
        self.mark(x, y, w, h);
        let width = self.pixmap.width() as i32;
        let (bx0, by0, bx1, by1) = self.bounds();
        let (x0, y0) = (x.floor() as i32, y.floor() as i32);
        let (x1, y1) = ((x + w).ceil() as i32, (y + h).ceil() as i32);
        let (last_x, last_y) = ((x1 - x0 - 1).max(1) as f32, (y1 - y0 - 1).max(1) as f32);
        let data = self.pixmap.data_mut();
        for ty in y0.max(by0)..y1.min(by1) {
            for tx in x0.max(bx0)..x1.min(bx1) {
                // The pixel's center, from the rectangle's top left.
                let center = (tx as f32 + 0.5 - x, ty as f32 + 0.5 - y);
                let cover = round_cover(center, w, h, radius);
                if cover <= 0.0 {
                    continue;
                }
                let c = f((tx - x0) as f32 / last_x, (ty - y0) as f32 / last_y);
                let i = ((ty * width + tx) * 4) as usize;
                // The canvas is premultiplied, and the color is opaque.
                let mix = |src: u8, dst: u8| {
                    (f32::from(src) * cover + f32::from(dst) * (1.0 - cover)).round() as u8
                };
                data[i] = mix(c.r, data[i]);
                data[i + 1] = mix(c.g, data[i + 1]);
                data[i + 2] = mix(c.b, data[i + 2]);
                data[i + 3] = mix(255, data[i + 3]);
            }
        }
    }

    /// Fills a mask of coverage with one color, over what the canvas
    /// holds. `(x, y)` is the mask's top left in logical units, set on
    /// a whole pixel; the mask itself is in physical pixels, `width`
    /// to a row, and is not scaled.
    pub fn mask(&mut self, x: f32, y: f32, width: u32, alpha: &[u8], color: Rgba) {
        if width == 0 {
            return;
        }
        let s = self.scale;
        let (x0, y0) = ((x * s).round() as i32, (y * s).round() as i32);
        let height = (alpha.len() / width as usize) as u32;
        self.mark(x0 as f32, y0 as f32, width as f32, height as f32);
        let stride = self.pixmap.width() as i32;
        let (bx0, by0, bx1, by1) = self.bounds();
        let data = self.pixmap.data_mut();
        for (at, cover) in alpha.iter().enumerate() {
            let tx = x0 + (at as u32 % width) as i32;
            let ty = y0 + (at as u32 / width) as i32;
            if tx < bx0 || ty < by0 || tx >= bx1 || ty >= by1 {
                continue;
            }
            let a = *cover as u32 * color.a as u32 / 255;
            if a == 0 {
                continue;
            }
            // The canvas is premultiplied: source over.
            let i = ((ty * stride + tx) * 4) as usize;
            let over =
                |src: u8, dst: u8| (src as u32 * a / 255 + dst as u32 * (255 - a) / 255) as u8;
            data[i] = over(color.r, data[i]);
            data[i + 1] = over(color.g, data[i + 1]);
            data[i + 2] = over(color.b, data[i + 2]);
            data[i + 3] = (a + data[i + 3] as u32 * (255 - a) / 255) as u8;
        }
    }

    pub fn measure(&mut self, text: &str, family: &str, size: f32, weight: u16) -> f32 {
        let buffer = self.shape(text, family, size * self.scale, weight);
        first_line_width(&buffer) / self.scale
    }

    /// Where the characters of one line are, in logical units: a
    /// field's caret, selection and click stand on these. One pass over
    /// the glyphs, so a field holding a pasted text of a hundred
    /// thousand characters draws in the time of its shaping.
    ///
    /// The carets are the x of each character boundary, in the order
    /// of the text and ending past the last character. A boundary is
    /// at the leading edge of the character after it, by the rules of
    /// `boundary_x` for a line of the page: a glyph's left edge, or its
    /// right edge for a right-to-left glyph (the outermost edge of a
    /// cluster drawn as several glyphs). A boundary inside a glyph's
    /// cluster (a ligature such as fi) splits the glyph's width evenly
    /// per character, mirrored for right to left, and a character the
    /// shaper gave no glyph takes the next boundary in reading order.
    ///
    /// Where two directions meet, the caret is beside the text that
    /// reads as the line, where a letter of the line's direction would
    /// be drawn. It is at the trailing edge of the character before it
    /// when that one reads as the line, and the next one reads the
    /// other way or has a higher level, as a number in right-to-left
    /// text has. The start of a line and its end count as characters
    /// of the line's level, at its two edges. Before the 5 of `שלום 5`
    /// the caret is at the right of the 5, and after it at the left of
    /// the line. It is the strong caret of Pango
    /// (`pango_layout_get_cursor_pos`), and the rule of `caret_x` for a
    /// line of the editor, which has no levels to read.
    ///
    /// A character is between its boundary and the next boundary of
    /// its cluster. The last character of a cluster ends at the
    /// cluster's far edge, which is not the next boundary where the
    /// direction changes.
    pub fn places(&mut self, text: &str, family: &str, size: f32, weight: u16) -> LinePlaces {
        let buffer = self.shape(text, family, size * self.scale, weight);
        let run = buffer.layout_runs().next();
        let glyphs = run.as_ref().map_or(&[][..], |r| r.glyphs);
        // The line starts at its right edge and ends at its left edge
        // when it reads right to left.
        let line_rtl = run.as_ref().is_some_and(|r| r.rtl);
        let left = glyphs.iter().map(|g| g.x).fold(f32::INFINITY, f32::min);
        let left = if left.is_finite() { left } else { 0.0 };
        let right = line_width(glyphs);
        let (start, end) = if line_rtl {
            (right, left)
        } else {
            (left, right)
        };
        let base = u8::from(line_rtl);
        let char_of = char_index_by_byte(text);
        let count = text.chars().count();
        let mut at: Vec<Option<f32>> = vec![None; count + 1];
        // The far edge of the cluster that ends with each character,
        // and the level of each character's glyph.
        let mut ends: Vec<Option<f32>> = vec![None; count];
        let mut levels: Vec<Option<u8>> = vec![None; count];
        for glyph in glyphs {
            let rtl = glyph.level.is_rtl();
            let (edge, other) = if rtl {
                (glyph.x + glyph.w, glyph.x)
            } else {
                (glyph.x, glyph.x + glyph.w)
            };
            let (from, to) = (char_of[glyph.start], char_of[glyph.end]);
            at[from] = Some(match at[from] {
                Some(seen) if rtl => seen.max(edge),
                Some(seen) => seen.min(edge),
                None => edge,
            });
            let total = (to - from).max(1) as f32;
            for (within, slot) in at[from + 1..to].iter_mut().enumerate() {
                if slot.is_none() {
                    let frac = (within + 1) as f32 / total;
                    *slot = Some(if rtl {
                        glyph.x + glyph.w * (1.0 - frac)
                    } else {
                        glyph.x + glyph.w * frac
                    });
                }
            }
            ends[to - 1] = Some(match ends[to - 1] {
                Some(seen) if rtl => seen.min(other),
                Some(seen) => seen.max(other),
                None => other,
            });
            for slot in &mut levels[from..to] {
                slot.get_or_insert(glyph.level.number());
            }
        }
        // Each character that has a glyph: its level, its leading edge
        // and its trailing edge.
        let seats: Vec<Option<(u8, f32, f32)>> = (0..count)
            .map(|index| {
                let lead = at[index]?;
                let trail = ends[index].or(at[index + 1])?;
                Some((levels[index]?, lead, trail))
            })
            .collect();
        let edges = seats
            .iter()
            .map(|seat| {
                let (_, lead, trail) = (*seat)?;
                Some((lead.min(trail) / self.scale, lead.max(trail) / self.scale))
            })
            .collect();
        // After each boundary: the level and the leading edge of the
        // next character that has a glyph, or the line's end.
        let mut after = vec![(base, end); count + 1];
        for index in (0..count).rev() {
            after[index] = match seats[index] {
                Some((level, lead, _)) => (level, lead),
                None => after[index + 1],
            };
        }
        // Before each boundary: the level and the trailing edge of the
        // last character that has a glyph, or the line's start.
        let mut before = (base, start);
        let mut carets = Vec::with_capacity(count + 1);
        for (index, &(level, lead)) in after.iter().enumerate() {
            let reads_as_line = before.0 % 2 == base;
            let turns = level % 2 != before.0 % 2 || before.0 < level;
            let x = if reads_as_line && turns {
                before.1
            } else {
                lead
            };
            carets.push(x / self.scale);
            if let Some(Some((level, _, trail))) = seats.get(index) {
                before = (*level, *trail);
            }
        }
        LinePlaces { carets, edges }
    }

    /// The width of each character of one line, in logical units, in
    /// the order of the text: a glyph over several characters (a
    /// ligature, a letter and its marks) shares its width evenly among
    /// them, and a character the shaper gave no glyph is zero wide. One
    /// pass over the glyphs. A field reads these for the characters it
    /// does not draw, whose order on a line of their own means nothing.
    pub fn advances(&mut self, text: &str, family: &str, size: f32, weight: u16) -> Vec<f32> {
        let buffer = self.shape(text, family, size * self.scale, weight);
        let run = buffer.layout_runs().next();
        let glyphs = run.as_ref().map_or(&[][..], |r| r.glyphs);
        let char_of = char_index_by_byte(text);
        let mut widths = vec![0.0; text.chars().count()];
        for glyph in glyphs {
            let (from, to) = (char_of[glyph.start], char_of[glyph.end]);
            let share = glyph.w / (to - from).max(1) as f32;
            for width in widths.iter_mut().take(to).skip(from) {
                *width += share;
            }
        }
        widths.iter().map(|w| w / self.scale).collect()
    }

    /// Where a capital's ink lands below the top of a drawn line, as
    /// `(top, bottom)` in logical units, measured from the rasterized
    /// glyph: chrome that centers a short label centers its capitals
    /// with it rather than the line box.
    pub fn cap_bounds(&mut self, family: &str, size: f32, weight: u16) -> (f32, f32) {
        let buffer = self.shape("H", family, size * self.scale, weight);
        let (mut top, mut bottom) = (f32::MAX, f32::MIN);
        buffer.draw(
            &mut self.fonts.font_system,
            &mut self.fonts.swash,
            cosmic_text::Color::rgb(0, 0, 0),
            |_, gy, _, h, c| {
                if c.a() > 0 {
                    top = top.min(gy as f32);
                    bottom = bottom.max((gy + h as i32) as f32);
                }
            },
        );
        if top > bottom {
            return (0.0, size);
        }
        (top / self.scale, bottom / self.scale)
    }

    /// Draws one line with its top at `y`; returns the advance width.
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        family: &str,
        size: f32,
        weight: u16,
        color: Rgba,
    ) -> f32 {
        let s = self.scale;
        let (x, y, size) = (x * s, y * s, size * s);
        let buffer = self.shape(text, family, size, weight);
        let width = self.pixmap.width() as i32;
        let (bx0, by0, bx1, by1) = self.bounds();
        let advance = first_line_width(&buffer);
        if matches!(self.reach(x, y, advance, size * 1.4), Reach::None) {
            return advance / s;
        }
        self.mark(x, y, advance, size * 1.4);
        let data = self.pixmap.data_mut();
        buffer.draw(
            &mut self.fonts.font_system,
            &mut self.fonts.swash,
            cosmic_text::Color::rgba(color.r, color.g, color.b, color.a),
            |gx, gy, w, h, c| {
                // cosmic-text gives the coverage of a pixel and drops
                // the opacity of the color it was given.
                let alpha = c.a() as u32 * color.a as u32 / 255;
                if alpha == 0 {
                    return;
                }
                for py in 0..h as i32 {
                    for px in 0..w as i32 {
                        let tx = x as i32 + gx + px;
                        let ty = y as i32 + gy + py;
                        if tx < bx0 || ty < by0 || tx >= bx1 || ty >= by1 {
                            continue;
                        }
                        let i = ((ty * width + tx) * 4) as usize;
                        data[i] = blend(c.r(), data[i], alpha);
                        data[i + 1] = blend(c.g(), data[i + 1], alpha);
                        data[i + 2] = blend(c.b(), data[i + 2], alpha);
                        data[i + 3] = 255;
                    }
                }
            },
        );
        advance / s
    }

    /// Blends the painted region onto the frame buffer, each pixel packed
    /// by `paint::pixel`; only rows inside the dirty bounds are touched.
    pub fn composite(&self, frame: &mut [u32], frame_width: u32) {
        let Some((x0, y0, x1, y1)) = self.dirty else {
            return;
        };
        let data = self.pixmap.data();
        let width = self.pixmap.width() as usize;
        let height = self.pixmap.height() as usize;
        let x0 = (x0.floor().max(0.0)) as usize;
        let y0 = (y0.floor().max(0.0)) as usize;
        let x1 = (x1.ceil().max(0.0) as usize).min(width);
        let y1 = (y1.ceil().max(0.0) as usize).min(height);
        if x0 >= x1 {
            return;
        }
        for y in y0..y1 {
            let row = data[(y * width + x0) * 4..(y * width + x1) * 4]
                .as_chunks::<4>()
                .0;
            // A frame shorter than the canvas ends the rows it has.
            let Some(out) = frame.get_mut(y * frame_width as usize + x0..) else {
                return;
            };
            let count = row.len().min(out.len());
            // A panel is mostly opaque, and an opaque pixel replaces
            // the one under it: a group of opaque pixels is copied with
            // no test between them. The other pixels go one by one.
            let (groups, rest) = row[..count].as_chunks::<GROUP>();
            let (out_groups, out_rest) = out[..count].as_chunks_mut::<GROUP>();
            for (src, dst) in groups.iter().zip(out_groups) {
                let mut words = [0u32; GROUP];
                let mut all = u32::MAX;
                for (word, pixel) in words.iter_mut().zip(src) {
                    *word = u32::from_le_bytes(*pixel);
                    all &= *word;
                }
                // The alpha is the fourth byte, the word's top one.
                if all >> 24 == 0xFF {
                    for (word, cell) in words.iter().zip(dst) {
                        *cell = packed(*word);
                    }
                } else {
                    for (pixel, cell) in src.iter().zip(dst) {
                        over(*pixel, cell);
                    }
                }
            }
            for (pixel, cell) in rest.iter().zip(out_rest) {
                over(*pixel, cell);
            }
        }
    }

    /// A copy of what this painter drew so far, to draw again with
    /// `put`. None when it drew nothing.
    pub fn drawn(&self) -> Option<Drawn> {
        let dirty = self.dirty?;
        let width = self.pixmap.width() as usize;
        let height = self.pixmap.height() as usize;
        let x0 = (dirty.0.floor().max(0.0) as usize).min(width);
        let y0 = (dirty.1.floor().max(0.0) as usize).min(height);
        let x1 = (dirty.2.ceil().max(0.0) as usize).min(width);
        let y1 = (dirty.3.ceil().max(0.0) as usize).min(height);
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        let data = self.pixmap.data();
        let mut rows = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
        for y in y0..y1 {
            rows.extend_from_slice(&data[(y * width + x0) * 4..(y * width + x1) * 4]);
        }
        Some(Drawn {
            canvas: (self.pixmap.width(), self.pixmap.height()),
            dirty,
            left: x0,
            top: y0,
            width: x1 - x0,
            rows,
        })
    }

    /// Draws again what `drawn` copied, where it was, in place of what
    /// the canvas holds there. The clip does not apply. False, with
    /// nothing drawn, on a canvas of another size.
    pub fn put(&mut self, drawn: &Drawn) -> bool {
        if drawn.canvas != (self.pixmap.width(), self.pixmap.height()) {
            return false;
        }
        let width = self.pixmap.width() as usize;
        let data = self.pixmap.data_mut();
        for (at, row) in drawn.rows.chunks_exact(drawn.width * 4).enumerate() {
            let start = ((drawn.top + at) * width + drawn.left) * 4;
            data[start..start + row.len()].copy_from_slice(row);
        }
        let (x0, y0, x1, y1) = drawn.dirty;
        self.dirty = Some(match self.dirty {
            None => drawn.dirty,
            Some(now) => (now.0.min(x0), now.1.min(y0), now.2.max(x1), now.3.max(y1)),
        });
        true
    }

    fn shape(&mut self, text: &str, family: &str, size: f32, weight: u16) -> Buffer {
        let mut buffer = Buffer::new(&mut self.fonts.font_system, Metrics::new(size, size * 1.25));
        buffer.set_size(&mut self.fonts.font_system, None, None);
        let attrs = Attrs::new()
            .family(Family::Name(family))
            .weight(Weight(weight));
        // A control character or a paragraph separator in a file name or
        // a pasted query would walk every font or split the line.
        let text = shapable(text);
        buffer.set_text(
            &mut self.fonts.font_system,
            &text,
            &attrs,
            Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(&mut self.fonts.font_system, false);
        buffer
    }
}

/// Two characters or two runs drawn side by side touch within this
/// much, in logical units or in pixels. On a line read right to left a
/// glyph's place is the place of the one before it less its own width,
/// so its right edge is the last bits of a number off its neighbor's
/// left edge.
pub(super) const JOIN: f32 = 0.01;

/// Where the characters of one shaped line are (`Painter::places`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinePlaces {
    /// The x of each character boundary, in the order of the text and
    /// ending past the last character.
    pub carets: Vec<f32>,
    /// The left and the right edge of each character. A character the
    /// shaper gave no glyph has none.
    edges: Vec<Option<(f32, f32)>>,
}

impl LinePlaces {
    /// The boxes of a stretch of characters, each by its left and its
    /// right edge, from the left of the line: the characters that are
    /// drawn side by side share a box. A stretch of one direction is
    /// one box. A stretch across a change of direction is drawn in
    /// several pieces of the line, with text that is not of the stretch
    /// between them, and has a box per piece.
    pub fn boxes(&self, chars: std::ops::Range<usize>) -> Vec<(f32, f32)> {
        let end = chars.end.min(self.edges.len());
        let mut parts: Vec<(f32, f32)> = self
            .edges
            .get(chars.start..end)
            .unwrap_or(&[])
            .iter()
            .flatten()
            .copied()
            .collect();
        parts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut boxes: Vec<(f32, f32)> = Vec::new();
        for (left, right) in parts {
            match boxes.last_mut() {
                Some(last) if left <= last.1 + JOIN => last.1 = last.1.max(right),
                _ => boxes.push((left, right)),
            }
        }
        boxes
    }
}

/// The index of the character at each byte of `text`, the character
/// count at the byte past its end: a glyph's byte range maps to the
/// characters it covers in one lookup.
fn char_index_by_byte(text: &str) -> Vec<usize> {
    let mut map = vec![0; text.len() + 1];
    let mut index = 0;
    for (at, c) in text.char_indices() {
        for slot in &mut map[at..at + c.len_utf8()] {
            *slot = index;
        }
        index += 1;
    }
    map[text.len()] = index;
    map
}

/// The width of a buffer's first line, which is the whole text: the
/// painter shapes with no width, so nothing wraps.
fn first_line_width(buffer: &Buffer) -> f32 {
    buffer
        .layout_runs()
        .next()
        .map_or(0.0, |run| line_width(run.glyphs))
}

/// The clip as a coverage mask the size of the pixmap, built once per
/// clip: full inside the rect, empty outside, with hard edges.
fn clip_mask(
    mask: &mut Option<Mask>,
    clip: Option<(i32, i32, i32, i32)>,
    width: u32,
    height: u32,
) -> Option<&Mask> {
    if mask.is_none() {
        let (x0, y0, x1, y1) = clip?;
        let rect = tiny_skia::Rect::from_ltrb(x0 as f32, y0 as f32, x1 as f32, y1 as f32)?;
        let mut built = Mask::new(width, height)?;
        built.fill_path(
            &PathBuilder::from_rect(rect),
            FillRule::Winding,
            false,
            Transform::identity(),
        );
        *mask = Some(built);
    }
    mask.as_ref()
}

/// The share of a pixel that a rectangle of `w` by `h` with corners of
/// `radius` covers, from the pixel's center counted from the
/// rectangle's top left: 1 inside, 0 outside, the distance to the edge
/// at an edge and around a corner.
fn round_cover(center: (f32, f32), w: f32, h: f32, radius: f32) -> f32 {
    // How far inside the nearer side the center is, on each axis.
    let (ix, iy) = (center.0.min(w - center.0), center.1.min(h - center.1));
    if ix < radius && iy < radius {
        let (dx, dy) = (radius - ix, radius - iy);
        return (radius - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
    }
    (ix + 0.5).clamp(0.0, 1.0) * (iy + 0.5).clamp(0.0, 1.0)
}

pub(crate) fn round_rect(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<tiny_skia::Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.min(w / 2.0).min(h / 2.0);
    if r <= 0.0 {
        let rect = tiny_skia::Rect::from_xywh(x, y, w, h)?;
        return Some(PathBuilder::from_rect(rect));
    }
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

/// The pixels `composite` reads at a time.
const GROUP: usize = 16;

/// An opaque canvas pixel, its four bytes read as a little-endian word,
/// as the frame's pixel. It is what `pixel` gives for the three
/// channels, written on the whole word: sixteen of them compile to a
/// few operations, where the bytes taken one by one cost twice as much.
fn packed(word: u32) -> u32 {
    (word & 0xFF00_FF00) | ((word & 0xFF) << 16) | ((word >> 16) & 0xFF)
}

/// One canvas pixel over the frame's pixel under it: a clear one leaves
/// it, an opaque one replaces it, and any other is blended.
fn over(src: [u8; 4], dst: &mut u32) {
    match src[3] {
        0 => {}
        // The blend below gives the same value, at three divisions a
        // pixel.
        255 => *dst = super::pixel(src[0], src[1], src[2]),
        a => {
            let a = u32::from(a);
            let (dr, dg, db) = ((*dst >> 16) & 0xFF, (*dst >> 8) & 0xFF, *dst & 0xFF);
            // Pixmap channels are premultiplied: source-over is add.
            let r = u32::from(src[0]) + dr * (255 - a) / 255;
            let g = u32::from(src[1]) + dg * (255 - a) / 255;
            let b = u32::from(src[2]) + db * (255 - a) / 255;
            *dst = super::pixel(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8);
        }
    }
}

/// Source-over blend of one channel against an opaque destination.
fn blend(src: u8, dst: u8, alpha: u32) -> u8 {
    ((src as u32 * alpha + dst as u32 * (255 - alpha)) / 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::fonts::BODY_FAMILY;

    const RED: Rgba = Rgba {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    };

    fn painted(pixmap: &Pixmap, x: u32, y: u32) -> bool {
        pixmap
            .pixel(x, y)
            .is_some_and(|p| p.alpha() > 0 || p.red() > 0)
    }

    /// A shade with no radius fills its rectangle to the corners, the
    /// callback at 0 on the first pixel and at 1 on the last. With a
    /// radius the corners keep what the canvas held, and the middle of
    /// each side is filled.
    #[test]
    fn a_shade_fills_its_rectangle_less_its_round_corners() {
        let mut fonts = FontStore::new();
        let ramp = |u: f32, v: f32| Rgba {
            r: (u * 255.0) as u8,
            g: (v * 255.0) as u8,
            b: 7,
            a: 255,
        };
        let at = |pixmap: &Pixmap, x: u32, y: u32| {
            let p = pixmap.pixel(x, y).unwrap();
            (p.red(), p.green(), p.blue(), p.alpha())
        };
        let mut square = Pixmap::new(40, 30).unwrap();
        let mut painter = Painter::new(&mut square, &mut fonts, None, 1.0);
        painter.shade(4.0, 3.0, 30.0, 20.0, 0.0, ramp);
        drop(painter);
        assert_eq!(at(&square, 4, 3), (0, 0, 7, 255), "the first pixel");
        assert_eq!(at(&square, 33, 22), (255, 255, 7, 255), "the last pixel");
        assert_eq!(at(&square, 3, 3).3, 0, "left of it");
        assert_eq!(at(&square, 34, 22).3, 0, "right of it");
        assert_eq!(at(&square, 33, 23).3, 0, "under it");

        let mut round = Pixmap::new(40, 30).unwrap();
        let mut painter = Painter::new(&mut round, &mut fonts, None, 1.0);
        painter.shade(4.0, 3.0, 30.0, 20.0, 8.0, ramp);
        drop(painter);
        for (x, y) in [(4, 3), (33, 3), (4, 22), (33, 22)] {
            assert_eq!(at(&round, x, y).3, 0, "the corner at {x}, {y}");
        }
        for (x, y) in [(19, 3), (19, 22), (4, 12), (33, 12), (19, 12)] {
            assert_eq!(at(&round, x, y).3, 255, "the side at {x}, {y}");
        }
        // A pixel the round edge crosses is mixed with the canvas: its
        // center is 7.9 from the corner's center, for a radius of 8.
        let edge = at(&round, 9, 3).3;
        assert!(edge > 0 && edge < 255, "the edge of a corner: {edge}");
    }

    /// The frame's pixels carry 0xFF in their top byte, which KWin 6.8
    /// reads as the opacity: a blended pixel keeps it.
    #[test]
    fn composite_keeps_every_pixel_opaque() {
        let mut pixmap = Pixmap::new(8, 8).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        painter.fill(2.0, 2.0, 4.0, 4.0, 0.0, RED);
        let mut frame = vec![0u32; 64];
        painter.composite(&mut frame, 8);
        assert_eq!(frame[2 * 8 + 2] >> 24, 0xFF, "a painted pixel");
        assert_eq!(
            frame[2 * 8 + 2] & 0x00FF_FFFF,
            0x00FF_0000,
            "red over black"
        );
    }

    /// The blend of each pixel of the painted bounds, as `composite`
    /// did it before an opaque pixel was a copy: the model of the test
    /// below.
    fn blend_each_pixel(
        data: &[u8],
        (width, height): (usize, usize),
        dirty: (f32, f32, f32, f32),
        frame: &mut [u32],
        frame_width: u32,
    ) {
        let (x0, y0, x1, y1) = dirty;
        let x0 = (x0.floor().max(0.0)) as usize;
        let y0 = (y0.floor().max(0.0)) as usize;
        let x1 = (x1.ceil().max(0.0) as usize).min(width);
        let y1 = (y1.ceil().max(0.0) as usize).min(height);
        for y in y0..y1 {
            for x in x0..x1 {
                let i = (y * width + x) * 4;
                let a = data[i + 3] as u32;
                if a == 0 {
                    continue;
                }
                let di = y * frame_width as usize + x;
                let Some(dst) = frame.get_mut(di) else {
                    continue;
                };
                let (dr, dg, db) = ((*dst >> 16) & 0xFF, (*dst >> 8) & 0xFF, *dst & 0xFF);
                let r = data[i] as u32 + dr * (255 - a) / 255;
                let g = data[i + 1] as u32 + dg * (255 - a) / 255;
                let b = data[i + 2] as u32 + db * (255 - a) / 255;
                *dst = crate::paint::pixel(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8);
            }
        }
    }

    /// An opaque pixel packed as a word is the pixel packed from its
    /// channels, at each value of each channel.
    #[test]
    fn packed_is_the_pixel_of_an_opaque_word() {
        for value in 0..=255u8 {
            for other in [0u8, 1, 127, 128, 254, 255] {
                for (r, g, b) in [
                    (value, other, other),
                    (other, value, other),
                    (other, other, value),
                ] {
                    assert_eq!(
                        packed(u32::from_le_bytes([r, g, b, 255])),
                        crate::paint::pixel(r, g, b),
                        "{r} {g} {b}"
                    );
                }
            }
        }
    }

    /// `composite` gives the frame the blend of each pixel gives, bit
    /// for bit: over clear, opaque and half-clear pixels, bounds that
    /// pass the canvas, and a frame shorter or narrower than it. One
    /// round in two has its pixels in runs of one kind, as a panel has,
    /// so that whole groups are opaque, and groups begin or end inside
    /// a run.
    #[test]
    fn composite_equals_the_blend_of_each_pixel() {
        let (width, height) = (83usize, 23usize);
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut fonts = FontStore::new();
        let mut opaque_groups = 0;
        for round in 0..200 {
            let mut pixmap = Pixmap::new(width as u32, height as u32).unwrap();
            let (mut kind, mut run) = (0, 0);
            for pixel in pixmap.data_mut().as_chunks_mut::<4>().0 {
                if run == 0 {
                    kind = next() % 4;
                    run = if round % 2 == 1 { 1 + next() % 90 } else { 1 };
                }
                run -= 1;
                let alpha = match kind {
                    0 => 0,
                    1 | 2 => 255,
                    _ => (next() % 256) as u8,
                };
                // Premultiplied: a channel is at most its alpha.
                for channel in &mut pixel[..3] {
                    *channel = (next() % (u64::from(alpha) + 1)) as u8;
                }
                pixel[3] = alpha;
            }
            let mut edge = |span: usize| (next() % (span as u64 + 8)) as f32 - 4.0 + 0.37;
            let (xa, xb, ya, yb) = (edge(width), edge(width), edge(height), edge(height));
            let dirty = (xa.min(xb), ya.min(yb), xa.max(xb), ya.max(yb));
            // The groups of the bounds' rows that are opaque, counted so
            // that the test is known to reach their copy.
            let reach = |edge: f32, span: usize| (edge.max(0.0) as usize).min(span);
            let (x0, x1) = (reach(dirty.0.floor(), width), reach(dirty.2.ceil(), width));
            let (y0, y1) = (
                reach(dirty.1.floor(), height),
                reach(dirty.3.ceil(), height),
            );
            for y in y0..y1 {
                for x in (x0..x1.saturating_sub(GROUP - 1)).step_by(GROUP) {
                    let alpha = |x: usize| pixmap.data()[(y * width + x) * 4 + 3];
                    opaque_groups += usize::from((x..x + GROUP).all(|x| alpha(x) == 255));
                }
            }
            let frame_width = [width, width, width + 3, width - 5][round % 4] as u32;
            let rows = [height, height - 4, height + 2][round % 3];
            let under: Vec<u32> = (0..frame_width as usize * rows)
                .map(|_| {
                    crate::paint::pixel(next() as u8, (next() >> 8) as u8, (next() >> 16) as u8)
                })
                .collect();
            let mut expected = under.clone();
            blend_each_pixel(
                pixmap.data(),
                (width, height),
                dirty,
                &mut expected,
                frame_width,
            );
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            painter.dirty = Some(dirty);
            let mut frame = under.clone();
            painter.composite(&mut frame, frame_width);
            assert_eq!(frame, expected, "round {round}, bounds {dirty:?}");
        }
        assert!(
            opaque_groups > 500,
            "{opaque_groups} opaque groups: too few to judge their copy"
        );
    }

    /// What a painter drew comes back as it was with `put`, on a
    /// canvas wiped since, with the same painted bounds. A canvas of
    /// another size takes nothing.
    #[test]
    fn put_draws_again_what_was_drawn() {
        let mut fonts = FontStore::new();
        let mut pixmap = Pixmap::new(120, 40).unwrap();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.25);
        painter.fill(4.0, 6.0, 60.0, 14.0, 3.0, RED);
        painter.text(8.0, 7.0, "Ln 12, Col 40", BODY_FAMILY, 12.0, 400, RED);
        let dirty = painter.dirty();
        let drawn = painter.drawn().expect("something was drawn");
        drop(painter);
        let first = pixmap.data().to_vec();

        let mut painter = Painter::new(&mut pixmap, &mut fonts, dirty, 1.25);
        assert!(painter.drawn().is_none(), "nothing drawn yet");
        assert!(painter.put(&drawn));
        assert_eq!(painter.dirty(), dirty);
        drop(painter);
        assert_eq!(pixmap.data(), &first[..], "the canvas as it was");

        let mut other = Pixmap::new(121, 40).unwrap();
        let mut painter = Painter::new(&mut other, &mut fonts, None, 1.25);
        assert!(!painter.put(&drawn), "another size");
        assert!(painter.dirty().is_none());
        drop(painter);
        assert!(other.data().iter().all(|byte| *byte == 0));
    }

    /// A clip with nothing inside it, a list viewport squeezed to no
    /// height, lets nothing through: a shape crossing its edges would
    /// otherwise paint whole, the mask having no rectangle to build.
    #[test]
    fn an_empty_clip_paints_nothing() {
        let mut pixmap = Pixmap::new(100, 100).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        painter.clip(Some((0.0, 40.0, 100.0, 0.0)));
        painter.fill(10.0, 10.0, 80.0, 80.0, 0.0, RED);
        painter.line(0.0, 40.0, 100.0, 40.0, 2.0, RED);
        painter.text(10.0, 30.0, "hidden", BODY_FAMILY, 14.0, 400, RED);
        painter.clip(Some((0.0, 50.0, 100.0, -20.0)));
        painter.fill(10.0, 10.0, 80.0, 80.0, 0.0, RED);
        drop(painter);
        for y in 0..100 {
            for x in 0..100 {
                assert!(
                    !painted(&pixmap, x, y),
                    "pixel ({x}, {y}) painted under an empty clip"
                );
            }
        }
    }

    /// The glyphs of a right-to-left line come in reading order, placed
    /// from the right: the last one is the leftmost. The measure is the
    /// width of the whole line, not of that letter.
    #[test]
    fn a_right_to_left_line_measures_its_whole_width() {
        let mut pixmap = Pixmap::new(400, 50).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let word = painter.measure("مقدمة", BODY_FAMILY, 15.0, 400);
        let line = painter.measure("مقدمة ابن خلدون", BODY_FAMILY, 15.0, 400);
        assert!(
            line > 2.0 * word,
            "three words measure more than twice the first: {line} against {word}"
        );
        let drawn = painter.text(0.0, 0.0, "مقدمة ابن خلدون", BODY_FAMILY, 15.0, 400, RED);
        assert_eq!(drawn, line, "the advance of the drawn line is its measure");
    }

    /// On a right-to-left line the first character stands at the right
    /// end, so its boundaries run from the line's width down to zero; a
    /// left-to-right line runs from zero up to its width.
    #[test]
    fn the_boundaries_of_a_right_to_left_line_run_from_the_right() {
        let mut pixmap = Pixmap::new(400, 50).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let text = "مقدمة";
        let width = painter.measure(text, BODY_FAMILY, 15.0, 400);
        let at = painter.places(text, BODY_FAMILY, 15.0, 400).carets;
        assert_eq!(at.len(), 6, "five letters, six boundaries");
        assert!(
            (at[0] - width).abs() < 1.0,
            "the start at the right end: {} against {width}",
            at[0]
        );
        assert!(at[5].abs() < 1.0, "the end at the left end: {}", at[5]);
        assert!(
            at.windows(2).all(|w| w[0] > w[1]),
            "falling from right to left: {at:?}"
        );
        let latin = painter.places("hello", BODY_FAMILY, 15.0, 400).carets;
        assert_eq!(latin[0], 0.0);
        assert!(
            latin.windows(2).all(|w| w[0] < w[1]),
            "rising from left to right: {latin:?}"
        );
        assert_eq!(latin[5], painter.measure("hello", BODY_FAMILY, 15.0, 400));
    }

    /// A right-to-left word inside a left-to-right line: the text
    /// library keeps the glyphs of such a line in visual order, and each
    /// boundary must still find its own glyph. The letters of the word
    /// fall from right to left between the rising Latin parts. The
    /// boundary before the word is after the space, at the word's left.
    #[test]
    fn the_boundaries_of_a_mixed_line_are_distinct() {
        let mut pixmap = Pixmap::new(400, 50).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let text = "abc مقدمة def";
        let at = painter.places(text, BODY_FAMILY, 15.0, 400).carets;
        assert_eq!(at.len(), 14, "thirteen characters, fourteen boundaries");
        assert!(
            at[0..=4].windows(2).all(|w| w[0] < w[1]),
            "abc and the space rise: {at:?}"
        );
        assert!(
            at[5..=8].windows(2).all(|w| w[0] > w[1]),
            "the boundaries inside the Arabic word fall from the right: {at:?}"
        );
        assert!(
            at[4] < at[8],
            "the boundary before the word is at its left: {at:?}"
        );
        assert!(
            at[8] < at[9],
            "the space after the word stands right of it: {at:?}"
        );
        assert!(
            at[9..=13].windows(2).all(|w| w[0] < w[1]),
            "def rises: {at:?}"
        );
    }

    /// A pasted paragraph separator splits the line into two bidi
    /// paragraphs, whose directions the text library asserts equal.
    #[test]
    fn a_paragraph_separator_does_not_break_the_shaping() {
        let mut pixmap = Pixmap::new(400, 50).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let width = painter.measure("abc\u{2029}مق", BODY_FAMILY, 15.0, 400);
        assert!(width > 0.0);
        let at = painter
            .places("abc\u{2028}مق", BODY_FAMILY, 15.0, 400)
            .carets;
        assert_eq!(at.len(), 7, "the separator keeps its boundary");
    }

    /// The next line character (U+0085) is a paragraph separator too,
    /// one the shaper drops between two of its lines.
    #[test]
    fn a_next_line_character_does_not_break_the_shaping() {
        let mut pixmap = Pixmap::new(400, 50).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let width = painter.measure("abc\u{85}مق", BODY_FAMILY, 15.0, 400);
        assert!(width > 0.0);
        let at = painter.places("abc\u{85}مق", BODY_FAMILY, 15.0, 400).carets;
        assert_eq!(at.len(), 7, "the character keeps its boundary");
    }

    /// Lines of two directions: a right-to-left word in a left-to-right
    /// line and the reverse, a number at each side, a blank at the end,
    /// a letter of two glyphs, the ellipsis of a field's window, a mark
    /// with no width, letters that a face can draw as one glyph.
    const MIXED: [&str; 13] = [
        "abc אבג def",
        "hello שלום 55",
        "שלום 55 עולם",
        "55 שלום",
        "שלום 5",
        "hello ١٢٣ שלום",
        "abc שלום ",
        "a - نص",
        "abc (אבג) def",
        "אבג abc",
        "\u{2026}אבג abc def",
        "abc א\u{200f} def",
        "office אבג",
    ];

    /// A stretch across a change of direction is drawn in two pieces
    /// of the line, and has a box for each. In `abc אבג def`, `c א` is
    /// the c and the space, then א at the right end of its word: ב and
    /// ג are between the two and are in no box.
    #[test]
    fn a_stretch_across_two_directions_has_a_box_per_piece() {
        let mut pixmap = Pixmap::new(400, 50).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let near = |a: f32, b: f32| (a - b).abs() < JOIN;
        let places = painter.places("abc אבג def", BODY_FAMILY, 15.0, 400);
        let at = &places.carets;
        let boxes = places.boxes(2..5);
        assert_eq!(boxes.len(), 2, "{boxes:?}");
        // The boundaries inside the word fall from its right: the one
        // before ב is the left edge of א, and the one before the space
        // after the word is the word's right edge.
        let gimel = places.boxes(6..7)[0];
        assert!(near(boxes[0].0, at[2]), "from the c: {boxes:?}");
        assert!(near(boxes[0].1, gimel.0), "to the word's left: {boxes:?}");
        assert!(
            near(boxes[1].0, at[5]) && near(boxes[1].1, at[7]),
            "א alone: {boxes:?} against {at:?}"
        );
        let whole = places.boxes(0..11);
        let width = painter.measure("abc אבג def", BODY_FAMILY, 15.0, 400);
        assert_eq!(whole.len(), 1, "the whole line is one box: {whole:?}");
        assert!(
            near(whole[0].0, 0.0) && near(whole[0].1, width),
            "{whole:?}"
        );

        // The ن has two glyphs.
        let places = painter.places("a - نص", BODY_FAMILY, 15.0, 400);
        let width = painter.measure("a - نص", BODY_FAMILY, 15.0, 400);
        let boxes = places.boxes(2..5);
        let sad = places.boxes(5..6)[0];
        assert_eq!(boxes.len(), 2, "{boxes:?}");
        assert!(near(boxes[0].1, sad.0), "to the word's left: {boxes:?}");
        assert!(
            near(boxes[1].0, sad.1) && near(boxes[1].1, width),
            "ن alone, at the line's end: {boxes:?}"
        );
    }

    /// The boxes of a stretch are apart, from the left of the line, and
    /// as wide together as the characters of the stretch: they cover
    /// its characters and nothing else.
    #[test]
    fn the_boxes_of_a_stretch_are_as_wide_as_its_characters() {
        let mut pixmap = Pixmap::new(400, 50).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        for text in MIXED {
            let places = painter.places(text, BODY_FAMILY, 15.0, 400);
            let widths = painter.advances(text, BODY_FAMILY, 15.0, 400);
            let count = widths.len();
            for from in 0..count {
                for to in from + 1..=count {
                    let boxes = places.boxes(from..to);
                    let state = format!("{text:?}, {from} to {to}: {boxes:?}");
                    assert!(boxes.iter().all(|b| b.0 <= b.1), "{state}");
                    assert!(
                        boxes.windows(2).all(|w| w[0].1 + JOIN < w[1].0),
                        "apart: {state}"
                    );
                    let covered: f32 = boxes.iter().map(|b| b.1 - b.0).sum();
                    let selected: f32 = widths[from..to].iter().sum();
                    assert!(
                        (covered - selected).abs() < 0.05,
                        "{selected} px of characters: {state}"
                    );
                }
            }
        }
    }

    /// Where two directions meet, the caret is beside the text that
    /// reads as the line, where a letter of the line's direction would
    /// be drawn: after the character before it when that one reads as
    /// the line, before the next one otherwise. The start of a line
    /// and its end are the line's two edges. Each place is named here
    /// by an edge of the piece of text beside it.
    #[test]
    fn the_caret_where_two_directions_meet_is_beside_the_text_that_reads_as_the_line() {
        let mut pixmap = Pixmap::new(400, 50).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let mut check =
            |text: &str, boundary: usize, piece: std::ops::Range<usize>, right: bool| {
                let places = painter.places(text, BODY_FAMILY, 15.0, 400);
                let (from, to) = places.boxes(piece.clone())[0];
                let edge = if right { to } else { from };
                let caret = places.carets[boundary];
                assert!(
                    (caret - edge).abs() < JOIN,
                    "{text:?}, boundary {boundary}: {caret}, not {edge}, an edge of {piece:?}"
                );
            };
        // A right-to-left word in a left-to-right line: before it, the
        // caret is after the space, at the word's left. After it, the
        // caret is before the next space, at the word's right.
        check("abc אבג def", 4, 3..4, true);
        check("abc אבג def", 7, 7..8, false);
        check("abc שלום ", 4, 3..4, true);
        check("abc שלום ", 8, 8..9, false);
        // The number is drawn between `hello` and the word. The caret
        // before the word and the caret before the number are both at
        // the number's left, and the line ends at the word's right.
        check("hello שלום 55", 6, 5..6, true);
        check("hello שלום 55", 11, 11..13, false);
        check("hello שלום 55", 13, 6..7, true);
        // A number in a right-to-left line: its two sides.
        check("שלום 55 עולם", 5, 5..7, true);
        check("שלום 55 עולם", 7, 5..7, false);
        // A right-to-left line that starts or ends with a number: the
        // start is the line's right edge, and the end its left edge.
        check("55 שלום", 0, 0..2, true);
        check("55 שלום", 2, 0..2, false);
        check("שלום 5", 5, 5..6, true);
        check("שלום 5", 6, 5..6, false);
        check("אבג abc", 4, 4..7, true);
        check("אבג abc", 7, 4..7, false);
        // Arabic-Indic digits read left to right at a higher level, and
        // are drawn at the right of the word that follows them: before
        // them the caret stays after the space.
        check("hello ١٢٣ שלום", 6, 5..6, true);
        check("hello ١٢٣ שלום", 9, 6..9, true);
    }

    /// The carets as they were before the rule of two directions: the
    /// leading edge of the character after each boundary.
    fn leading_edges(painter: &mut Painter, text: &str, family: &str, size: f32) -> Vec<f32> {
        let buffer = painter.shape(text, family, size * painter.scale, 400);
        let run = buffer.layout_runs().next();
        let glyphs = run.as_ref().map_or(&[][..], |r| r.glyphs);
        let end = if run.as_ref().is_some_and(|r| r.rtl) {
            glyphs.iter().map(|g| g.x).fold(f32::INFINITY, f32::min)
        } else {
            line_width(glyphs)
        };
        let end = if end.is_finite() { end } else { 0.0 };
        let char_of = char_index_by_byte(text);
        let count = text.chars().count();
        let mut at: Vec<Option<f32>> = vec![None; count + 1];
        for glyph in glyphs {
            let rtl = glyph.level.is_rtl();
            let edge = if rtl { glyph.x + glyph.w } else { glyph.x };
            let (from, to) = (char_of[glyph.start], char_of[glyph.end]);
            at[from] = Some(match at[from] {
                Some(seen) if rtl => seen.max(edge),
                Some(seen) => seen.min(edge),
                None => edge,
            });
            let total = (to - from).max(1) as f32;
            for (within, slot) in at[from + 1..to].iter_mut().enumerate() {
                if slot.is_none() {
                    let frac = (within + 1) as f32 / total;
                    *slot = Some(if rtl {
                        glyph.x + glyph.w * (1.0 - frac)
                    } else {
                        glyph.x + glyph.w * frac
                    });
                }
            }
        }
        let mut next = end;
        let mut out = vec![0.0; count + 1];
        for index in (0..=count).rev() {
            if let Some(x) = at[index] {
                next = x;
            }
            out[index] = next / painter.scale;
        }
        out
    }

    /// On a line of one direction the rule of two directions moves no
    /// caret: each is the leading edge of the next character, to the
    /// last bit. A line of digits alone is such a line.
    #[test]
    fn the_carets_of_a_line_of_one_direction_are_the_leading_edges() {
        let lines = [
            "",
            "hello world",
            "office affine",
            "e\u{301}cole",
            "12345",
            "مقدمة ابن خلدون",
            "שלום עולם",
            "٠١٢٣٤",
            "日本語のテキスト",
            "👨\u{200d}👩\u{200d}👧 family",
            "abc\u{2028}def",
        ];
        for scale in [1.0, 1.25] {
            let mut pixmap = Pixmap::new(400, 50).unwrap();
            let mut fonts = FontStore::new();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, scale);
            for text in lines {
                let carets = painter.places(text, BODY_FAMILY, 15.0, 400).carets;
                let before = leading_edges(&mut painter, text, BODY_FAMILY, 15.0);
                assert_eq!(carets, before, "{text:?} at a scale of {scale}");
            }
        }
    }

    /// A stretch of a line of one direction is one box, between the
    /// carets of its two ends.
    #[test]
    fn a_stretch_of_a_line_of_one_direction_is_one_box_between_its_carets() {
        let mut pixmap = Pixmap::new(400, 50).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        for text in ["hello world", "office", "مقدمة ابن", "שלום עולם", "٠١٢٣٤"]
        {
            let places = painter.places(text, BODY_FAMILY, 15.0, 400);
            let at = &places.carets;
            let count = at.len() - 1;
            for from in 0..count {
                for to in from + 1..=count {
                    let boxes = places.boxes(from..to);
                    let (left, right) = (at[from].min(at[to]), at[from].max(at[to]));
                    assert!(
                        boxes.len() == 1
                            && (boxes[0].0 - left).abs() < JOIN
                            && (boxes[0].1 - right).abs() < JOIN,
                        "{text:?}, {from} to {to}: {boxes:?} against {left} to {right}"
                    );
                }
            }
        }
        assert_eq!(painter.places("", BODY_FAMILY, 15.0, 400).boxes(0..0), []);
        assert_eq!(
            painter
                .places("abc", BODY_FAMILY, 15.0, 400)
                .boxes(2..9)
                .len(),
            1,
            "a stretch past the text ends with the text"
        );
    }

    /// The boundaries of a line are read in one pass over its glyphs:
    /// a field holding a pasted text of a hundred thousand characters
    /// draws in the time of its shaping, where a scan of every glyph
    /// per character cost the square of the length. The bound is wide
    /// for a debug build; the old way took about fifty seconds here.
    #[test]
    fn the_boundaries_of_a_long_line_cost_one_pass() {
        let mut pixmap = Pixmap::new(400, 50).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let text: String = "lorem ipsum dolor sit amet "
            .chars()
            .cycle()
            .take(100_000)
            .collect();
        painter.measure("warm", BODY_FAMILY, 15.0, 400);
        let started = std::time::Instant::now();
        let at = painter.places(&text, BODY_FAMILY, 15.0, 400).carets;
        let took = started.elapsed();
        assert_eq!(at.len(), 100_001);
        assert!(
            at.windows(2).all(|w| w[0] <= w[1]),
            "rising from left to right"
        );
        assert!(
            took.as_secs_f32() < 5.0,
            "the boundaries of 100,000 characters took {took:?}"
        );
    }

    #[test]
    fn scale_reports_the_canvas_in_logical_units() {
        let mut pixmap = Pixmap::new(200, 100).unwrap();
        let mut fonts = FontStore::new();
        let painter = Painter::new(&mut pixmap, &mut fonts, None, 2.0);
        assert_eq!(painter.width(), 100.0);
        assert_eq!(painter.height(), 50.0);
    }

    #[test]
    fn scale_paints_fills_at_physical_pixels() {
        let mut pixmap = Pixmap::new(200, 100).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 2.0);
        painter.fill(10.0, 10.0, 30.0, 20.0, 0.0, RED);
        assert!(painted(&pixmap, 25, 25), "inside the scaled rect");
        assert!(painted(&pixmap, 75, 55), "still inside near the far corner");
        assert!(!painted(&pixmap, 15, 25), "left of the scaled rect");
        assert!(!painted(&pixmap, 85, 25), "right of the scaled rect");
    }

    #[test]
    fn scale_keeps_dirty_bounds_physical() {
        let mut pixmap = Pixmap::new(200, 100).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 2.0);
        painter.fill(10.0, 10.0, 30.0, 20.0, 0.0, RED);
        let (x0, y0, x1, y1) = painter.dirty().unwrap();
        assert_eq!((x0, y0, x1, y1), (20.0, 20.0, 80.0, 60.0));
    }

    #[test]
    fn scale_leaves_measured_widths_logical() {
        let mut pixmap = Pixmap::new(400, 100).unwrap();
        let mut fonts = FontStore::new();
        let plain = Painter::new(&mut pixmap, &mut fonts, None, 1.0).measure(
            "Shortcuts",
            BODY_FAMILY,
            15.0,
            400,
        );
        let scaled = Painter::new(&mut pixmap, &mut fonts, None, 2.0).measure(
            "Shortcuts",
            BODY_FAMILY,
            15.0,
            400,
        );
        assert!(plain > 10.0, "the sample text has width");
        assert!(
            (plain - scaled).abs() < 0.5,
            "logical width holds under scale: {plain} vs {scaled}"
        );
    }

    fn any_painted(pixmap: &Pixmap, x0: u32, y0: u32, x1: u32, y1: u32) -> bool {
        (y0..y1).any(|y| (x0..x1).any(|x| painted(pixmap, x, y)))
    }

    #[test]
    fn a_clip_holds_a_fill_inside_its_rect() {
        let mut pixmap = Pixmap::new(100, 100).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        painter.clip(Some((20.0, 20.0, 40.0, 40.0)));
        painter.fill(10.0, 10.0, 60.0, 60.0, 8.0, RED);
        assert_eq!(
            painter.dirty().unwrap(),
            (20.0, 20.0, 60.0, 60.0),
            "the dirty bounds stay inside the clip"
        );
        assert!(painted(&pixmap, 30, 30), "inside the clip");
        assert!(painted(&pixmap, 59, 59), "the clip's far corner is inside");
        assert!(
            !any_painted(&pixmap, 0, 0, 100, 20),
            "nothing above the clip"
        );
        assert!(
            !any_painted(&pixmap, 0, 60, 100, 100),
            "nothing below the clip"
        );
        assert!(
            !any_painted(&pixmap, 0, 0, 20, 100),
            "nothing left of the clip"
        );
        assert!(
            !any_painted(&pixmap, 60, 0, 100, 100),
            "nothing right of the clip"
        );
    }

    #[test]
    fn a_clip_skips_a_shape_outside_it_and_passes_one_inside() {
        let mut pixmap = Pixmap::new(100, 100).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        painter.clip(Some((20.0, 20.0, 40.0, 40.0)));
        painter.fill(70.0, 70.0, 20.0, 20.0, 4.0, RED);
        painter.stroke(0.0, 0.0, 100.0, 100.0, 0.0, 4.0, RED);
        painter.fill(25.0, 25.0, 10.0, 10.0, 2.0, RED);
        assert!(painted(&pixmap, 30, 30), "a shape inside the clip paints");
        assert!(
            !any_painted(&pixmap, 0, 0, 100, 20),
            "nothing above the clip"
        );
        assert!(
            !any_painted(&pixmap, 0, 60, 100, 100),
            "nothing below the clip"
        );
        assert!(
            !any_painted(&pixmap, 0, 0, 20, 100),
            "nothing left of the clip"
        );
        assert!(
            !any_painted(&pixmap, 60, 0, 100, 100),
            "nothing right of the clip"
        );
    }

    #[test]
    fn a_clip_cuts_a_line_and_a_stroke_at_its_edges() {
        let mut pixmap = Pixmap::new(100, 100).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        painter.clip(Some((20.0, 20.0, 40.0, 40.0)));
        painter.line(0.0, 50.0, 100.0, 50.0, 4.0, RED);
        painter.stroke(25.0, 25.0, 50.0, 50.0, 4.0, 2.0, RED);
        assert!(painted(&pixmap, 30, 50), "the line inside the clip");
        assert!(
            painted(&pixmap, 25, 40),
            "the stroke's left edge inside the clip"
        );
        assert!(
            !any_painted(&pixmap, 0, 0, 20, 100),
            "the line stops at the left edge"
        );
        assert!(
            !any_painted(&pixmap, 60, 0, 100, 100),
            "the line and the stroke stop at the right edge"
        );
    }

    #[test]
    fn a_clip_holds_text_inside_its_rect() {
        let mut pixmap = Pixmap::new(200, 60).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        painter.clip(Some((0.0, 0.0, 40.0, 60.0)));
        painter.text(0.0, 10.0, "MMMMMMMMMMMMMMMM", BODY_FAMILY, 20.0, 400, RED);
        assert!(any_painted(&pixmap, 0, 0, 40, 60), "glyphs inside the clip");
        assert!(
            !any_painted(&pixmap, 40, 0, 200, 60),
            "no glyph past the clip"
        );
    }

    #[test]
    fn clearing_the_clip_paints_everywhere_again() {
        let mut pixmap = Pixmap::new(100, 100).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        painter.clip(Some((20.0, 20.0, 40.0, 40.0)));
        painter.fill(70.0, 70.0, 20.0, 20.0, 4.0, RED);
        painter.clip(None);
        painter.fill(70.0, 70.0, 20.0, 20.0, 4.0, RED);
        assert!(painted(&pixmap, 75, 75), "the second fill lands");
    }

    #[test]
    fn a_capitals_ink_is_measured_where_it_lands() {
        let mut pixmap = Pixmap::new(100, 100).unwrap();
        let mut fonts = FontStore::new();
        let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
        let (top, bottom) = painter.cap_bounds(BODY_FAMILY, 20.0, 400);
        assert!(
            top > 0.0 && bottom > top,
            "ink inside the line: {top}..{bottom}"
        );
        let cap = bottom - top;
        assert!(
            (12.0..=16.0).contains(&cap),
            "a capital is 60 to 80 percent of the size: {cap}"
        );
        // The measure matches the paint: a drawn H has no ink outside it.
        painter.text(10.0, 10.0, "H", BODY_FAMILY, 20.0, 400, RED);
        assert!(
            !any_painted(&pixmap, 0, 0, 100, (10.0 + top) as u32),
            "nothing above"
        );
        assert!(
            !any_painted(&pixmap, 0, (10.0 + bottom) as u32 + 1, 100, 100),
            "nothing below"
        );
        assert!(
            any_painted(&pixmap, 0, (10.0 + top) as u32, 100, (10.0 + bottom) as u32),
            "ink between"
        );
    }

    #[test]
    fn a_triangle_fills_its_shape_and_respects_the_clip() {
        let mut fonts = FontStore::new();
        let mut plain = Pixmap::new(100, 100).unwrap();
        let mut painter = Painter::new(&mut plain, &mut fonts, None, 1.0);
        painter.triangle([(10.0, 10.0), (90.0, 50.0), (10.0, 90.0)], RED);
        assert!(painted(&plain, 30, 50), "inside the triangle");
        assert!(painted(&plain, 12, 12), "the first corner");
        assert!(!painted(&plain, 80, 15), "outside, past the slanted edge");
        assert!(!painted(&plain, 80, 85), "outside, past the other edge");
        let mut clipped = Pixmap::new(100, 100).unwrap();
        let mut painter = Painter::new(&mut clipped, &mut fonts, None, 1.0);
        painter.clip(Some((0.0, 0.0, 50.0, 100.0)));
        painter.triangle([(10.0, 10.0), (90.0, 50.0), (10.0, 90.0)], RED);
        assert!(painted(&clipped, 30, 50), "inside the clip");
        assert!(
            !any_painted(&clipped, 50, 0, 100, 100),
            "cut at the clip's edge"
        );
    }

    /// A text has the opacity of its color: cosmic-text drops it, and
    /// each text the interface meant to dim was drawn in full color.
    #[test]
    fn a_text_has_the_opacity_of_its_color() {
        let mut fonts = FontStore::new();
        let mut brightest = |a: u8| {
            let mut pixmap = Pixmap::new(60, 30).unwrap();
            let mut painter = Painter::new(&mut pixmap, &mut fonts, None, 1.0);
            let black = Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            };
            painter.fill(0.0, 0.0, 60.0, 30.0, 0.0, black);
            let ink = Rgba {
                r: 255,
                g: 255,
                b: 255,
                a,
            };
            painter.text(5.0, 5.0, "HHH", BODY_FAMILY, 16.0, 700, ink);
            drop(painter);
            pixmap.pixels().iter().map(|p| p.red()).max().unwrap()
        };
        assert_eq!(brightest(255), 255);
        assert_eq!(brightest(0), 0);
        let dimmed = brightest(153);
        assert!((152..=154).contains(&dimmed), "at 60%: {dimmed}");
    }
}
