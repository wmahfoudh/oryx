//! Straightens the lines once everything has its place.
//!
//! The steps before place a line rank by rank. Two things are left that
//! only the whole drawing can settle: a small step between two long legs,
//! and a line held beside its box that could go out to where it turns
//! next. In both cases one leg moves in line with the leg after the next
//! one, and the line has two turns less.

use super::flat::IN_LINE;
use super::groups::{CEdge, CNode, Stop};
use super::math::{max, min};
use super::{titles, Laid, Line, LEAST_PITCH};

/// How far an end moves along its side to remove a step. Further, it
/// would be too far from the middle of the side.
const STEP: f64 = 16.0;
/// The same on the border of a group, which is longer than a box.
const GROUP_STEP: f64 = 48.0;
/// The least run of a line out of a side before it turns.
const LEAST_RUN: f64 = 16.0;
/// The room between a leg that moves and a box, or a label.
const BOX_CLEAR: f64 = 12.0;
const LABEL_CLEAR: f64 = 4.0;
/// Two points nearer than this are at one place.
const SAME: f64 = 1e-6;
/// How many times the lines are gone over.
const PASSES: usize = 3;
/// The legs up to which the steps are removed. The webs of 100 lines
/// that were tried have 1,400 at most. In one with more than this nobody
/// follows a line, and its steps take seconds to remove.
const MAX_LEGS: usize = 4000;

/// A leg of a line, or a box: from its top left to its bottom right.
#[derive(Clone, Copy, Debug)]
struct Rect {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Rect {
    fn around(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect {
            left: x - w / 2.0,
            top: y - h / 2.0,
            right: x + w / 2.0,
            bottom: y + h / 2.0,
        }
    }

    fn leg(a: &Stop, b: &Stop) -> Rect {
        Rect {
            left: min(a.x, b.x),
            top: min(a.y, b.y),
            right: max(a.x, b.x),
            bottom: max(a.y, b.y),
        }
    }

    /// The rectangle around some others. Around none, it meets nothing.
    fn all<'a>(rects: impl IntoIterator<Item = &'a Rect>) -> Rect {
        let none = Rect {
            left: f64::INFINITY,
            top: f64::INFINITY,
            right: f64::NEG_INFINITY,
            bottom: f64::NEG_INFINITY,
        };
        rects.into_iter().fold(none, |all, rect| Rect {
            left: min(all.left, rect.left),
            top: min(all.top, rect.top),
            right: max(all.right, rect.right),
            bottom: max(all.bottom, rect.bottom),
        })
    }

    fn meets(&self, other: &Rect, room: f64) -> bool {
        self.left < other.right + room
            && other.left < self.right + room
            && self.top < other.bottom + room
            && other.top < self.bottom + room
    }

    fn has(&self, other: &Rect) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }

    /// Whether a label of this room is beside a leg, with its middle in
    /// front of it.
    fn is_beside(&self, leg: &Rect) -> bool {
        let near = |a: f64, b: f64| (a - b).abs() <= 2.0 * IN_LINE;
        let (x, y) = (
            (self.left + self.right) / 2.0,
            (self.top + self.bottom) / 2.0,
        );
        if leg.is_upright() {
            let touches = near(self.left, leg.left) || near(self.right, leg.left);
            touches && leg.top <= y && y <= leg.bottom
        } else {
            let touches = near(self.top, leg.top) || near(self.bottom, leg.top);
            touches && leg.left <= x && x <= leg.right
        }
    }

    fn is_upright(&self) -> bool {
        self.right - self.left < SAME
    }

    /// From its left to its right, or from its top to its bottom.
    fn extent(&self, across: bool) -> (f64, f64) {
        if across {
            (self.left, self.right)
        } else {
            (self.top, self.bottom)
        }
    }
}

fn is_upright(a: &Stop, b: &Stop) -> bool {
    (a.x - b.x).abs() < SAME
}

fn is_level(a: &Stop, b: &Stop) -> bool {
    (a.y - b.y).abs() < SAME
}

fn length(a: &Stop, b: &Stop) -> f64 {
    (a.x - b.x).abs() + (a.y - b.y).abs()
}

