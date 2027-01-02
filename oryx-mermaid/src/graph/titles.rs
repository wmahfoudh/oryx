//! The places of the titles of the groups.

use super::groups::{CEdge, CNode};
use super::math::{max, min};
use super::{GROUP_PAD, TITLE_PAD};

/// The room between a title and a line beside it, and the least there can
/// be when the lines are near each other.
const CLEAR: [f64; 2] = [6.0, 1.0];
/// The legs of a line that are looked at together: a title passes over a
/// whole part that is not in its band.
const PART: usize = 32;

/// A part of a line, and the top and the bottom of its points.
struct Part<'a> {
    points: &'a [super::Stop],
    top: f64,
    bottom: f64,
}

/// The middle of the title of each group: at its left, in the band over
/// what the group has. A title that a line goes through moves to the
/// nearest place in its band that is clear of the lines. Where there is
/// none, it stays.
pub(super) fn place(
    groups: &[CNode],
    titles: &[Option<(f64, f64)>],
    edges: &[CEdge],
) -> Vec<Option<(f64, f64)>> {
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
    let of = |(group, title): (&CNode, &Option<(f64, f64)>)| {
        let (w, h) = (*title)?;
        let y = group.y - group.h / 2.0 + TITLE_PAD + h / 2.0;
        let first = group.x - group.w / 2.0 + GROUP_PAD + w / 2.0;
        let last = max(first, group.x + group.w / 2.0 - GROUP_PAD - w / 2.0);
        let band = (y - h / 2.0, y + h / 2.0);
        let clear = CLEAR
            .iter()
            .find_map(|room| clear_place(&taken(&parts, band, w / 2.0 + room), first, last));
        Some((clear.unwrap_or(first), y))
    };
    groups.iter().zip(titles).map(of).collect()
}

/// Where the middle of a title cannot be in a band, `reach` on each side
/// of the lines that are in it: from the left, the ones that touch made
/// one.
fn taken(parts: &[Part], (top, bottom): (f64, f64), reach: f64) -> Vec<(f64, f64)> {
    let is_in = |low: f64, high: f64| low < bottom && high > top;
    let mut found: Vec<(f64, f64)> = parts
        .iter()
        .filter(|part| is_in(part.top, part.bottom))
        .flat_map(|part| part.points.windows(2))
        .filter(|leg| is_in(min(leg[0].y, leg[1].y), max(leg[0].y, leg[1].y)))
        .map(|leg| {
            (
                min(leg[0].x, leg[1].x) - reach,
                max(leg[0].x, leg[1].x) + reach,
            )
        })
        .collect();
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
        if at <= from {
            break;
        }
        at = max(at, to);
    }
    (at <= last).then_some(at)
}
