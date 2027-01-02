//! Where the edges meet the sides of the nodes.

use super::line_up::TWIN;
use super::net::Net;
use super::{Kind, LNode, IN_LINE};
use crate::graph::math::{max, min};

/// The room between two edges that meet one side of a node, and the least
/// that keeps their arrowheads apart.
const PORT_PITCH: f64 = 16.0;
const MIN_PITCH: f64 = 8.0;
/// An end that cannot be brought into line leans towards where its edge
/// goes, but keeps this far from the ends of the part of its side that
/// edges spread along. On a narrow node it stays in the middle.
const LEAN_CLEAR: f64 = 40.0;

/// What the end of a segment is to the node it meets: whether it can move
/// along its side, and whether an arrowhead can be there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum End {
    Held,
    Leaves,
    Arrives,
}

/// What the two ends of each segment are, when the nodes have room to
/// spread the edges along their sides.
pub(super) struct Ends {
    /// At the upper node.
    pub(super) from: Vec<End>,
    /// At the lower node.
    pub(super) to: Vec<End>,
}

impl Ends {
    /// The ends on one side of the nodes: 0 the side edges arrive at from
    /// above, 1 the other.
    fn on(&self, side: usize) -> &[End] {
        if side == 0 {
            &self.to
        } else {
            &self.from
        }
    }
}

/// The ends of edges that may move along one side of a node (0 the side its
/// edges arrive at, 1 the other), in the order of the nodes at their other
/// ends, so that they do not cross. `ids` and `room` must start empty.
/// `ids` receives the ends, and `room` their least gaps. Returns the sum of
/// the gaps. When there is too little room for a full pitch between each
/// pair, the edges that leave side by side move closer together, since they
/// have no arrowheads to keep apart. With less room still, neighbours that
/// run the same way share a place, which keeps an arrowhead apart from an
/// edge that leaves beside it.
pub(super) fn side_ends(
    g: &Net,
    v: usize,
    side: usize,
    span: f64,
    kinds: &[End],
    ids: &mut Vec<usize>,
    room: &mut Vec<f64>,
) -> f64 {
    let (start, list, other) = if side == 0 {
        (&g.pred_start, &g.pred_e, &g.ef)
    } else {
        (&g.succ_start, &g.succ_e, &g.et)
    };
    let pos = &g.pos;
    for &e in &list[start[v]..start[v + 1]] {
        if kinds[e] != End::Held {
            ids.push(e);
        }
    }
    if ids.len() < 2 {
        return 0.0;
    }
    ids.sort_by(|&a, &b| pos[other[a]].cmp(&pos[other[b]]).then(a.cmp(&b)));
    let ids = &*ids;
    let fill = |room: &mut Vec<f64>, share: &dyn Fn(bool, bool) -> f64| {
        let mut total = 0.0;
        room.clear();
        room.push(0.0);
        for k in 1..ids.len() {
            let same = kinds[ids[k]] == kinds[ids[k - 1]];
            let gap = share(same && kinds[ids[k]] == End::Leaves, same);
            room.push(gap);
            total += gap;
        }
        total
    };
    let mut total = fill(room, &|_, _| 1.0);
    if span / total < MIN_PITCH {
        total = fill(room, &|leaves, _| if leaves { 0.5 } else { 1.0 });
    }
    if span / total < MIN_PITCH {
        total = fill(room, &|_, same| if same { 0.0 } else { 1.0 });
    }
    if total == 0.0 {
        return 0.0;
    }
    let pitch = min(PORT_PITCH, span / total);
    for gap in &mut room[1..] {
        *gap *= pitch;
    }
    total * pitch
}

/// Gives the edges that meet one side of a node separate places along it,
/// around its middle.
pub(super) fn spread(g: &mut Net, nodes: &[LNode], ends: &Ends) {
    for v in 0..g.real {
        let span = min(nodes[v].span, g.w[v]);
        if span <= 0.0 || nodes[v].kind != Kind::Node {
            continue;
        }
        for side in 0..2 {
            let mut ids = Vec::new();
            let mut room = Vec::new();
            let kinds = ends.on(side);
            let total = side_ends(g, v, side, span, kinds, &mut ids, &mut room);
            if total == 0.0 {
                continue;
            }
            let dx = if side == 0 { &mut g.etd } else { &mut g.efd };
            let mut at = -total / 2.0;
            for k in 0..ids.len() {
                at += room[k];
                dx[ids[k]] = at;
            }
        }
    }
}

