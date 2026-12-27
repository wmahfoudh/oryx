//! The figures of a diagram as the vectors of a PDF page, and the
//! sample of a look as a PDF.
//!
//! This writer and the painter of the page draw one list of figures by
//! one rule: a transform from the units of the drawing, the colors of
//! the palette, a fill then its line. The labels are text, and a page
//! writes them as its runs.

use pdf_writer::{Chunk, Content, Filter, Name};

use oryx_mermaid::{Outline, Seg};

use super::{
    alpha_name, deflate, device_y, draw_rect, finish, set_fill, set_stroke, Builder, Job,
    PageContent, KAPPA,
};
use crate::doc::model::Document;
use crate::export::{ExportSettings, PageGeometry};
use crate::layout::diagram::{dash, layout, paintable, Diagram};
use crate::layout::metrics::Measures;
use crate::layout::{DocY, LayoutDoc, TextRun, ViewConfig};
use crate::style::diagram::{Palette, Table};
use crate::style::fonts::FontStore;
use crate::style::theme::Theme;

/// Writes the figures of a diagram in the content of a page. The top
/// left corner of the diagram is `x` from the left edge of the sheet
/// and `top` above its bottom edge. The opacity of a fill is a state
/// the page declares, added to `alphas`.
pub(super) fn figures(
    content: &mut Content,
    diagram: &Diagram,
    palette: &Palette,
    x: f32,
    top: f32,
    alphas: &mut Vec<u8>,
) {
    content.save_state();
    // The units of the drawing, whose heights grow down the page.
    content.transform([diagram.scale, 0.0, 0.0, -diagram.scale, x, top]);
    for figure in &diagram.figures {
        let fill = figure
            .fill
            .map(|ink| palette.ink(ink))
            .filter(|color| color.a > 0);
        if (fill.is_none() && figure.line.is_none()) || !paintable(&figure.outline) {
            continue;
        }
        content.save_state();
        if let Some(color) = fill {
            if color.a < 255 {
                if !alphas.contains(&color.a) {
                    alphas.push(color.a);
                }
                content.set_parameters(Name(alpha_name(color.a).as_bytes()));
            }
            set_fill(content, color);
        }
        if let Some(line) = figure.line {
            set_stroke(content, palette.line(line.ink));
            content.set_line_width(diagram.line_width(&line));
            if let Some(pattern) = dash(&line) {
                content.set_dash_pattern(pattern, 0.0);
            }
        }
        path(content, &figure.outline);
        match (fill.is_some(), figure.line.is_some()) {
            (true, true) => content.fill_nonzero_and_stroke(),
            (true, false) => content.fill_nonzero(),
            _ => content.stroke(),
        };
        content.restore_state();
    }
    content.restore_state();
}

/// The path of an outline, in the units of the drawing. A rounded
/// corner is the one of the PDF's boxes (`draw_rect`).
fn path(content: &mut Content, outline: &Outline) {
    match outline {
        &Outline::Rect {
            x,
            y,
            width,
            height,
            radius,
        } => {
            let r = radius.min(width / 2.0).min(height / 2.0);
            if r <= 0.0 {
                content.rect(x, y, width, height);
                return;
            }
            // From a corner to the control points of its curve.
            let k = r * (1.0 - KAPPA);
            let (right, bottom) = (x + width, y + height);
            content.move_to(x + r, y);
            content.line_to(right - r, y);
            content.cubic_to(right - k, y, right, y + k, right, y + r);
            content.line_to(right, bottom - r);
            content.cubic_to(right, bottom - k, right - k, bottom, right - r, bottom);
            content.line_to(x + r, bottom);
            content.cubic_to(x + k, bottom, x, bottom - k, x, bottom - r);
            content.line_to(x, y + r);
            content.cubic_to(x, y + k, x + k, y, x + r, y);
            content.close_path();
        }
        &Outline::Ellipse { cx, cy, rx, ry } => {
            let (kx, ky) = (rx * KAPPA, ry * KAPPA);
            content.move_to(cx + rx, cy);
            content.cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
            content.cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
            content.cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
            content.cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
            content.close_path();
        }
        Outline::Path(segs) => {
            for seg in segs {
                match *seg {
                    Seg::Move { x, y } => content.move_to(x, y),
                    Seg::Line { x, y } => content.line_to(x, y),
                    Seg::Cubic {
                        x1,
                        y1,
                        x2,
                        y2,
                        x,
                        y,
                    } => content.cubic_to(x1, y1, x2, y2, x, y),
                    Seg::Close => content.close_path(),
                };
            }
        }
    }
}

