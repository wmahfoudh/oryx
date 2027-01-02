//! Lays out the levels, puts each in its parent, and joins the parts of
//! the edges.

use super::layer::Built;
use super::{CNode, Compound, CompoundResult, Dir, Level, Side, Stop};
use crate::graph::flat::{orient, LEdge, LNode, LayeredResult, IN_LINE};
use crate::graph::math::{by, max};
use crate::graph::titles;

/// A level in its box: how the flat layout is turned and moved.
struct Fit {
    dir: Dir,
    size: LayeredResult,
    off_x: f64,
    off_y: f64,
    box_w: f64,
    box_h: f64,
}

impl Fit {
    fn place(&self, lx: f64, ly: f64) -> (f64, f64) {
        let along = if self.dir.is_flipped() {
            self.size.height - ly
        } else {
            ly
        };
        if self.dir.is_vertical() {
            (self.off_x + lx, self.off_y + along)
        } else {
            (self.off_x + along, self.off_y + lx)
        }
    }

    fn route(&self, points: &[f64]) -> Vec<Stop> {
        let level = !self.dir.is_vertical();
        points
            .chunks(2)
            .map(|p| {
                let (x, y) = self.place(p[0], p[1]);
                Stop { x, y, level }
            })
            .collect()
    }

    /// The point of the border on a side, in line with another point.
    fn border(&self, side: Side, x: f64, y: f64) -> (f64, f64) {
        match side {
            Side::Top => (x, 0.0),
            Side::Bottom => (x, self.box_h),
            Side::Left => (0.0, y),
            Side::Right => (self.box_w, y),
        }
    }
}

/// Adds a part of a route, without the points that are there twice.
fn append(route: &mut Vec<Stop>, part: &[Stop], ox: f64, oy: f64) {
    for stop in part {
        let (x, y) = (stop.x + ox, stop.y + oy);
        if !route.last().is_some_and(|last| last.is_at(x, y)) {
            route.push(Stop { x, y, ..*stop });
        }
    }
}

