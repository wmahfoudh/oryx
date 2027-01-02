//! How a line is drawn through the points that the layout gave it: its
//! corners, its curves, its ends on the outlines, and the gap that a
//! text on it needs.

use crate::graph::{ease, Route};
use crate::shape::{Outline, Path};
use crate::shapes::meets;

type Point = (f64, f64);

/// How a line turns at its points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Bend {
    Sharp,
    /// With corners of a radius, or smaller ones where a leg is short.
    Round(f64),
    /// As a curve: at right angles, each corner takes half of its legs.
    /// Anywhere else, the line leaves a point level or upright, and comes
    /// to the next one so.
    Curved,
}

/// Two points nearer than this are one point.
const SAME: f64 = 0.01;
/// Where the handles of a corner are, as shares of the way to its point:
/// of a round one, which is then a part of a circle, and of one that
/// takes half of its legs.
const ROUND: f64 = 0.5523;
const SOFT: f64 = 0.62;

/// A line on its way to be drawn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Course {
    points: Vec<Point>,
    /// Whether the line runs level into each point.
    level: Vec<bool>,
    bend: Bend,
}

/// A rectangle that a line leaves free: its middle and its size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Gap {
    pub at: Point,
    pub size: (f64, f64),
}

/// A part of a line: straight, or a cubic curve with its two handles.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Leg {
    from: Point,
    handles: Option<(Point, Point)>,
    to: Point,
}

fn mix(a: Point, b: Point, share: f64) -> Point {
    (a.0 + (b.0 - a.0) * share, a.1 + (b.1 - a.1) * share)
}

fn far(a: Point, b: Point) -> f64 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

/// The direction from one point to another, of length one. Down for two
/// points at one place.
fn toward(a: Point, b: Point) -> Point {
    let length = far(a, b);
    if length > 0.0 {
        ((b.0 - a.0) / length, (b.1 - a.1) / length)
    } else {
        (0.0, 1.0)
    }
}

/// Whether the way between two points is level or upright.
fn is_square(a: Point, b: Point) -> bool {
    (b.0 - a.0).abs() < SAME || (b.1 - a.1).abs() < SAME
}

impl Course {
    /// The line of a route. None for one that has no length.
    pub(crate) fn of(route: &Route, bend: Bend) -> Option<Course> {
        let mut course = Course {
            points: Vec::with_capacity(route.points.len()),
            level: Vec::with_capacity(route.points.len()),
            bend,
        };
        for (at, &(x, y)) in route.points.iter().enumerate() {
            let point = (f64::from(x), f64::from(y));
            if let Some(&last) = course.points.last() {
                if far(last, point) < SAME {
                    continue;
                }
                // A point on a straight part is no point: each leg has its
                // whole length.
                let before = course.points.len().checked_sub(2);
                let way = before.map(|before| toward(course.points[before], last));
                let on = toward(last, point);
                if way.is_some_and(|way| far(way, on) < 1e-4) {
                    course.points.pop();
                    course.level.pop();
                }
            }
            course.points.push(point);
            let level = route.level.get(at).copied();
            course.level.push(level.unwrap_or(false));
        }
        (course.points.len() > 1).then_some(course)
    }

    /// The last point of an end, with the direction in which the line
    /// comes to it. The first end is where the line starts.
    pub(crate) fn end(&self, first: bool) -> (Point, Point) {
        let last = self.points.len() - 1;
        let (tip, before, into) = if first {
            (self.points[0], self.points[1], 1)
        } else {
            (self.points[last], self.points[last - 1], last)
        };
        let way = if self.bend == Bend::Curved && !is_square(before, tip) {
            // A curve is level or upright at both its ends.
            if self.level[into] {
                ((tip.0 - before.0).signum(), 0.0)
            } else {
                (0.0, (tip.1 - before.1).signum())
            }
        } else {
            toward(before, tip)
        };
        (tip, way)
    }

    /// Moves an end along its direction, back when `by` is negative.
    fn move_end(&mut self, first: bool, by: f64) {
        let (tip, way) = self.end(first);
        let at = if first { 0 } else { self.points.len() - 1 };
        self.points[at] = (tip.0 + way.0 * by, tip.1 + way.1 * by);
    }

