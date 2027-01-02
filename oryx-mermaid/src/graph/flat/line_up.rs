//! Brings the edges into line with their ends, so that they run straight
//! where they can.

use super::ends::follow;
use super::net::{Net, Runs};
use super::position::half_room;
use super::{is_dummy, Kind, LNode, LayeredOptions};
use crate::graph::math::{by, max, min, or};

/// How far apart two edges may be at both ends and still count as twins.
pub(super) const TWIN: f64 = 1.0;
/// A node, with what it is already in line with, moves this far at most
/// to bring one more of its edges into line.
const SNAP: f64 = 12.0;
/// Bends with no node in line with them move this far at most.
const BEND_SNAP: f64 = 24.0;

/// Marks the ranks that hold only bends, if there are any. An edge does not
/// have to turn there.
pub(super) fn empty_ranks(g: &Net) -> Option<Vec<bool>> {
    let Net {
        max_rank,
        ref kind,
        ref layer_start,
        ref order,
        ..
    } = *g;
    let mut empty = vec![false; max_rank + 1];
    let mut any = false;
    for r in 1..max_rank {
        let row = &order[layer_start[r]..layer_start[r + 1]];
        if !row.is_empty() && row.iter().all(|&v| kind[v] == Kind::Dummy) {
            empty[r] = true;
            any = true;
        }
    }
    any.then_some(empty)
}

/// Whether a rank is one of those.
pub(super) fn empty_at(empty: Option<&[bool]>, r: usize) -> bool {
    empty.is_some_and(|empty| empty[r])
}

