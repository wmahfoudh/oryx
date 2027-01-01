//! The figures of a diagram as the vectors of a PDF page, and the
//! sample of a look as a PDF.
//!
//! This writer and the painter of the page draw one list of shapes by
//! one rule: the order of the drawing, a transform from its units for
//! a figure, the colors of the palette, a fill then its line. A label
//! is text, written as a page writes a run.

use pdf_writer::types::LineCapStyle;
use pdf_writer::{Chunk, Content, Filter, Name, Ref};

use oryx_mermaid::{Figure, Outline, Seg};

use super::{
    alpha_name, deflate, device_y, draw_rect, finish, set_fill, set_stroke, Builder, Embedded, Job,
    PageContent,
};
use crate::doc::model::Document;
use crate::export::{ExportSettings, PageGeometry};
use crate::layout::diagram::{layout, paintable, Diagram, Shown, KAPPA, MITER};
use crate::layout::metrics::Measures;
use crate::layout::{DecoRect, DocY, LayoutDoc, TextRun, ViewConfig};
use crate::style::diagram::{Palette, Table};
use crate::style::fonts::{FontStore, Reading};
use crate::style::theme::Theme;

/// Writes figures of a diagram in the content of a page, under one
/// transform. The top left corner of the diagram is `x` from the left
/// edge of the sheet and `top` above its bottom edge. The opacity of a
/// fill is a state the page declares, added to `alphas`.
pub(super) fn figures<'a>(
    content: &mut Content,
    diagram: &Diagram,
    figures: impl IntoIterator<Item = &'a Figure>,
    palette: &Palette,
    x: f32,
    top: f32,
    alphas: &mut Vec<u8>,
) {
    content.save_state();
    // The units of the drawing, whose heights grow down the page.
    content.transform([diagram.scale, 0.0, 0.0, -diagram.scale, x, top]);
    // A PDF cuts the point of a corner past 10 widths of its line, and
    // the painter past 4.
    content.set_miter_limit(MITER);
    for figure in figures {
        let fill = figure.fill.and_then(|ink| palette.fill(ink));
        let stroke = figure.line.and_then(|line| diagram.stroke(&line, palette));
        if (fill.is_none() && stroke.is_none()) || !paintable(&figure.outline) {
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
        if let Some(stroke) = stroke {
            set_stroke(content, stroke.color);
            content.set_line_width(stroke.width);
            if stroke.round {
                content.set_line_cap(LineCapStyle::RoundCap);
            }
            if let Some(pattern) = stroke.dash {
                content.set_dash_pattern(pattern, 0.0);
            }
        }
        path(content, &figure.outline);
        match (fill.is_some(), stroke.is_some()) {
            (true, true) => content.fill_nonzero_and_stroke(),
            (true, false) => content.fill_nonzero(),
            _ => content.stroke(),
        };
        content.restore_state();
    }
    content.restore_state();
}

impl Builder {
    /// Writes a diagram on a page whose top is `top`, the diagram's top
    /// left corner at (`x`, `y`) of the layout: the figures and the
    /// labels, in the order of the drawing. A label is text of the PDF.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_diagram(
        &mut self,
        content: &mut Content,
        diagram: &Diagram,
        palette: &Palette,
        measures: &Measures,
        (x, y): (f32, DocY),
        top: DocY,
        geometry: &PageGeometry,
        fonts: &mut FontStore,
        used: &mut Vec<Embedded>,
        images: &mut Vec<(String, Ref)>,
        alphas: &mut Vec<u8>,
    ) {
        let doc = Document::default();
        let mut out = LayoutDoc::default();
        let shown = diagram.shown(palette, measures, (x, y), 0, &mut out);
        let mut rest = shown.as_slice();
        while !rest.is_empty() {
            // The figures up to the next label, under one transform.
            let group: Vec<&Figure> = rest
                .iter()
                .map_while(|shape| match shape {
                    Shown::Figure(figure) => Some(*figure),
                    Shown::Label(..) => None,
                })
                .collect();
            rest = &rest[group.len()..];
            if !group.is_empty() {
                let edge = device_y(y, top, geometry);
                figures(content, diagram, group, palette, x, edge, alphas);
            }
            if let Some((&Shown::Label(label, run), after)) = rest.split_first() {
                rest = after;
                let run = &out.runs[run];
                // A turned label is written under a transform about the
                // start of its baseline: clockwise on the page, whose
                // heights grow downward where the sheet's grow upward.
                let turned = label.turn != 0.0 && label.turn.is_finite();
                if turned {
                    let (sin, cos) = label.turn.to_radians().sin_cos();
                    let (x, y) = (run.x, device_y(run.baseline, top, geometry));
                    content.save_state();
                    content.transform([
                        cos,
                        -sin,
                        sin,
                        cos,
                        x - (cos * x + sin * y),
                        y - (cos * y - sin * x),
                    ]);
                }
                if let Some((under, thick)) = label.underline() {
                    let rect = DecoRect::fill(
                        run.x,
                        run.baseline + DocY::from(under),
                        run.width,
                        DocY::from(thick),
                        run.color,
                    );
                    draw_rect(content, &rect, top, geometry, alphas);
                }
                self.draw_run(
                    content, &doc, &out, run, None, top, geometry, fonts, used, images,
                );
                if turned {
                    content.restore_state();
                }
            }
        }
    }
}