/// The segment of an edge that reaches the next point held in place, on the
/// way up from segment `e` (side 0) or down. The bends in ranks that hold
/// nothing else are passed: they move onto the line later.
pub(super) fn follow(g: &Net, empty: Option<&[bool]>, mut e: usize, side: usize) -> usize {
    let Some(empty) = empty else {
        return e;
    };
    for _ in 0..100000 {
        let u = if side == 0 { g.ef[e] } else { g.et[e] };
        if g.kind[u] != Kind::Dummy || !empty[g.rank[u]] {
            break;
        }
        e = if side == 0 {
            g.pred_e[g.pred_start[u]]
        } else {
            g.succ_e[g.succ_start[u]]
        };
    }
    e
}

/// Aligns the ports of a border with the ends on their nodes, so that edges
/// run straight across the gap. Ports are kept `edge_sep` apart while
/// placed, more than ends on a short side get, so without this an edge
/// turns outside the border and again in the gap. A rank is left alone
/// unless every port can move without passing or meeting its neighbours.
pub(super) fn align_ports(g: &Net, xs: &mut [f64], empty: Option<&[bool]>) {
    for (r, kind) in [(0, Kind::StartPort), (g.max_rank, Kind::EndPort)] {
        let s = g.layer_start[r];
        let end = g.layer_start[r + 1];
        let start = kind == Kind::StartPort;
        let mut to: Vec<f64> = Vec::new();
        for i in s..end {
            let v = g.order[i];
            let degree = if start {
                g.succ_start[v + 1] - g.succ_start[v]
            } else {
                g.pred_start[v + 1] - g.pred_start[v]
            };
            if g.kind[v] != kind || degree != 1 {
                break;
            }
            let e = if start {
                follow(g, empty, g.succ_e[g.succ_start[v]], 1)
            } else {
                follow(g, empty, g.pred_e[g.pred_start[v]], 0)
            };
            let at = if start {
                xs[g.et[e]] + g.etd[e]
            } else {
                xs[g.ef[e]] + g.efd[e]
            };
            if to.last().is_some_and(|&last| at < last + TWIN) {
                break;
            }
            to.push(at);
        }
        if to.is_empty() || to.len() != end - s {
            continue;
        }
        for i in s..end {
            xs[g.order[i]] = to[i - s];
        }
    }
}

/// How many ends that may move along it each node has on the side its edges
/// arrive at, and on the other. An end that has a side to itself keeps to
/// the middle. Ends that share one cannot all be there, so those may move.
pub(super) fn free_ends(g: &Net, ends: &Ends) -> [Vec<usize>; 2] {
    let mut free = [vec![0; g.n], vec![0; g.n]];
    for e in 0..g.ef.len() {
        if ends.to[e] != End::Held {
            free[0][g.et[e]] += 1;
        }
        if ends.from[e] != End::Held {
            free[1][g.ef[e]] += 1;
        }
    }
    free
}

/// The ends of one side of a node, which `settle` goes over: as `side_ends` orders them, with
/// their gaps, and all of the side's ends, held ones among them, in the same order.
pub(super) struct SideOf {
    v: usize,
    side: usize,
    span: f64,
    ids: Vec<usize>,
    room: Vec<f64>,
    all: Vec<usize>,
}