/// Brings the labels and bends of each edge into line with an end of the
/// edge, so that it runs straight from that end and turns once, at the
/// other. The end is the one that has fewer edges beside it on its node,
/// which is the one nearer the middle of its side, or else the other. The
/// edge is as near to that line as what is beside it leaves room, and the
/// other end may then move along its node to meet it. Bends in ranks that
/// hold nothing else are left to `straighten`. An edge with no one line
/// that all of its labels and bends have room on has each brought into line
/// with the nearest point above or below that is held in place.
pub(super) fn align_labels(
    g: &Net,
    nodes: &[LNode],
    xs: &mut [f64],
    free: &[Vec<usize>; 2],
    opt: &LayeredOptions,
    empty: Option<&[bool]>,
) {
    let sep = opt.edge_sep;
    let Net {
        n,
        real,
        max_rank,
        ref kind,
        ref rank,
        ref left,
        ref right,
        ref ef,
        ref et,
        ref efd,
        ref etd,
        ref succ_start,
        ref succ_e,
        ref pred_start,
        ref pred_e,
        ref layer_start,
        ref order,
        ref pos,
        ..
    } = *g;
    let placed = |v: usize| {
        kind[v] == Kind::Label || kind[v] == Kind::Dummy && !empty.is_some_and(|e| e[rank[v]])
    };
    // Where segment `e` ends on the way up (side 0) or down, and how many ends share that side
    // of the node there: none for a point that is not on a node.
    let end = |xs: &[f64], e: usize, side: usize| {
        let u = if side == 0 { ef[e] } else { et[e] };
        let x = if side == 0 {
            xs[u] + efd[e]
        } else {
            xs[u] + etd[e]
        };
        let sharing = if u < real && nodes[u].kind == Kind::Node {
            free[1 - side][u]
        } else {
            0
        };
        (x, sharing)
    };
    // The room the neighbours in its rank leave a label or bend: a full gap from a node or
    // between two labels, half of one between a label and a line that passes it.
    let room = |xs: &[f64], v: usize| {
        let s = layer_start[rank[v]];
        let i = s + pos[v];
        // `facing` is the room of the other one and of `v` on the sides
        // that face each other. A label beside its line has none on the
        // side of the line: that side is a line.
        let clear = |other: usize, facing: (f64, f64)| {
            let bare = |u: usize, room: f64| kind[u] == Kind::Dummy || room == 0.0;
            facing.0
                + facing.1
                + if kind[other] == Kind::Node {
                    opt.node_sep / 2.0 + sep / 2.0
                } else if bare(other, facing.0) == bare(v, facing.1) {
                    sep
                } else {
                    sep / 2.0
                }
        };
        let least = if i > s {
            let other = order[i - 1];
            xs[other] + clear(other, (right[other], left[v]))
        } else {
            f64::NEG_INFINITY
        };
        let most = if i + 1 < layer_start[rank[v] + 1] {
            let other = order[i + 1];
            xs[other] - clear(other, (left[other], right[v]))
        } else {
            f64::INFINITY
        };
        (least, most)
    };
    // The place between `lo` and `hi` that is in line with one of two ends, or else nearest
    // the first choice.
    let choose = |x: f64, up: (f64, usize), down: (f64, usize), lo: f64, hi: f64| {
        let up_first = if up.1 != down.1 {
            up.1 < down.1
        } else {
            (up.0 - x).abs() <= (down.0 - x).abs()
        };
        let choices = if up_first {
            [up.0, down.0]
        } else {
            [down.0, up.0]
        };
        choices
            .into_iter()
            .find(|&choice| choice >= lo && choice <= hi)
            .unwrap_or_else(|| max(lo, min(hi, choices[0])))
    };
    let mut done = vec![false; n];
    let mut chain = Vec::new();
    for r in 1..max_rank {
        for i in layer_start[r]..layer_start[r + 1] {
            if !placed(order[i]) || done[order[i]] {
                continue;
            }
            // The edge's labels and bends from its first node to its last, and the room they
            // share.
            let mut top = order[i];
            while is_dummy(kind[ef[pred_e[pred_start[top]]]]) {
                top = ef[pred_e[pred_start[top]]];
            }
            let mut bottom = top;
            let mut lo = f64::NEG_INFINITY;
            let mut hi = f64::INFINITY;
            chain.clear();
            let mut d = top;
            while is_dummy(kind[d]) {
                bottom = d;
                if placed(d) {
                    done[d] = true;
                    chain.push(d);
                    let (least, most) = room(xs, d);
                    if least > lo {
                        lo = least;
                    }
                    if most < hi {
                        hi = most;
                    }
                }
                d = et[succ_e[succ_start[d]]];
            }
            if lo <= hi {
                let up = end(xs, pred_e[pred_start[top]], 0);
                let down = end(xs, succ_e[succ_start[bottom]], 1);
                let x = choose(xs[chain[0]], up, down, lo, hi);
                for &d in &chain {
                    xs[d] = x;
                }
                continue;
            }
            for &d in &chain {
                let (least, most) = room(xs, d);
                if least > most {
                    continue;
                }
                let up = end(xs, follow(g, empty, pred_e[pred_start[d]], 0), 0);
                let down = end(xs, follow(g, empty, succ_e[succ_start[d]], 1), 1);
                xs[d] = choose(xs[d], up, down, least, most);
            }
        }
    }
}

/// Joins the blocks of x and y into one, the smaller into the larger: the
/// fewest members change their block.
pub(super) fn join(block: &mut [usize], members: &mut [Vec<usize>], x: usize, y: usize) {
    let mut keep = block[x];
    let mut drop = block[y];
    if keep == drop {
        return;
    }
    if members[keep].len() < members[drop].len() {
        (keep, drop) = (drop, keep);
    }
    let moved = std::mem::take(&mut members[drop]);
    for &v in &moved {
        block[v] = keep;
    }
    members[keep].extend(moved);
}

