//! The net: the graph with each edge cut at every rank it crosses, which
//! is what the steps order and place.

use std::collections::HashMap;

use super::ends::{End, Ends};
use super::position::half_room;
use super::{Groups, Hand, Kind, LEdge, LNode, LayeredOptions};
use crate::graph::math::{by, max};

/// An edge gets a bend in every rank it skips. Past this many, the
/// longest edges are drawn as one direct line instead, which keeps a huge
/// graph from exhausting time and memory.
const MAX_DUMMIES: usize = 20000;

/// The nodes of the graph, then the bends and labels of its edges. A
/// segment goes from one rank to the next, and is found by its index in
/// the lists of its two ends.
pub(super) struct Net {
    pub(super) n: usize,
    /// How many of the nodes are the graph's own: they come first.
    pub(super) real: usize,
    pub(super) max_rank: usize,
    pub(super) w: Vec<f64>,
    /// The room of each node on the left and on the right of the point
    /// its edges meet.
    pub(super) left: Vec<f64>,
    pub(super) right: Vec<f64>,
    pub(super) h: Vec<f64>,
    pub(super) kind: Vec<Kind>,
    pub(super) rank: Vec<usize>,
    /// The upper and the lower node of each segment.
    pub(super) ef: Vec<usize>,
    pub(super) et: Vec<usize>,
    /// Where each segment meets them, from their middle.
    pub(super) efd: Vec<f64>,
    pub(super) etd: Vec<f64>,
    /// The segments whose lower end, then whose upper end, is beside its
    /// node.
    pub(super) aside: [Vec<bool>; 2],
    /// The segments that do not decide where a node is.
    pub(super) minor: Vec<bool>,
    /// The segments below a node are `succ_e[succ_start[v]..succ_start[v + 1]]`,
    /// those above it the same in `pred_e`.
    pub(super) succ_start: Vec<usize>,
    pub(super) succ_e: Vec<usize>,
    pub(super) pred_start: Vec<usize>,
    pub(super) pred_e: Vec<usize>,
    /// The nodes of a rank are `order[layer_start[r]..layer_start[r + 1]]`,
    /// from left to right, and `pos` is a node's place in its rank.
    pub(super) layer_start: Vec<usize>,
    pub(super) order: Vec<usize>,
    pub(super) pos: Vec<usize>,
    /// Whether the caller put an end off the middle of its side.
    pub(super) offsets: bool,
    /// The ranks whose order is the caller's.
    pub(super) fixed: Vec<bool>,
    /// The group of each node, and the parent of each group, -1 for none.
    pub(super) grp: Option<Vec<i32>>,
    pub(super) group_parent: Option<Vec<i32>>,
}

/// How each edge runs through the net.
pub(super) struct Runs {
    /// The ranks between its two ends.
    pub(super) span: Vec<usize>,
    /// The edges that are not in the net.
    pub(super) direct: Vec<bool>,
    /// Its bends follow each other, one in every rank it skips.
    first_dummy: Vec<Option<usize>>,
    pub(super) label_node: Vec<Option<usize>>,
    pub(super) first_seg: Vec<usize>,
    pub(super) last_seg: Vec<usize>,
    /// Where the arrowheads of the edges with a label in each rank are: 1
    /// under the rank, 2 above it, 3 on both sides or on none.
    pub(super) heads: Vec<u8>,
}

impl Runs {
    pub(super) fn bends(&self, ei: usize) -> std::ops::Range<usize> {
        match self.first_dummy[ei] {
            Some(d0) => d0..d0 + self.span[ei] - 1,
            None => 0..0,
        }
    }

