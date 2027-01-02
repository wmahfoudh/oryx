//! The tracks: where each edge runs across the gap between two ranks.

use std::collections::HashSet;

use super::line_up::empty_at;
use super::net::{Net, Runs};
use super::{LEdge, IN_LINE};
use crate::graph::math::{by, hypot, max, min, or};

/// Lines at right angles: the room kept clear between a rank and the
/// nearest track, the room between two tracks when the gap has to grow to
/// hold them, and the most they spread to when it has room to spare.
const TRACK_MARGIN: f64 = 18.0;
const TRACK_PITCH: f64 = 10.0;
const TRACK_SPREAD: f64 = 14.0;
/// Curves: a curve is one plain S unless it runs more than this many
/// times as far across as the gap is high, and so does another that it
/// would run along. Then each turns onto a separate level to run across.
/// The levels of a gap keep this far from its ranks, to leave room to
/// turn in, and from each other.
const LEVEL_WIDE: f64 = 2.0;
const LEVEL_MARGIN: f64 = 28.0;
const LEVEL_PITCH: f64 = 12.0;
/// Two plain curves that would pass too near each other turn at separate
/// levels too: nearer than `LEVEL_CLEAR` where one of them runs far
/// across, since it stays near the other for a long way, and otherwise
/// nearer than `LEVEL_TOUCH`. `LEVEL_LEAD` is the room a plain curve is
/// taken to be straight for, at each end of its gap.
const LEVEL_LEAD: f64 = 12.0;
const LEVEL_CLEAR: f64 = 8.0;
const LEVEL_TOUCH: f64 = 4.0;
/// Levels tell apart curves that run alongside each other. Where the
/// curves of a gap cross each other more often than that, levels only
/// make the crossings long and shallow. Each curve is then one plain S,
/// and the gap is this many times as tall as its widest curve is wide.
const CROSSED_SLOPE: f64 = 0.5;
/// Past this many edges across one gap, tracks are given out in a plain
/// order: weighing each pair of edges would take too long.
const MAX_WEIGHED: usize = 400;
/// How many pieces a curve is sampled in.
const SAMPLES: usize = 16;

/// An edge is cut where it passes a rank that holds something, and each
/// piece crosses one gap.
pub(super) struct Pieces {
    /// Lines at right angles, where each piece that is not straight has a
    /// track. Curves have a level only where they need one to turn onto.
    squared: bool,
    /// The pieces of edge `ei` are `start[ei]..start[ei + 1]`.
    start: Vec<usize>,
    /// Where a piece leaves the rank above and reaches the one below.
    pub(super) from: Vec<f64>,
    pub(super) to: Vec<f64>,
    /// The rank above.
    rank: Vec<usize>,
    /// The bend it ends at, or none at the last node of its edge.
    pub(super) lower: Vec<Option<usize>>,
    /// The track it runs across on, or -1 for none. For curves, it counts
    /// from the first track of its group.
    pub(super) track: Vec<i32>,
    /// How many tracks the group of a piece takes, or 0.
    levels: Vec<usize>,
    /// The curves that run far across. The others that have a track curve
    /// from the level above it.
    pub(super) wide: Vec<bool>,
    /// For each rank, the one the pieces that leave it arrive at, past
    /// those that hold only bends, and how many tracks are between them.
    below: Vec<usize>,
    count: Vec<usize>,
    /// The room that the arrowheads of a gap need over the margin, at its
    /// top and at its bottom.
    heads: Vec<(f64, f64)>,
}

impl Pieces {
    pub(super) fn of(&self, ei: usize) -> std::ops::Range<usize> {
        self.start[ei]..self.start[ei + 1]
    }

    fn margin(&self) -> f64 {
        if self.squared {
            TRACK_MARGIN
        } else {
            LEVEL_MARGIN
        }
    }

