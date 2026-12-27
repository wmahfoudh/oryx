//! The painter of a diagram's figures, and the picture of one diagram
//! alone.
//!
//! A figure has a geometry in the units of its drawing and names a part
//! of the diagram. The painter scales it to the page and takes its
//! color from the palette of the open theme. The labels are text: the
//! page paints them as runs.

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, StrokeDash, Transform};

use oryx_mermaid::{Outline, Seg};

use crate::doc::model::Document;
use crate::layout::diagram::{dash, paintable, Diagram};
use crate::layout::{LayoutDoc, TextRun, ViewConfig};
use crate::style::diagram::Palette;
use crate::style::fonts::FontStore;
use crate::style::theme::Theme;

/// The room around a diagram in its picture, in pixels.
const MARGIN: f32 = 16.0;

/// Paints the figures of a diagram, the diagram's top left corner at
/// (`x`, `y`) of the pixmap.
pub fn figures(pixmap: &mut Pixmap, diagram: &Diagram, palette: &Palette, x: f32, y: f32) {
    let transform = Transform::from_scale(diagram.scale, diagram.scale).post_translate(x, y);
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    for figure in &diagram.figures {
        if !paintable(&figure.outline) {
            continue;
        }
        let Some(path) = outline(&figure.outline) else {
            continue;
        };
        if let Some(ink) = figure.fill {
            let color = palette.ink(ink);
            paint.set_color_rgba8(color.r, color.g, color.b, color.a);
            pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
        }
        if let Some(line) = figure.line {
            let color = palette.line(line.ink);
            paint.set_color_rgba8(color.r, color.g, color.b, color.a);
            let stroke = Stroke {
                width: diagram.line_width(&line),
                dash: dash(&line).and_then(|[dash, gap]| StrokeDash::new(vec![dash, gap], 0.0)),
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, transform, None);
        }
    }
}

/// The path of an outline, in the units of the drawing. None for an
/// outline the path builder refuses.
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
            // The corners of the page's boxes (`rect_path`).
            let mut pb = PathBuilder::new();
            pb.move_to(x + r, y);
            pb.line_to(x + width - r, y);
            pb.quad_to(x + width, y, x + width, y + r);
            pb.line_to(x + width, y + height - r);
            pb.quad_to(x + width, y + height, x + width - r, y + height);
            pb.line_to(x + r, y + height);
            pb.quad_to(x, y + height, x, y + height - r);
            pb.line_to(x, y + r);
            pb.quad_to(x, y, x + r, y);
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