    /// Measures the edges, and takes the longest ones out of the net when
    /// they would add too many bends. Gives the bends that are left.
    fn measure(nodes: &[LNode], edges: &[LEdge], max_rank: usize) -> (Runs, usize) {
        let m = edges.len();
        let span: Vec<usize> = edges
            .iter()
            .map(|e| nodes[e.head].rank.abs_diff(nodes[e.tail].rank))
            .collect();
        let mut dummies: usize = span.iter().map(|s| s.saturating_sub(1)).sum();
        let mut direct = vec![false; m];
        if dummies > MAX_DUMMIES {
            let mut longest: Vec<usize> = (0..m).filter(|&ei| span[ei] > 1).collect();
            longest.sort_by(|&a, &b| span[b].cmp(&span[a]).then(a.cmp(&b)));
            for ei in longest {
                if dummies <= MAX_DUMMIES {
                    break;
                }
                direct[ei] = true;
                dummies -= span[ei] - 1;
            }
        }
        let runs = Runs {
            span,
            direct,
            first_dummy: vec![None; m],
            label_node: vec![None; m],
            first_seg: vec![0; m],
            last_seg: vec![0; m],
            heads: vec![0; max_rank + 1],
        };
        (runs, dummies)
    }
}

/// The rank of a label, halfway along its edge.
///
/// An edge that passes ranks of nodes has its label in one of those,
/// beside the nodes, where it takes no height of its own: the one
/// halfway, or of the two either side of halfway, the one nearer the node
/// the edge starts from. An edge between two neighbouring ranks has its
/// label in the rank between them.
fn label_rank(above: usize, below: usize, reversed: bool, step: usize) -> usize {
    let halfway = above + ((below - above) >> 1);
    let odd = halfway & 1 == 1;
    let wants_odd = below - above < 4;
    if step != 2 || odd == wants_odd {
        halfway
    } else if reversed {
        halfway + 1
    } else {
        halfway - 1
    }
}

