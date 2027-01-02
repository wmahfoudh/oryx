//! The shapes of the boxes: the size each one needs for its text, and
//! its outline at a size.
//!
//! A layout places rectangles. A line that it brings to the side of one
//! goes on to the outline of the shape (`meets`), so no shape has a rule
//! of its own for the ends of its lines.

mod names;
#[cfg(test)]
mod tests;

use crate::shape::{rect, Outline, Path, Seg};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Rect,
    Rounded,
    Stadium,
    Subroutine,
    Cylinder,
    Circle,
    DoubleCircle,
    Diamond,
    Hexagon,
    Ellipse,
    /// A rectangle with a notch at its left.
    Odd,
    LeanRight,
    LeanLeft,
    /// Wide at its foot.
    Trapezoid,
    /// Wide at its top.
    InvTrapezoid,
}

/// What a shape asks of the layout for a text of a size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Room {
    pub width: f64,
    pub height: f64,
    /// The part at each end of a level side, and of an upright one, that
    /// no line meets.
    pub clear: (f64, f64),
    /// Whether the layout can make it wider, and taller.
    pub grows: (bool, bool),
    /// Whether its sides are points.
    pub points: bool,
}

/// A shape where it is drawn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Form {
    pub outline: Outline,
    /// The lines inside it, which have no fill.
    pub inner: Vec<Outline>,
    /// The middle of its text.
    pub text: (f64, f64),
}

/// The rectangle of a box: its middle and its size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The room between a text and the sides of its box, in units.
const PAD_X: f64 = 20.0;
const PAD_Y: f64 = 15.0;
/// The same for the shapes that are low: the stadium, the hexagon.
const PAD_LOW: f64 = 12.0;
/// The room between the corners of a text and a slant or a curve.
const PAD_CORNER: f64 = 8.0;
/// The radius of the corners: of a rectangle, of a round one, and of a
/// shape with slants.
const CORNER: f64 = 7.0;
const ROUND_CORNER: f64 = 14.0;
const POINT_CORNER: f64 = 5.0;
/// The part of a side next to a corner that no line meets.
const CLEAR: f64 = 8.0;
/// Between the sides of a subroutine and its inner lines.
const FRAME: f64 = 9.0;
/// Half the height of the top of a cylinder.
const RIM: f64 = 9.0;
/// Between the two circles of a double circle.
const RING: f64 = 5.0;
/// The widest slant, and its share of the height of a low box.
const SLANT: f64 = 20.0;
const SLANT_SHARE: f64 = 0.35;
/// The width of a diamond over its height, for a text on one line.
const DIAMOND: f64 = 1.9;
/// The least width of a box, over its height for a stadium.
const LEAST: f64 = 40.0;
const STADIUM: f64 = 1.6;

/// How far the side of a slanted shape leans.
fn slant(height: f64) -> f64 {
    (height * SLANT_SHARE).min(SLANT)
}

