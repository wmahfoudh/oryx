//! The order of the nodes in each rank, to cross as few edges as it can.

use super::net::Net;
use super::LNode;
use crate::graph::math::{by, or};

const MAX_SWEEPS: usize = 24;
/// A graph of this many nodes and bends, or less, is small enough to be
/// read node by node. A second run is worth its time there, and so is the
/// order its nodes were written in.
const SMALL: usize = 600;

/// Sorts the first `count` of `list` by `bary`, then by `pos`, with no
/// memory asked at each of the many calls: by insertion in runs of eight,
/// which are then merged with `spare` to hold each pass.
pub(super) fn sort_by_bary(
    list: &mut [usize],
    count: usize,
    bary: &[f64],
    pos: &[usize],
    right: bool,
    spare: &mut [usize],
) {
    let before = |a: usize, b: usize| {
        bary[a] < bary[b]
            || bary[a] == bary[b]
                && (if right {
                    pos[a] > pos[b]
                } else {
                    pos[a] < pos[b]
                })
    };
    const RUN: usize = 8;
    for s in (0..count).step_by(RUN) {
        for i in s + 1..count.min(s + RUN) {
            let item = list[i];
            let mut j = i;
            while j > s && before(item, list[j - 1]) {
                list[j] = list[j - 1];
                j -= 1;
            }
            list[j] = item;
        }
    }
    let mut in_list = true;
    let mut width = RUN;
    while width < count {
        let (from, to): (&[usize], &mut [usize]) = if in_list {
            (&*list, &mut *spare)
        } else {
            (&*spare, &mut *list)
        };
        merge_pass(from, to, count, width, &before);
        in_list = !in_list;
        width *= 2;
    }
    if !in_list {
        list[..count].copy_from_slice(&spare[..count]);
    }
}

/// One pass of the merge: each two neighbouring runs of `width` from
/// `from`, merged into `to`.
pub(super) fn merge_pass(
    from: &[usize],
    to: &mut [usize],
    count: usize,
    width: usize,
    before: &impl Fn(usize, usize) -> bool,
) {
    for s in (0..count).step_by(2 * width) {
        let mid = count.min(s + width);
        let end = count.min(s + 2 * width);
        let (mut i, mut j, mut k) = (s, mid, s);
        while i < mid && j < end {
            if before(from[j], from[i]) {
                to[k] = from[j];
                j += 1;
            } else {
                to[k] = from[i];
                i += 1;
            }
            k += 1;
        }
        while i < mid {
            to[k] = from[i];
            i += 1;
            k += 1;
        }
        while j < end {
            to[k] = from[j];
            j += 1;
            k += 1;
        }
    }
}

/// Counts the crossings of an order.
pub(super) struct Counter {
    /// With offsets, edges that reach one node at different offsets take
    /// separate places along it: the place of each segment in the rank
    /// under it, its place on its node, and how many a node has.
    place: Option<Vec<usize>>,
    place_in: Vec<usize>,
    places: Vec<usize>,
    /// The segments below each node, by their offset when a node has
    /// several (`mixed`).
    leaving: Vec<usize>,
    mixed: Vec<bool>,
    /// Kept from one count to the next.
    tree: Vec<usize>,
    targets: Vec<usize>,
}

/// Sorts a few numbers by insertion, and many as the library does.
pub(super) fn sort_targets(targets: &mut [usize]) {
    if targets.len() > 12 {
        targets.sort_unstable();
        return;
    }
    for a in 1..targets.len() {
        let item = targets[a];
        let mut b = a;
        while b > 0 && targets[b - 1] > item {
            targets[b] = targets[b - 1];
            b -= 1;
        }
        targets[b] = item;
    }
}