impl Net {
    /// Cuts the edges at the ranks. The nodes have their ranks, and the
    /// edges that go against the flow are marked.
    pub(super) fn new(
        nodes: &[LNode],
        edges: &[LEdge],
        opt: &LayeredOptions,
        step: usize,
    ) -> (Net, Runs, Option<Ends>) {
        let real = nodes.len();
        let max_rank = nodes.iter().map(|node| node.rank).max().unwrap_or(0);
        let (mut runs, dummies) = Runs::measure(nodes, edges, max_rank);
        let n = real + dummies;
        let segments = (0..edges.len())
            .filter(|&ei| !runs.direct[ei])
            .map(|ei| runs.span[ei])
            .sum();
        let mut w: Vec<f64> = nodes.iter().map(|node| node.w).collect();
        let mut h: Vec<f64> = nodes.iter().map(|node| node.h).collect();
        let mut kind: Vec<Kind> = nodes.iter().map(|node| node.kind).collect();
        let mut rank: Vec<usize> = nodes.iter().map(|node| node.rank).collect();
        let mut key: Vec<f64> = nodes.iter().map(|node| node.key).collect();
        w.resize(n, 0.0);
        h.resize(n, 0.0);
        kind.resize(n, Kind::Dummy);
        rank.resize(n, 0);
        key.resize(n, f64::NAN);
        let mut ef = vec![0usize; segments];
        let mut et = vec![0usize; segments];
        let mut efd = vec![0.0; segments];
        let mut etd = vec![0.0; segments];
        let mut from_aside = vec![false; segments];
        let mut to_aside = vec![false; segments];
        let shared = nodes
            .iter()
            .any(|node| node.span > 0.0 && node.kind == Kind::Node);
        let mut ends = shared.then(|| Ends {
            from: vec![End::Held; segments],
            to: vec![End::Held; segments],
        });
        let mut offsets = false;
        let mut next = real;
        let mut ce = 0;
        for (ei, e) in edges.iter().enumerate() {
            if runs.direct[ei] {
                continue;
            }
            // From here the edge is read down the ranks, whichever way it
            // heads.
            let up = e.reversed;
            let (a, b) = if up {
                (e.head, e.tail)
            } else {
                (e.tail, e.head)
            };
            let (a_dx, b_dx) = if up {
                (e.head_dx, e.tail_dx)
            } else {
                (e.tail_dx, e.head_dx)
            };
            let (a_fixed, b_fixed) = if up {
                (e.head_fixed, e.tail_fixed)
            } else {
                (e.tail_fixed, e.head_fixed)
            };
            offsets |= a_dx != 0.0 || b_dx != 0.0;
            let (ra, rb) = (rank[a], rank[b]);
            let label = (e.label_w > 0.0).then(|| label_rank(ra, rb, up, step));
            if rb - ra > 1 {
                runs.first_dummy[ei] = Some(next);
            }
            runs.first_seg[ei] = ce;
            let mut prev = a;
            for r in ra + 1..rb {
                let d = next;
                next += 1;
                rank[d] = r;
                key[d] = key[a] + (key[b] - key[a]) * (r - ra) as f64 / (rb - ra) as f64;
                if Some(r) == label {
                    w[d] = e.label_w;
                    h[d] = e.label_h;
                    kind[d] = Kind::Label;
                    runs.label_node[ei] = Some(d);
                    runs.heads[r] |= match e.arrows {
                        (false, true) => 1 + u8::from(up),
                        (true, false) => 2 - u8::from(up),
                        _ => 3,
                    };
                }
                ef[ce] = prev;
                et[ce] = d;
                ce += 1;
                prev = d;
            }
            ef[ce] = prev;
            et[ce] = b;
            efd[runs.first_seg[ei]] = a_dx;
            etd[ce] = b_dx;
            (from_aside[runs.first_seg[ei]], to_aside[ce]) = if up {
                (e.head_aside, e.tail_aside)
            } else {
                (e.tail_aside, e.head_aside)
            };
            runs.last_seg[ei] = ce;
            if let Some(ends) = &mut ends {
                if !a_fixed {
                    ends.from[runs.first_seg[ei]] = if up { End::Arrives } else { End::Leaves };
                }
                if !b_fixed {
                    ends.to[ce] = if up { End::Leaves } else { End::Arrives };
                }
            }
            ce += 1;
        }

        let grp = opt
            .groups
            .as_ref()
            .map(|groups| groups_of_bends(groups, edges, &runs, n));
        let (succ_start, succ_e) = by_node(&ef, n);
        let (pred_start, pred_e) = by_node(&et, n);
        let mut layer_start = vec![0usize; max_rank + 2];
        for &r in &rank {
            layer_start[r + 1] += 1;
        }
        for r in 0..=max_rank {
            layer_start[r + 1] += layer_start[r];
        }
        let mut net = Net {
            n,
            real,
            max_rank,
            aside: [to_aside, from_aside],
            minor: Vec::new(),
            left: w.iter().map(|w| w / 2.0).collect(),
            right: w.iter().map(|w| w / 2.0).collect(),
            w,
            h,
            kind,
            rank,
            ef,
            et,
            efd,
            etd,
            succ_start,
            succ_e,
            pred_start,
            pred_e,
            layer_start,
            order: vec![0; n],
            pos: vec![0; n],
            offsets,
            fixed: vec![false; max_rank + 1],
            grp,
            group_parent: opt.groups.as_ref().map(|groups| groups.parent.clone()),
        };
        for (v, node) in nodes.iter().enumerate() {
            net.left[v] -= node.bias;
            net.right[v] += node.bias;
        }
        net.minor = net.minor_segments();
        net.first_order(nodes, &key);
        (net, runs, ends)
    }

    /// The segments that leave a node beside it, when others leave it
    /// through the side: the node is in line with those others.
    fn minor_segments(&self) -> Vec<bool> {
        let [to_aside, from_aside] = &self.aside;
        let mut from_main = vec![false; self.n];
        let mut to_main = vec![false; self.n];
        for e in 0..self.ef.len() {
            from_main[self.ef[e]] |= !from_aside[e];
            to_main[self.et[e]] |= !to_aside[e];
        }
        (0..self.ef.len())
            .map(|e| from_aside[e] && from_main[self.ef[e]] || to_aside[e] && to_main[self.et[e]])
            .collect()
    }

