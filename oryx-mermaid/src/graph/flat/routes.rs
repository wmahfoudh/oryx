//! The last step: how high each rank is, and the route of each edge.

use super::net::{Net, Runs};
use super::tracks::Pieces;
use super::{Kind, LEdge, LNode, LayeredOptions, LayeredResult};
use crate::graph::math::{max, min};

/// Where curves are not given levels, a gap between ranks grows to keep
/// the edges that cross it at least this steep, up to this many times its
/// usual height. Shallower than that, the edges of a wide rank are hard
/// to tell apart.
const MIN_SLOPE: f64 = 0.125;
const MAX_GAP: f64 = 3.0;

/// The rows the ranks take down the page.
pub(super) struct Rows {
    top: Vec<f64>,
    bottom: Vec<f64>,
    /// The ranks between two ranks of nodes: they hold labels and bends.
    between: Vec<bool>,
    pub(super) height: f64,
}

impl Rows {
    /// Counts the gaps, and gives the pieces of the edges their tracks in
    /// them.
    pub(super) fn new(
        g: &Net,
        runs: &Runs,
        xs: &[f64],
        opt: &LayeredOptions,
        step: usize,
        empty: Option<&[bool]>,
        pieces: Option<(&mut Pieces, &[LEdge])>,
    ) -> Rows {
        let max_rank = g.max_rank;
        let step_f = step as f64;
        // A rank of a group's ports needs little room.
        let start = if g.holds_ports(0, Kind::StartPort) {
            step
        } else {
            0
        };
        let end = if g.holds_ports(max_rank, Kind::EndPort) {
            step
        } else {
            0
        };
        let usual = |r: usize| {
            let ports = r < start || r + end >= max_rank;
            (if ports { opt.port_sep } else { opt.rank_sep }) / step_f
        };
        let mut gap: Vec<f64> = (0..=max_rank).map(usual).collect();
        gap[max_rank] = 0.0;
        if pieces.is_none() {
            let run = longest_way_across(g, xs);
            for r in 0..max_rank {
                let steep = min(MAX_GAP * opt.rank_sep / step_f, run[r] * MIN_SLOPE);
                gap[r] = max(gap[r], steep);
            }
        }
        let mut between = vec![true; max_rank + 1];
        for &r in &g.rank[..g.real] {
            between[r] = false;
        }
        // A rank of labels whose edges all have their arrowhead on the same
        // side is half an arrowhead nearer the other side, so that a label
        // is midway along the line that shows.
        for r in 1..max_rank {
            if !between[r] || !matches!(runs.heads[r], 1 | 2) {
                continue;
            }
            let down = runs.heads[r] == 1;
            let (from, to) = if down { (r - 1, r) } else { (r, r - 1) };
            let shift = min(opt.head_room.unwrap_or(0.0) / 2.0, gap[from] / 2.0);
            gap[from] -= shift;
            gap[to] += shift;
        }
        if let Some((pieces, edges)) = pieces {
            let heads = (edges, opt.head_room.unwrap_or(0.0));
            pieces.settle(&mut gap, empty, MAX_GAP * opt.rank_sep, heads);
        }
        let mut rows = Rows {
            top: Vec::with_capacity(max_rank + 1),
            bottom: Vec::with_capacity(max_rank + 1),
            between,
            height: 0.0,
        };
        let mut y = 0.0;
        for r in 0..=max_rank {
            let tallest = g.row(r).iter().map(|&v| g.h[v]).fold(0.0, max);
            rows.top.push(y);
            rows.bottom.push(y + tallest);
            y += tallest + gap[r];
        }
        rows.height = y;
        rows
    }

    /// The part of its rank that an edge runs straight through at a bend
    /// or a label. A bare bend beside labels has only the middle half,
    /// which leaves the curves either side of it more room and still
    /// keeps them clear of the corners of the labels.
    fn straight_part(&self, g: &Net, d: usize, squared: bool) -> (f64, f64) {
        let r = g.rank[d];
        let inset = if g.kind[d] == Kind::Dummy && self.between[r] && !squared {
            (self.bottom[r] - self.top[r]) / 4.0
        } else {
            0.0
        };
        (self.top[r] + inset, self.bottom[r] - inset)
    }

    fn is_flat(&self, r: usize) -> bool {
        self.bottom[r] <= self.top[r]
    }

    fn middle(&self, r: usize) -> f64 {
        (self.top[r] + self.bottom[r]) / 2.0
    }
}

/// The longest way across that an edge travels in the gap under each
/// rank.
fn longest_way_across(g: &Net, xs: &[f64]) -> Vec<f64> {
    let mut run = vec![0.0; g.max_rank + 1];
    for e in 0..g.ef.len() {
        let across = (xs[g.ef[e]] + g.efd[e] - xs[g.et[e]] - g.etd[e]).abs();
        let longest = &mut run[g.rank[g.ef[e]]];
        if across > *longest {
            *longest = across;
        }
    }
    run
}

/// Writes the order that was found: the place of each node across the
/// flow, and the points of each edge as pairs of a rank and a place.
pub(super) fn order_only(
    g: &Net,
    runs: &Runs,
    at: &[f64],
    nodes: &mut [LNode],
    edges: &mut [LEdge],
    (crossings, declared): (usize, usize),
) -> LayeredResult {
    for (node, &x) in nodes.iter_mut().zip(at) {
        node.x = x;
    }
    for (ei, e) in edges.iter_mut().enumerate() {
        let (a, b) = if e.reversed {
            (e.head, e.tail)
        } else {
            (e.tail, e.head)
        };
        let stops = std::iter::once(a).chain(runs.bends(ei)).chain([b]);
        e.points = stops.flat_map(|v| [g.rank[v] as f64, at[v]]).collect();
    }
    LayeredResult {
        width: 0.0,
        height: 0.0,
        crossings: Some(crossings),
        declared: Some(declared),
    }
}

