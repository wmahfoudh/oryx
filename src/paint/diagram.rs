//! The painter of a diagram, and the picture of one diagram alone.
//!
//! A figure has a geometry in the units of its drawing and names a part
//! of the diagram. The painter scales it to the page and takes its
//! color from the palette of the open theme. A label is text, painted
//! as the page paints a run. The figures and the labels are painted in
//! the order of the drawing: a figure can cover a label before it.

use cosmic_text::Color;
use tiny_skia::{
    FillRule, FilterQuality, LineCap, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke,
    StrokeDash, Transform,
};

use oryx_mermaid::{Figure, Outline, Seg};

use crate::doc::model::Document;
use crate::layout::diagram::{paintable, Diagram, Shown, Stroke as LineStroke, Text, KAPPA, MITER};
use crate::layout::metrics::Measures;
use crate::layout::{DecoRect, DocY, LayoutDoc, TextRun, ViewConfig};
use crate::style::diagram::Palette;
use crate::style::fonts::{shape, FontStore, Reading};
use crate::style::theme::Theme;

/// The room around a diagram in its picture, in pixels.
const MARGIN: f32 = 16.0;

/// The most pixels of the picture a turned label is drawn on.
const TURNED_MOST: f32 = 16_000_000.0;

/// Paints a diagram, its top left corner at the pixel nearest to
/// (`x`, `y`) of the pixmap: the figures and the labels, in the order of
/// the drawing. From a whole pixel, a diagram is the same picture
/// wherever it is on the page.
pub fn paint(
    pixmap: &mut Pixmap,
    fonts: &mut FontStore,
    measures: &Measures,
    diagram: &Diagram,
    palette: &Palette,
    x: f32,
    y: f32,
) {
    let (x, y) = (nearest(x), nearest(y));
    let mut out = LayoutDoc::default();
    let shown = diagram.shown(palette, measures, (x, f64::from(y)), 0, &mut out);
    let doc = Document::default();
    for shape in shown {
        match shape {
            Shown::Figure(shape) => figure(pixmap, diagram, palette, shape, (x, y)),
            Shown::Label(label, run) => {
                let run = &out.runs[run];
                let row = measures.row(run.size);
                if !reaches(label, run.size, row, run.baseline, pixmap.height()) {
                    continue;
                }
                let (text, family) = (out.run_text(&doc, run), out.run_family(run));
                if label.turn == 0.0 {
                    underline(pixmap, label, run);
                    let whole = (text, 0..text.len());
                    super::band::draw_run(pixmap, fonts, run, whole, family, row, 0.0);
                } else {
                    draw_turned(pixmap, fonts, run, text, family, row, label);
                }
            }
        }
    }
}

/// Whether the ink of a label can be on a pixmap of `height` rows, the
/// start of its baseline at `baseline`. A page is painted a strip at a
/// time, and to shape a label is most of the cost of a diagram. The ink
/// is within a row and two text sizes of the baseline: a turned label is
/// drawn on a picture with a text size of room around its row, and a
/// mark above or under the letters is given the same. A turned label can
/// also go its whole length up or down.
fn reaches(label: &Text, size: f32, row: f32, baseline: DocY, height: u32) -> bool {
    let along = if label.turn == 0.0 { 0.0 } else { label.width };
    let reach = DocY::from(along + row + 2.0 * size);
    baseline + reach >= 0.0 && baseline - reach <= DocY::from(height)
}

/// The whole number nearest to a place, the next one for a half. A
/// place keeps its distance to the pixels on both sides of zero, where
/// `f32::round` sends a half away from zero.
fn nearest(at: f32) -> f32 {
    (at + 0.5).floor()
}

/// Paints one figure of a diagram whose corner is at the whole pixel
/// (`x`, `y`): its fill, then its line.
fn figure(
    pixmap: &mut Pixmap,
    diagram: &Diagram,
    palette: &Palette,
    figure: &Figure,
    (x, y): (f32, f32),
) {
    if !paintable(&figure.outline) {
        return;
    }
    let scale = diagram.scale;
    let mut line = figure.line.and_then(|line| diagram.stroke(&line, palette));
    let mut transform = Transform::from_scale(scale, scale).post_translate(x, y);
    let pixels = |width: f32| Pixels {
        scale,
        half: width * scale / 2.0,
    };
    let path = if let Some(joint) = figure.joint {
        let end = (joint.x * scale, joint.y * scale);
        let pixels = pixels(diagram.thick(joint.width));
        let to = (pixels.near(end.0), pixels.near(end.1));
        transform = transform.post_translate(to.0 - end.0, to.1 - end.1);
        outline(&figure.outline)
    } else if let Some(sharp) =
        pixels(line.map_or(0.0, |line| line.width)).outline(&figure.outline, line.is_some())
    {
        // The figure is in pixels already, and so is its line.
        transform = Transform::from_translate(x, y);
        line = line.map(|line| LineStroke {
            width: line.width * scale,
            dash: line.dash.map(|dash| dash.map(|on| on * scale)),
            ..line
        });
        outline(&sharp)
    } else {
        outline(&figure.outline)
    };
    let Some(path) = path else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    if let Some(color) = figure.fill.and_then(|ink| palette.fill(ink)) {
        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
        pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
    }
    if let Some(line) = line {
        let color = line.color;
        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
        let stroke = Stroke {
            width: line.width,
            miter_limit: MITER,
            line_cap: if line.round {
                LineCap::Round
            } else {
                LineCap::Butt
            },
            dash: line
                .dash
                .and_then(|[dash, gap]| StrokeDash::new(vec![dash, gap], 0.0)),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, transform, None);
    }
}

/// Where a point of a path is set, across or down: where the drawing
/// has it, or so that one side of its line is between two pixels, the
/// left or the top one (near), or the right or the bottom one (far).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Seat {
    Free,
    Near,
    Far,
}

/// The point that each piece of a path ends on.
fn ends(segs: &[Seg]) -> Vec<(f32, f32)> {
    let mut start = (0.0, 0.0);
    let end = |seg: &Seg| match *seg {
        Seg::Move { x, y } => {
            start = (x, y);
            start
        }
        Seg::Line { x, y } | Seg::Cubic { x, y, .. } => (x, y),
        Seg::Close => start,
    };
    segs.iter().map(end).collect()
}

/// How each point of a path is set, across then down. The two ends of a
/// level side are set down by one rule, and those of an upright side
/// across, so the side stays level or upright. In a closed path, the
/// outer side of its line is the sharp one, as around a box. An end of
/// an open path is set both ways: it can be on the side of a box, which
/// is set by the same rule. None for a path with no such side.
fn seats(segs: &[Seg], ends: &[(f32, f32)]) -> Option<Vec<[Seat; 2]>> {
    let mut seats = vec![[Seat::Free; 2]; segs.len()];
    let mut from = 0;
    while from < segs.len() {
        // A part of the path, from its move to the next one.
        let next = segs[from + 1..]
            .iter()
            .position(|seg| matches!(seg, Seg::Move { .. }));
        let last = next.map_or(segs.len() - 1, |next| from + next);
        let closed = matches!(segs[last], Seg::Close);
        // Positive for a part that goes round clockwise.
        let start = ends[from];
        let area: f32 = ends[from..=last]
            .windows(2)
            .map(|pair| {
                let (a, b) = (pair[0], pair[1]);
                (a.0 - start.0) * (b.1 - start.1) - (b.0 - start.0) * (a.1 - start.1)
            })
            .sum();
        let seat = |far: bool| if closed && far { Seat::Far } else { Seat::Near };
        for n in from + 1..=last {
            let (a, b) = (ends[n - 1], ends[n]);
            if matches!(segs[n], Seg::Cubic { .. }) || a == b {
                continue;
            }
            if a.1 == b.1 {
                let seat = seat((b.0 - a.0) * area < 0.0);
                (seats[n - 1][1], seats[n][1]) = (seat, seat);
            } else if a.0 == b.0 {
                let seat = seat((b.1 - a.1) * area > 0.0);
                (seats[n - 1][0], seats[n][0]) = (seat, seat);
            }
        }
        if closed {
            // The start, the close, and the point before it when a
            // curve ends on the start, are one point.
            let mut one = vec![from, last];
            if ends[last - 1] == start {
                one.push(last - 1);
            }
            for way in 0..2 {
                let set = one.iter().map(|&n| seats[n][way]);
                let set = set.fold(Seat::Free, |a, b| if a == Seat::Free { b } else { a });
                one.iter().for_each(|&n| seats[n][way] = set);
            }
        } else {
            for end in [from, last] {
                if seats[end].contains(&Seat::Near) {
                    seats[end] = [Seat::Near; 2];
                }
            }
        }
        from = last + 1;
    }
    let set = seats.iter().flatten().any(|seat| *seat != Seat::Free);
    set.then_some(seats)
}

/// The pixels of a figure, from the corner of its diagram: the scale,
/// and half the width of its line. A side that falls between two pixels
/// is two soft rows, and a line of a pixel is then twice as wide and
/// half as strong. The width stays the one asked, so that a box and a
/// diamond have the same outline.
struct Pixels {
    scale: f32,
    half: f32,
}

impl Pixels {
    /// The middle of a line, moved half a pixel at most, so that its
    /// left or its top side is between two pixels.
    fn near(&self, at: f32) -> f32 {
        nearest(at - self.half) + self.half
    }

    /// The same for its right or its bottom side.
    fn far(&self, at: f32) -> f32 {
        nearest(at + self.half) - self.half
    }

    fn set(&self, at: f32, seat: Seat) -> f32 {
        match seat {
            Seat::Free => at,
            Seat::Near => self.near(at),
            Seat::Far => self.far(at),
        }
    }

