//! The lines that use the sides of the boxes: the loops, the lines that
//! go back against the flow, and those that leave a decision.
//!
//! Such a line is held beside its box. It leaves the side, runs level to
//! where it is held, and goes on along the flow from there. The box is
//! laid out with that much more room, so no other box is in the way. The
//! words here are those of a flow that goes down: in the other
//! directions, the sides are the top and the bottom.

use super::flat::{Hand, IN_LINE};
use super::groups::{CEdge, CNode, Stop};
use super::math::{max, min};
use super::{
    across, dir_around, Graph, Laid, CORNER, GROUP_PAD, LABEL_GAP, LABEL_RISE, LEAST_PITCH,
};

/// How far from its box a line is held, and the room between two of them.
const RUN: f64 = 24.0;
const LANE: f64 = 12.0;
/// How far a loop goes from its box.
const LOOP: f64 = 28.0;
/// The room between two lines that meet a side.
const PITCH: f64 = 16.0;

/// Which lines use the sides, besides the loops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Uses {
    decisions: bool,
    back: bool,
}

impl Uses {
    pub(super) const ALL: Uses = Uses {
        decisions: true,
        back: true,
    };
    pub(super) const DECISIONS: Uses = Uses {
        decisions: true,
        back: false,
    };
    pub(super) const BACK: Uses = Uses {
        decisions: false,
        back: true,
    };
}

/// An end of a line beside its box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Hold {
    pub(super) hand: Hand,
    /// How far from the side the line is held.
    out: f64,
    /// Where it meets the side, along the flow from the middle of the box.
    at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Loop {
    hand: Hand,
    out: f64,
    /// Where it leaves the side and where it comes back.
    at: (f64, f64),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Plan {
    /// The two ends of each line, the source first.
    pub(super) ends: Vec<[Option<Hold>; 2]>,
    loops: Vec<Option<Loop>>,
    around: Vec<(f64, f64)>,
    /// The room a box needs before it and after it along the flow, for the
    /// label of a loop that is longer than the box.
    ahead: Vec<f64>,
}

/// What uses one side of a box.
#[derive(Clone, Default)]
struct Side {
    /// The lines that go on against the flow, and along it, each with how
    /// far it goes from the box: the furthest is held outside the others.
    up: Vec<(f64, usize, usize)>,
    down: Vec<(f64, usize, usize)>,
    loops: Vec<usize>,
}

impl Side {
    /// The places along the side that are used.
    fn places(&self) -> usize {
        self.up.len() + self.down.len() + 2 * self.loops.len()
    }
}

/// An item as the plan sees it: across the flow, its middle and half its
/// size, then its middle along the flow, its size along it, how much of
/// its sides lines can meet, and whether its sides are points.
#[derive(Clone, Copy)]
struct Seen {
    vertical: bool,
    flow: f64,
    middle: f64,
    half: f64,
    along: f64,
    length: f64,
    room: f64,
    tip: bool,
}

struct Planner<'a> {
    graph: &'a Graph,
    seen: Vec<Seen>,
    /// The left side and the right side of each item.
    sides: Vec<[Side; 2]>,
    ends: Vec<[Option<Hand>; 2]>,
}

fn slot(hand: Hand) -> usize {
    usize::from(hand == Hand::Right)
}

fn sign(hand: Hand) -> f64 {
    match hand {
        Hand::Left => -1.0,
        Hand::Right => 1.0,
    }
}

fn other(hand: Hand) -> Hand {
    match hand {
        Hand::Left => Hand::Right,
        Hand::Right => Hand::Left,
    }
}