    /// Gives the pieces their tracks and makes the gaps high enough for
    /// them. `gap` has the height of the gap under each rank, and
    /// `tallest` the most that crossed curves may make of one. `heads` has
    /// the edges and the room of an arrowhead.
    pub(super) fn settle(
        &mut self,
        gap: &mut [f64],
        empty: Option<&[bool]>,
        tallest: f64,
        heads: (&[LEdge], f64),
    ) {
        let max_rank = gap.len() - 1;
        let mut room = vec![0.0; max_rank + 1];
        for r in 0..max_rank {
            if empty_at(empty, r) {
                continue;
            }
            let mut next = r + 1;
            room[r] = gap[r];
            while next < max_rank && empty_at(empty, next) {
                room[r] += gap[next];
                next += 1;
            }
            self.below[r] = next;
        }
        for k in 0..self.from.len() {
            let across = (self.from[k] - self.to[k]).abs();
            self.wide.push(across > LEVEL_WIDE * room[self.rank[k]]);
        }
        let mut tall = vec![0.0; max_rank + 1];
        assign_tracks(self, &room, &mut tall);
        self.heads = self.outer_heads(heads.0, heads.1);
        let least = if self.squared {
            TRACK_PITCH
        } else {
            LEVEL_PITCH
        };
        for r in 0..max_rank {
            if self.count[r] > 0 {
                let heads = self.heads[r].0 + self.heads[r].1;
                let wanted = 2.0 * self.margin() + heads + (self.count[r] - 1) as f64 * least;
                gap[r] += max(0.0, wanted - room[r]);
            } else if tall[r] > 0.0 {
                gap[r] += max(0.0, min(tallest, tall[r]) - room[r]);
            }
        }
    }

    /// The sides of each gap that have an arrowhead next to the outer
    /// track, and the room of the arrowhead there. The line turns before
    /// it, by the usual margin.
    fn outer_heads(&self, edges: &[LEdge], head: f64) -> Vec<(f64, f64)> {
        let mut above = vec![false; self.count.len()];
        let mut below = above.clone();
        for (ei, e) in edges.iter().enumerate().filter(|_| self.squared) {
            let own = self.of(ei);
            if own.is_empty() {
                continue;
            }
            let (first, last) = (own.start, own.end - 1);
            let (upper, lower) = if e.reversed {
                (e.arrows.1, e.arrows.0)
            } else {
                e.arrows
            };
            let (top, bottom) = (self.rank[first], self.rank[last]);
            above[top] |= upper && self.count[top] > 1 && self.track[first] == 0;
            below[bottom] |= lower
                && self.count[bottom] > 1
                && self.track[last] + 1 == self.count[bottom] as i32;
        }
        let sides = above.iter().zip(&below);
        let room = |marked: bool| if marked { head } else { 0.0 };
        sides.map(|(&a, &b)| (room(a), room(b))).collect()
    }

    /// Where a track of a piece is, between the rows of its two ranks:
    /// the tracks are in the middle of the gap, the first at the top, or
    /// as near it as the arrowheads let them.
    pub(super) fn y(&self, piece: usize, track: i32, top: &[f64], bottom: &[f64]) -> f64 {
        let r = self.rank[piece];
        let (from, to) = (bottom[r], top[self.below[r]]);
        let count = if self.squared {
            self.count[r]
        } else {
            self.levels[piece]
        } as f64;
        let most = if self.squared {
            TRACK_SPREAD
        } else {
            LEVEL_PITCH
        };
        let (upper, lower) = self.heads[r];
        let room = to - from - 2.0 * self.margin() - upper - lower;
        let pitch = if count > 1.0 {
            min(most, room / (count - 1.0))
        } else {
            0.0
        };
        let half = (count - 1.0) / 2.0 * pitch;
        let mut middle = (from + to) / 2.0;
        if upper + lower > 0.0 {
            let (first, last) = (from + self.margin() + upper, to - self.margin() - lower);
            middle = max(first + half, min(last - half, middle));
        }
        middle + (f64::from(track) - (count - 1.0) / 2.0) * pitch
    }
}

