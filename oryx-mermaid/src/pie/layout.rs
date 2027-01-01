//! The layout of a pie.
//!
//! The sizes are Mermaid's: a radius of 185 with a margin of 40, a title
//! of 25 above the pie, and a legend beside it. The widths are the
//! host's: the legend and the title take the room their text measures.
//! The pie is laid out around the origin, and the canvas moves the
//! drawing to its place.

use std::f64::consts::{FRAC_PI_2, TAU};

use crate::error::Error;
use crate::label::fenced_markdown;
use crate::limits::Limits;
use crate::measure::{Measure, BOLD};
use crate::shape::{
    circle, rect, Across, Block, Canvas, Color, Down, Drawing, Ink, Line, Outline, Path, TextStyle,
};
use crate::{Kind, KindPart};

use super::parse::{PieColors, PieDiagram, PieEntry, SLICE_COLORS};

/// The parts of a pie. A slice takes its colors by its place in the
/// source, and the thirteenth slice has those of the first. The text of
/// a slice is its percentage. The lines between the slices are a part
/// for the whole pie: they are drawn once, over the slices.
pub(crate) const PARTS: &[KindPart] = &[
    KindPart::of("title").text(),
    slice("slice-1"),
    slice("slice-2"),
    slice("slice-3"),
    slice("slice-4"),
    slice("slice-5"),
    slice("slice-6"),
    slice("slice-7"),
    slice("slice-8"),
    slice("slice-9"),
    slice("slice-10"),
    slice("slice-11"),
    slice("slice-12"),
    KindPart::of("slice-line").line(),
    KindPart::of("legend").text(),
    KindPart::of("outline").line(),
];

const fn slice(name: &'static str) -> KindPart {
    KindPart::of(name).fill().text()
}

const TITLE: u16 = 0;
const FIRST_SLICE: u16 = 1;
const SLICE_LINE: u16 = FIRST_SLICE + SLICE_COLORS as u16;
const LEGEND: u16 = SLICE_LINE + 1;
const OUTLINE: u16 = LEGEND + 1;

const RADIUS: f64 = 185.0;
/// The margin between the content and the edge of the drawing.
const PAD: f64 = 40.0;
const TITLE_SIZE: f64 = 25.0;
/// From the baseline of the title to what is under it.
const TITLE_GAP: f64 = 27.0;
/// The size of a percentage and of a label of the legend.
const TEXT_SIZE: f64 = 13.0;
const LINE_WIDTH: f64 = 1.0;
/// The height of a row of the legend whose label is one line.
const LEGEND_ROW: f64 = 22.0;
/// The least room between the labels of two rows, for a font whose
/// lines are taller than a row.
const LABEL_ROOM: f64 = 4.0;
const SWATCH: f64 = 14.0;
/// Between a swatch and its label.
const SWATCH_GAP: f64 = 6.0;
/// Between two columns of the legend.
const COLUMN_GAP: f64 = 22.0;
/// Between the pie and a legend beside it, or in its hole.
const SIDE_GAP: f64 = 8.0;
/// Between the pie and a legend above or under it.
const LEGEND_GAP: f64 = 12.0;
/// A slice under this share of the whole is not drawn, as in Mermaid.
const MIN_SLICE: f64 = 0.01;
/// The radius of a highlighted slice, in radii of the pie.
const HIGHLIGHT: f64 = 1.05;
/// The largest hole Mermaid takes, in radii of the pie. Any other value
/// is no hole.
const LARGEST_HOLE: f64 = 0.9;
/// How far a percentage goes along its radius when it would touch
/// another, in radii of the pie.
const LABEL_STEP: f64 = 0.15;
/// The least room between two percentages.
const LABEL_GAP: f64 = 3.0;

#[derive(Clone, Copy, PartialEq)]
enum LegendPos {
    Right,
    Left,
    Top,
    Bottom,
    Center,
}

impl LegendPos {
    fn parse(s: Option<&str>) -> LegendPos {
        match s.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("left") => LegendPos::Left,
            Some("top") => LegendPos::Top,
            Some("bottom") => LegendPos::Bottom,
            Some("center") => LegendPos::Center,
            _ => LegendPos::Right,
        }
    }
}

pub(crate) fn draw(
    p: &PieDiagram,
    measure: &dyn Measure,
    limits: &Limits,
) -> Result<Drawing, Error> {
    let mut canvas = Canvas::new(measure, limits);
    let hole = match p.donut_hole {
        Some(hole) if hole > 0.0 && hole <= LARGEST_HOLE => RADIUS * hole,
        _ => 0.0,
    };
    let slices = slices(p);

    // How far the pie goes from its center. A highlighted slice counts
    // on each side, so the legend has one place whichever slice it is.
    let reach = if slices.iter().any(|slice| slice.larger) {
        RADIUS * HIGHLIGHT
    } else {
        RADIUS
    };
    let (mut left, mut top, mut right) = (-reach, -reach, reach);
    let legend = (!p.entries.is_empty()).then(|| Legend::place(&canvas, p, hole, reach));
    if let Some((legend, x, y)) = &legend {
        left = left.min(*x);
        top = top.min(*y);
        right = right.max(x + legend.width);
    }

    // The title is over the middle of the pie and its legend.
    if let Some(title) = &p.title {
        let style = TextStyle {
            weight: BOLD,
            ..styled(TITLE, TITLE_SIZE, p.colors.title)
        };
        let title = canvas.block(title, &style);
        let first = top - TITLE_GAP - (title.lines() as f64 - 1.0) * title.pitch;
        canvas.place(
            &title,
            ((left + right) / 2.0, first),
            Across::Middle,
            Down::Baseline,
        )?;
    }
    draw_slices(&mut canvas, &slices, hole, &p.colors)?;
    draw_percentages(&mut canvas, &slices, hole, p)?;
    if let Some((legend, x, y)) = &legend {
        legend.draw(&mut canvas, *x, *y, &p.colors)?;
    }
    canvas.finish(Kind::Pie, PAD)
}

