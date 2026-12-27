//! The shapes a drawing is made of, and the canvas a layout draws on.
//!
//! A shape has a geometry and names the part of the diagram it belongs
//! to. It has no color: the host gives each part its color when it
//! paints. The one color a shape can have is a color the author of the
//! diagram wrote.

use std::f64::consts::{FRAC_PI_2, TAU};

use crate::error::{Error, Limit};
use crate::label::{self, Span};
use crate::limits::Limits;
use crate::measure::{Extent, Measure};
use crate::Kind;

/// A color the author of a diagram wrote: red, green, blue, opacity.
pub type Color = [u8; 4];

/// A laid-out diagram. The shapes are in painting order, in units where
/// the text of a diagram is 14 units high, inside a box of `width` by
/// `height` whose origin is its top left corner.
#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    pub kind: Kind,
    pub width: f32,
    pub height: f32,
    pub shapes: Vec<Shape>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Figure(Figure),
    Label(Label),
}

/// An outline with a fill, a line, or both: the fill is painted first.
#[derive(Debug, Clone, PartialEq)]
pub struct Figure {
    pub outline: Outline,
    pub fill: Option<Ink>,
    pub line: Option<Line>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outline {
    /// A rectangle whose four corners are rounded by `radius`.
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
    },
    Ellipse {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
    },
    /// Lines and cubic curves. A path starts with a move.
    Path(Vec<Seg>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    Move {
        x: f32,
        y: f32,
    },
    Line {
        x: f32,
        y: f32,
    },
    /// A cubic curve to `(x, y)` with its two control points.
    Cubic {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        x: f32,
        y: f32,
    },
    Close,
}

/// What colors a fill, a line or a label: the part of the diagram, as
/// its index in [`Kind::parts`], and the color the author wrote for it,
/// which wins over the part's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ink {
    pub part: u16,
    pub author: Option<Color>,
}

impl Ink {
    pub(crate) fn of(part: u16) -> Ink {
        Ink { part, author: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub ink: Ink,
    pub width: f32,
    /// The lengths of a dash and of the gap after it. None is a solid
    /// line.
    pub dash: Option<[f32; 2]>,
}

/// One piece of text in one style, on one line. `x` is its left edge,
/// `y` its baseline, and `width` what the host's measurer answered for
/// it: a line with two styles is two labels, the second placed where
/// the first ends.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub text: String,
    pub ink: Ink,
}

/// The largest side of a drawing, and the largest number in one. A host
/// multiplies them by its scale and adds them to its own heights.
const LARGEST_SIDE: f64 = 100_000.0;
const LARGEST_NUMBER: f32 = 1_000_000.0;

/// Which point of a line of text an x names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Anchor {
    Start,
    Middle,
}

/// The size of a text as a layout places it: its widest line, and its
/// count of lines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextSize {
    pub width: f64,
    pub lines: usize,
}

/// A rectangle, as an outline.
pub(crate) fn rect(x: f64, y: f64, width: f64, height: f64, radius: f64) -> Outline {
    Outline::Rect {
        x: x as f32,
        y: y as f32,
        width: width as f32,
        height: height as f32,
        radius: radius as f32,
    }
}

/// A circle, as an outline.
pub(crate) fn circle(cx: f64, cy: f64, r: f64) -> Outline {
    Outline::Ellipse {
        cx: cx as f32,
        cy: cy as f32,
        rx: r as f32,
        ry: r as f32,
    }
}

/// A path under construction. The layouts count in f64, as mermaid-svg
/// does, and a shape keeps f32.
#[derive(Debug, Default)]
pub(crate) struct Path {
    segs: Vec<Seg>,
}

impl Path {
    pub(crate) fn new() -> Path {
        Path::default()
    }

    pub(crate) fn move_to(&mut self, x: f64, y: f64) {
        self.segs.push(Seg::Move {
            x: x as f32,
            y: y as f32,
        });
    }

    pub(crate) fn line_to(&mut self, x: f64, y: f64) {
        self.segs.push(Seg::Line {
            x: x as f32,
            y: y as f32,
        });
    }

