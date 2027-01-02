//! The flat graphs that the levels are laid out as, and the one of the
//! whole graph, which gives them a common order.

use super::{CNode, Compound, Dir, Far, Laid, Level, Port, Side};
use crate::graph::flat::{
    layered, ledge, lnode, Groups, Hand, Kind, LEdge, LNode, LayeredOptions, LayeredResult,
};
use crate::graph::math::min;

/// A level as a flat graph: its items, then the ports that have a rank,
/// its edges, then the edges of those ports.
pub(super) struct Built {
    pub(super) lnodes: Vec<LNode>,
    pub(super) ledges: Vec<LEdge>,
    /// The node of each port, or none for a port on a side that the flow
    /// does not go through.
    pub(super) dummies: Vec<Option<usize>>,
}

/// A box with the room around it, across the flow first.
fn sized_node(node: &CNode, vertical: bool) -> LNode {
    let (before, after) = node.around;
    let (w, h) = if vertical {
        (node.w, node.h)
    } else {
        (node.h, node.w)
    };
    let mut ln = lnode(w + before + after, h + 2.0 * node.ahead, Kind::Node);
    ln.bias = (after - before) / 2.0;
    ln
}

impl Compound<'_> {
    /// Makes the flat graph of a level. Before the boxes have a size, it
    /// gives only the ranks.
    pub(super) fn build(&mut self, q: usize, sized: bool) -> Built {
        for (i, &item) in self.order[q].items.iter().enumerate() {
            self.local[item] = i;
        }
        let level = &self.order[q];
        let mut lnodes: Vec<LNode> = level
            .items
            .iter()
            .map(|&item| self.item_node(item, level.dir, sized))
            .collect();
        let mut ledges: Vec<LEdge> = level
            .edges
            .iter()
            .map(|le| {
                let mut edge =
                    self.edge_of(le.e, self.local[le.a], self.local[le.b], level.dir, sized);
                if sized {
                    self.hold(&mut edge, level.dir, le.a, le.e, true);
                    self.hold(&mut edge, level.dir, le.b, le.e, false);
                }
                edge
            })
            .collect();
        let mut dummies = vec![None; level.ports.len()];
        for (port, dummy) in level.ports.iter().zip(&mut dummies) {
            let inner = self.local[port.inner];
            if port.side != level.dir.start() && port.side != level.dir.end() {
                let first = matches!(port.side, Side::Top | Side::Left);
                lnodes[inner].pin = if first { -1 } else { 1 };
                continue;
            }
            let d = lnodes.len();
            lnodes.push(self.port_node(level, port));
            *dummy = Some(d);
            let (tail, head) = if port.out { (inner, d) } else { (d, inner) };
            let mut edge = if self.is_own(level, port) {
                self.edge_of(port.e, tail, head, level.dir, sized)
            } else {
                ledge(tail, head, 1.0, 0.0, 0.0)
            };
            if sized {
                self.hold(&mut edge, level.dir, port.inner, port.e, port.out);
            }
            ledges.push(edge);
        }
        Built {
            lnodes,
            ledges,
            dummies,
        }
    }

    fn item_node(&self, item: usize, dir: Dir, sized: bool) -> LNode {
        let node = &self.nodes[item];
        let mut ln = if sized {
            sized_node(node, dir.is_vertical())
        } else {
            lnode(0.0, 0.0, Kind::Node)
        };
        ln.span = if node.is_group {
            let side = if dir.is_vertical() { node.w } else { node.h };
            min(node.span, side - 2.0 * node.pad_x)
        } else {
            node.span
        };
        ln.key = self.start_key(item);
        ln
    }

    /// Where a node was in the flat layout, when the levels start from it.
    fn start_key(&self, item: usize) -> f64 {
        if self.keyed {
            self.key[item]
        } else {
            f64::NAN
        }
    }

    fn port_node(&self, level: &Level, port: &Port) -> LNode {
        let kind = if port.side == level.dir.start() {
            Kind::StartPort
        } else {
            Kind::EndPort
        };
        let edge = &self.edges[port.e];
        let mut ln = lnode(0.0, 0.0, kind);
        ln.key = self.start_key(if port.out { edge.dst } else { edge.src });
        ln.hint = match &self.far {
            Some(far) if port.hint.is_nan() && self.keyed => {
                far.hint(level, port, self.key[edge.src])
            }
            _ => port.hint,
        };
        ln
    }

    /// An edge between two nodes of a flat graph, with the size of its
    /// label.
    fn edge_of(&self, e: usize, tail: usize, head: usize, dir: Dir, sized: bool) -> LEdge {
        let e = &self.edges[e];
        let (w, h) = match (sized, dir.is_vertical()) {
            (false, _) => (0.0, 0.0),
            (true, true) => (e.label_w, e.label_h),
            (true, false) => (e.label_h, e.label_w),
        };
        let mut edge = ledge(tail, head, e.minlen, w, h);
        // On the right of a line that goes down, above one that goes across.
        let usual = if dir.is_vertical() {
            Hand::Right
        } else {
            Hand::Left
        };
        edge.beside = e.beside.then_some(e.hand.unwrap_or(usual));
        edge.arrows = e.arrows;
        edge
    }

    /// Whether the edge of a port goes between the group of the level and
    /// something in it. Its label is then in this level.
    pub(super) fn is_own(&self, level: &Level, port: &Port) -> bool {
        let edge = &self.edges[port.e];
        level.id == Some(if port.out { edge.dst } else { edge.src })
    }

    /// Holds the end of an edge: one that goes on inside a group at the
    /// port that the group has for it, another where the caller put it.
    fn hold(&self, edge: &mut LEdge, dir: Dir, item: usize, e: usize, out: bool) {
        let aside = !self.is_inside(item, e, out);
        let dx = if !aside {
            let port = self.port(item, e, out);
            let node = &self.nodes[item];
            if dir.is_vertical() {
                port.px - node.w / 2.0
            } else {
                port.py - node.h / 2.0
            }
        } else {
            let edge = &self.edges[e];
            let Some(past) = (if out { edge.src_past } else { edge.dst_past }) else {
                return;
            };
            let node = &self.nodes[item];
            let side = if dir.is_vertical() { node.w } else { node.h };
            past + past.signum() * side / 2.0
        };
        if out {
            (edge.tail_dx, edge.tail_fixed) = (dx, true);
            edge.tail_aside = aside;
        } else {
            (edge.head_dx, edge.head_fixed) = (dx, true);
            edge.head_aside = aside;
        }
    }

    /// Lays out a level, or gives what it was before from the same nodes
    /// and edges.
    pub(super) fn lay_out(
        &mut self,
        q: usize,
        mut lnodes: Vec<LNode>,
        mut ledges: Vec<LEdge>,
    ) -> (Vec<LNode>, Vec<LEdge>, LayeredResult) {
        if !self.ordered {
            let size = layered(&mut lnodes, &mut ledges, self.opt);
            return (lnodes, ledges, size);
        }
        let given = inputs(&lnodes, &ledges);
        let same = |past: &&Laid| {
            let pairs = past.given.iter().zip(&given);
            past.given.len() == given.len()
                && pairs
                    .into_iter()
                    .all(|(a, b)| a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan())
        };
        if let Some(past) = self.laid[q].iter().find(same) {
            return (past.lnodes.clone(), past.ledges.clone(), past.size);
        }
        let size = layered(&mut lnodes, &mut ledges, self.opt);
        self.laid[q].push(Laid {
            given,
            lnodes: lnodes.clone(),
            ledges: ledges.clone(),
            size,
        });
        (lnodes, ledges, size)
    }

    /// Lays out the whole graph with no boxes around the groups, each
    /// group in one piece, and reads the order of the nodes and the ports
    /// from it. Gives its crossings.
    pub(super) fn lay_out_flat(&mut self, dir: Dir) -> f64 {
        let n = self.nodes.len();
        // The place of each node among the nodes, or of each group among
        // the groups.
        let (mut leaves, mut groups) = (0, 0);
        let slot: Vec<usize> = self
            .nodes
            .iter()
            .map(|node| {
                let count = if node.is_group {
                    &mut groups
                } else {
                    &mut leaves
                };
                *count += 1;
                *count - 1
            })
            .collect();
        let group_of = |node: &CNode| node.parent.map_or(-1, |p| slot[p] as i32);
        let (inner, outer): (Vec<&CNode>, Vec<&CNode>) =
            self.nodes.iter().partition(|node| node.is_group);
        let opt = LayeredOptions {
            groups: Some(Groups {
                of: outer.iter().map(|node| group_of(node)).collect(),
                parent: inner.iter().map(|node| group_of(node)).collect(),
            }),
            order_only: true,
            ..self.opt.clone()
        };
        let mut lnodes: Vec<LNode> = outer
            .iter()
            .map(|node| sized_node(node, dir.is_vertical()))
            .collect();
        let mut ledges = Vec::new();
        let mut ledge_of = vec![None; self.edges.len()];
        for (ei, e) in self.edges.iter().enumerate() {
            let (src, dst) = (e.src, e.dst);
            if src != dst && !self.nodes[src].is_group && !self.nodes[dst].is_group {
                ledge_of[ei] = Some(ledges.len());
                ledges.push(self.edge_of(ei, slot[src], slot[dst], dir, true));
            }
        }
        let laid = layered(&mut lnodes, &mut ledges, &opt);

        // A group is at the mean of its nodes.
        let mut sum = vec![0.0; n];
        let mut count = vec![0usize; n];
        let mut last = vec![0usize; n];
        for i in (0..n).filter(|&i| !self.nodes[i].is_group) {
            let ln = &lnodes[slot[i]];
            self.key[i] = ln.x;
            let mut p = self.nodes[i].parent;
            while let Some(g) = p {
                sum[g] += ln.x;
                count[g] += 1;
                last[g] = last[g].max(ln.rank);
                p = self.nodes[g].parent;
            }
        }
        for g in (0..n).filter(|&g| count[g] > 0) {
            self.key[g] = sum[g] / count[g] as f64;
        }
        self.far = Some(Far {
            ledge_of,
            ledges,
            last,
        });
        let crossings = laid.crossings.unwrap_or(0).min(laid.declared.unwrap_or(0));
        crossings as f64
    }
}