/// Removes the points that are there twice and those in the middle of a
/// leg. The layout counts two points as in line when they are less than
/// half a unit apart: they are brought in line here.
fn tidy(route: &mut Vec<Stop>) {
    let mut out: Vec<Stop> = Vec::with_capacity(route.len());
    for k in 1..route.len() {
        let (a, b) = (route[k - 1], &mut route[k]);
        let (dx, dy) = ((a.x - b.x).abs(), (a.y - b.y).abs());
        if dx <= IN_LINE && dx < dy {
            b.x = a.x;
        } else if dy <= IN_LINE && dy < dx {
            b.y = a.y;
        }
    }
    for &point in route.iter() {
        if out.last().is_some_and(|last| length(last, &point) < SAME) {
            continue;
        }
        while let [.., a, b] = out[..] {
            let in_line = is_upright(&a, &b) && is_upright(&b, &point)
                || is_level(&a, &b) && is_level(&b, &point);
            if !in_line {
                break;
            }
            out.pop();
        }
        out.push(point);
    }
    for k in 1..out.len() {
        out[k].level = is_level(&out[k - 1], &out[k]);
    }
    if out.len() > 1 {
        out[0].level = out[1].level;
    }
    *route = out;
}

/// Moves the leg before leg `k` in line with the leg after it, which takes
/// leg `k` away.
fn merge(route: &[Stop], k: usize) -> Vec<Stop> {
    let mut out = route[..k].to_vec();
    let to = route[k + 1];
    let moved = &mut out[k - 1];
    if is_upright(&route[k - 1], &route[k]) {
        moved.x = to.x;
    } else {
        moved.y = to.y;
    }
    out.extend_from_slice(&route[k + 2..]);
    out
}

/// A changed route, and how far its label moves.
struct Change {
    route: Vec<Stop>,
    label: (f64, f64),
}

impl CEdge {
    fn change(&mut self, change: Change) {
        self.route = change.route;
        self.label_x += change.label.0;
        self.label_y += change.label.1;
    }
}

/// A line as the others see it: its legs, the box of its label, and the
/// rectangle around them.
struct Seen {
    legs: Vec<Rect>,
    label: Option<Rect>,
    around: Rect,
}

impl Seen {
    fn of(e: &CEdge, line: &Line) -> Seen {
        let legs = e.route.windows(2).map(|p| Rect::leg(&p[0], &p[1]));
        let legs: Vec<Rect> = legs.collect();
        let label = line.label;
        let label = label.map(|(w, h)| Rect::around(e.label_x, e.label_y, w, h));
        let around = Rect::all(legs.iter().chain(&label));
        Seen {
            legs,
            label,
            around,
        }
    }

    /// Whether something of the line can touch what is in a rectangle.
    fn is_near(&self, area: &Rect) -> bool {
        self.around.meets(area, max(LEAST_PITCH, LABEL_CLEAR))
    }
}

/// The legs of all the lines that go one way, the upright ones by their
/// place across and the level ones by their place down, each with its
/// line. A large graph has thousands of legs, and a leg is near a few.
struct Sorted {
    upright: bool,
    legs: Vec<(Rect, usize)>,
    /// How far a leg goes from its place: nothing, for a right angle.
    thick: f64,
}

impl Sorted {
    fn new(upright: bool, seen: &[Seen]) -> Sorted {
        let mut out = Sorted {
            upright,
            legs: Vec::new(),
            thick: 0.0,
        };
        for (line, seen) in seen.iter().enumerate() {
            out.extend(line, seen);
        }
        out.sort();
        out
    }

    fn extend(&mut self, line: usize, seen: &Seen) {
        let own = seen
            .legs
            .iter()
            .filter(|leg| leg.is_upright() == self.upright);
        for leg in own {
            let (from, to) = leg.extent(self.upright);
            self.thick = max(self.thick, to - from);
            self.legs.push((*leg, line));
        }
    }

    fn sort(&mut self) {
        let place = |leg: &(Rect, usize)| leg.0.extent(self.upright).0;
        self.legs.sort_by(|a, b| place(a).total_cmp(&place(b)));
    }

