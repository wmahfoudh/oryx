//! The layout of a graph whose nodes can be in groups, and the groups in
//! other groups.
//!
//! Each group is laid out by itself, in its own direction, then placed in
//! its parent as a single box. An edge that crosses the border of a group
//! goes through a port, a point of the border on the side that faces its
//! other end.

mod crossings;
mod layer;
mod levels;
mod place;

use std::collections::HashMap;

use crate::graph::flat::{Hand, LEdge, LNode, LayeredOptions, LayeredResult};
pub(crate) use crossings::{route_crossings, Style, FAN};

/// The way a graph flows: down, up, to the right or to the left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Dir {
    #[default]
    TB,
    BT,
    LR,
    RL,
}

impl Dir {
    pub(crate) fn is_vertical(self) -> bool {
        matches!(self, Dir::TB | Dir::BT)
    }

    /// Whether the flow goes up or to the left.
    fn is_flipped(self) -> bool {
        matches!(self, Dir::BT | Dir::RL)
    }

    /// The side the flow comes in by.
    fn start(self) -> Side {
        match self {
            Dir::TB => Side::Top,
            Dir::BT => Side::Bottom,
            Dir::LR => Side::Left,
            Dir::RL => Side::Right,
        }
    }

    fn end(self) -> Side {
        self.start().opposite()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

impl Side {
    pub(crate) fn opposite(self) -> Side {
        match self {
            Side::Top => Side::Bottom,
            Side::Right => Side::Left,
            Side::Bottom => Side::Top,
            Side::Left => Side::Right,
        }
    }
}

/// A node, or a group.
#[derive(Clone, Debug, Default)]
pub(crate) struct CNode {
    pub(crate) w: f64,
    pub(crate) h: f64,
    /// The group it is in.
    pub(crate) parent: Option<usize>,
    pub(crate) is_group: bool,
    /// The direction of a group that has its own.
    pub(crate) dir: Option<Dir>,
    /// The room between the border of a group and what it holds.
    pub(crate) pad_x: f64,
    pub(crate) pad_top: f64,
    pub(crate) pad_bottom: f64,
    pub(crate) min_w: f64,
    /// The size of the title of a group. It is over what the group holds.
    pub(crate) title: Option<(f64, f64)>,
    /// Its place in the source. A group takes the smallest of its
    /// members.
    pub(crate) seq: f64,
    /// How much of a side its edges may spread along, across the flow. 0
    /// keeps them at the middle.
    pub(crate) span: f64,
    /// The part at each end of a level side, and of an upright one, that
    /// no edge meets.
    pub(crate) clear: (f64, f64),
    /// The room its box keeps before it and after it, across the flow of
    /// the level it is in: on its left and its right, or above and below.
    pub(crate) around: (f64, f64),
    /// The room its box keeps before it and after it, along the flow. The
    /// caller brings the lines over it.
    pub(crate) ahead: f64,
    /// The middle of its box.
    pub(crate) x: f64,
    pub(crate) y: f64,
}

impl CNode {
    /// The part at each end of its level sides, or of its upright ones,
    /// that no edge meets.
    pub(crate) fn clear_of(&self, level: bool) -> f64 {
        if level {
            self.clear.0
        } else {
            self.clear.1
        }
    }
}

/// An edge.
#[derive(Clone, Debug, Default)]
pub(crate) struct CEdge {
    pub(crate) src: usize,
    pub(crate) dst: usize,
    /// How many ranks it spans at least.
    pub(crate) minlen: f64,
    pub(crate) label_w: f64,
    pub(crate) label_h: f64,
    /// Whether its label is beside it, and not on it.
    pub(crate) beside: bool,
    /// Whether its source and its target have an arrowhead.
    pub(crate) arrows: (bool, bool),
    /// The side of the line its label is on, when it is not the usual one.
    pub(crate) hand: Option<Hand>,
    /// How far past a side of its box an end is held, across the flow: less
    /// than 0 past the first side, the left or the top one. The caller
    /// draws the line from the side to there.
    pub(crate) src_past: Option<f64>,
    pub(crate) dst_past: Option<f64>,
    /// Whether the line goes back against the flow. The layout says it.
    pub(crate) back: bool,
    pub(crate) route: Vec<Stop>,
    /// The middle of its label.
    pub(crate) label_x: f64,
    pub(crate) label_y: f64,
}

/// A point of a route.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stop {
    pub(crate) x: f64,
    pub(crate) y: f64,
    /// Whether the edge runs along the lines of the page into the point,
    /// and not down or up.
    pub(crate) level: bool,
}

impl Stop {
    fn is_at(&self, x: f64, y: f64) -> bool {
        (self.x - x).abs() < 0.01 && (self.y - y).abs() < 0.01
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CompoundResult {
    pub(crate) width: f64,
    pub(crate) height: f64,
}

/// An edge where it crosses the border of a group.
#[derive(Clone, Debug)]
struct Port {
    e: usize,
    /// What it leads to in the group.
    inner: usize,
    /// Whether the edge leaves the group.
    out: bool,
    side: Side,
    /// Where the edge goes outside the group, across the flow, read from a
    /// first layout. NaN if unknown.
    hint: f64,
    /// Its point, in the box of the group, and the way of the edge from
    /// it to what it leads to.
    px: f64,
    py: f64,
    route: Vec<Stop>,
}

/// An edge between two items of a level.
#[derive(Clone, Copy, Debug)]
struct LevelEdge {
    e: usize,
    a: usize,
    b: usize,
}

/// What a group holds, or the whole graph, laid out together.
#[derive(Debug)]
struct Level {
    /// The group, or none for the graph.
    id: Option<usize>,
    dir: Dir,
    items: Vec<usize>,
    edges: Vec<LevelEdge>,
    ports: Vec<Port>,
    /// The place of a port in `ports`, by its edge and its direction.
    port_of: HashMap<(usize, bool), usize>,
    /// The way of each of its edges, in the box of the level.
    routes: HashMap<usize, Vec<Stop>>,
    /// Where its box is.
    x: f64,
    y: f64,
}

/// What the flat layout of the whole graph says to the levels.
struct Far {
    /// Each edge as the flat layout has it.
    ledge_of: Vec<Option<usize>>,
    ledges: Vec<LEdge>,
    /// The last rank each group takes.
    last: Vec<usize>,
}

/// A level laid out, with what it was laid out from.
struct Laid {
    given: Vec<f64>,
    lnodes: Vec<LNode>,
    ledges: Vec<LEdge>,
    size: LayeredResult,
}

/// The work on one graph.
struct Compound<'a> {
    nodes: &'a mut [CNode],
    edges: &'a mut [CEdge],
    opt: &'a LayeredOptions,
    /// The levels, each after the one that holds it.
    order: Vec<Level>,
    /// The level of each group.
    level_of: Vec<usize>,
    /// How many groups each node is in.
    depth: Vec<usize>,
    /// The edges between a group and something it holds.
    own: Vec<(usize, usize)>,
    /// The place of each item in its level.
    local: Vec<usize>,
    /// The place of each node across the flow in the flat layout, and
    /// whether the levels start from it.
    key: Vec<f64>,
    keyed: bool,
    far: Option<Far>,
    /// Whether the graph is small enough to be laid out more than once.
    ordered: bool,
    laid: Vec<Vec<Laid>>,
    total: CompoundResult,
}

/// The ports up to which a graph is laid out more than once.
const MAX_ORDERED_PORTS: usize = 400;
/// The crossings that are accepted over those of the flat layout before
/// each level is tried with an order of its own.
const FLAT_SLACK: f64 = 1.5;
const FLAT_SPARE: f64 = 4.0;

/// Gives the groups that an edge crosses no direction, so that they take
/// the one of their parent, as Mermaid does.
pub(crate) fn inherit_crossed_directions(
    nodes: &mut [CNode],
    ends: impl IntoIterator<Item = (usize, usize)>,
) {
    let ancestors = |nodes: &[CNode], i: usize| {
        let mut set: Vec<usize> = Vec::new();
        let mut p = nodes[i].parent;
        while let Some(g) = p.filter(|g| !set.contains(g)) {
            set.push(g);
            p = nodes[g].parent;
        }
        set
    };
    for (src, dst) in ends {
        if nodes[src].parent == nodes[dst].parent {
            continue;
        }
        let a = ancestors(nodes, src);
        let b = ancestors(nodes, dst);
        let crossed = a.iter().filter(|g| !b.contains(g));
        for &g in crossed.chain(b.iter().filter(|g| !a.contains(g))) {
            nodes[g].dir = None;
        }
    }
}

/// Moves a whole layout.
pub(crate) fn shift_layout(nodes: &mut [CNode], edges: &mut [CEdge], ox: f64, oy: f64) {
    for c in nodes.iter_mut() {
        c.x += ox;
        c.y += oy;
    }
    for e in edges.iter_mut() {
        e.shift(ox, oy);
    }
}

impl CEdge {
    pub(crate) fn shift(&mut self, ox: f64, oy: f64) {
        for stop in &mut self.route {
            stop.x += ox;
            stop.y += oy;
        }
        self.label_x += ox;
        self.label_y += oy;
    }
}

/// Lays out a graph whose nodes can be in groups.
pub(crate) fn compound_layout(
    nodes: &mut [CNode],
    edges: &mut [CEdge],
    root_dir: Dir,
    opt: &LayeredOptions,
) -> CompoundResult {
    let n = nodes.len();
    let (order, level_of, depth) = levels::levels_of(nodes, root_dir);
    let levels = order.len();
    let mut c = Compound {
        nodes,
        edges,
        opt,
        order,
        level_of,
        depth,
        own: Vec::new(),
        local: vec![0; n],
        key: vec![f64::NAN; n],
        keyed: false,
        far: None,
        ordered: false,
        laid: (0..levels).map(|_| Vec::new()).collect(),
        total: CompoundResult::default(),
    };
    let ports = c.budget_ports();
    c.assign_edges();
    c.ordered = ports > 1 && ports <= MAX_ORDERED_PORTS;
    // One flat layout of the whole graph gives the order of the nodes and
    // the ports across the groups, when they all flow the same way.
    let flat = c.ordered && levels > 1 && c.order.iter().all(|level| level.dir == root_dir);
    let flat_crossings = if flat { c.lay_out_flat(root_dir) } else { 0.0 };
    let crossings = c.choose_order(flat, flat_crossings);
    // When the order of the levels won, another layout rarely helps
    // enough to be worth its time.
    if c.keyed == flat && c.ordered {
        c.refine_ports(crossings);
    }
    c.total
}

impl Compound<'_> {
    fn level(&self, id: Option<usize>) -> usize {
        id.map_or(0, |group| self.level_of[group])
    }