impl Far {
    /// Orders the ports on the side a group is left by, from the last rank
    /// of the group in the flat layout, then from the next one. `inside`
    /// is where the edge starts.
    fn hint(&self, level: &Level, port: &Port, mut inside: f64) -> f64 {
        let (Some(le), Some(group)) = (self.ledge_of[port.e], level.id) else {
            return f64::NAN;
        };
        if !port.out || port.side != level.dir.end() {
            return f64::NAN;
        }
        let last = self.last[group] as f64;
        let mut outside = 0.0;
        for point in self.ledges[le].points.chunks(2) {
            if point[0] == last {
                inside = point[1];
            }
            if point[0] == last + 1.0 {
                outside = point[1];
            }
        }
        inside + outside * 1e-6
    }
}

/// What a layout depends on, as numbers.
fn inputs(lnodes: &[LNode], ledges: &[LEdge]) -> Vec<f64> {
    let nodes = lnodes.iter().flat_map(|ln| {
        let kind = f64::from(ln.kind as u8);
        let pin = f64::from(ln.pin);
        [ln.w, ln.h, kind, pin, ln.hint, ln.key, ln.span, ln.bias]
    });
    let edges = ledges.iter().flat_map(|le| {
        [
            le.tail as f64,
            le.head as f64,
            le.minlen,
            le.label_w,
            le.label_h,
            le.tail_dx,
            le.head_dx,
            f64::from(u8::from(le.tail_fixed)),
            f64::from(u8::from(le.head_fixed)),
            f64::from(u8::from(le.tail_aside)),
            f64::from(u8::from(le.head_aside)),
        ]
    });
    nodes.chain(edges).collect()
}