    /// Gives room to what two edges lead to when they leave a node by its
    /// two sides, once the order is known: what they meet in the next rank
    /// is then under them, and they do not come back in under the node.
    pub(super) fn part_branches(&mut self, edges: &[LEdge], runs: &Runs, opt: &LayeredOptions) {
        let mut branches = vec![[None; 2]; self.real];
        for (ei, e) in edges.iter().enumerate() {
            if e.tail_aside && !e.reversed && !runs.direct[ei] {
                branches[e.tail][usize::from(e.tail_dx > 0.0)] = Some(ei);
            }
        }
        for pair in branches {
            let [Some(a), Some(b)] = pair else { continue };
            let r = self.rank[edges[a].head].min(self.rank[edges[b].head]);
            // Where an edge meets that rank, and its place on the node.
            let meets = |ei: usize| {
                let head = edges[ei].head;
                if self.rank[head] == r {
                    return Some((head, self.etd[runs.last_seg[ei]]));
                }
                runs.bends(ei)
                    .find(|&d| self.rank[d] == r)
                    .map(|d| (d, 0.0))
            };
            let (Some((left, left_dx)), Some((right, right_dx))) = (meets(a), meets(b)) else {
                continue;
            };
            let (from, to) = (self.pos[left], self.pos[right]);
            if from >= to {
                continue;
            }
            let row = &self.row(r)[from..=to];
            let least: f64 = row
                .windows(2)
                .map(|pair| half_room(self, opt, pair[0]).1 + half_room(self, opt, pair[1]).0)
                .sum();
            let wanted = edges[b].tail_dx - edges[a].tail_dx;
            let more = max(0.0, wanted - (least - left_dx + right_dx));
            // The room of a label says where it is drawn. One of the two at
            // least is not a label.
            let share = |v: usize, other: usize| match (self.kind[v], self.kind[other]) {
                (Kind::Label, _) => 0.0,
                (_, Kind::Label) => more,
                _ => more / 2.0,
            };
            let (before, after) = (share(left, right), share(right, left));
            self.right[left] += before;
            self.left[right] += after;
        }
    }

    /// Puts the labels beside their lines, once the order is known: each
    /// on the side it asks for. Of several edges between the same two
    /// nodes, the first and the last have their labels on the outside.
    pub(super) fn seat_labels(&mut self, edges: &[LEdge], runs: &Runs) {
        let pair = |e: &LEdge| (e.tail.min(e.head), e.tail.max(e.head));
        let mut twins: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for (ei, e) in edges.iter().enumerate() {
            twins.entry(pair(e)).or_default().push(ei);
        }
        for (ei, e) in edges.iter().enumerate() {
            let (Some(label), Some(side)) = (runs.label_node[ei], e.beside) else {
                continue;
            };
            let r = self.rank[label];
            let place = self.pos[label];
            let others = twins[&pair(e)].iter().filter(|&&other| other != ei);
            let (mut before, mut after) = (false, false);
            for d in others.flat_map(|&other| runs.bends(other)) {
                if self.rank[d] == r {
                    before |= self.pos[d] < place;
                    after |= self.pos[d] > place;
                }
            }
            let side = match (before, after) {
                (false, true) => Hand::Left,
                (true, false) => Hand::Right,
                _ => side,
            };
            let w = self.w[label];
            (self.left[label], self.right[label]) = match side {
                Hand::Left => (w, 0.0),
                Hand::Right => (0.0, w),
            };
        }
    }

    pub(super) fn row(&self, r: usize) -> &[usize] {
        &self.order[self.layer_start[r]..self.layer_start[r + 1]]
    }

    /// Each node's place in its rank, from the order.
    pub(super) fn set_positions(&mut self) {
        for r in 0..=self.max_rank {
            let s = self.layer_start[r];
            for i in s..self.layer_start[r + 1] {
                self.pos[self.order[i]] = i - s;
            }
        }
    }

