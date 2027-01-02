//! The places of the titles of the groups, and the room they need.

use super::groups::{CEdge, CNode};
use super::math::{max, min};
use super::{GROUP_PAD, TITLE_PAD};

/// The room between a title and a line beside it. It can be less when the
/// lines are near each other.
const CLEAR: f64 = 6.0;
/// The same above and below it, so that no line underlines it.
const RISE: f64 = 4.0;
/// Two places that are the same but for the last bits of their numbers.
const HAIR: f64 = 1e-6;
/// The legs of a line that are looked at together: a title passes over a
/// whole part that is not in its band.
const PART: usize = 32;

/// A part of a line, and the top and the bottom of its points.
struct Part<'a> {
    points: &'a [super::Stop],
    top: f64,
    bottom: f64,
}

/// Where the title of a group can be: its middle down, the band that it
/// takes with its room, from the top to the bottom, half its width, and
/// the first and the last place of its middle.
struct Band {
    y: f64,
    top: f64,
    bottom: f64,
    half: f64,
    first: f64,
    last: f64,
}

impl Band {
    fn of(group: &CNode) -> Option<Band> {
        let (w, h) = group.title?;
        let y = group.y - group.h / 2.0 + TITLE_PAD + h / 2.0;
        let reach = group.w / 2.0 - GROUP_PAD - w / 2.0;
        let first = group.x - reach;
        Some(Band {
            y,
            top: y - h / 2.0 - RISE,
            bottom: y + h / 2.0 + RISE,
            half: w / 2.0,
            first,
            last: max(first, group.x + reach),
        })
    }

    /// The first place from the left that is clear of the lines, with the
    /// most room there is up to `CLEAR`.
    fn place(&self, legs: &[(f64, f64)]) -> Option<f64> {
        let mut rooms = (1..=CLEAR as usize).rev();
        rooms.find_map(|room| self.place_at(legs, room as f64))
    }

    fn place_at(&self, legs: &[(f64, f64)], room: f64) -> Option<f64> {
        let reach = self.half + room;
        let taken = legs.iter().map(|leg| (leg.0 - reach, leg.1 + reach));
        clear_place(&merged(taken.collect()), self.first, self.last)
    }
}

/// The part of a group that its title can be in, from its top left to its
/// bottom right.
pub(super) fn band(group: &CNode) -> Option<[f64; 4]> {
    let band = Band::of(group)?;
    Some([
        band.first - band.half,
        band.top,
        band.last + band.half,
        band.bottom,
    ])
}

/// Whether the title of a group has a place that is clear of the legs in
/// its band, each from its left to its right.
pub(super) fn fits(group: &CNode, legs: &[(f64, f64)]) -> bool {
    Band::of(group).map_or(true, |band| band.place(legs).is_some())
}

/// The middle of the title of each group: at its left, in the band over
/// what the group has. A title that a line goes through moves to the
/// nearest place in its band that is clear of the lines. Where there is
/// none, it stays.
pub(super) fn place(groups: &[CNode], edges: &[CEdge]) -> Vec<Option<(f64, f64)>> {
    let mut parts = Vec::new();
    for e in edges {
        let mut from = 0;
        while from + 1 < e.route.len() {
            let to = (from + PART).min(e.route.len() - 1);
            let points = &e.route[from..=to];
            let ys = points.iter().map(|s| s.y);
            parts.push(Part {
                points,
                top: ys.clone().fold(f64::INFINITY, f64::min),
                bottom: ys.fold(f64::NEG_INFINITY, f64::max),
            });
            from = to;
        }
    }
    let of = |group: &CNode| {
        let band = Band::of(group)?;
        let at = band.place(&crossing(&parts, &band)).unwrap_or(band.first);
        Some((at, band.y))
    };
    groups.iter().map(of).collect()
}

/// The left and the right side that the box of a group needs for its title
/// to be beside the lines that enter by its top, or none when it is as it
/// is. The box is `width` wide from 0, `content` is where it has what it
/// holds. The room is on one side only, the one that takes the least: a
/// line is often in the middle of the group, and room on both sides would
/// be twice as much.
pub(super) fn widened(
    title: f64,
    lines: &[f64],
    content: (f64, f64),
    width: f64,
) -> Option<(f64, f64)> {
    let first = lines.iter().copied().reduce(min)?;
    let last = lines.iter().copied().reduce(max)?;
    let reach = title / 2.0 + CLEAR;
    let taken = merged(lines.iter().map(|x| (x - reach, x + reach)).collect());
    let edge = GROUP_PAD + title / 2.0;
    if clear_place(&taken, edge, width - edge).is_some() {
        return None;
    }
    let (left, right) = (content.0 - GROUP_PAD, content.1 + GROUP_PAD);
    let before = (min(left, first - reach - edge), right);
    let after = (left, max(right, last + reach + edge));
    let is_wider = before.1 - before.0 > after.1 - after.0 + HAIR;
    Some(if is_wider { after } else { before })
}

/// The legs that are in a band, each from its left to its right.
fn crossing(parts: &[Part], band: &Band) -> Vec<(f64, f64)> {
    let is_in = |low: f64, high: f64| low < band.bottom && high > band.top;
    parts
        .iter()
        .filter(|part| is_in(part.top, part.bottom))
        .flat_map(|part| part.points.windows(2))
        .filter(|leg| is_in(min(leg[0].y, leg[1].y), max(leg[0].y, leg[1].y)))
        .map(|leg| (min(leg[0].x, leg[1].x), max(leg[0].x, leg[1].x)))
        .collect()
}

/// The stretches of a line in order, the ones that touch made one.
fn merged(mut found: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (from, to) in found {
        match merged.last_mut() {
            Some(last) if from < last.1 => last.1 = max(last.1, to),
            _ => merged.push((from, to)),
        }
    }
    merged
}

/// The first place from the left that is clear.
fn clear_place(taken: &[(f64, f64)], first: f64, last: f64) -> Option<f64> {
    let mut at = first;
    for &(from, to) in taken {
        if at <= from + HAIR {
            break;
        }
        at = max(at, to);
    }
    (at <= last + HAIR).then_some(at)
}