/// The view of a page of the export: its fonts, its sizes and its
/// spacing, as `ExportPass::new` sets them.
fn page_view(settings: &ExportSettings) -> ViewConfig {
    ViewConfig {
        body_family: settings.body_family.clone(),
        code_family: settings.code_family.clone(),
        body_size: settings.body_size,
        code_size: settings.code_size,
        zoom: 1.0,
        print: true,
        measures: Measures::spaced(settings.line_spacing),
        ..ViewConfig::default()
    }
}

/// The left edge of a diagram centered in the column of a page.
fn centered(diagram: &Diagram, geometry: &PageGeometry) -> f32 {
    let column = geometry.width - 2.0 * geometry.margin_x;
    geometry.margin_x + (column - diagram.width).max(0.0) / 2.0
}

/// A PDF that shows a look: a page per source and per theme, on the
/// sheet of the export settings, with their fonts and their sizes. A
/// source is a name and the text of a diagram, a theme a name and its
/// colors. The diagram is at the top of the page, centered in the
/// column and scaled down to it when it is wider, with its name and
/// the theme's under it.
pub fn sample(
    sources: &[(String, String)],
    table: &Table,
    themes: &[(String, Theme)],
    settings: &ExportSettings,
    fonts: &mut FontStore,
) -> Result<Vec<u8>, String> {
    let Some((_, first)) = themes.first() else {
        return Err("a sample needs a theme".to_string());
    };
    if sources.is_empty() {
        return Err("a sample needs a source".to_string());
    }
    let geometry = PageGeometry::new(settings.page, settings.orientation, settings.body_size);
    let cfg = page_view(settings);
    let column = geometry.width - 2.0 * geometry.margin_x;
    let doc = Document::default();
    let mut builder = Builder::new();
    for (name, source) in sources {
        let diagram =
            layout(fonts, &cfg, source, column).map_err(|refused| format!("{name}: {refused}"))?;
        for (theme_name, theme) in themes {
            let palette = table.palette(diagram.kind, theme);
            let caption = format!("{name}, {theme_name}");
            let page = Page {
                diagram: &diagram,
                palette: &palette,
                theme,
                caption: &caption,
            };
            page.write(&mut builder, &doc, &geometry, &cfg, fonts);
        }
    }
    let job = Job {
        doc: &doc,
        layout: &LayoutDoc::default(),
        theme: first,
        geometry: &geometry,
        settings,
        title: "Mermaid diagrams",
        toc: &[],
    };
    let bytes = finish(builder, &job, fonts)?;
    Ok(bytes.expect("a memory builder answers bytes"))
}

/// One page of a sample.
struct Page<'a> {
    diagram: &'a Diagram,
    palette: &'a Palette,
    theme: &'a Theme,
    caption: &'a str,
}