/// Once the nodes have their places, moves an end along its side when that
/// lets its edge run straight: when the point the edge runs to, or some
/// part of the side it runs to, is in line with the side of the end. Any
/// other end leans towards the point its edge runs to, where its side is
/// long enough, and an end with a side to itself stays in the middle. On a
/// group, the ends keep clear of the points where other edges pass through
/// its border.
pub(super) fn settle(
    g: &mut Net,
    nodes: &[LNode],
    xs: &[f64],
    ends: &Ends,
    free: &[Vec<usize>; 2],
    empty: Option<&[bool]>,
) {
    let real = g.real;
    // Where the end of segment `e` on node `v` should be, from the middle of its side. The edge
    // is followed up from the segment (side 0) or down, past the bends in ranks that hold
    // nothing else, to where it next comes to a point that is held in place or to another
    // node's side.
    let wanted = |g: &Net, e: usize, side: usize, v: usize, span: f64, again: bool| {
        if free[side][v] < 2 {
            return 0.0;
        }
        let e = follow(g, empty, e, side);
        let u = if side == 0 { g.ef[e] } else { g.et[e] };
        let point = if side == 0 {
            xs[u] + g.efd[e]
        } else {
            xs[u] + g.etd[e]
        };
        // Once the other end has its place, this one comes into line with it if it can.
        if again && (point - xs[v]).abs() <= span / 2.0 + IN_LINE {
            return max(-span / 2.0, min(span / 2.0, point - xs[v]));
        }
        // The part of the other side that its end may move along, if it may move.
        let mut middle = point;
        let mut width = 0.0;
        let kinds = ends.on(1 - side);
        if u < real
            && nodes[u].kind == Kind::Node
            && kinds[e] != End::Held
            && free[1 - side][u] >= 2
        {
            width = max(0.0, min(nodes[u].span, g.w[u]));
            if width > 0.0 {
                middle = xs[u];
            }
        }
        let lo = max(xs[v] - span / 2.0, middle - width / 2.0);
        let hi = min(xs[v] + span / 2.0, middle + width / 2.0);
        // Two sides with no part in line: the end leans towards the other, if its side is long
        // enough.
        if lo > hi + IN_LINE {
            let lean = max(0.0, span / 2.0 - LEAN_CLEAR);
            return max(-lean, min(lean, point - xs[v]));
        }
        // Both ends settle on one place in the part the two sides share: nearer the middle of
        // the narrower.
        let place = (xs[v] * width + middle * span) / (width + span);
        max(lo, min(hi, place)) - xs[v]
    };
    // End order and spacing stay fixed across passes. Held ends divide free ends into runs.
    let mut sides = Vec::new();
    for v in 0..real {
        let span = min(nodes[v].span, g.w[v]);
        if span <= 0.0 || nodes[v].kind != Kind::Node {
            continue;
        }
        for side in 0..2 {
            let (other, start, list) = if side == 0 {
                (&g.ef, &g.pred_start, &g.pred_e)
            } else {
                (&g.et, &g.succ_start, &g.succ_e)
            };
            let mut ids = Vec::new();
            let mut room = Vec::new();
            let kinds = ends.on(side);
            side_ends(g, v, side, span, kinds, &mut ids, &mut room);
            if ids.is_empty() {
                continue;
            }
            if ids.len() == 1 {
                room = vec![0.0];
            }
            let on_side = |&e: &usize| !g.aside[side][e];
            let all = list[start[v]..start[v + 1]].iter().copied();
            let mut all: Vec<usize> = all.filter(on_side).collect();
            all.sort_by(|&a, &b| g.pos[other[a]].cmp(&g.pos[other[b]]).then(a.cmp(&b)));
            sides.push(SideOf {
                v,
                side,
                span,
                ids,
                room,
                all,
            });
        }
    }
    // The ends of an edge follow each other, so the nodes are gone over until none moves: a
    // few times at most, in practice.
    let mut pass = 0;
    let mut moved = true;
    while moved && pass < 6 {
        moved = false;
        for s in &sides {
            let kinds = ends.on(s.side);
            let mut k = 0;
            let mut lo = -s.span / 2.0;
            for i in 0..=s.all.len() {
                let held = i < s.all.len() && kinds[s.all[i]] == End::Held;
                if i < s.all.len() && !held {
                    continue;
                }
                // Free ends since the last held end occupy ids[k..k + size].
                let size = s.all[..i]
                    .iter()
                    .rev()
                    .take_while(|&&e| kinds[e] != End::Held)
                    .count();
                let dx = |g: &Net, e: usize| if s.side == 0 { g.etd[e] } else { g.efd[e] };
                let hi = if held {
                    dx(g, s.all[i]) - PORT_PITCH
                } else {
                    s.span / 2.0
                };
                if size > 0 {
                    // Isotonic fitting preserves order and spacing by pooling neighbours that
                    // are too close.
                    let mut sum: Vec<f64> = Vec::new();
                    let mut count: Vec<usize> = Vec::new();
                    let mut before = 0.0;
                    for j in 0..size {
                        if j > 0 {
                            before += s.room[k + j];
                        }
                        sum.push(wanted(g, s.ids[k + j], s.side, s.v, s.span, pass > 0) - before);
                        count.push(1);
                        // Keep ends together when spacing forced them to share a place.
                        let mut together = j > 0 && s.room[k + j] == 0.0;
                        while sum.len() > 1 && {
                            let l = sum.len();
                            together
                                || sum[l - 2] / count[l - 2] as f64
                                    > sum[l - 1] / count[l - 1] as f64
                        } {
                            together = false;
                            let top = sum.pop().unwrap_or_default();
                            let pooled = count.pop().unwrap_or_default();
                            *sum.last_mut().unwrap() += top;
                            *count.last_mut().unwrap() += pooled;
                        }
                    }
                    let total = before;
                    let mut j = 0;
                    before = 0.0;
                    for b in 0..sum.len() {
                        // Center the run if it cannot fit between held ends.
                        let level = if hi - total < lo {
                            (lo + hi - total) / 2.0
                        } else {
                            max(lo, min(hi - total, sum[b] / count[b] as f64))
                        };
                        for _ in 0..count[b] {
                            if j > 0 {
                                before += s.room[k + j];
                            }
                            let dx = if s.side == 0 { &mut g.etd } else { &mut g.efd };
                            let at = &mut dx[s.ids[k + j]];
                            if (*at - level - before).abs() > 0.01 {
                                moved = true;
                            }
                            *at = level + before;
                            j += 1;
                        }
                    }
                    k += size;
                }
                if held {
                    lo = dx(g, s.all[i]) + PORT_PITCH;
                }
            }
        }
        pass += 1;
    }
}