/// Brings edges that are nearly straight into line, by moving a node or a
/// bend a little across the flow, where the nodes beside it leave room.
/// What is in line with it moves too, so each move leaves one more edge
/// straight.
pub(super) fn snap(g: &Net, xs: &mut [f64], empty: Option<&[bool]>, opt: &LayeredOptions) {
    let Net {
        n,
        ref kind,
        ref rank,
        ref ef,
        ref et,
        ref efd,
        ref etd,
        ref layer_start,
        ref order,
        ref pos,
        ..
    } = *g;
    let passed = |u: usize| empty.is_some_and(|empty| kind[u] == Kind::Dummy && empty[rank[u]]);
    // Each edge from one point that is held in place to the next, past the bends in ranks that
    // hold nothing else.
    let mut a = Vec::new();
    let mut b = Vec::new();
    let mut da = Vec::new();
    let mut db = Vec::new();
    for e in 0..ef.len() {
        if passed(ef[e]) {
            continue;
        }
        let f = follow(g, empty, e, 1);
        a.push(ef[e]);
        b.push(et[f]);
        da.push(efd[e]);
        db.push(etd[f]);
    }
    let off = |xs: &[f64], k: usize| xs[b[k]] + db[k] - xs[a[k]] - da[k];
    // The nodes in line with each other move as one.
    let mut block: Vec<usize> = (0..n).collect();
    let mut members: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();
    let mut near = Vec::new();
    for k in 0..a.len() {
        let d = off(xs, k).abs();
        if d < 0.01 {
            join(&mut block, &mut members, a[k], b[k]);
        } else if d <= BEND_SNAP {
            near.push(k);
        }
    }
    if near.is_empty() {
        return;
    }
    near.sort_by(|&x, &y| by(or(off(xs, x).abs() - off(xs, y).abs(), x as f64 - y as f64)));
    let room: Vec<(f64, f64)> = (0..n).map(|v| half_room(g, opt, v)).collect();
    // Whether every node of a block can move by `shift` and keep its room from those beside it.
    let free = |xs: &[f64], block: &[usize], members: &[Vec<usize>], id: usize, shift: f64| {
        for &v in &members[id] {
            let s = layer_start[rank[v]];
            let end = layer_start[rank[v] + 1];
            let i = s + pos[v];
            if i > s
                && block[order[i - 1]] != id
                && xs[v] + shift - xs[order[i - 1]] < room[v].0 + room[order[i - 1]].1 - 0.01
            {
                return false;
            }
            if i + 1 < end
                && block[order[i + 1]] != id
                && xs[order[i + 1]] - xs[v] - shift < room[v].1 + room[order[i + 1]].0 - 0.01
            {
                return false;
            }
        }
        true
    };
    for &k in &near {
        let d = off(xs, k);
        if d.abs() < 0.01 {
            join(&mut block, &mut members, a[k], b[k]);
            continue;
        }
        if d.abs() > BEND_SNAP || block[a[k]] == block[b[k]] {
            continue;
        }
        // The smaller of the two blocks moves, if it can, and else the other.
        let upper = block[a[k]];
        let lower = block[b[k]];
        let first = if members[upper].len() <= members[lower].len() {
            upper
        } else {
            lower
        };
        for id in [first, if first == upper { lower } else { upper }] {
            let shift = if id == upper { d } else { -d };
            if d.abs() > SNAP && !members[id].iter().all(|&v| kind[v] == Kind::Dummy) {
                continue;
            }
            if !free(xs, &block, &members, id, shift) {
                continue;
            }
            for &v in &members[id] {
                xs[v] += shift;
            }
            join(&mut block, &mut members, a[k], b[k]);
            break;
        }
    }
}