impl Counter {
    fn new(g: &Net, widest: usize) -> Counter {
        let segments = g.ef.len();
        let (n, own) = if g.offsets { (g.n, segments) } else { (0, 0) };
        let mut c = Counter {
            place: g.offsets.then(|| vec![0; segments]),
            place_in: vec![0; own],
            places: vec![1; n],
            leaving: g.succ_e.clone(),
            mixed: vec![false; n],
            tree: vec![0; 2 * (widest + own).next_power_of_two()],
            targets: vec![0; segments],
        };
        if !g.offsets {
            return c;
        }
        // Sorts the segments of one node by their offset, and says whether
        // they have more than one.
        let by_offset = |list: &mut [usize], dx: &[f64]| {
            let several = list.iter().any(|&e| dx[e] != dx[list[0]]);
            if several {
                list.sort_by(|&a, &b| by(dx[a] - dx[b]));
            }
            several
        };
        let mut arriving = g.pred_e.clone();
        for v in 0..n {
            let above = &mut arriving[g.pred_start[v]..g.pred_start[v + 1]];
            if by_offset(above, &g.etd) {
                for pair in above.windows(2) {
                    if g.etd[pair[1]] != g.etd[pair[0]] {
                        c.places[v] += 1;
                    }
                    c.place_in[pair[1]] = c.places[v] - 1;
                }
            }
            let below = &mut c.leaving[g.succ_start[v]..g.succ_start[v + 1]];
            c.mixed[v] = by_offset(below, &g.efd);
        }
        c
    }

    fn count(&mut self, g: &Net, order: &[usize], pos: &[usize]) -> usize {
        (0..g.max_rank)
            .map(|r| self.count_gap(g, r, order, pos))
            .sum()
    }

    /// The crossings between a rank and the next: the targets of the
    /// edges are taken from left to right, and each one crosses those
    /// taken before it that are further right. The tree has the sums.
    fn count_gap(&mut self, g: &Net, r: usize, order: &[usize], pos: &[usize]) -> usize {
        let row = |r: usize| &order[g.layer_start[r]..g.layer_start[r + 1]];
        let mut south = row(r + 1).len();
        if let Some(place) = &mut self.place {
            south = 0;
            for &v in row(r + 1) {
                for &e in &g.pred_e[g.pred_start[v]..g.pred_start[v + 1]] {
                    place[e] = south + self.place_in[e];
                }
                south += self.places[v];
            }
        }
        if south < 2 {
            return 0;
        }
        let mut t = 0;
        for &v in row(r) {
            let (from, to) = (g.succ_start[v], g.succ_start[v + 1]);
            let targets = &mut self.targets[t..t + to - from];
            t += to - from;
            let Some(place) = &self.place else {
                for (target, &e) in targets.iter_mut().zip(&g.succ_e[from..to]) {
                    *target = pos[g.et[e]];
                }
                sort_targets(targets);
                continue;
            };
            let leaving = &self.leaving[from..to];
            for (target, &e) in targets.iter_mut().zip(leaving) {
                *target = place[e];
            }
            if !self.mixed[v] {
                sort_targets(targets);
                continue;
            }
            // The edges of one offset leave from one point, and do not
            // cross each other.
            let mut a = 0;
            while a < leaving.len() {
                let same = |&&e: &&usize| g.efd[e] == g.efd[leaving[a]];
                let b = a + leaving[a..].iter().take_while(same).count();
                sort_targets(&mut targets[a..b]);
                a = b;
            }
        }
        if t < 2 {
            return 0;
        }
        let leaves = south.next_power_of_two();
        let tree = &mut self.tree;
        tree[..2 * leaves].fill(0);
        let mut total = 0;
        for &target in &self.targets[..t] {
            let mut i = target + leaves;
            tree[i] += 1;
            while i > 1 {
                if i & 1 == 0 {
                    total += tree[i + 1];
                }
                i >>= 1;
                tree[i] += 1;
            }
        }
        total
    }
}

/// Orders a rank so that the nodes of each group are side by side, each
/// group placed by the mean of its nodes.
pub(super) struct Grouping<'a> {
    of: &'a [i32],
    parent: &'a [i32],
    depth: Vec<usize>,
    /// The sum of the keys of each group in the rank, how many there are,
    /// and where its first node was.
    sum: Vec<f64>,
    count: Vec<usize>,
    first: Vec<usize>,
}

