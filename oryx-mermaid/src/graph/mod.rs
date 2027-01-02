//! The layout of a graph: boxes joined by lines, in groups or not.
//!
//! The types of diagram that are graphs (the flowchart, the states, the
//! classes, the entities) give their boxes, their lines and their groups
//! to [`lay_out`], and draw what it gives back. The layout reads no
//! source, measures no text and knows no type of diagram.
//!
//! `flat` lays out boxes and lines in ranks, and `groups` does it for
//! each group and joins them. `sides` gives the lines that use the sides
//! of the boxes their places. `neat` straightens what is left, `titles`
//! moves the titles of the groups off the lines, and `rows` places the
//! separate pieces.

// The steps of the layout go over several lists with one index.
#![allow(clippy::needless_range_loop)]

mod flat;
mod groups;
mod math;
mod neat;
mod rows;
mod sides;
#[cfg(test)]
mod tests;
mod titles;

pub(crate) use flat::ease;
pub(crate) use groups::{Dir, Stop};

use crate::error::{Error, Limit};
use crate::limits::Limits;
use flat::LayeredOptions;
use groups::{
    compound_layout, inherit_crossed_directions, route_crossings, CEdge, CNode, Style, FAN,
};
use math::{max, min};
use sides::{Plan, Uses};

/// How the lines are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Routing {
    /// At right angles.
    #[default]
    Square,
    /// In curves.
    Curved,
    /// Straight from point to point.
    Straight,
}

/// What a line joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Box(usize),
    Group(usize),
}

#[derive(Clone, Debug)]
pub(crate) struct Boxed {
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) group: Option<usize>,
    /// The part at each end of a level side, and of an upright one, that
    /// no line meets: a round corner, a slant.
    pub(crate) clear: (f64, f64),
    /// Whether the layout can make it wider, and taller, for its lines.
    pub(crate) grows: (bool, bool),
    /// Whether its sides are points, as those of a diamond are: the lines
    /// of a side then meet it at its middle, and the lines that leave it
    /// use the sides before the one the flow leaves by.
    pub(crate) decision: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Line {
    pub(crate) from: Item,
    pub(crate) to: Item,
    /// How many ranks it spans at least.
    pub(crate) length: usize,
    /// The size of its label.
    pub(crate) label: Option<(f64, f64)>,
    /// Whether it has an arrowhead where it starts and where it ends.
    pub(crate) arrows: (bool, bool),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Group {
    pub(crate) group: Option<usize>,
    /// The size of its title.
    pub(crate) title: Option<(f64, f64)>,
    /// Its direction, when it has its own. A group that a line crosses
    /// takes the one of what is around it, as in Mermaid.
    pub(crate) dir: Option<Dir>,
}

#[derive(Clone, Debug)]
pub(crate) struct Graph {
    pub(crate) dir: Dir,
    pub(crate) routing: Routing,
    /// The room between two boxes side by side, and between two ranks.
    pub(crate) box_gap: f64,
    pub(crate) rank_gap: f64,
    /// The length of an arrowhead.
    pub(crate) head: f64,
    pub(crate) boxes: Vec<Boxed>,
    pub(crate) lines: Vec<Line>,
    pub(crate) groups: Vec<Group>,
}

impl Default for Graph {
    fn default() -> Graph {
        Graph {
            dir: Dir::default(),
            routing: Routing::default(),
            box_gap: 40.0,
            rank_gap: 48.0,
            head: 8.0,
            boxes: Vec::new(),
            lines: Vec::new(),
            groups: Vec::new(),
        }
    }
}

/// A box or a group where it is drawn, by its top left corner. A box with
/// many lines can be larger than it was given.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Place {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Route {
    /// The points of the line. With right angles, each leg is level or
    /// upright.
    pub(crate) points: Vec<(f32, f32)>,
    /// Whether the line runs level into each point, for a curve.
    pub(crate) level: Vec<bool>,
    /// The middle of the label.
    pub(crate) label: Option<(f32, f32)>,
}

