//! The place of each node across the flow, by the method of Brandes and
//! Köpf: four layouts that line each node up with its neighbours, one
//! per corner of the page, and the middle of the four.

use super::net::Net;
use super::{is_dummy, Kind, LayeredOptions};

/// Sorts the segments of each node by where their other ends are, so
/// that the middle ones are its medians. A list is short and nearly
/// sorted, so it is sorted by insertion.
fn sort_neighbours(start: &[usize], list: &mut [usize], other: &[usize], pos: &[usize]) {
    for v in start.windows(2) {
        let own = &mut list[v[0]..v[1]];
        for i in 1..own.len() {
            let item = own[i];
            let key = (pos[other[item]], item);
            let mut j = i;
            while j > 0 && (pos[other[own[j - 1]]], own[j - 1]) > key {
                own[j] = own[j - 1];
                j -= 1;
            }
            own[j] = item;
        }
    }
}

/// The room a node takes on its left and on its right, with its share of
/// the gap beside it. A port on the border of a group is a point that an
/// edge goes through, and needs no more than a bend.
pub(super) fn half_room(g: &Net, opt: &LayeredOptions, v: usize) -> (f64, f64) {
    let gap = if g.kind[v] == Kind::Node {
        opt.node_sep
    } else {
        opt.edge_sep
    } / 2.0;
    (g.left[v] + gap, g.right[v] + gap)
}

/// The segments that may not be straight: an edge between two nodes gives
/// way to a long edge that it would cross between two of its bends.
fn conflicts(g: &Net) -> Vec<bool> {
    let mut conflict = vec![false; g.ef.len()];
    for r in 1..=g.max_rank {
        let above = g.row(r - 1).len();
        let row = g.row(r);
        let mut from = 0;
        let mut scan = 0;
        for (i, &v) in row.iter().enumerate() {
            // The bend above, when this is a bend of the same edge.
            let inner = is_dummy(g.kind[v])
                .then(|| g.ef[g.pred_e[g.pred_start[v]]])
                .filter(|&u| is_dummy(g.kind[u]));
            if inner.is_none() && i + 1 < row.len() {
                continue;
            }
            let to = inner.map_or(above, |u| g.pos[u]);
            for &w in &row[scan..=i] {
                for &e in &g.pred_e[g.pred_start[w]..g.pred_start[w + 1]] {
                    let up = g.pos[g.ef[e]];
                    let long = is_dummy(g.kind[w]) && is_dummy(g.kind[g.ef[e]]);
                    if (up < from || to < up) && !long {
                        conflict[e] = true;
                    }
                }
            }
            scan = i + 1;
            from = to;
        }
    }
    conflict
}

/// The nodes in line with each other: a block, known by one of them.
struct Blocks {
    root: Vec<usize>,
    /// Where each node is from its root, so that the edges between them
    /// meet where they are attached.
    shift: Vec<f64>,
}

/// Lines each node up with a median of its neighbours above (`up`) or
/// below. Of two that want to cross, the first one met has its way: from
/// the left, or from the right.
fn align(g: &Net, conflict: &[bool], up: bool, right: bool) -> Blocks {
    let (start, list, other, own_dx, other_dx) = if up {
        (&g.pred_start, &g.pred_e, &g.ef, &g.etd, &g.efd)
    } else {
        (&g.succ_start, &g.succ_e, &g.et, &g.efd, &g.etd)
    };
    let mut root: Vec<usize> = (0..g.n).collect();
    let mut shift = vec![0.0; g.n];
    let mut taken = vec![false; g.n];
    let mut own = Vec::new();
    for step in 1..=g.max_rank {
        let (r, near) = if up {
            (step, step - 1)
        } else {
            (g.max_rank - step, g.max_rank - step + 1)
        };
        let last = g.row(near).len() as isize - 1;
        let mut before = -1;
        for k in 0..g.row(r).len() {
            let row = g.row(r);
            let v = if right {
                row[row.len() - 1 - k]
            } else {
                row[k]
            };
            own.clear();
            let all = &list[start[v]..start[v + 1]];
            own.extend(all.iter().copied().filter(|&e| !g.minor[e]));
            if own.is_empty() {
                continue;
            }
            let (lo, hi) = (own[(own.len() - 1) >> 1], own[own.len() >> 1]);
            let medians = if right { [hi, lo] } else { [lo, hi] };
            for e in medians {
                let w = other[e];
                let place = if right {
                    last - g.pos[w] as isize
                } else {
                    g.pos[w] as isize
                };
                if !taken[v] && before < place && !conflict[e] {
                    taken[v] = true;
                    root[v] = root[w];
                    shift[v] = shift[w] + other_dx[e] - own_dx[e];
                    before = place;
                }
            }
        }
    }
    Blocks { root, shift }
}