impl Grouping<'_> {
    fn new<'a>(of: &'a [i32], parent: &'a [i32]) -> Grouping<'a> {
        let groups = parent.len();
        let mut depth = vec![0usize; groups];
        for (group, depth) in depth.iter_mut().enumerate() {
            let mut p = group as i32;
            while p >= 0 {
                *depth += 1;
                p = parent[p as usize];
            }
        }
        Grouping {
            of,
            parent,
            depth,
            sum: vec![0.0; groups],
            count: vec![0; groups],
            first: vec![0; groups],
        }
    }

    fn arrange(&mut self, row: &mut [usize], key: &[f64], pos: &mut [usize]) {
        for &v in row.iter() {
            let mut group = self.of[v];
            while group >= 0 {
                let at = group as usize;
                self.sum[at] = 0.0;
                self.count[at] = 0;
                group = self.parent[at];
            }
        }
        for (i, &v) in row.iter().enumerate() {
            let mut group = self.of[v];
            while group >= 0 {
                let at = group as usize;
                if self.count[at] == 0 {
                    self.first[at] = i;
                }
                self.sum[at] += key[v];
                self.count[at] += 1;
                group = self.parent[at];
            }
        }
        row.sort_by(|&a, &b| {
            let (a, b) = self.siblings(a, b);
            by(or(
                self.value(a, key) - self.value(b, key),
                self.place(a, pos) - self.place(b, pos),
            ))
        });
        for (i, &v) in row.iter().enumerate() {
            pos[v] = i;
        }
    }

    /// Two nodes are compared in the nearest group that holds both: each
    /// by itself, or by the group that holds it there.
    fn siblings(&self, a: usize, b: usize) -> (Item, Item) {
        let (mut ia, mut ib) = (Item::Node(a), Item::Node(b));
        let (mut ca, mut cb) = (self.of[a], self.of[b]);
        let depth = |group: i32| {
            if group < 0 {
                0
            } else {
                self.depth[group as usize]
            }
        };
        let (mut da, mut db) = (depth(ca), depth(cb));
        while ca != cb {
            let deepest = da.max(db);
            if da == deepest {
                ia = Item::Group(ca as usize);
                ca = self.parent[ca as usize];
                da -= 1;
            }
            if db == deepest {
                ib = Item::Group(cb as usize);
                cb = self.parent[cb as usize];
                db -= 1;
            }
        }
        (ia, ib)
    }

    fn value(&self, item: Item, key: &[f64]) -> f64 {
        match item {
            Item::Node(v) => key[v],
            Item::Group(g) => self.sum[g] / self.count[g] as f64,
        }
    }

    fn place(&self, item: Item, pos: &[usize]) -> f64 {
        match item {
            Item::Node(v) => pos[v] as f64,
            Item::Group(g) => self.first[g] as f64,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Item {
    Node(usize),
    Group(usize),
}

/// The order that is being worked on.
pub(super) struct Sorter<'a> {
    g: &'a Net,
    nodes: &'a [LNode],
    order: Vec<usize>,
    pos: Vec<usize>,
    counter: Counter,
    grouping: Option<Grouping<'a>>,
    /// The mean place of the neighbours of each node, and the nodes of a
    /// rank that have some.
    bary: Vec<f64>,
    moving: Vec<usize>,
    spare: Vec<usize>,
}

impl Sorter<'_> {
    fn count(&mut self) -> usize {
        self.counter.count(self.g, &self.order, &self.pos)
    }

    fn take(&mut self, order: &[usize]) {
        self.order.copy_from_slice(order);
        self.set_positions();
    }

    fn set_positions(&mut self) {
        for r in 0..=self.g.max_rank {
            self.place_row(r);
        }
    }

    fn place_row(&mut self, r: usize) {
        let s = self.g.layer_start[r];
        for i in s..self.g.layer_start[r + 1] {
            self.pos[self.order[i]] = i - s;
        }
    }

    fn pin(&self, v: usize) -> i32 {
        self.nodes.get(v).map_or(0, |node| node.pin)
    }

    /// Puts the groups together in each rank, in the order they have.
    fn gather(&mut self) {
        let Some(grouping) = &mut self.grouping else {
            return;
        };
        let at: Vec<f64> = self.pos.iter().map(|&p| p as f64).collect();
        for r in 0..=self.g.max_rank {
            let row = self.g.layer_start[r]..self.g.layer_start[r + 1];
            grouping.arrange(&mut self.order[row], &at, &mut self.pos);
        }
    }

    /// Goes over the ranks once and puts each node near the middle of its
    /// neighbours in the rank before.
    fn sweep(&mut self, down: bool, bias_right: bool) {
        let g = self.g;
        for step in 1..=g.max_rank {
            let r = if down { step } else { g.max_rank - step };
            if g.fixed[r] {
                continue;
            }
            let row = g.layer_start[r]..g.layer_start[r + 1];
            let before = if down { r - 1 } else { r + 1 };
            let movable = self.weigh_row(row.clone(), before, down);
            if let Some(grouping) = &mut self.grouping {
                grouping.arrange(&mut self.order[row], &self.bary, &mut self.pos);
                continue;
            }
            if movable < 2 {
                continue;
            }
            sort_by_bary(
                &mut self.moving,
                movable,
                &self.bary,
                &self.pos,
                bias_right,
                &mut self.spare,
            );
            let mut sorted = self.moving[..movable].iter();
            for v in &mut self.order[row] {
                if self.bary[*v] != NO_NEIGHBOUR {
                    *v = sorted.next().copied().unwrap_or(*v);
                }
            }
            self.place_row(r);
        }
    }

    /// Counts the mean of each node of a row, and how many have one.
    fn weigh_row(&mut self, row: std::ops::Range<usize>, before: usize, down: bool) -> usize {
        let g = self.g;
        let (starts, list, other, other_dx) = if down {
            (&g.pred_start, &g.pred_e, &g.ef, &g.efd)
        } else {
            (&g.succ_start, &g.succ_e, &g.et, &g.etd)
        };
        let mut movable = 0;
        for i in row.clone() {
            let v = self.order[i];
            let near = &list[starts[v]..starts[v + 1]];
            let pin = self.pin(v);
            self.bary[v] = if pin != 0 {
                f64::from(pin) * 1e9
            } else if near.is_empty() && self.grouping.is_some() {
                // Its place in the rank, measured on the rank before.
                let across = g.layer_start[before + 1] - g.layer_start[before];
                ((i - row.start) * across) as f64 / row.len() as f64
            } else if near.is_empty() {
                NO_NEIGHBOUR
            } else {
                let mut sum = 0.0;
                for &k in near {
                    let u = other[k];
                    sum += self.pos[u] as f64;
                    if g.offsets && g.w[u] > 0.0 {
                        sum += other_dx[k] / g.w[u];
                    }
                }
                sum / near.len() as f64
            };
            if pin != 0 || !near.is_empty() {
                self.moving[movable] = v;
                movable += 1;
            }
        }
        movable
    }

    /// How many pairs of nodes of one rank are not in the order they were
    /// given.
    fn out_of_order(&self) -> usize {
        let real = self.g.real;
        let pairs = |row: &[usize]| {
            let after = |(i, &v): (usize, &usize)| row[i + 1..].iter().filter(|&&u| u < v).count();
            row.iter()
                .enumerate()
                .filter(|(_, &v)| v < real)
                .map(after)
                .sum::<usize>()
        };
        (0..=self.g.max_rank)
            .map(|r| pairs(&self.order[self.g.layer_start[r]..self.g.layer_start[r + 1]]))
            .sum()
    }

    /// The crossings between the edges of two neighbours of a rank, with
    /// `a` on the left of `b`.
    fn between(&self, a: usize, b: usize) -> usize {
        let g = self.g;
        let side = |starts: &[usize], list: &[usize], end: &[usize], dx: &[f64]| {
            let at = |e: usize| {
                let u = end[e];
                let place = self.pos[u] as f64;
                if g.offsets && g.w[u] > 0.0 {
                    place + dx[e] / g.w[u]
                } else {
                    place
                }
            };
            let right = &list[starts[b]..starts[b + 1]];
            list[starts[a]..starts[a + 1]]
                .iter()
                .map(|&k| {
                    let x = at(k);
                    right.iter().filter(|&&j| x > at(j)).count()
                })
                .sum::<usize>()
        };
        side(&g.pred_start, &g.pred_e, &g.ef, &g.efd)
            + side(&g.succ_start, &g.succ_e, &g.et, &g.etd)
    }

    /// Swaps two neighbours where that removes a crossing, which the
    /// sweeps can miss.
    fn transpose(&mut self) {
        for _ in 0..8 {
            let mut improved = false;
            for r in (0..=self.g.max_rank).filter(|&r| !self.g.fixed[r]) {
                let s = self.g.layer_start[r];
                for i in s..self.g.layer_start[r + 1].saturating_sub(1) {
                    let (a, b) = (self.order[i], self.order[i + 1]);
                    let apart = self.grouping.as_ref().is_some_and(|g| g.of[a] != g.of[b]);
                    if self.pin(a) != self.pin(b) || apart {
                        continue;
                    }
                    if self.between(b, a) < self.between(a, b) {
                        self.order.swap(i, i + 1);
                        self.pos[b] = i - s;
                        self.pos[a] = i + 1 - s;
                        improved = true;
                    }
                }
            }
            if !improved {
                break;
            }
        }
    }

    /// Sweeps down and up until nothing gets better, the first one down
    /// when `first` is 0. Leaves the best order found, and gives its
    /// crossings.
    fn run(&mut self, initial: &[usize], first: usize, start: usize, small: bool) -> usize {
        let mut found = start;
        let mut best = initial.to_vec();
        let mut i = 0;
        let mut stale = 0;
        while stale < 4 && i < MAX_SWEEPS {
            self.sweep((i + first) % 2 == 0, i % 4 >= 2);
            let crossings = self.count();
            if crossings < found {
                found = crossings;
                best.copy_from_slice(&self.order);
                stale = 0;
                if crossings == 0 {
                    break;
                }
            }
            i += 1;
            stale += 1;
        }
        self.order.copy_from_slice(&best);
        if small && found > 0 {
            self.set_positions();
            self.transpose();
            let crossings = self.count();
            if crossings < found {
                return crossings;
            }
            self.order.copy_from_slice(&best);
        }
        found
    }

    /// Finds the order, and gives its crossings and those of the order
    /// the nodes had at first.
    fn solve(&mut self) -> (usize, usize) {
        let declared = self.count();
        let mut best = declared;
        if self.grouping.is_some() {
            self.gather();
            best = self.count();
        }
        if best == 0 {
            return (0, declared);
        }
        // What is found has to be better than the order before the groups
        // were put together and after.
        let start = best.min(declared);
        let initial = self.order.clone();
        let small = self.g.n <= SMALL;
        // The sweeps run twice from the same start, down first and up
        // first. They often end with as few crossings either way but
        // another order, and the one that has more of the nodes in the
        // order they were given is the less surprising.
        best = self.run(&initial, 0, start, small);
        let mut chosen = self.order.clone();
        let mut out = if small { self.out_of_order() } else { 0 };
        if small {
            self.take(&initial);
            let found = self.run(&initial, 1, start, small);
            let found_out = self.out_of_order();
            if found < best || found == best && found_out < out {
                best = found;
                out = found_out;
                chosen.copy_from_slice(&self.order);
            }
        }
        self.take(&chosen);
        // The order of the groups can have more crossings than the order
        // it had to beat.
        if self.grouping.is_some() {
            best = self.count();
        }

        // A drawing and its mirror image cross as often too. Of those two,
        // the same rule.
        let fixed = self.g.fixed[0] || self.g.fixed[self.g.max_rank];
        let pinned = self.nodes.iter().any(|node| node.pin != 0);
        if !small || out == 0 || fixed || pinned {
            return (best, declared);
        }
        for r in 0..=self.g.max_rank {
            self.order[self.g.layer_start[r]..self.g.layer_start[r + 1]].reverse();
        }
        self.set_positions();
        if self.count() > best || self.out_of_order() >= out {
            self.order.copy_from_slice(&chosen);
        }
        (best, declared)
    }
}

/// The mean of a node with no neighbour in the rank before: it stays
/// where it is.
const NO_NEIGHBOUR: f64 = -1.0;

/// Orders the nodes of each rank. Gives the crossings that are left, and
/// those of the order the nodes had at first.
pub(super) fn reduce_crossings(g: &mut Net, nodes: &[LNode]) -> (usize, usize) {
    let widest = (0..=g.max_rank).map(|r| g.row(r).len()).max().unwrap_or(0);
    if widest < 2 {
        return (0, 0);
    }
    let grouping = match (&g.grp, &g.group_parent) {
        (Some(of), Some(parent)) => Some(Grouping::new(of, parent)),
        _ => None,
    };
    let mut sorter = Sorter {
        order: g.order.clone(),
        pos: g.pos.clone(),
        counter: Counter::new(g, widest),
        grouping,
        bary: vec![0.0; g.n],
        moving: vec![0; widest],
        spare: vec![0; widest],
        g,
        nodes,
    };
    let found = sorter.solve();
    let order = sorter.order;
    g.order = order;
    g.set_positions();
    found
}