impl Compound<'_> {
    pub(super) fn place(&mut self) {
        for q in 0..self.order.len() {
            self.find_sides(q);
        }
        // What a level holds is laid out before it, so that its size is
        // known.
        for q in (0..self.order.len()).rev() {
            self.fit_level(q);
        }
        for q in 0..self.order.len() {
            self.move_level(q);
        }
        for q in 0..self.order.len() {
            for i in 0..self.order[q].edges.len() {
                let ei = self.order[q].edges[i].e;
                self.join_route(q, ei, q);
            }
        }
        for i in 0..self.own.len() {
            let (ei, group) = self.own[i];
            self.join_route(self.level_around(group), ei, self.level_of[group]);
        }
    }

    /// Finds the side of each group of a level that its edges cross, from
    /// the ranks of the level.
    fn find_sides(&mut self, q: usize) {
        for i in 0..self.order[q].ports.len() {
            let port = &self.order[q].ports[i];
            let (inner, e, out, side) = (port.inner, port.e, port.out, port.side);
            if self.is_inside(inner, e, out) {
                self.set_side(inner, e, out, side);
            }
        }
        let inside = |le: &super::LevelEdge| {
            self.is_inside(le.a, le.e, true) || self.is_inside(le.b, le.e, false)
        };
        if !self.order[q].edges.iter().any(inside) {
            return;
        }
        let Built {
            lnodes, mut ledges, ..
        } = self.build(q, false);
        orient(&lnodes, &mut ledges);
        let (start, end) = (self.order[q].dir.start(), self.order[q].dir.end());
        for (i, edge) in ledges.iter().enumerate().take(self.order[q].edges.len()) {
            let le = self.order[q].edges[i];
            let (from, to) = if edge.reversed {
                (start, end)
            } else {
                (end, start)
            };
            if self.is_inside(le.a, le.e, true) {
                self.set_side(le.a, le.e, true, from);
            }
            if self.is_inside(le.b, le.e, false) {
                self.set_side(le.b, le.e, false, to);
            }
        }
    }

    /// Lays out a level and sizes the box of its group around it.
    fn fit_level(&mut self, q: usize) {
        let (id, dir) = (self.order[q].id, self.order[q].dir);
        let built = self.build(q, true);
        let (lnodes, ledges, size) = self.lay_out(q, built.lnodes, built.ledges);
        let (content_w, content_h) = if dir.is_vertical() {
            (size.width, size.height)
        } else {
            (size.height, size.width)
        };
        let around = id.map_or_else(CNode::default, |group| self.nodes[group].clone());
        let box_w = max(content_w + 2.0 * around.pad_x, around.min_w);
        let box_h = content_h + around.pad_top + around.pad_bottom;
        let mut fit = Fit {
            dir,
            size,
            off_x: (box_w - content_w) / 2.0,
            off_y: around.pad_top,
            box_w,
            box_h,
        };
        self.settle(q, &fit, &lnodes, &ledges, &built.dummies);
        if let Some((title, _)) = around.title {
            // The lines that enter by the top go through the band of the
            // title.
            let ports = self.order[q].ports.iter();
            let lines = ports.filter(|port| port.side == Side::Top);
            let lines: Vec<f64> = lines.map(|port| port.px).collect();
            let content = (fit.off_x, fit.off_x + content_w);
            if let Some((left, right)) = titles::widened(title, &lines, content, fit.box_w) {
                fit.off_x -= left;
                fit.box_w = right - left;
                self.settle(q, &fit, &lnodes, &ledges, &built.dummies);
            }
        }
        match id {
            Some(group) => {
                self.nodes[group].w = fit.box_w;
                self.nodes[group].h = fit.box_h;
            }
            None => {
                self.total = CompoundResult {
                    width: fit.box_w,
                    height: fit.box_h,
                }
            }
        }
    }

    /// Puts what a level holds, its edges and its ports in the box of its
    /// group.
    fn settle(
        &mut self,
        q: usize,
        fit: &Fit,
        lnodes: &[LNode],
        ledges: &[LEdge],
        dummies: &[Option<usize>],
    ) {
        self.place_items(q, fit, lnodes);
        for i in 0..self.order[q].edges.len() {
            let ei = self.order[q].edges[i].e;
            let route = fit.route(&ledges[i].points);
            self.order[q].routes.insert(ei, route);
            let e = &mut self.edges[ei];
            e.back = ledges[i].reversed;
            if e.label_w > 0.0 {
                (e.label_x, e.label_y) = fit.place(ledges[i].label_x, ledges[i].label_y);
            }
        }
        // The edges of the ports follow those of the level.
        let mut ledges = ledges[self.order[q].edges.len()..].iter();
        for (i, dummy) in dummies.iter().enumerate() {
            let laid = dummy.and_then(|_| ledges.next());
            let port = &self.order[q].ports[i];
            if let Some(edge) = laid.filter(|_| self.is_own(&self.order[q], port)) {
                let e = &mut self.edges[port.e];
                (e.label_x, e.label_y) = fit.place(edge.label_x, edge.label_y);
            }
            let (px, py, route) = match laid {
                Some(edge) => self.ranked_port(q, i, fit, &edge.points),
                None => self.straight_port(q, i, fit),
            };
            let port = &mut self.order[q].ports[i];
            (port.px, port.py, port.route) = (px, py, route);
        }
    }

    fn place_items(&mut self, q: usize, fit: &Fit, lnodes: &[LNode]) {
        for (&item, ln) in self.order[q].items.iter().zip(lnodes) {
            let node = &mut self.nodes[item];
            (node.x, node.y) = fit.place(ln.x, ln.y);
        }
    }

    /// A port that the flow goes through: the way that the layout found,
    /// up to the border.
    fn ranked_port(&self, q: usize, i: usize, fit: &Fit, points: &[f64]) -> (f64, f64, Vec<Stop>) {
        let port = &self.order[q].ports[i];
        let mut route = fit.route(points);
        let at = if port.out { route.len() - 1 } else { 0 };
        let (x, y) = fit.border(port.side, route[at].x, route[at].y);
        let level = route[at].level;
        route.insert(if port.out { at + 1 } else { 0 }, Stop { x, y, level });
        (x, y, route)
    }

    /// A port on another side: straight from what it leads to, to the
    /// border.
    fn straight_port(&self, q: usize, i: usize, fit: &Fit) -> (f64, f64, Vec<Stop>) {
        let port = &self.order[q].ports[i];
        let item = &self.nodes[port.inner];
        let (x, y) = if self.is_inside(port.inner, port.e, port.out) {
            let inner = self.port(port.inner, port.e, port.out);
            (
                item.x + (inner.px - item.w / 2.0),
                item.y + (inner.py - item.h / 2.0),
            )
        } else {
            match port.side {
                Side::Top => (item.x, item.y - item.h / 2.0),
                Side::Bottom => (item.x, item.y + item.h / 2.0),
                Side::Left => (item.x - item.w / 2.0, item.y),
                Side::Right => (item.x + item.w / 2.0, item.y),
            }
        };
        let (bx, by) = fit.border(port.side, x, y);
        let level = matches!(port.side, Side::Left | Side::Right);
        let mut route = vec![
            Stop { x, y, level },
            Stop {
                x: bx,
                y: by,
                level,
            },
        ];
        if !port.out {
            route.reverse();
        }
        (bx, by, route)
    }

    /// Moves what a level holds to where its box is.
    fn move_level(&mut self, q: usize) {
        let (ox, oy) = (self.order[q].x, self.order[q].y);
        for i in 0..self.order[q].items.len() {
            let item = self.order[q].items[i];
            let node = &mut self.nodes[item];
            node.x += ox;
            node.y += oy;
            if node.is_group {
                let (x, y) = (node.x - node.w / 2.0, node.y - node.h / 2.0);
                let level = &mut self.order[self.level_of[item]];
                (level.x, level.y) = (x, y);
            }
        }
    }

    /// The levels that an edge goes through from an item up to the level
    /// it runs in, the nearest first.
    fn levels_up_to(&self, level: &Level, mut item: usize) -> Vec<&Level> {
        let mut up = Vec::new();
        while let Some(group) = self.nodes[item]
            .parent
            .filter(|_| self.nodes[item].parent != level.id)
        {
            up.push(&self.order[self.level_of[group]]);
            item = group;
        }
        up
    }

    /// Joins the parts of an edge of a level: out of the groups around its
    /// source, across the level, and into those around its target. An edge
    /// between a group and something it holds has no part in the level
    /// itself. `labels` is the level that has its label.
    fn join_route(&mut self, q: usize, ei: usize, labels: usize) {
        let level = &self.order[q];
        let (src, dst) = (self.edges[ei].src, self.edges[ei].dst);
        let mut route = Vec::new();
        for lv in self.levels_up_to(level, src) {
            let port = &lv.ports[lv.port_of[&(ei, true)]];
            append(&mut route, &port.route, lv.x, lv.y);
        }
        if let Some(across) = level.routes.get(&ei) {
            append(&mut route, across, level.x, level.y);
        }
        for lv in self.levels_up_to(level, dst).into_iter().rev() {
            let port = &lv.ports[lv.port_of[&(ei, false)]];
            append(&mut route, &port.route, lv.x, lv.y);
        }
        let (x, y) = (self.order[labels].x, self.order[labels].y);
        let e = &mut self.edges[ei];
        e.route = route;
        if e.label_w > 0.0 {
            e.label_x += x;
            e.label_y += y;
        }
    }

    /// Reads where the edges go after the ports on the side each group is
    /// left by. Says whether two ports of a group are the wrong way round.
    pub(super) fn hint_ports(&mut self) -> bool {
        let mut crossed = false;
        for level in &mut self.order {
            let Some(group) = level.id else { continue };
            let around = &self.nodes[group];
            let vertical = level.dir.is_vertical();
            let across = |stop: &Stop| if vertical { stop.x } else { stop.y };
            let left = if vertical {
                around.x - around.w / 2.0
            } else {
                around.y - around.h / 2.0
            };
            let mut seen: Vec<(f64, f64)> = Vec::new();
            for port in level.ports.iter_mut().filter(|p| p.side == level.dir.end()) {
                let route = &self.edges[port.e].route;
                let (x, y) = (level.x + port.px, level.y + port.py);
                let here = |stop: &Stop| stop.is_at(x, y);
                // The edge can have two points at the port. It goes on from
                // the one that is further.
                let turn = if port.out {
                    route.iter().rposition(here).and_then(|at| {
                        let from = across(&route[at]);
                        route[at + 1..]
                            .iter()
                            .find(|s| (across(s) - from).abs() >= IN_LINE)
                    })
                } else {
                    route.iter().position(here).and_then(|at| {
                        let from = across(&route[at]);
                        route[..at]
                            .iter()
                            .rev()
                            .find(|s| (across(s) - from).abs() >= IN_LINE)
                    })
                };
                if let Some(turn) = turn {
                    port.hint = across(turn) - left;
                    seen.push((if vertical { port.px } else { port.py }, port.hint));
                }
            }
            seen.sort_by(|p, q| by(p.0 - q.0));
            crossed |= seen.windows(2).any(|pair| pair[0].1 > pair[1].1);
        }
        crossed
    }
}