/// The places of a graph, in a box of `width` by `height` whose origin is
/// its top left corner. There is no margin around the drawing.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Layout {
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) boxes: Vec<Place>,
    pub(crate) lines: Vec<Route>,
    pub(crate) groups: Vec<Place>,
    /// The middle of the title of each group.
    pub(crate) titles: Vec<Option<(f32, f32)>>,
}

/// The part at each end of the side of a group that no line meets: the
/// corner is round.
const CORNER: f64 = 8.0;
/// The room between two lines, between a line and the middle of a border,
/// and around an edge with its bends in a group.
const EDGE_GAP: f64 = 16.0;
const PORT_GAP: f64 = 20.0;
/// The room between a line and its label: beside a line that goes down,
/// and above one that goes across.
const LABEL_GAP: f64 = 8.0;
const LABEL_RISE: f64 = 4.0;
/// The room between the border of a group and what it has, and above and
/// below its title.
const GROUP_PAD: f64 = 20.0;
const TITLE_PAD: f64 = 12.0;
/// The least room between two lines on a side of a box. A box grows to
/// have it, up to the width below. Past it, lines share a place.
const LEAST_PITCH: f64 = 8.0;
const MAX_GROWN: f64 = 200.0;
/// The width at which the separate pieces of a graph go to the next row.
const ROW_WIDTH: f64 = 800.0;

/// A graph laid out, before the last steps.
#[derive(Clone)]
struct Laid {
    nodes: Vec<CNode>,
    edges: Vec<CEdge>,
}

/// A graph as the layout of the groups takes it: the boxes, then the
/// groups.
struct Work<'a> {
    graph: &'a Graph,
    opt: LayeredOptions,
    nodes: Vec<CNode>,
    edges: Vec<CEdge>,
}