/// Cuts the edges into pieces.
pub(super) fn cut(
    g: &Net,
    runs: &Runs,
    xs: &[f64],
    empty: Option<&[bool]>,
    on_line: &[bool],
    squared: bool,
) -> Pieces {
    let ranks = g.max_rank + 1;
    let mut pieces = Pieces {
        squared,
        start: Vec::with_capacity(runs.span.len() + 1),
        from: Vec::new(),
        to: Vec::new(),
        rank: Vec::new(),
        lower: Vec::new(),
        track: Vec::new(),
        levels: Vec::new(),
        wide: Vec::new(),
        below: vec![0; ranks],
        count: vec![0; ranks],
        heads: vec![(0.0, 0.0); ranks],
    };
    for ei in 0..runs.span.len() {
        pieces.start.push(pieces.from.len());
        // A curve that has a bend to be clear of its twin is drawn through
        // the bend. So is one that has a bend left out in a rank of
        // labels: it crosses that rank.
        let whole = !squared
            && runs
                .bends(ei)
                .any(|d| empty_at(empty, g.rank[d]) != on_line[d]);
        if runs.direct[ei] || whole {
            continue;
        }
        let first = runs.first_seg[ei];
        let mut x = xs[g.ef[first]] + g.efd[first];
        let mut at = g.rank[g.ef[first]];
        for d in runs.bends(ei) {
            if empty_at(empty, g.rank[d]) {
                continue;
            }
            pieces.from.push(x);
            pieces.to.push(xs[d]);
            pieces.rank.push(at);
            pieces.lower.push(Some(d));
            x = xs[d];
            at = g.rank[d];
        }
        let last = runs.last_seg[ei];
        pieces.from.push(x);
        pieces.to.push(xs[g.et[last]] + g.etd[last]);
        pieces.rank.push(at);
        pieces.lower.push(None);
    }
    pieces.start.push(pieces.from.len());
    pieces
}

/// How far along the flow the handles of a plain S reach, as a share of the
/// way it travels along it. Half gives an even S. One that runs more than
/// eight times as far across as along turns sooner and crosses in a
/// straighter line, down to a quarter at sixteen times. The layout uses
/// this to tell how near two curves will pass, and the drawing to draw
/// them.
pub(crate) fn ease(across: f64, along: f64) -> f64 {
    max(0.25, min(0.5, 4.0 * along.abs() / or(across.abs(), 1.0)))
}

/// The pieces of the drawing as they are seen from above: where each one
/// starts and ends across the flow.
pub(super) struct Across<'a> {
    from: &'a [f64],
    to: &'a [f64],
    lo: Vec<f64>,
    hi: Vec<f64>,
}

impl Across<'_> {
    fn within(&self, x: f64, k: usize) -> usize {
        usize::from(x >= self.lo[k] - IN_LINE && x <= self.hi[k] + IN_LINE)
    }

    /// Whether the two leave from or arrive at one point, as the branches
    /// of a tree do.
    fn mates(&self, a: usize, b: usize) -> bool {
        (self.from[a] - self.from[b]).abs() < IN_LINE || (self.to[a] - self.to[b]).abs() < IN_LINE
    }

    fn overlap(&self, a: usize, b: usize) -> bool {
        self.lo[a] < self.hi[b] - IN_LINE && self.lo[b] < self.hi[a] - IN_LINE
    }

    /// Whether the two need separate tracks.
    fn clash(&self, a: usize, b: usize) -> bool {
        self.overlap(a, b) && !self.mates(a, b)
    }

    /// Whether one could cross the other, depending on which is above.
    fn meet(&self, a: usize, b: usize) -> bool {
        self.overlap(a, b) || self.crossings(a, b) + self.crossings(b, a) > 0
    }

    /// How often the two cross with `a` on the higher track: the way down
    /// of `a` through `b`, and the way down of `b` to its track through
    /// `a`.
    fn crossings(&self, a: usize, b: usize) -> usize {
        self.within(self.to[a], b) + self.within(self.from[b], a)
    }

    fn same_way(&self, a: usize, b: usize) -> bool {
        (self.from[a] < self.to[a]) == (self.from[b] < self.to[b])
    }

    /// The pairs of `list` that can meet or clash, by their place in it,
    /// the smaller first.
    fn near_pairs(&self, list: &[usize]) -> Vec<(usize, usize)> {
        let mut by_lo: Vec<usize> = (0..list.len()).collect();
        by_lo.sort_by(|&a, &b| by(self.lo[list[a]] - self.lo[list[b]]));
        let mut pairs = Vec::new();
        for (x, &i) in by_lo.iter().enumerate() {
            let reach = self.hi[list[i]] + 4.0 * IN_LINE;
            for &j in by_lo[x + 1..]
                .iter()
                .take_while(|&&j| self.lo[list[j]] <= reach)
            {
                pairs.push((i.min(j), i.max(j)));
            }
        }
        pairs
    }

    /// Whether two plain curves that cross a gap of `height` pass nearer
    /// than `limit`.
    fn near(&self, a: usize, b: usize, height: f64, limit: f64) -> bool {
        let h = max(height / 2.0, height - 2.0 * LEVEL_LEAD);
        let a = sample(self.from[a], self.to[a], h);
        let b = sample(self.from[b], self.to[b], h);
        reaches(&a, &b, limit) || reaches(&b, &a, limit)
    }
}

