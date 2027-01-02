//! The levels: what each group holds, and which edges are laid out in it.

use std::collections::HashMap;

use super::{CNode, Compound, Dir, Level, LevelEdge, Port};
use crate::graph::math::{by, or};

/// The ports of a graph. Past this many, an edge is drawn between the
/// groups that hold its ends, in the level they share.
const MAX_PORTS: usize = 40000;

/// The levels as they are found: each group is in the list once, after
/// the level that holds it.
struct Tree<'a> {
    nodes: &'a [CNode],
    children: Vec<Vec<usize>>,
    order: Vec<Level>,
    level_of: Vec<usize>,
    depth: Vec<usize>,
    placed: Vec<bool>,
}

impl Tree<'_> {
    fn add_level(&mut self, id: Option<usize>, dir: Dir, items: Vec<usize>) {
        if let Some(group) = id {
            self.level_of[group] = self.order.len();
        }
        self.order.push(Level {
            id,
            dir,
            items,
            edges: Vec::new(),
            ports: Vec::new(),
            port_of: HashMap::new(),
            routes: HashMap::new(),
            x: 0.0,
            y: 0.0,
        });
    }

    fn add_group(&mut self, group: usize, around: Dir) {
        let dir = self.nodes[group].dir.unwrap_or(around);
        let items = std::mem::take(&mut self.children[group]);
        self.add_level(Some(group), dir, items);
    }

    /// Adds the levels inside those from `q` on.
    fn descend(&mut self, mut q: usize) {
        while q < self.order.len() {
            let (id, dir) = (self.order[q].id, self.order[q].dir);
            let depth = id.map_or(0, |group| self.depth[group] + 1);
            for item in self.order[q].items.clone() {
                self.placed[item] = true;
                self.depth[item] = depth;
                if self.nodes[item].is_group {
                    self.add_group(item, dir);
                }
            }
            q += 1;
        }
    }
}

/// The levels of a graph, the level of each group, and how many groups
/// each node is in. The items of a level are in the order of the source.
pub(super) fn levels_of(
    nodes: &mut [CNode],
    root_dir: Dir,
) -> (Vec<Level>, Vec<usize>, Vec<usize>) {
    let n = nodes.len();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut root = Vec::new();
    for i in 0..n {
        let parent = nodes[i]
            .parent
            .filter(|&p| p < n && p != i && nodes[p].is_group);
        nodes[i].parent = parent;
        parent.map_or(&mut root, |p| &mut children[p]).push(i);
    }
    let mut lifted = Vec::new();
    let mut tree = Tree {
        nodes,
        children,
        order: Vec::new(),
        level_of: vec![0; n],
        depth: vec![0; n],
        placed: vec![false; n],
    };
    tree.add_level(None, root_dir, root);
    tree.descend(0);
    // Groups that contain each other are in no level. They are taken out
    // of each other, into the graph.
    for i in 0..n {
        if tree.placed[i] {
            continue;
        }
        if let Some(former) = tree.nodes[i].parent {
            tree.children[former].retain(|&c| c != i);
        }
        lifted.push(i);
        tree.order[0].items.push(i);
        tree.placed[i] = true;
        if tree.nodes[i].is_group {
            let from = tree.order.len();
            tree.add_group(i, root_dir);
            tree.descend(from);
        }
    }
    let Tree {
        mut order,
        level_of,
        depth,
        ..
    } = tree;
    for i in lifted {
        nodes[i].parent = None;
    }

    for level in order.iter().skip(1).rev() {
        let first = level.items.iter().map(|&i| nodes[i].seq).reduce(f64::min);
        if let (Some(group), Some(seq)) = (level.id, first) {
            nodes[group].seq = seq;
        }
    }
    for level in &mut order {
        level
            .items
            .sort_by(|&a, &b| by(or(nodes[a].seq - nodes[b].seq, a as f64 - b as f64)));
    }
    (order, level_of, depth)
}

impl Compound<'_> {
    fn parent(&self, item: usize) -> usize {
        self.nodes[item].parent.unwrap_or(item)
    }

    /// The items that stand for the two ends of an edge in the level they
    /// share, and those it crosses the border of on each side. The two
    /// are the same when one end holds the other.
    fn meet(&self, src: usize, dst: usize) -> (usize, usize, Vec<usize>, Vec<usize>) {
        let (mut a, mut b) = (src, dst);
        let (mut from, mut to) = (Vec::new(), Vec::new());
        while self.depth[a] > self.depth[b] {
            from.push(a);
            a = self.parent(a);
        }
        while self.depth[b] > self.depth[a] {
            to.push(b);
            b = self.parent(b);
        }
        while a != b && self.nodes[a].parent != self.nodes[b].parent {
            from.push(a);
            to.push(b);
            a = self.parent(a);
            b = self.parent(b);
        }
        (a, b, from, to)
    }

    /// Counts the ports, and shortens the edges that are past the limit.
    pub(super) fn budget_ports(&mut self) -> usize {
        let mut ports = 0;
        for ei in 0..self.edges.len() {
            let (src, dst) = (self.edges[ei].src, self.edges[ei].dst);
            let (a, b, from, to) = self.meet(src, dst);
            if a == b {
                continue;
            }
            let crossed = from.len() + to.len();
            if ports + crossed > MAX_PORTS {
                self.edges[ei].src = a;
                self.edges[ei].dst = b;
            } else {
                ports += crossed;
            }
        }
        ports
    }

    /// Puts each edge in the level it runs in, with a port at each border
    /// it crosses.
    pub(super) fn assign_edges(&mut self) {
        for ei in 0..self.edges.len() {
            self.edges[ei].route.clear();
            let (src, dst) = (self.edges[ei].src, self.edges[ei].dst);
            // A loop is drawn by the caller, in the room it kept for it.
            if src == dst {
                continue;
            }
            let (a, b, from, to) = self.meet(src, dst);
            if a == b {
                self.own.push((ei, a));
            } else {
                let q = self.level_around(a);
                self.order[q].edges.push(LevelEdge { e: ei, a, b });
            }
            for (path, out) in [(from, true), (to, false)] {
                for inner in path {
                    self.add_port(ei, inner, out);
                }
            }
        }
    }

    /// An edge between a group and something it holds goes from the side
    /// the flow comes in by, or to the side it leaves by. The side of any
    /// other port is found from the ranks.
    fn add_port(&mut self, e: usize, inner: usize, out: bool) {
        let q = self.level_around(inner);
        let level = &mut self.order[q];
        level.port_of.insert((e, out), level.ports.len());
        level.ports.push(Port {
            e,
            inner,
            out,
            side: if out {
                level.dir.end()
            } else {
                level.dir.start()
            },
            hint: f64::NAN,
            px: 0.0,
            py: 0.0,
            route: Vec::new(),
        });
    }
}