    /// Makes the line shorter at its two ends, for its heads. What is
    /// asked is made less where the leg has no room for it: some of each
    /// leg is left, since a leg with no length has no direction.
    pub(crate) fn shorten(&mut self, start: f64, end: f64) {
        let length = |first: bool| {
            let (tip, way) = self.end(first);
            let other = if first {
                self.points[1]
            } else {
                self.points[self.points.len() - 2]
            };
            let along = (tip.0 - other.0) * way.0 + (tip.1 - other.1) * way.1;
            (along - SAME).max(0.0)
        };
        let (start, end) = if self.points.len() == 2 {
            let share = (length(true) / (start + end)).min(1.0);
            (start * share, end * share)
        } else {
            (start.min(length(true)), end.min(length(false)))
        };
        for (first, by) in [(true, start), (false, end)] {
            if by > 0.0 {
                self.move_end(first, -by);
            }
        }
    }

    /// Takes an end, which the layout brought to the rectangle around a
    /// shape, on to the outline of the shape. A line that would pass
    /// beside the outline, as one that comes to the tip of a diamond from
    /// above can, turns to the middle of the shape.
    pub(crate) fn meet(&mut self, first: bool, outline: &Outline, middle: Point) {
        let (tip, way) = self.end(first);
        if let Some(by) = meets(outline, tip, way) {
            self.move_end(first, by);
            return;
        }
        let way = toward(tip, middle);
        if let Some(by) = meets(outline, tip, way) {
            let at = if first { 0 } else { self.points.len() - 1 };
            self.points[at] = (tip.0 + way.0 * by, tip.1 + way.1 * by);
        }
    }

    /// The line as it is drawn, in one part, or in two around a gap.
    pub(crate) fn outline(&self, gap: Option<Gap>) -> Outline {
        let legs = self.legs();
        let legs = match gap {
            Some(gap) => gap.cut(&legs),
            None => legs,
        };
        let mut path = Path::new();
        let mut at = None;
        for leg in legs {
            if at != Some(leg.from) {
                path.move_to(leg.from.0, leg.from.1);
            }
            match leg.handles {
                Some((a, b)) => path.curve_to(a, b, leg.to),
                None => path.line_to(leg.to.0, leg.to.1),
            }
            at = Some(leg.to);
        }
        path.outline()
    }

    /// How much of the legs around a point its corner takes, from the
    /// point.
    fn corner(&self, k: usize) -> (f64, f64) {
        let points = &self.points;
        if k == 0 || k + 1 == points.len() {
            return (0.0, 0.0);
        }
        let (a, b, c) = (points[k - 1], points[k], points[k + 1]);
        let (before, after) = (far(a, b), far(b, c));
        let (u, v) = (toward(a, b), toward(b, c));
        let across = u.0 * v.1 - u.1 * v.0;
        let along = u.0 * v.0 + u.1 * v.1;
        // Straight on, or straight back.
        if across.abs() < 1e-3 {
            return (0.0, 0.0);
        }
        match self.bend {
            Bend::Sharp => (0.0, 0.0),
            Bend::Round(radius) => {
                // The corner of a circle takes its radius at a right
                // angle, and less at a flat one.
                let wanted = radius * across.abs() / (1.0 + along).max(0.3);
                let reach = wanted.min(before / 2.0).min(after / 2.0);
                (reach, reach)
            }
            Bend::Curved => {
                let square = is_square(a, b) && is_square(b, c);
                let half = |length: f64, end: bool| if end { length } else { length / 2.0 };
                if square {
                    (half(before, k == 1), half(after, k + 2 == points.len()))
                } else {
                    (0.0, 0.0)
                }
            }
        }
    }

    fn legs(&self) -> Vec<Leg> {
        let handle = match self.bend {
            Bend::Curved => SOFT,
            _ => ROUND,
        };
        let mut legs = Vec::with_capacity(2 * self.points.len());
        let mut at = self.points[0];
        for k in 1..self.points.len() {
            let (before, point) = (self.points[k - 1], self.points[k]);
            let (reach, after) = self.corner(k);
            if self.bend == Bend::Curved && !is_square(before, point) {
                let (dx, dy) = (point.0 - at.0, point.1 - at.1);
                let handles = if self.level[k] {
                    let share = ease(dy, dx);
                    ((at.0 + share * dx, at.1), (point.0 - share * dx, point.1))
                } else {
                    let share = ease(dx, dy);
                    ((at.0, at.1 + share * dy), (point.0, point.1 - share * dy))
                };
                legs.push(Leg {
                    from: at,
                    handles: Some(handles),
                    to: point,
                });
                at = point;
                continue;
            }
            let way = toward(before, point);
            let start = (point.0 - way.0 * reach, point.1 - way.1 * reach);
            if far(at, start) >= SAME {
                legs.push(Leg {
                    from: at,
                    handles: None,
                    to: start,
                });
                at = start;
            }
            if reach > 0.0 {
                let way = toward(point, self.points[k + 1]);
                let end = (point.0 + way.0 * after, point.1 + way.1 * after);
                legs.push(Leg {
                    from: at,
                    handles: Some((mix(at, point, handle), mix(end, point, handle))),
                    to: end,
                });
                at = end;
            }
        }
        legs
    }
}