type Samples = [(f64, f64); SAMPLES + 1];

/// The points of a plain S that goes from one place to another over a
/// height.
pub(super) fn sample(from: f64, to: f64, h: f64) -> Samples {
    let c = ease(to - from, h);
    std::array::from_fn(|i| {
        let t = i as f64 / SAMPLES as f64;
        let u = 1.0 - t;
        (
            from + (to - from) * t * t * (3.0 - 2.0 * t),
            h * (3.0 * c * t * u * u + 3.0 * (1.0 - c) * t * t * u + t * t * t),
        )
    })
}

/// Whether one of the points is nearer than `limit` to the line.
pub(super) fn reaches(points: &Samples, line: &Samples, limit: f64) -> bool {
    // The squares are compared first, with room for their rounding.
    let bound = limit * limit * (1.0 + 1e-9);
    points.iter().any(|&(px, py)| {
        line.windows(2).any(|ends| {
            let (dx, dy) = (ends[1].0 - ends[0].0, ends[1].1 - ends[0].1);
            let along = (px - ends[0].0) * dx + (py - ends[0].1) * dy;
            let t = max(0.0, min(1.0, along / or(dx * dx + dy * dy, 1.0)));
            let ex = px - ends[0].0 - t * dx;
            let ey = py - ends[0].1 - t * dy;
            ex * ex + ey * ey < bound && hypot(ex, ey) < limit
        })
    })
}

/// The top of the group a piece is in.
pub(super) fn find(group: &mut [usize], mut i: usize) -> usize {
    while group[i] != i {
        group[i] = group[group[i]];
        i = group[i];
    }
    i
}

/// What each piece of a gap has to do with the others.
pub(super) struct Weighed {
    /// The order to give the tracks in.
    sequence: Vec<usize>,
    /// The pieces that should be above each one.
    above: Vec<Vec<usize>>,
    /// The pieces that need another track than each one.
    clashes: Vec<Vec<usize>>,
    /// The pieces that can cross are one group.
    group: Vec<usize>,
}