    /// The outline in pixels, its level and its upright sides on whole
    /// ones. A box has its four outer sides between two pixels, and is
    /// a pixel wide and high at least. None for an outline that stays
    /// where the drawing has it: an ellipse, a path with no such side,
    /// and a path that has no line, since it can meet another one along
    /// a side, as two slices of a pie do.
    fn outline(&self, outline: &Outline, lined: bool) -> Option<Outline> {
        let scale = self.scale;
        match outline {
            &Outline::Rect {
                x,
                y,
                width,
                height,
                radius,
            } => {
                let (left, top) = (self.near(x * scale), self.near(y * scale));
                let (right, bottom) = ((x + width) * scale, (y + height) * scale);
                Some(Outline::Rect {
                    x: left,
                    y: top,
                    width: (self.far(right) - left).max(1.0),
                    height: (self.far(bottom) - top).max(1.0),
                    radius: radius * scale,
                })
            }
            Outline::Path(segs) if lined => {
                let ends = ends(segs);
                let seats = seats(segs, &ends)?;
                // Where each point is set, and how far it moved.
                let set: Vec<_> = ends
                    .iter()
                    .zip(seats)
                    .map(|(&(x, y), [across, down])| {
                        let (x, y) = (x * scale, y * scale);
                        let to = (self.set(x, across), self.set(y, down));
                        (to, (to.0 - x, to.1 - y))
                    })
                    .collect();
                let segs = segs.iter().enumerate().map(|(n, seg)| {
                    let ((x, y), by) = set[n];
                    match *seg {
                        Seg::Move { .. } => Seg::Move { x, y },
                        Seg::Line { .. } => Seg::Line { x, y },
                        Seg::Cubic { x1, y1, x2, y2, .. } => {
                            // A control point moves with the end it
                            // belongs to: a curve still leaves and comes
                            // along the sides it joins.
                            let (_, from) = set[n - 1];
                            Seg::Cubic {
                                x1: x1 * scale + from.0,
                                y1: y1 * scale + from.1,
                                x2: x2 * scale + by.0,
                                y2: y2 * scale + by.1,
                                x,
                                y,
                            }
                        }
                        Seg::Close => Seg::Close,
                    }
                });
                Some(Outline::Path(segs.collect()))
            }
            _ => None,
        }
    }
}

/// The path of an outline, in its units. None for an outline the path
/// builder refuses.
fn outline(outline: &Outline) -> Option<tiny_skia::Path> {
    match outline {
        &Outline::Rect {
            x,
            y,
            width,
            height,
            radius,
        } => {
            let rect = Rect::from_xywh(x, y, width, height)?;
            let r = radius.min(width / 2.0).min(height / 2.0);
            if r <= 0.0 {
                return Some(PathBuilder::from_rect(rect));
            }
            // A corner is a quarter of a circle, the one the PDF
            // writer draws: a box whose radius is half its height has
            // round ends in both.
            let k = r * (1.0 - KAPPA);
            let (right, bottom) = (x + width, y + height);
            let mut pb = PathBuilder::new();
            pb.move_to(x + r, y);
            pb.line_to(right - r, y);
            pb.cubic_to(right - k, y, right, y + k, right, y + r);
            pb.line_to(right, bottom - r);
            pb.cubic_to(right, bottom - k, right - k, bottom, right - r, bottom);
            pb.line_to(x + r, bottom);
            pb.cubic_to(x + k, bottom, x, bottom - k, x, bottom - r);
            pb.line_to(x, y + r);
            pb.cubic_to(x, y + k, x + k, y, x + r, y);
            pb.close();
            pb.finish()
        }
        &Outline::Ellipse { cx, cy, rx, ry } => {
            PathBuilder::from_oval(Rect::from_ltrb(cx - rx, cy - ry, cx + rx, cy + ry)?)
        }
        Outline::Path(segs) => {
            let mut pb = PathBuilder::new();
            for seg in segs {
                match *seg {
                    Seg::Move { x, y } => pb.move_to(x, y),
                    Seg::Line { x, y } => pb.line_to(x, y),
                    Seg::Cubic {
                        x1,
                        y1,
                        x2,
                        y2,
                        x,
                        y,
                    } => pb.cubic_to(x1, y1, x2, y2, x, y),
                    Seg::Close => pb.close(),
                }
            }
            pb.finish()
        }
    }
}

/// Paints the underline of a label that is not turned, under its run,
/// on the pixels an underline of the page has: a line of several labels
/// has one underline, with no gap.
fn underline(pixmap: &mut Pixmap, label: &Text, run: &TextRun) {
    let Some((under, thick)) = label.underline() else {
        return;
    };
    let top = run.baseline + DocY::from(under);
    let line = DecoRect::fill(run.x, top, run.width, DocY::from(thick), run.color).along_text();
    let (width, height) = (pixmap.width(), pixmap.height());
    let Some(rect) = super::band::whole_box(&line, 0.0, width, height) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: false,
        ..Paint::default()
    };
    paint.set_color_rgba8(run.color.r, run.color.g, run.color.b, run.color.a);
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

/// Paints the run of a label that is turned about the start of its
/// baseline. The run is drawn on a picture of its own, with its
/// underline, and that picture is drawn turned. A quarter turn moves
/// each pixel to a pixel. For another angle the run is drawn at twice
/// its size and scaled down as it turns, which keeps its edges sharp.
/// The run is shaped as `band::draw_run` shapes it, by its reading.
fn draw_turned(
    pixmap: &mut Pixmap,
    fonts: &mut FontStore,
    run: &TextRun,
    text: &str,
    family: &str,
    row: f32,
    label: &Text,
) {
    if !label.turn.is_finite() {
        return;
    }
    let quarters = label.turn / 90.0;
    let quarter = quarters.fract() == 0.0;
    let scale: f32 = if quarter { 1.0 } else { 2.0 };
    let size = run.size * scale;
    let shaped = shape(
        fonts,
        text,
        family,
        size,
        run.weight,
        run.italic,
        run.reading,
    );
    // The baseline in a row, and where a right-to-left run starts in
    // its width.
    let line_y = shaped.baseline(row * scale);
    let anchor = shaped.anchor(run.width * scale);

    // Room around the run for what a glyph draws outside its advance.
    let pad = size.ceil();
    let width = (run.width * scale).ceil() + 2.0 * pad;
    let height = (row * scale).ceil() + 2.0 * pad;
    if width.is_nan() || height.is_nan() || width * height > TURNED_MOST {
        return;
    }
    let Some(mut own) = Pixmap::new(width as u32, height as u32) else {
        return;
    };
    // The start of the baseline on that picture. A quarter turn keeps
    // it on a whole pixel, so that a pixel goes to a pixel.
    let baseline = if quarter {
        pad + line_y.round()
    } else {
        pad + line_y
    };
    if let Some((under, thick)) = label.underline() {
        if let Some(rect) = Rect::from_xywh(
            pad,
            baseline + under * scale,
            run.width * scale,
            thick * scale,
        ) {
            let mut paint = Paint {
                anti_alias: false,
                ..Paint::default()
            };
            paint.set_color_rgba8(run.color.r, run.color.g, run.color.b, run.color.a);
            own.fill_rect(rect, &paint, Transform::identity(), None);
        }
    }
    let (own_width, own_height) = (own.width() as i32, own.height() as i32);
    let (left, top) = ((pad + anchor) as i32, pad as i32);
    let data = own.data_mut();
    let color = Color::rgba(run.color.r, run.color.g, run.color.b, run.color.a);
    shaped.draw(fonts, line_y, color, |x, y, c| {
        let alpha = u32::from(c.a());
        let (tx, ty) = (left + x, top + y);
        if alpha == 0 || tx < 0 || ty < 0 || tx >= own_width || ty >= own_height {
            return;
        }
        // The glyph over what is there, on pixels that hold their
        // color times their opacity.
        let over = |glyph: u8, under: u8| {
            ((u32::from(glyph) * alpha + u32::from(under) * (255 - alpha) + 127) / 255) as u8
        };
        let i = ((ty * own_width + tx) * 4) as usize;
        data[i] = over(c.r(), data[i]);
        data[i + 1] = over(c.g(), data[i + 1]);
        data[i + 2] = over(c.b(), data[i + 2]);
        data[i + 3] = over(255, data[i + 3]);
    });

    // The turn, clockwise on a page whose heights grow downward. A
    // quarter turn has whole numbers, and lands on a whole pixel.
    let (sin, cos) = if quarter {
        [(0.0, 1.0), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0)][(quarters as i64).rem_euclid(4) as usize]
    } else {
        label.turn.to_radians().sin_cos()
    };
    let (to_x, to_y) = if quarter {
        (run.x.round(), (run.baseline as f32).round())
    } else {
        (run.x, run.baseline as f32)
    };
    let transform = Transform::from_translate(-pad, -baseline)
        .post_scale(1.0 / scale, 1.0 / scale)
        .post_concat(Transform::from_row(cos, sin, -sin, cos, 0.0, 0.0))
        .post_translate(to_x, to_y);
    let paint = PixmapPaint {
        quality: if quarter {
            FilterQuality::Nearest
        } else {
            FilterQuality::Bilinear
        },
        ..PixmapPaint::default()
    };
    pixmap.draw_pixmap(0, 0, own.as_ref(), &paint, transform, None);
}