    /// Takes the legs of a line that changed.
    fn replace(&mut self, line: usize, seen: &Seen) {
        self.legs.retain(|leg| leg.1 != line);
        self.extend(line, seen);
        self.sort();
    }

    /// The legs that meet a rectangle with some room, but those of a line.
    fn meeting<'a>(
        &'a self,
        area: &'a Rect,
        room: f64,
        but: usize,
    ) -> impl Iterator<Item = &'a Rect> + 'a {
        let (from, to) = area.extent(self.upright);
        let place = |leg: &(Rect, usize)| leg.0.extent(self.upright).0;
        let first = self
            .legs
            .partition_point(|leg| place(leg) < from - room - self.thick);
        self.legs[first..]
            .iter()
            .take_while(move |leg| place(leg) <= to + room)
            .filter(move |(leg, line)| *line != but && leg.meets(area, room))
            .map(|(leg, _)| leg)
    }
}

/// All the lines as they are while they are gone over.
struct Others {
    lines: Vec<Seen>,
    uprights: Sorted,
    levels: Sorted,
}

impl Others {
    fn of(laid: &Laid, lines: &[Line]) -> Others {
        let lines = laid.edges.iter().zip(lines);
        let lines: Vec<Seen> = lines.map(|(e, line)| Seen::of(e, line)).collect();
        Others {
            uprights: Sorted::new(true, &lines),
            levels: Sorted::new(false, &lines),
            lines,
        }
    }

    fn change(&mut self, line: usize, seen: Seen) {
        self.uprights.replace(line, &seen);
        self.levels.replace(line, &seen);
        self.lines[line] = seen;
    }

    /// The legs that go as a leg does, or those that go across it.
    fn legs(&self, upright: bool) -> &Sorted {
        if upright {
            &self.uprights
        } else {
            &self.levels
        }
    }
}

/// The line a change is tried on.
struct Tried<'a> {
    laid: &'a Laid,
    others: &'a Others,
    line: usize,
    /// The groups around its two ends: it goes through their borders.
    around: Vec<usize>,
}

