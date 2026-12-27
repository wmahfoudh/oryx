//! The layout of a pie chart.
//!
//! The sizes are Mermaid's: a pie of radius 185 with a margin of 40, a
//! title of 25 above it, and a legend of the labels beside it. The
//! widths are the host's: the legend and the title take the room their
//! text measures, and the drawing grows around them.

use std::f64::consts::{FRAC_PI_2, TAU};

use crate::error::Error;
use crate::label::line_height;
use crate::limits::Limits;
use crate::measure::Measure;
use crate::parse::{PieDiagram, PieEntry};
use crate::shape::{circle, rect, Anchor, Canvas, Drawing, Path};
use crate::Kind;

/// The parts of a pie. A slice takes its color by its place in the
/// source, and the thirteenth slice has the color of the first.
pub(crate) const PARTS: &[&str] = &[
    "title",
    "slice-1",
    "slice-2",
    "slice-3",
    "slice-4",
    "slice-5",
    "slice-6",
    "slice-7",
    "slice-8",
    "slice-9",
    "slice-10",
    "slice-11",
    "slice-12",
    "slice-line",
    "slice-text",
    "legend-text",
    "outline",
];
const TITLE: u16 = 0;
const FIRST_SLICE: u16 = 1;
const SLICE_COLORS: usize = 12;
const SLICE_LINE: u16 = 13;
const SLICE_TEXT: u16 = 14;
const LEGEND_TEXT: u16 = 15;
const OUTLINE: u16 = 16;

const RADIUS: f64 = 185.0;
/// The margin between the content and the edge of the drawing.
const PAD: f64 = 40.0;
/// The height a title of one line takes above the pie.
const TITLE_GAP: f64 = 52.0;
const TITLE_SIZE: f64 = 25.0;
/// The size of a percentage and of a label of the legend.
const TEXT_SIZE: f64 = 13.0;
const LINE_WIDTH: f64 = 1.0;
/// The height of a row of the legend whose label is one line.
const LEGEND_ROW: f64 = 22.0;
const SWATCH: f64 = 14.0;
/// Between a swatch and its label.
const SWATCH_GAP: f64 = 6.0;
/// Between the pie and a legend beside it.
const SIDE_GAP: f64 = 8.0;
/// Between the pie and a legend above or under it.
const LEGEND_GAP: f64 = 12.0;
/// A slice under this share of the whole is not drawn, as in Mermaid.
const MIN_SLICE: f64 = 0.01;
/// Past this share a slice is the whole pie.
const WHOLE: f64 = 0.9999;

#[derive(Clone, Copy, PartialEq)]
enum LegendPos {
    Right,
    Left,
    Top,
    Bottom,
}

impl LegendPos {
    fn parse(s: Option<&str>) -> LegendPos {
        match s.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("left") => LegendPos::Left,
            Some("top") => LegendPos::Top,
            Some("bottom") => LegendPos::Bottom,
            _ => LegendPos::Right,
        }
    }
}

/// One row of the legend: the slice it names, its text and its height.
struct Row<'a> {
    slice: usize,
    text: String,
    height: f64,
    entry: &'a PieEntry,
}

