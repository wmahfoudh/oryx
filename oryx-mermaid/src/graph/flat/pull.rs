//! Brings what leads to a held end near it.

use super::net::{Net, Runs};
use super::position::half_room;
use super::{Kind, LEdge, LayeredOptions, IN_LINE};
use crate::graph::math::{by, max, min};

/// Pulls the bends and the loose nodes towards the ends that are held.
///
/// The placing step lines up one bend with each node. The ends held along
/// the side of a group leave the rest of their bends packed together, and
/// the nodes they come from stacked at the middle of the side. Here the
/// ranks are gone over twice, up from the held heads and down from the
/// held tails. A bend, or a node with no edge on the other side, moves to
/// the median of where its edges end, when one of those ends is held or
/// was pulled.
pub(super) fn pull_to_held(
    g: &Net,
    edges: &[LEdge],
    runs: &Runs,
    opt: &LayeredOptions,
    xs: &mut [f64],
) {
    let mut from = vec![false; g.ef.len()];
    let mut to = vec![false; g.ef.len()];
    for (ei, e) in edges.iter().enumerate().filter(|&(ei, _)| !runs.direct[ei]) {
        // A line held beside a box is pulled by nothing: what is between
        // its ends keeps its place, and the line goes around it.
        let tail = e.tail_fixed && !e.tail_aside;
        let head = e.head_fixed && !e.head_aside;
        let (upper, lower) = if e.reversed {
            (head, tail)
        } else {
            (tail, head)
        };
        from[runs.first_seg[ei]] = upper;
        to[runs.last_seg[ei]] = lower;
    }
    let mut pulled = vec![false; g.n];
    if to.contains(&true) {
        sweep(g, opt, &to, false, &mut pulled, xs);
    }
    if from.contains(&true) {
        sweep(g, opt, &from, true, &mut pulled, xs);
    }
}

fn sweep(
    g: &Net,
    opt: &LayeredOptions,
    held: &[bool],
    down: bool,
    pulled: &mut [bool],
    xs: &mut [f64],
) {
    let (start, list, other, away) = if down {
        (&g.pred_start, &g.pred_e, &g.ef, &g.succ_start)
    } else {
        (&g.succ_start, &g.succ_e, &g.et, &g.pred_start)
    };
    // What this sweep pulled. What the sweep before pulled stays.
    let mut now = vec![false; g.n];
    for step in 1..=g.max_rank {
        let row = g.row(if down { step } else { g.max_rank - step });
        let mut wanted: Vec<f64> = row.iter().map(|&v| xs[v]).collect();
        let mut moves = false;
        for (&v, wanted) in row.iter().zip(&mut wanted) {
            let loose = match g.kind[v] {
                Kind::Dummy | Kind::Label => true,
                Kind::Node => away[v + 1] == away[v],
                Kind::StartPort | Kind::EndPort => false,
            };
            // An edge that goes around by the side of a node does not say
            // where the node is.
            let own = list[start[v]..start[v + 1]]
                .iter()
                .filter(|&&e| !g.minor[e]);
            if pulled[v] || !loose || !own.clone().any(|&e| held[e] || now[other[e]]) {
                continue;
            }
            let end = |&e: &usize| {
                let dx = g.efd[e] - g.etd[e];
                xs[other[e]] + if down { dx } else { -dx }
            };
            let mut ends: Vec<f64> = own.map(end).collect();
            ends.sort_by(|a, b| by(a - b));
            *wanted = (ends[(ends.len() - 1) >> 1] + ends[ends.len() >> 1]) / 2.0;
            now[v] = true;
            moves |= (*wanted - xs[v]).abs() > IN_LINE;
        }
        if moves {
            settle_row(g, opt, row, wanted, xs);
        }
    }
    for (pulled, now) in pulled.iter_mut().zip(now) {
        *pulled |= now;
    }
}

/// Places a rank again, in its order and with the room of its nodes: each
/// goes as far towards its place as it can, pushed from the left, and
/// from the right, and takes the middle of the two.
fn settle_row(g: &Net, opt: &LayeredOptions, row: &[usize], wanted: Vec<f64>, xs: &mut [f64]) {
    let room: Vec<(f64, f64)> = row.iter().map(|&v| half_room(g, opt, v)).collect();
    let mut right = wanted.clone();
    let mut left = wanted;
    for i in 1..row.len() {
        left[i] = max(left[i], left[i - 1] + room[i - 1].1 + room[i].0);
    }
    for i in (1..row.len()).rev() {
        right[i - 1] = min(right[i - 1], right[i] - room[i - 1].1 - room[i].0);
    }
    for (i, &v) in row.iter().enumerate() {
        xs[v] = (left[i] + right[i]) / 2.0;
    }
}