impl Shape {
    pub(crate) fn room(self, (text_w, text_h): (f64, f64)) -> Room {
        let room = Room {
            width: (text_w + 2.0 * PAD_X).max(LEAST),
            height: text_h + 2.0 * PAD_Y,
            clear: (CLEAR, CLEAR),
            grows: (true, true),
            points: false,
        };
        let round = |width: f64, height: f64| Room {
            width,
            height,
            clear: (width * 0.2, height * 0.2),
            grows: (false, false),
            points: false,
        };
        let low = text_h + 2.0 * PAD_LOW;
        match self {
            Shape::Rect => room,
            Shape::Rounded => Room {
                clear: (ROUND_CORNER, ROUND_CORNER),
                ..room
            },
            Shape::Subroutine => Room {
                width: room.width + 2.0 * FRAME,
                clear: (FRAME + CLEAR, CLEAR),
                ..room
            },
            Shape::Stadium => {
                // The corners of the text, with their room, are clear of
                // the round ends.
                let (radius, tall) = (low / 2.0, (text_h + PAD_CORNER) / 2.0);
                let end = radius - (radius * radius - tall * tall).max(0.0).sqrt();
                let pad = PAD_X.max(end + PAD_CORNER);
                Room {
                    width: (text_w + 2.0 * pad).max(low * STADIUM),
                    height: low,
                    clear: (radius, low * 0.25),
                    grows: (true, false),
                    ..room
                }
            }
            Shape::Cylinder => Room {
                // The text is between the rim, which is two halves high,
                // and the curve of the foot.
                height: text_h + 2.0 * PAD_LOW + 3.0 * RIM,
                clear: (CLEAR, RIM + CLEAR),
                ..room
            },
            Shape::Circle | Shape::DoubleCircle => {
                let ring = if self == Shape::Circle { 0.0 } else { RING };
                let side = text_w.hypot(text_h) + 2.0 * (PAD_LOW + ring);
                let side = side.max(LEAST);
                round(side, side)
            }
            Shape::Ellipse => {
                // The ellipse that goes around a rectangle has its sides
                // a square root of two longer.
                let side = |text: f64, pad: f64| (text + 2.0 * pad) * std::f64::consts::SQRT_2;
                round(
                    side(text_w, PAD_CORNER).max(LEAST),
                    side(text_h, PAD_CORNER),
                )
            }
            Shape::Diamond => {
                // The corners of the text, with their room, are on the
                // sides. A tall text has a square diamond.
                let (wide, tall) = (text_w + 2.0 * PAD_LOW, text_h + PAD_LOW);
                let share = (wide / tall).clamp(1.0, DIAMOND);
                let width = wide + share * tall;
                Room {
                    points: true,
                    grows: (false, false),
                    ..round(width, width / share)
                }
            }
            Shape::Hexagon => Room {
                width: text_w + 2.0 * (slant(low) + PAD_LOW),
                height: low,
                clear: (slant(low) + POINT_CORNER, low * 0.3),
                grows: (true, false),
                ..room
            },
            Shape::Odd => Room {
                width: room.width + slant(room.height),
                grows: (true, false),
                ..room
            },
            Shape::LeanRight | Shape::LeanLeft | Shape::Trapezoid | Shape::InvTrapezoid => {
                let slant = slant(room.height);
                Room {
                    width: text_w + 2.0 * (slant + PAD_LOW),
                    clear: (slant + CLEAR, CLEAR),
                    grows: (true, false),
                    ..room
                }
            }
        }
    }