pub(crate) fn draw(
    p: &PieDiagram,
    measure: &dyn Measure,
    limits: &Limits,
) -> Result<Drawing, Error> {
    let mut canvas = Canvas::new(measure, limits);
    let total: f64 = p.entries.iter().map(|e| e.value).sum();

    // The slices that are drawn, each with its place in the source,
    // which gives its color. A share is of the whole, the slices left
    // out included. A pie whose values are all zero has no slice.
    let mut rows: Vec<Row> = Vec::new();
    if total > 0.0 {
        for (slice, entry) in p.entries.iter().enumerate() {
            if entry.value / total >= MIN_SLICE {
                let text = legend_text(entry, p.show_data);
                let lines = canvas.text_size(&text, TEXT_SIZE, false).lines;
                rows.push(Row {
                    slice,
                    height: LEGEND_ROW + (lines as f64 - 1.0) * line_height(TEXT_SIZE),
                    text,
                    entry,
                });
            }
        }
    }

    let text_pos = p.text_position.unwrap_or(0.75).clamp(0.0, 1.0);
    let hole = RADIUS * p.donut_hole.unwrap_or(0.0).clamp(0.0, 0.95);
    let legend_pos = LegendPos::parse(p.legend_position.as_deref());

    let legend_w = if rows.is_empty() {
        0.0
    } else {
        let widest = rows
            .iter()
            .map(|row| canvas.text_size(&row.text, TEXT_SIZE, false).width)
            .fold(0.0, f64::max);
        SWATCH + SWATCH_GAP + widest
    };
    let legend_h: f64 = rows.iter().map(|row| row.height).sum();

    let title = p.title.as_deref().map(|title| {
        let size = canvas.text_size(title, TITLE_SIZE, false);
        let more = (size.lines as f64 - 1.0) * line_height(TITLE_SIZE);
        (title, size.width, more)
    });
    let title_h = title.map_or(0.0, |(_, _, more)| TITLE_GAP + more);

    // The content's width, the height of the drawing, the pie's center
    // and the legend's top left corner, with the content at the left
    // margin.
    let diameter = 2.0 * RADIUS;
    let (content_w, height, cx, cy, legend_x, legend_top) = if rows.is_empty() {
        let cy = PAD + title_h + RADIUS;
        (diameter, cy + RADIUS + PAD, PAD + RADIUS, cy, 0.0, 0.0)
    } else {
        match legend_pos {
            LegendPos::Right | LegendPos::Left => {
                let body_h = diameter.max(legend_h);
                let cy = PAD + title_h + body_h / 2.0;
                let (cx, legend_x) = if legend_pos == LegendPos::Right {
                    (PAD + RADIUS, PAD + diameter + SIDE_GAP)
                } else {
                    (PAD + legend_w + SIDE_GAP + RADIUS, PAD)
                };
                (
                    diameter + SIDE_GAP + legend_w,
                    PAD + title_h + body_h + PAD,
                    cx,
                    cy,
                    legend_x,
                    cy - legend_h / 2.0,
                )
            }
            LegendPos::Bottom | LegendPos::Top => {
                let content_w = diameter.max(legend_w);
                let (cy, legend_top) = if legend_pos == LegendPos::Bottom {
                    (
                        PAD + title_h + RADIUS,
                        PAD + title_h + diameter + LEGEND_GAP,
                    )
                } else {
                    (
                        PAD + title_h + legend_h + LEGEND_GAP + RADIUS,
                        PAD + title_h,
                    )
                };
                (
                    content_w,
                    PAD + title_h + diameter + LEGEND_GAP + legend_h + PAD,
                    PAD + content_w / 2.0,
                    cy,
                    PAD + (content_w - legend_w) / 2.0,
                    legend_top,
                )
            }
        }
    };

    // A title wider than the content widens the drawing, and the
    // content goes to the middle.
    let title_w = title.map_or(0.0, |(_, width, _)| width);
    let inner_w = content_w.max(title_w);
    let shift = (inner_w - content_w) / 2.0;
    let (cx, legend_x) = (cx + shift, legend_x + shift);
    let width = PAD + inner_w + PAD;

    if let Some((title, _, more)) = title {
        canvas.text(
            (width / 2.0, PAD + TITLE_SIZE + more / 2.0),
            Anchor::Middle,
            TITLE_SIZE,
            false,
            TITLE,
            title,
        );
    }

    if rows.is_empty() {
        // A pie with no slice: its outline alone, so that it reads as a
        // pie.
        canvas.figure(circle(cx, cy, RADIUS), None, Some((OUTLINE, LINE_WIDTH)));
        return canvas.finish(Kind::Pie, width, height);
    }

    // The slices turn clockwise from the top. Each is a fill, and the
    // lines between them are drawn once, after the fills.
    let fill_of = |slice: usize| FIRST_SLICE + (slice % SLICE_COLORS) as u16;
    let mut spokes = Path::new();
    let mut labels: Vec<(f64, String)> = Vec::new();
    let mut angle = -FRAC_PI_2;
    for row in &rows {
        let share = row.entry.value / total;
        let end = angle + share * TAU;
        let whole = share >= WHOLE;
        let (sin, cos) = angle.sin_cos();
        let outline = if whole && hole <= 0.0 {
            circle(cx, cy, RADIUS)
        } else {
            let mut path = Path::new();
            if whole {
                // A ring: the circle, then the hole turned the other
                // way, which the fill leaves empty.
                path.move_to(cx + RADIUS * cos, cy + RADIUS * sin);
                path.arc(cx, cy, RADIUS, angle, angle + TAU);
                path.close();
                path.move_to(cx + hole * cos, cy + hole * sin);
                path.arc(cx, cy, hole, angle + TAU, angle);
            } else if hole <= 0.0 {
                path.move_to(cx, cy);
                path.line_to(cx + RADIUS * cos, cy + RADIUS * sin);
                path.arc(cx, cy, RADIUS, angle, end);
            } else {
                path.move_to(cx + RADIUS * cos, cy + RADIUS * sin);
                path.arc(cx, cy, RADIUS, angle, end);
                path.line_to(cx + hole * end.cos(), cy + hole * end.sin());
                path.arc(cx, cy, hole, end, angle);
            }
            path.close();
            path.outline()
        };
        canvas.figure(outline, Some(fill_of(row.slice)), None);
        if !whole {
            spokes.move_to(cx + hole * cos, cy + hole * sin);
            spokes.line_to(cx + RADIUS * cos, cy + RADIUS * sin);
        }
        labels.push((
            angle + share * TAU / 2.0,
            format!("{}%", (share * 100.0).round()),
        ));
        angle = end;
    }

    if rows.len() > 1 {
        canvas.figure(spokes.outline(), None, Some((SLICE_LINE, LINE_WIDTH)));
    }
    canvas.figure(circle(cx, cy, RADIUS), None, Some((SLICE_LINE, LINE_WIDTH)));
    if hole > 0.0 {
        canvas.figure(circle(cx, cy, hole), None, Some((SLICE_LINE, LINE_WIDTH)));
    }

    // The percentage of a slice, on the middle of its angle.
    let reach = RADIUS * text_pos;
    for (middle, text) in &labels {
        let drop = canvas.drop_of(text, TEXT_SIZE, false);
        canvas.text(
            (cx + reach * middle.cos(), cy + reach * middle.sin() + drop),
            Anchor::Middle,
            TEXT_SIZE,
            false,
            SLICE_TEXT,
            text,
        );
    }

    let mut top = legend_top;
    for row in &rows {
        let middle = top + row.height / 2.0;
        canvas.figure(
            rect(legend_x, middle - SWATCH / 2.0, SWATCH, SWATCH, 0.0),
            Some(fill_of(row.slice)),
            None,
        );
        let drop = canvas.drop_of(&row.text, TEXT_SIZE, false);
        canvas.text(
            (legend_x + SWATCH + SWATCH_GAP, middle + drop),
            Anchor::Start,
            TEXT_SIZE,
            false,
            LEGEND_TEXT,
            &row.text,
        );
        top += row.height;
    }

    canvas.finish(Kind::Pie, width, height)
}