impl Plan {
    /// Chooses the lines that use the sides of the boxes, from where they
    /// went in a layout. Without one, only the loops do.
    pub(super) fn new(graph: &Graph, nodes: &[CNode], laid: Option<(&[CEdge], Uses)>) -> Plan {
        let seen = (0..nodes.len())
            .map(|i| {
                let (vertical, middle, side) = across(nodes, graph.dir, i);
                let node = &nodes[i];
                let (along, mut length) = if vertical {
                    (node.y, node.h)
                } else {
                    (node.x, node.w)
                };
                if node.is_group {
                    // Before the first layout, a group has the size of its
                    // title.
                    length = max(
                        length,
                        if vertical {
                            2.0 * GROUP_PAD
                        } else {
                            node.min_w
                        },
                    );
                }
                let tip = graph.boxes.get(i).is_some_and(|b| b.decision);
                let back = matches!(
                    dir_around(nodes, graph.dir, i),
                    super::Dir::BT | super::Dir::RL
                );
                Seen {
                    vertical,
                    flow: if back { -1.0 } else { 1.0 },
                    middle,
                    half: side / 2.0,
                    along,
                    length,
                    room: if tip {
                        length / 2.0
                    } else {
                        length - 2.0 * CORNER
                    },
                    tip,
                }
            })
            .collect();
        let mut planner = Planner {
            graph,
            seen,
            sides: vec![Default::default(); nodes.len()],
            ends: vec![[None; 2]; graph.lines.len()],
        };
        let index = |item: super::Item| match item {
            super::Item::Box(i) => i,
            super::Item::Group(g) => graph.boxes.len() + g,
        };
        let own = graph
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.from == line.to);
        let (tips, others): (Vec<_>, Vec<_>) = own
            .map(|(e, line)| (e, index(line.from)))
            .partition(|&(_, i)| planner.seen[i].tip);
        // The side of a decision is a point, and a loop needs one alone.
        for (e, i) in tips {
            planner.add_loop(e, i);
        }
        if let Some((edges, uses)) = laid {
            if uses.back {
                planner.add_back(edges);
            }
            if uses.decisions {
                planner.add_decisions(edges);
            }
        }
        for (e, i) in others {
            planner.add_loop(e, i);
        }
        planner.plan()
    }

    pub(super) fn is_plain(&self) -> bool {
        self.ends.iter().all(|ends| *ends == [None; 2])
    }

    /// Gives the layout the lines that are held and the room around the
    /// boxes.
    pub(super) fn apply(&self, nodes: &mut [CNode], edges: &mut [CEdge]) {
        for (i, node) in nodes.iter_mut().enumerate() {
            node.around = self.around[i];
            node.ahead = self.ahead[i];
        }
        for (e, [src, dst]) in edges.iter_mut().zip(&self.ends) {
            let past = |hold: &Hold| sign(hold.hand) * hold.out;
            e.src_past = src.as_ref().map(past);
            e.dst_past = dst.as_ref().map(past);
            e.hand = src.or(*dst).map(|hold| hold.hand);
        }
    }

    /// Draws what the layout leaves to the caller: the loops, and the part
    /// of a line between the side of its box and where it was held.
    pub(super) fn draw(&self, root: super::Dir, laid: &mut Laid) {
        for (i, e) in laid.edges.iter_mut().enumerate() {
            if let Some(own) = self.loops[i] {
                draw_loop(e, &laid.nodes, root, own);
                continue;
            }
            if e.route.is_empty() {
                continue;
            }
            for (end, item) in [(0, e.src), (e.route.len() - 1, e.dst)] {
                if self.ahead[item] > 0.0 {
                    reach_box(&mut e.route[end], &laid.nodes, root, item);
                }
            }
            let [src, dst] = self.ends[i];
            if let Some(hold) = src {
                lead(&mut e.route, &laid.nodes, root, e.src, hold);
            }
            if let Some(hold) = dst {
                e.route.reverse();
                lead(&mut e.route, &laid.nodes, root, e.dst, hold);
                e.route.reverse();
                // A point has the way the line runs into it, which is the way
                // out of it when the route is read backwards.
                for k in 1..e.route.len() {
                    let (a, b) = (e.route[k - 1], e.route[k]);
                    if a.x == b.x || a.y == b.y {
                        e.route[k].level = a.y == b.y;
                    }
                }
            }
        }
    }
}

/// A point by its places across the flow and along it.
fn stop(vertical: bool, across: f64, along: f64, level: bool) -> Stop {
    if vertical {
        Stop {
            x: across,
            y: along,
            level,
        }
    } else {
        Stop {
            x: along,
            y: across,
            level: !level,
        }
    }
}

/// Brings the end of a line over the room that is before or after a box.
fn reach_box(end: &mut Stop, nodes: &[CNode], root: super::Dir, i: usize) {
    let node = &nodes[i];
    if across(nodes, root, i).0 {
        end.y = node.y + (end.y - node.y).signum() * node.h / 2.0;
    } else {
        end.x = node.x + (end.x - node.x).signum() * node.w / 2.0;
    }
}