    /// The level that an item is in.
    fn level_around(&self, item: usize) -> usize {
        self.level(self.nodes[item].parent)
    }

    /// The port of an edge in the level of a group.
    fn port(&self, group: usize, e: usize, out: bool) -> &Port {
        let level = &self.order[self.level_of[group]];
        &level.ports[level.port_of[&(e, out)]]
    }

    fn set_side(&mut self, group: usize, e: usize, out: bool, side: Side) {
        let level = &mut self.order[self.level_of[group]];
        let i = level.port_of[&(e, out)];
        level.ports[i].side = side;
    }

    /// Whether the end of an edge that leaves or arrives at an item is
    /// inside it, and not the item.
    fn is_inside(&self, item: usize, e: usize, out: bool) -> bool {
        let edge = &self.edges[e];
        self.nodes[item].is_group && (if out { edge.src } else { edge.dst }) != item
    }

    fn crossings(&self) -> usize {
        route_crossings(self.nodes, self.edges, Style::of(self.opt), FAN)
    }

    /// Places the levels in the order of the flat layout, and in their own
    /// when that has fewer crossings: the flat layout knows nothing of the
    /// boxes of the groups. Gives the crossings, when they were counted.
    fn choose_order(&mut self, flat: bool, flat_crossings: f64) -> Option<usize> {
        self.keyed = flat;
        self.place();
        if !flat {
            return None;
        }
        let found = self.crossings();
        if found as f64 <= flat_crossings * FLAT_SLACK + FLAT_SPARE {
            return Some(found);
        }
        let first = self.snapshot();
        self.keyed = false;
        self.place();
        let own = self.crossings();
        if own < found {
            return Some(own);
        }
        self.keyed = true;
        self.restore(first);
        Some(found)
    }