impl Page<'_> {
    /// Writes the page as `Builder::add_page_shaped` writes one of an
    /// export: the sheet in the theme's page color, the figures, then
    /// the text.
    fn write(
        &self,
        builder: &mut Builder,
        doc: &Document,
        geometry: &PageGeometry,
        cfg: &ViewConfig,
        fonts: &mut FontStore,
    ) {
        let left = centered(self.diagram, geometry);
        let mut out = LayoutDoc::default();
        self.diagram
            .emit_labels(self.palette, cfg, left, 0.0, 0, &mut out);
        let size = cfg.body_size * cfg.zoom;
        let row = cfg.measures.row(size);
        let under = DocY::from(self.diagram.height + row / 2.0);
        let text = out.side_ref(self.caption);
        let family = out.family_id(&cfg.body_family);
        out.runs.push(TextRun {
            text,
            x: geometry.margin_x,
            y: under,
            baseline: under + DocY::from(0.75 * row),
            width: 0.0,
            size,
            rise: 0.0,
            line_height: row,
            family,
            weight: 400,
            italic: false,
            color: self.theme.surface.foreground,
            block: 0,
            span: usize::MAX,
        });

        let mut content = Content::new();
        content.save_state();
        set_fill(&mut content, self.theme.surface.background);
        content.rect(0.0, 0.0, geometry.width, geometry.height);
        content.fill_nonzero();
        content.restore_state();

        let mut alphas = Vec::new();
        figures(
            &mut content,
            self.diagram,
            self.palette,
            left,
            device_y(0.0, 0.0, geometry),
            &mut alphas,
        );
        for rect in &out.rects {
            draw_rect(&mut content, rect, 0.0, geometry, &mut alphas);
        }
        let mut used = Vec::new();
        let mut images = Vec::new();
        for run in &out.runs {
            builder.draw_run(
                &mut content,
                doc,
                &out,
                run,
                None,
                0.0,
                geometry,
                fonts,
                &mut used,
                &mut images,
            );
        }

        let id = builder.alloc.next();
        let mut chunk = Chunk::new();
        chunk
            .stream(id, &deflate(&content.finish()))
            .filter(Filter::FlateDecode);
        builder.sink.object(id, &chunk);
        builder.contents.push(PageContent {
            id,
            top: 0.0,
            faces: used,
            alphas,
            images,
            links: Vec::new(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::theme::Rgba;
    use lopdf::content::Content as Read;
    use lopdf::{Document as Pdf, Object};
    use oryx_mermaid::{Figure, Ink, Kind, Line};

    const PIE: &str = "pie title Time of a key press\n\"Layout\" : 42\n\"Paint\" : 28\n";

    /// The operators of a content with their numbers, an array's
    /// numbers among them.
    fn ops(content: &[u8]) -> Vec<(String, Vec<f32>)> {
        fn numbers(object: &Object, out: &mut Vec<f32>) {
            match object {
                Object::Array(items) => items.iter().for_each(|item| numbers(item, out)),
                other => out.extend(other.as_float().ok()),
            }
        }
        Read::decode(content)
            .expect("the content reads")
            .operations
            .into_iter()
            .map(|op| {
                let mut values = Vec::new();
                op.operands.iter().for_each(|o| numbers(o, &mut values));
                (op.operator, values)
            })
            .collect()
    }

    fn count(ops: &[(String, Vec<f32>)], operator: &str) -> usize {
        ops.iter().filter(|(op, _)| op == operator).count()
    }

    fn part(name: &str) -> Ink {
        let part = Kind::Pie.parts().iter().position(|p| *p == name).unwrap();
        Ink {
            part: part as u16,
            author: None,
        }
    }

    fn author(color: [u8; 4]) -> Ink {
        Ink {
            author: Some(color),
            ..part("outline")
        }
    }

    fn rgb(color: Rgba) -> Vec<f32> {
        vec![
            f32::from(color.r) / 255.0,
            f32::from(color.g) / 255.0,
            f32::from(color.b) / 255.0,
        ]
    }

    fn close(found: &[f32], wanted: &[f32]) -> bool {
        found.len() == wanted.len() && found.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 0.01)
    }

    /// A diagram of figures alone, at a scale.
    fn of(figures: Vec<Figure>, scale: f32) -> Diagram {
        Diagram {
            kind: Kind::Pie,
            width: 200.0,
            height: 100.0,
            scale,
            figures,
            labels: Vec::new(),
        }
    }

    /// What `figures` writes for a diagram, and the opacities it asks
    /// of the page.
    fn written(diagram: &Diagram) -> (Vec<(String, Vec<f32>)>, Vec<u8>) {
        let palette = Table::shipped().palette(Kind::Pie, &Theme::default_dark());
        let mut content = Content::new();
        let mut alphas = Vec::new();
        figures(&mut content, diagram, &palette, 30.0, 700.0, &mut alphas);
        (ops(&content.finish()), alphas)
    }

    /// The sample of one pie in one theme at a text size, the pie as
    /// the sample lays it out, its palette and the sheet. At 11 pt the
    /// pie is narrower than the column of the sheet, at 16 pt wider.
    fn one_pie(body_size: f32) -> (Vec<u8>, Diagram, Palette, PageGeometry) {
        let mut fonts = FontStore::new();
        let settings = ExportSettings {
            body_size,
            ..ExportSettings::default()
        };
        let theme = Theme::default_dark();
        let bytes = sample(
            &[("pie".to_string(), PIE.to_string())],
            Table::shipped(),
            &[("dark".to_string(), theme.clone())],
            &settings,
            &mut fonts,
        )
        .expect("the sample builds");
        let geometry = PageGeometry::new(settings.page, settings.orientation, settings.body_size);
        let column = geometry.width - 2.0 * geometry.margin_x;
        let diagram = layout(&mut fonts, &page_view(&settings), PIE, column).unwrap();
        let palette = Table::shipped().palette(diagram.kind, &theme);
        (bytes, diagram, palette, geometry)
    }

    fn first_page(pdf: &Pdf) -> Vec<(String, Vec<f32>)> {
        let page = *pdf.get_pages().get(&1).expect("a first page");
        ops(&pdf.get_page_content(page))
    }

    #[test]
    fn a_pie_is_paths_and_text_in_a_pdf() {
        let (bytes, diagram, _, _) = one_pie(11.0);
        let pdf = Pdf::load_mem(&bytes).expect("the PDF reads");
        assert_eq!(pdf.get_pages().len(), 1);
        // No picture: the pie is drawn, and its text is text.
        let pictures = pdf
            .objects
            .values()
            .filter(|object| {
                object.as_stream().is_ok_and(|stream| {
                    stream
                        .dict
                        .get(b"Subtype")
                        .and_then(|s| s.as_name())
                        .is_ok_and(|name| name == b"Image")
                })
            })
            .count();
        assert_eq!(pictures, 0);
        let ops = first_page(&pdf);
        assert_eq!(count(&ops, "Do"), 0);
        // Two slices and the circle around them are curves. The sheet,
        // the two slices and the two swatches are filled, and the
        // spokes and the circle are lines.
        assert!(count(&ops, "c") >= 8, "{} curves", count(&ops, "c"));
        assert_eq!(count(&ops, "f"), 5);
        assert_eq!(count(&ops, "S"), 2);
        let text = pdf.extract_text(&[1]).expect("the text is read");
        for label in &diagram.labels {
            assert!(text.contains(&label.text), "{:?} in {text:?}", label.text);
        }
        assert!(text.contains("pie, dark"), "{text:?}");
    }

    #[test]
    fn the_figures_and_the_labels_are_in_one_frame() {
        for body_size in [11.0, 16.0] {
            let (bytes, diagram, _, geometry) = one_pie(body_size);
            let ops = first_page(&Pdf::load_mem(&bytes).unwrap());
            let left = centered(&diagram, &geometry);
            let top = geometry.height - geometry.margin_y;
            let unit = body_size * 0.875 / oryx_mermaid::TEXT_SIZE;
            if body_size == 11.0 {
                // Narrower than the column: centered, at its own size.
                assert!(left > geometry.margin_x + 1.0, "{left}");
                assert!((diagram.scale - unit).abs() < 0.0001);
            } else {
                // Wider: scaled down to the column, from its left edge.
                assert_eq!(left, geometry.margin_x);
                assert!(diagram.scale < unit, "{}", diagram.scale);
            }
            // One transform for the figures: the scale of the diagram,
            // the heights turned down the page, the corner of the
            // diagram.
            let frames: Vec<&Vec<f32>> = ops
                .iter()
                .filter(|(op, _)| op == "cm")
                .map(|(_, values)| values)
                .collect();
            assert_eq!(frames.len(), 1);
            assert!(
                close(
                    frames[0],
                    &[diagram.scale, 0.0, 0.0, -diagram.scale, left, top]
                ),
                "{:?}",
                frames[0]
            );
            // Each label starts where the layout put it from that
            // corner, at its size, and the caption follows them.
            let starts: Vec<&Vec<f32>> = ops
                .iter()
                .filter(|(op, _)| op == "Tm")
                .map(|(_, values)| values)
                .collect();
            let sizes: Vec<f32> = ops
                .iter()
                .filter(|(op, _)| op == "Tf")
                .map(|(_, values)| values[0])
                .collect();
            assert_eq!(starts.len(), diagram.labels.len() + 1);
            assert_eq!(sizes.len(), starts.len());
            for ((start, size), label) in starts.iter().zip(&sizes).zip(&diagram.labels) {
                assert!(
                    close(&start[4..], &[left + label.x, top - label.baseline]),
                    "{:?} at {:?}",
                    label.text,
                    &start[4..]
                );
                assert!(
                    (size - label.size).abs() < 0.01,
                    "{size} for {}",
                    label.size
                );
            }
        }
    }

    #[test]
    fn a_figure_has_the_color_of_its_part() {
        let (bytes, _, palette, _) = one_pie(11.0);
        let ops = first_page(&Pdf::load_mem(&bytes).unwrap());
        let frame = ops.iter().position(|(op, _)| op == "cm").unwrap();
        let fills: Vec<&Vec<f32>> = ops[frame..]
            .iter()
            .filter(|(op, _)| op == "rg")
            .map(|(_, values)| values)
            .collect();
        // The two slices, then their swatches in the legend.
        for (fill, name) in fills
            .iter()
            .zip(["slice-1", "slice-2", "slice-1", "slice-2"])
        {
            assert!(
                close(fill, &rgb(palette.ink(part(name)))),
                "{name}: {fill:?}"
            );
        }
        let lines: Vec<&Vec<f32>> = ops
            .iter()
            .filter(|(op, _)| op == "RG")
            .map(|(_, values)| values)
            .collect();
        assert_eq!(lines.len(), 2);
        for line in lines {
            assert!(close(line, &rgb(palette.line(part("slice-line")))));
        }
        // A line of one unit of the drawing, a point at least.
        let widths: Vec<f32> = ops
            .iter()
            .filter(|(op, _)| op == "w")
            .map(|(_, values)| values[0])
            .collect();
        assert_eq!(widths.len(), 2);
    }

    #[test]
    fn the_opacity_of_a_fill_is_a_state_of_the_page_and_a_line_has_none() {
        let boxed = Outline::Rect {
            x: 5.0,
            y: 5.0,
            width: 30.0,
            height: 20.0,
            radius: 0.0,
        };
        let faint = author([255, 0, 0, 128]);
        let diagram = of(
            vec![
                Figure {
                    outline: boxed.clone(),
                    fill: Some(faint),
                    line: Some(Line {
                        ink: faint,
                        width: 2.0,
                        dash: None,
                    }),
                },
                // A fill that shows nothing is not written.
                Figure {
                    outline: boxed,
                    fill: Some(author([0, 0, 255, 0])),
                    line: None,
                },
            ],
            1.0,
        );
        let (ops, alphas) = written(&diagram);
        assert_eq!(alphas, [128]);
        assert_eq!(count(&ops, "gs"), 1);
        // The box once, filled and outlined.
        assert_eq!(count(&ops, "re"), 1);
        assert_eq!(count(&ops, "B"), 1);
        assert_eq!(count(&ops, "f") + count(&ops, "S"), 0);
        let fill = &ops.iter().find(|(op, _)| op == "rg").unwrap().1;
        assert!(close(fill, &[1.0, 0.0, 0.0]));
        // The line is the red mixed with the page, as the painter's.
        let palette = Table::shipped().palette(Kind::Pie, &Theme::default_dark());
        let line = &ops.iter().find(|(op, _)| op == "RG").unwrap().1;
        assert!(close(line, &rgb(palette.line(faint))), "{line:?}");
        assert_ne!(palette.line(faint), palette.ink(faint));
    }

    #[test]
    fn a_rounded_box_an_ellipse_and_a_dashed_path_are_written() {
        let red = author([255, 0, 0, 255]);
        let diagram = of(
            vec![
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
                    fill: Some(red),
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
                        width: 1.0,
                        dash: Some([10.0, 4.0]),
                    }),
                },
            ],
            0.5,
        );
        let (ops, alphas) = written(&diagram);
        assert!(alphas.is_empty());
        assert_eq!(ops[0].0, "q");
        assert_eq!(
            ops[1],
            ("cm".to_string(), vec![0.5, 0.0, 0.0, -0.5, 30.0, 700.0])
        );
        // Four corners and four quarters of an ellipse.
        assert_eq!(count(&ops, "c"), 8);
        assert_eq!(count(&ops, "h"), 2);
        assert_eq!(count(&ops, "f"), 2);
        // The box starts after its first corner and ends on it.
        let start = &ops.iter().find(|(op, _)| op == "m").unwrap().1;
        assert_eq!(start, &[11.0, 5.0]);
        // The ellipse passes through its four ends.
        let ends: Vec<&[f32]> = ops
            .iter()
            .filter(|(op, _)| op == "c")
            .skip(4)
            .map(|(_, values)| &values[4..])
            .collect();
        assert_eq!(
            ends,
            [[70.0, 25.0], [50.0, 15.0], [70.0, 5.0], [90.0, 15.0]]
        );
        // The line: a point wide on a diagram at half its size, with
        // its dash.
        assert_eq!(count(&ops, "S"), 1);
        let width = &ops.iter().find(|(op, _)| op == "w").unwrap().1;
        assert_eq!(width, &[2.0]);
        let dashes = &ops.iter().find(|(op, _)| op == "d").unwrap().1;
        assert_eq!(dashes, &[10.0, 4.0, 0.0]);
        assert_eq!(ops.last().unwrap().0, "Q");
    }

    #[test]
    fn a_figure_with_nothing_to_paint_writes_nothing() {
        let red = author([255, 0, 0, 255]);
        let line = Some(Line {
            ink: red,
            width: 1.0,
            dash: None,
        });
        let diagram = of(
            vec![
                Figure {
                    outline: Outline::Rect {
                        x: 5.0,
                        y: 5.0,
                        width: 0.0,
                        height: 20.0,
                        radius: 0.0,
                    },
                    fill: Some(red),
                    line,
                },
                Figure {
                    outline: Outline::Ellipse {
                        cx: 5.0,
                        cy: 5.0,
                        rx: 3.0,
                        ry: 0.0,
                    },
                    fill: Some(red),
                    line,
                },
                Figure {
                    outline: Outline::Path(Vec::new()),
                    fill: None,
                    line,
                },
                // A path is read from its first move.
                Figure {
                    outline: Outline::Path(vec![Seg::Line { x: 9.0, y: 9.0 }]),
                    fill: None,
                    line,
                },
                Figure {
                    outline: Outline::Path(vec![Seg::Move { x: 9.0, y: 9.0 }]),
                    fill: None,
                    line,
                },
                // A figure with no fill and no line.
                Figure {
                    outline: Outline::Ellipse {
                        cx: 5.0,
                        cy: 5.0,
                        rx: 3.0,
                        ry: 3.0,
                    },
                    fill: None,
                    line: None,
                },
            ],
            1.0,
        );
        let (ops, _) = written(&diagram);
        let operators: Vec<&str> = ops.iter().map(|(op, _)| op.as_str()).collect();
        assert_eq!(operators, ["q", "cm", "Q"]);
    }

    #[test]
    fn a_sample_has_a_page_per_source_and_per_theme() {
        let mut fonts = FontStore::new();
        let settings = ExportSettings::default();
        let dark = Theme::default_dark();
        let mut light = dark.clone();
        light.surface.background = Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        light.surface.foreground = Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let sources = [
            ("first".to_string(), PIE.to_string()),
            ("second".to_string(), "pie\n\"A\" : 1\n".to_string()),
        ];
        let themes = [("dark".to_string(), dark), ("light".to_string(), light)];
        let bytes = sample(&sources, Table::shipped(), &themes, &settings, &mut fonts).unwrap();
        let pdf = Pdf::load_mem(&bytes).unwrap();
        assert_eq!(pdf.get_pages().len(), 4);
        // The sheet of each page is in the page color of its theme.
        let grounds: Vec<Vec<f32>> = pdf
            .page_iter()
            .map(|page| {
                let ops = ops(&pdf.get_page_content(page));
                ops.iter().find(|(op, _)| op == "rg").unwrap().1.clone()
            })
            .collect();
        assert!(close(&grounds[1], &[1.0, 1.0, 1.0]));
        assert_eq!(grounds[0], grounds[2]);
        assert_ne!(grounds[0], grounds[1]);
        assert!(pdf.extract_text(&[4]).unwrap().contains("second, light"));

        // A source that is not drawn gives no sample, and says which.
        let wrong = [("third".to_string(), "pie\n\"A\" : -1\n".to_string())];
        let refused = sample(&wrong, Table::shipped(), &themes, &settings, &mut fonts);
        assert_eq!(
            refused.unwrap_err(),
            "third: line 2: pie slice value must be non-negative: '-1'"
        );
        assert!(sample(&sources, Table::shipped(), &[], &settings, &mut fonts).is_err());
        assert!(sample(&[], Table::shipped(), &themes, &settings, &mut fonts).is_err());
    }
}