/// Weighs each pair of pieces. Of two, the one that goes above is the one
/// that makes them cross less. The order follows as many of these as it
/// can: a piece is placed once all that should be above it are, and when
/// none is free, the one with the fewest still waiting.
pub(super) fn weigh(across: &Across, list: &[usize]) -> Weighed {
    let count = list.len();
    let mut w = Weighed {
        sequence: Vec::with_capacity(count),
        above: vec![Vec::new(); count],
        clashes: vec![Vec::new(); count],
        group: (0..count).collect(),
    };
    let mut waiting = vec![0i32; count];
    let mut after: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (i, j) in across.near_pairs(list) {
        let (a, b) = (list[i], list[j]);
        if across.clash(a, b) {
            w.clashes[i].push(j);
            w.clashes[j].push(i);
        }
        if !across.meet(a, b) {
            continue;
        }
        let root = find(&mut w.group, i);
        w.group[root] = find(&mut w.group, j);
        let (ab, ba) = (across.crossings(a, b), across.crossings(b, a));
        if ab == ba {
            continue;
        }
        let (first, second) = if ab < ba { (i, j) } else { (j, i) };
        w.above[second].push(first);
        after[first].push(second);
        waiting[second] += 1;
    }
    let mut placed = vec![false; count];
    for _ in 0..count {
        let mut pick = None;
        for i in 0..count {
            if placed[i] {
                continue;
            }
            if pick.map_or(true, |p: usize| waiting[i] < waiting[p]) {
                pick = Some(i);
            }
            if waiting[i] == 0 {
                break;
            }
        }
        let Some(pick) = pick else { break };
        placed[pick] = true;
        w.sequence.push(pick);
        for &j in &after[pick] {
            waiting[j] -= 1;
        }
    }
    w
}

/// Gives the pieces of one gap their tracks, and each the number of
/// tracks that its group takes. Gives the number of tracks of the gap.
pub(super) fn lay(
    across: &Across,
    list: &mut [usize],
    curved: bool,
    track: &mut [i32],
    levels: &mut [usize],
) -> usize {
    // The order to start from, and to keep where nothing says otherwise:
    // the pieces that reach furthest go first, so that those of one fan
    // are inside each other.
    let (lo, hi) = (&across.lo, &across.hi);
    list.sort_by(|&a, &b| {
        by(or(
            or(hi[b] - lo[b] - (hi[a] - lo[a]), lo[a] - lo[b]),
            a as f64 - b as f64,
        ))
    });
    let list = &*list;
    let count = list.len();
    let mut rows = 0;
    let mut group: Vec<usize> = (0..count).collect();
    if count <= MAX_WEIGHED {
        let w = weigh(across, list);
        let mut taken = HashSet::new();
        for &at in &w.sequence {
            let above = w.above[at].iter().map(|&i| track[list[i]] + 1);
            let mut t = above.max().unwrap_or(0).max(0);
            taken.clear();
            taken.extend(w.clashes[at].iter().map(|&i| track[list[i]]));
            while taken.contains(&t) {
                t += 1;
            }
            track[list[at]] = t;
            rows = rows.max(t + 1);
        }
        group = w.group;
    } else {
        let mut on_track: Vec<Vec<usize>> = Vec::new();
        for &k in list {
            let free = |row: &Vec<usize>| !row.iter().any(|&other| across.clash(k, other));
            let t = on_track.iter().position(free).unwrap_or(on_track.len());
            if t == on_track.len() {
                on_track.push(Vec::new());
            }
            on_track[t].push(k);
            track[k] = t as i32;
        }
        rows = on_track.len() as i32;
    }
    let mut first = vec![rows; count];
    let mut last = vec![-1; count];
    for (i, &k) in list.iter().enumerate() {
        let root = find(&mut group, i);
        first[root] = first[root].min(track[k]);
        last[root] = last[root].max(track[k]);
    }
    for (i, &k) in list.iter().enumerate() {
        let root = find(&mut group, i);
        levels[k] = (last[root] - first[root] + 1) as usize;
        if curved {
            track[k] -= first[root];
        }
    }
    rows as usize
}