impl<'a> Work<'a> {
    fn of(graph: &'a Graph) -> Work<'a> {
        let boxes = graph.boxes.len();
        let inside = |group: Option<usize>| group.map(|g| boxes + g);
        let index = |item: Item| match item {
            Item::Box(i) => i,
            Item::Group(g) => boxes + g,
        };
        let mut nodes: Vec<CNode> = Vec::with_capacity(boxes + graph.groups.len());
        nodes.extend(graph.boxes.iter().map(|b| CNode {
            w: b.width,
            h: b.height,
            clear: b.clear,
            parent: inside(b.group),
            ..CNode::default()
        }));
        nodes.extend(graph.groups.iter().map(|g| {
            let (title_w, title_h) = g.title.unwrap_or_default();
            CNode {
                is_group: true,
                clear: (CORNER, CORNER),
                parent: inside(g.group),
                dir: g.dir,
                pad_x: GROUP_PAD,
                pad_top: max(
                    GROUP_PAD,
                    if title_h > 0.0 {
                        title_h + 2.0 * TITLE_PAD
                    } else {
                        0.0
                    },
                ),
                pad_bottom: GROUP_PAD,
                min_w: title_w + 2.0 * GROUP_PAD,
                span: f64::INFINITY,
                ..CNode::default()
            }
        }));
        for (i, node) in nodes.iter_mut().enumerate() {
            node.seq = i as f64;
        }
        let mut edges: Vec<CEdge> = graph
            .lines
            .iter()
            .map(|line| {
                let (label_w, label_h) = line.label.unwrap_or_default();
                CEdge {
                    src: index(line.from),
                    dst: index(line.to),
                    minlen: line.length.max(1) as f64,
                    label_w,
                    label_h,
                    beside: graph.routing == Routing::Square,
                    arrows: line.arrows,
                    ..CEdge::default()
                }
            })
            .collect();
        inherit_crossed_directions(&mut nodes, edges.iter().map(|e| (e.src, e.dst)));
        for e in edges.iter_mut().filter(|e| has_label(e)) {
            if dir_around(&nodes, graph.dir, e.src).is_vertical() {
                e.label_w += 2.0 * LABEL_GAP;
            } else {
                e.label_h += 2.0 * LABEL_RISE;
            }
        }
        let mut work = Work {
            graph,
            opt: LayeredOptions {
                node_sep: graph.box_gap,
                edge_sep: EDGE_GAP,
                rank_sep: graph.rank_gap,
                port_sep: PORT_GAP,
                tracks: graph.routing == Routing::Square,
                straight: graph.routing == Routing::Straight,
                head_room: Some(graph.head),
                ..LayeredOptions::default()
            },
            nodes,
            edges,
        };
        for i in 0..boxes {
            work.spread_along(i);
        }
        work
    }

    /// Lets the lines of a box spread along its side, clear of its
    /// corners.
    fn spread_along(&mut self, i: usize) {
        if !self.graph.boxes[i].decision {
            let (vertical, _, side) = across(&self.nodes, self.graph.dir, i);
            let clear = self.nodes[i].clear_of(vertical);
            self.nodes[i].span = max(0.0, side - 2.0 * clear);
        }
    }

    fn run(&self, plan: &Plan) -> Laid {
        let mut nodes = self.nodes.clone();
        let mut edges = self.edges.clone();
        plan.apply(&mut nodes, &mut edges);
        compound_layout(&mut nodes, &mut edges, self.graph.dir, &self.opt);
        let mut laid = Laid { nodes, edges };
        plan.draw(self.graph.dir, &mut laid);
        if self.opt.tracks {
            neat::straighten(&mut laid, &self.graph.lines);
            neat::set_apart(&mut laid, &self.graph.lines);
        }
        laid
    }

    fn crossings(&self, laid: &Laid) -> usize {
        // At right angles, two lines that cross next to their box are seen
        // to cross.
        let fan = if self.opt.tracks { 0.0 } else { FAN };
        route_crossings(&laid.nodes, &laid.edges, Style::of(&self.opt), fan)
    }

    /// Widens the boxes whose lines would be too near each other on one of
    /// their sides. Says whether there was one.
    fn grow(&mut self, laid: &Laid) -> bool {
        let mut ends = vec![[0usize; 2]; self.graph.boxes.len()];
        for e in laid.edges.iter().filter(|e| e.src != e.dst) {
            for (item, leaves) in [(e.src, true), (e.dst, false)] {
                if let Some(ends) = ends.get_mut(item) {
                    ends[usize::from(leaves != e.back)] += 1;
                }
            }
        }
        let mut grew = false;
        for (i, ends) in ends.iter().enumerate() {
            let most = ends[0].max(ends[1]);
            let vertical = dir_around(&self.nodes, self.graph.dir, i).is_vertical();
            let Boxed {
                decision, grows, ..
            } = self.graph.boxes[i];
            if decision || most < 2 || !(if vertical { grows.0 } else { grows.1 }) {
                continue;
            }
            let node = &mut self.nodes[i];
            let clear = node.clear_of(vertical);
            let wanted = min((most - 1) as f64 * LEAST_PITCH + 2.0 * clear, MAX_GROWN);
            let side = if vertical { &mut node.w } else { &mut node.h };
            if *side < wanted {
                *side = wanted;
                self.spread_along(i);
                grew = true;
            }
        }
        grew
    }

    /// Lays the graph out with the lines as they come, then with the sides
    /// of the boxes, which is kept when it has no more crossings.
    fn best(&mut self) -> Laid {
        let mut plain = self.run(&Plan::new(self.graph, &self.nodes, None));
        if self.grow(&plain) {
            plain = self.run(&Plan::new(self.graph, &self.nodes, None));
        }
        if self.opt.straight {
            return plain;
        }
        let limit = self.crossings(&plain);
        let mut tried: Vec<Plan> = Vec::new();
        for uses in [Uses::ALL, Uses::DECISIONS, Uses::BACK] {
            let mut from = plain.clone();
            // The sides are chosen from where the lines went. When they moved
            // a box to the other side of another, they are chosen again.
            for _ in 0..2 {
                let plan = Plan::new(self.graph, &from.nodes, Some((&from.edges, uses)));
                if plan.is_plain() || tried.contains(&plan) {
                    break;
                }
                let laid = self.run(&plan);
                tried.push(plan);
                if self.crossings(&laid) <= limit {
                    return laid;
                }
                from = laid;
            }
        }
        plain
    }
}

fn has_label(e: &CEdge) -> bool {
    e.label_w > 0.0
}

/// The direction of what is around an item.
fn dir_around(nodes: &[CNode], root: Dir, i: usize) -> Dir {
    let mut at = nodes[i].parent;
    // Groups of a broken source can contain each other.
    for _ in 0..nodes.len() {
        let Some(group) = at else { break };
        if let Some(dir) = nodes[group].dir {
            return dir;
        }
        at = nodes[group].parent;
    }
    root
}

/// An item seen across the flow of what is around it: whether the flow
/// goes down or up, the middle of the item, and its size.
fn across(nodes: &[CNode], root: Dir, i: usize) -> (bool, f64, f64) {
    let node = &nodes[i];
    if dir_around(nodes, root, i).is_vertical() {
        (true, node.x, node.w)
    } else {
        (false, node.y, node.h)
    }
}

impl Graph {
    /// How deep the groups are. Groups that contain each other, as those of
    /// a broken source can, are counted once.
    fn depth(&self) -> usize {
        let mut known: Vec<Option<usize>> = vec![None; self.groups.len()];
        for g in 0..self.groups.len() {
            let mut path = Vec::new();
            let mut at = Some(g);
            while let Some(i) = at.filter(|&i| known[i].is_none()) {
                known[i] = Some(0);
                path.push(i);
                at = self.groups[i].group;
            }
            let mut depth = at.and_then(|i| known[i]).unwrap_or(0);
            for i in path.into_iter().rev() {
                depth += 1;
                known[i] = Some(depth);
            }
        }
        known.into_iter().flatten().max().unwrap_or(0)
    }
}

/// Lays out a graph within the limits. The same graph gives the same
/// places.
pub(crate) fn lay_out(graph: &Graph, limits: &Limits) -> Result<Layout, Error> {
    let count = graph.lines.len();
    if count > limits.lines {
        let most = limits.lines;
        return Err(Error::Limit(Limit::Lines { count, most }));
    }
    let depth = graph.depth();
    if depth > limits.depth {
        let most = limits.depth;
        return Err(Error::Limit(Limit::Depth { depth, most }));
    }
    Ok(places(graph))
}

fn places(graph: &Graph) -> Layout {
    let boxes = graph.boxes.len();
    let Laid {
        mut nodes,
        mut edges,
    } = Work::of(graph).best();
    let mut size = rows::crop(&mut nodes, &mut edges);
    if size.width > ROW_WIDTH {
        if let Some(rows) = rows::wrap_pieces(&mut nodes, &mut edges, ROW_WIDTH, graph.box_gap) {
            size = rows;
        }
    }
    let sizes: Vec<_> = graph.groups.iter().map(|g| g.title).collect();
    let titles = titles::place(&nodes[boxes..], &sizes, &edges);
    let place = |node: &CNode| Place {
        x: (node.x - node.w / 2.0) as f32,
        y: (node.y - node.h / 2.0) as f32,
        width: node.w as f32,
        height: node.h as f32,
    };
    let point = |(x, y): (f64, f64)| (x as f32, y as f32);
    Layout {
        width: size.width as f32,
        height: size.height as f32,
        boxes: nodes[..boxes].iter().map(place).collect(),
        groups: nodes[boxes..].iter().map(place).collect(),
        titles: titles.into_iter().map(|title| title.map(point)).collect(),
        lines: edges
            .iter()
            .map(|e| Route {
                points: e.route.iter().map(|s| point((s.x, s.y))).collect(),
                level: e.route.iter().map(|s| s.level).collect(),
                label: has_label(e).then_some(point((e.label_x, e.label_y))),
            })
            .collect(),
    }
}