    /// The shape in the rectangle that the layout gave it.
    pub(crate) fn form(self, at: Frame) -> Form {
        let Frame {
            x,
            y,
            width,
            height,
        } = at;
        let (left, top) = (x - width / 2.0, y - height / 2.0);
        let (right, bottom) = (left + width, top + height);
        let plain = |radius: f64| {
            let most = (width / 2.0).min(height / 2.0);
            rect(left, top, width, height, radius.min(most))
        };
        let oval = |less: f64| Outline::Ellipse {
            cx: x as f32,
            cy: y as f32,
            rx: (width / 2.0 - less) as f32,
            ry: (height / 2.0 - less) as f32,
        };
        // The four corners of a shape with slants, each moved in by its
        // own share of the slant.
        let slanted = |[a, b, c, d]: [f64; 4]| {
            let slant = slant(height);
            rounded(&[
                (left + a * slant, top),
                (right - b * slant, top),
                (right - c * slant, bottom),
                (left + d * slant, bottom),
            ])
        };
        let mut inner = Vec::new();
        let mut text = (x, y);
        let outline = match self {
            Shape::Rect => plain(CORNER),
            Shape::Rounded => plain(ROUND_CORNER),
            Shape::Stadium => plain(f64::INFINITY),
            Shape::Subroutine => {
                for x in [left + FRAME, right - FRAME] {
                    let mut line = Path::new();
                    line.move_to(x, top);
                    line.line_to(x, bottom);
                    inner.push(line.outline());
                }
                plain(CORNER)
            }
            Shape::Cylinder => {
                let (rim, foot) = (top + RIM, bottom - RIM);
                let mut path = Path::new();
                path.move_to(left, rim);
                half_oval(&mut path, x, rim, width / 2.0, -RIM);
                path.line_to(right, foot);
                half_oval(&mut path, x, foot, -width / 2.0, RIM);
                path.close();
                let mut front = Path::new();
                front.move_to(left, rim);
                half_oval(&mut front, x, rim, width / 2.0, RIM);
                inner.push(front.outline());
                text.1 += RIM / 2.0;
                path.outline()
            }
            Shape::Circle | Shape::Ellipse => oval(0.0),
            Shape::DoubleCircle => {
                inner.push(oval(RING));
                oval(0.0)
            }
            Shape::Diamond => rounded(&[(x, top), (right, y), (x, bottom), (left, y)]),
            Shape::Hexagon => {
                let slant = slant(height);
                rounded(&[
                    (left + slant, top),
                    (right - slant, top),
                    (right, y),
                    (right - slant, bottom),
                    (left + slant, bottom),
                    (left, y),
                ])
            }
            Shape::Odd => {
                let notch = slant(height);
                text.0 += notch / 2.0;
                rounded(&[
                    (left, top),
                    (right, top),
                    (right, bottom),
                    (left, bottom),
                    (left + notch, y),
                ])
            }
            Shape::LeanRight => slanted([1.0, 0.0, 1.0, 0.0]),
            Shape::LeanLeft => slanted([0.0, 1.0, 0.0, 1.0]),
            Shape::Trapezoid => slanted([1.0, 1.0, 0.0, 0.0]),
            Shape::InvTrapezoid => slanted([0.0, 0.0, 1.0, 1.0]),
        };
        Form {
            outline,
            inner,
            text,
        }
    }
}

/// Half an oval around `(cx, cy)`, from its side at `cx - rx` to the one
/// at `cx + rx`. It goes by `cy + ry`.
fn half_oval(path: &mut Path, cx: f64, cy: f64, rx: f64, ry: f64) {
    const K: f64 = 0.552_284_75;
    path.curve_to(
        (cx - rx, cy + K * ry),
        (cx - K * rx, cy + ry),
        (cx, cy + ry),
    );
    path.curve_to(
        (cx + K * rx, cy + ry),
        (cx + rx, cy + K * ry),
        (cx + rx, cy),
    );
}

/// A closed shape with straight sides and round corners. Two corners
/// that share a side have half of it each at most.
fn rounded(points: &[(f64, f64)]) -> Outline {
    let count = points.len();
    let mut path = Path::new();
    for at in 0..count {
        let corner = points[at];
        let toward = |other: (f64, f64)| {
            let (dx, dy) = (other.0 - corner.0, other.1 - corner.1);
            let length = dx.hypot(dy).max(f64::MIN_POSITIVE);
            let share = (POINT_CORNER / length).min(0.5);
            move |part: f64| (corner.0 + dx * share * part, corner.1 + dy * share * part)
        };
        let before = toward(points[(at + count - 1) % count]);
        let after = toward(points[(at + 1) % count]);
        let start = before(1.0);
        if at == 0 {
            path.move_to(start.0, start.1);
        } else {
            path.line_to(start.0, start.1);
        }
        path.curve_to(before(0.4), after(0.4), after(1.0));
    }
    path.close();
    path.outline()
}

/// How far a line goes from a point, in a direction of length one, to
/// the outline of a closed shape. None when it does not meet it.
pub(crate) fn meets(outline: &Outline, from: (f64, f64), to: (f64, f64)) -> Option<f64> {
    let mut nearest = f64::INFINITY;
    let (mut last, mut met) = ((0.0, 0.0), false);
    walk(outline, |point, draws| {
        if draws {
            if let Some(far) = crosses(from, to, last, point) {
                nearest = nearest.min(far);
                met = true;
            }
        }
        last = point;
    });
    met.then_some(nearest)
}

