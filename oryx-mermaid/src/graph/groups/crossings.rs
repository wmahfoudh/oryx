//! Counts how often the edges of a drawing cross.

use super::{CEdge, CNode, Stop};
use crate::graph::flat::{ease, LayeredOptions, IN_LINE};
use crate::graph::math::{by, hypot, max, min, or, round};

/// A crossing this near a node that two edges share is not counted while
/// the groups are laid out: the edges fan out from it, or into it.
pub(crate) const FAN: f64 = 24.0;
/// How many straight segments stand for a curve and for a round corner.
const CURVE_PIECES: usize = 3;
const CORNER_PIECES: usize = 2;
/// Where the handles of a round corner are, as the drawing has them.
const HANDLE: f64 = 0.62;
/// Lists up to this long are sorted by insertion: they are nearly sorted.
const MAX_INSERT: usize = 128;

/// How the edges are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    Curved,
    /// At right angles.
    Stepped,
    /// Straight from point to point.
    Linear,
}

impl Style {
    pub(crate) fn of(opt: &LayeredOptions) -> Style {
        if opt.tracks {
            Style::Stepped
        } else if opt.straight {
            Style::Linear
        } else {
            Style::Curved
        }
    }
}

/// The first part of an edge, and the last.
const FIRST: u8 = 1;
const LAST: u8 = 2;

/// A straight piece of an edge, from left to right.
struct Segment {
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    low: f64,
    high: f64,
    owner: usize,
    ends: u8,
}

/// The segments, with the last one as it was added, to make one of two
/// that follow each other in line.
#[derive(Default)]
struct Segments {
    list: Vec<Segment>,
    from: (f64, f64),
    to: (f64, f64),
}

impl Segments {
    fn add(&mut self, owner: usize, ends: u8, mut a: (f64, f64), b: (f64, f64)) {
        let goes_on = a == self.to
            && (b.1 == a.1 && self.from.1 == a.1 || b.0 == a.0 && self.from.0 == a.0)
            && (a.0 - self.from.0) * (b.0 - a.0) + (a.1 - self.from.1) * (b.1 - a.1) > 0.0;
        let same = |last: &Segment| last.owner == owner && last.ends == ends;
        if goes_on && self.list.last().is_some_and(same) {
            self.list.pop();
            a = self.from;
        }
        (self.from, self.to) = (a, b);
        let (left, right) = if a.0 <= b.0 { (a, b) } else { (b, a) };
        self.list.push(Segment {
            ax: left.0,
            ay: left.1,
            bx: right.0,
            by: right.1,
            low: min(a.1, b.1),
            high: max(a.1, b.1),
            owner,
            ends,
        });
    }
}

/// Whether a leg of a route is level or upright.
fn is_square(a: &Stop, b: &Stop) -> bool {
    (b.x - a.x).abs() < 0.01 || (b.y - a.y).abs() < 0.01
}

fn length(a: &Stop, b: &Stop) -> f64 {
    (b.x - a.x).abs() + (b.y - a.y).abs()
}

/// Whether the drawing rounds the corner at a point of a route.
fn turns(r: &[Stop], k: usize) -> bool {
    if k == 0 || k + 1 >= r.len() {
        return false;
    }
    let (a, b, c) = (&r[k - 1], &r[k], &r[k + 1]);
    is_square(a, b)
        && is_square(b, c)
        && length(a, b) >= 0.01
        && length(b, c) >= 0.01
        && ((b.x - a.x).abs() < 0.01) != ((c.x - b.x).abs() < 0.01)
}

/// Cuts an edge into segments, as it is drawn.
fn cut(s: &mut Segments, owner: usize, r: &[Stop], style: Style) {
    let Some(start) = r.first() else { return };
    let mut at = (start.x, start.y);
    let last = r.len() - 1;
    for k in 1..r.len() {
        let ends = if k == 1 { FIRST } else { 0 } | if k == last { LAST } else { 0 };
        let from = at;
        let (x, y) = (r[k].x, r[k].y);
        at = (x, y);
        if is_square(&r[k - 1], &r[k]) || style == Style::Linear {
            if style == Style::Curved && turns(r, k) {
                let ends = (ends, ends | if k + 1 == last { LAST } else { 0 });
                at = round_corner(s, owner, r, k, from, ends);
            } else {
                s.add(owner, ends, from, at);
            }
            continue;
        }
        let level = r[k].level;
        if style == Style::Stepped {
            let (a, b) = if level {
                let middle = (from.0 + x) / 2.0;
                ((middle, from.1), (middle, y))
            } else {
                let middle = (from.1 + y) / 2.0;
                ((from.0, middle), (x, middle))
            };
            s.add(owner, ends, from, a);
            s.add(owner, ends, a, b);
            s.add(owner, ends, b, at);
            continue;
        }
        let c = if level {
            ease(y - from.1, x - from.0)
        } else {
            ease(x - from.0, y - from.1)
        };
        let mut p = from;
        for i in 1..=CURVE_PIECES {
            let t = i as f64 / CURVE_PIECES as f64;
            let u = 1.0 - t;
            let across = t * t * (3.0 - 2.0 * t);
            let along = 3.0 * c * t * u * u + 3.0 * (1.0 - c) * t * t * u + t * t * t;
            let (sx, sy) = if level {
                (along, across)
            } else {
                (across, along)
            };
            let q = (from.0 + (x - from.0) * sx, from.1 + (y - from.1) * sy);
            s.add(owner, ends, p, q);
            p = q;
        }
    }
}