/// Gives a track to each piece that does not run straight down its gap,
/// and counts the tracks of each gap.
///
/// Two pieces of one gap share a track only where they cannot be mistaken
/// for each other: where they do not overlap, or where they leave from or
/// arrive at the same point. Which of two goes above the other is the one
/// that makes them cross less. For curves, the tracks are levels to turn
/// onto, and only the pieces that would run along another or too near it
/// get one. `room` is the height of the gap under each rank, and `tall`
/// receives the height that a gap whose curves mostly cross should have
/// instead of levels.
pub(super) fn assign_tracks(pieces: &mut Pieces, room: &[f64], tall: &mut [f64]) {
    let Pieces {
        squared,
        ref from,
        ref to,
        ref rank,
        ref mut track,
        ref mut levels,
        ref wide,
        count: ref mut track_count,
        ..
    } = *pieces;
    let total = from.len();
    *track = vec![-1; total];
    *levels = vec![0; total];
    let mut by_rank: Vec<Vec<usize>> = vec![Vec::new(); track_count.len()];
    for k in 0..total {
        if (from[k] - to[k]).abs() >= IN_LINE {
            by_rank[rank[k]].push(k);
        }
    }
    let across = Across {
        from,
        to,
        lo: from.iter().zip(to).map(|(&a, &b)| min(a, b)).collect(),
        hi: from.iter().zip(to).map(|(&a, &b)| max(a, b)).collect(),
    };
    for (r, mut all) in by_rank.into_iter().enumerate() {
        if all.is_empty() {
            continue;
        }
        if squared {
            track_count[r] = lay(&across, &mut all, false, track, levels);
            continue;
        }
        if all.len() > MAX_WEIGHED {
            continue;
        }
        match who_turns(&across, &all, wide, room[r], track, levels) {
            Turning::None => {}
            Turning::Crossed(height) => tall[r] = height,
            Turning::On(mut members) => {
                lay(&across, &mut members, true, track, levels);
                track_count[r] = members.iter().map(|&k| levels[k]).max().unwrap_or(0);
            }
        }
    }
}

/// Which curves of a gap turn onto levels.
pub(super) enum Turning {
    None,
    /// The curves mostly cross, and the gap should have this height.
    Crossed(f64),
    On(Vec<usize>),
}

/// The curves that turn onto levels: those that run far across and have
/// another such curve to be told apart from, then any two that would pass
/// too near each other as plain curves. With them go the short ones that
/// could cross one of them, so that each has its place among the levels
/// and crosses none.
pub(super) fn who_turns(
    across: &Across,
    all: &[usize],
    wide: &[bool],
    room: f64,
    track: &mut [i32],
    levels: &mut [usize],
) -> Turning {
    let mut far: Vec<usize> = all.iter().copied().filter(|&k| wide[k]).collect();
    lay(across, &mut far, true, track, levels);
    let mut level: HashSet<usize> = far.iter().copied().filter(|&k| levels[k] > 1).collect();
    let pairs: Vec<(usize, usize)> = across
        .near_pairs(all)
        .into_iter()
        .map(|(i, j)| (all[i], all[j]))
        .collect();
    for &(a, b) in &pairs {
        let both = level.contains(&a) && level.contains(&b);
        if both || !across.clash(a, b) || !across.same_way(a, b) {
            continue;
        }
        let limit = if wide[a] || wide[b] {
            LEVEL_CLEAR
        } else {
            LEVEL_TOUCH
        };
        if across.near(a, b, room, limit) {
            level.insert(a);
            level.insert(b);
        }
    }
    for &k in &far {
        track[k] = -1;
        levels[k] = 0;
    }
    if level.is_empty() {
        return Turning::None;
    }
    let mut crossing = 0;
    let mut alongside = 0;
    let mut beside = HashSet::new();
    for &(a, b) in &pairs {
        if level.contains(&a) && level.contains(&b) {
            if !across.overlap(a, b) {
                continue;
            }
            if !across.same_way(a, b) {
                crossing += 1;
            } else if !across.mates(a, b) {
                alongside += 1;
            }
        } else if (level.contains(&a) || level.contains(&b)) && across.meet(a, b) {
            beside.insert(a);
            beside.insert(b);
        }
    }
    if crossing > alongside {
        let widest = all
            .iter()
            .map(|&k| (across.hi[k] - across.lo[k]) * CROSSED_SLOPE)
            .fold(0.0, max);
        return Turning::Crossed(widest);
    }
    Turning::On(
        all.iter()
            .copied()
            .filter(|k| level.contains(k) || !wide[*k] && beside.contains(k))
            .collect(),
    )
}