/// Adds the way from the side of an item to the start of a route.
fn lead(route: &mut Vec<Stop>, nodes: &[CNode], root: super::Dir, i: usize, hold: Hold) {
    let Some(first) = route.first().copied() else {
        return;
    };
    let (vertical, middle, side) = across(nodes, root, i);
    let node = &nodes[i];
    let (along, held) = if vertical {
        (node.y, first.x)
    } else {
        (node.x, first.y)
    };
    let y = along + hold.at;
    let x = middle + sign(hold.hand) * side / 2.0;
    let way = [stop(vertical, x, y, true), stop(vertical, held, y, true)];
    // The route starts at the end of the box. When it goes straight on from
    // there, that point is on the line already.
    let goes_on = route.get(1).is_some_and(|next| {
        let across = |s: &Stop| if vertical { s.x } else { s.y };
        (across(next) - held).abs() < 1e-9
    });
    route.splice(0..usize::from(goes_on), way);
}

fn draw_loop(e: &mut CEdge, nodes: &[CNode], root: super::Dir, own: Loop) {
    let (vertical, middle, side) = across(nodes, root, e.src);
    let node = &nodes[e.src];
    let along = if vertical { node.y } else { node.x };
    let out = sign(own.hand);
    let near = middle + out * side / 2.0;
    let far = near + out * own.out;
    let (from, to) = (along + own.at.0, along + own.at.1);
    e.route = vec![
        stop(vertical, near, from, true),
        stop(vertical, far, from, true),
        stop(vertical, far, to, false),
        stop(vertical, near, to, true),
    ];
    let size = if vertical { e.label_w } else { e.label_h };
    let label = stop(vertical, far + out * size / 2.0, (from + to) / 2.0, true);
    (e.label_x, e.label_y) = (label.x, label.y);
}