/// What the nodes and the edges are placed from.
pub(super) struct Drawing<'a> {
    pub(super) g: &'a Net,
    pub(super) runs: &'a Runs,
    pub(super) rows: &'a Rows,
    pub(super) xs: &'a [f64],
    /// The left edge of the drawing, which becomes 0.
    pub(super) left: f64,
    /// The bends left out of the routes.
    pub(super) on_line: &'a [bool],
    pub(super) pieces: Option<&'a Pieces>,
    /// Lines at right angles.
    pub(super) squared: bool,
}

impl Drawing<'_> {
    /// Gives the nodes their places.
    ///
    /// Where edges spread along the nodes, a rank whose nodes only send edges
    /// on has them on one line at the bottom, and a rank whose nodes only
    /// receive them has them on one line at the top: the edges of nodes of
    /// different heights set out from the same level, or arrive at it. In any
    /// other rank the nodes are centered.
    pub(super) fn place_nodes(&self, spread: bool, nodes: &mut [LNode]) {
        let Drawing { g, rows, .. } = *self;
        let mut arrives = vec![false; g.max_rank + 1];
        let mut leaves = vec![false; g.max_rank + 1];
        for v in 0..g.real {
            if spread && g.kind[v] == Kind::Node {
                arrives[g.rank[v]] |= g.pred_start[v + 1] > g.pred_start[v];
                leaves[g.rank[v]] |= g.succ_start[v + 1] > g.succ_start[v];
            }
        }
        for (v, node) in nodes.iter_mut().enumerate() {
            let r = node.rank;
            node.x = self.xs[v] - self.left;
            node.y = match (node.kind, leaves[r], arrives[r]) {
                (Kind::Node, true, false) => rows.bottom[r] - node.h / 2.0,
                (Kind::Node, false, true) => rows.top[r] + node.h / 2.0,
                _ => rows.middle(r),
            };
        }
    }

    /// Adds the part of a route that passes a bend or a label.
    fn pass(&self, d: usize, pts: &mut Vec<(f64, f64)>) {
        let (top, bottom) = self.rows.straight_part(self.g, d, self.squared);
        let x = self.xs[d] - self.left;
        pts.push((x, top));
        if !self.rows.is_flat(self.g.rank[d]) {
            pts.push((x, bottom));
        }
    }

    /// Adds the way of one piece across its gap, and the bend it ends at.
    fn cross(&self, pieces: &Pieces, k: usize, pts: &mut Vec<(f64, f64)>) {
        let Rows { top, bottom, .. } = self.rows;
        let (from, to) = (pieces.from[k] - self.left, pieces.to[k] - self.left);
        let track = pieces.track[k];
        if track >= 0 && (self.squared || pieces.wide[k]) {
            let across = pieces.y(k, track, top, bottom);
            pts.extend([(from, across), (to, across)]);
        } else if track > 0 {
            // A short curve among levels runs straight until it is past the
            // level before it, and turns in one S from there, so that it
            // crosses none of them.
            pts.push((from, pieces.y(k, track - 1, top, bottom)));
        }
        if let Some(d) = pieces.lower[k] {
            self.pass(d, pts);
        }
    }

    /// Gives each edge its route, from its tail to its head, and its label a
    /// place.
    pub(super) fn draw(&self, nodes: &[LNode], edges: &mut [LEdge]) {
        let Drawing {
            g,
            runs,
            rows,
            xs,
            left,
            ..
        } = *self;
        for (ei, e) in edges.iter_mut().enumerate() {
            let (first, last) = if e.reversed {
                (&nodes[e.head], &nodes[e.tail])
            } else {
                (&nodes[e.tail], &nodes[e.head])
            };
            let (first_dx, last_dx) = if e.reversed {
                (e.head_dx, e.tail_dx)
            } else {
                (e.tail_dx, e.head_dx)
            };
            let mut pts = vec![(first.x + first_dx, first.y + first.h / 2.0)];
            match self.pieces {
                Some(pieces) if !pieces.of(ei).is_empty() => {
                    pieces.of(ei).for_each(|k| self.cross(pieces, k, &mut pts));
                }
                _ => {
                    let bends = runs.bends(ei).filter(|&d| !self.on_line[d]);
                    bends.for_each(|d| self.pass(d, &mut pts));
                }
            }
            pts.push((last.x + last_dx, last.y - last.h / 2.0));
            let (start, end) = (pts[0], pts[pts.len() - 1]);
            if let Some(label) = runs.label_node[ei] {
                e.label_x = xs[label] - left + (g.right[label] - g.left[label]) / 2.0;
                e.label_y = rows.middle(g.rank[label]);
            } else if e.label_w > 0.0 {
                e.label_x = (start.0 + end.0) / 2.0;
                e.label_y = (start.1 + end.1) / 2.0;
            }
            if e.reversed {
                pts.reverse();
            }
            e.points = pts.into_iter().flat_map(|(x, y)| [x, y]).collect();
        }
    }
}

impl Net {
    /// The left and the right edge of what the net holds.
    pub(super) fn extent(&self, xs: &[f64]) -> (f64, f64) {
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        for v in 0..self.n {
            left = left.min(xs[v] - self.left[v]);
            right = right.max(xs[v] + self.right[v]);
        }
        (left, right)
    }

    /// Whether a rank holds ports of a kind, and nothing else but bends.
    fn holds_ports(&self, r: usize, kind: Kind) -> bool {
        let row = self.row(r);
        row.iter().any(|&v| self.kind[v] == kind)
            && row
                .iter()
                .all(|&v| self.kind[v] == kind || self.kind[v] == Kind::Dummy)
    }
}