/// How far along a line from `from` the side from `a` to `b` is, when the
/// line crosses it ahead.
fn crosses(from: (f64, f64), to: (f64, f64), a: (f64, f64), b: (f64, f64)) -> Option<f64> {
    /// A side that a line passes the end of by this is crossed: two sides
    /// share their ends.
    const HAIR: f64 = 1e-3;
    let (ax, ay) = (a.0 - from.0, a.1 - from.1);
    let (bx, by) = (b.0 - from.0, b.1 - from.1);
    // The ends of the side, along the line and across it.
    let (along_a, across_a) = (ax * to.0 + ay * to.1, ay * to.0 - ax * to.1);
    let (along_b, across_b) = (bx * to.0 + by * to.1, by * to.0 - bx * to.1);
    let apart = across_a.min(across_b) > HAIR || across_a.max(across_b) < -HAIR;
    if apart {
        return None;
    }
    let width = across_a - across_b;
    let far = if width.abs() < HAIR {
        // The side is along the line: its nearer end.
        along_a.min(along_b)
    } else {
        let share = (across_a / width).clamp(0.0, 1.0);
        along_a + (along_b - along_a) * share
    };
    (far >= -HAIR).then_some(far.max(0.0))
}

/// Goes along an outline by short straight sides. `visit` has each point,
/// and whether a side goes to it from the point before.
pub(crate) fn walk(outline: &Outline, mut visit: impl FnMut((f64, f64), bool)) {
    /// The sides that stand for a curve. A quarter of a circle of radius
    /// 100 is less than 0.05 from them.
    const PIECES: usize = 24;
    let point = |x: f32, y: f32| (f64::from(x), f64::from(y));
    match outline {
        Outline::Rect {
            x,
            y,
            width,
            height,
            radius,
        } => {
            let (left, top) = point(*x, *y);
            let (right, bottom) = (left + f64::from(*width), top + f64::from(*height));
            let r = f64::from(*radius);
            let corners = [
                (right - r, top + r, -0.25),
                (right - r, bottom - r, 0.0),
                (left + r, bottom - r, 0.25),
                (left + r, top + r, 0.5),
            ];
            visit((left + r, top), false);
            for (cx, cy, from) in corners {
                for piece in 0..=PIECES {
                    let turn = from + 0.25 * piece as f64 / PIECES as f64;
                    let (sin, cos) = (turn * std::f64::consts::TAU).sin_cos();
                    visit((cx + r * cos, cy + r * sin), true);
                }
            }
            visit((left + r, top), true);
        }
        Outline::Ellipse { cx, cy, rx, ry } => {
            let (cx, cy) = point(*cx, *cy);
            let (rx, ry) = point(*rx, *ry);
            for piece in 0..=4 * PIECES {
                let turn = piece as f64 / (4 * PIECES) as f64;
                let (sin, cos) = (turn * std::f64::consts::TAU).sin_cos();
                visit((cx + rx * cos, cy + ry * sin), piece > 0);
            }
        }
        Outline::Path(segs) => {
            let (mut at, mut start) = ((0.0, 0.0), (0.0, 0.0));
            for seg in segs {
                match *seg {
                    Seg::Move { x, y } => {
                        at = point(x, y);
                        start = at;
                        visit(at, false);
                    }
                    Seg::Line { x, y } => {
                        at = point(x, y);
                        visit(at, true);
                    }
                    Seg::Cubic {
                        x1,
                        y1,
                        x2,
                        y2,
                        x,
                        y,
                    } => {
                        let (a, b, c) = (point(x1, y1), point(x2, y2), point(x, y));
                        for piece in 1..=PIECES {
                            let t = piece as f64 / PIECES as f64;
                            let u = 1.0 - t;
                            let mix = |p: f64, a: f64, b: f64, c: f64| {
                                u * u * u * p
                                    + 3.0 * u * u * t * a
                                    + 3.0 * u * t * t * b
                                    + t * t * t * c
                            };
                            visit((mix(at.0, a.0, b.0, c.0), mix(at.1, a.1, b.1, c.1)), true);
                        }
                        at = c;
                    }
                    Seg::Close => {
                        at = start;
                        visit(at, true);
                    }
                }
            }
        }
    }
}