/// The picture of one diagram alone, on the color of the theme's page
/// with a margin around it: what a sheet shows of a look. `caption` is
/// a line under the diagram in the page's text color, and can be
/// empty. The labels are painted as the page paints its runs. None
/// when the picture has no room in memory.
pub fn picture(
    diagram: &Diagram,
    palette: &Palette,
    theme: &Theme,
    fonts: &mut FontStore,
    cfg: &ViewConfig,
    caption: &str,
) -> Option<Pixmap> {
    let mut out = LayoutDoc::default();
    diagram.emit_labels(palette, cfg, MARGIN, f64::from(MARGIN), 0, &mut out);
    let mut height = diagram.height + 2.0 * MARGIN;
    if !caption.is_empty() {
        let size = cfg.body_size * cfg.zoom;
        let row = cfg.measures.row(size);
        let text = out.side_ref(caption);
        let family = out.family_id(&cfg.body_family);
        out.runs.push(TextRun {
            text,
            x: MARGIN,
            y: f64::from(height - MARGIN),
            baseline: f64::from(height - MARGIN + 0.75 * row),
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
        });
        height += row;
    }
    let width = (diagram.width + 2.0 * MARGIN).ceil().max(1.0) as u32;
    let mut pixmap = Pixmap::new(width, height.ceil().max(1.0) as u32)?;
    let ground = theme.surface.background;
    pixmap.fill(tiny_skia::Color::from_rgba8(
        ground.r, ground.g, ground.b, 255,
    ));
    figures(&mut pixmap, diagram, palette, MARGIN, MARGIN);
    let mut paint = Paint {
        anti_alias: false,
        ..Paint::default()
    };
    for rect in &out.rects {
        paint.set_color_rgba8(rect.color.r, rect.color.g, rect.color.b, rect.color.a);
        if let Some(whole) = Rect::from_xywh(rect.x, rect.y as f32, rect.width, rect.height as f32)
        {
            pixmap.fill_rect(whole, &paint, Transform::identity(), None);
        }
    }
    let doc = Document::default();
    for run in &out.runs {
        super::band::draw_run(
            &mut pixmap,
            fonts,
            run,
            out.run_text(&doc, run),
            out.run_family(run),
            cfg.measures.row(run.size),
            0.0,
        );
    }
    Some(pixmap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::diagram::layout;
    use crate::style::diagram::Table;
    use crate::style::theme::Rgba;
    use oryx_mermaid::{Ink, Kind};

    fn part(name: &str) -> Ink {
        let part = Kind::Pie.parts().iter().position(|p| *p == name).unwrap();
        Ink {
            part: part as u16,
            author: None,
        }
    }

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

    #[test]
    fn a_pie_is_painted_in_the_colors_of_its_parts() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let theme = Theme::default_dark();
        // Two halves: the first slice is the right one, the second the
        // left one. The pie has a radius of 185 units and a margin of
        // 40 in its drawing.
        let diagram = layout(&mut fonts, &cfg, "pie\n\"A\" : 1\n\"B\" : 1\n", 4_000.0).unwrap();
        let palette = Table::shipped().palette(diagram.kind, &theme);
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
            at(225.0 + 60.0, 225.0 - 60.0),
            opaque(palette.ink(part("slice-1")))
        );
        assert_eq!(
            at(225.0 - 60.0, 225.0 - 60.0),
            opaque(palette.ink(part("slice-2")))
        );
        assert_eq!(at(10.0, 10.0), theme.surface.background);
        // The line between the two halves, down the middle of the pie.
        let line = opaque(palette.ink(part("slice-line")));
        let middle = (
            MARGIN + 223.0 * diagram.scale,
            MARGIN + 100.0 * diagram.scale,
            4.0 * diagram.scale,
            1.0,
        );
        assert!(count(&pixmap, middle, line) >= 1);
        // The swatch of the second row of the legend, at the right of
        // the pie, and a label's ink.
        assert_eq!(at(425.0, 236.0), opaque(palette.ink(part("slice-2"))));
        let label = &diagram.labels[0];
        let ink = (
            MARGIN + label.x,
            MARGIN + label.baseline - label.ascent,
            label.width,
            label.ascent + label.descent,
        );
        assert!(count(&pixmap, ink, palette.text(label.ink)) > 5);
    }

    #[test]
    fn a_caption_makes_the_picture_a_row_taller() {
        let mut fonts = FontStore::new();
        let cfg = ViewConfig::default();
        let theme = Theme::default_dark();
        let diagram = layout(&mut fonts, &cfg, "pie\n\"A\" : 1\n", 4_000.0).unwrap();
        let palette = Table::shipped().palette(diagram.kind, &theme);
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
        use oryx_mermaid::{Figure, Line};
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme);
        let red = Ink {
            author: Some([255, 0, 0, 255]),
            ..part("outline")
        };
        let blue = Ink {
            author: Some([0, 0, 255, 255]),
            ..part("outline")
        };
        let diagram = Diagram {
            kind: Kind::Pie,
            width: 200.0,
            height: 100.0,
            scale: 2.0,
            figures: vec![
                Figure {
                    outline: Outline::Rect {
                        x: 5.0,
                        y: 5.0,
                        width: 30.0,
                        height: 20.0,
                        radius: 6.0,
                    },
                    fill: Some(red),
                    line: None,
                },
                Figure {
                    outline: Outline::Ellipse {
                        cx: 70.0,
                        cy: 15.0,
                        rx: 20.0,
                        ry: 10.0,
                    },
                    fill: Some(blue),
                    line: None,
                },
                Figure {
                    outline: Outline::Path(vec![
                        Seg::Move { x: 5.0, y: 40.0 },
                        Seg::Line { x: 95.0, y: 40.0 },
                    ]),
                    fill: None,
                    line: Some(Line {
                        ink: red,
                        width: 2.0,
                        dash: Some([10.0, 10.0]),
                    }),
                },
            ],
            labels: Vec::new(),
        };
        let mut pixmap = Pixmap::new(200, 100).unwrap();
        figures(&mut pixmap, &diagram, &palette, 0.0, 0.0);
        let red = Rgba {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        let blue = Rgba {
            r: 0,
            g: 0,
            b: 255,
            a: 255,
        };
        let clear = Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        };
        // The middle of the box is filled, its rounded corner is not.
        assert_eq!(pixel(&pixmap, 40.0, 30.0), red);
        assert_eq!(pixel(&pixmap, 11.0, 11.0), clear);
        // The ellipse: its middle, and a corner of its box.
        assert_eq!(pixel(&pixmap, 140.0, 30.0), blue);
        assert_eq!(pixel(&pixmap, 102.0, 12.0), clear);
        // The dashed line, 4 px thick: a dash, then a gap.
        assert_eq!(pixel(&pixmap, 20.0, 80.0), red);
        assert_eq!(pixel(&pixmap, 40.0, 80.0), clear);
        assert_eq!(pixel(&pixmap, 60.0, 80.0), red);
    }

    #[test]
    fn the_opacity_of_a_line_is_a_mix_with_the_page() {
        use oryx_mermaid::{Figure, Line};
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme);
        let blue = Ink {
            author: Some([0, 0, 255, 255]),
            ..part("outline")
        };
        let faint = Ink {
            author: Some([255, 0, 0, 128]),
            ..part("outline")
        };
        // A line at half opacity across a blue box.
        let diagram = Diagram {
            kind: Kind::Pie,
            width: 100.0,
            height: 100.0,
            scale: 1.0,
            figures: vec![
                Figure {
                    outline: Outline::Rect {
                        x: 10.0,
                        y: 10.0,
                        width: 80.0,
                        height: 80.0,
                        radius: 0.0,
                    },
                    fill: Some(blue),
                    line: None,
                },
                Figure {
                    outline: Outline::Path(vec![
                        Seg::Move { x: 0.0, y: 50.0 },
                        Seg::Line { x: 100.0, y: 50.0 },
                    ]),
                    fill: None,
                    line: Some(Line {
                        ink: faint,
                        width: 6.0,
                        dash: None,
                    }),
                },
            ],
            labels: Vec::new(),
        };
        let mut pixmap = Pixmap::new(100, 100).unwrap();
        figures(&mut pixmap, &diagram, &palette, 0.0, 0.0);
        // On the box as beside it, the line has the color the PDF
        // writes: no blue shows through.
        let mixed = palette.line(faint);
        assert_eq!(mixed.a, 255);
        assert_eq!(pixel(&pixmap, 50.0, 50.0), mixed);
        assert_eq!(pixel(&pixmap, 4.0, 50.0), mixed);
    }

    #[test]
    fn a_line_is_a_pixel_wide_at_least_and_a_dash_is_one_a_painter_draws() {
        use oryx_mermaid::Line;
        let line = |width: f32, dash: Option<[f32; 2]>| Line {
            ink: part("outline"),
            width,
            dash,
        };
        let diagram = |scale: f32| Diagram {
            kind: Kind::Pie,
            width: 10.0,
            height: 10.0,
            scale,
            figures: Vec::new(),
            labels: Vec::new(),
        };
        // In the units of the drawing: a line of one unit is two units
        // wide on a diagram at half its size, a pixel on the page.
        assert_eq!(diagram(0.5).line_width(&line(1.0, None)), 2.0);
        assert_eq!(diagram(2.0).line_width(&line(1.0, None)), 1.0);
        assert_eq!(diagram(2.0).line_width(&line(0.1, None)), 0.5);
        assert_eq!(dash(&line(1.0, Some([4.0, 2.0]))), Some([4.0, 2.0]));
        assert_eq!(dash(&line(1.0, Some([0.0, 2.0]))), Some([0.0, 2.0]));
        assert_eq!(dash(&line(1.0, None)), None);
        for wrong in [
            [0.0, 0.0],
            [-1.0, 2.0],
            [2.0, -1.0],
            [f32::NAN, 1.0],
            [f32::INFINITY, 1.0],
        ] {
            assert_eq!(dash(&line(1.0, Some(wrong))), None, "{wrong:?}");
        }
    }
}