/// Moves the bends in ranks that hold only bends onto the straight line
/// between the nearest points of their edges that are held in place, and
/// marks the ones that can be left out of the route. `runs` gives the bends
/// of each edge, one in every rank. `sep` is the room kept between the
/// bends of twin edges, or 0 to leave those out as well.
pub(super) fn straighten(
    g: &Net,
    runs: &Runs,
    xs: &mut [f64],
    empty: &[bool],
    sep: f64,
    on_line: &mut [bool],
) {
    let Net {
        max_rank,
        ref ef,
        ref et,
        ref efd,
        ref etd,
        ref succ_start,
        ref succ_e,
        ref pred_start,
        ref pred_e,
        ref layer_start,
        ref order,
        ..
    } = *g;

    let mut want = vec![0.0; xs.len()];
    // The points that each bend's edge runs between, across the ranks that hold only bends.
    let mut from = vec![0.0; xs.len()];
    let mut to = vec![0.0; xs.len()];
    for ei in 0..runs.span.len() {
        let (d0, end) = (runs.bends(ei).start, runs.bends(ei).end);
        // A bend's rank is its place in the run, counted from the rank after the edge's first
        // node.
        let base = g.rank[d0];
        let mut d = d0;
        while d < end {
            if !empty[base + d - d0] {
                d += 1;
                continue;
            }
            let mut last = d;
            while last + 1 < end && empty[base + last + 1 - d0] {
                last += 1;
            }
            let above = pred_e[pred_start[d]];
            let below = succ_e[succ_start[last]];
            let x0 = xs[ef[above]] + efd[above];
            let x1 = xs[et[below]] + etd[below];
            let steps = (last - d + 2) as f64;
            for k in d..=last {
                want[k] = x0 + (x1 - x0) * (k - d + 1) as f64 / steps;
                from[k] = x0;
                to[k] = x1;
            }
            d = last + 1;
        }
    }

    // Nothing in such a rank is in a bend's way, so each one goes onto its line and out of the
    // route. Only twins stay: bends of edges that run between the same two points, which would
    // otherwise be drawn as one. They take places a little apart, around the line.
    let mut twins = Vec::new();
    for r in 1..max_rank {
        if !empty[r] {
            continue;
        }
        let mut row = order[layer_start[r]..layer_start[r + 1]].to_vec();
        row.sort_by(|&a, &b| {
            by(or(
                or(from[a] - from[b], to[a] - to[b]),
                a as f64 - b as f64,
            ))
        });
        let mut i = 0;
        while i < row.len() {
            twins.clear();
            let mut j = i;
            while j < row.len()
                && (from[row[j]] - from[row[i]]).abs() < TWIN
                && (to[row[j]] - to[row[i]]).abs() < TWIN
            {
                twins.push(row[j]);
                j += 1;
            }
            // The twins keep the order the rank gave them, so that two edges do not swap sides
            // on the way.
            twins.sort_by_key(|&d| g.pos[d]);
            for (k, &d) in twins.iter().enumerate() {
                xs[d] = want[d] + (k as f64 - (twins.len() - 1) as f64 / 2.0) * sep;
                if twins.len() == 1 || sep == 0.0 {
                    on_line[d] = true;
                }
            }
            i = j;
        }
    }
}

/// In a rank that holds labels and bends but no nodes, a bend takes its
/// edge straight through between the labels. Where the edge would pass
/// clear of every label anyway, the bend is left out, and the edge turns in
/// the whole height between the ranks on either side.
pub(super) fn past_labels(g: &Net, runs: &Runs, xs: &mut [f64], clear: f64, on_line: &mut [bool]) {
    let Net {
        max_rank,
        ref kind,
        ref rank,
        ref ef,
        ref et,
        ref efd,
        ref etd,
        ref succ_start,
        ref succ_e,
        ref pred_start,
        ref pred_e,
        ref layer_start,
        ref order,
        ..
    } = *g;
    let mut labelled = vec![false; max_rank + 1];
    let mut any = false;
    for r in 1..max_rank {
        let mut labels = false;
        let mut others = false;
        for &v in &order[layer_start[r]..layer_start[r + 1]] {
            let kind = kind[v];
            if kind == Kind::Label {
                labels = true;
            } else if kind != Kind::Dummy {
                others = true;
            }
        }
        if labels && !others {
            labelled[r] = true;
            any = true;
        }
    }
    if !any {
        return;
    }
    for ei in 0..runs.span.len() {
        let (d0, end) = (runs.bends(ei).start, runs.bends(ei).end);
        for d in d0..end {
            if kind[d] != Kind::Dummy || !labelled[rank[d]] {
                continue;
            }
            // The points on either side that the edge is held at, past any bends already left
            // out.
            let mut first = d;
            let mut last = d;
            while first > d0 && on_line[first - 1] {
                first -= 1;
            }
            while last + 1 < end && on_line[last + 1] {
                last += 1;
            }
            let above = pred_e[pred_start[first]];
            let below = succ_e[succ_start[last]];
            let from = xs[ef[above]] + efd[above];
            let to = xs[et[below]] + etd[below];
            let lo = min(from, to) - clear;
            let hi = max(from, to) + clear;
            let r = rank[d];
            let free = order[layer_start[r]..layer_start[r + 1]]
                .iter()
                .all(|&label| {
                    !(kind[label] == Kind::Label
                        && xs[label] + g.right[label] > lo
                        && xs[label] - g.left[label] < hi)
                });
            if !free {
                continue;
            }
            on_line[d] = true;
            // The bends left out between the two points lie on the line between them.
            let steps = (last - first + 2) as f64;
            for k in first..=last {
                xs[k] = from + (to - from) * (k - first + 1) as f64 / steps;
            }
        }
    }
}