impl Leg {
    fn point(&self, t: f64) -> Point {
        match self.handles {
            None => mix(self.from, self.to, t),
            Some(_) => self.part(0.0, t).to,
        }
    }

    /// The part of the leg between two of its points.
    fn part(&self, from: f64, to: f64) -> Leg {
        let Some((a, b)) = self.handles else {
            return Leg {
                from: mix(self.from, self.to, from),
                handles: None,
                to: mix(self.from, self.to, to),
            };
        };
        // Casteljau: the middles of the middles are the handles of the
        // two parts of a curve.
        let cut = |leg: [Point; 4], t: f64| {
            let [p, a, b, q] = leg;
            let (pa, ab, bq) = (mix(p, a, t), mix(a, b, t), mix(b, q, t));
            let (left, right) = (mix(pa, ab, t), mix(ab, bq, t));
            let middle = mix(left, right, t);
            ([p, pa, left, middle], [middle, right, bq, q])
        };
        let (start, _) = cut([self.from, a, b, self.to], to);
        let share = if to > 0.0 { from / to } else { 0.0 };
        let (_, [p, a, b, q]) = cut(start, share);
        Leg {
            from: p,
            handles: Some((a, b)),
            to: q,
        }
    }
}

impl Gap {
    fn has(&self, (x, y): Point) -> bool {
        (x - self.at.0).abs() < self.size.0 / 2.0 && (y - self.at.1).abs() < self.size.1 / 2.0
    }