/// Cuts the corner at a point of a route, and the leg before it. Two
/// corners that share a leg have half of it each. Gives where the corner
/// ends.
fn round_corner(
    s: &mut Segments,
    owner: usize,
    r: &[Stop],
    k: usize,
    from: (f64, f64),
    (leg, corner): (u8, u8),
) -> (f64, f64) {
    let (a, b, c) = (&r[k - 1], &r[k], &r[k + 1]);
    let half = |length: f64, shared: bool| if shared { length / 2.0 } else { length };
    let before = half(length(a, b), turns(r, k - 1));
    let after = half(length(b, c), turns(r, k + 1));
    let u = ((b.x - a.x) / length(a, b), (b.y - a.y) / length(a, b));
    let v = ((c.x - b.x) / length(b, c), (c.y - b.y) / length(b, c));
    let start = (b.x - u.0 * before, b.y - u.1 * before);
    let end = (b.x + v.0 * after, b.y + v.1 * after);
    let c1 = (
        b.x - u.0 * before * (1.0 - HANDLE),
        b.y - u.1 * before * (1.0 - HANDLE),
    );
    let c2 = (
        b.x + v.0 * after * (1.0 - HANDLE),
        b.y + v.1 * after * (1.0 - HANDLE),
    );
    s.add(owner, leg, from, start);
    let mut p = start;
    for i in 1..=CORNER_PIECES {
        let t = i as f64 / CORNER_PIECES as f64;
        let w = 1.0 - t;
        let at = |p0: f64, p1: f64, p2: f64, p3: f64| {
            w * w * w * p0 + 3.0 * w * w * t * p1 + 3.0 * w * t * t * p2 + t * t * t * p3
        };
        let q = (
            at(start.0, c1.0, c2.0, end.0),
            at(start.1, c1.1, c2.1, end.1),
        );
        s.add(owner, corner, p, q);
        p = q;
    }
    end
}

/// The straight run at each end of a route.
#[derive(Clone, Copy, Default)]
struct Run {
    from: (f64, f64),
    to: (f64, f64),
}

impl Run {
    fn of(r: &[Stop]) -> [Run; 2] {
        if r.len() < 2 {
            return [Run::default(); 2];
        }
        let in_line = |a: &Stop, b: &Stop, c: &Stop| {
            (a.x - b.x).abs() < IN_LINE && (a.x - c.x).abs() < IN_LINE
                || (a.y - b.y).abs() < IN_LINE && (a.y - c.y).abs() < IN_LINE
        };
        let last = r.len() - 1;
        let mut k = 1;
        while k < last && in_line(&r[0], &r[k], &r[k + 1]) {
            k += 1;
        }
        let mut j = last - 1;
        while j >= 1 && in_line(&r[last], &r[j], &r[j - 1]) {
            j -= 1;
        }
        let run = |a: &Stop, b: &Stop| Run {
            from: (a.x, a.y),
            to: (b.x, b.y),
        };
        [run(&r[0], &r[k]), run(&r[j], &r[last])]
    }

    fn holds(&self, x: f64, y: f64) -> bool {
        let (dx, dy) = (self.to.0 - self.from.0, self.to.1 - self.from.1);
        let length = dx * dx + dy * dy;
        let t = if length > 0.0 {
            let along = (x - self.from.0) * dx + (y - self.from.1) * dy;
            max(0.0, min(1.0, along / length))
        } else {
            0.0
        };
        hypot(x - self.from.0 - t * dx, y - self.from.1 - t * dy) < IN_LINE
    }
}