/// The ink of a part, in the color the author wrote for it.
fn ink(part: u16, author: Option<Color>) -> Ink {
    Ink {
        author,
        ..Ink::of(part)
    }
}

fn styled(part: u16, size: f64, author: Option<Color>) -> TextStyle {
    TextStyle {
        ink: ink(part, author),
        ..TextStyle::of(part, size)
    }
}

fn line(part: u16, author: Option<Color>) -> Line {
    Line {
        ink: ink(part, author),
        ..Line::of(part, LINE_WIDTH)
    }
}

/// The part of the slice of an entry, by its place in the source, with
/// the color the author wrote for it.
fn slice_of(entry: usize, colors: &PieColors) -> (u16, Option<Color>) {
    let slot = entry % SLICE_COLORS;
    (FIRST_SLICE + slot as u16, colors.slices[slot])
}

/// A slice that is drawn. Its angles are in radians, clockwise on the
/// page, from the right: the first slice starts at the top.
struct Slice {
    /// Its place in the source, which gives its color.
    entry: usize,
    /// Its part of the whole, the slices left out included.
    share: f64,
    from: f64,
    to: f64,
    larger: bool,
}

/// The slices that are drawn. They fill the circle: the ones left out
/// leave no gap. None when the values are all zero.
fn slices(p: &PieDiagram) -> Vec<Slice> {
    // Two values can add up past the largest number. They are then
    // counted in parts of the largest one.
    let values = || p.entries.iter().map(|entry| entry.value);
    let unit = if values().sum::<f64>().is_finite() {
        1.0
    } else {
        values().fold(0.0, f64::max)
    };
    let total: f64 = values().map(|value| value / unit).sum();
    let drawn: Vec<(usize, f64)> = values()
        .map(|value| value / unit / total)
        .enumerate()
        .filter(|(_, share)| *share >= MIN_SLICE)
        .collect();
    let filled: f64 = drawn.iter().map(|(_, share)| share).sum();

    let highlight = p.highlight.as_deref().filter(|label| !label.is_empty());
    let mut passed = 0.0;
    let mut from = -FRAC_PI_2;
    drawn
        .into_iter()
        .map(|(entry, share)| {
            passed += share;
            let to = passed / filled * TAU - FRAC_PI_2;
            let slice = Slice {
                entry,
                share,
                from,
                to,
                larger: highlight == Some(&p.entries[entry].label),
            };
            from = to;
            slice
        })
        .collect()
}

/// Draws the slices, then the lines between them once, then the
/// highlighted slice over its neighbors, with its own line. A pie with
/// no slice is its outline, so that it reads as a pie.
fn draw_slices(
    canvas: &mut Canvas<'_>,
    slices: &[Slice],
    hole: f64,
    colors: &PieColors,
) -> Result<(), Error> {
    let around = colors.outline.or(colors.line);
    if slices.is_empty() {
        return canvas.figure(circle(0.0, 0.0, RADIUS), None, Some(line(OUTLINE, around)));
    }
    let whole = slices.len() == 1;
    let fill = |slice: &Slice| {
        let (part, author) = slice_of(slice.entry, colors);
        Some(ink(part, author))
    };
    for slice in slices.iter().filter(|slice| !slice.larger) {
        canvas.figure(wedge(slice, hole, RADIUS, whole), fill(slice), None)?;
    }
    let between = line(SLICE_LINE, colors.line);
    if !whole {
        let mut spokes = Path::new();
        for slice in slices {
            let (sin, cos) = slice.from.sin_cos();
            spokes.move_to(hole * cos, hole * sin);
            spokes.line_to(RADIUS * cos, RADIUS * sin);
        }
        canvas.figure(spokes.outline(), None, Some(between))?;
    }
    canvas.figure(
        circle(0.0, 0.0, RADIUS),
        None,
        Some(line(SLICE_LINE, around)),
    )?;
    if hole > 0.0 {
        canvas.figure(circle(0.0, 0.0, hole), None, Some(between))?;
    }
    for slice in slices.iter().filter(|slice| slice.larger) {
        canvas.figure(
            wedge(slice, hole, RADIUS * HIGHLIGHT, whole),
            fill(slice),
            Some(between),
        )?;
    }
    Ok(())
}