    /// Appends the arc of the circle of radius `r` around `(cx, cy)`
    /// from the angle `from` to the angle `to`, in radians, as cubic
    /// curves of a quarter turn at most. The path stands at the arc's
    /// first point. An angle grows clockwise on the page, and an arc
    /// with `to` under `from` turns the other way. An arc is one turn at
    /// most.
    pub(crate) fn arc(&mut self, cx: f64, cy: f64, r: f64, from: f64, to: f64) {
        let sweep = (to - from).clamp(-TAU, TAU);
        if sweep == 0.0 || !sweep.is_finite() {
            return;
        }
        let pieces = (sweep.abs() / FRAC_PI_2).ceil().max(1.0);
        let step = sweep / pieces;
        // The distance of a control point from its end of the piece, in
        // radii: the cubic then leaves and enters along the circle.
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut a = from;
        for _ in 0..pieces as usize {
            let b = a + step;
            let (sa, ca) = a.sin_cos();
            let (sb, cb) = b.sin_cos();
            self.segs.push(Seg::Cubic {
                x1: (cx + r * (ca - k * sa)) as f32,
                y1: (cy + r * (sa + k * ca)) as f32,
                x2: (cx + r * (cb + k * sb)) as f32,
                y2: (cy + r * (sb - k * cb)) as f32,
                x: (cx + r * cb) as f32,
                y: (cy + r * sb) as f32,
            });
            a = b;
        }
    }

    pub(crate) fn close(&mut self) {
        self.segs.push(Seg::Close);
    }

    pub(crate) fn outline(self) -> Outline {
        Outline::Path(self.segs)
    }
}

/// What a layout draws on: it collects the shapes, asks the host's
/// measurer, and counts the shapes against the limit.
pub(crate) struct Canvas<'a> {
    measure: &'a dyn Measure,
    shapes: Vec<Shape>,
    room: usize,
    /// A shape was refused for want of room.
    over: bool,
}