    /// Orders the ports by where their edges go outside the groups, and
    /// lays out again when two of them are the wrong way round.
    fn refine_ports(&mut self, crossings: Option<usize>) {
        if !self.hint_ports() {
            return;
        }
        let before = crossings.unwrap_or_else(|| self.crossings());
        if before == 0 {
            return;
        }
        let first = self.snapshot();
        self.place();
        if self.crossings() >= before {
            self.restore(first);
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            nodes: self.nodes.iter().map(|c| [c.x, c.y, c.w, c.h]).collect(),
            edges: self
                .edges
                .iter()
                .map(|e| (e.route.clone(), e.label_x, e.label_y))
                .collect(),
            levels: self
                .order
                .iter()
                .map(|level| {
                    let ports = level.ports.iter().map(|p| (p.px, p.py));
                    std::iter::once((level.x, level.y)).chain(ports).collect()
                })
                .collect(),
            total: self.total,
        }
    }

    fn restore(&mut self, s: Snapshot) {
        for (c, [x, y, w, h]) in self.nodes.iter_mut().zip(s.nodes) {
            (c.x, c.y, c.w, c.h) = (x, y, w, h);
        }
        for (e, (route, x, y)) in self.edges.iter_mut().zip(s.edges) {
            e.route = route;
            (e.label_x, e.label_y) = (x, y);
        }
        for (level, places) in self.order.iter_mut().zip(s.levels) {
            (level.x, level.y) = places[0];
            for (port, &(px, py)) in level.ports.iter_mut().zip(&places[1..]) {
                (port.px, port.py) = (px, py);
            }
        }
        self.total = s.total;
    }
}

/// Where a layout put everything, to go back to.
struct Snapshot {
    nodes: Vec<[f64; 4]>,
    edges: Vec<(Vec<Stop>, f64, f64)>,
    /// The place of each level, then those of its ports.
    levels: Vec<Vec<(f64, f64)>>,
    total: CompoundResult,
}