/// The outline of a slice, from the hole to `radius`. A slice that is
/// the whole pie is a circle, or a ring.
fn wedge(slice: &Slice, hole: f64, radius: f64, whole: bool) -> Outline {
    let (from, to) = (slice.from, slice.to);
    if whole && hole <= 0.0 {
        return circle(0.0, 0.0, radius);
    }
    let (sin, cos) = from.sin_cos();
    let mut path = Path::new();
    if whole {
        // The circle, then the hole turned the other way, which the
        // fill leaves empty.
        path.move_to(radius * cos, radius * sin);
        path.arc(0.0, 0.0, radius, from, from + TAU);
        path.close();
        path.move_to(hole * cos, hole * sin);
        path.arc(0.0, 0.0, hole, from + TAU, from);
    } else if hole <= 0.0 {
        path.move_to(0.0, 0.0);
        path.line_to(radius * cos, radius * sin);
        path.arc(0.0, 0.0, radius, from, to);
    } else {
        path.move_to(radius * cos, radius * sin);
        path.arc(0.0, 0.0, radius, from, to);
        path.line_to(hole * to.cos(), hole * to.sin());
        path.arc(0.0, 0.0, hole, to, from);
    }
    path.close();
    path.outline()
}

/// Draws the percentage of each slice, on the middle of its angle. It
/// stays on the slice: its color is chosen for the slice, and does not
/// read on the page. One that would touch another goes further out, then
/// further in, so that thin slices side by side have theirs at different
/// distances from the center. One with no place is left out.
fn draw_percentages(
    canvas: &mut Canvas<'_>,
    slices: &[Slice],
    hole: f64,
    p: &PieDiagram,
) -> Result<(), Error> {
    let wanted = RADIUS * p.text_position.unwrap_or(0.75).clamp(0.0, 1.0);
    let step = RADIUS * LABEL_STEP;
    let mut placed: Vec<(f64, f64, f64)> = Vec::new();
    for slice in slices {
        let (part, over) = slice_of(slice.entry, &p.colors);
        let style = TextStyle {
            over,
            ..styled(part, TEXT_SIZE, p.colors.percentage)
        };
        let text = format!("{}%", (slice.share * 100.0).round());
        let block = canvas.block(&text, &style);
        let half = block.width / 2.0;
        let (sin, cos) = ((slice.from + slice.to) / 2.0).sin_cos();

        // The places along the radius where the box of the text is in
        // the ring: past the hole, and with its far corner in the pie.
        let tall = TEXT_SIZE / 2.0;
        let across = half * cos.abs() + tall * sin.abs();
        let nearest = if hole > 0.0 { hole + across } else { 0.0 };
        let room = across * across + RADIUS * RADIUS - half * half - tall * tall;
        let farthest = room.max(0.0).sqrt() - across;
        let at = if nearest <= farthest {
            wanted.clamp(nearest, farthest)
        } else {
            // The ring is thinner than the text.
            (hole + RADIUS) / 2.0
        };
        let free = [
            (at, true),
            (at + step, at + step <= farthest),
            (at - step, at - step >= nearest.max(TEXT_SIZE)),
        ]
        .into_iter()
        .filter(|(_, allowed)| *allowed)
        .map(|(at, _)| (at * cos, at * sin))
        .find(|&(x, y)| {
            placed.iter().all(|&(other_x, other_y, other_half)| {
                (x - other_x).abs() >= half + other_half + LABEL_GAP
                    || (y - other_y).abs() >= TEXT_SIZE + LABEL_GAP
            })
        });
        let Some((x, y)) = free else {
            continue;
        };
        placed.push((x, y, half));
        canvas.place(&block, (x, y), Across::Middle, Down::Middle)?;
    }
    Ok(())
}

/// A row of the legend: the entry it names, its text and its height.
struct Row {
    entry: usize,
    block: Block,
    height: f64,
}

/// The legend: a row per entry, one with no slice too. It is as tall as
/// its tallest column.
struct Legend {
    columns: Vec<Vec<Row>>,
    width: f64,
    height: f64,
}

impl Legend {
    /// The legend of a pie, with the place of its top left corner. In
    /// the center it goes in the hole. Where it does not fit there, it
    /// would be over the slices, so it goes to the right.
    fn place(canvas: &Canvas<'_>, p: &PieDiagram, hole: f64, reach: f64) -> (Legend, f64, f64) {
        let mut pos = LegendPos::parse(p.legend_position.as_deref());
        if pos == LegendPos::Center {
            let legend = Legend::new(canvas, p, f64::INFINITY);
            let (x, y) = (-legend.width / 2.0, -legend.height / 2.0);
            if x.hypot(y) + SIDE_GAP <= hole {
                return (legend, x, y);
            }
            pos = LegendPos::Right;
        }
        // A column is as tall as the pie at most, as in Mermaid.
        let legend = Legend::new(canvas, p, 2.0 * RADIUS);
        let (x, y) = match pos {
            LegendPos::Left => (-reach - SIDE_GAP - legend.width, -legend.height / 2.0),
            LegendPos::Top => (-legend.width / 2.0, -reach - LEGEND_GAP - legend.height),
            LegendPos::Bottom => (-legend.width / 2.0, reach + LEGEND_GAP),
            LegendPos::Right | LegendPos::Center => (reach + SIDE_GAP, -legend.height / 2.0),
        };
        (legend, x, y)
    }

    /// The rows in columns no taller than `tallest`. A row that is
    /// taller has a column to itself.
    fn new(canvas: &Canvas<'_>, p: &PieDiagram, tallest: f64) -> Legend {
        let style = styled(LEGEND, TEXT_SIZE, p.colors.legend);
        let mut columns: Vec<Vec<Row>> = vec![Vec::new()];
        let (mut column, mut height) = (0.0, 0.0f64);
        for (entry, of) in p.entries.iter().enumerate() {
            let block = canvas.block(&legend_text(of, p.show_data), &style);
            let lines = LEGEND_ROW + (block.lines() as f64 - 1.0) * block.pitch;
            let row = Row {
                entry,
                height: lines.max(block.height + LABEL_ROOM),
                block,
            };
            if column > 0.0 && column + row.height > tallest {
                columns.push(Vec::new());
                column = 0.0;
            }
            column += row.height;
            height = height.max(column);
            if let Some(rows) = columns.last_mut() {
                rows.push(row);
            }
        }
        let width: f64 = columns.iter().map(|rows| column_width(rows)).sum();
        Legend {
            width: width + (columns.len() as f64 - 1.0) * COLUMN_GAP,
            height,
            columns,
        }
    }