impl<'a> Canvas<'a> {
    pub(crate) fn new(measure: &'a dyn Measure, limits: &Limits) -> Canvas<'a> {
        Canvas {
            measure,
            shapes: Vec::new(),
            room: limits.shapes,
            over: false,
        }
    }

    fn push(&mut self, shape: Shape) {
        if self.shapes.len() >= self.room {
            self.over = true;
            return;
        }
        self.shapes.push(shape);
    }

    /// Adds a figure: `fill` is the part that fills it, `line` the part
    /// that outlines it with its width.
    pub(crate) fn figure(&mut self, outline: Outline, fill: Option<u16>, line: Option<(u16, f64)>) {
        self.push(Shape::Figure(Figure {
            outline,
            fill: fill.map(Ink::of),
            line: line.map(|(part, width)| Line {
                ink: Ink::of(part),
                width: width as f32,
                dash: None,
            }),
        }));
    }

    /// The extent of one piece of text, as the host measures it.
    fn extent(&self, text: &str, size: f64, bold: bool, italic: bool) -> Extent {
        self.measure.text(text, size as f32, bold, italic).clean()
    }

    /// How far under its middle the baseline of a text is, for a text
    /// set at the middle of a height.
    pub(crate) fn drop_of(&self, text: &str, size: f64, bold: bool) -> f64 {
        let extent = self.extent(text, size, bold, false);
        f64::from(extent.ascent - extent.descent) / 2.0
    }

    fn piece_widths(&self, spans: &[Span], size: f64, bold: bool) -> Vec<f64> {
        spans
            .iter()
            .map(|span| {
                f64::from(
                    self.extent(&span.text, size, bold || span.bold, span.italic)
                        .width,
                )
            })
            .collect()
    }

    /// The size of a label as `text` would place it.
    pub(crate) fn text_size(&self, content: &str, size: f64, bold: bool) -> TextSize {
        let lines = label::lines(content);
        let width = lines
            .iter()
            .map(|spans| self.piece_widths(spans, size, bold).iter().sum::<f64>())
            .fold(0.0, f64::max);
        TextSize {
            width,
            lines: lines.len(),
        }
    }

    /// Adds a label. `content` is the text as the source has it: its
    /// line breaks, its codes and its markup are read here. `y` is the
    /// baseline of a text of one line. The lines of a longer text are
    /// set evenly around it, as mermaid-svg sets them.
    pub(crate) fn text(
        &mut self,
        (x, y): (f64, f64),
        anchor: Anchor,
        size: f64,
        bold: bool,
        part: u16,
        content: &str,
    ) {
        let lines = label::lines(content);
        let line_height = label::line_height(size);
        let first = y - (lines.len() as f64 - 1.0) * line_height / 2.0;
        for (index, spans) in lines.iter().enumerate() {
            let widths = self.piece_widths(spans, size, bold);
            let total: f64 = widths.iter().sum();
            let mut left = match anchor {
                Anchor::Start => x,
                Anchor::Middle => x - total / 2.0,
            };
            let baseline = first + index as f64 * line_height;
            for (span, width) in spans.iter().zip(widths) {
                if !span.text.is_empty() {
                    self.push(Shape::Label(Label {
                        x: left as f32,
                        y: baseline as f32,
                        width: width as f32,
                        size: size as f32,
                        bold: bold || span.bold,
                        italic: span.italic,
                        underline: span.underline,
                        text: span.text.clone(),
                        ink: Ink {
                            part,
                            author: span.color,
                        },
                    }));
                }
                left += width;
            }
        }
    }

    /// The drawing, or the limit it passes: more shapes than the host
    /// allows, a number that is not finite, a side or a number too large
    /// to place.
    pub(crate) fn finish(self, kind: Kind, width: f64, height: f64) -> Result<Drawing, Error> {
        if self.over {
            return Err(Error::Limit(Limit::Shapes));
        }
        let side = |v: f64| v.is_finite() && v > 0.0 && v <= LARGEST_SIDE;
        if !side(width) || !side(height) || !self.shapes.iter().all(sound) {
            return Err(Error::Limit(Limit::Size));
        }
        Ok(Drawing {
            kind,
            width: width as f32,
            height: height as f32,
            shapes: self.shapes,
        })
    }
}

/// Whether each number of a shape is one a host can place.
fn sound(shape: &Shape) -> bool {
    let real = |v: f32| v.is_finite() && v.abs() <= LARGEST_NUMBER;
    match shape {
        Shape::Label(label) => {
            real(label.x) && real(label.y) && real(label.width) && real(label.size)
        }
        Shape::Figure(figure) => {
            let line = figure.line.map_or(true, |line| {
                real(line.width) && line.dash.map_or(true, |[on, off]| real(on) && real(off))
            });
            line && match &figure.outline {
                Outline::Rect {
                    x,
                    y,
                    width,
                    height,
                    radius,
                } => [*x, *y, *width, *height, *radius].into_iter().all(real),
                Outline::Ellipse { cx, cy, rx, ry } => [*cx, *cy, *rx, *ry].into_iter().all(real),
                Outline::Path(segs) => segs.iter().all(|seg| match *seg {
                    Seg::Move { x, y } | Seg::Line { x, y } => real(x) && real(y),
                    Seg::Cubic {
                        x1,
                        y1,
                        x2,
                        y2,
                        x,
                        y,
                    } => [x1, y1, x2, y2, x, y].into_iter().all(real),
                    Seg::Close => true,
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::print::{print, ByCount};

    fn canvas(measure: &ByCount) -> Canvas<'_> {
        Canvas::new(measure, &Limits::default())
    }

    #[test]
    fn an_arc_ends_on_its_circle() {
        // A third of a turn from the top of a circle of radius 10 around
        // (20, 20): two pieces, the last one ending on the circle.
        let mut path = Path::new();
        path.move_to(20.0, 10.0);
        path.arc(20.0, 20.0, 10.0, -FRAC_PI_2, -FRAC_PI_2 + TAU / 3.0);
        let Outline::Path(segs) = path.outline() else {
            panic!("a path");
        };
        assert_eq!(segs.len(), 3);
        let Seg::Cubic { x, y, .. } = segs[2] else {
            panic!("a cubic");
        };
        let end = -FRAC_PI_2 + TAU / 3.0;
        assert!((f64::from(x) - (20.0 + 10.0 * end.cos())).abs() < 1e-4);
        assert!((f64::from(y) - (20.0 + 10.0 * end.sin())).abs() < 1e-4);
    }

    #[test]
    fn a_cubic_of_an_arc_stays_on_the_circle() {
        // The middle of a quarter turn drawn as one cubic is within a
        // thousandth of the radius from the circle.
        let mut path = Path::new();
        path.move_to(100.0, 0.0);
        path.arc(0.0, 0.0, 100.0, 0.0, FRAC_PI_2);
        let Outline::Path(segs) = path.outline() else {
            panic!("a path");
        };
        let Seg::Cubic {
            x1,
            y1,
            x2,
            y2,
            x,
            y,
        } = segs[1]
        else {
            panic!("a cubic");
        };
        let mid_x = (100.0 + 3.0 * x1 + 3.0 * x2 + x) / 8.0;
        let mid_y = (3.0 * y1 + 3.0 * y2 + y) / 8.0;
        let radius = (mid_x * mid_x + mid_y * mid_y).sqrt();
        assert!((radius - 100.0).abs() < 0.1, "radius {radius}");
    }

    #[test]
    fn a_full_turn_is_four_cubics_and_a_backward_arc_turns_back() {
        let mut path = Path::new();
        path.move_to(10.0, 0.0);
        path.arc(0.0, 0.0, 10.0, 0.0, TAU);
        path.arc(0.0, 0.0, 10.0, 0.0, -FRAC_PI_2);
        let Outline::Path(segs) = path.outline() else {
            panic!("a path");
        };
        assert_eq!(segs.len(), 6);
        // A quarter turn backward from the right of the circle ends at
        // its top.
        let Seg::Cubic { x, y, .. } = segs[5] else {
            panic!("a cubic");
        };
        assert!(x.abs() < 1e-4 && (y + 10.0).abs() < 1e-4);
    }

    #[test]
    fn a_plain_label_is_one_piece_set_by_its_anchor() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        // ByCount: half the size per character, so "abcd" at 10 is 20.
        canvas.text((100.0, 50.0), Anchor::Start, 10.0, false, 0, "abcd");
        canvas.text((100.0, 50.0), Anchor::Middle, 10.0, false, 0, "abcd");
        let out = print(&canvas.finish(Kind::Pie, 200.0, 100.0).unwrap());
        assert!(out.contains("<text x=\"100\" y=\"50\" width=\"20\""));
        assert!(out.contains("<text x=\"90\" y=\"50\" width=\"20\""));
    }

    #[test]
    fn the_lines_of_a_label_are_set_around_its_baseline() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        canvas.text(
            (0.0, 100.0),
            Anchor::Start,
            14.0,
            false,
            0,
            "line1<br/>line2\\nline3",
        );
        let out = print(&canvas.finish(Kind::Pie, 200.0, 200.0).unwrap());
        // Three lines 18 apart, the second on the baseline given.
        assert!(out.contains("y=\"82\" width=\"35\" size=\"14\" fill=\"title\">line1</text>"));
        assert!(out.contains("y=\"100\" width=\"35\" size=\"14\" fill=\"title\">line2</text>"));
        assert!(out.contains("y=\"118\" width=\"35\" size=\"14\" fill=\"title\">line3</text>"));
        assert!(!out.contains("br"));
    }

    #[test]
    fn a_line_with_two_styles_is_a_label_per_piece() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        canvas.text(
            (0.0, 20.0),
            Anchor::Start,
            10.0,
            false,
            0,
            "ab<b>cd</b><i>ef</i><u>gh</u>",
        );
        let out = print(&canvas.finish(Kind::Pie, 200.0, 100.0).unwrap());
        // A bold piece is a tenth wider for ByCount: 11 where a plain
        // one is 10.
        assert!(out
            .contains("<text x=\"0\" y=\"20\" width=\"10\" size=\"10\" fill=\"title\">ab</text>"));
        assert!(out.contains(
            "<text x=\"10\" y=\"20\" width=\"11\" size=\"10\" bold fill=\"title\">cd</text>"
        ));
        assert!(out.contains(
            "<text x=\"21\" y=\"20\" width=\"10\" size=\"10\" italic fill=\"title\">ef</text>"
        ));
        assert!(out.contains(
            "<text x=\"31\" y=\"20\" width=\"10\" size=\"10\" underline fill=\"title\">gh</text>"
        ));
    }

    #[test]
    fn a_style_is_kept_across_a_line_break() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        canvas.text(
            (0.0, 50.0),
            Anchor::Start,
            14.0,
            false,
            0,
            "<b>line1<br/>line2</b>",
        );
        let out = print(&canvas.finish(Kind::Pie, 200.0, 100.0).unwrap());
        assert_eq!(out.matches(" bold ").count(), 2);
    }

    #[test]
    fn the_color_of_a_span_is_the_author_s() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        canvas.text(
            (0.0, 20.0),
            Anchor::Start,
            10.0,
            false,
            0,
            "<span style=\"color:#ff0000\">r</span><a href=\"http://x\">y</a>",
        );
        let drawing = canvas.finish(Kind::Pie, 200.0, 100.0).unwrap();
        let Shape::Label(red) = &drawing.shapes[0] else {
            panic!("a label");
        };
        assert_eq!(red.ink.author, Some([255, 0, 0, 255]));
        // The text of a link is kept, with no color of its own.
        let Shape::Label(link) = &drawing.shapes[1] else {
            panic!("a label");
        };
        assert_eq!((link.text.as_str(), link.ink.author), ("y", None));
    }

