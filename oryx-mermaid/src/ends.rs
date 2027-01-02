//! What a line has at its ends: an arrowhead, a circle, a cross.
//!
//! The head is set on the end of the line, and the line is made shorter
//! by the head's length, so that neither shows beside the other.

use crate::shape::{circle, Outline, Path};

/// What a line has at one of its ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Head {
    None,
    Arrow,
    Circle,
    Cross,
}

/// A head where it is drawn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Mark {
    /// An outline to fill.
    Filled(Outline),
    /// Two strokes as wide as the line.
    Crossed([Outline; 2]),
}

/// How far the line goes into the head.
const INTO: f64 = 0.5;

impl Head {
    /// The length of the head of a line of a width.
    pub(crate) fn length(self, width: f64) -> f64 {
        match self {
            Head::None => 0.0,
            Head::Arrow => 4.0 + 2.0 * width,
            Head::Circle => 4.0 + 1.5 * width,
            Head::Cross => 5.0 + width,
        }
    }

    /// How much shorter its line is.
    pub(crate) fn cuts(self, width: f64) -> f64 {
        match self {
            Head::None => 0.0,
            Head::Arrow | Head::Circle => self.length(width) - INTO,
            // The line goes to where the two strokes cross.
            Head::Cross => self.length(width) / 2.0,
        }
    }

    /// The head with its point at `tip`, for a line that comes along
    /// `way`.
    pub(crate) fn mark(self, tip: (f64, f64), way: (f64, f64), width: f64) -> Option<Mark> {
        let length = self.length(width);
        // A place by how far it is behind the point, and beside the line.
        let place = |back: f64, beside: f64| {
            (
                tip.0 - way.0 * back - way.1 * beside,
                tip.1 - way.1 * back + way.0 * beside,
            )
        };
        match self {
            Head::None => None,
            Head::Arrow => {
                let half = length * 0.45;
                let mut path = Path::new();
                let [point, left, right] = [(0.0, 0.0), (length, half), (length, -half)]
                    .map(|(back, beside)| place(back, beside));
                path.move_to(point.0, point.1);
                path.line_to(left.0, left.1);
                path.line_to(right.0, right.1);
                path.close();
                Some(Mark::Filled(path.outline()))
            }
            Head::Circle => {
                let radius = length / 2.0;
                let (x, y) = place(radius, 0.0);
                Some(Mark::Filled(circle(x, y, radius)))
            }
            Head::Cross => {
                let half = length / 2.0;
                let stroke = |side: f64| {
                    let (from, to) = (place(0.0, side * half), place(length, -side * half));
                    let mut path = Path::new();
                    path.move_to(from.0, from.1);
                    path.line_to(to.0, to.1);
                    path.outline()
                };
                Some(Mark::Crossed([stroke(1.0), stroke(-1.0)]))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape::Seg;

    #[test]
    fn a_head_has_its_point_on_the_end_of_its_line() {
        let Some(Mark::Filled(Outline::Path(segs))) =
            Head::Arrow.mark((10.0, 20.0), (1.0, 0.0), 2.0)
        else {
            panic!("an arrowhead is a path");
        };
        assert_eq!(
            segs,
            [
                Seg::Move { x: 10.0, y: 20.0 },
                Seg::Line { x: 2.0, y: 23.6 },
                Seg::Line { x: 2.0, y: 16.4 },
                Seg::Close,
            ]
        );
        assert_eq!(
            Head::Circle.mark((10.0, 20.0), (0.0, 1.0), 2.0),
            Some(Mark::Filled(circle(10.0, 16.5, 3.5)))
        );
        assert_eq!(Head::None.mark((0.0, 0.0), (0.0, 1.0), 2.0), None);
    }

    #[test]
    fn a_line_ends_in_its_head() {
        for head in [Head::Arrow, Head::Circle, Head::Cross] {
            for width in [0.5, 2.0, 3.0, 10.0] {
                let (cuts, length) = (head.cuts(width), head.length(width));
                assert!(cuts > 0.0 && cuts < length, "{head:?} {width}");
            }
        }
        assert_eq!(Head::None.cuts(2.0), 0.0);
    }
}