    fn draw(
        &self,
        canvas: &mut Canvas<'_>,
        mut x: f64,
        y: f64,
        colors: &PieColors,
    ) -> Result<(), Error> {
        for rows in &self.columns {
            let mut top = y;
            for row in rows {
                let middle = top + row.height / 2.0;
                let (part, author) = slice_of(row.entry, colors);
                canvas.figure(
                    rect(x, middle - SWATCH / 2.0, SWATCH, SWATCH, 0.0),
                    Some(ink(part, author)),
                    None,
                )?;
                canvas.place(
                    &row.block,
                    (x + SWATCH + SWATCH_GAP, middle),
                    Across::Start,
                    Down::Middle,
                )?;
                top += row.height;
            }
            x += column_width(rows) + COLUMN_GAP;
        }
        Ok(())
    }
}

fn column_width(rows: &[Row]) -> f64 {
    let widest = rows.iter().map(|row| row.block.width).fold(0.0, f64::max);
    SWATCH + SWATCH_GAP + widest
}

/// The text of a row of the legend: the label, and under `showData` the
/// value after it. The value goes inside the backticks of a markdown
/// label, which end its text. The percentages are on the slices.
fn legend_text(entry: &PieEntry, show_data: bool) -> String {
    let label = &entry.label;
    if !show_data {
        return label.clone();
    }
    let value = number(entry.value);
    match fenced_markdown(label) {
        Some(inside) => format!("`{inside} [{value}]`"),
        None => format!("{label} [{value}]"),
    }
}

