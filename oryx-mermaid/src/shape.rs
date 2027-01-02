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
use crate::measure::{left_to_right, Extent, Measure, Piece, BOLD, REGULAR};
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
    /// The end of a line that the figure is set on, for an arrowhead
    /// or the circle at the end of a link. A host that moves a level or
    /// an upright line to a whole pixel moves the figure as far. None
    /// for a figure alone, and for one on the end of a slope or of a
    /// curve, which a host leaves where it is.
    pub joint: Option<Joint>,
}

/// An end of a line of another figure, and the width of that line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Joint {
    pub x: f32,
    pub y: f32,
    pub width: f32,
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
/// which wins over the part's. `opacity` is the author's too, from 0 to
/// 255: it multiplies the opacity of the color, the part's or the
/// author's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ink {
    pub part: u16,
    pub author: Option<Color>,
    pub opacity: u8,
}

impl Ink {
    pub(crate) fn of(part: u16) -> Ink {
        Ink {
            part,
            author: None,
            opacity: u8::MAX,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub ink: Ink,
    /// A width of zero is no line: a host draws none, and none for an
    /// ink with no opacity.
    pub width: f32,
    /// The lengths of a dash and of the gap after it. None is a solid
    /// line. A dash of more lengths, which an author can write, is
    /// drawn by its first two.
    pub dash: Option<[f32; 2]>,
    /// Whether the ends of the line, and those of its dashes, are
    /// round: half a circle as wide as the line, past each end. A dash
    /// of one unit with round ends is a dot.
    pub round: bool,
}

impl Line {
    pub(crate) fn of(part: u16, width: f64) -> Line {
        Line {
            ink: Ink::of(part),
            width: width as f32,
            dash: None,
            round: false,
        }
    }
}

/// One piece of text in one style, on one line. `x` is its left edge,
/// `y` its baseline, and `width` what the host's measurer answered for
/// it. A line with two styles is two labels or more: its parts, each
/// where the host's measurer set it (`Measure::line`).
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub size: f32,
    /// In the numbers of a font file: 400 is regular, 700 is bold.
    pub weight: u16,
    pub italic: bool,
    /// A host draws the underline with the label, at the label's place
    /// in the painting order.
    pub underline: bool,
    /// The angle of the baseline in degrees, clockwise: the text goes
    /// from (`x`, `y`) along a line turned by it. Zero is a text from
    /// left to right.
    pub turn: f32,
    pub text: String,
    pub ink: Ink,
    /// The fill the author wrote under the label. A host can choose
    /// the color of the text that reads on it.
    pub over: Option<Color>,
    /// What the host's measurer said of this part of its line
    /// ([`Part::tag`](crate::Part::tag)): the host draws the label as
    /// it measured it. Zero when the measurer said nothing.
    pub tag: u32,
}

/// The largest side of a drawing, and the largest number in one. A host
/// multiplies them by its scale and adds them to its own heights.
const LARGEST_SIDE: f64 = 100_000.0;
const LARGEST_NUMBER: f32 = 1_000_000.0;

/// Past this many widths of a line, a host cuts the point of a sharp
/// corner flat: the limit of SVG. The canvas counts the point of a
/// corner under it in the size of a drawing, so a host joins the sides
/// of a path with a miter under this limit.
pub const MITER: f32 = 4.0;

/// Which point of a line of text an x names. The end is the anchor of
/// the labels at the left of an axis, which no type has yet: it is kept
/// here so that a type which needs it leaves the canvas as it is.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Across {
    Start,
    Middle,
    End,
}

/// Which height of a block of text a y names: its top, its middle, its
/// bottom, or the baseline of its first line. The top is the anchor of a
/// text under a point, kept here as the end of a line is.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Down {
    Top,
    Middle,
    Bottom,
    Baseline,
}

/// How a layout asks for a text: its size, its style, its ink, and the
/// fill the author wrote under it. A piece of the text adds its own
/// style, and its color wins over the ink's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextStyle {
    pub size: f64,
    pub weight: u16,
    pub italic: bool,
    pub underline: bool,
    pub ink: Ink,
    pub over: Option<Color>,
}

impl TextStyle {
    pub(crate) fn of(part: u16, size: f64) -> TextStyle {
        TextStyle {
            size,
            weight: REGULAR,
            italic: false,
            underline: false,
            ink: Ink::of(part),
            over: None,
        }
    }

    /// The weight of a piece of the text: bold where its markup says
    /// so, or the one of the whole text.
    fn weight_of(&self, span: &Span) -> u16 {
        if span.style.bold {
            BOLD
        } else {
            self.weight
        }
    }
}

/// A text read and measured: its lines of pieces, and the room it
/// takes. A layout sizes its boxes from it, then places it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Block {
    lines: Vec<BlockLine>,
    style: TextStyle,
    /// The widest line.
    pub width: f64,
    /// From the top of the first line to the bottom of the last.
    pub height: f64,
    /// How far a line rises above its baseline and goes below it: the
    /// largest of the pieces.
    pub ascent: f64,
    pub descent: f64,
    /// Between the baselines of two lines: Mermaid's 18 units for a
    /// text of 14, or the height of the text when it is taller.
    pub pitch: f64,
}

impl Block {
    /// The same text over a fill that the author wrote.
    pub(crate) fn over(&self, over: Option<Color>) -> Block {
        let mut block = self.clone();
        block.style.over = over;
        block
    }

    pub(crate) fn lines(&self) -> usize {
        self.lines.len()
    }
}

/// A line of a block: its parts where the host's measurer set them,
/// and its width.
#[derive(Debug, Clone, PartialEq)]
struct BlockLine {
    parts: Vec<BlockPart>,
    width: f64,
}

/// A part of a line: its text in the style of its piece, its left edge
/// from the left end of the line, its width, and the host's tag.
#[derive(Debug, Clone, PartialEq)]
struct BlockPart {
    span: Span,
    x: f64,
    width: f64,
    tag: u32,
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

/// Two places of a path nearer than this, across or down, are one
/// place, in units. A layout can reach one place by two computations, a
/// hair apart, and a host draws a level or an upright side sharp. It
/// also leaves no side far shorter than a pixel: one painter passes
/// over such a side and joins its two neighbors, where another draws
/// it, and the corner then has another point, up to two widths of the
/// line away.
const HAIR: f32 = 0.01;

/// A number, or the one beside it that it is a hair from.
fn beside(at: f32, other: f32) -> f32 {
    if (at - other).abs() < HAIR {
        other
    } else {
        at
    }
}

/// A path under construction. The layouts count in f64, and a shape
/// keeps f32. Each straight side, the closing one
/// too, is level, upright, or a [`HAIR`] off both at least. A point has
/// the place of the start of its path where it is a hair from it, so
/// the closing side needs no other rule.
#[derive(Debug, Default)]
pub(crate) struct Path {
    segs: Vec<Seg>,
    /// Where the path is, and where its last move went.
    at: (f32, f32),
    start: (f32, f32),
}

impl Path {
    pub(crate) fn new() -> Path {
        Path::default()
    }

    pub(crate) fn move_to(&mut self, x: f64, y: f64) {
        self.at = (x as f32, y as f32);
        self.start = self.at;
        self.segs.push(Seg::Move {
            x: self.at.0,
            y: self.at.1,
        });
    }

    /// A point of the path, on the place of its start where it is a
    /// hair from it.
    fn point(&self, x: f64, y: f64) -> (f32, f32) {
        (
            beside(x as f32, self.start.0),
            beside(y as f32, self.start.1),
        )
    }

    /// A line to a point. A point a hair from where the path is, across
    /// and down, adds no side.
    pub(crate) fn line_to(&mut self, x: f64, y: f64) {
        let to = self.point(x, y);
        // A place of the start is a hair from no other place of the
        // path, so this leaves it as it is.
        let to = (beside(to.0, self.at.0), beside(to.1, self.at.1));
        if to == self.at {
            return;
        }
        self.at = to;
        self.segs.push(Seg::Line { x: to.0, y: to.1 });
    }