/// The picture of one diagram alone, on the color of the theme's page
/// with a margin around it: what a sheet shows of a look. `caption` is
/// a line under the diagram in the page's text color, and can be
/// empty. None when the picture has no room in memory.
pub fn picture(
    diagram: &Diagram,
    palette: &Palette,
    theme: &Theme,
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    caption: &str,
) -> Option<Pixmap> {
    let size = cfg.body_size * cfg.zoom;
    let row = cfg.measures.row(size);
    let under = diagram.height + MARGIN;
    let height = if caption.is_empty() {
        under + MARGIN
    } else {
        under + MARGIN + row
    };
    let width = (diagram.width + 2.0 * MARGIN).ceil().max(1.0) as u32;
    let mut pixmap = Pixmap::new(width, height.ceil().max(1.0) as u32)?;
    let ground = theme.surface.background;
    pixmap.fill(tiny_skia::Color::from_rgba8(
        ground.r, ground.g, ground.b, 255,
    ));
    paint(
        &mut pixmap,
        fonts,
        &cfg.measures,
        diagram,
        palette,
        MARGIN,
        MARGIN,
    );
    if !caption.is_empty() {
        let mut out = LayoutDoc::default();
        let text = out.side_ref(caption);
        let family = out.family_id(&cfg.body_family);
        let run = TextRun {
            text,
            x: MARGIN,
            y: f64::from(under),
            baseline: f64::from(under + 0.75 * row),
            width: 0.0,
            size,
            rise: 0.0,
            line_height: row,
            family,
            weight: 400,
            italic: false,
            color: theme.surface.foreground,
            block: 0,
            span: usize::MAX,
            reading: Reading::Alone,
            line_rtl: false,
            before: 0,
            after: 0,
        };
        super::band::draw_run(
            &mut pixmap,
            fonts,
            &run,
            (caption, 0..caption.len()),
            &cfg.body_family,
            row,
            0.0,
        );
    }
    Some(pixmap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::diagram::{layout, Piece};
    use crate::style::diagram::Table;
    use crate::style::theme::Rgba;
    use oryx_mermaid::{Ink, Joint, Kind, Line};
    use proptest::prelude::*;
    use std::cell::RefCell;

    fn part(name: &str) -> Ink {
        let part = Kind::Pie
            .parts()
            .iter()
            .position(|p| p.name == name)
            .unwrap();
        Ink {
            part: part as u16,
            author: None,
            opacity: u8::MAX,
        }
    }

    fn author(color: [u8; 4]) -> Ink {
        Ink {
            author: Some(color),
            ..part("outline")
        }
    }

    const RED: Rgba = Rgba {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    };
    const BLUE: Rgba = Rgba {
        r: 0,
        g: 0,
        b: 255,
        a: 255,
    };
    const CLEAR: Rgba = Rgba {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };

    fn pixel(pixmap: &Pixmap, x: f32, y: f32) -> Rgba {
        let color = pixmap.pixel(x as u32, y as u32).unwrap();
        Rgba {
            r: color.red(),
            g: color.green(),
            b: color.blue(),
            a: color.alpha(),
        }
    }

    /// How many pixels of a box have a color.
    fn count(pixmap: &Pixmap, (x, y, w, h): (f32, f32, f32, f32), color: Rgba) -> usize {
        let mut found = 0;
        for py in y.floor() as u32..(y + h).ceil() as u32 {
            for px in x.floor() as u32..(x + w).ceil() as u32 {
                if pixmap
                    .pixel(px, py)
                    .is_some_and(|_| pixel(pixmap, px as f32, py as f32) == color)
                {
                    found += 1;
                }
            }
        }
        found
    }

    /// A diagram of shapes made by hand, 200 by 200, at a scale.
    fn of(shapes: Vec<Piece>, scale: f32) -> Diagram {
        Diagram {
            kind: Kind::Pie,
            width: 200.0,
            height: 200.0,
            scale,
            family: ViewConfig::default().body_family,
            shapes,
        }
    }

    fn filled(outline: Outline, ink: Ink) -> Piece {
        Piece::Figure(Figure {
            outline,
            fill: Some(ink),
            line: None,
            joint: None,
        })
    }

    fn boxed(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Outline {
        Outline::Rect {
            x,
            y,
            width,
            height,
            radius,
        }
    }

    /// A pixmap with what `paint` draws of a diagram from its corner.
    fn painted(diagram: &Diagram, ground: Option<Rgba>) -> Pixmap {
        painted_at(diagram, ground, (0.0, 0.0))
    }

    /// The same with the corner of the diagram at a place.
    fn painted_at(diagram: &Diagram, ground: Option<Rgba>, (x, y): (f32, f32)) -> Pixmap {
        // A store reads the fonts of the machine: one per test, which
        // is a thread.
        thread_local! {
            static FONTS: RefCell<FontStore> = RefCell::new(FontStore::new());
        }
        let cfg = ViewConfig::default();
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
        let mut pixmap = Pixmap::new(200, 200).unwrap();
        if let Some(ground) = ground {
            pixmap.fill(tiny_skia::Color::from_rgba8(
                ground.r, ground.g, ground.b, ground.a,
            ));
        }
        FONTS.with_borrow_mut(|fonts| {
            paint(&mut pixmap, fonts, &cfg.measures, diagram, &palette, x, y)
        });
        pixmap
    }

    /// A label a hair under a whole pixel is rounded down at one place
    /// of the page and up at another.
    #[test]
    fn a_label_is_painted_alike_wherever_the_diagram_is() {
        let mut fonts = FontStore::new();
        // The label is 60 units from the left: these scales put it on a
        // whole pixel. The place of a right-to-left text has an error of
        // its own in a diagram scaled down to its column.
        let (shalom, olam) = (
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
            "\u{5e2}\u{5d5}\u{5dc}\u{5dd}",
        );
        let two = format!("{shalom} <b>{olam}</b>");
        let cases = [("Layout", "Layout"), (shalom, shalom), (&two, olam)]
            .into_iter()
            .flat_map(|(written, text)| (20..70).step_by(3).map(move |at| (written, text, at)));
        for (written, text, at) in cases {
            let scale = at as f32 / 60.0;
            let source = format!(
                "pie\n%%{{init: {{'pie': {{'legendPosition': 'left'}}}}}}%%\n\"{written}\" : 42\n"
            );
            let cfg = ViewConfig {
                body_size: 16.0,
                zoom: 3.8,
                ..ViewConfig::default()
            };
            let whole = layout(&mut fonts, &cfg, &source, 4_000.0).unwrap();
            let column = whole.width / whole.scale * scale;
            let diagram = layout(&mut fonts, &cfg, &source, column).unwrap();
            let theme = Theme::default_dark();
            let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
            let label = diagram.labels().find(|l| l.text == text).unwrap();
            let (width, height) = (diagram.width as u32 + 20, diagram.height as u32 + 20);
            let mut picture = |by: f32| {
                let mut pixmap = Pixmap::new(width, height).unwrap();
                paint(
                    &mut pixmap,
                    &mut fonts,
                    &cfg.measures,
                    &diagram,
                    &palette,
                    by,
                    by,
                );
                let mut found = Vec::new();
                for row in 0..(label.size * 1.5) as u32 {
                    for column in 0..label.width as u32 + 4 {
                        let x = (label.x - 2.0).floor() + by + column as f32;
                        let y = (label.baseline - label.size).floor() + by + row as f32;
                        found.push(pixel(&pixmap, x, y));
                    }
                }
                found
            };
            let first = picture(0.0);
            assert!(first.iter().any(|color| *color != CLEAR));
            for by in [2.0, 7.0, 17.0] {
                assert!(picture(by) == first, "{text} at {scale}, {by} pixels away");
            }
        }
    }

    /// A strip of the page shows the rows the whole picture has there:
    /// a label outside the strip is left out, and one with a part of its
    /// ink in the strip is not. The labels have marks above and under
    /// their letters, and some are turned.
    #[test]
    fn a_strip_of_a_diagram_is_a_part_of_the_whole_picture() {
        let high = "A\u{30a}\u{302}\u{301} g\u{323}\u{331}";
        let (arabic, hebrew) = (
            "\u{628}\u{650}\u{633}\u{652}\u{645}",
            "\u{5e9}\u{5c1}\u{5b8}\u{5dc}",
        );
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let source = format!(
            "pie title <u>{high}</u> {arabic}\n\"{high}\" : 5\n\"{arabic}\" : 3\n\"{hebrew}\" : 2\n\"Dogs\" : 1\n"
        );
        let mut diagram = layout(&mut fonts, &cfg, &source, 4_000.0).unwrap();
        let turned = [-90.0, 30.0, 45.0, 90.0, 180.0].map(|turn| {
            Piece::Label(Text {
                x: 200.0,
                baseline: 200.0,
                turn,
                ..title("<u>Turned</u>")
            })
        });
        // The edge of a curve is smoothed a little differently in a strip,
        // so the figures are left out.
        diagram
            .shapes
            .retain(|piece| matches!(piece, Piece::Label(_)));
        diagram.shapes.extend(turned);
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
        let (width, height) = (diagram.width as u32 + 20, diagram.height as u32 + 40);
        let mut rows = |from: u32, rows: u32| {
            let mut pixmap = Pixmap::new(width, rows).unwrap();
            let y = 20.0 - from as f32;
            paint(
                &mut pixmap,
                &mut fonts,
                &cfg.measures,
                &diagram,
                &palette,
                10.0,
                y,
            );
            pixmap.take()
        };
        let whole = rows(0, height);
        let row = width as usize * 4;
        for tall in [1, 7, 60] {
            for from in (0..height - tall).step_by(tall as usize) {
                let part = rows(from, tall);
                let start = from as usize * row;
                // A label turned by an angle other than a quarter is
                // smoothed a unit apart in a strip.
                let same = part
                    .iter()
                    .zip(&whole[start..])
                    .all(|(a, b)| a.abs_diff(*b) <= 1);
                assert!(same, "{tall} rows from {from}");
            }
        }
    }

    #[test]
    fn a_label_far_from_a_strip_is_left_out_of_it() {
        let label = title("Pets");
        let (size, row, width) = (label.size, 1.5 * label.size, label.width);
        let near = |turn: f32, baseline: f32| {
            let label = Text {
                turn,
                ..label.clone()
            };
            reaches(&label, size, row, f64::from(baseline), 60)
        };
        for turn in [0.0, 90.0, 45.0] {
            assert!(near(turn, 0.0) && near(turn, 30.0) && near(turn, 60.0));
            assert!(near(turn, -size) && near(turn, 60.0 + size));
        }
        let far = 4.0 * size;
        assert!(!near(0.0, -far) && !near(0.0, 60.0 + far));
        assert!(near(90.0, -width) && near(-90.0, 60.0 + width));
        assert!(!near(90.0, -width - far) && !near(-90.0, 60.0 + width + far));
    }

    /// The title of a pie as the layout gives it, to place by hand.
    fn title(text: &str) -> Text {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let source = format!("pie title {text}\n\"A\" : 1\n");
        let diagram = layout(&mut fonts, &cfg, &source, 4_000.0).unwrap();
        diagram
            .shapes
            .into_iter()
            .find_map(|piece| match piece {
                Piece::Label(label) => Some(label),
                Piece::Figure(_) => None,
            })
            .expect("a pie with a title has a label")
    }

    /// The box of the pixels that are not the ground: left, top, right
    /// and bottom, the last two past the ink.
    fn ink_box(pixmap: &Pixmap, ground: Rgba) -> (u32, u32, u32, u32) {
        let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
        for y in 0..pixmap.height() {
            for x in 0..pixmap.width() {
                if pixel(pixmap, x as f32, y as f32) != ground {
                    left = left.min(x);
                    top = top.min(y);
                    right = right.max(x + 1);
                    bottom = bottom.max(y + 1);
                }
            }
        }
        (left, top, right, bottom)
    }

    #[test]
    fn a_pie_is_painted_in_the_colors_of_its_parts() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let theme = Theme::default_dark();
        // Two halves: the first slice is the right one, the second the
        // left one. The pie has a radius of 185 units, and its center
        // is 225.5 units from the corner of its drawing: the margin of
        // 40, half its line, and its radius.
        let diagram = layout(&mut fonts, &cfg, "pie\n\"A\" : 1\n\"B\" : 1\n", 4_000.0).unwrap();
        let palette = Table::shipped().palette(diagram.kind, &theme, theme.surface.background);
        let pixmap = picture(&diagram, &palette, &theme, &mut fonts, &cfg, "").unwrap();
        assert_eq!(pixmap.width(), (diagram.width + 2.0 * MARGIN).ceil() as u32);
        assert_eq!(
            pixmap.height(),
            (diagram.height + 2.0 * MARGIN).ceil() as u32
        );
        let at = |x: f32, y: f32| {
            pixel(
                &pixmap,
                MARGIN + x * diagram.scale,
                MARGIN + y * diagram.scale,
            )
        };
        let opaque = |color: Rgba| Rgba { a: 255, ..color };
        assert_eq!(
            at(225.5 + 60.0, 225.5 - 60.0),
            opaque(palette.fill(part("slice-1")).unwrap())
        );
        assert_eq!(
            at(225.5 - 60.0, 225.5 - 60.0),
            opaque(palette.fill(part("slice-2")).unwrap())
        );
        assert_eq!(at(10.0, 10.0), theme.surface.background);
        // The line between the two halves, down the middle of the pie:
        // a row across it has pixels that are neither half's color.
        let middle = (
            MARGIN + 215.5 * diagram.scale,
            MARGIN + 100.0 * diagram.scale,
            20.0 * diagram.scale,
            1.0,
        );
        let halves = count(
            &pixmap,
            middle,
            opaque(palette.fill(part("slice-1")).unwrap()),
        ) + count(
            &pixmap,
            middle,
            opaque(palette.fill(part("slice-2")).unwrap()),
        );
        let columns = (middle.0 + middle.2).ceil() as usize - middle.0.floor() as usize;
        let rows = (middle.1 + middle.3).ceil() as usize - middle.1.floor() as usize;
        assert!(
            halves > 0 && halves < columns * rows,
            "{halves} of {columns} by {rows}"
        );
        // The swatch of the second row of the legend, at the right of
        // the pie, and a label's ink.
        assert_eq!(
            at(425.0, 236.0),
            opaque(palette.fill(part("slice-2")).unwrap())
        );
        let label = diagram.labels().next().unwrap();
        let ink = (
            MARGIN + label.x,
            MARGIN + label.baseline - label.ascent,
            label.width,
            label.ascent + label.descent,
        );
        assert!(count(&pixmap, ink, palette.text(label.ink, label.over).unwrap()) > 5);
    }

    /// The sources whose labels are read in each theme, one or more per
    /// type: each part of the type that has a text is in them.
    fn sources(kind: Kind) -> Vec<String> {
        match kind {
            // The author fills a box, a group around words and a title
            // with dark and light colors, and leaves the texts to Oryx.
            Kind::Flowchart => {
                let groups = ["#200000", "#fffde0", "#777", "none"].iter().enumerate();
                let groups = groups.map(|(at, fill)| {
                    format!(
                        "subgraph g{at} [Group {at}]\na{at}[Box] -- words --> b{at}((Two))\n\
                         c{at}[Plain] -.-> d{at}{{Three}}\nend\n\
                         style g{at} fill:{fill}\nstyle a{at} fill:{fill}\nstyle c{at} fill:none\n"
                    )
                });
                vec![format!(
                    "---\ntitle: A title\n---\nflowchart TD\n{}x -- over --> y\n",
                    groups.collect::<String>()
                )]
            }
            Kind::Pie => vec![
                (1..=12).fold("pie title Twelve\n".to_string(), |text, slice| {
                    text + &format!("\"Slice {slice}\" : 1\n")
                }),
            ],
        }
    }

    /// The least contrast of a label on what is under it: the floor of
    /// WCAG for a large text and the marks of an interface. The
    /// percentages of a pie are lower in some themes, a known line.
    fn least(kind: Kind, part: &str) -> f32 {
        match kind {
            Kind::Pie if part.starts_with("slice-") => 2.2,
            _ => 3.0,
        }
    }

    #[test]
    fn each_label_reads_on_what_is_under_it_in_each_bundled_theme() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig {
            body_size: 9.0,
            ..ViewConfig::default()
        };
        let themes = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("themes");
        let themes: Vec<(String, Theme)> = crate::style::theme::scan(&themes)
            .into_iter()
            .map(|entry| {
                let theme = crate::style::theme::load_file(&entry.path).unwrap();
                (entry.name, theme)
            })
            .collect();
        assert!(!themes.is_empty());
        for &kind in Kind::ALL {
            let parts = kind.parts();
            let mut read = vec![false; parts.len()];
            for source in sources(kind) {
                let diagram = layout(&mut fonts, &cfg, &source, 4_000.0).unwrap();
                assert_eq!(diagram.kind, kind);
                for (name, theme) in &themes {
                    let ground = theme.surface.background;
                    let palette = Table::shipped().palette(kind, theme, ground);
                    let (width, height) = (diagram.width as u32 + 1, diagram.height as u32 + 1);
                    let mut pixmap = Pixmap::new(width, height).unwrap();
                    pixmap.fill(tiny_skia::Color::from_rgba8(
                        ground.r, ground.g, ground.b, 255,
                    ));
                    let mut out = LayoutDoc::default();
                    for shape in diagram.shown(&palette, &cfg.measures, (0.0, 0.0), 0, &mut out) {
                        let label = match shape {
                            Shown::Figure(shape) => {
                                figure(&mut pixmap, &diagram, &palette, shape, (0.0, 0.0));
                                continue;
                            }
                            Shown::Label(label, _) => label,
                        };
                        // The middle of the text, before it is painted.
                        let (sin, cos) = label.turn.to_radians().sin_cos();
                        let (along, up) = (label.width / 2.0, label.size / 3.0);
                        let under = pixel(
                            &pixmap,
                            label.x + along * cos + up * sin,
                            label.baseline + along * sin - up * cos,
                        );
                        let part = &parts[usize::from(label.ink.part)];
                        read[usize::from(label.ink.part)] = true;
                        let text = palette.text(label.ink, label.over).unwrap();
                        let found = crate::style::theme::contrast(text, under);
                        assert!(
                            found >= least(kind, part.name),
                            "{name}: {found} for {:?}, {}",
                            label.text,
                            part.name
                        );
                    }
                }
            }
            for (part, read) in parts.iter().zip(read) {
                assert_eq!(part.text, read, "{} of {}", part.name, kind.name());
            }
        }
    }

    #[test]
    fn a_caption_makes_the_picture_a_row_taller() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let theme = Theme::default_dark();
        let diagram = layout(&mut fonts, &cfg, "pie\n\"A\" : 1\n", 4_000.0).unwrap();
        let palette = Table::shipped().palette(diagram.kind, &theme, theme.surface.background);
        let plain = picture(&diagram, &palette, &theme, &mut fonts, &cfg, "").unwrap();
        let named = picture(&diagram, &palette, &theme, &mut fonts, &cfg, "dracula").unwrap();
        let row = cfg.measures.row(cfg.body_size * cfg.zoom);
        assert_eq!(named.width(), plain.width());
        assert!((named.height() as f32 - (plain.height() as f32 + row)).abs() <= 1.0);
        let under = (
            MARGIN,
            plain.height() as f32 - MARGIN,
            plain.width() as f32 - 2.0 * MARGIN,
            row,
        );
        assert!(count(&named, under, theme.surface.foreground) > 5);
    }

    #[test]
    fn a_rounded_box_an_ellipse_and_a_dashed_path_are_painted() {
        let red = author([255, 0, 0, 255]);
        let diagram = of(
            vec![
                filled(boxed(5.0, 5.0, 30.0, 20.0, 6.0), red),
                filled(
                    Outline::Ellipse {
                        cx: 70.0,
                        cy: 15.0,
                        rx: 20.0,
                        ry: 10.0,
                    },
                    author([0, 0, 255, 255]),
                ),
                Piece::Figure(Figure {
                    outline: Outline::Path(vec![
                        Seg::Move { x: 5.0, y: 40.0 },
                        Seg::Line { x: 95.0, y: 40.0 },
                    ]),
                    fill: None,
                    line: Some(Line {
                        ink: red,
                        width: 2.0,
                        dash: Some([10.0, 10.0]),
                        round: false,
                    }),
                    joint: None,
                }),
            ],
            2.0,
        );
        let pixmap = painted(&diagram, None);
        // The middle of the box is filled, its rounded corner is not.
        assert_eq!(pixel(&pixmap, 40.0, 30.0), RED);
        assert_eq!(pixel(&pixmap, 11.0, 11.0), CLEAR);
        // The ellipse: its middle, and a corner of its box.
        assert_eq!(pixel(&pixmap, 140.0, 30.0), BLUE);
        assert_eq!(pixel(&pixmap, 102.0, 12.0), CLEAR);
        // The dashed line, 4 px thick: a dash, then a gap.
        assert_eq!(pixel(&pixmap, 20.0, 80.0), RED);
        assert_eq!(pixel(&pixmap, 40.0, 80.0), CLEAR);
        assert_eq!(pixel(&pixmap, 60.0, 80.0), RED);
    }

    #[test]
    fn a_corner_is_a_quarter_of_a_circle() {
        // A box whose radius is half its height: its end is half a
        // circle of radius 100 around (100, 100). On the diagonal of
        // the corner the circle passes at 29.3 from each edge. One
        // curve with the corner as its control point, the page's own
        // corner, passes at 25.
        let diagram = of(
            vec![filled(
                boxed(0.0, 0.0, 400.0, 200.0, 100.0),
                author([255, 0, 0, 255]),
            )],
            1.0,
        );
        let pixmap = painted(&diagram, None);
        assert_eq!(pixel(&pixmap, 27.0, 27.0), CLEAR);
        assert_eq!(pixel(&pixmap, 31.0, 31.0), RED);
        assert_eq!(pixel(&pixmap, 1.0, 100.0), RED);
    }

    /// A diamond around (100, 100) with a line of 4 and no fill.
    fn diamond(width: f32, height: f32) -> Piece {
        use oryx_mermaid::Seg;
        let (half_w, half_h) = (width / 2.0, height / 2.0);
        Piece::Figure(Figure {
            outline: Outline::Path(vec![
                Seg::Move {
                    x: 100.0 - half_w,
                    y: 100.0,
                },
                Seg::Line {
                    x: 100.0,
                    y: 100.0 - half_h,
                },
                Seg::Line {
                    x: 100.0 + half_w,
                    y: 100.0,
                },
                Seg::Line {
                    x: 100.0,
                    y: 100.0 + half_h,
                },
                Seg::Close,
            ]),
            fill: None,
            line: Some(Line {
                ink: author([255, 0, 0, 255]),
                width: 4.0,
                dash: None,
                round: false,
            }),
            joint: None,
        })
    }

    #[test]
    fn the_point_of_a_sharp_corner_is_painted_where_the_canvas_counts_it() {
        // The canvas of `oryx-mermaid` counts the point of a corner at
        // half the line over the sine of half the corner's angle from
        // its vertex, under the limit of a miter, and half the line
        // past it. 140 by 42 is under the limit and 140 by 28 past it.
        let sharp = painted(&of(vec![diamond(140.0, 42.0)], 1.0), None);
        let reach = 2.0 / 21.0f32.atan2(70.0).sin();
        let (left, _, right, _) = ink_box(&sharp, CLEAR);
        assert!(
            (left as f32 - (30.0 - reach)).abs() <= 1.0,
            "left {left}, the point at {}",
            30.0 - reach
        );
        assert!(
            (right as f32 - (170.0 + reach)).abs() <= 1.0,
            "right {right}, the point at {}",
            170.0 + reach
        );
        let flat = painted(&of(vec![diamond(140.0, 28.0)], 1.0), None);
        let (left, _, right, _) = ink_box(&flat, CLEAR);
        assert!((28..=30).contains(&left), "left {left}");
        assert!((170..=172).contains(&right), "right {right}");
    }

    #[test]
    fn the_opacity_of_a_line_is_a_mix_with_the_page() {
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
        let faint = author([255, 0, 0, 128]);
        // A line at half opacity across a blue box.
        let diagram = of(
            vec![
                filled(boxed(10.0, 10.0, 80.0, 80.0, 0.0), author([0, 0, 255, 255])),
                Piece::Figure(Figure {
                    outline: Outline::Path(vec![
                        Seg::Move { x: 0.0, y: 50.0 },
                        Seg::Line { x: 100.0, y: 50.0 },
                    ]),
                    fill: None,
                    line: Some(Line {
                        ink: faint,
                        width: 6.0,
                        dash: None,
                        round: false,
                    }),
                    joint: None,
                }),
            ],
            1.0,
        );
        let pixmap = painted(&diagram, None);
        // On the box as beside it, the line has the color the PDF
        // writes: no blue shows through.
        let mixed = palette.line(faint).unwrap();
        assert_eq!(mixed.a, 255);
        assert_eq!(pixel(&pixmap, 50.0, 50.0), mixed);
        assert_eq!(pixel(&pixmap, 4.0, 50.0), mixed);
    }

    /// A red line along points, with no fill.
    fn along(points: &[(f32, f32)], line: Line) -> Piece {
        let segs = points.iter().enumerate().map(|(nth, &(x, y))| {
            if nth == 0 {
                Seg::Move { x, y }
            } else {
                Seg::Line { x, y }
            }
        });
        Piece::Figure(Figure {
            outline: Outline::Path(segs.collect()),
            fill: None,
            line: Some(line),
            joint: None,
        })
    }

    fn red_line(width: f32) -> Line {
        Line {
            ink: author([255, 0, 0, 255]),
            width,
            dash: None,
            round: false,
        }
    }

    #[test]
    fn a_line_with_round_ends_goes_half_its_width_further() {
        let across = [(50.0, 100.0), (150.0, 100.0)];
        let flat = painted(&of(vec![along(&across, red_line(20.0))], 1.0), None);
        assert_eq!(ink_box(&flat, CLEAR), (50, 90, 150, 110));
        let line = Line {
            round: true,
            ..red_line(20.0)
        };
        let round = painted(&of(vec![along(&across, line)], 1.0), None);
        assert_eq!(ink_box(&round, CLEAR), (40, 90, 160, 110));
        // The corner of a square end is empty.
        assert_eq!(pixel(&round, 41.0, 91.0), CLEAR);
        assert_eq!(pixel(&round, 42.0, 99.0), RED);
        // A dot: a dash of 1 with round ends, then a gap of 7.
        let dotted = Line {
            dash: Some([1.0, 7.0]),
            round: true,
            ..red_line(4.0)
        };
        let dots = painted(&of(vec![along(&across, dotted)], 1.0), None);
        for dot in 0..12 {
            let start = 50.0 + 8.0 * dot as f32;
            assert_eq!(pixel(&dots, start, 99.0), RED, "dot {dot}");
            assert_eq!(pixel(&dots, start + 4.0, 99.0), CLEAR, "dot {dot}");
        }
    }

    #[test]
    fn a_line_with_a_very_short_dash_is_painted() {
        // Two million dashes, past what the stroker takes: it gives up
        // and draws nothing.
        let around = [
            (50.0, 50.0),
            (150.0, 50.0),
            (150.0, 150.0),
            (50.0, 150.0),
            (50.0, 50.0),
        ];
        let line = Line {
            dash: Some([0.0001, 0.0001]),
            ..red_line(2.0)
        };
        let pixmap = painted(&of(vec![along(&around, line)], 1.0), None);
        assert_eq!(pixel(&pixmap, 100.0, 50.0), RED);
        assert_eq!(pixel(&pixmap, 150.0, 100.0), RED);
    }

    /// Checks that a row or a column of pixels across a figure has full
    /// colors alone, and gives how many pixels are not the ground.
    fn full(pixmap: &Pixmap, at: f32, down: bool) -> usize {
        (0..200)
            .filter(|&step| {
                let (x, y) = if down {
                    (at, step as f32)
                } else {
                    (step as f32, at)
                };
                let found = pixel(pixmap, x, y);
                assert!(
                    found == CLEAR || found == RED || found == BLUE,
                    "{found:?} at {x}, {y}"
                );
                found != CLEAR
            })
            .count()
    }

    /// The pixels of a row or of a column of a picture.
    fn across(pixmap: &Pixmap, at: f32, down: bool) -> Vec<Rgba> {
        let count = if down {
            pixmap.height()
        } else {
            pixmap.width()
        };
        (0..count)
            .map(|step| match down {
                true => pixel(pixmap, at, step as f32),
                false => pixel(pixmap, step as f32, at),
            })
            .collect()
    }

    fn inked(pixmap: &Pixmap, at: f32, down: bool) -> usize {
        let pixels = across(pixmap, at, down);
        pixels.iter().filter(|color| color.a > 0).count()
    }

    /// How much of a red line each pixel of a figure has, from the
    /// first pixel with ink to the last one.
    fn reds(pixmap: &Pixmap, at: f32, down: bool) -> Vec<f32> {
        let pixels = across(pixmap, at, down);
        let first = pixels.iter().position(|color| color.a > 0).unwrap();
        let last = pixels.iter().rposition(|color| color.a > 0).unwrap();
        pixels[first..=last]
            .iter()
            .map(|color| f32::from(color.r) / 255.0)
            .collect()
    }

    /// A line of a width in pixels: whole pixels from its first side,
    /// then what is left of the width in the next pixel. tiny-skia cuts
    /// a pixel in four to smooth an edge, so that one is an eighth off
    /// at most.
    fn assert_side(reds: &[f32], wide: f32, what: &str) {
        for (step, red) in reds.iter().enumerate() {
            let wanted = (wide - step as f32).clamp(0.0, 1.0);
            let off = if wanted > 0.0 && wanted < 1.0 {
                0.13
            } else {
                0.005
            };
            assert!(
                (red - wanted).abs() < off,
                "{what}: {red} for {wanted} at {step}"
            );
        }
    }

    #[test]
    fn a_level_and_an_upright_line_start_on_a_whole_pixel() {
        for scale in [0.5, 1.0, 1.375, 1.7875, 2.2] {
            for place in [20.0, 20.3, 20.5, 20.77] {
                for width in [1.0f32, 1.5, 2.0] {
                    let shapes = vec![
                        along(&[(0.0, place), (80.0, place)], red_line(width)),
                        along(&[(place, 30.0), (place, 80.0)], red_line(width)),
                    ];
                    let pixmap = painted(&of(shapes, scale), None);
                    let what = format!("{width} wide at {place}, scale {scale}");
                    for (at, down) in [(10.0, true), (60.0, false)] {
                        let reds = reds(&pixmap, at * scale, down);
                        assert_side(&reds, (width * scale).max(1.0), &what);
                    }
                }
            }
        }
    }

    #[test]
    fn the_sides_of_a_box_are_on_whole_pixels() {
        for scale in [0.5, 1.0, 1.375, 1.7875] {
            for place in [10.0, 10.3, 10.77] {
                for width in [None, Some(1.0f32), Some(1.5), Some(2.0)] {
                    let figure = Figure {
                        outline: boxed(place, place, 61.3, 40.6, 4.0),
                        fill: Some(author([0, 0, 255, 255])),
                        line: width.map(red_line),
                        joint: None,
                    };
                    let pixmap = painted(&of(vec![Piece::Figure(figure)], scale), None);
                    let wide = width.map_or(0.0, |width| (width * scale).max(1.0));
                    let what = format!("at {place}, scale {scale}, {width:?} wide");
                    for (at, down, length) in [(40.0, true, 40.6), (30.0, false, 61.3)] {
                        let found = inked(&pixmap, at * scale, down);
                        let size = length * scale + wide;
                        assert!((found as f32 - size).abs() <= 1.0, "{what}");
                        // No pixel of the box is soft against the page.
                        let pixels = across(&pixmap, at * scale, down);
                        let whole = pixels.iter().filter(|color| color.a == 255).count();
                        assert_eq!(whole, found, "{what}");
                        // The line is as wide as asked, from the outer
                        // side inward, on the two sides.
                        let reds = reds(&pixmap, at * scale, down);
                        let (near, far) = reds.split_at(reds.len() / 2);
                        let far: Vec<f32> = far.iter().rev().copied().collect();
                        assert_side(near, wide, &what);
                        assert_side(&far, wide, &what);
                    }
                }
            }
        }
        // A box far under a pixel is a pixel, not nothing.
        let thin = filled(boxed(10.2, 10.2, 60.0, 0.1, 0.0), author([255, 0, 0, 255]));
        assert_eq!(full(&painted(&of(vec![thin], 1.0), None), 40.0, true), 1);
    }

    #[test]
    fn a_right_angled_line_is_sharp_and_whole_around_its_corner() {
        // Down, a round corner of radius 8, then across.
        let (x, y, r) = (30.3, 60.7, 8.0);
        let k = r * (1.0 - KAPPA);
        let figure = Figure {
            outline: Outline::Path(vec![
                Seg::Move { x, y: 10.0 },
                Seg::Line { x, y: y - r },
                Seg::Cubic {
                    x1: x,
                    y1: y - k,
                    x2: x + k,
                    y2: y,
                    x: x + r,
                    y,
                },
                Seg::Line { x: 90.0, y },
            ]),
            fill: None,
            line: Some(red_line(2.0)),
            joint: None,
        };
        let pixmap = painted(&of(vec![Piece::Figure(figure)], 1.375), None);
        assert_side(&reds(&pixmap, 30.0 * 1.375, false), 2.75, "down");
        assert_side(&reds(&pixmap, 70.0 * 1.375, true), 2.75, "across");
        // Each row and each column the line crosses has ink.
        let inked = |x: u32, y: u32| pixel(&pixmap, x as f32, y as f32).a > 0;
        assert!((14..84).all(|y| (0..200).any(|x| inked(x, y))));
        assert!((42..123).all(|x| (0..200).any(|y| inked(x, y))));
    }

    /// The path through some points, back to the first one.
    fn closed(points: &[(f32, f32)], fill: Option<Ink>, line: Option<Line>) -> Piece {
        let segs = points.iter().enumerate().map(|(nth, &(x, y))| {
            if nth == 0 {
                Seg::Move { x, y }
            } else {
                Seg::Line { x, y }
            }
        });
        Piece::Figure(Figure {
            outline: Outline::Path(segs.chain([Seg::Close]).collect()),
            fill,
            line,
            joint: None,
        })
    }

    #[test]
    fn a_box_drawn_as_a_path_is_the_box() {
        let blue = author([0, 0, 255, 255]);
        for scale in [0.5, 1.0, 1.375, 1.7875] {
            for place in [10.0, 10.3, 10.77] {
                for width in [1.0f32, 1.5, 2.0] {
                    let (left, top, right, bottom) = (place, place, place + 61.3, place + 40.6);
                    let square = Piece::Figure(Figure {
                        outline: boxed(left, top, right - left, bottom - top, 0.0),
                        fill: Some(blue),
                        line: Some(red_line(width)),
                        joint: None,
                    });
                    let mut points = [(left, top), (right, top), (right, bottom), (left, bottom)];
                    let wanted = painted(&of(vec![square], scale), None);
                    // Clockwise, then the other way.
                    for _ in 0..2 {
                        let path = closed(&points, Some(blue), Some(red_line(width)));
                        let found = painted(&of(vec![path], scale), None);
                        let same = found.data() == wanted.data();
                        assert!(same, "at {place}, scale {scale}, {width} wide");
                        points.reverse();
                    }
                }
            }
        }
    }

    #[test]
    fn the_level_sides_of_a_hexagon_are_sharp_and_its_points_stay() {
        let blue = author([0, 0, 255, 255]);
        for scale in [0.5, 1.0, 1.375, 1.7875] {
            for place in [20.0, 20.3, 20.5, 20.77] {
                for width in [1.0f32, 1.5, 2.0] {
                    let (top, middle, bottom) = (place, place + 20.3, place + 40.6);
                    let points = [
                        (20.3, top),
                        (80.3, top),
                        (95.3, middle),
                        (80.3, bottom),
                        (20.3, bottom),
                        (5.3, middle),
                    ];
                    let piece = closed(&points, Some(blue), Some(red_line(width)));
                    let pixmap = painted(&of(vec![piece], scale), None);
                    let what = format!("at {place}, scale {scale}, {width} wide");
                    let pixels = across(&pixmap, 50.0 * scale, true);
                    let soft = pixels.iter().filter(|color| color.a > 0 && color.a < 255);
                    assert_eq!(soft.count(), 0, "{what}");
                    let reds = reds(&pixmap, 50.0 * scale, true);
                    let (near, far) = reds.split_at(reds.len() / 2);
                    let far: Vec<f32> = far.iter().rev().copied().collect();
                    let wide = (width * scale).max(1.0);
                    assert_side(near, wide, &what);
                    assert_side(&far, wide, &what);
                }
            }
        }
        // Two points between two slopes are where the drawing has them.
        let pixels = Pixels {
            scale: 1.0,
            half: 0.5,
        };
        let Piece::Figure(figure) = closed(
            &[
                (20.3, 20.3),
                (80.3, 20.3),
                (95.3, 40.7),
                (50.2, 60.3),
                (5.3, 40.7),
            ],
            None,
            None,
        ) else {
            unreachable!()
        };
        let Some(Outline::Path(segs)) = pixels.outline(&figure.outline, true) else {
            panic!("a path on pixels");
        };
        assert_eq!(segs[0], Seg::Move { x: 20.3, y: 20.5 });
        assert_eq!(segs[1], Seg::Line { x: 80.3, y: 20.5 });
        assert_eq!(segs[2], Seg::Line { x: 95.3, y: 40.7 });
        // With no line, the shape is where the drawing has it.
        assert_eq!(pixels.outline(&figure.outline, false), None);
    }

    #[test]
    fn a_round_corner_leaves_and_comes_along_its_sides() {
        // A closed shape with one round corner, at its start: the last
        // curve ends on the first point.
        let segs = vec![
            Seg::Move { x: 18.3, y: 10.3 },
            Seg::Line { x: 90.7, y: 10.3 },
            Seg::Line { x: 90.7, y: 50.7 },
            Seg::Line { x: 10.7, y: 50.7 },
            Seg::Line { x: 10.7, y: 18.3 },
            Seg::Cubic {
                x1: 10.7,
                y1: 14.3,
                x2: 14.3,
                y2: 10.3,
                x: 18.3,
                y: 10.3,
            },
            Seg::Close,
        ];
        let pixels = Pixels {
            scale: 1.0,
            half: 0.5,
        };
        let Some(Outline::Path(segs)) = pixels.outline(&Outline::Path(segs), true) else {
            panic!("a path on pixels");
        };
        let (Seg::Move { x: sx, y: sy }, Seg::Line { x: lx, .. }) = (segs[0], segs[4]) else {
            unreachable!()
        };
        let Seg::Cubic { x1, y2, x, y, .. } = segs[5] else {
            unreachable!()
        };
        assert_eq!((sx, sy, lx), (18.3, 10.5, 10.5));
        assert_eq!((x, y), (sx, sy));
        assert!((x1 - lx).abs() < 1e-4 && (y2 - y).abs() < 1e-4);
    }

    #[test]
    fn an_arrowhead_is_on_its_line() {
        let red = author([255, 0, 0, 255]);
        for scale in [0.5, 1.0, 1.375, 1.7875] {
            for place in [40.0, 40.3, 40.5, 40.77] {
                for width in [1.0f32, 1.5, 2.0] {
                    // To the right, then down.
                    for down in [false, true] {
                        let turn = |x: f32, y: f32| if down { (y, x) } else { (x, y) };
                        let end = 60.3;
                        let (x, y) = turn(end, place);
                        let line = along(&[turn(10.0, place), (x, y)], red_line(width));
                        let points = [(0.0, 0.0), (-2.0, -4.0), (8.0, 0.0), (-2.0, 4.0)]
                            .map(|(far, aside)| turn(end + far, place + aside));
                        let Piece::Figure(mut head) = closed(&points, Some(red), None) else {
                            unreachable!()
                        };
                        head.joint = Some(Joint { x, y, width });
                        let pixmap = painted(&of(vec![line, Piece::Figure(head)], scale), None);
                        let what = format!("at {place}, scale {scale}, {width} wide, {down}");
                        // The middle of the ink, through the line and
                        // through the head.
                        let middle = |at: f32| {
                            let pixels = across(&pixmap, at * scale, !down);
                            let (mut sum, mut all) = (0.0, 0.0);
                            for (step, color) in pixels.iter().enumerate() {
                                let ink = f32::from(color.a) / 255.0;
                                sum += ink * (step as f32 + 0.5);
                                all += ink;
                            }
                            sum / all
                        };
                        let off = (middle(30.0) - middle(63.0)).abs();
                        assert!(off < 0.15, "{what}: {off}");
                        // No gap where the line meets the head.
                        let on = across(&pixmap, middle(30.0), down);
                        let (from, to) = (12.0 * scale, 64.0 * scale);
                        let whole = on[from as usize..to as usize].iter().all(|c| c.a > 200);
                        assert!(whole, "{what}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_diagram_is_painted_from_a_whole_pixel() {
        // A box, a slope and a word, at a corner that is a part of a
        // pixel off: the picture is the one of the nearest pixel.
        let word = Text {
            x: 20.3,
            baseline: 120.6,
            ink: author([255, 0, 0, 255]),
            ..title("<u>Under</u>")
        };
        let diagram = of(
            vec![
                filled(boxed(10.3, 10.6, 40.2, 30.7, 4.0), author([0, 0, 255, 255])),
                along(&[(60.0, 10.0), (120.0, 50.0)], red_line(1.5)),
                Piece::Label(word),
            ],
            1.1,
        );
        let whole = painted_at(&diagram, Some(BLUE), (3.0, 5.0));
        for corner in [(3.4, 5.4), (2.6, 4.5), (3.49, 4.75)] {
            let found = painted_at(&diagram, Some(BLUE), corner);
            assert!(found.data() == whole.data(), "{corner:?}");
        }
    }

    #[test]
    fn a_line_at_the_edge_of_what_is_painted_is_in_one_of_the_two_parts() {
        // The corner of the diagram is on a pixel, or between two.
        let corners = [0.0, 0.5];
        for (width, corner) in [1.0f32, 1.5, 2.0, 3.0]
            .into_iter()
            .flat_map(|width| corners.map(|corner| (width, corner)))
        {
            for at in [99.0, 99.5, 100.0, 100.5, 101.0] {
                let level = along(&[(10.0, at), (120.0, at)], red_line(width));
                let upright = along(&[(at, 10.0), (at, 120.0)], red_line(width));
                let diagram = of(vec![level, upright], 1.0);
                let whole = painted_at(&diagram, None, (corner, corner));
                let below = painted_at(&diagram, None, (corner, corner - 100.0));
                let right = painted_at(&diagram, None, (corner - 100.0, corner));
                let rows = across(&whole, 60.0, true);
                assert_eq!(rows[100..], across(&below, 60.0, true)[..100], "{at}");
                let columns = across(&whole, 60.0, false);
                assert_eq!(columns[100..], across(&right, 60.0, false)[..100], "{at}");
            }
        }
    }

    #[test]
    fn a_line_at_an_angle_and_a_filled_path_stay_where_they_are() {
        let slope = along(&[(10.0, 10.0), (90.0, 50.0)], red_line(1.0));
        let pixmap = painted(&of(vec![slope], 1.0), None);
        let soft = (0..200).filter(|&y| {
            let found = pixel(&pixmap, 50.0, y as f32);
            found.a > 0 && found.a < 255
        });
        assert!(soft.count() > 0);
        // A quarter of a pie, whose two sides are level and upright:
        // its edges meet those of its neighbors, where they are.
        let quarter = filled(
            Outline::Path(vec![
                Seg::Move { x: 50.5, y: 50.5 },
                Seg::Line { x: 50.5, y: 10.5 },
                Seg::Line { x: 90.5, y: 10.5 },
                Seg::Line { x: 90.5, y: 50.5 },
                Seg::Close,
            ]),
            author([255, 0, 0, 255]),
        );
        let pixmap = painted(&of(vec![quarter], 1.0), None);
        let edge = pixel(&pixmap, 50.0, 30.0);
        assert!(edge.a > 0 && edge.a < 255, "{edge:?}");
    }

    #[test]
    fn a_line_of_no_width_or_of_no_opacity_is_not_painted() {
        let across = |ink: Ink, width: f32| {
            Piece::Figure(Figure {
                outline: Outline::Path(vec![
                    Seg::Move { x: 0.0, y: 50.0 },
                    Seg::Line { x: 200.0, y: 50.0 },
                ]),
                fill: None,
                line: Some(Line {
                    ink,
                    width,
                    dash: None,
                    round: false,
                }),
                joint: None,
            })
        };
        let red = author([255, 0, 0, 255]);
        let hidden = of(
            vec![
                across(red, 0.0),
                across(Ink { opacity: 0, ..red }, 4.0),
                across(author([255, 0, 0, 0]), 4.0),
            ],
            1.0,
        );
        let pixmap = painted(&hidden, None);
        assert_eq!(count(&pixmap, (0.0, 0.0, 200.0, 200.0), CLEAR), 40_000);
        let shown = painted(&of(vec![across(red, 4.0)], 1.0), None);
        assert_eq!(pixel(&shown, 100.0, 50.0), RED);
    }

    #[test]
    fn a_label_of_no_opacity_is_not_painted() {
        // Each hidden label is over a box, where a mix with the page
        // would show. The last label has a color: it takes its own run.
        let whole = (0.0, 0.0, 200.0, 200.0);
        let cover = || filled(boxed(0.0, 0.0, 200.0, 200.0, 0.0), author([0, 0, 255, 255]));
        let label = |baseline: f32, ink: Ink| {
            Piece::Label(Text {
                x: 20.0,
                baseline,
                ink,
                ..title("<u>Under</u>")
            })
        };
        let red = author([255, 0, 0, 255]);
        let faint = label(60.0, Ink { opacity: 0, ..red });
        let clear = label(110.0, author([255, 0, 0, 0]));
        let hidden = painted(&of(vec![cover(), faint.clone(), clear.clone()], 1.0), None);
        assert_eq!(count(&hidden, whole, BLUE), 40_000);
        let shown = painted(
            &of(vec![cover(), faint, clear, label(160.0, red)], 1.0),
            None,
        );
        assert_eq!(count(&shown, (0.0, 0.0, 200.0, 130.0), BLUE), 26_000);
        assert!(count(&shown, (0.0, 130.0, 200.0, 70.0), RED) > 50);
    }

    #[test]
    fn the_figures_and_the_labels_are_painted_in_their_order() {
        // An underlined label and a blue box that covers its place.
        let label = Text {
            x: 20.0,
            baseline: 100.0,
            ..title("<u>Under</u>")
        };
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
        let text = palette.text(label.ink, label.over).unwrap();
        let (under, thick) = label.underline().unwrap();
        let line = (label.x, label.baseline + under, label.width, thick);
        let cover = || filled(boxed(0.0, 0.0, 200.0, 200.0, 0.0), author([0, 0, 255, 255]));
        // The box first: the label and its underline show on it.
        let over = painted(&of(vec![cover(), Piece::Label(label.clone())], 1.0), None);
        assert!(count(&over, line, text) as f32 >= 0.8 * label.width * thick.floor());
        let glyphs = (
            label.x,
            label.baseline - label.ascent,
            label.width,
            label.ascent,
        );
        assert!(count(&over, glyphs, text) > 5);
        // The box last: it covers both.
        let hidden = painted(&of(vec![Piece::Label(label), cover()], 1.0), None);
        assert_eq!(count(&hidden, (0.0, 0.0, 200.0, 200.0), BLUE), 40_000);
    }

    /// A line of a diagram has a label per style and per script, each
    /// with its part of the underline.
    #[test]
    fn the_line_under_a_phrase_has_no_gap_in_a_diagram() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let source =
            "pie title <u>Tom \u{5d5} Jerry <b>and</b> \u{645}\u{631}\u{62d}\u{628}\u{627} \
                      Spike</u>\n\"A\" : 1\n";
        let diagram = layout(&mut fonts, &cfg, source, 4_000.0).unwrap();
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
        let label = diagram.labels().next().unwrap();
        let (under, _) = label.underline().unwrap();
        for eighth in 0..8u8 {
            // The corner of a diagram is on a whole pixel, and a label
            // can start at any part of one.
            let by = f32::from(eighth) / 8.0;
            let mut diagram = diagram.clone();
            for piece in &mut diagram.shapes {
                if let Piece::Label(label) = piece {
                    label.x += by;
                }
            }
            let mut out = LayoutDoc::default();
            diagram.shown(&palette, &cfg.measures, (0.0, 0.0), 0, &mut out);
            let row = (out.runs[0].baseline + f64::from(under)).floor();
            let line = out.runs.iter().filter(|run| run.size == label.size);
            let (mut from, mut to, mut parts) = (f32::MAX, 0.0f32, 0);
            for run in line {
                from = from.min(run.x);
                to = to.max(run.x + run.width);
                parts += 1;
            }
            assert!(parts > 4, "the title is in {parts} parts");
            let mut pixmap = Pixmap::new(
                diagram.width.ceil() as u32 + 1,
                diagram.height.ceil() as u32,
            )
            .unwrap();
            paint(
                &mut pixmap,
                &mut fonts,
                &cfg.measures,
                &diagram,
                &palette,
                0.0,
                0.0,
            );
            let gap = (from.floor() as u32..to.floor() as u32)
                .find(|column| pixel(&pixmap, *column as f32, row as f32) == CLEAR);
            assert_eq!(
                gap, None,
                "{by} px to the right: a column from {from} to {to}"
            );
        }
    }

    #[test]
    fn a_quarter_turn_moves_each_pixel_of_a_label_to_a_pixel() {
        let ground = Rgba {
            r: 20,
            g: 30,
            b: 40,
            a: 255,
        };
        let label = title("<u>Turned</u>");
        let plain = painted(
            &of(
                vec![Piece::Label(Text {
                    x: 20.0,
                    baseline: 100.0,
                    ..label.clone()
                })],
                1.0,
            ),
            Some(ground),
        );
        // The same label turned to read upward, from (100, 180).
        let turned = painted(
            &of(
                vec![Piece::Label(Text {
                    x: 100.0,
                    baseline: 180.0,
                    turn: -90.0,
                    ..label
                })],
                1.0,
            ),
            Some(ground),
        );
        let (left, top, right, bottom) = ink_box(&plain, ground);
        let (turned_left, turned_top, turned_right, turned_bottom) = ink_box(&turned, ground);
        assert!(
            right > left + 20 && bottom > top + 5,
            "the plain label has ink"
        );
        // The box of the ink is turned: as wide as it was high.
        assert_eq!(turned_right - turned_left, bottom - top);
        assert_eq!(turned_bottom - turned_top, right - left);
        // Each pixel is where a quarter turn puts it: what was `across`
        // from the left is as far up from the bottom. A color differs
        // by the rounding of the two blends at most.
        for down in 0..bottom - top {
            for across in 0..right - left {
                let was = pixel(&plain, (left + across) as f32, (top + down) as f32);
                let is = pixel(
                    &turned,
                    (turned_left + down) as f32,
                    (turned_bottom - 1 - across) as f32,
                );
                let near = |a: u8, b: u8| a.abs_diff(b) <= 2;
                assert!(
                    near(was.r, is.r) && near(was.g, is.g) && near(was.b, is.b),
                    "{was:?} and {is:?} at {across}, {down}"
                );
            }
        }
    }

    #[test]
    fn a_label_at_another_angle_has_its_ink_along_its_line() {
        let ground = Rgba {
            r: 20,
            g: 30,
            b: 40,
            a: 255,
        };
        let label = Text {
            x: 30.0,
            baseline: 30.0,
            turn: 45.0,
            ..title("Turned")
        };
        let (width, ascent, descent) = (label.width, label.ascent, label.descent);
        let pixmap = painted(&of(vec![Piece::Label(label)], 1.0), Some(ground));
        // Along the line that goes down to the right from (30, 30):
        // each pixel of ink is within the label's length along it, and
        // within its ascent and its descent across it.
        let mut ink = 0;
        for y in 0..200u32 {
            for x in 0..200u32 {
                if pixel(&pixmap, x as f32, y as f32) == ground {
                    continue;
                }
                ink += 1;
                let (dx, dy) = (x as f32 + 0.5 - 30.0, y as f32 + 0.5 - 30.0);
                let along = (dx + dy) / 2.0f32.sqrt();
                let across = (dy - dx) / 2.0f32.sqrt();
                assert!(
                    (-2.0..=width + 2.0).contains(&along)
                        && (-ascent - 2.0..=descent + 2.0).contains(&across),
                    "ink at {x}, {y}: {along} along, {across} across"
                );
            }
        }
        assert!(ink as f32 > width, "{ink} pixels of ink");
    }

    /// The scales a page gives a diagram: a text size, a zoom, and a
    /// screen with two pixels for one.
    fn scales() -> impl Strategy<Value = f32> {
        (8..=32u8, 5..=30u8, 1..=2u8)
            .prop_map(|(size, zoom, screen)| {
                f32::from(size) * f32::from(zoom) / 10.0 * f32::from(screen) / 16.0
            })
            .prop_filter("a scale that can be measured", |scale| {
                (0.5..=4.0).contains(scale)
            })
    }

    /// A place of a drawing. Three of them in four are on a grid, where
    /// sides are level and upright.
    fn place() -> impl Strategy<Value = f32> + Clone {
        prop_oneof![
            3 => (0..10i32).prop_map(|step| step as f32 * 20.3),
            1 => 0.0..200.0f32,
        ]
    }

    /// Random paths with a line, of straight sides and curves, open and
    /// closed, in one part or more. A level side is level on the page
    /// and between two pixels by one side of its line, an upright one
    /// too. No point moves more than half a pixel, a point moves only
    /// for a side that ends on it, and a curve leaves and comes in the
    /// direction the drawing gives it.
    #[test]
    #[ignore]
    fn fuzz_sharp_path() {
        let seg = prop_oneof![
            4 => (place(), place()).prop_map(|(x, y)| Seg::Line { x, y }),
            1 => [place(), place(), place(), place(), place(), place()]
                .prop_map(|[x1, y1, x2, y2, x, y]| Seg::Cubic { x1, y1, x2, y2, x, y }),
        ];
        let part = (
            place(),
            place(),
            prop::collection::vec(seg, 1..7),
            any::<bool>(),
        )
            .prop_map(|(x, y, mut segs, closed)| {
                segs.insert(0, Seg::Move { x, y });
                if closed {
                    segs.push(Seg::Close);
                }
                segs
            });
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        let judged = std::cell::Cell::new(0usize);
        // A case takes microseconds.
        for _ in 0..64 {
            proptest!(config, |(
                parts in prop::collection::vec(part.clone(), 1..3),
                scale in scales(),
                width in prop::sample::select(&[1.0f32, 1.5, 2.0, 3.0][..]),
            )| {
                let segs: Vec<Seg> = parts.concat();
                let at = ends(&segs);
                // The straight sides, by the two pieces they join.
                let mut sides = Vec::new();
                let mut start = 0;
                for (n, seg) in segs.iter().enumerate() {
                    match seg {
                        Seg::Move { .. } => start = n,
                        Seg::Line { .. } => sides.push((n - 1, n)),
                        Seg::Close if at[n - 1] != at[start] => sides.push((n - 1, start)),
                        _ => {}
                    }
                }
                // No layout draws a side of no length, or one that goes
                // back over the side before it.
                let way = |&(a, b): &(usize, usize)| {
                    let (a, b): ((f32, f32), (f32, f32)) = (at[a], at[b]);
                    ((b.0 - a.0), (b.1 - a.1))
                };
                let back = |a: (f32, f32), b: (f32, f32)| {
                    a.0 * b.1 == a.1 * b.0 && a.0 * b.0 + a.1 * b.1 <= 0.0
                };
                let odd = sides.iter().any(|side| way(side) == (0.0, 0.0))
                    || sides.iter().any(|one| {
                        sides.iter().any(|two| {
                            one != two && at[one.1] == at[two.0] && back(way(one), way(two))
                        })
                    });
                if odd {
                    return Ok(());
                }
                let half = (width * scale).max(1.0) / 2.0;
                let pixels = Pixels { scale, half };
                let square = |side: &(usize, usize)| {
                    let (dx, dy) = way(side);
                    dx == 0.0 || dy == 0.0
                };
                let found = pixels.outline(&Outline::Path(segs.clone()), true);
                let Some(Outline::Path(set)) = found else {
                    prop_assert!(!sides.iter().any(square), "a level side is left: {segs:?}");
                    return Ok(());
                };
                judged.set(judged.get() + 1);
                let to = ends(&set);
                let near = |a: f32, b: f32| (a - b).abs() < 0.002;
                let sharp = |at: f32| {
                    let whole = |at: f32| near(at, at.round());
                    whole(at - half) || whole(at + half)
                };
                for side in &sides {
                    let (a, b) = (to[side.0], to[side.1]);
                    let (dx, dy) = way(side);
                    if dy == 0.0 {
                        prop_assert!(a.1 == b.1 && sharp(a.1), "{a:?} to {b:?}: {segs:?}");
                    }
                    if dx == 0.0 {
                        prop_assert!(a.0 == b.0 && sharp(a.0), "{a:?} to {b:?}: {segs:?}");
                    }
                }
                let by = |n: usize| (to[n].0 - at[n].0 * scale, to[n].1 - at[n].1 * scale);
                for (n, seg) in segs.iter().enumerate() {
                    let (dx, dy) = by(n);
                    prop_assert!(dx.abs() < 0.502 && dy.abs() < 0.502, "{dx} {dy}: {segs:?}");
                    let met = sides.iter().filter(|side| at[side.0] == at[n] || at[side.1] == at[n]);
                    prop_assert!(
                        (near(dx, 0.0) && near(dy, 0.0)) || met.clone().any(square),
                        "a point moved for no side: {segs:?}"
                    );
                    if let (
                        Seg::Cubic { x1, y1, x2, y2, .. },
                        Seg::Cubic { x1: to_x1, y1: to_y1, x2: to_x2, y2: to_y2, .. },
                    ) = (seg, &set[n]) {
                        let from = by(n - 1);
                        prop_assert!(near(to_x1 - x1 * scale, from.0) && near(to_y1 - y1 * scale, from.1));
                        prop_assert!(near(to_x2 - x2 * scale, dx) && near(to_y2 - y2 * scale, dy));
                    }
                }
            });
        }
        println!("{} paths", judged.get());
    }

    /// A box, a line that ends on its side and an arrowhead on the end
    /// of another line, at random places and at the scales of a page:
    /// the head is centered on its line, and the page does not show
    /// where two of them meet.
    #[test]
    #[ignore]
    fn fuzz_touching() {
        let red = author([255, 0, 0, 255]);
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        let widths = || prop::sample::select(&[1.0f32, 1.5, 2.0, 3.0][..]);
        proptest!(config, |(
            scale in scales().prop_filter("a picture of 200 pixels", |scale| *scale <= 2.5),
            (x, y) in (2.0..8.0f32, 12.0..20.0f32),
            (outline, width) in (widths(), widths()),
            down in any::<bool>(),
        )| {
            let turn = |x: f32, y: f32| if down { (y, x) } else { (x, y) };
            let (left, top) = turn(x + 50.0, y - 10.3);
            let (wide, high) = turn(20.0, 20.6);
            let own = Piece::Figure(Figure {
                outline: boxed(left, top, wide, high, 0.0),
                fill: Some(red),
                line: Some(red_line(outline)),
                joint: None,
            });
            // A line to the side of the box, and its head alone below.
            let wire = along(&[turn(x + 20.0, y), turn(x + 50.0, y)], red_line(width));
            let low = y + 24.0;
            let (jx, jy) = turn(x + 30.0, low);
            let shaft = along(&[turn(x, low), (jx, jy)], red_line(width));
            let points = [(0.0, 0.0), (-2.0, -4.0), (8.0, 0.0), (-2.0, 4.0)]
                .map(|(far, aside)| turn(x + 30.0 + far, low + aside));
            let Piece::Figure(mut head) = closed(&points, Some(red), None) else {
                unreachable!()
            };
            head.joint = Some(Joint { x: jx, y: jy, width });
            let shapes = vec![own, wire, shaft, Piece::Figure(head)];
            let pixmap = painted(&of(shapes, scale), None);
            let middle = |at: f32, from: f32, to: f32| {
                let pixels = across(&pixmap, at * scale, !down);
                let (mut sum, mut all) = (0.0, 0.0);
                for (step, color) in pixels.iter().enumerate() {
                    let place = step as f32 + 0.5;
                    if place > from * scale && place < to * scale {
                        let ink = f32::from(color.a) / 255.0;
                        sum += ink * place;
                        all += ink;
                    }
                }
                sum / all
            };
            let (above, under) = (y + 12.0, low + 10.0);
            let line = middle(x + 10.0, above, under);
            let point = middle(x + 32.0, above, under);
            // tiny-skia smooths an edge by quarters of a pixel: each of
            // the two is an eighth off at most.
            prop_assert!((line - point).abs() < 0.25, "a head {} off", line - point);
            let least = |row: f32, from: f32, to: f32| {
                let pixels = across(&pixmap, row, down);
                // The start of a line can move by half a pixel.
                let (from, to) = ((from * scale) as usize + 2, (to * scale) as usize);
                pixels[from..to].iter().map(|color| color.a).min().unwrap()
            };
            // An end and a head that meet inside a pixel leave a
            // quarter of it at most.
            prop_assert!(least(line, x, x + 33.0) > 185, "the page behind a head");
            // The side of a box and the end of a line are set by one
            // rule, up to what a width has past a whole pixel.
            let wire = middle(x + 35.0, y - 8.0, y + 8.0);
            prop_assert!(least(wire, x + 20.0, x + 60.0) > 110, "the page beside a box");
        });
    }
}