impl<'a> Tried<'a> {
    fn new(laid: &'a Laid, others: &'a Others, line: usize) -> Tried<'a> {
        let e = &laid.edges[line];
        let mut around = vec![e.src, e.dst];
        for end in [e.src, e.dst] {
            let mut at = laid.nodes[end].parent;
            while let Some(group) = at.filter(|group| !around.contains(group)) {
                around.push(group);
                at = laid.nodes[group].parent;
            }
        }
        Tried {
            laid,
            others,
            line,
            around,
        }
    }

    /// Whether the legs of a changed route are clear of the boxes, the
    /// labels and the other lines. `was` has the legs they replace, and
    /// `more` is how many more crossings are accepted.
    /// `label` is how far the label of the line moves with them.
    fn is_clear(&self, legs: &[Rect], was: &[Rect], label: (f64, f64), more: usize) -> bool {
        // One test with the rectangle around the legs passes over what is
        // far from all of them, a box, a line or a leg.
        let area = Rect::all(legs);
        let touched = self.laid.nodes.iter().enumerate().any(|(i, node)| {
            let rect = Rect::around(node.x, node.y, node.w, node.h);
            area.meets(&rect, BOX_CLEAR)
                && legs.iter().any(|leg| leg.meets(&rect, BOX_CLEAR))
                && !self.around.contains(&i)
        });
        if touched {
            return false;
        }
        let e = &self.laid.edges[self.line];
        for end in [e.src, e.dst] {
            let node = &self.laid.nodes[end];
            let rect = Rect::around(node.x, node.y, node.w, node.h);
            if !node.is_group && legs.iter().any(|leg| leg.meets(&rect, -SAME)) {
                return false;
            }
        }
        let own = Rect::around(
            e.label_x + label.0,
            e.label_y + label.1,
            e.label_w,
            e.label_h,
        );
        let moved = e.label_w > 0.0 && label != (0.0, 0.0);
        if moved {
            let before = Rect::around(e.label_x, e.label_y, e.label_w, e.label_h);
            let clear = self.laid.nodes.iter().enumerate().all(|(i, node)| {
                let rect = Rect::around(node.x, node.y, node.w, node.h);
                if node.is_group && self.around.contains(&i) {
                    !rect.has(&before) || rect.has(&own)
                } else {
                    !own.meets(&rect, 0.0)
                }
            });
            if !clear {
                return false;
            }
        }
        // The room of a label reaches to its line.
        let has_label = self.others.lines[self.line].label.is_some();
        if has_label && legs.iter().any(|leg| leg.meets(&own, -2.0 * IN_LINE)) {
            return false;
        }
        let own = moved.then_some(own);
        let area = Rect::all(legs.iter().chain(&own));
        let lines = self.others.lines.iter().enumerate();
        let mut near = lines.filter(|(i, other)| *i != self.line && other.is_near(&area));
        let covers = |rect: &Rect| {
            own.is_some_and(|own| own.meets(rect, 0.0))
                || legs.iter().any(|leg| leg.meets(rect, LABEL_CLEAR))
        };
        if near.any(|(_, other)| other.label.as_ref().is_some_and(covers)) {
            return false;
        }
        let count = |rect: &Rect, upright: bool, room: f64| {
            let legs = self.others.legs(upright);
            legs.meeting(rect, room, self.line).count()
        };
        if own.is_some_and(|own| count(&own, true, 0.0) + count(&own, false, 0.0) > 0) {
            return false;
        }
        let beside = |leg: &Rect| {
            let legs = self.others.legs(leg.is_upright());
            let mut beside = legs.meeting(leg, LEAST_PITCH - SAME, self.line);
            beside.next().is_some()
        };
        if legs.iter().any(beside) {
            return false;
        }
        let crossed = |legs: &[Rect]| -> usize {
            let crossed = legs.iter().map(|leg| count(leg, !leg.is_upright(), 0.0));
            crossed.sum()
        };
        crossed(legs) <= crossed(was) + more
    }

    /// Whether the title of each group still has a place beside the lines
    /// when the line has this route. A title moves along its band, so a
    /// line can go through the band.
    fn leaves_titles(&self, route: &[Stop]) -> bool {
        let legs = route.windows(2).map(|leg| Rect::leg(&leg[0], &leg[1]));
        let legs: Vec<Rect> = legs.collect();
        let area = Rect::all(&legs);
        self.laid.nodes.iter().all(|group| {
            let Some([left, top, right, bottom]) = titles::band(group) else {
                return true;
            };
            let band = Rect {
                left,
                top,
                right,
                bottom,
            };
            if !area.meets(&band, 0.0) || !legs.iter().any(|leg| leg.meets(&band, 0.0)) {
                return true;
            }
            let own = legs.iter().filter(|leg| leg.meets(&band, 0.0));
            let others = [&self.others.uprights, &self.others.levels];
            let others = others.map(|legs| legs.meeting(&band, 0.0, self.line));
            let all = own.chain(others.into_iter().flatten());
            let all: Vec<(f64, f64)> = all.map(|leg| (leg.left, leg.right)).collect();
            titles::fits(group, &all)
        })
    }

    /// Whether an end of the line can move along its side to a point.
    fn end_fits(&self, item: usize, to: &Stop, upright: bool) -> bool {
        let node: &CNode = &self.laid.nodes[item];
        if !node.is_group && node.span <= 0.0 {
            return false;
        }
        let (off, side) = if upright {
            (to.x - node.x, node.w)
        } else {
            (to.y - node.y, node.h)
        };
        if off.abs() > side / 2.0 - node.clear_of(upright) {
            return false;
        }
        let beside = |(i, s): (usize, &Stop)| i != self.line && length(s, to) < LEAST_PITCH - SAME;
        let ends = self.laid.edges.iter().enumerate().flat_map(|(i, e)| {
            let first = e.route.first().filter(|_| e.src == item);
            let last = e.route.last().filter(|_| e.dst == item);
            first.into_iter().chain(last).map(move |s| (i, s))
        });
        !ends.into_iter().any(beside)
    }

    /// Whether the label of the line is beside a route when it has moved.
    fn has_label(&self, route: &[Stop], moved: (f64, f64)) -> bool {
        let e = &self.laid.edges[self.line];
        let (x, y) = (e.label_x + moved.0, e.label_y + moved.1);
        let words = Rect::around(x, y, e.label_w, e.label_h);
        let mut legs = route.windows(2).map(|leg| Rect::leg(&leg[0], &leg[1]));
        legs.any(|leg| words.is_beside(&leg))
    }

    /// The route with its first leg, from the item `from`, moved clear of a
    /// line that runs along it, if there is one and there is room. A line
    /// of one leg moves as a whole, and `to` is the item at its other end.
    fn apart(&self, route: &[Stop], from: usize, to: usize) -> Option<Change> {
        if route.len() < 2 {
            return None;
        }
        let upright = is_upright(&route[0], &route[1]);
        let leg = Rect::leg(&route[0], &route[1]);
        let at = |rect: &Rect| if upright { rect.left } else { rect.top };
        let near = |rect: &Rect| {
            rect.is_upright() == upright && rect.meets(&leg, LEAST_PITCH - 2.0 * IN_LINE)
        };
        let others = self.others.lines.iter().enumerate();
        let beside = others
            .filter(|(i, other)| *i != self.line && other.is_near(&leg))
            .flat_map(|(_, other)| &other.legs)
            .find(|rect| {
                // They run along each other, and do not only end near.
                let shared = if upright {
                    min(rect.bottom, leg.bottom) - max(rect.top, leg.top)
                } else {
                    min(rect.right, leg.right) - max(rect.left, leg.left)
                };
                near(rect) && shared > SAME
            })?;
        let e = &self.laid.edges[self.line];
        let words = Rect::around(e.label_x, e.label_y, e.label_w, e.label_h);
        let mut places = [at(beside) - LEAST_PITCH, at(beside) + LEAST_PITCH];
        places.sort_by(|a, b| (a - at(&leg)).abs().total_cmp(&(b - at(&leg)).abs()));
        places.into_iter().find_map(|place| {
            let mut out = route.to_vec();
            let step = place - at(&leg);
            for point in &mut out[..2] {
                if upright {
                    point.x = place;
                } else {
                    point.y = place;
                }
            }
            let carried = e.label_w > 0.0 && words.is_beside(&leg);
            let label = match (carried, upright) {
                (false, _) => (0.0, 0.0),
                (true, true) => (step, 0.0),
                (true, false) => (0.0, step),
            };
            let legs = |route: &[Stop]| {
                let pairs = route[..route.len().min(3)].windows(2);
                pairs
                    .map(|pair| Rect::leg(&pair[0], &pair[1]))
                    .collect::<Vec<_>>()
            };
            let fits = self.end_fits(from, &out[0], upright)
                && (out.len() > 2 || self.end_fits(to, &out[1], upright))
                && (e.label_w == 0.0 || self.has_label(&out, label))
                && self.is_clear(&legs(&out), &legs(route), label, 1)
                && self.leaves_titles(&out);
            fits.then_some(Change { route: out, label })
        })
    }

    /// The route with leg `k` taken away by moving the leg before it, if
    /// there is room. `from` is the item the route starts at.
    fn without(&self, route: &[Stop], k: usize, from: usize) -> Option<Change> {
        let out = merge(route, k);
        let e = &self.laid.edges[self.line];
        let leg = Rect::leg(&route[k - 1], &route[k]);
        let words = Rect::around(e.label_x, e.label_y, e.label_w, e.label_h);
        let mut label = (0.0, 0.0);
        if e.label_w > 0.0 {
            if words.is_beside(&leg) {
                label = (out[k - 1].x - route[k - 1].x, out[k - 1].y - route[k - 1].y);
            }
            if !self.has_label(&out, label) {
                return None;
            }
        }
        let upright = is_upright(&route[k - 1], &route[k]);
        if k == 1 {
            let step = length(&route[k], &route[k + 1]);
            let most = if self.laid.nodes[from].is_group {
                GROUP_STEP
            } else {
                STEP
            };
            if step > most || !self.end_fits(from, &out[0], upright) {
                return None;
            }
        } else {
            // The leg before the one that moved has another length, and it
            // goes the same way.
            let (a, b, c) = (&route[k - 2], &route[k - 1], &out[k - 1]);
            let ahead = (b.x - a.x) * (c.x - a.x) + (b.y - a.y) * (c.y - a.y) > 0.0;
            let least = if k == 2 { LEAST_RUN } else { LEAST_PITCH };
            if !ahead || length(a, c) < min(least, length(a, b)) {
                return None;
            }
        }
        // Two legs are now one. Where they go opposite ways, the run at an
        // end of the line can become too short.
        let run = length(&out[k - 1], &out[k]);
        let short = |was: f64| run < min(LEAST_RUN, was);
        if k == 1 && short(length(&route[0], &route[1]))
            || k + 3 == route.len() && short(length(&route[k + 1], &route[k + 2]))
        {
            return None;
        }
        let first = k.saturating_sub(2);
        let legs = |route: &[Stop], last: usize| -> Vec<Rect> {
            let pairs = route[first..=last].windows(2);
            pairs.map(|pair| Rect::leg(&pair[0], &pair[1])).collect()
        };
        let clear = self.is_clear(&legs(&out, k), &legs(route, k + 2), label, 0)
            && self.leaves_titles(&out);
        clear.then_some(Change { route: out, label })
    }
}