/// Where two segments cross, if they do. A point on a line counts as one
/// side of it, so that a crossing between two segments of an edge is
/// counted once.
fn crossing(p: &Segment, q: &Segment) -> Option<(f64, f64)> {
    let (dx, dy) = (p.bx - p.ax, p.by - p.ay);
    let d1 = dx * (q.ay - p.ay) - dy * (q.ax - p.ax);
    let d2 = dx * (q.by - p.ay) - dy * (q.bx - p.ax);
    if (d1 > 0.0) == (d2 > 0.0) {
        return None;
    }
    let (ex, ey) = (q.bx - q.ax, q.by - q.ay);
    let d3 = ex * (p.ay - q.ay) - ey * (p.ax - q.ax);
    let d4 = ex * (p.by - q.ay) - ey * (p.bx - q.ax);
    if (d3 > 0.0) == (d4 > 0.0) {
        return None;
    }
    let at = d3 / (d3 - d4);
    Some((p.ax + at * dx, p.ay + at * dy))
}

/// The segments by the bands of the page they pass, so that only those
/// of one band are compared.
struct Bands {
    /// The first band of each segment.
    first: Vec<usize>,
    lists: Vec<Vec<usize>>,
}

impl Bands {
    fn new(list: &[Segment]) -> Bands {
        let top = list.iter().map(|s| s.low).fold(f64::INFINITY, f64::min);
        let bottom = list
            .iter()
            .map(|s| s.high)
            .fold(f64::NEG_INFINITY, f64::max);
        let (bands, scale) = if bottom > top {
            let bands = round((list.len() as f64).sqrt());
            (bands as usize, bands / (bottom - top))
        } else {
            (1, 0.0)
        };
        let band_of = |y: f64| (((y - top) * scale).floor() as usize).min(bands - 1);
        let mut b = Bands {
            first: list.iter().map(|s| band_of(s.low)).collect(),
            lists: vec![Vec::new(); bands],
        };
        for (p, s) in list.iter().enumerate() {
            for band in &mut b.lists[b.first[p]..=band_of(s.high)] {
                band.push(p);
            }
        }
        for band in &mut b.lists {
            sort_from_left(band, list);
        }
        b
    }
}

fn sort_from_left(band: &mut [usize], list: &[Segment]) {
    if band.len() > MAX_INSERT {
        band.sort_by(|&p, &q| by(or(list[p].ax - list[q].ax, p as f64 - q as f64)));
        return;
    }
    for i in 1..band.len() {
        let p = band[i];
        let mut j = i;
        while j > 0 && list[band[j - 1]].ax > list[p].ax {
            band[j] = band[j - 1];
            j -= 1;
        }
        band[j] = p;
    }
}

/// Counts the crossings of the edges, drawn in a style. Edges that run
/// together out of a node they share, or into it, do not cross, nor do
/// those that cross nearer to it than `fan`.
pub(crate) fn route_crossings(nodes: &[CNode], edges: &[CEdge], style: Style, fan: f64) -> usize {
    let mut segments = Segments {
        from: (f64::NAN, f64::NAN),
        to: (f64::NAN, f64::NAN),
        ..Segments::default()
    };
    for (ei, e) in edges.iter().enumerate() {
        if e.src != e.dst {
            cut(&mut segments, ei, &e.route, style);
        }
    }
    let list = segments.list;
    let runs: Vec<[Run; 2]> = edges.iter().map(|e| Run::of(&e.route)).collect();
    let fans = |p: &Segment, q: &Segment, x: f64, y: f64| {
        let (ep, eq) = (&edges[p.owner], &edges[q.owner]);
        let pairs = [
            (ep.src, FIRST, eq.src, FIRST),
            (ep.src, FIRST, eq.dst, LAST),
            (ep.dst, LAST, eq.src, FIRST),
            (ep.dst, LAST, eq.dst, LAST),
        ];
        pairs.iter().any(|&(v, pe, u, qe)| {
            let node = &nodes[v];
            let run = |owner: usize, end: u8| &runs[owner][usize::from(end == LAST)];
            v == u
                && (p.ends & pe != 0 && q.ends & qe != 0
                    || (x - node.x).abs() < node.w / 2.0 + fan
                        && (y - node.y).abs() < node.h / 2.0 + fan
                    || run(p.owner, pe).holds(x, y) && run(q.owner, qe).holds(x, y))
        })
    };
    let bands = Bands::new(&list);
    let mut total = 0;
    for (band, order) in bands.lists.iter().enumerate() {
        for (i, &p) in order.iter().enumerate() {
            let sp = &list[p];
            for &q in &order[i + 1..] {
                let sq = &list[q];
                if sq.ax > sp.bx {
                    break;
                }
                // Two segments that share several bands are compared in the
                // first one.
                let here = bands.first[p] == band || bands.first[q] == band;
                if !here || sp.owner == sq.owner || sq.high < sp.low || sq.low > sp.high {
                    continue;
                }
                if let Some((x, y)) = crossing(sp, sq) {
                    total += usize::from(!fans(sp, sq, x, y));
                }
            }
        }
    }
    total
}