/// Places the blocks as near to one side as the room of their nodes lets
/// them, then each as near to what is after it.
fn compact(g: &Net, room: &[(f64, f64)], blocks: &Blocks, right: bool) -> Vec<f64> {
    let Blocks { root, shift } = blocks;
    // For each pair of neighbours: the block on the near side, the other,
    // and the least distance between them.
    let mut pairs: Vec<(usize, usize, f64)> = Vec::with_capacity(g.n);
    let mut start = vec![0usize; g.n + 1];
    let mut waiting = vec![0usize; g.n];
    for r in 0..=g.max_rank {
        for pair in g.row(r).windows(2) {
            let (a, b) = if right {
                (pair[1], pair[0])
            } else {
                (pair[0], pair[1])
            };
            let sep = room[pair[0]].1 + room[pair[1]].0;
            let apart = if right {
                sep - shift[a] + shift[b]
            } else {
                sep + shift[a] - shift[b]
            };
            pairs.push((root[a], root[b], apart));
            waiting[root[b]] += 1;
            start[root[a] + 1] += 1;
        }
    }
    for i in 0..g.n {
        start[i + 1] += start[i];
    }
    let mut fill = start[..g.n].to_vec();
    let mut after = vec![0usize; pairs.len()];
    for (e, &(a, ..)) in pairs.iter().enumerate() {
        after[fill[a]] = e;
        fill[a] += 1;
    }

    let mut x = vec![0.0; g.n];
    let mut sorted: Vec<usize> = (0..g.n)
        .filter(|&i| root[i] == i && waiting[i] == 0)
        .collect();
    let mut q = 0;
    while let Some(&v) = sorted.get(q) {
        for &e in &after[start[v]..start[v + 1]] {
            let (_, w, apart) = pairs[e];
            if x[v] + apart > x[w] {
                x[w] = x[v] + apart;
            }
            waiting[w] -= 1;
            if waiting[w] == 0 {
                sorted.push(w);
            }
        }
        q += 1;
    }
    for &v in sorted.iter().rev() {
        let least = after[start[v]..start[v + 1]]
            .iter()
            .map(|&e| x[pairs[e].1] - pairs[e].2)
            .reduce(f64::min);
        if let Some(least) = least.filter(|&least| least > x[v]) {
            x[v] = least;
        }
    }
    (0..g.n)
        .map(|i| (if right { -x[root[i]] } else { x[root[i]] }) + shift[i])
        .collect()
}

/// The mean of the two middle values of four.
fn middle([mut a, mut b, mut c, mut d]: [f64; 4]) -> f64 {
    if a > b {
        (a, b) = (b, a);
    }
    if c > d {
        (c, d) = (d, c);
    }
    if a > c {
        c = a;
    }
    if b > d {
        b = d;
    }
    (b + c) / 2.0
}

/// Gives each node of the net its place. The segments of each node are
/// left in the order of their other ends.
pub(super) fn position(g: &mut Net, opt: &LayeredOptions) -> Vec<f64> {
    sort_neighbours(&g.succ_start, &mut g.succ_e, &g.et, &g.pos);
    sort_neighbours(&g.pred_start, &mut g.pred_e, &g.ef, &g.pos);
    let g = &*g;
    let room: Vec<(f64, f64)> = (0..g.n).map(|v| half_room(g, opt, v)).collect();
    let conflict = conflicts(g);
    let mut layouts =
        [(true, false), (true, true), (false, false), (false, true)].map(|(up, right)| {
            let blocks = align(g, &conflict, up, right);
            compact(g, &room, &blocks, right)
        });
    // The four are moved onto the narrowest one, by the side each of them
    // started from.
    let extents = [0, 1, 2, 3].map(|k| g.extent(&layouts[k]));
    let width = |k: usize| extents[k].1 - extents[k].0;
    let narrowest = (1..4).fold(0, |best, k| if width(k) < width(best) { k } else { best });
    for (k, xs) in layouts.iter_mut().enumerate() {
        let delta = if k % 2 == 0 {
            extents[narrowest].0 - extents[k].0
        } else {
            extents[narrowest].1 - extents[k].1
        };
        xs.iter_mut().for_each(|x| *x += delta);
    }
    (0..g.n)
        .map(|i| middle([0, 1, 2, 3].map(|k| layouts[k][i])))
        .collect()
}