/// A value as Mermaid writes it: the shortest digits that read as the
/// number, with an exponent for a very large or a very small one.
pub(super) fn number(value: f64) -> String {
    if value != 0.0 && !(1.0e-6..1.0e21).contains(&value) {
        let text = format!("{value:e}");
        return if value >= 1.0 {
            text.replace('e', "e+")
        } else {
            text
        };
    }
    format!("{value}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Limit;
    use crate::label::line_height;
    use crate::measure::Extent;
    use crate::print::{print, ByCount};
    use crate::shape::{Label, Outline, Seg, Shape};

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
        // The margin, half the line of the pie, the pie, the gap, a
        // swatch with its label of one character at 13, the margin.
        assert_eq!(
            d.width,
            40.0 + 0.5 + 370.0 + 8.0 + (14.0 + 6.0 + 6.5) + 40.0
        );
        // The margin, the title from the top of its text to the pie,
        // the pie, half its line, the margin.
        assert_eq!(d.height, 40.0 + 47.0 + 370.0 + 0.5 + 40.0);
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
            // The slice, its percentage and its swatch in the legend.
            assert_eq!(out.matches(&format!("fill=\"{part}\"")).count(), 3);
        }
    }

    #[test]
    fn contains_title_and_legend_labels() {
        let out = render(&pie(vec![("Chrome", 60.0), ("Firefox", 40.0)]));
        assert!(out.contains("fill=\"title\">test</text>"));
        assert!(out.contains("fill=\"legend\">Chrome</text>"));
        assert!(out.contains("fill=\"legend\">Firefox</text>"));
    }

    #[test]
    fn percentage_on_slices_not_legend() {
        let out = render(&pie(vec![("Chrome", 60.0), ("Firefox", 40.0)]));
        assert!(out.contains("fill=\"slice-1\">60%</text>"));
        assert!(out.contains("fill=\"slice-2\">40%</text>"));
        assert!(!out.contains("Chrome (60%)"));
    }

    #[test]
    fn show_data_appends_value_to_legend() {
        let mut p = pie(vec![
            ("Chrome", 60.0),
            ("Firefox", 40.5),
            ("`**Edge**`", 2.0),
        ]);
        p.show_data = true;
        let out = render(&p);
        assert!(out.contains(">Chrome [60]</text>"));
        assert!(out.contains(">Firefox [40.5]</text>"));
        // The value goes inside a markdown text, which ends at its
        // backtick.
        assert!(out.contains(" bold fill=\"legend\">Edge</text>"));
        assert!(!out.contains("`"));
    }

    #[test]
    fn a_value_is_written_as_mermaid_writes_it() {
        for (value, text) in [
            (0.0, "0"),
            (42.0, "42"),
            (42.96, "42.96"),
            (0.1234567, "0.1234567"),
            (1.0e20, "100000000000000000000"),
            (1.0e21, "1e+21"),
            (1.5e300, "1.5e+300"),
            (0.000001, "0.000001"),
            (0.00000015, "1.5e-7"),
        ] {
            assert_eq!(number(value), text);
        }
    }

    #[test]
    fn handles_full_circle() {
        // One slice is the whole pie: a circle, with no line across it.
        let out = render(&pie(vec![("All", 1.0)]));
        assert_eq!(out.matches("<path").count(), 0);
        assert!(out
            .contains("<ellipse cx=\"225.5\" cy=\"272\" rx=\"185\" ry=\"185\" fill=\"slice-1\"/>"));
        assert!(out.contains(">100%</text>"));
    }

    #[test]
    fn a_slice_below_one_percent_is_in_the_legend_alone() {
        // C is half a percent of the whole: no slice, and a row of the
        // legend. A percentage is of the whole.
        let p = pie(vec![("A", 100.0), ("B", 99.5), ("C", 1.0)]);
        let out = render(&p);
        assert_eq!(out.matches("<path").count(), 3);
        for label in ["A", "B", "C"] {
            assert!(out.contains(&format!(">{label}</text>")), "{label}");
        }
        // Its swatch, and no percentage.
        assert_eq!(out.matches("fill=\"slice-3\"").count(), 1);
        assert!(out.contains(">50%</text>"));
    }

    #[test]
    fn the_slices_that_are_drawn_fill_the_circle() {
        let none = |values: &[f64]| slices(&pie(values.iter().map(|v| ("A", *v)).collect())).len();
        for values in [
            vec![1.0],
            vec![1.0, 3.0],
            vec![100.0, 0.4, 99.0, 0.5],
            vec![0.9, 0.9, 98.2],
            vec![1.0e-308, 1.0e-308],
            vec![1.7e308, 1.7e308, 1.7e308],
        ] {
            let drawn = slices(&pie(values.iter().map(|v| ("A", *v)).collect()));
            assert_eq!(drawn[0].from, -FRAC_PI_2, "{values:?}");
            let last = drawn.last().unwrap();
            assert!((last.to - (TAU - FRAC_PI_2)).abs() < 1e-9, "{values:?}");
            for pair in drawn.windows(2) {
                assert!(pair[0].from < pair[0].to && pair[0].to == pair[1].from);
            }
            // The share is of the whole: the ones left out count.
            assert!(drawn.iter().map(|slice| slice.share).sum::<f64>() <= 1.0 + 1e-9);
        }
        assert_eq!(none(&[0.0, 0.0]), 0);
        assert_eq!(none(&[1.0; 101]), 0);
        assert_eq!(none(&[1.0; 100]), 100);
    }

    #[test]
    fn a_slice_has_the_color_of_its_place_in_the_source() {
        // The second entry has no slice: the third one is still slice 3.
        let out = render(&pie(vec![("A", 100.0), ("B", 0.5), ("C", 100.0)]));
        assert_eq!(out.matches("fill=\"slice-3\"").count(), 3);
        assert_eq!(out.matches("fill=\"slice-2\"").count(), 1);
    }

    #[test]
    fn the_thirteenth_slice_has_the_color_of_the_first() {
        let entries: Vec<(String, f64)> = (0..13).map(|i| (format!("s{i}"), 1.0)).collect();
        let out = render(&pie(entries
            .iter()
            .map(|(l, v)| (l.as_str(), *v))
            .collect()));
        // Two slices, each with its percentage and its swatch.
        assert_eq!(out.matches("fill=\"slice-1\"").count(), 6);
        assert_eq!(out.matches("fill=\"slice-12\"").count(), 3);
    }

    #[test]
    fn donut_hole_cuts_annular_slices() {
        let mut p = pie(vec![("A", 1.0), ("B", 1.0)]);
        p.donut_hole = Some(0.5);
        let out = render(&p);
        // No slice starts at the center, and the hole has its line.
        assert!(!out.contains("M225.5 272L"));
        assert!(out.contains("<ellipse cx=\"225.5\" cy=\"272\" rx=\"92.5\" ry=\"92.5\" fill=\"none\" stroke=\"slice-line\""));
        // A line between two slices goes from the hole to the edge.
        assert!(out.contains("M225.5 179.5L225.5 87"));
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

    /// The percentages of a drawing, each as the box of its text: left,
    /// top, right, bottom. The two measurers of these tests give a text
    /// 0.8 of its size above its baseline and 0.2 under it.
    fn percentages(d: &Drawing) -> Vec<[f32; 4]> {
        (FIRST_SLICE..SLICE_LINE)
            .flat_map(|part| labels(d, part))
            .collect()
    }

    fn assert_apart(boxes: &[[f32; 4]]) {
        for (first, a) in boxes.iter().enumerate() {
            for b in &boxes[first + 1..] {
                let overlap = a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
                assert!(!overlap, "{a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn the_percentages_of_thin_slices_side_by_side_do_not_touch() {
        // Thin slices at the end of the pie, at its start, on its side
        // and under it.
        for values in [
            vec![98.0, 1.0, 1.0],
            vec![1.0, 1.0, 98.0],
            vec![24.0, 1.0, 1.0, 1.0, 73.0],
            vec![48.0, 2.0, 1.0, 1.0, 48.0],
        ] {
            let d = drawing(&pie(values.iter().map(|value| ("A", *value)).collect()));
            let boxes = percentages(&d);
            assert_eq!(boxes.len(), values.len(), "{values:?}");
            assert_apart(&boxes);
            assert_inside(&d);
        }
    }

    /// A measurer whose characters are three times their size wide.
    struct Wide;

    impl Measure for Wide {
        fn text(&self, text: &str, size: f32, _: u16, _: bool) -> Extent {
            Extent {
                width: text.chars().count() as f32 * size * 3.0,
                ascent: size * 0.8,
                descent: size * 0.2,
            }
        }
    }

    #[test]
    fn a_percentage_with_no_place_is_left_out() {
        // A percentage has three places along its radius. The fourth
        // thin slice in a row finds each of them taken.
        let p = pie(vec![
            ("A", 96.0),
            ("B", 1.0),
            ("C", 1.0),
            ("D", 1.0),
            ("E", 1.0),
        ]);
        let d = draw(&p, &Wide, &Limits::default()).unwrap();
        let boxes = percentages(&d);
        assert_eq!(boxes.len(), 4);
        assert_apart(&boxes);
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
        assert!(out.contains("M225.5 272L"));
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
        assert!(out.contains("<ellipse cx=\"225.5\" cy=\"272\" rx=\"185\" ry=\"185\" fill=\"none\" stroke=\"slice-line\""));
    }

    #[test]
    fn the_title_is_large_and_bold() {
        let out = render(&pie(vec![("A", 1.0), ("B", 1.0)]));
        assert!(out.contains("size=\"25\" bold fill=\"title\">test</text>"));
    }

    #[test]
    fn a_pie_with_no_slice_is_its_outline() {
        let out = print(&draw(&PieDiagram::default(), &ByCount, &Limits::default()).unwrap());
        assert!(out.contains("fill=\"none\" stroke=\"outline\""));
        assert!(!out.contains("<path") && !out.contains("<text"));
        // The values are all zero: the outline, the title and the
        // legend, a swatch and a label per entry.
        let d = drawing(&pie(vec![("A", 0.0), ("B", 0.0)]));
        assert_eq!(d.shapes.len(), 2 + 4);
        assert!(!print(&d).contains('%'));
        assert_inside(&d);
    }

    #[test]
    fn a_wide_title_widens_the_drawing_around_the_pie() {
        let mut p = pie(vec![("A", 1.0), ("B", 1.0)]);
        // 80 characters at 25, in bold: 1,100 wide.
        p.title = Some("t".repeat(80));
        let d = drawing(&p);
        assert!((d.width - 1180.0).abs() < 0.01, "{}", d.width);
        assert_inside(&d);
        // The title is over the middle of the pie and its legend.
        let Some(title) = labels(&d, TITLE).first().copied() else {
            panic!("a title");
        };
        let left = figures(&d).iter().map(|b| b[0]).fold(f32::MAX, f32::min);
        let swatch = figures(&d).iter().map(|b| b[2]).fold(0.0, f32::max);
        let right = swatch + 6.0 + 6.5;
        let middle = (title[0] + title[2]) / 2.0;
        assert!((middle - (left + right) / 2.0).abs() < 0.6, "{middle}");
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
    fn a_legend_taller_than_the_pie_goes_in_columns() {
        let entries: Vec<(String, f64)> = (0..40).map(|i| (format!("slice {i}"), 1.0)).collect();
        let p = pie(entries.iter().map(|(l, v)| (l.as_str(), *v)).collect());
        let d = drawing(&p);
        // 16 rows of 22 are as tall as the pie allows: 16, 16 and 8.
        let rows = labels(&d, LEGEND);
        let column = |x: f32| rows.iter().filter(|row| row[0] == x).count();
        assert_eq!(rows.len(), 40);
        assert_eq!(
            [column(rows[0][0]), column(rows[16][0]), column(rows[32][0])],
            [16, 16, 8]
        );
        // The first rows of the columns are level.
        assert!(rows[0][1] == rows[16][1] && rows[0][1] == rows[32][1]);
        assert_eq!(d.height, 40.0 + 47.0 + 370.0 + 0.5 + 40.0);
        assert_inside(&d);
        for position in ["left", "top", "bottom", "center"] {
            let mut p = p.clone();
            p.legend_position = Some(position.into());
            assert_inside(&drawing(&p));
        }
    }

    #[test]
    fn a_legend_in_the_center_is_in_the_hole_when_it_fits() {
        let mut p = pie(vec![("A", 1.0), ("B", 1.0)]);
        p.legend_position = Some("center".into());
        p.donut_hole = Some(0.5);
        let d = drawing(&p);
        let pie_box = figures(&d)[0];
        let rows = labels(&d, LEGEND);
        let middle = (pie_box[0] + pie_box[2]) / 2.0;
        assert!(rows.iter().all(|row| (row[0] - middle).abs() < 92.5));
        // With no room there, it is at the right, as with no position.
        for (hole, label) in [(None, "A"), (Some(0.1), "A"), (Some(0.5), LONG)] {
            p.donut_hole = hole;
            p.entries[0].label = label.into();
            let given = drawing(&p);
            let mut right = p.clone();
            right.legend_position = None;
            assert_eq!(given, drawing(&right), "{hole:?} {label}");
        }
    }

    const LONG: &str = "a label that is much longer than the hole is wide";

    #[test]
    fn a_highlighted_slice_is_larger_and_drawn_over_the_others() {
        let plain = pie(vec![("A", 1.0), ("B", 1.0), ("C", 2.0)]);
        let mut p = plain.clone();
        p.highlight = Some("A".into());
        let d = drawing(&p);
        // The first slice goes from the top to the right: 5% further.
        let larger = figures(&d)[named(&d, "slice-1")[0]];
        assert!((larger[3] - larger[1] - 185.0 * 1.05).abs() < 0.01);
        // It has its own line, and comes after the lines of the pie.
        let Shape::Figure(figure) = &d.shapes[named_shapes(&d, "slice-1")[0]] else {
            panic!("a figure");
        };
        assert_eq!(figure.line.map(|line| line.ink.part), Some(SLICE_LINE));
        let last_line = d
            .shapes
            .iter()
            .rposition(|s| matches!(s, Shape::Figure(f) if f.fill.is_none() && f.line.is_some()));
        assert!(Some(named_shapes(&d, "slice-1")[0]) > last_line);
        assert_inside(&d);
        // A name that is no slice's, or the word `hover`, changes
        // nothing.
        for name in ["", "hover", "D", "a"] {
            p.highlight = Some(name.into());
            assert_eq!(drawing(&p), drawing(&plain), "{name}");
        }
    }

    #[test]
    fn the_colors_of_the_author_win() {
        let mut p = pie(vec![("A", 1.0), ("B", 1.0)]);
        let [red, blue, black] = [[255, 0, 0, 255], [0, 0, 255, 255], [0, 0, 0, 255]];
        p.colors.slices[0] = Some(red);
        p.colors.title = Some(blue);
        p.colors.legend = Some(black);
        let d = drawing(&p);
        let out = print(&d);
        // The slice and its swatch.
        assert_eq!(out.matches("fill=\"#ff0000ff\"").count(), 2);
        assert!(out.contains("fill=\"#0000ffff\">test</text>"));
        assert_eq!(out.matches("fill=\"#000000ff\"").count(), 2);
        // The percentage has the part's ink and the fill under it, so
        // that the host takes a color that reads there.
        let over: Vec<_> = d
            .shapes
            .iter()
            .filter_map(|s| match s {
                Shape::Label(l) if l.text == "50%" => Some((l.ink.author, l.over)),
                _ => None,
            })
            .collect();
        assert_eq!(over, [(None, Some(red)), (None, None)]);
        p.colors.percentage = Some(black);
        p.colors.line = Some(blue);
        let out = print(&drawing(&p));
        assert!(out.contains("fill=\"#000000ff\">50%</text>"));
        // The line around the pie is the one between the slices, until
        // it has its own.
        assert_eq!(out.matches("stroke=\"#0000ffff\"").count(), 2);
        p.colors.outline = Some(red);
        let out = print(&drawing(&p));
        assert_eq!(out.matches("stroke=\"#0000ffff\"").count(), 1);
        assert_eq!(out.matches("stroke=\"#ff0000ff\"").count(), 1);
    }

    /// Each text of a part, as the box of its text.
    fn labels(d: &Drawing, part: u16) -> Vec<[f32; 4]> {
        d.shapes
            .iter()
            .filter_map(|s| match s {
                Shape::Label(l) if l.ink.part == part => Some(text_box(l)),
                _ => None,
            })
            .collect()
    }

    /// The measurers of these tests give a text 0.8 of its size above
    /// its baseline and 0.2 under it.
    fn text_box(l: &Label) -> [f32; 4] {
        [l.x, l.y - 0.8 * l.size, l.x + l.width, l.y + 0.2 * l.size]
    }

    /// The box of each figure, by the points of its outline.
    fn figures(d: &Drawing) -> Vec<[f32; 4]> {
        d.shapes
            .iter()
            .filter_map(|s| match s {
                Shape::Figure(f) => Some(figure_box(&f.outline)),
                Shape::Label(_) => None,
            })
            .collect()
    }

    fn figure_box(outline: &Outline) -> [f32; 4] {
        let mut covers = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        let mut point = |x: f32, y: f32| {
            covers = [
                covers[0].min(x),
                covers[1].min(y),
                covers[2].max(x),
                covers[3].max(y),
            ];
        };
        match outline {
            Outline::Rect {
                x,
                y,
                width,
                height,
                ..
            } => {
                point(*x, *y);
                point(x + width, y + height);
            }
            Outline::Ellipse { cx, cy, rx, ry } => {
                point(cx - rx, cy - ry);
                point(cx + rx, cy + ry);
            }
            Outline::Path(segs) => {
                for seg in segs {
                    match *seg {
                        Seg::Move { x, y } | Seg::Line { x, y } | Seg::Cubic { x, y, .. } => {
                            point(x, y);
                        }
                        Seg::Close => {}
                    }
                }
            }
        }
        covers
    }

    /// The figures filled for a part, among the figures of `figures`,
    /// then among the shapes.
    fn named(d: &Drawing, part: &str) -> Vec<usize> {
        let fills = d.shapes.iter().filter_map(|s| match s {
            Shape::Figure(f) => Some(f.fill),
            Shape::Label(_) => None,
        });
        let is = |ink: Ink| d.kind.parts()[usize::from(ink.part)].name == part;
        fills
            .enumerate()
            .filter(|(_, fill)| fill.is_some_and(is))
            .map(|(at, _)| at)
            .collect()
    }

    fn named_shapes(d: &Drawing, part: &str) -> Vec<usize> {
        let is = |ink: Ink| d.kind.parts()[usize::from(ink.part)].name == part;
        (0..d.shapes.len())
            .filter(|at| matches!(&d.shapes[*at], Shape::Figure(f) if f.fill.is_some_and(is)))
            .collect()
    }

    /// The rules of the layout over a wide set of pies: each place of
    /// the legend, each size of the hole, each place of the percentages,
    /// with a slice highlighted or not.
    #[test]
    fn no_text_of_a_pie_is_over_another() {
        let sets: [&[f64]; 7] = [
            &[1.0],
            &[60.0, 40.0],
            &[98.0, 1.0, 1.0],
            &[30.0, 1.0, 1.0, 1.0, 1.0, 66.0],
            &[
                20.0, 16.0, 13.0, 11.0, 9.0, 8.0, 7.0, 5.0, 4.0, 3.0, 2.0, 2.0,
            ],
            &[50.0, 0.3, 49.7],
            &[1.0; 40],
        ];
        let titles = [
            None,
            Some("Pets"),
            Some("A title that is wider than the pie is, and<br>one more line"),
        ];
        let mut wrong: Vec<String> = Vec::new();
        for values in sets {
            for label in ["A", LONG, "two<br>lines"] {
                for hole in [0.0, 0.2, 0.5, 0.7, 0.9] {
                    for text_position in [0.0, 0.4, 0.75, 1.0] {
                        for position in ["right", "left", "top", "bottom", "center"] {
                            for highlight in [None, Some(0), Some(values.len() - 1)] {
                                let name = |at: usize| format!("{at} {label}");
                                let p = PieDiagram {
                                    title: titles[(values.len() + label.len()) % 3]
                                        .map(str::to_string),
                                    entries: values
                                        .iter()
                                        .enumerate()
                                        .map(|(at, value)| PieEntry {
                                            label: name(at),
                                            value: *value,
                                        })
                                        .collect(),
                                    donut_hole: Some(hole),
                                    text_position: Some(text_position),
                                    legend_position: Some(position.into()),
                                    highlight: highlight.map(name),
                                    ..PieDiagram::default()
                                };
                                if let Err(fault) = check_rules(&p) {
                                    wrong.push(format!(
                                        "{fault}: {} values, {label:?}, hole {hole}, text {text_position}, {position}, {highlight:?}",
                                        values.len()
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} pies\n{}",
            wrong.len(),
            wrong[..wrong.len().min(30)].join("\n")
        );
    }

    fn check_rules(p: &PieDiagram) -> Result<(), &'static str> {
        let d = drawing(p);
        assert_inside(&d);
        let over = |a: &[f32; 4], b: &[f32; 4]| {
            a[0] + 0.01 < b[2] && b[0] + 0.01 < a[2] && a[1] + 0.01 < b[3] && b[1] + 0.01 < a[3]
        };
        let mut boxes: Vec<[f32; 4]> = Vec::new();
        for shape in &d.shapes {
            match shape {
                Shape::Label(l) => boxes.push(text_box(l)),
                Shape::Figure(f) if matches!(f.outline, Outline::Rect { .. }) => {
                    boxes.push(figure_box(&f.outline));
                }
                Shape::Figure(_) => {}
            }
        }
        for (first, a) in boxes.iter().enumerate() {
            if boxes[first + 1..].iter().any(|b| over(a, b)) {
                return Err("a text or a swatch is over another");
            }
        }
        // The circle of the pie, and its hole.
        let circles: Vec<[f32; 4]> = d
            .shapes
            .iter()
            .filter_map(|s| match s {
                Shape::Figure(f) if matches!(f.outline, Outline::Ellipse { .. }) => {
                    Some(figure_box(&f.outline))
                }
                _ => None,
            })
            .collect();
        let around = circles
            .iter()
            .copied()
            .max_by(|a, b| a[2].total_cmp(&b[2]))
            .ok_or("no circle")?;
        let (cx, cy) = ((around[0] + around[2]) / 2.0, (around[1] + around[3]) / 2.0);
        let radius = RADIUS as f32;
        let hole = radius * p.donut_hole.unwrap_or(0.0) as f32;
        let largest = if p.highlight.is_some() {
            radius * 1.05
        } else {
            radius
        };
        // The nearest and the farthest point of a box from the center.
        let near = |b: &[f32; 4]| {
            let dx = (b[0] - cx).max(cx - b[2]).max(0.0);
            dx.hypot((b[1] - cy).max(cy - b[3]).max(0.0))
        };
        let far = |b: &[f32; 4]| {
            let dx = (cx - b[0]).abs().max((b[2] - cx).abs());
            dx.hypot((cy - b[1]).abs().max((b[3] - cy).abs()))
        };
        let mut legend = labels(&d, LEGEND);
        legend.extend(figures(&d).iter().zip(d.shapes.iter().filter(|s| {
            matches!(s, Shape::Figure(_))
        })).filter(|(_, s)| {
            matches!(s, Shape::Figure(f) if matches!(f.outline, Outline::Rect { .. }))
        }).map(|(b, _)| *b));
        let beside = legend.iter().all(|b| near(b) >= largest);
        let in_the_hole = legend.iter().all(|b| far(b) <= hole);
        if !beside && !in_the_hole {
            return Err("the legend is over the pie");
        }
        if labels(&d, TITLE).iter().any(|b| near(b) < largest) {
            return Err("the title is over the pie");
        }
        // A ring as wide as the widest percentage holds each of them.
        let percentages = percentages(&d);
        if radius - hole >= 30.0
            && !percentages
                .iter()
                .all(|b| near(b) + 0.01 >= hole && far(b) <= radius + 0.01)
        {
            return Err("a percentage is out of its ring");
        }
        if percentages.is_empty() {
            return Err("no percentage");
        }
        Ok(())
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
        assert!(out.contains(" bold fill=\"legend\">bold</text>"));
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
            Err(Error::Limit(Limit::Shapes { most: 5 }))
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