    /// The order to start from: depth first from the top, so that a tree
    /// starts with its branches side by side, then what the caller asked
    /// for (the keys, the pins, the order of the ports).
    fn first_order(&mut self, nodes: &[LNode], key: &[f64]) {
        let ranks = self.max_rank + 1;
        let mut by_rank = vec![0usize; self.n];
        let mut fill = self.layer_start[..ranks].to_vec();
        for i in 0..self.n {
            by_rank[fill[self.rank[i]]] = i;
            fill[self.rank[i]] += 1;
        }
        fill.copy_from_slice(&self.layer_start[..ranks]);
        let mut visited = vec![false; self.n];
        let mut stack = Vec::new();
        for &top in &by_rank {
            stack.push(top);
            while let Some(v) = stack.pop() {
                if visited[v] {
                    continue;
                }
                visited[v] = true;
                self.order[fill[self.rank[v]]] = v;
                fill[self.rank[v]] += 1;
                for &e in self.succ_e[self.succ_start[v]..self.succ_start[v + 1]]
                    .iter()
                    .rev()
                {
                    if !visited[self.et[e]] {
                        stack.push(self.et[e]);
                    }
                }
            }
        }

        for r in 0..ranks {
            self.sort_rank(r, |v| key[v]);
        }
        if nodes.iter().any(|node| node.pin != 0) {
            for r in 0..ranks {
                self.order[self.layer_start[r]..self.layer_start[r + 1]]
                    .sort_by_key(|&v| nodes.get(v).map_or(0, |node| node.pin));
            }
        }
        // The ports of a group keep the order of what they lead to outside
        // it, so that no crossing is moved out of the group.
        for r in [0, self.max_rank] {
            let hinted = self.sort_rank(r, |v| match nodes.get(v) {
                Some(node) if matches!(node.kind, Kind::StartPort | Kind::EndPort) => node.hint,
                _ => f64::NAN,
            });
            if hinted {
                self.fixed[r] = true;
            }
        }
        self.set_positions();
    }

    /// Sorts a rank by a key that each of its nodes has. Does nothing and
    /// says so when one has none.
    fn sort_rank(&mut self, r: usize, key: impl Fn(usize) -> f64) -> bool {
        let row = &mut self.order[self.layer_start[r]..self.layer_start[r + 1]];
        if row.len() < 2 || row.iter().any(|&v| key(v).is_nan()) {
            return false;
        }
        row.sort_by(|&a, &b| by(key(a) - key(b)));
        true
    }
}

/// The segments of each node, from the list of one of their ends: where
/// the node's own start, and the segments.
fn by_node(end: &[usize], n: usize) -> (Vec<usize>, Vec<usize>) {
    let mut start = vec![0usize; n + 1];
    for &v in end {
        start[v + 1] += 1;
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut fill = start[..n].to_vec();
    let mut list = vec![0usize; end.len()];
    for (e, &v) in end.iter().enumerate() {
        list[fill[v]] = e;
        fill[v] += 1;
    }
    (start, list)
}

/// The group of each node of the net. A bend belongs to the innermost
/// group that holds both ends of its edge.
fn groups_of_bends(groups: &Groups, edges: &[LEdge], runs: &Runs, n: usize) -> Vec<i32> {
    let Groups { of, parent } = groups;
    let depth = |mut group: i32| {
        let mut d = 0;
        while group >= 0 {
            d += 1;
            group = parent[group as usize];
        }
        d
    };
    let common = |mut x: i32, mut y: i32| {
        let (mut dx, mut dy) = (depth(x), depth(y));
        while dx > dy {
            x = parent[x as usize];
            dx -= 1;
        }
        while dy > dx {
            y = parent[y as usize];
            dy -= 1;
        }
        while x != y {
            x = parent[x as usize];
            y = parent[y as usize];
        }
        x
    };
    let mut all = of.clone();
    all.resize(n, 0);
    for (ei, e) in edges.iter().enumerate() {
        let bends = runs.bends(ei);
        if !bends.is_empty() {
            all[bends].fill(common(of[e.tail], of[e.head]));
        }
    }
    all
}