    #[test]
    fn the_size_of_a_text_is_its_widest_line() {
        let measure = ByCount;
        let canvas = canvas(&measure);
        let size = canvas.text_size("ab<br>abcdef<br>a", 10.0, false);
        assert_eq!((size.width, size.lines), (30.0, 3));
        // The tags of a markup take no room.
        assert_eq!(canvas.text_size("<i>ab</i>", 10.0, false).width, 10.0);
    }

    #[test]
    fn a_canvas_refuses_more_shapes_than_its_limit() {
        let measure = ByCount;
        let limits = Limits {
            shapes: 2,
            ..Limits::default()
        };
        let mut canvas = Canvas::new(&measure, &limits);
        for _ in 0..3 {
            canvas.figure(rect(0.0, 0.0, 1.0, 1.0, 0.0), Some(0), None);
        }
        assert_eq!(
            canvas.finish(Kind::Pie, 10.0, 10.0),
            Err(Error::Limit(Limit::Shapes))
        );
    }

    #[test]
    fn a_drawing_with_a_number_that_is_not_finite_is_refused() {
        let measure = ByCount;
        let mut bad = canvas(&measure);
        bad.figure(circle(f64::NAN, 0.0, 1.0), Some(0), None);
        assert_eq!(
            bad.finish(Kind::Pie, 10.0, 10.0),
            Err(Error::Limit(Limit::Size))
        );
        let mut far = canvas(&measure);
        far.figure(rect(0.0, 0.0, 1.0e30, 1.0, 0.0), Some(0), None);
        assert_eq!(
            far.finish(Kind::Pie, 10.0, 10.0),
            Err(Error::Limit(Limit::Size))
        );
        let empty = canvas(&measure);
        assert_eq!(
            empty.finish(Kind::Pie, f64::INFINITY, 10.0),
            Err(Error::Limit(Limit::Size))
        );
        let wide = canvas(&measure);
        assert_eq!(
            wide.finish(Kind::Pie, 100_001.0, 10.0),
            Err(Error::Limit(Limit::Size))
        );
    }

    /// A measurer that answers what no font does.
    struct Wild;

    impl Measure for Wild {
        fn text(&self, _: &str, _: f32, _: bool, _: bool) -> Extent {
            Extent {
                width: f32::NAN,
                ascent: f32::INFINITY,
                descent: -3.0,
            }
        }
    }

    #[test]
    fn a_measure_that_is_not_a_size_counts_as_zero() {
        let mut canvas = Canvas::new(&Wild, &Limits::default());
        canvas.text((5.0, 5.0), Anchor::Middle, 10.0, false, 0, "abc");
        assert_eq!(canvas.drop_of("abc", 10.0, false), 0.0);
        let out = print(&canvas.finish(Kind::Pie, 10.0, 10.0).unwrap());
        assert!(out.contains("<text x=\"5\" y=\"5\" width=\"0\""));
    }
}