    /// A cubic curve to `to`, with its two control points.
    pub(crate) fn curve_to(&mut self, a: (f64, f64), b: (f64, f64), to: (f64, f64)) {
        self.at = self.point(to.0, to.1);
        self.segs.push(Seg::Cubic {
            x1: a.0 as f32,
            y1: a.1 as f32,
            x2: b.0 as f32,
            y2: b.1 as f32,
            x: self.at.0,
            y: self.at.1,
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
            self.at = self.point(cx + r * cb, cy + r * sb);
            self.segs.push(Seg::Cubic {
                x1: (cx + r * (ca - k * sa)) as f32,
                y1: (cy + r * (sa + k * ca)) as f32,
                x2: (cx + r * (cb + k * sb)) as f32,
                y2: (cy + r * (sb - k * cb)) as f32,
                x: self.at.0,
                y: self.at.1,
            });
            a = b;
        }
    }

    /// Closes the path with a side back to its start. A line that ends
    /// on the start is taken away: the closing side replaces it.
    pub(crate) fn close(&mut self) {
        if self.at == self.start && matches!(self.segs.last(), Some(Seg::Line { .. })) {
            self.segs.pop();
        }
        self.at = self.start;
        self.segs.push(Seg::Close);
    }

    pub(crate) fn outline(self) -> Outline {
        Outline::Path(self.segs)
    }
}

/// What a layout draws on. It reads and measures each text once with
/// the host's measurer, collects the shapes, keeps the box of what was
/// drawn, and counts the shapes against the limit.
pub(crate) struct Canvas<'a> {
    measure: &'a dyn Measure,
    shapes: Vec<Shape>,
    most: usize,
    /// The box of what was drawn: left, top, right, bottom.
    reach: Option<[f64; 4]>,
}

impl<'a> Canvas<'a> {
    pub(crate) fn new(measure: &'a dyn Measure, limits: &Limits) -> Canvas<'a> {
        Canvas {
            measure,
            shapes: Vec::new(),
            most: limits.shapes,
            reach: None,
        }
    }

    /// Adds a shape with the box it covers. A shape too many is the
    /// error of the limit, and so is a number that is not finite or is
    /// too large to place, and a text with no size: a layout passes
    /// the error on and stops.
    fn push(&mut self, shape: Shape, covers: Option<[f64; 4]>) -> Result<(), Error> {
        if self.shapes.len() >= self.most {
            return Err(Error::Limit(Limit::Shapes { most: self.most }));
        }
        if !sound(&shape) || covers.is_some_and(|covers| !covers.iter().all(|v| v.is_finite())) {
            return Err(Error::Limit(Limit::Size));
        }
        if let Some(covers) = covers {
            self.reach = Some(match self.reach {
                None => covers,
                Some(reach) => [
                    reach[0].min(covers[0]),
                    reach[1].min(covers[1]),
                    reach[2].max(covers[2]),
                    reach[3].max(covers[3]),
                ],
            });
        }
        self.shapes.push(shape);
        Ok(())
    }

    /// Adds a figure with the ink of its fill and its line.
    pub(crate) fn figure(
        &mut self,
        outline: Outline,
        fill: Option<Ink>,
        line: Option<Line>,
    ) -> Result<(), Error> {
        self.joined(outline, fill, line, None)
    }

    /// The same for a figure set on the end of a level or an upright
    /// line.
    pub(crate) fn joined(
        &mut self,
        outline: Outline,
        fill: Option<Ink>,
        line: Option<Line>,
        joint: Option<Joint>,
    ) -> Result<(), Error> {
        let figure = Figure {
            outline,
            fill,
            line,
            joint,
        };
        let covers = figure_box(&figure);
        self.push(Shape::Figure(figure), covers)
    }

    /// Reads a text and measures it. `content` is the text as the
    /// source has it: its line breaks, its codes and its markup are
    /// read here, once, and each piece is measured once.
    pub(crate) fn block(&self, content: &str, style: &TextStyle) -> Block {
        self.wrapped(content, style, f64::INFINITY)
    }

    /// The same for a text whose lines are cut between two words when
    /// they are wider than `most`. A word that is wider is whole.
    pub(crate) fn wrapped(&self, content: &str, style: &TextStyle, most: f64) -> Block {
        let (mut ascent, mut descent, mut width) = (0.0f64, 0.0f64, 0.0f64);
        let mut lines = Vec::new();
        let mut add = |(line, extent): (BlockLine, Extent)| {
            ascent = ascent.max(f64::from(extent.ascent));
            descent = descent.max(f64::from(extent.descent));
            width = width.max(line.width);
            lines.push(line);
        };
        for spans in label::lines(content) {
            let text: String = spans.iter().map(|span| span.text.as_str()).collect();
            let left = self.measure.reads_left(&text);
            let whole = self.line(&spans, style, left);
            if whole.0.width <= most {
                add(whole);
            } else {
                for spans in self.cut(&spans, style, most) {
                    add(self.line(&spans, style, left));
                }
            }
        }
        let pitch = label::line_height(style.size).max(ascent + descent);
        Block {
            height: ascent + descent + (lines.len() as f64 - 1.0) * pitch,
            lines,
            style: *style,
            width,
            ascent,
            descent,
            pitch,
        }
    }

    /// A line of a text, as the host's measurer sets it.
    fn line(&self, spans: &[Span], style: &TextStyle, left: bool) -> (BlockLine, Extent) {
        let size = style.size as f32;
        let pieces: Vec<Piece<'_>> = spans
            .iter()
            .map(|span| Piece {
                text: &span.text,
                weight: style.weight_of(span),
                italic: style.italic || span.style.italic,
            })
            .collect();
        // The order of a line is the host's. An answer that cannot be
        // placed is taken as none.
        let row = self
            .measure
            .line(&pieces, size, left)
            .placed(&pieces)
            .unwrap_or_else(|| left_to_right(self.measure, &pieces, size));
        let parts = row
            .parts
            .iter()
            .map(|part| {
                let span = &spans[part.piece];
                BlockPart {
                    span: Span {
                        text: span.text[part.bytes.clone()].to_string(),
                        style: span.style,
                    },
                    x: f64::from(part.x),
                    width: f64::from(part.width),
                    tag: part.tag,
                }
            })
            .collect();
        let line = BlockLine {
            parts,
            width: f64::from(row.extent.width),
        };
        (line, row.extent)
    }

    /// A line cut between its words: each part has as many as go in
    /// `most`, and one at least. The blanks at a cut are left out.
    fn cut(&self, spans: &[Span], style: &TextStyle, most: f64) -> Vec<Vec<Span>> {
        let width = |spans: &[Span]| {
            let widths = spans.iter().map(|span| {
                let italic = style.italic || span.style.italic;
                let weight = style.weight_of(span);
                let size = style.size as f32;
                let extent = self.measure.text(&span.text, size, weight, italic);
                f64::from(extent.clean().width)
            });
            widths.sum::<f64>()
        };
        let mut lines = Vec::new();
        let (mut line, mut reach): (Vec<Span>, f64) = (Vec::new(), 0.0);
        let mut blanks: Vec<Span> = Vec::new();
        for word in label::words(spans) {
            let (wide, gap) = (width(&word.spans), width(&blanks));
            if !line.is_empty() && reach + gap + wide > most {
                lines.push(std::mem::take(&mut line));
                reach = 0.0;
            } else {
                line.append(&mut blanks);
                reach += gap;
            }
            line.extend(word.spans);
            reach += wide;
            blanks = word.blanks;
        }
        lines.push(line);
        // Two pieces in one style are one piece, which the host shapes
        // whole.
        for line in &mut lines {
            line.dedup_by(|next, last| {
                let same = next.style == last.style;
                if same {
                    last.text.push_str(&next.text);
                }
                same
            });
        }
        lines
    }

    /// Draws a block of text from left to right. `across` says which
    /// point of each line `x` names, and `down` which height of the
    /// block `y` names.
    pub(crate) fn place(
        &mut self,
        block: &Block,
        at: (f64, f64),
        across: Across,
        down: Down,
    ) -> Result<(), Error> {
        self.place_turned(block, at, across, down, 0.0)
    }

    /// Draws a block of text turned by `degrees`, clockwise, about the
    /// point `(x, y)` that its anchors name.
    pub(crate) fn place_turned(
        &mut self,
        block: &Block,
        (x, y): (f64, f64),
        across: Across,
        down: Down,
        degrees: f64,
    ) -> Result<(), Error> {
        let style = &block.style;
        // The baseline of the first line, from the point.
        let first = match down {
            Down::Top => block.ascent,
            Down::Middle => block.ascent - block.height / 2.0,
            Down::Bottom => block.ascent - block.height,
            Down::Baseline => 0.0,
        };
        let (sin, cos) = degrees.to_radians().sin_cos();
        // A place of the block before its turn, from the point, on the
        // drawing.
        let turned = |dx: f64, dy: f64| (x + dx * cos - dy * sin, y + dx * sin + dy * cos);
        for (index, line) in block.lines.iter().enumerate() {
            let baseline = first + index as f64 * block.pitch;
            let start = match across {
                Across::Start => 0.0,
                Across::Middle => -line.width / 2.0,
                Across::End => -line.width,
            };
            for part in &line.parts {
                let span = &part.span;
                let (left, right) = (start + part.x, start + part.x + part.width);
                let (label_x, label_y) = turned(left, baseline);
                let corners = [
                    turned(left, baseline - block.ascent),
                    turned(right, baseline - block.ascent),
                    turned(right, baseline + block.descent),
                    turned(left, baseline + block.descent),
                ];
                let covers = corners.iter().fold(
                    [
                        f64::INFINITY,
                        f64::INFINITY,
                        f64::NEG_INFINITY,
                        f64::NEG_INFINITY,
                    ],
                    |covers, &(cx, cy)| {
                        [
                            covers[0].min(cx),
                            covers[1].min(cy),
                            covers[2].max(cx),
                            covers[3].max(cy),
                        ]
                    },
                );
                self.push(
                    Shape::Label(Label {
                        x: label_x as f32,
                        y: label_y as f32,
                        width: part.width as f32,
                        size: style.size as f32,
                        weight: style.weight_of(span),
                        italic: style.italic || span.style.italic,
                        underline: style.underline || span.style.underline,
                        turn: degrees as f32,
                        text: span.text.clone(),
                        ink: Ink {
                            author: span.style.color.or(style.ink.author),
                            ..style.ink
                        },
                        over: style.over,
                        tag: part.tag,
                    }),
                    Some(covers),
                )?;
            }
        }
        Ok(())
    }

    /// The drawing: the box of what was drawn with `margin` around it,
    /// its top left corner at the origin. A side that is not finite, is
    /// zero or is too large to place is the error of the limit.
    pub(crate) fn finish(mut self, kind: Kind, margin: f64) -> Result<Drawing, Error> {
        let [left, top, right, bottom] = self.reach.unwrap_or([0.0; 4]);
        let width = right - left + 2.0 * margin;
        let height = bottom - top + 2.0 * margin;
        let side = |v: f64| v.is_finite() && v > 0.0 && v <= LARGEST_SIDE;
        if !side(width) || !side(height) {
            return Err(Error::Limit(Limit::Size));
        }
        let (dx, dy) = ((margin - left) as f32, (margin - top) as f32);
        for shape in &mut self.shapes {
            shift(shape, dx, dy);
        }
        if !self.shapes.iter().all(sound) {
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

/// Whether an ink can show: its opacity, and the author's color when
/// there is one. The color of a part is the host's.
fn shows(ink: Ink) -> bool {
    ink.opacity > 0 && ink.author.map_or(true, |color| color[3] > 0)
}

/// A box grown to hold a point.
fn grown(covers: Option<[f64; 4]>, x: f64, y: f64) -> Option<[f64; 4]> {
    Some(match covers {
        None => [x, y, x, y],
        Some([left, top, right, bottom]) => [left.min(x), top.min(y), right.max(x), bottom.max(y)],
    })
}

/// A direction as a vector of length one. None for no direction.
fn unit(dx: f64, dy: f64) -> Option<(f64, f64)> {
    let length = dx.hypot(dy);
    (length.is_finite() && length > 0.0).then_some((dx / length, dy / length))
}

/// The point of the corner at `vertex`, where a line comes along `came`
/// and leaves along `leaves`, `half` its width on each side. A miter is
/// as long as the line is wide over the sine of half the corner's
/// angle, and its point is half of that from the vertex. None where a
/// host cuts the corner flat, past [`MITER`], and where the path goes
/// straight on.
fn corner_point(
    vertex: (f64, f64),
    came: (f64, f64),
    leaves: (f64, f64),
    half: f64,
) -> Option<(f64, f64)> {
    let dot = came.0 * leaves.0 + came.1 * leaves.1;
    let sine = ((1.0 + dot) / 2.0).max(0.0).sqrt();
    if sine * f64::from(MITER) < 1.0 {
        return None;
    }
    let (out_x, out_y) = unit(came.0 - leaves.0, came.1 - leaves.1)?;
    let reach = half / sine;
    Some((vertex.0 + out_x * reach, vertex.1 + out_y * reach))
}

/// The corners of a path being walked: the direction it left its start
/// with, and the one it came to its last point with.
#[derive(Default)]
struct Corners {
    first: Option<(f64, f64)>,
    last: Option<(f64, f64)>,
}

impl Corners {
    /// A side that leaves `at` along `leaves` and ends along `comes`:
    /// the point of the corner it makes at `at` with the side before
    /// it. A side with no length is no side.
    fn side(
        &mut self,
        at: (f64, f64),
        leaves: Option<(f64, f64)>,
        comes: Option<(f64, f64)>,
        half: f64,
    ) -> Option<(f64, f64)> {
        let (leaves, comes) = (leaves?, comes?);
        let point = self
            .last
            .and_then(|came| corner_point(at, came, leaves, half));
        self.first.get_or_insert(leaves);
        self.last = Some(comes);
        point
    }

    /// The corner where a closed path meets its start. The ends of an
    /// open path have none: a host cuts them square.
    fn closed(&mut self, start: (f64, f64), half: f64) -> Option<(f64, f64)> {
        let point = match (self.last, self.first) {
            (Some(came), Some(leaves)) => corner_point(start, came, leaves, half),
            _ => None,
        };
        *self = Corners::default();
        point
    }
}

/// The box a figure covers: its outline, half its line around it, and
/// the points of the corners of a path, which reach further. A line
/// that a host does not draw, with no width or no opacity, adds
/// nothing. None for a path with no point.
fn figure_box(figure: &Figure) -> Option<[f64; 4]> {
    let half = figure
        .line
        .filter(|line| line.width > 0.0 && shows(line.ink))
        .map_or(0.0, |line| f64::from(line.width) / 2.0);
    let mut covers: Option<[f64; 4]> = None;
    let mut add = |x: f64, y: f64| covers = grown(covers, x, y);
    // The points of the corners are where the ink ends: no half line
    // is counted around them.
    let mut points: Option<[f64; 4]> = None;
    let mut point = |corner: Option<(f64, f64)>| {
        if let Some((x, y)) = corner {
            points = grown(points, x, y);
        }
    };
    match &figure.outline {
        &Outline::Rect {
            x,
            y,
            width,
            height,
            ..
        } => {
            add(f64::from(x), f64::from(y));
            add(
                f64::from(x) + f64::from(width),
                f64::from(y) + f64::from(height),
            );
        }
        &Outline::Ellipse { cx, cy, rx, ry } => {
            let (rx, ry) = (f64::from(rx).abs(), f64::from(ry).abs());
            add(f64::from(cx) - rx, f64::from(cy) - ry);
            add(f64::from(cx) + rx, f64::from(cy) + ry);
        }
        Outline::Path(segs) => {
            // Where the path is, and where its last move went.
            let mut at = (0.0f64, 0.0f64);
            let mut start = at;
            let mut corners = Corners::default();
            for seg in segs {
                match *seg {
                    Seg::Move { x, y } => {
                        at = (f64::from(x), f64::from(y));
                        start = at;
                        corners = Corners::default();
                        add(at.0, at.1);
                    }
                    Seg::Line { x, y } => {
                        let to = (f64::from(x), f64::from(y));
                        let way = unit(to.0 - at.0, to.1 - at.1);
                        point(corners.side(at, way, way, half));
                        at = to;
                        add(at.0, at.1);
                    }
                    Seg::Cubic {
                        x1,
                        y1,
                        x2,
                        y2,
                        x,
                        y,
                    } => {
                        let xs = [at.0, f64::from(x1), f64::from(x2), f64::from(x)];
                        let ys = [at.1, f64::from(y1), f64::from(y2), f64::from(y)];
                        // A curve reaches furthest at its end or where
                        // it turns back, not at its control points.
                        for t in turns(xs).into_iter().chain(turns(ys)).flatten() {
                            add(along(xs, t), along(ys, t));
                        }
                        // A curve leaves and comes along its control
                        // points, or along the next point when one is
                        // on its end.
                        let leaves = unit(xs[1] - xs[0], ys[1] - ys[0])
                            .or_else(|| unit(xs[2] - xs[0], ys[2] - ys[0]))
                            .or_else(|| unit(xs[3] - xs[0], ys[3] - ys[0]));
                        let comes = unit(xs[3] - xs[2], ys[3] - ys[2])
                            .or_else(|| unit(xs[3] - xs[1], ys[3] - ys[1]))
                            .or_else(|| unit(xs[3] - xs[0], ys[3] - ys[0]));
                        point(corners.side(at, leaves, comes, half));
                        at = (xs[3], ys[3]);
                        add(at.0, at.1);
                    }
                    Seg::Close => {
                        // The line back to the start, then the corner
                        // the path makes there.
                        let back = unit(start.0 - at.0, start.1 - at.1);
                        point(corners.side(at, back, back, half));
                        point(corners.closed(start, half));
                        at = start;
                    }
                }
            }
        }
    }
    let lined = covers
        .map(|[left, top, right, bottom]| [left - half, top - half, right + half, bottom + half]);
    match (lined, points) {
        (Some(lined), Some(points)) => Some([
            lined[0].min(points[0]),
            lined[1].min(points[1]),
            lined[2].max(points[2]),
            lined[3].max(points[3]),
        ]),
        (lined, _) => lined,
    }
}

/// Where a cubic curve through four numbers turns back, between its
/// ends: the roots of its derivative in (0, 1).
fn turns([p0, p1, p2, p3]: [f64; 4]) -> [Option<f64>; 2] {
    let a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
    let b = 2.0 * (p0 - 2.0 * p1 + p2);
    let c = p1 - p0;
    let inside = |t: f64| Some(t).filter(|t| *t > 0.0 && *t < 1.0);
    if a.abs() < 1e-9 {
        // A parabola in this number: one turn at most.
        let turn = if b.abs() < 1e-9 { None } else { inside(-c / b) };
        return [turn, None];
    }
    let under = b * b - 4.0 * a * c;
    if under < 0.0 {
        return [None, None];
    }
    let root = under.sqrt();
    [
        inside((-b + root) / (2.0 * a)),
        inside((-b - root) / (2.0 * a)),
    ]
}

/// The number of a cubic curve at `t`.
fn along([p0, p1, p2, p3]: [f64; 4], t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
}

/// Moves a shape by (`dx`, `dy`).
fn shift(shape: &mut Shape, dx: f32, dy: f32) {
    match shape {
        Shape::Label(label) => {
            label.x += dx;
            label.y += dy;
        }
        Shape::Figure(figure) => {
            if let Some(joint) = &mut figure.joint {
                joint.x += dx;
                joint.y += dy;
            }
            match &mut figure.outline {
                Outline::Rect { x, y, .. } => {
                    *x += dx;
                    *y += dy;
                }
                Outline::Ellipse { cx, cy, .. } => {
                    *cx += dx;
                    *cy += dy;
                }
                Outline::Path(segs) => {
                    for seg in segs {
                        match seg {
                            Seg::Move { x, y } | Seg::Line { x, y } => {
                                *x += dx;
                                *y += dy;
                            }
                            Seg::Cubic {
                                x1,
                                y1,
                                x2,
                                y2,
                                x,
                                y,
                            } => {
                                *x1 += dx;
                                *y1 += dy;
                                *x2 += dx;
                                *y2 += dy;
                                *x += dx;
                                *y += dy;
                            }
                            Seg::Close => {}
                        }
                    }
                }
            }
        }
    }
}

/// Whether each number of a shape is one a host can place: finite and
/// not too large, and for a text a size above zero, which a shaper
/// asks.
fn sound(shape: &Shape) -> bool {
    let real = |v: f32| v.is_finite() && v.abs() <= LARGEST_NUMBER;
    match shape {
        Shape::Label(label) => {
            [label.x, label.y, label.width, label.size, label.turn]
                .into_iter()
                .all(real)
                && label.size > 0.0
        }
        Shape::Figure(figure) => {
            let line = figure.line.map_or(true, |line| {
                real(line.width) && line.dash.map_or(true, |[on, off]| real(on) && real(off))
            });
            let joint = figure.joint.map_or(true, |joint| {
                [joint.x, joint.y, joint.width].into_iter().all(real)
            });
            line && joint
                && match &figure.outline {
                    Outline::Rect {
                        x,
                        y,
                        width,
                        height,
                        radius,
                    } => [*x, *y, *width, *height, *radius].into_iter().all(real),
                    Outline::Ellipse { cx, cy, rx, ry } => {
                        [*cx, *cy, *rx, *ry].into_iter().all(real)
                    }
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
    use crate::measure::{Extent, Part, Row};
    use crate::print::{print, ByCount};
    use std::cell::Cell;

    fn canvas(measure: &ByCount) -> Canvas<'_> {
        Canvas::new(measure, &Limits::default())
    }

    /// A canvas with a frame of 200 by 200 from the origin on it: with
    /// no margin, a shape inside the frame keeps the place it is given.
    fn framed(measure: &dyn Measure) -> Canvas<'_> {
        let mut canvas = Canvas::new(measure, &Limits::default());
        canvas
            .figure(rect(0.0, 0.0, 200.0, 200.0, 0.0), Some(Ink::of(0)), None)
            .unwrap();
        canvas
    }

    fn style(size: f64) -> TextStyle {
        TextStyle::of(0, size)
    }

    fn labels(drawing: &Drawing) -> Vec<&Label> {
        drawing
            .shapes
            .iter()
            .filter_map(|shape| match shape {
                Shape::Label(label) => Some(label),
                Shape::Figure(_) => None,
            })
            .collect()
    }

    fn close(found: f32, wanted: f32) -> bool {
        (found - wanted).abs() < 0.01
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
        let mut canvas = framed(&measure);
        // ByCount: half the size per character, so "abcd" at 10 is 20.
        let block = canvas.block("abcd", &style(10.0));
        for across in [Across::Start, Across::Middle, Across::End] {
            canvas
                .place(&block, (100.0, 50.0), across, Down::Baseline)
                .unwrap();
        }
        let out = print(&canvas.finish(Kind::Pie, 0.0).unwrap());
        assert!(out.contains("<text x=\"100\" y=\"50\" width=\"20\""));
        assert!(out.contains("<text x=\"90\" y=\"50\" width=\"20\""));
        assert!(out.contains("<text x=\"80\" y=\"50\" width=\"20\""));
    }

    #[test]
    fn a_block_is_set_by_its_top_its_middle_its_bottom_or_its_first_baseline() {
        // Two lines at 14 for ByCount: 11.2 above a baseline, 2.8 under
        // it, 18 between the two, 32 in all.
        let baselines = |down: Down| {
            let measure = ByCount;
            let mut canvas = framed(&measure);
            let block = canvas.block("a<br>b", &style(14.0));
            canvas
                .place(&block, (0.0, 100.0), Across::Start, down)
                .unwrap();
            let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
            let ys: Vec<f32> = labels(&drawing).iter().map(|label| label.y).collect();
            (ys[0], ys[1])
        };
        for (down, first) in [
            (Down::Top, 111.2),
            (Down::Middle, 95.2),
            (Down::Bottom, 79.2),
            (Down::Baseline, 100.0),
        ] {
            let (one, two) = baselines(down);
            assert!(close(one, first) && close(two, first + 18.0), "{down:?}");
        }
    }

    #[test]
    fn the_lines_of_a_label_are_read_at_its_breaks() {
        let measure = ByCount;
        let mut canvas = framed(&measure);
        let block = canvas.block("line1<br/>line2\\nline3", &style(14.0));
        canvas
            .place(&block, (0.0, 100.0), Across::Start, Down::Baseline)
            .unwrap();
        let out = print(&canvas.finish(Kind::Pie, 0.0).unwrap());
        assert!(out.contains("y=\"100\" width=\"35\" size=\"14\" fill=\"title\">line1</text>"));
        assert!(out.contains("y=\"118\" width=\"35\" size=\"14\" fill=\"title\">line2</text>"));
        assert!(out.contains("y=\"136\" width=\"35\" size=\"14\" fill=\"title\">line3</text>"));
        assert!(!out.contains("br"));
    }

    #[test]
    fn a_line_with_two_styles_is_a_label_per_piece() {
        let measure = ByCount;
        let mut canvas = framed(&measure);
        let block = canvas.block("ab<b>cd</b><i>ef</i><u>gh</u>", &style(10.0));
        canvas
            .place(&block, (0.0, 20.0), Across::Start, Down::Baseline)
            .unwrap();
        let out = print(&canvas.finish(Kind::Pie, 0.0).unwrap());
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

    /// A measurer that answers a line with what a function gives.
    struct Answers<F: Fn(&[Piece<'_>]) -> Row>(F);

    impl<F: Fn(&[Piece<'_>]) -> Row> Measure for Answers<F> {
        fn text(&self, text: &str, size: f32, weight: u16, italic: bool) -> Extent {
            ByCount.text(text, size, weight, italic)
        }

        fn line(&self, pieces: &[Piece<'_>], _: f32, _: bool) -> Row {
            (self.0)(pieces)
        }
    }

    /// The labels of a text of size 10 placed by its start at (0, 20).
    fn set(text: &str, measure: &dyn Measure) -> Vec<Label> {
        let mut canvas = framed(measure);
        let block = canvas.block(text, &style(10.0));
        canvas
            .place(&block, (0.0, 20.0), Across::Start, Down::Baseline)
            .unwrap();
        let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
        labels(&drawing).into_iter().cloned().collect()
    }

    #[test]
    fn the_parts_of_a_line_are_where_the_measurer_sets_them() {
        // A host that reads from right to left: the last piece first,
        // and each piece in two parts, its end before its start.
        let reversed = Answers(|pieces: &[Piece<'_>]| {
            let mut row = Row::default();
            for (index, piece) in pieces.iter().enumerate().rev() {
                for bytes in [1..2, 0..1] {
                    let width = ByCount
                        .text(&piece.text[bytes.clone()], 10.0, piece.weight, false)
                        .width;
                    row.parts.push(Part {
                        piece: index,
                        bytes,
                        x: row.extent.width,
                        width,
                        tag: 0,
                    });
                    row.extent.width += width;
                }
            }
            row.extent.ascent = 8.0;
            row.extent.descent = 2.0;
            row
        });
        let found: Vec<(String, f32, f32, u16)> = set("ab<b>cd</b>", &reversed)
            .into_iter()
            .map(|label| (label.text, label.x, label.width, label.weight))
            .collect();
        let wanted = [
            ("d", 0.0, 5.5, BOLD),
            ("c", 5.5, 5.5, BOLD),
            ("b", 11.0, 5.0, REGULAR),
            ("a", 16.0, 5.0, REGULAR),
        ]
        .map(|(text, x, width, weight)| (text.to_string(), x, width, weight));
        assert_eq!(found, wanted);
        // A shaper can set a part a hair left of the start of its line.
        let hair = Answers(|pieces: &[Piece<'_>]| {
            let mut row = left_to_right(&ByCount, pieces, 10.0);
            row.parts.reverse();
            row.parts[0].x = -1.0e-6;
            row.parts[1].x = 11.0;
            row
        });
        let found = set("ab<b>cd</b>", &hair);
        assert_eq!(found[0].text, "cd");
        assert_eq!(found[1].text, "ab");
        assert!(close(found[1].x - found[0].x, 11.0));
    }

    #[test]
    fn an_answer_that_cannot_be_placed_is_set_from_left_to_right() {
        let text = "\u{e9}<b>cd</b>";
        let wanted = set(text, &ByCount);
        assert_eq!(wanted.len(), 2);
        let spoils: [fn(&mut Row); 7] = [
            // A piece the line does not have.
            |row| row.parts[0].piece = 2,
            // Bytes past the end of the text.
            |row| row.parts[1].bytes = 0..3,
            // A character cut in two.
            |row| {
                row.parts[0].bytes = 0..1;
                row.parts.push(Part {
                    piece: 0,
                    bytes: 1..2,
                    x: 0.0,
                    width: 1.0,
                    tag: 0,
                });
            },
            // A piece left out.
            |row| {
                row.parts.pop();
            },
            // A piece twice.
            |row| {
                let again = row.parts[0].clone();
                row.parts.push(again);
            },
            // A place and a width that are no sizes.
            |row| row.parts[0].x = f32::NAN,
            |row| row.parts[1].width = -1.0,
        ];
        for (index, spoil) in spoils.iter().enumerate() {
            let measure = Answers(|pieces: &[Piece<'_>]| {
                let mut row = left_to_right(&ByCount, pieces, 10.0);
                spoil(&mut row);
                row
            });
            assert_eq!(set(text, &measure), wanted, "answer {index}");
        }
    }

    #[test]
    fn the_tag_of_a_part_is_in_its_label() {
        let tagged = Answers(|pieces: &[Piece<'_>]| {
            let mut row = left_to_right(&ByCount, pieces, 10.0);
            for (index, part) in row.parts.iter_mut().enumerate() {
                part.tag = 7 + index as u32;
            }
            row
        });
        let found: Vec<(String, u32)> = set("ab<b>cd</b>", &tagged)
            .into_iter()
            .map(|label| (label.text, label.tag))
            .collect();
        assert_eq!(found, [("ab".to_string(), 7), ("cd".to_string(), 8)]);
        // A line that the crate sets has no tag.
        assert!(set("ab<b>cd</b>", &ByCount)
            .iter()
            .all(|label| label.tag == 0));
    }

    #[test]
    fn a_part_with_no_byte_is_no_part() {
        // A host that reads from right to left, and answers a part for
        // each piece it was given, one with no byte among them: its
        // order is kept.
        let reversed = Answers(|pieces: &[Piece<'_>]| {
            let mut row = left_to_right(&ByCount, pieces, 10.0);
            row.parts.reverse();
            row.parts[0].x = 0.0;
            row.parts[1].x = 11.0;
            row.parts.push(Part {
                piece: 1,
                bytes: 2..2,
                x: 21.0,
                width: 0.0,
                tag: 0,
            });
            row
        });
        let found: Vec<(String, f32)> = set("ab<b>cd</b>", &reversed)
            .into_iter()
            .map(|label| (label.text, label.x))
            .collect();
        assert_eq!(found, [("cd".to_string(), 0.0), ("ab".to_string(), 11.0)]);
    }

    #[test]
    fn a_line_is_as_wide_as_its_parts_reach() {
        let width = |extent: f32| {
            let measure = Answers(move |pieces: &[Piece<'_>]| {
                let mut row = left_to_right(&ByCount, pieces, 10.0);
                row.extent.width = extent;
                row
            });
            let width = framed(&measure).block("ab<b>cd</b>", &style(10.0)).width;
            width as f32
        };
        // A host that sets the parts and leaves the width at zero.
        assert!(close(width(0.0), 21.0), "{}", width(0.0));
        // A width past the parts is the host's.
        assert!(close(width(30.0), 30.0), "{}", width(30.0));
    }

    /// The lines of a text of size 10 in a width, where a letter is 5
    /// wide.
    fn wrapped(text: &str, most: f64) -> Vec<String> {
        let block = framed(&ByCount).wrapped(text, &style(10.0), most);
        let line = |line: &BlockLine| {
            let parts = line.parts.iter().map(|part| part.span.text.as_str());
            parts.collect::<String>()
        };
        block.lines.iter().map(line).collect()
    }

    #[test]
    fn a_long_line_is_cut_between_its_words() {
        assert_eq!(wrapped("one two three", 40.0), ["one two", "three"]);
        assert_eq!(wrapped("one two three", 35.0), ["one two", "three"]);
        assert_eq!(wrapped("one two three", 34.0), ["one", "two", "three"]);
        assert_eq!(
            wrapped("one two<br>three four", 40.0),
            ["one two", "three", "four"]
        );
        // A word wider than the line is whole, and a blank that does not
        // break a line does not.
        assert_eq!(wrapped("a wonderful day", 20.0), ["a", "wonderful", "day"]);
        assert_eq!(wrapped("10#nbsp;km away", 20.0), ["10\u{a0}km", "away"]);
        assert_eq!(wrapped("", 20.0), [""]);
        // The blanks between two words are as the author wrote them.
        assert_eq!(wrapped("a  b  c", 20.0), ["a  b", "c"]);
    }

    #[test]
    fn a_word_with_two_styles_is_one_word() {
        assert_eq!(wrapped("a <b>bo</b>ld word", 25.0), ["a", "bold", "word"]);
        let block = framed(&ByCount).wrapped("a <b>bold word</b>", &style(10.0), 25.0);
        let bold = |line: &BlockLine| line.parts.iter().all(|part| part.span.style.bold);
        let bold: Vec<bool> = block.lines.iter().map(bold).collect();
        assert_eq!(bold, [false, true, true]);
    }

    #[test]
    fn a_text_with_no_blanks_is_cut_between_its_characters() {
        let text = "\u{4e2d}\u{6587}\u{6587}\u{672c}\u{3002}\u{597d}";
        assert_eq!(
            wrapped(text, 20.0),
            ["\u{4e2d}\u{6587}\u{6587}", "\u{672c}\u{3002}\u{597d}"],
            "a full stop does not start a line"
        );
    }

    #[test]
    fn a_cut_line_has_the_direction_of_its_text() {
        // A host where a text reads from the right when it starts with an
        // `R`, and tells it by the tag.
        struct Reads;
        impl Measure for Reads {
            fn text(&self, text: &str, size: f32, weight: u16, italic: bool) -> Extent {
                ByCount.text(text, size, weight, italic)
            }
            fn reads_left(&self, text: &str) -> bool {
                text.starts_with('R')
            }
            fn line(&self, pieces: &[Piece<'_>], size: f32, left: bool) -> Row {
                let mut row = left_to_right(self, pieces, size);
                for part in &mut row.parts {
                    part.tag = u32::from(left);
                }
                row
            }
        }
        let canvas = framed(&Reads);
        let tags = |text: &str| -> Vec<u32> {
            let block = canvas.wrapped(text, &style(10.0), 20.0);
            block.lines.iter().map(|line| line.parts[0].tag).collect()
        };
        assert_eq!(tags("Rab cde fgh"), [1, 1, 1]);
        assert_eq!(tags("abc Rde fgh"), [0, 0, 0]);
        assert_eq!(tags("abc<br>Rde fgh"), [0, 1, 1]);
    }

    #[test]
    fn a_style_is_kept_across_a_line_break_and_a_whole_text_has_its_own() {
        let measure = ByCount;
        let mut canvas = framed(&measure);
        let block = canvas.block("<b>line1<br/>line2</b>", &style(14.0));
        canvas
            .place(&block, (0.0, 50.0), Across::Start, Down::Baseline)
            .unwrap();
        let slanted = TextStyle {
            italic: true,
            underline: true,
            ..style(14.0)
        };
        let block = canvas.block("all of it", &slanted);
        canvas
            .place(&block, (0.0, 150.0), Across::Start, Down::Baseline)
            .unwrap();
        let out = print(&canvas.finish(Kind::Pie, 0.0).unwrap());
        assert_eq!(out.matches(" bold ").count(), 2);
        assert!(out.contains(" italic underline fill=\"title\">all of it</text>"));
    }

    #[test]
    fn a_text_has_a_weight_and_its_bold_words_are_bold() {
        let mut canvas = canvas(&ByCount);
        let name = TextStyle {
            weight: 500,
            ..style(10.0)
        };
        let block = canvas.block("ab<b>cd</b>", &name);
        canvas
            .place(&block, (0.0, 0.0), Across::Start, Down::Top)
            .unwrap();
        let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
        let weights: Vec<u16> = labels(&drawing).iter().map(|label| label.weight).collect();
        assert_eq!(weights, [500, BOLD]);
    }

    #[test]
    fn the_color_of_a_piece_wins_and_the_opacity_and_the_fill_under_a_text_follow_it() {
        let measure = ByCount;
        let mut canvas = framed(&measure);
        let faint = TextStyle {
            ink: Ink {
                opacity: 128,
                ..Ink::of(0)
            },
            over: Some([1, 2, 3, 255]),
            ..style(10.0)
        };
        let block = canvas.block(
            "<span style=\"color:#ff0000\">r</span><a href=\"http://x\">y</a>",
            &faint,
        );
        canvas
            .place(&block, (0.0, 20.0), Across::Start, Down::Baseline)
            .unwrap();
        let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
        let labels = labels(&drawing);
        assert_eq!(labels[0].ink.author, Some([255, 0, 0, 255]));
        // The text of a link is kept, with no color of its own.
        assert_eq!((labels[1].text.as_str(), labels[1].ink.author), ("y", None));
        for label in labels {
            assert_eq!(label.ink.opacity, 128);
            assert_eq!(label.over, Some([1, 2, 3, 255]));
        }
    }

    #[test]
    fn a_block_has_the_size_of_its_text() {
        let measure = ByCount;
        let canvas = canvas(&measure);
        let block = canvas.block("ab<br>abcdef<br>a", &style(10.0));
        assert_eq!((block.width, block.lines()), (30.0, 3));
        assert!((block.ascent - 8.0).abs() < 1e-6 && (block.descent - 2.0).abs() < 1e-6);
        // Three lines 18 apart at 14 are 12.857 apart at 10.
        assert!((block.pitch - 180.0 / 14.0).abs() < 1e-6);
        assert!((block.height - (10.0 + 2.0 * block.pitch)).abs() < 1e-6);
        // The tags of a markup take no room.
        assert_eq!(canvas.block("<i>ab</i>", &style(10.0)).width, 10.0);
    }

    /// A measurer whose text is three times its size high.
    struct Tall;

    impl Measure for Tall {
        fn text(&self, text: &str, size: f32, _: u16, _: bool) -> Extent {
            Extent {
                width: text.chars().count() as f32 * size * 0.5,
                ascent: size * 2.0,
                descent: size,
            }
        }
    }

    #[test]
    fn the_lines_of_a_tall_text_are_its_height_apart() {
        let canvas = Canvas::new(&Tall, &Limits::default());
        let block = canvas.block("a<br>b", &style(10.0));
        assert_eq!((block.pitch, block.height), (30.0, 60.0));
    }

    /// A measurer that counts what it is asked.
    struct Counted(Cell<usize>);

    impl Measure for Counted {
        fn text(&self, text: &str, size: f32, weight: u16, italic: bool) -> Extent {
            self.0.set(self.0.get() + 1);
            ByCount.text(text, size, weight, italic)
        }
    }

    #[test]
    fn a_text_is_measured_once() {
        let measure = Counted(Cell::new(0));
        let mut canvas = framed(&measure);
        // Three pieces: two styles on the first line, and a second line.
        let block = canvas.block("a<b>b</b><br>c", &style(10.0));
        assert_eq!(measure.0.get(), 3);
        canvas
            .place(&block, (10.0, 20.0), Across::Middle, Down::Middle)
            .unwrap();
        canvas
            .place_turned(&block, (50.0, 80.0), Across::End, Down::Top, 30.0)
            .unwrap();
        assert_eq!(measure.0.get(), 3);
    }

    #[test]
    fn a_canvas_refuses_the_first_shape_past_its_limit() {
        let measure = ByCount;
        let limits = Limits {
            shapes: 2,
            ..Limits::default()
        };
        let mut canvas = Canvas::new(&measure, &limits);
        let square = || rect(0.0, 0.0, 1.0, 1.0, 0.0);
        assert_eq!(canvas.figure(square(), Some(Ink::of(0)), None), Ok(()));
        assert_eq!(canvas.figure(square(), Some(Ink::of(0)), None), Ok(()));
        assert_eq!(
            canvas.figure(square(), Some(Ink::of(0)), None),
            Err(Error::Limit(Limit::Shapes { most: 2 }))
        );
        let block = canvas.block("a", &style(10.0));
        assert_eq!(
            canvas.place(&block, (0.0, 0.0), Across::Start, Down::Top),
            Err(Error::Limit(Limit::Shapes { most: 2 }))
        );
        // The two shapes it took are a drawing.
        assert_eq!(canvas.finish(Kind::Pie, 0.0).unwrap().shapes.len(), 2);
    }

    #[test]
    fn a_number_that_is_not_finite_or_is_too_large_is_refused() {
        let measure = ByCount;
        let size = Err(Error::Limit(Limit::Size));
        let mut bad = canvas(&measure);
        assert_eq!(
            bad.figure(circle(f64::NAN, 0.0, 1.0), Some(Ink::of(0)), None),
            size
        );
        assert_eq!(
            bad.figure(rect(0.0, 0.0, 1.0e30, 1.0, 0.0), Some(Ink::of(0)), None),
            size
        );
        let block = bad.block("a", &style(10.0));
        assert_eq!(
            bad.place_turned(&block, (0.0, 0.0), Across::Start, Down::Top, f64::NAN),
            size
        );
        // Nothing was drawn: with no margin the drawing has no side.
        assert!(bad.finish(Kind::Pie, 0.0).is_err());
        let empty = canvas(&measure).finish(Kind::Pie, 5.0).unwrap();
        assert_eq!((empty.width, empty.height), (10.0, 10.0));
        let mut wide = canvas(&measure);
        wide.figure(rect(0.0, 0.0, 100_001.0, 1.0, 0.0), Some(Ink::of(0)), None)
            .unwrap();
        assert!(wide.finish(Kind::Pie, 0.0).is_err());
    }

    /// A measurer that answers what no font does.
    struct Wild;

    impl Measure for Wild {
        fn text(&self, _: &str, _: f32, _: u16, _: bool) -> Extent {
            Extent {
                width: f32::NAN,
                ascent: f32::INFINITY,
                descent: -3.0,
            }
        }
    }

    #[test]
    fn a_measure_that_is_not_a_size_counts_as_zero() {
        let mut canvas = framed(&Wild);
        let block = canvas.block("abc", &style(10.0));
        assert_eq!((block.width, block.height), (0.0, 0.0));
        canvas
            .place(&block, (5.0, 5.0), Across::Middle, Down::Middle)
            .unwrap();
        let out = print(&canvas.finish(Kind::Pie, 0.0).unwrap());
        assert!(out.contains("<text x=\"5\" y=\"5\" width=\"0\""));
    }

    #[test]
    fn a_drawing_is_the_box_of_its_shapes_with_the_margin() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        canvas
            .figure(rect(10.0, 20.0, 30.0, 40.0, 0.0), Some(Ink::of(0)), None)
            .unwrap();
        canvas
            .figure(circle(-5.0, 30.0, 5.0), Some(Ink::of(0)), None)
            .unwrap();
        // From -10 to 40 across and from 20 to 60 down, 5 around.
        let drawing = canvas.finish(Kind::Pie, 5.0).unwrap();
        assert_eq!((drawing.width, drawing.height), (60.0, 50.0));
        let out = print(&drawing);
        assert!(out.contains("<rect x=\"25\" y=\"5\" width=\"30\" height=\"40\""));
        assert!(out.contains("<ellipse cx=\"10\" cy=\"15\""));
    }

    #[test]
    fn half_a_line_counts_in_the_box_of_a_figure() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        canvas
            .figure(
                rect(0.0, 0.0, 30.0, 40.0, 0.0),
                None,
                Some(Line::of(0, 4.0)),
            )
            .unwrap();
        let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
        assert_eq!((drawing.width, drawing.height), (34.0, 44.0));
        assert!(print(&drawing).contains("<rect x=\"2\" y=\"2\""));
    }

    /// A diamond around (0, 0), `width` across and `height` down.
    fn diamond(width: f64, height: f64) -> Outline {
        let mut path = Path::new();
        path.move_to(-width / 2.0, 0.0);
        path.line_to(0.0, -height / 2.0);
        path.line_to(width / 2.0, 0.0);
        path.line_to(0.0, height / 2.0);
        path.close();
        path.outline()
    }

    #[test]
    fn the_point_of_a_sharp_corner_counts_in_the_box_of_a_path() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        canvas
            .figure(diamond(200.0, 60.0), None, Some(Line::of(0, 4.0)))
            .unwrap();
        let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
        // The point of a corner is half the line over the sine of half
        // the corner's angle from its vertex: 6.96 at the sides and
        // 2.09 at the top, where half the line is 2.
        let side = 2.0 / 30.0f64.atan2(100.0).sin();
        let top = 2.0 / 100.0f64.atan2(30.0).sin();
        assert!(
            close(drawing.width, (200.0 + 2.0 * side) as f32),
            "width {}",
            drawing.width
        );
        assert!(
            close(drawing.height, (60.0 + 2.0 * top) as f32),
            "height {}",
            drawing.height
        );
    }

    #[test]
    fn a_corner_past_the_limit_of_a_miter_is_cut_flat() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        canvas
            .figure(diamond(200.0, 40.0), None, Some(Line::of(0, 4.0)))
            .unwrap();
        let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
        // The miter of the side corners is 5.1 widths, past the limit of
        // 4: a host cuts them flat, inside half the line.
        let top = 2.0 / 100.0f64.atan2(20.0).sin();
        assert!(close(drawing.width, 204.0), "width {}", drawing.width);
        assert!(
            close(drawing.height, (40.0 + 2.0 * top) as f32),
            "height {}",
            drawing.height
        );
    }

    #[test]
    fn a_corner_written_twice_a_hair_apart_is_one_corner() {
        let measure = ByCount;
        let sized = |outline: Outline| {
            let mut canvas = canvas(&measure);
            canvas
                .figure(outline, None, Some(Line::of(0, 4.0)))
                .unwrap();
            let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
            (drawing.width, drawing.height)
        };
        let wanted = sized(diamond(200.0, 60.0));
        // A painter passes over the side between the two points and
        // joins their neighbors with a miter, whose point counts.
        let mut ends_beside_its_start = Path::new();
        ends_beside_its_start.move_to(-100.0, 0.0);
        ends_beside_its_start.line_to(0.0, -30.0);
        ends_beside_its_start.line_to(100.0, 0.0);
        ends_beside_its_start.line_to(0.0, 30.0);
        ends_beside_its_start.line_to(-100.0, 0.00001);
        ends_beside_its_start.close();
        let mut twice_on_its_way = Path::new();
        twice_on_its_way.move_to(-100.0, 0.0);
        twice_on_its_way.line_to(0.0, -30.0);
        twice_on_its_way.line_to(100.0, 0.0);
        twice_on_its_way.line_to(100.0, 0.00001);
        twice_on_its_way.line_to(0.0, 30.0);
        twice_on_its_way.close();
        // The same point twice, and a path that comes back to its
        // start before it closes.
        let mut twice_exactly = Path::new();
        twice_exactly.move_to(-100.0, 0.0);
        twice_exactly.line_to(0.0, -30.0);
        twice_exactly.line_to(0.0, -30.0);
        twice_exactly.line_to(100.0, 0.0);
        twice_exactly.line_to(0.0, 30.0);
        twice_exactly.line_to(-100.0, 0.0);
        twice_exactly.close();
        for (name, path) in [
            ("ends beside its start", ends_beside_its_start),
            ("twice on its way", twice_on_its_way),
            ("twice exactly", twice_exactly),
        ] {
            let (width, height) = sized(path.outline());
            assert!(
                close(width, wanted.0) && close(height, wanted.1),
                "{name}: {width} by {height} for {} by {}",
                wanted.0,
                wanted.1
            );
        }
        // A side of a hundredth of a unit or more is a side.
        let mut short = Path::new();
        short.move_to(0.0, 0.0);
        short.line_to(0.02, 0.0);
        short.line_to(0.02, 10.0);
        short.close();
        let Outline::Path(segs) = short.outline() else {
            unreachable!()
        };
        assert_eq!(segs.len(), 4);
        // A curve that ends a hair from the start ends on it.
        let mut turn = Path::new();
        turn.move_to(103.7, 0.3);
        turn.arc(0.3, 0.3, 103.4, 0.0, TAU - 1.0e-6);
        turn.close();
        let Outline::Path(segs) = turn.outline() else {
            unreachable!()
        };
        let (Seg::Move { x, y }, Seg::Cubic { x: ex, y: ey, .. }) = (segs[0], segs[4]) else {
            unreachable!()
        };
        assert_eq!((x, y), (ex, ey));
    }

    #[test]
    fn a_side_a_hair_off_level_or_upright_is_level_or_upright() {
        let hair = 50.304;
        let mut path = Path::new();
        path.move_to(10.0, 50.3);
        path.line_to(60.0, hair);
        path.line_to(60.004, 90.0);
        path.arc(50.004, 90.0, 10.0, 0.0, FRAC_PI_2);
        path.line_to(10.0, 100.004);
        // A side that is meant to be a slope stays one.
        path.line_to(40.0, 100.1);
        let Outline::Path(segs) = path.outline() else {
            unreachable!()
        };
        let line = |x: f32, y: f32| Seg::Line { x, y };
        assert_eq!(segs[1], line(60.0, 50.3));
        assert_eq!(segs[2], line(60.0, 90.0));
        let Seg::Cubic { y, .. } = segs[3] else {
            unreachable!()
        };
        assert_eq!(segs[4], line(10.0, y));
        assert_eq!(segs[5], line(40.0, 100.1));
    }

    #[test]
    fn each_side_of_a_closed_path_is_level_or_upright_or_clearly_a_slope() {
        // A box with one more point on the side that closes it, and
        // with a round corner before that side. Each point but the first
        // is on its place, or a hair off it, across and down.
        let offs = [0.0, 0.0004, -0.006];
        let (left, top, right, bottom) = (20.3, 20.3, 60.3, 60.3);
        for case in 0..3u32.pow(8) * 2 {
            let round = case % 2 == 1;
            let mut left_of_it = case / 2;
            let mut off = || {
                let off = offs[(left_of_it % 3) as usize];
                left_of_it /= 3;
                off
            };
            let mut path = Path::new();
            path.move_to(left, top);
            path.line_to(right + off(), top + off());
            path.line_to(right + off(), bottom + off());
            let (x, y) = (left + off(), bottom + off());
            if round {
                path.line_to(x + 5.0, y);
                path.arc(x + 5.0, y - 5.0, 5.0, FRAC_PI_2, TAU / 2.0);
            } else {
                path.line_to(x, y);
            }
            path.line_to(left + off(), 40.3 + off());
            path.close();
            let Outline::Path(segs) = path.outline() else {
                unreachable!()
            };
            let start = (left as f32, top as f32);
            let mut at = start;
            for seg in &segs[1..] {
                let (to, side) = match *seg {
                    Seg::Line { x, y } => ((x, y), true),
                    Seg::Cubic { x, y, .. } => ((x, y), false),
                    Seg::Close => (start, true),
                    Seg::Move { .. } => unreachable!(),
                };
                let far = ((to.0 - at.0).abs(), (to.1 - at.1).abs());
                if side {
                    let clear = |far: f32| far == 0.0 || far >= HAIR;
                    assert!(clear(far.0) && clear(far.1), "{case}: {segs:?}");
                    assert!(far != (0.0, 0.0), "{case}: {segs:?}");
                }
                at = to;
            }
        }
    }

    #[test]
    fn a_figure_on_the_end_of_a_line_moves_with_the_drawing() {
        let measure = ByCount;
        let ink = Ink::of(0);
        let joint = |x: f32, width: f32| Joint { x, y: -40.0, width };
        let drawn = |joint: Joint| {
            let mut canvas = canvas(&measure);
            canvas.figure(rect(-100.0, -100.0, 150.0, 90.0, 0.0), Some(ink), None)?;
            canvas.joined(circle(20.0, -40.0, 4.0), Some(ink), None, Some(joint))?;
            canvas.finish(Kind::Pie, 10.0)
        };
        let drawing = drawn(joint(16.0, 1.5)).unwrap();
        let Shape::Figure(figure) = &drawing.shapes[1] else {
            panic!("a figure");
        };
        let Outline::Ellipse { cx, cy, .. } = figure.outline else {
            panic!("a circle");
        };
        assert_eq!((cx, cy), (130.0, 70.0));
        let at = figure.joint.unwrap();
        assert_eq!((at.x, at.y, at.width), (126.0, 70.0, 1.5));
        for wrong in [
            joint(f32::NAN, 1.0),
            joint(2.0e6, 1.0),
            joint(16.0, f32::NAN),
        ] {
            assert_eq!(drawn(wrong), Err(Error::Limit(Limit::Size)), "{wrong:?}");
        }
    }

    #[test]
    fn a_line_that_is_not_drawn_takes_no_room() {
        let measure = ByCount;
        let hidden = [
            Line {
                ink: Ink {
                    opacity: 0,
                    ..Ink::of(0)
                },
                ..Line::of(0, 40.0)
            },
            Line {
                ink: Ink {
                    author: Some([255, 0, 0, 0]),
                    ..Ink::of(0)
                },
                ..Line::of(0, 40.0)
            },
            Line::of(0, 0.0),
        ];
        for line in hidden {
            let mut canvas = canvas(&measure);
            canvas
                .figure(
                    rect(0.0, 0.0, 10.0, 10.0, 0.0),
                    Some(Ink::of(0)),
                    Some(line),
                )
                .unwrap();
            canvas
                .figure(diamond(10.0, 4.0), Some(Ink::of(0)), Some(line))
                .unwrap();
            let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
            assert_eq!((drawing.width, drawing.height), (15.0, 12.0), "{line:?}");
        }
    }

    #[test]
    fn a_label_of_no_size_is_refused() {
        let measure = ByCount;
        for size in [0.0, -14.0] {
            let mut canvas = canvas(&measure);
            let block = canvas.block("a", &style(size));
            assert_eq!(
                canvas.place(&block, (0.0, 0.0), Across::Start, Down::Top),
                Err(Error::Limit(Limit::Size)),
                "size {size}"
            );
        }
    }

    #[test]
    fn a_curve_counts_by_where_it_reaches() {
        // A quarter of a circle of radius 100 around its lowest point:
        // it goes 29.29 under its ends, where the control points of its
        // cubic are 39.05 under them.
        let quarter = TAU / 8.0;
        let mut path = Path::new();
        path.move_to(100.0 * quarter.cos(), 100.0 * quarter.sin());
        path.arc(0.0, 0.0, 100.0, quarter, 3.0 * quarter);
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        canvas
            .figure(path.outline(), None, Some(Line::of(0, 0.0)))
            .unwrap();
        let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
        assert!(close(drawing.width, 141.42), "{}", drawing.width);
        assert!(close(drawing.height, 29.29), "{}", drawing.height);
    }

    #[test]
    fn a_label_counts_by_its_ascent_and_its_descent() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        let block = canvas.block("abcd", &style(10.0));
        canvas
            .place(&block, (70.0, 70.0), Across::Start, Down::Baseline)
            .unwrap();
        // 20 wide, 8 above its baseline and 2 under it.
        let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
        assert_eq!((drawing.width, drawing.height), (20.0, 10.0));
        let label = labels(&drawing)[0];
        assert_eq!((label.x, label.y, label.turn), (0.0, 8.0, 0.0));
    }

    #[test]
    fn a_text_turned_a_quarter_reads_upward() {
        let measure = ByCount;
        let mut canvas = canvas(&measure);
        let block = canvas.block("abcd", &style(10.0));
        canvas
            .place_turned(&block, (100.0, 100.0), Across::Start, Down::Baseline, -90.0)
            .unwrap();
        // Its box is now 10 across, 8 at the left of the baseline, and
        // 20 down, the text going up from its start.
        let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
        assert!(close(drawing.width, 10.0) && close(drawing.height, 20.0));
        let label = labels(&drawing)[0];
        assert!(close(label.x, 8.0) && close(label.y, 20.0));
        assert_eq!(label.turn, -90.0);
        assert!(print(&drawing).contains(" turn=\"-90\""));
    }

    #[test]
    fn a_text_turns_about_the_point_of_its_anchor() {
        let measure = ByCount;
        let mut canvas = framed(&measure);
        let block = canvas.block("abcd<br>ef", &style(10.0));
        canvas
            .place_turned(&block, (100.0, 100.0), Across::Middle, Down::Baseline, 45.0)
            .unwrap();
        let drawing = canvas.finish(Kind::Pie, 0.0).unwrap();
        let labels = labels(&drawing);
        // The first line starts 10 before the point along the turned
        // line. The second starts 5 before it, a pitch further across
        // the line.
        let along = 45.0f32.to_radians().cos();
        assert!(close(labels[0].x, 100.0 - 10.0 * along));
        assert!(close(labels[0].y, 100.0 - 10.0 * along));
        let pitch = block.pitch as f32;
        assert!(close(labels[1].x, 100.0 - 5.0 * along - pitch * along));
        assert!(close(labels[1].y, 100.0 - 5.0 * along + pitch * along));
        assert!(labels.iter().all(|label| label.turn == 45.0));
    }
}
