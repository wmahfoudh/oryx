//! The layout of one flat graph, in ranks that go down the page. The
//! caller turns the result for the other directions.
//!
//! What the layout of the lines aims for, the most important first. When
//! two aims disagree, the higher one decides, and each names the step
//! that carries it out.
//!
//! 1. Lines can be told apart. No two of them touch or run along each
//!    other, and none goes through a box or a label. The ends on one side
//!    of a box have separate places (`spread`), and curves that would
//!    pass within a few pixels turn at separate levels (`assign_tracks`).
//! 2. Lines cross as little as the order of the boxes allows
//!    (`reduce_crossings`, and the order of the tracks in
//!    `assign_tracks`).
//! 3. A line takes the shortest and simplest way: straight if it can,
//!    else one curve, else a curve with a level run. A line that passes
//!    several ranks is in line with one of its ends and turns once, at
//!    the other (`align_labels`, `straighten`). Ends slide along their
//!    side, and boxes move a little, where that makes a line straight
//!    (`settle`, `snap`).
//! 4. A line meets the middle of a side. An end that is alone on its side
//!    stays there. Ends that share a side are around the middle, in the
//!    order of where they lead. An end leaves the middle only for the
//!    aims above (`settle`).
//! 5. The drawing is balanced, and what is alike is drawn alike. A label
//!    is midway along the line that shows, and the curves either side of
//!    it have much the same room to turn in. A gap whose curves mostly
//!    cross has them all as the same plain curve (`Rows`,
//!    `assign_tracks`).
//! 6. A line leaves and reaches a box at a right angle, and an arrowhead
//!    points straight at the box. The type that draws the route does it.
//! 7. Boxes keep the order they were written in, where nothing above says
//!    otherwise.
//! 8. The drawing stays compact. A gap between ranks grows only to hold
//!    its tracks, or to let curves that cross do so at a clear angle.

mod ends;
mod line_up;
mod net;
mod order;
mod position;
mod pull;
mod rank;
mod routes;
mod tracks;

pub(crate) use rank::{orient, rank};
pub(crate) use tracks::ease;

use std::collections::HashSet;

/// How far out of line two points may be and still count as in line.
pub(crate) const IN_LINE: f64 = 0.5;

/// What a node of the layout is. All but the first are points that an edge
/// goes through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    Node,
    Dummy,
    Label,
    StartPort,
    EndPort,
}

/// Whether a node of the net is a point of an edge: a bend or a label.
fn is_dummy(kind: Kind) -> bool {
    kind == Kind::Dummy || kind == Kind::Label
}

/// A side of a line, seen across the flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hand {
    Left,
    Right,
}

/// A node of the layout.
#[derive(Clone, Debug)]
pub(crate) struct LNode {
    pub(crate) w: f64,
    pub(crate) h: f64,
    pub(crate) kind: Kind,
    pub(crate) pin: i32,
    /// Port's cross-flow destination, NaN if unknown. Fully hinted port ranks keep this order.
    pub(crate) hint: f64,
    /// Initial cross-flow position, NaN if unknown. Used only when every node in a rank has one.
    pub(crate) key: f64,
    /// How much of the side that edges meet may be shared out between them. 0 keeps them all
    /// at its middle.
    pub(crate) span: f64,
    /// How far to the right of its edges the middle of its room is.
    pub(crate) bias: f64,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) rank: usize,
}

/// An edge of the layout. The caller gives what it joins and its label, and
/// the layout gives its route.
#[derive(Clone, Debug)]
pub(crate) struct LEdge {
    pub(crate) tail: usize,
    pub(crate) head: usize,
    pub(crate) minlen: f64,
    pub(crate) label_w: f64,
    pub(crate) label_h: f64,
    /// The side of the line its label is on, or none for a label on the
    /// line.
    pub(crate) beside: Option<Hand>,
    pub(crate) tail_dx: f64,
    pub(crate) head_dx: f64,
    /// An end that is held where its offset puts it, and takes no part in sharing out a node's
    /// side.
    pub(crate) tail_fixed: bool,
    pub(crate) head_fixed: bool,
    /// Whether an end that is held is beside its node, and not on the side
    /// that the flow goes through.
    pub(crate) tail_aside: bool,
    pub(crate) head_aside: bool,
    pub(crate) reversed: bool,
    /// Whether its tail and its head have an arrowhead.
    pub(crate) arrows: (bool, bool),
    pub(crate) points: Vec<f64>,
    pub(crate) label_x: f64,
    pub(crate) label_y: f64,
}

/// The groups of a layout that keeps each group contiguous within ranks. `of` maps nodes to
/// groups, and `parent` maps groups to parents. Both use -1 for none.
#[derive(Clone, Debug)]
pub(crate) struct Groups {
    pub(crate) of: Vec<i32>,
    pub(crate) parent: Vec<i32>,
}

/// The options of a layered layout.
#[derive(Clone, Debug, Default)]
pub(crate) struct LayeredOptions {
    pub(crate) node_sep: f64,
    pub(crate) edge_sep: f64,
    pub(crate) rank_sep: f64,
    pub(crate) port_sep: f64,
    /// Route edges at right angles, each on a track of its own across the gap between two
    /// ranks.
    pub(crate) tracks: bool,
    /// Draw every edge straight from point to point: none is given a level to turn onto.
    pub(crate) straight: bool,
    /// The caller sets the ends of the edges on one side of a node apart itself, so two edges
    /// between the same two nodes need no bend to keep them from being drawn as one.
    pub(crate) apart: bool,
    /// The room that the marker at the head of an edge takes. A rank of labels whose edges all
    /// head the same way sits half of this nearer their tails, so that each label is midway
    /// along the line that shows, and the curves either side of it have the same room to turn
    /// in.
    pub(crate) head_room: Option<f64>,
    /// Keep each group contiguous within ranks.
    pub(crate) groups: Option<Groups>,
    /// Compute cross-flow positions in `x` without full routing.
    pub(crate) order_only: bool,
}