/// Moves the ends that are on another line, where their side has room.
/// Two lines that cross are easier to follow than two that run together.
pub(super) fn set_apart(laid: &mut Laid, lines: &[Line]) {
    let mut others = Others::of(laid, lines);
    for line in 0..laid.edges.len() {
        let e = &laid.edges[line];
        if e.src == e.dst {
            continue;
        }
        let tried = Tried::new(laid, &others, line);
        let change = tried.apart(&e.route, e.src, e.dst).or_else(|| {
            let mut back = e.route.clone();
            back.reverse();
            tried.apart(&back, e.dst, e.src).map(|mut change| {
                change.route.reverse();
                change
            })
        });
        if let Some(mut change) = change {
            tidy(&mut change.route);
            laid.edges[line].change(change);
            others.change(line, Seen::of(&laid.edges[line], &lines[line]));
        }
    }
}

/// Removes the steps of the lines where there is room, and brings the
/// lines held beside a box out to where they turn next.
pub(super) fn straighten(laid: &mut Laid, lines: &[Line]) {
    for e in laid.edges.iter_mut() {
        tidy(&mut e.route);
    }
    let legs: usize = laid.edges.iter().map(|e| e.route.len()).sum();
    if legs > MAX_LEGS {
        return;
    }
    let mut others = Others::of(laid, lines);
    for _ in 0..PASSES {
        let mut moved = false;
        for line in 0..laid.edges.len() {
            if laid.edges[line].src == laid.edges[line].dst {
                continue;
            }
            while let Some(change) = shorter(laid, &others, line) {
                laid.edges[line].change(change);
                others.change(line, Seen::of(&laid.edges[line], &lines[line]));
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
}

/// The route of a line with one leg less, if one can be taken away.
fn shorter(laid: &Laid, others: &Others, line: usize) -> Option<Change> {
    let e = &laid.edges[line];
    let route = &e.route;
    let legs = route.len().saturating_sub(1);
    if legs < 3 {
        return None;
    }
    let tried = Tried::new(laid, others, line);
    let mut back = route.clone();
    back.reverse();
    let try_both = |k: usize| {
        let from_end = legs - 1 - k;
        let ways = [
            tried.without(route, k, e.src),
            tried.without(&back, from_end, e.dst).map(|mut change| {
                change.route.reverse();
                change
            }),
        ];
        // The one that moves a line away from its box is better: it stays
        // out of the lines held nearer.
        let size = |change: &Change| {
            let legs = change.route.windows(2);
            legs.map(|p| length(&p[0], &p[1])).sum::<f64>()
        };
        ways.into_iter()
            .flatten()
            .max_by(|a, b| size(a).total_cmp(&size(b)))
    };
    let mut out = (1..legs - 1).find_map(try_both)?;
    tidy(&mut out.route);
    Some(out)
}