    /// The parts of a line that are out of the gap.
    fn cut(&self, legs: &[Leg]) -> Vec<Leg> {
        const STEPS: usize = 16;
        let mut out = Vec::new();
        for leg in legs {
            // Where a part that is out starts, if the line is out.
            let mut start = (!self.has(leg.from)).then_some(0.0);
            for step in 1..=STEPS {
                let (mut low, mut high) =
                    ((step - 1) as f64 / STEPS as f64, step as f64 / STEPS as f64);
                let inside = self.has(leg.point(high));
                if inside != start.is_some() {
                    continue;
                }
                for _ in 0..24 {
                    let middle = (low + high) / 2.0;
                    if self.has(leg.point(middle)) == inside {
                        high = middle;
                    } else {
                        low = middle;
                    }
                }
                match start.take() {
                    Some(from) => out.push(leg.part(from, low)),
                    None => start = Some(high),
                }
            }
            if let Some(from) = start {
                out.push(if from > 0.0 {
                    leg.part(from, 1.0)
                } else {
                    *leg
                });
            }
        }
        out.retain(|leg| far(leg.from, leg.to) >= SAME);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape::Seg;
    use crate::shapes::{Frame, Shape};

    fn course(points: &[(f32, f32)], bend: Bend) -> Course {
        let route = Route {
            points: points.to_vec(),
            level: vec![false; points.len()],
            label: None,
        };
        Course::of(&route, bend).unwrap()
    }

    /// A line as `M0,0 L0,10 C10,20`: a curve by its end.
    fn told(course: &Course, gap: Option<Gap>) -> String {
        let Outline::Path(segs) = course.outline(gap) else {
            panic!("a line is a path");
        };
        let at = |x: f32, y: f32| format!("{},{}", x.round(), y.round());
        let told = segs.iter().map(|seg| match *seg {
            Seg::Move { x, y } => format!("M{}", at(x, y)),
            Seg::Line { x, y } => format!("L{}", at(x, y)),
            Seg::Cubic { x, y, .. } => format!("C{}", at(x, y)),
            Seg::Close => "Z".to_string(),
        });
        told.collect::<Vec<_>>().join(" ")
    }

    const STEP: [(f32, f32); 4] = [(0.0, 0.0), (0.0, 50.0), (80.0, 50.0), (80.0, 100.0)];

    #[test]
    fn a_corner_is_sharp_round_or_half_of_its_legs() {
        assert_eq!(
            told(&course(&STEP, Bend::Sharp), None),
            "M0,0 L0,50 L80,50 L80,100"
        );
        assert_eq!(
            told(&course(&STEP, Bend::Round(10.0)), None),
            "M0,0 L0,40 C10,50 L70,50 C80,60 L80,100"
        );
        assert_eq!(
            told(&course(&STEP, Bend::Curved), None),
            "M0,0 C40,50 C80,100"
        );
    }

    #[test]
    fn a_corner_takes_half_of_a_short_leg() {
        let short = [(0.0, 0.0), (0.0, 50.0), (6.0, 50.0), (6.0, 100.0)];
        assert_eq!(
            told(&course(&short, Bend::Round(10.0)), None),
            "M0,0 L0,47 C3,50 C6,53 L6,100"
        );
    }

    #[test]
    fn points_at_one_place_are_one_point() {
        let twice = [(0.0, 0.0), (0.0, 0.0), (0.0, 50.0), (0.001, 50.0)];
        assert_eq!(told(&course(&twice, Bend::Round(10.0)), None), "M0,0 L0,50");
        let straight = [(0.0, 0.0), (0.0, 30.0), (0.0, 50.0), (9.0, 50.0)];
        assert_eq!(
            told(&course(&straight, Bend::Sharp), None),
            "M0,0 L0,50 L9,50"
        );
        let none = Route {
            points: vec![(5.0, 5.0); 3],
            level: vec![false; 3],
            label: None,
        };
        assert_eq!(Course::of(&none, Bend::Sharp), None);
    }

    #[test]
    fn an_end_goes_on_to_the_outline_of_its_shape() {
        let frame = Frame {
            x: 0.0,
            y: 50.0,
            width: 60.0,
            height: 60.0,
        };
        let circle = Shape::Circle.form(frame).outline;
        // To the top of the box at 18 from the middle: the circle is 6
        // lower there.
        let mut line = course(&[(18.0, -40.0), (18.0, 20.0)], Bend::Sharp);
        line.meet(false, &circle, (0.0, 50.0));
        assert_eq!(told(&line, None), "M18,-40 L18,26");
        // On a slope, along it.
        let mut line = course(&[(-60.0, -10.0), (-30.0, 20.0)], Bend::Sharp);
        line.meet(false, &circle, (0.0, 50.0));
        let ((x, y), way) = line.end(false);
        assert!((x.hypot(y - 50.0) - 30.0).abs() < 0.05, "{x} {y}");
        assert!((way.0 - way.1).abs() < 1e-9);
        // Beside it: to its middle.
        let diamond = Shape::Diamond.form(frame).outline;
        let mut line = course(&[(-50.0, -40.0), (-30.0, 50.0)], Bend::Sharp);
        line.meet(false, &diamond, (0.0, 50.0));
        let ((x, y), _) = line.end(false);
        assert!(x > -30.0 && x < -26.0 && y == 50.0, "{x} {y}");
    }

    #[test]
    fn two_ends_share_a_short_leg() {
        let mut line = course(&[(0.0, 0.0), (0.0, 10.0)], Bend::Sharp);
        line.shorten(8.0, 8.0);
        let ((_, start), (_, up)) = line.end(true);
        let ((_, end), (_, down)) = line.end(false);
        assert!(start < end && end - start < 0.02, "{start} {end}");
        assert_eq!((up, down), (-1.0, 1.0));
        // One head has the whole line.
        let mut line = course(&[(0.0, 0.0), (0.0, 10.0)], Bend::Sharp);
        line.shorten(0.0, 8.0);
        assert_eq!(told(&line, None), "M0,0 L0,2");
    }

    #[test]
    fn a_curve_comes_to_its_ends_along_the_flow() {
        let mut line = course(&[(0.0, 0.0), (80.0, 100.0)], Bend::Curved);
        assert_eq!(line.end(false).1, (0.0, 1.0));
        assert_eq!(line.end(true).1, (0.0, -1.0));
        line.level = vec![true, true];
        assert_eq!(line.end(false).1, (1.0, 0.0));
    }

    #[test]
    fn a_text_on_a_line_has_a_gap() {
        let gap = |x: f64, y: f64| {
            Some(Gap {
                at: (x, y),
                size: (40.0, 20.0),
            })
        };
        let line = course(&[(0.0, 0.0), (0.0, 100.0)], Bend::Sharp);
        assert_eq!(told(&line, gap(0.0, 50.0)), "M0,0 L0,40 M0,60 L0,100");
        assert_eq!(told(&line, gap(50.0, 50.0)), "M0,0 L0,100");
        let curve = course(&[(0.0, 0.0), (80.0, 100.0)], Bend::Curved);
        let told = told(&curve, gap(40.0, 50.0));
        assert!(
            told.starts_with("M0,0 C") && told.ends_with(" C80,100"),
            "{told}"
        );
        assert_eq!(told.matches('M').count(), 2, "{told}");
    }
}