/// The text of a row of the legend: the label, and under `showData` the
/// value after it. The percentages are on the slices.
fn legend_text(entry: &PieEntry, show_data: bool) -> String {
    if show_data {
        format!("{} [{}]", entry.label, number(entry.value))
    } else {
        entry.label.clone()
    }
}

/// A value with three decimals at most and no trailing zero.
fn number(value: f64) -> String {
    let text = format!("{value:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Limit;
    use crate::print::{print, ByCount};
    use crate::shape::{Outline, Seg, Shape};

    fn pie(entries: Vec<(&str, f64)>) -> PieDiagram {
        PieDiagram {
            title: Some("test".into()),
            show_data: false,
            entries: entries
                .into_iter()
                .map(|(l, v)| PieEntry {
                    label: l.into(),
                    value: v,
                })
                .collect(),
            ..Default::default()
        }
    }

    fn drawing(p: &PieDiagram) -> Drawing {
        draw(p, &ByCount, &Limits::default()).unwrap()
    }

    fn render(p: &PieDiagram) -> String {
        print(&drawing(p))
    }

    /// Checks that each shape is inside the drawing: a figure by the
    /// points of its outline, a label by its width and by its size above
    /// and under its baseline.
    fn assert_inside(d: &Drawing) {
        let within = |x: f32, y: f32, what: &str| {
            assert!(
                (-0.01..=d.width + 0.01).contains(&x) && (-0.01..=d.height + 0.01).contains(&y),
                "{what} at {x}, {y} is outside {} by {}",
                d.width,
                d.height
            );
        };
        for shape in &d.shapes {
            match shape {
                Shape::Label(label) => {
                    within(label.x, label.y - label.size, &label.text);
                    within(
                        label.x + label.width,
                        label.y + label.size / 2.0,
                        &label.text,
                    );
                }
                Shape::Figure(figure) => match &figure.outline {
                    Outline::Rect {
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => {
                        within(*x, *y, "a rectangle");
                        within(x + width, y + height, "a rectangle");
                    }
                    Outline::Ellipse { cx, cy, rx, ry } => {
                        within(cx - rx, cy - ry, "an ellipse");
                        within(cx + rx, cy + ry, "an ellipse");
                    }
                    Outline::Path(segs) => {
                        for seg in segs {
                            match *seg {
                                Seg::Move { x, y } | Seg::Line { x, y } => within(x, y, "a path"),
                                Seg::Cubic { x, y, .. } => within(x, y, "a curve"),
                                Seg::Close => {}
                            }
                        }
                    }
                },
            }
        }
    }

    #[test]
    fn a_pie_is_a_drawing_with_its_size() {
        let d = drawing(&pie(vec![("A", 1.0), ("B", 1.0)]));
        assert_eq!(d.kind, Kind::Pie);
        // The margin, the pie, the gap, a swatch with its label of one
        // character at 13, the margin.
        assert_eq!(d.width, 40.0 + 370.0 + 8.0 + (14.0 + 6.0 + 6.5) + 40.0);
        assert_eq!(d.height, 40.0 + 52.0 + 370.0 + 40.0);
        assert_inside(&d);
    }

    #[test]
    fn contains_one_fill_per_slice() {
        let out = render(&pie(vec![("A", 1.0), ("B", 1.0), ("C", 1.0)]));
        assert_eq!(
            out.matches("<path").count(),
            4,
            "three slices and the lines"
        );
        for part in ["slice-1", "slice-2", "slice-3"] {
            // The slice and its swatch in the legend.
            assert_eq!(out.matches(&format!("fill=\"{part}\"")).count(), 2);
        }
    }

    #[test]
    fn contains_title_and_legend_labels() {
        let out = render(&pie(vec![("Chrome", 60.0), ("Firefox", 40.0)]));
        assert!(out.contains("fill=\"title\">test</text>"));
        assert!(out.contains("fill=\"legend-text\">Chrome</text>"));
        assert!(out.contains("fill=\"legend-text\">Firefox</text>"));
    }

    #[test]
    fn percentage_on_slices_not_legend() {
        let out = render(&pie(vec![("Chrome", 60.0), ("Firefox", 40.0)]));
        assert!(out.contains("fill=\"slice-text\">60%</text>"));
        assert!(out.contains("fill=\"slice-text\">40%</text>"));
        assert!(!out.contains("Chrome (60%)"));
    }

    #[test]
    fn show_data_appends_value_to_legend() {
        let mut p = pie(vec![("Chrome", 60.0), ("Firefox", 40.5)]);
        p.show_data = true;
        let out = render(&p);
        assert!(out.contains(">Chrome [60]</text>"));
        assert!(out.contains(">Firefox [40.5]</text>"));
    }

    #[test]
    fn handles_full_circle() {
        // One slice is the whole pie: a circle, with no line across it.
        let out = render(&pie(vec![("All", 1.0)]));
        assert_eq!(out.matches("<path").count(), 0);
        assert!(
            out.contains("<ellipse cx=\"225\" cy=\"277\" rx=\"185\" ry=\"185\" fill=\"slice-1\"/>")
        );
        assert!(out.contains(">100%</text>"));
    }

    #[test]
    fn drops_slices_below_one_percent() {
        // C is half a percent of the whole: no slice and no row of the
        // legend, and the others keep their share of the whole.
        let out = render(&pie(vec![("A", 100.0), ("B", 99.5), ("C", 1.0)]));
        assert_eq!(out.matches("<path").count(), 3);
        assert!(out.contains(">A</text>"));
        assert!(out.contains(">B</text>"));
        assert!(!out.contains(">C</text>"));
        assert!(out.contains(">50%</text>"));
    }

    #[test]
    fn a_slice_keeps_the_color_of_its_place_in_the_source() {
        // The second entry is left out: the third one is still slice 3.
        let out = render(&pie(vec![("A", 100.0), ("B", 0.5), ("C", 100.0)]));
        assert!(out.contains("fill=\"slice-3\""));
        assert!(!out.contains("fill=\"slice-2\""));
    }

    #[test]
    fn the_thirteenth_slice_has_the_color_of_the_first() {
        let entries: Vec<(String, f64)> = (0..13).map(|i| (format!("s{i}"), 1.0)).collect();
        let out = render(&pie(entries
            .iter()
            .map(|(l, v)| (l.as_str(), *v))
            .collect()));
        // Two slices and their two swatches.
        assert_eq!(out.matches("fill=\"slice-1\"").count(), 4);
        assert_eq!(out.matches("fill=\"slice-12\"").count(), 2);
    }

    #[test]
    fn donut_hole_cuts_annular_slices() {
        let mut p = pie(vec![("A", 1.0), ("B", 1.0)]);
        p.donut_hole = Some(0.5);
        let out = render(&p);
        // No slice starts at the center, and the hole has its line.
        assert!(!out.contains("M225 277L"));
        assert!(out.contains("<ellipse cx=\"225\" cy=\"277\" rx=\"92.5\" ry=\"92.5\" fill=\"none\" stroke=\"slice-line\""));
        // A line between two slices goes from the hole to the edge.
        assert!(out.contains("M225 184.5L225 92"));
        assert_inside(&drawing(&p));
    }

    #[test]
    fn a_whole_pie_with_a_hole_is_a_ring() {
        let mut p = pie(vec![("All", 1.0)]);
        p.donut_hole = Some(0.5);
        let d = drawing(&p);
        let Shape::Figure(ring) = &d.shapes[1] else {
            panic!("a figure");
        };
        let Outline::Path(segs) = &ring.outline else {
            panic!("a path");
        };
        // Two turns of four curves, each from its own move.
        let moves = segs
            .iter()
            .filter(|s| matches!(s, Seg::Move { .. }))
            .count();
        let curves = segs
            .iter()
            .filter(|s| matches!(s, Seg::Cubic { .. }))
            .count();
        assert_eq!((moves, curves), (2, 8));
        assert!(!segs.iter().any(|s| matches!(s, Seg::Line { .. })));
    }

    #[test]
    fn text_position_moves_slice_labels() {
        let label_y = |position: f64| {
            let mut p = pie(vec![("A", 1.0)]);
            p.text_position = Some(position);
            let d = drawing(&p);
            d.shapes
                .iter()
                .find_map(|s| match s {
                    Shape::Label(l) if l.text == "100%" => Some(l.y),
                    _ => None,
                })
                .unwrap()
        };
        // The label of a whole pie is on the half line that goes down
        // from the center: further down with a larger position.
        assert!(label_y(0.9) > label_y(0.2));
        // A position outside the pie is taken as its edge.
        assert_eq!(label_y(7.0), label_y(1.0));
        assert_eq!(label_y(-3.0), label_y(0.0));
    }

    #[test]
    fn legend_position_changes_layout() {
        let side = drawing(&pie(vec![("A", 1.0), ("B", 1.0)]));
        for position in ["bottom", "top", "left", " LEFT "] {
            let mut p = pie(vec![("A", 1.0), ("B", 1.0)]);
            p.legend_position = Some(position.into());
            let d = drawing(&p);
            assert_ne!(d, side, "{position}");
            assert_inside(&d);
        }
        let mut p = pie(vec![("A", 1.0), ("B", 1.0)]);
        p.legend_position = Some("bottom".into());
        let under = drawing(&p);
        assert!(under.height > side.height && under.width < side.width);
    }

    #[test]
    fn default_config_is_full_wedge() {
        // No config: a slice is a wedge from the center, which is at the
        // margin and the radius, under the title.
        let out = render(&pie(vec![("A", 1.0), ("B", 1.0)]));
        assert!(out.contains("M225 277L"));
        assert!(!out.contains("rx=\"92.5\""));
    }

    #[test]
    fn the_lines_of_a_pie_are_drawn_once_at_one_unit() {
        let out = render(&pie(vec![("A", 60.0), ("B", 40.0)]));
        // No slice has a line of its own.
        assert!(!out.contains("fill=\"slice-1\" stroke"));
        assert_eq!(
            out.matches("stroke=\"slice-line\" stroke-width=\"1\"")
                .count(),
            2
        );
        assert!(out.contains("<ellipse cx=\"225\" cy=\"277\" rx=\"185\" ry=\"185\" fill=\"none\" stroke=\"slice-line\""));
    }

    #[test]
    fn title_is_large_regular_weight() {
        let out = render(&pie(vec![("A", 1.0), ("B", 1.0)]));
        assert!(out.contains("size=\"25\" fill=\"title\">test</text>"));
        assert!(!out.contains(" bold"));
    }

    #[test]
    fn handles_empty() {
        let out = print(&draw(&PieDiagram::default(), &ByCount, &Limits::default()).unwrap());
        assert!(out.contains("fill=\"none\" stroke=\"outline\""));
        assert!(!out.contains("<path") && !out.contains("<text"));
        // The values are all zero: the outline, the title, no legend.
        let d = drawing(&pie(vec![("A", 0.0), ("B", 0.0)]));
        assert_eq!(d.shapes.len(), 2);
        assert_inside(&d);
    }

    #[test]
    fn a_wide_title_widens_the_drawing_around_the_pie() {
        let mut p = pie(vec![("A", 1.0), ("B", 1.0)]);
        // 80 characters at 25: 1,000 wide.
        p.title = Some("t".repeat(80));
        let d = drawing(&p);
        assert_eq!(d.width, 1080.0);
        assert_inside(&d);
        // The content is in the middle: the pie's center moved right by
        // half of what the title adds, 297.75.
        assert!(print(&d).contains("M522.75 277L"));
    }

    #[test]
    fn a_title_of_two_lines_pushes_the_pie_down() {
        let one = drawing(&pie(vec![("A", 1.0)]));
        let mut p = pie(vec![("A", 1.0)]);
        p.title = Some("first<br>second".into());
        let two = drawing(&p);
        assert!((two.height - one.height - line_height(25.0) as f32).abs() < 0.01);
        assert_inside(&two);
    }

    #[test]
    fn a_tall_legend_makes_the_drawing_taller() {
        let entries: Vec<(String, f64)> = (0..40).map(|i| (format!("slice {i}"), 1.0)).collect();
        let p = pie(entries.iter().map(|(l, v)| (l.as_str(), *v)).collect());
        let d = drawing(&p);
        // 40 rows of 22 are taller than the pie.
        assert_eq!(d.height, 40.0 + 52.0 + 880.0 + 40.0);
        assert_inside(&d);
        for position in ["left", "top", "bottom"] {
            let mut p = p.clone();
            p.legend_position = Some(position.into());
            assert_inside(&drawing(&p));
        }
    }

    #[test]
    fn a_label_of_the_legend_is_whole_and_reads_its_markup() {
        let long = "a label that is longer than twenty-four characters";
        let mut p = pie(vec![
            (long, 1.0),
            ("two<br>lines", 1.0),
            ("<b>bold</b>", 1.0),
        ]);
        p.show_data = true;
        let d = drawing(&p);
        let out = print(&d);
        assert!(out.contains(&format!(">{long} [1]</text>")));
        assert!(out.contains(">two</text>") && out.contains(">lines [1]</text>"));
        assert!(out.contains(" bold fill=\"legend-text\">bold</text>"));
        assert_inside(&d);
    }

    #[test]
    fn a_pie_at_the_limit_of_shapes_is_refused() {
        let p = pie(vec![("A", 1.0), ("B", 1.0)]);
        let limits = Limits {
            shapes: 5,
            ..Limits::default()
        };
        assert_eq!(
            draw(&p, &ByCount, &limits),
            Err(Error::Limit(Limit::Shapes))
        );
    }

    #[test]
    fn huge_values_give_a_drawing_or_a_limit() {
        // Values near the largest number: the shares are still parts of
        // a whole.
        let d = drawing(&pie(vec![("A", 8.0e307), ("B", 8.0e307)]));
        assert!(print(&d).contains(">50%</text>"));
        // The value of a row under `showData` is written whole: a label
        // of 300 digits is wide, and the drawing is still one a host
        // can place.
        let mut p = pie(vec![("A", 1.0e300), ("B", 1.0e300)]);
        p.show_data = true;
        assert_inside(&drawing(&p));
    }
}