/// The path of an outline, in the units of the drawing. A rounded
/// corner is a quarter of a circle, as the painter's.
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
            let palette = table.palette(diagram.kind, theme, theme.surface.background);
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
    /// export: the sheet in the theme's page color, then the figures
    /// and the labels of the diagram in the order of its drawing, then
    /// the caption.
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
        let size = cfg.body_size * cfg.zoom;
        let row = cfg.measures.row(size);
        let under = DocY::from(self.diagram.height + row / 2.0);
        let text = out.side_ref(self.caption);
        let family = out.family_id(&cfg.body_family);
        let caption = out.runs.len();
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
            reading: Reading::Alone,
            line_rtl: false,
            before: 0,
            after: 0,
        });

        let mut content = Content::new();
        content.save_state();
        set_fill(&mut content, self.theme.surface.background);
        content.rect(0.0, 0.0, geometry.width, geometry.height);
        content.fill_nonzero();
        content.restore_state();

        let mut alphas = Vec::new();
        let mut used = Vec::new();
        let mut images = Vec::new();
        builder.draw_diagram(
            &mut content,
            self.diagram,
            self.palette,
            &cfg.measures,
            (left, 0.0),
            0.0,
            geometry,
            fonts,
            &mut used,
            &mut images,
            &mut alphas,
        );
        builder.draw_run(
            &mut content,
            doc,
            &out,
            &out.runs[caption],
            None,
            0.0,
            geometry,
            fonts,
            &mut used,
            &mut images,
        );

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
    use crate::layout::diagram::{Piece, Text};
    use crate::style::theme::Rgba;
    use lopdf::content::Content as Read;
    use lopdf::{Document as Pdf, Object};
    use oryx_mermaid::{Ink, Joint, Kind, Line};
    use proptest::prelude::*;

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
            family: ViewConfig::default().body_family,
            shapes: figures.into_iter().map(Piece::Figure).collect(),
        }
    }

    /// The operators written for the figures: what is between a
    /// transform of the drawing's units and the end of its state.
    fn figure_ops(ops: &[(String, Vec<f32>)]) -> Vec<(String, Vec<f32>)> {
        let mut inside = Vec::new();
        let mut depth = 0;
        for (op, values) in ops {
            if depth == 0 {
                // The transform of a turned label has no scale.
                if op == "cm" && values[1] == 0.0 && values[0] > 0.0 {
                    depth = 1;
                }
                continue;
            }
            match op.as_str() {
                "q" => depth += 1,
                "Q" => depth -= 1,
                _ => {}
            }
            if depth > 0 {
                inside.push((op.clone(), values.clone()));
            }
        }
        inside
    }

    /// The page of a sample for a diagram made by hand: its operators,
    /// the left edge of the diagram and the sheet.
    fn page_of(diagram: &Diagram) -> (Vec<(String, Vec<f32>)>, f32, PageGeometry) {
        page_with(&mut FontStore::new(), diagram)
    }

    fn page_with(
        fonts: &mut FontStore,
        diagram: &Diagram,
    ) -> (Vec<(String, Vec<f32>)>, f32, PageGeometry) {
        let settings = ExportSettings::default();
        let geometry = PageGeometry::new(settings.page, settings.orientation, settings.body_size);
        let cfg = page_view(&settings);
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(diagram.kind, &theme, theme.surface.background);
        let doc = Document::default();
        let mut builder = Builder::new();
        let page = Page {
            diagram,
            palette: &palette,
            theme: &theme,
            caption: "by hand",
        };
        page.write(&mut builder, &doc, &geometry, &cfg, fonts);
        let job = Job {
            doc: &doc,
            layout: &LayoutDoc::default(),
            theme: &theme,
            geometry: &geometry,
            settings: &settings,
            title: "By hand",
            toc: &[],
        };
        let bytes = finish(builder, &job, fonts)
            .expect("the sample builds")
            .expect("a memory builder answers bytes");
        let ops = first_page(&Pdf::load_mem(&bytes).expect("the PDF reads"));
        let left = centered(diagram, &geometry);
        (ops, left, geometry)
    }

    /// The title of a pie as the layout of a sample gives it, to place
    /// by hand.
    fn title(text: &str) -> Text {
        let mut fonts = FontStore::new();
        let cfg = page_view(&ExportSettings::default());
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

    /// What `figures` writes for a diagram, and the opacities it asks
    /// of the page.
    fn written(diagram: &Diagram) -> (Vec<(String, Vec<f32>)>, Vec<u8>) {
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
        let mut content = Content::new();
        let mut alphas = Vec::new();
        figures(
            &mut content,
            diagram,
            diagram.figures(),
            &palette,
            30.0,
            700.0,
            &mut alphas,
        );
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
        let palette = Table::shipped().palette(diagram.kind, &theme, theme.surface.background);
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
        for label in diagram.labels() {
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
            // Each run of figures between two labels is under one
            // transform: the scale of the diagram, the heights turned
            // down the page, the corner of the diagram.
            let frames: Vec<&Vec<f32>> = ops
                .iter()
                .filter(|(op, _)| op == "cm")
                .map(|(_, values)| values)
                .collect();
            // The slices with their lines, then each swatch.
            assert_eq!(frames.len(), 3);
            for frame in frames {
                assert!(
                    close(frame, &[diagram.scale, 0.0, 0.0, -diagram.scale, left, top]),
                    "{frame:?}"
                );
            }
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
            assert_eq!(starts.len(), diagram.labels().count() + 1);
            assert_eq!(sizes.len(), starts.len());
            for ((start, size), label) in starts.iter().zip(&sizes).zip(diagram.labels()) {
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

    /// A diagram of a page is written at its place. One higher than the
    /// page is reduced with its labels, and its lines stay as wide as a
    /// reader sees them. The line under a refused one is text.
    #[test]
    fn a_diagram_of_a_page_is_written_at_its_place_and_size() {
        use crate::export::paginate::paginate;
        use crate::export::{pdf, Orientation, PageSize};
        let source = format!("Text.\n\n```mermaid\n{PIE}```\n\n```mermaid\npie\n\"A\" : -1\n```\n");
        let doc = crate::doc::markdown::parse(source.as_str());
        let theme = Theme::default_dark();
        // The second sheet has less height for its text than the pie.
        for (orientation, margin, reduced) in [
            (Orientation::Portrait, 11.0, false),
            (Orientation::Landscape, 120.0, true),
        ] {
            let mut fonts = FontStore::new();
            let mut media = crate::doc::images::MediaCache::offline(std::path::PathBuf::from("."));
            let settings = ExportSettings {
                page_numbers: false,
                ..ExportSettings::default()
            };
            let cfg = page_view(&settings);
            let geometry = PageGeometry::new(PageSize::A4, orientation, margin);
            let lay = crate::layout::layout(&doc, &theme, &mut fonts, &mut media, &cfg, 560.0);
            let pages = paginate(&doc, &lay, &geometry);
            let job = Job {
                doc: &doc,
                layout: &lay,
                theme: &theme,
                geometry: &geometry,
                settings: &settings,
                title: "test",
                toc: &[],
            };
            let bytes = pdf::build(&job, &pages, &mut fonts, &mut media).expect("the PDF builds");
            let pdf = Pdf::load_mem(&bytes).unwrap();
            let on = |diagram: bool| {
                let holds = |page: &crate::export::paginate::Page| {
                    let wanted = |image: &&crate::layout::ImagePlace| {
                        image.block().is_some() && image.diagram_block().is_some() == diagram
                    };
                    page.images.iter().find(wanted).cloned()
                };
                let found = pages.iter().enumerate();
                let mut found = found.filter_map(|(at, page)| Some((at, page.top, holds(page)?)));
                found.next().expect("it is on a page")
            };
            let ops_of = |at: usize| ops(&pdf.get_page_content(pdf.page_iter().nth(at).unwrap()));

            let (at, top, place) = on(true);
            let crate::layout::Placed::Diagram { diagram, .. } = &place.what else {
                panic!("a diagram");
            };
            let share = place.width / diagram.width;
            assert_eq!(share < 0.99, reduced, "{share}");
            let edge = device_y(place.y, top, &geometry);
            let page = ops_of(at);
            let scale = diagram.scale * share;
            let frame = [scale, 0.0, 0.0, -scale, place.x, edge];
            let frames = page.iter().filter(|(op, _)| op == "cm");
            assert_eq!(frames.filter(|(_, found)| close(found, &frame)).count(), 3);
            let found = |op: &str| -> Vec<Vec<f32>> {
                let found = page.iter().filter(|(found, _)| found == op);
                found.map(|(_, values)| values.clone()).collect()
            };
            let (starts, sizes) = (found("Tm"), found("Tf"));
            for label in diagram.labels() {
                let start = [place.x + label.x * share, edge - label.baseline * share];
                let seat = starts.iter().position(|found| close(&found[4..], &start));
                let seat = seat.unwrap_or_else(|| panic!("{:?} is at {start:?}", label.text));
                assert!((sizes[seat][0] - label.size * share).abs() < 0.01);
            }

            let (at, top, place) = on(false);
            let crate::layout::Placed::Note { note, .. } = &place.what else {
                panic!("a note");
            };
            let run = &note.text.runs[0];
            let start = [
                place.x + run.x,
                device_y(place.y + run.baseline, top, &geometry),
            ];
            let page = ops_of(at);
            let mut starts = page.iter().filter(|(op, _)| op == "Tm");
            assert!(starts.any(|(_, found)| close(&found[4..], &start)));
        }
    }

    #[test]
    fn a_figure_has_the_color_of_its_part() {
        let (bytes, _, palette, _) = one_pie(11.0);
        let ops = first_page(&Pdf::load_mem(&bytes).unwrap());
        let figures = figure_ops(&ops);
        let fills: Vec<&Vec<f32>> = figures
            .iter()
            .filter(|(op, _)| op == "rg")
            .map(|(_, values)| values)
            .collect();
        assert_eq!(fills.len(), 4);
        // The two slices, then their swatches in the legend.
        for (fill, name) in fills
            .iter()
            .zip(["slice-1", "slice-2", "slice-1", "slice-2"])
        {
            assert!(
                close(fill, &rgb(palette.fill(part(name)).unwrap())),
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
            assert!(close(line, &rgb(palette.line(part("slice-line")).unwrap())));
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
                        round: false,
                    }),
                    joint: None,
                },
                // A fill that shows nothing is not written.
                Figure {
                    outline: boxed,
                    fill: Some(author([0, 0, 255, 0])),
                    line: None,
                    joint: None,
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
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
        let line = &ops.iter().find(|(op, _)| op == "RG").unwrap().1;
        assert!(close(line, &rgb(palette.line(faint).unwrap())), "{line:?}");
        assert_ne!(palette.line(faint).unwrap(), palette.fill(faint).unwrap());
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
                    joint: None,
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
                    joint: None,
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
                        round: false,
                    }),
                    joint: None,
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
            round: false,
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
                    joint: None,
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
                    joint: None,
                },
                Figure {
                    outline: Outline::Path(Vec::new()),
                    fill: None,
                    line,
                    joint: None,
                },
                // A path is read from its first move.
                Figure {
                    outline: Outline::Path(vec![Seg::Line { x: 9.0, y: 9.0 }]),
                    fill: None,
                    line,
                    joint: None,
                },
                Figure {
                    outline: Outline::Path(vec![Seg::Move { x: 9.0, y: 9.0 }]),
                    fill: None,
                    line,
                    joint: None,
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
                    joint: None,
                },
            ],
            1.0,
        );
        let (ops, _) = written(&diagram);
        let operators: Vec<&str> = ops.iter().map(|(op, _)| op.as_str()).collect();
        assert_eq!(operators, ["q", "cm", "M", "Q"]);
        // The limit of a sharp corner is the painter's.
        assert_eq!(ops[2].1, [MITER]);
    }

    #[test]
    fn a_line_of_no_width_or_of_no_opacity_is_not_written() {
        let red = author([255, 0, 0, 255]);
        let boxed = || Outline::Rect {
            x: 5.0,
            y: 5.0,
            width: 30.0,
            height: 20.0,
            radius: 0.0,
        };
        let with = |fill: Option<Ink>, ink: Ink, width: f32| Figure {
            outline: boxed(),
            fill,
            line: Some(Line {
                ink,
                width,
                dash: None,
                round: false,
            }),
            joint: None,
        };
        let diagram = of(
            vec![
                with(None, red, 0.0),
                with(None, Ink { opacity: 0, ..red }, 2.0),
                with(None, author([255, 0, 0, 0]), 2.0),
                // A fill keeps its box, with no line around it.
                with(Some(red), red, 0.0),
            ],
            1.0,
        );
        let (ops, _) = written(&diagram);
        assert_eq!(count(&ops, "re"), 1);
        assert_eq!(count(&ops, "f"), 1);
        assert_eq!(count(&ops, "S") + count(&ops, "B") + count(&ops, "w"), 0);
    }

    #[test]
    fn a_label_is_written_at_its_place_in_the_order_with_its_underline() {
        let blue = author([0, 0, 255, 255]);
        let cover = Piece::Figure(Figure {
            outline: Outline::Rect {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 100.0,
                radius: 0.0,
            },
            fill: Some(blue),
            line: None,
            joint: None,
        });
        let label = Text {
            x: 20.0,
            baseline: 60.0,
            ..title("<u>Under</u>")
        };
        let order = |shapes: Vec<Piece>| {
            let diagram = Diagram {
                shapes,
                ..of(Vec::new(), 1.0)
            };
            let (ops, _, _) = page_of(&diagram);
            // The fill of the box, by its color, and the first text.
            let fill = ops
                .iter()
                .position(|(op, values)| op == "rg" && close(values, &[0.0, 0.0, 1.0]))
                .unwrap();
            let text = ops.iter().position(|(op, _)| op == "BT").unwrap();
            // The sheet and the box are filled with `f`: what is filled
            // between the box and the text is the underline.
            let between = if fill < text {
                ops[fill..text].iter().filter(|(op, _)| op == "f").count()
            } else {
                0
            };
            (fill < text, between)
        };
        // The box, then the label: the box, the underline, the text.
        assert_eq!(
            order(vec![cover.clone(), Piece::Label(label.clone())]),
            (true, 2)
        );
        // The label, then the box, which covers it.
        assert_eq!(order(vec![Piece::Label(label), cover]), (false, 0));
    }

    #[test]
    fn the_ends_of_a_line_and_its_dash_are_those_of_the_painter() {
        let of_line = |dash: Option<[f32; 2]>, round: bool| {
            let figure = Figure {
                outline: Outline::Path(vec![
                    Seg::Move { x: 0.0, y: 10.3 },
                    Seg::Line { x: 90.0, y: 10.3 },
                ]),
                fill: None,
                line: Some(Line {
                    ink: author([255, 0, 0, 255]),
                    width: 2.0,
                    dash,
                    round,
                }),
                joint: None,
            };
            written(&of(vec![figure], 1.0)).0
        };
        let cap = |ops: &[(String, Vec<f32>)]| {
            let found = ops.iter().find(|(op, _)| op == "J");
            found.map(|(_, values)| values[0])
        };
        let dotted = of_line(Some([1.0, 7.0]), true);
        assert_eq!(cap(&dotted), Some(1.0));
        assert_eq!(count(&dotted, "d"), 1);
        assert_eq!(cap(&of_line(None, false)), None);
        // A dash and its gap under a point together are a solid line.
        assert_eq!(count(&of_line(Some([0.0001, 0.0001]), false), "d"), 0);
        // The line is where the drawing has it, not on whole points.
        let (_, at) = dotted.iter().find(|(op, _)| op == "m").unwrap();
        assert!(close(at, &[0.0, 10.3]), "{at:?}");
    }

    #[test]
    fn a_label_of_no_opacity_is_not_written() {
        let texts = |shapes: Vec<Piece>| {
            let diagram = Diagram {
                shapes,
                ..of(Vec::new(), 1.0)
            };
            count(&page_of(&diagram).0, "BT")
        };
        let label = |ink: Ink| {
            Piece::Label(Text {
                x: 20.0,
                baseline: 60.0,
                ink,
                ..title("Under")
            })
        };
        // The caption of the page alone, then with a label.
        let caption = texts(Vec::new());
        let red = author([255, 0, 0, 255]);
        assert_eq!(texts(vec![label(red)]), caption + 1);
        let hidden = vec![
            label(Ink { opacity: 0, ..red }),
            label(author([255, 0, 0, 0])),
        ];
        assert_eq!(texts(hidden), caption);
    }

    #[test]
    fn a_turned_label_is_written_under_a_transform_about_its_start() {
        let label = Text {
            x: 100.0,
            baseline: 80.0,
            turn: -90.0,
            ..title("Turned")
        };
        let diagram = Diagram {
            shapes: vec![Piece::Label(label)],
            ..of(Vec::new(), 1.0)
        };
        let (ops, left, geometry) = page_of(&diagram);
        let (x, y) = (left + 100.0, geometry.height - geometry.margin_y - 80.0);
        // A text that reads upward: what goes right goes up the sheet,
        // and the start of the baseline stays where it is.
        let frame = ops.iter().position(|(op, _)| op == "cm").unwrap();
        assert!(
            close(&ops[frame].1, &[0.0, 1.0, -1.0, 0.0, x + y, y - x]),
            "{:?}",
            ops[frame].1
        );
        assert_eq!(ops[frame - 1].0, "q");
        // The run is written from that start, as a label that is not
        // turned, and the state ends after it.
        let start = ops[frame..]
            .iter()
            .position(|(op, _)| op == "Tm")
            .map(|at| frame + at)
            .unwrap();
        assert!(close(&ops[start].1[4..], &[x, y]), "{:?}", ops[start].1);
        let end = ops[start..].iter().position(|(op, _)| op == "ET").unwrap();
        assert_eq!(ops[start + end + 1].0, "Q");
        // The caption after it is under no transform.
        assert_eq!(count(&ops, "cm"), 1);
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
            "third: Diagram not drawn, line 2: a value cannot be negative: '-1'"
        );
        assert!(sample(&sources, Table::shipped(), &[], &settings, &mut fonts).is_err());
        assert!(sample(&[], Table::shipped(), &themes, &settings, &mut fonts).is_err());
    }

    fn ink() -> impl Strategy<Value = Ink> {
        let color = proptest::option::of(any::<[u8; 4]>());
        let opacity = prop_oneof![3 => Just(u8::MAX), 1 => any::<u8>()];
        let parts = Kind::Pie.parts().len() as u16;
        (0..parts, color, opacity).prop_map(|(part, author, opacity)| Ink {
            part,
            author,
            opacity,
        })
    }

    fn line() -> impl Strategy<Value = Line> {
        let width = prop::sample::select(&[0.0f32, 0.3, 1.0, 1.5, 2.0, 3.0, 12.0][..]);
        let dash = prop::sample::select(
            &[
                None,
                Some([5.0f32, 6.0]),
                Some([1.0, 7.0]),
                Some([0.0, 4.0]),
                Some([0.0, 0.0]),
                Some([0.0001, 0.0001]),
            ][..],
        );
        (ink(), width, dash, any::<bool>()).prop_map(|(ink, width, dash, round)| Line {
            ink,
            width,
            dash,
            round,
        })
    }

    /// A place of a drawing of 200 by 200, or a little outside. Half of
    /// them are on a grid, where sides are level and upright.
    fn place() -> impl Strategy<Value = f32> {
        prop_oneof![
            (-1..12i32).prop_map(|step| step as f32 * 20.3),
            -20.0..220.0f32
        ]
    }

    fn any_outline() -> impl Strategy<Value = Outline> {
        let size = || prop_oneof![1 => Just(0.0f32), 1 => 0.0..1.0f32, 6 => 1.0..150.0f32];
        let seg = prop_oneof![
            1 => (place(), place()).prop_map(|(x, y)| Seg::Move { x, y }),
            5 => (place(), place()).prop_map(|(x, y)| Seg::Line { x, y }),
            3 => [place(), place(), place(), place(), place(), place()]
                .prop_map(|[x1, y1, x2, y2, x, y]| Seg::Cubic { x1, y1, x2, y2, x, y }),
            1 => Just(Seg::Close),
        ];
        prop_oneof![
            (place(), place(), size(), size(), 0.0..40.0f32).prop_map(
                |(x, y, width, height, radius)| Outline::Rect {
                    x,
                    y,
                    width,
                    height,
                    radius
                }
            ),
            (place(), place(), size(), size()).prop_map(|(cx, cy, rx, ry)| Outline::Ellipse {
                cx,
                cy,
                rx,
                ry
            }),
            (place(), place(), prop::collection::vec(seg, 0..8)).prop_map(|(x, y, segs)| {
                let start = std::iter::once(Seg::Move { x, y });
                Outline::Path(start.chain(segs).collect())
            }),
        ]
    }

    /// What the PDF has for a figure, from the drawing: its state, its
    /// colors, its line, the points of its outline and its painting.
    fn written_as(
        diagram: &Diagram,
        figure: &Figure,
        palette: &Palette,
    ) -> Vec<(&'static str, Vec<f32>)> {
        let rgb = |color: Rgba| {
            vec![color.r, color.g, color.b]
                .into_iter()
                .map(|c| f32::from(c) / 255.0)
                .collect()
        };
        let mut wanted: Vec<(&str, Vec<f32>)> = Vec::new();
        let fill = figure.fill.and_then(|ink| palette.fill(ink));
        let stroke = figure.line.and_then(|line| diagram.stroke(&line, palette));
        if let Some(color) = fill {
            if color.a < 255 {
                wanted.push(("gs", Vec::new()));
            }
            wanted.push(("rg", rgb(color)));
        }
        if let Some(stroke) = stroke {
            wanted.push(("RG", rgb(stroke.color)));
            wanted.push(("w", vec![stroke.width]));
            if stroke.round {
                wanted.push(("J", vec![1.0]));
            }
            if let Some([dash, gap]) = stroke.dash {
                wanted.push(("d", vec![dash, gap, 0.0]));
            }
        }
        match &figure.outline {
            &Outline::Rect {
                x,
                y,
                width,
                height,
                radius,
            } => {
                let r = radius.min(width / 2.0).min(height / 2.0);
                let k = r * (1.0 - KAPPA);
                let (right, bottom) = (x + width, y + height);
                if r <= 0.0 {
                    wanted.push(("re", vec![x, y, width, height]));
                } else {
                    wanted.extend([
                        ("m", vec![x + r, y]),
                        ("l", vec![right - r, y]),
                        ("c", vec![right - k, y, right, y + k, right, y + r]),
                        ("l", vec![right, bottom - r]),
                        (
                            "c",
                            vec![right, bottom - k, right - k, bottom, right - r, bottom],
                        ),
                        ("l", vec![x + r, bottom]),
                        ("c", vec![x + k, bottom, x, bottom - k, x, bottom - r]),
                        ("l", vec![x, y + r]),
                        ("c", vec![x, y + k, x + k, y, x + r, y]),
                        ("h", Vec::new()),
                    ]);
                }
            }
            &Outline::Ellipse { cx, cy, rx, ry } => {
                // A quarter of the circle, turned four times.
                wanted.push(("m", vec![cx + rx, cy]));
                for (cos, sin) in [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)] {
                    let quarter = [(1.0, KAPPA), (KAPPA, 1.0), (0.0, 1.0)];
                    let points = quarter.map(|(a, b): (f32, f32)| {
                        [cx + rx * (a * cos - b * sin), cy + ry * (a * sin + b * cos)]
                    });
                    wanted.push(("c", points.concat()));
                }
                wanted.push(("h", Vec::new()));
            }
            Outline::Path(segs) => wanted.extend(segs.iter().map(|seg| match *seg {
                Seg::Move { x, y } => ("m", vec![x, y]),
                Seg::Line { x, y } => ("l", vec![x, y]),
                Seg::Cubic {
                    x1,
                    y1,
                    x2,
                    y2,
                    x,
                    y,
                } => ("c", vec![x1, y1, x2, y2, x, y]),
                Seg::Close => ("h", Vec::new()),
            })),
        }
        wanted.push(match (fill, stroke) {
            (Some(_), Some(_)) => ("B", Vec::new()),
            (Some(_), None) => ("f", Vec::new()),
            _ => ("S", Vec::new()),
        });
        wanted
    }

    /// Random drawings of each shape the interface has: a figure of
    /// each outline, with a fill, a line, both or none, of each dash
    /// and each end, on the end of a line or not, and labels at an
    /// angle, underlined, over a fill. The painter and the PDF writer
    /// take each one. The PDF has each figure where the drawing has it,
    /// with its colors, its line and no state of another figure. In the
    /// picture, what is drawn last is not changed by what was before.
    #[test]
    #[ignore]
    fn fuzz_drawing() {
        let fonts = std::cell::RefCell::new(FontStore::new());
        let texts = vec![title("Under"), title("<u>\u{5e9}\u{5dc} 12</u>")];
        let label = (
            prop::sample::select(texts),
            (place(), place()),
            prop::sample::select(&[0.0f32, -90.0, 90.0, 180.0, 45.0, 30.5][..]),
            ink(),
            proptest::option::of(any::<[u8; 4]>()),
        )
            .prop_map(|(text, (x, baseline), turn, ink, over)| {
                Piece::Label(Text {
                    x,
                    baseline,
                    turn,
                    ink,
                    over,
                    ..text
                })
            });
        let figure = (
            any_outline(),
            proptest::option::of(ink()),
            proptest::option::of(line()),
            proptest::option::weighted(0.2, (place(), place(), 0.3..12.0f32)),
        )
            .prop_map(|(outline, fill, line, joint)| {
                Piece::Figure(Figure {
                    outline,
                    fill,
                    line,
                    joint: joint.map(|(x, y, width)| Joint { x, y, width }),
                })
            });
        let shapes = prop::collection::vec(prop_oneof![4 => figure, 1 => label], 0..8);
        let scale = prop::sample::select(&[0.05f32, 0.5, 1.0, 1.375, 2.2][..]);
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        let theme = Theme::default_dark();
        let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
        let cfg = ViewConfig::default();
        let (green, red) = ([0, 255, 0, 255], [255, 0, 0, 255]);
        proptest!(config, |(
            shapes in shapes,
            scale in scale,
            radius in prop::sample::select(&[0.0f32, 6.0][..]),
        )| {
            let mut fonts = fonts.borrow_mut();
            // The box at the end: 80 by 60, and a line of 4 pixels.
            let last = Figure {
                outline: Outline::Rect {
                    x: 60.0,
                    y: 70.0,
                    width: 80.0,
                    height: 60.0,
                    radius,
                },
                fill: Some(author(green)),
                line: Some(Line {
                    ink: author(red),
                    width: 4.0 / scale,
                    dash: None,
                    round: false,
                }), joint: None,
            };
            let mut diagram = of(Vec::new(), scale);
            diagram.shapes = shapes;
            diagram.shapes.push(Piece::Figure(last));
            let drawn: Vec<&Figure> = diagram
                .figures()
                .filter(|figure| paintable(&figure.outline))
                .filter(|figure| {
                    figure.fill.and_then(|ink| palette.fill(ink)).is_some()
                        || figure
                            .line
                            .and_then(|line| diagram.stroke(&line, &palette))
                            .is_some()
                })
                .collect();

            let side = (200.0 * scale).ceil() as u32;
            let mut pixmap = tiny_skia::Pixmap::new(side, side).expect("a pixmap");
            pixmap.fill(tiny_skia::Color::BLACK);
            crate::paint::diagram::paint(
                &mut pixmap, &mut fonts, &cfg.measures, &diagram, &palette, 0.0, 0.0,
            );
            let at = |x: f32, y: f32| {
                let found = pixmap.pixel((x * scale) as u32, (y * scale) as u32).unwrap();
                [found.red(), found.green(), found.blue(), found.alpha()]
            };
            // At the smallest scale the line covers the box.
            if scale >= 0.5 {
                prop_assert_eq!(at(100.0, 100.0), green);
            }
            for (x, y) in [(100.0, 70.0), (100.0, 130.0), (60.0, 100.0), (140.0, 100.0)] {
                prop_assert_eq!(at(x, y), red, "the side at {}, {}", x, y);
            }

            let (ops, _, _) = page_with(&mut fonts, &diagram);
            let mut depth = 0i32;
            for (op, values) in &ops {
                depth += i32::from(op == "q") - i32::from(op == "Q");
                prop_assert!(depth >= 0, "a state is closed twice");
                prop_assert!(values.iter().all(|v| v.is_finite()), "{} {:?}", op, values);
            }
            prop_assert_eq!(depth, 0, "a state stays open");
            let inside = figure_ops(&ops);
            // Each figure, from the state it opens to its painting.
            let painting = |op: &str| matches!(op, "f" | "S" | "B");
            let ends = (0..inside.len()).filter(|&n| painting(&inside[n].0));
            let written: Vec<&[(String, Vec<f32>)]> = ends
                .map(|end| {
                    let start = inside[..end].iter().rposition(|(op, _)| op == "q").unwrap();
                    &inside[start + 1..=end]
                })
                .collect();
            prop_assert_eq!(written.len(), drawn.len());
            for (own, figure) in written.iter().zip(&drawn) {
                let wanted = written_as(&diagram, figure, &palette);
                prop_assert_eq!(own.len(), wanted.len(), "{:?} for {:?}", own, figure);
                for ((op, values), (name, numbers)) in own.iter().zip(&wanted) {
                    prop_assert!(
                        op == name && close(values, numbers),
                        "{op} {values:?} for {name} {numbers:?} of {figure:?}"
                    );
                }
            }
        });
    }
}