/// The size of a layered layout. With `order_only`, it also has the
/// crossings at the end, and those of the order the caller wrote.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LayeredResult {
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) crossings: Option<usize>,
    pub(crate) declared: Option<usize>,
}

impl LayeredResult {
    fn sized(width: f64, height: f64) -> LayeredResult {
        LayeredResult {
            width,
            height,
            crossings: None,
            declared: None,
        }
    }
}

/// A node with no place yet.
pub(crate) fn lnode(w: f64, h: f64, kind: Kind) -> LNode {
    LNode {
        w,
        h,
        kind,
        pin: 0,
        hint: f64::NAN,
        key: f64::NAN,
        span: 0.0,
        bias: 0.0,
        x: 0.0,
        y: 0.0,
        rank: 0,
    }
}

/// An edge with no route yet.
pub(crate) fn ledge(tail: usize, head: usize, minlen: f64, label_w: f64, label_h: f64) -> LEdge {
    LEdge {
        tail,
        head,
        minlen,
        label_w,
        label_h,
        beside: None,
        tail_dx: 0.0,
        head_dx: 0.0,
        tail_fixed: false,
        head_fixed: false,
        tail_aside: false,
        head_aside: false,
        reversed: false,
        arrows: (false, true),
        points: Vec::new(),
        label_x: 0.0,
        label_y: 0.0,
    }
}

/// The ranks that an edge between two neighbours spans. It is two when
/// one edge has a label, or when two edges join the same nodes: the rank
/// between them gives the label its place, and the two edges theirs.
fn rank_step(nodes: usize, edges: &[LEdge]) -> usize {
    let mut seen = HashSet::new();
    let wants_room = edges.iter().any(|e| {
        let pair = e.tail.min(e.head) * nodes + e.tail.max(e.head);
        e.label_w > 0.0 || !seen.insert(pair)
    });
    if wants_room {
        2
    } else {
        1
    }
}

/// Lays out a flat graph in ranks.
pub(crate) fn layered(
    nodes: &mut [LNode],
    edges: &mut [LEdge],
    opt: &LayeredOptions,
) -> LayeredResult {
    match nodes {
        [] => return LayeredResult::sized(0.0, 0.0),
        [node] if edges.is_empty() && node.kind == Kind::Node => {
            node.rank = 0;
            node.x = node.w / 2.0 - node.bias;
            node.y = node.h / 2.0;
            return LayeredResult::sized(node.w, node.h);
        }
        _ => {}
    }

    let step = rank_step(nodes.len(), edges);
    orient(nodes, edges);
    rank(nodes, edges, step);
    let (mut g, runs, ends) = net::Net::new(nodes, edges, opt, step);

    let mut crossings = (0, 0);
    if !g.ef.is_empty() && g.max_rank > 0 {
        crossings = order::reduce_crossings(&mut g, nodes);
        g.set_positions();
    }
    g.seat_labels(edges, &runs);
    if opt.order_only {
        let at = position::position(&mut g, opt);
        return routes::order_only(&g, &runs, &at, nodes, edges, crossings);
    }

    if let Some(ends) = &ends {
        ends::spread(&mut g, nodes, ends);
    }
    g.part_branches(edges, &runs, opt);
    let mut xs = position::position(&mut g, opt);
    pull::pull_to_held(&g, edges, &runs, opt, &mut xs);
    let empty = line_up::empty_ranks(&g);
    let empty = empty.as_deref();
    if let Some(ends) = &ends {
        let free = ends::free_ends(&g, ends);
        line_up::align_labels(&g, nodes, &mut xs, &free, opt, empty);
        ends::settle(&mut g, nodes, &xs, ends, &free, empty);
        line_up::snap(&g, &mut xs, empty, opt);
        for (ei, e) in edges.iter_mut().enumerate() {
            if runs.direct[ei] {
                continue;
            }
            let upper = g.efd[runs.first_seg[ei]];
            let lower = g.etd[runs.last_seg[ei]];
            (e.tail_dx, e.head_dx) = if e.reversed {
                (lower, upper)
            } else {
                (upper, lower)
            };
        }
    }
    ends::align_ports(&g, &mut xs, empty);

    // The bends left out of the routes. Lines at right angles keep them
    // all, since a track starts where a bend is.
    let mut on_line = vec![false; g.n];
    if !opt.tracks {
        if let Some(empty) = empty {
            let sep = if opt.apart { 0.0 } else { opt.edge_sep };
            line_up::straighten(&g, &runs, &mut xs, empty, sep, &mut on_line);
        }
        line_up::past_labels(&g, &runs, &mut xs, opt.edge_sep, &mut on_line);
    }

    let levels = opt.tracks || ends.is_some() && !opt.straight;
    let mut pieces = levels.then(|| tracks::cut(&g, &runs, &xs, empty, &on_line, opt.tracks));
    let cut = pieces.as_mut().map(|pieces| (pieces, &*edges));
    let rows = routes::Rows::new(&g, &runs, &xs, opt, step, empty, cut);
    let (left, right) = g.extent(&xs);
    let drawing = routes::Drawing {
        g: &g,
        runs: &runs,
        rows: &rows,
        xs: &xs,
        left,
        on_line: &on_line,
        pieces: pieces.as_ref(),
        squared: opt.tracks,
    };
    drawing.place_nodes(ends.is_some(), nodes);
    drawing.draw(nodes, edges);
    LayeredResult::sized(right - left, rows.height)
}