impl Planner<'_> {
    fn index(&self, item: super::Item) -> usize {
        match item {
            super::Item::Box(i) => i,
            super::Item::Group(g) => self.graph.boxes.len() + g,
        }
    }

    /// Whether a side has no room for more lines.
    fn is_full(&self, i: usize, hand: Hand, more: usize) -> bool {
        let used = self.sides[i][slot(hand)].places();
        let seen = &self.seen[i];
        if seen.tip {
            return used > 0;
        }
        (used + more - 1) as f64 * LEAST_PITCH > seen.room
    }

    /// How far a loop goes from its box with its label.
    fn reach(&self, e: usize, i: usize) -> f64 {
        let (w, h) = self.graph.lines[e].label.unwrap_or_default();
        let label = if self.seen[i].vertical {
            w + 2.0 * LABEL_GAP
        } else {
            h + 2.0 * LABEL_RISE
        };
        LOOP + if w > 0.0 { label } else { 0.0 }
    }

    /// The size of the label of a loop along the side of its box.
    fn label_along(&self, e: usize, i: usize) -> f64 {
        let (w, h) = self.graph.lines[e].label.unwrap_or_default();
        if self.seen[i].vertical {
            h
        } else {
            w
        }
    }

    /// Puts a loop on the side with the most room left, the right one
    /// first. A loop is beside its box even when there is no room for
    /// it: the lines of that side then go back to the other ends.
    fn add_loop(&mut self, e: usize, i: usize) {
        let [left, right] = &self.sides[i];
        let hand = if left.places() < right.places() {
            Hand::Left
        } else {
            Hand::Right
        };
        let label = self.label_along(e, i);
        let used = self.sides[i][slot(hand)].places();
        let pitch = min(PITCH, self.seen[i].room / (used + 1) as f64);
        // The nearest line is a pitch from the loop, whose middle is half a
        // pitch from its end.
        let covers = used > 0 && label / 2.0 + LABEL_RISE > 1.5 * pitch;
        if self.is_full(i, hand, 2) || covers {
            let side = &mut self.sides[i][slot(hand)];
            for (_, line, end) in side.up.drain(..).chain(side.down.drain(..)) {
                self.ends[line][end] = None;
            }
        }
        self.sides[i][slot(hand)].loops.push(e);
    }

    /// The lines that go back against the flow. Between two boxes with
    /// lines both ways, they stay side by side, unless one is a decision.
    fn add_back(&mut self, edges: &[CEdge]) {
        let mut forward: Vec<(usize, usize)> = edges
            .iter()
            .filter(|e| !e.back)
            .map(|e| (e.src, e.dst))
            .collect();
        forward.sort_unstable();
        for (e, edge) in edges.iter().enumerate() {
            let (src, dst) = (edge.src, edge.dst);
            if !edge.back || src == dst || edge.route.len() < 2 {
                continue;
            }
            let tip = self.seen[src].tip || self.seen[dst].tip;
            if !tip && forward.binary_search(&(dst, src)).is_ok() {
                continue;
            }
            let (a, b) = (self.seen[src], self.seen[dst]);
            if a.vertical != b.vertical {
                continue;
            }
            let middle = self.middle_of(edge, a.vertical);
            let beside = |seen: &Seen| {
                if middle < seen.middle - IN_LINE {
                    Hand::Left
                } else {
                    Hand::Right
                }
            };
            let mut hands = [beside(&a), beside(&b)];
            // Two boxes that are one above the other have the line on the
            // same side.
            let apart = (a.middle - b.middle).abs() >= a.half + b.half;
            if !apart {
                let between = (a.middle + b.middle) / 2.0;
                let hand = if middle < between - IN_LINE {
                    Hand::Left
                } else {
                    Hand::Right
                };
                let taken = |hand| self.is_full(src, hand, 1) || self.is_full(dst, hand, 1);
                let hand = if taken(hand) && !taken(other(hand)) {
                    other(hand)
                } else {
                    hand
                };
                hands = [hand; 2];
            }
            let span = (a.along - b.along).abs();
            for (end, (i, hand)) in [src, dst].into_iter().zip(hands).enumerate() {
                if self.is_full(i, hand, 1) {
                    continue;
                }
                let seen = &self.seen[i];
                let reach = max(seen.half, sign(hand) * (middle - seen.middle)) + span * 1e-3;
                let side = &mut self.sides[i][slot(hand)];
                let list = if end == 0 {
                    &mut side.up
                } else {
                    &mut side.down
                };
                list.push((reach, e, end));
                self.ends[e][end] = Some(hand);
            }
        }
    }

    /// Where a line passes between its ends, across the flow.
    fn middle_of(&self, edge: &CEdge, vertical: bool) -> f64 {
        let (src, dst) = (&self.seen[edge.src], &self.seen[edge.dst]);
        let half = (src.along + dst.along) / 2.0;
        let place = |s: &Stop| if vertical { (s.x, s.y) } else { (s.y, s.x) };
        let crosses = |pair: &&[Stop]| {
            let (a, b) = (place(&pair[0]).1, place(&pair[1]).1);
            min(a, b) <= half && half <= max(a, b)
        };
        let pair = edge.route.windows(2).find(crosses);
        pair.map_or(src.middle, |pair| {
            (place(&pair[0]).0 + place(&pair[1]).0) / 2.0
        })
    }

    /// The lines that leave a decision. One goes on from the end of the
    /// box. Of two or more, the first and the last use the sides, but a
    /// line to the next box goes straight on when the other one goes
    /// further.
    fn add_decisions(&mut self, edges: &[CEdge]) {
        let mut leaving: Vec<Vec<(f64, usize)>> = vec![Vec::new(); self.seen.len()];
        for (e, edge) in edges.iter().enumerate() {
            let seen = &self.seen[edge.src];
            if seen.tip && !edge.back && edge.src != edge.dst && edge.route.len() > 1 {
                leaving[edge.src].push((self.heading(edge), e));
            }
        }
        for (i, mut list) in leaving.into_iter().enumerate() {
            if list.len() < 2 {
                continue;
            }
            list.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            if let [(_, a), (_, b)] = list[..] {
                let end = |e: usize, side: f64| {
                    let to = &self.seen[edges[e].dst];
                    to.along * to.flow + side * to.length / 2.0
                };
                if end(a, 1.0) < end(b, -1.0) {
                    list = vec![list[1]];
                } else if end(b, 1.0) < end(a, -1.0) {
                    list = vec![list[0]];
                }
            }
            let free = [Hand::Left, Hand::Right].map(|hand| !self.is_full(i, hand, 1));
            let (first, last) = (list[0], list[list.len() - 1]);
            let mut used = [(Hand::Left, free[0], first), (Hand::Right, free[1], last)];
            if list.len() == 1 {
                // The far line goes round on the side it is on.
                let right = first.0 >= self.seen[i].middle - IN_LINE;
                let right = if right {
                    free[1] || !free[0]
                } else {
                    !free[0] && free[1]
                };
                used[usize::from(!right)].1 = false;
            }
            // With one side free, the other line goes on from the end.
            for (hand, free, (to, e)) in used {
                if free {
                    let reach = sign(hand) * (to - self.seen[i].middle);
                    self.sides[i][slot(hand)].down.push((reach, e, 0));
                    self.ends[e][0] = Some(hand);
                }
            }
        }
    }

    /// Where a line goes after its source, across the flow: the end of its
    /// first run past the box.
    fn heading(&self, edge: &CEdge) -> f64 {
        let seen = &self.seen[edge.src];
        let place = |s: &Stop| {
            if seen.vertical {
                (s.x, s.y)
            } else {
                (s.y, s.x)
            }
        };
        let past = |s: &Stop| (place(s).1 - seen.along) * seen.flow > seen.length / 2.0 + IN_LINE;
        let run = edge
            .route
            .windows(2)
            .find(|pair| past(&pair[1]) && (place(&pair[1]).0 - place(&pair[0]).0).abs() > IN_LINE);
        let last = edge.route.last().map_or(seen.middle, |s| place(s).0);
        run.map_or(last, |pair| place(&pair[1]).0)
    }

    /// Gives each line its place on its side and how far it is held, from
    /// the first against the flow to the last along it: the lines that go
    /// back, the nearest first, the loops, one in another, and the lines
    /// that go on, the furthest first. In this order none crosses another.
    fn plan(mut self) -> Plan {
        let mut plan = Plan {
            ends: vec![[None; 2]; self.ends.len()],
            loops: vec![None; self.ends.len()],
            around: vec![(0.0, 0.0); self.seen.len()],
            ahead: vec![0.0; self.seen.len()],
        };
        for i in 0..self.seen.len() {
            for hand in [Hand::Left, Hand::Right] {
                let mut side = std::mem::take(&mut self.sides[i][slot(hand)]);
                if side.places() == 0 {
                    continue;
                }
                let order = |a: &(f64, usize, usize), b: &(f64, usize, usize)| {
                    a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))
                };
                // A label longer than the side would be cut by a loop around
                // it, so the longest one is on the outside.
                let label = |e: &usize| self.label_along(*e, i);
                side.loops.sort_by(|a, b| label(b).total_cmp(&label(a)));
                side.up.sort_by(order);
                side.down.sort_by(order);
                let room = self.place_side(i, hand, &side, &mut plan);
                let around = &mut plan.around[i];
                match hand {
                    Hand::Left => around.0 = room,
                    Hand::Right => around.1 = room,
                }
            }
        }
        plan
    }

    /// Places what is on one side of an item, and gives the room it takes.
    fn place_side(&self, i: usize, hand: Hand, side: &Side, plan: &mut Plan) -> f64 {
        let seen = &self.seen[i];
        let gaps = (side.places() - 1) as f64;
        let pitch = if gaps > 0.0 {
            max(0.0, min(PITCH, seen.room / gaps))
        } else {
            0.0
        };
        let mut next = 0.0;
        let mut place = || {
            let at = (next - gaps / 2.0) * pitch * seen.flow;
            next += 1.0;
            at
        };
        let mut reach = 0.0;
        for &e in &side.loops {
            reach += self.reach(e, i);
        }
        let held = |lane: usize| reach + RUN + lane as f64 * LANE;
        let mut end = 0.0;
        for (lane, &(_, e, which)) in side.up.iter().enumerate() {
            let out = held(lane);
            plan.ends[e][which] = Some(Hold {
                hand,
                out,
                at: place(),
            });
            end = max(end, out);
        }
        let starts: Vec<f64> = side.loops.iter().map(|_| place()).collect();
        let mut ends: Vec<f64> = side.loops.iter().map(|_| place()).collect();
        ends.reverse();
        // The last loop is the one inside the others. Its label can be wider
        // than it, and the loops around it go around the label where the
        // side is long enough.
        let mut out = 0.0;
        let mut inside = 0.0;
        for (k, &e) in side.loops.iter().enumerate().rev() {
            let label = self.label_along(e, i);
            plan.ahead[i] = max(plan.ahead[i], (label - seen.length) / 2.0);
            let wide = max(
                (starts[k] - ends[k]).abs() / 2.0,
                min(inside, seen.room / 2.0),
            );
            let middle = (starts[k] + ends[k]) / 2.0;
            let at = (middle - wide * seen.flow, middle + wide * seen.flow);
            inside = max(inside, label / 2.0 + LABEL_GAP);
            plan.loops[e] = Some(Loop {
                hand,
                out: out + LOOP,
                at,
            });
            out += self.reach(e, i);
        }
        for (lane, &(_, e, which)) in side.down.iter().enumerate().rev() {
            let out = held(lane);
            plan.ends[e][which] = Some(Hold {
                hand,
                out,
                at: place(),
            });
            end = max(end, out);
        }
        max(end + CORNER, reach)
    }
}
