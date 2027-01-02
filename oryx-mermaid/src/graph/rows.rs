//! Puts the separate pieces of a graph in rows.

use super::groups::{shift_layout, CEdge, CNode, CompoundResult};
use super::math::{max, min};

/// A piece of a graph: its nodes and its edges, and the box around them.
struct Piece {
    nodes: Vec<usize>,
    edges: Vec<usize>,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Piece {
    fn empty() -> Piece {
        Piece {
            nodes: Vec::new(),
            edges: Vec::new(),
            left: f64::INFINITY,
            top: f64::INFINITY,
            right: f64::NEG_INFINITY,
            bottom: f64::NEG_INFINITY,
        }
    }

    fn include_edge(&mut self, e: &CEdge) {
        for stop in &e.route {
            self.include(stop.x, stop.y, 0.0, 0.0);
        }
        if e.label_w > 0.0 {
            self.include(e.label_x, e.label_y, e.label_w, e.label_h);
        }
    }

    fn include(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.left = min(self.left, x - w / 2.0);
        self.top = min(self.top, y - h / 2.0);
        self.right = max(self.right, x + w / 2.0);
        self.bottom = max(self.bottom, y + h / 2.0);
    }
}

/// The node that stands for the piece a node is in.
fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// The pieces, in the order of their first nodes.
fn pieces_of(nodes: &[CNode], edges: &[CEdge]) -> Vec<Piece> {
    let mut parent: Vec<usize> = (0..nodes.len()).collect();
    let held = nodes
        .iter()
        .enumerate()
        .filter_map(|(i, c)| Some((i, c.parent?)));
    for (a, b) in held.chain(edges.iter().map(|e| (e.src, e.dst))) {
        let a = root(&mut parent, a);
        parent[a] = root(&mut parent, b);
    }
    let mut pieces: Vec<Piece> = Vec::new();
    let mut slot = vec![None; nodes.len()];
    for (i, c) in nodes.iter().enumerate() {
        let at = *slot[root(&mut parent, i)].get_or_insert_with(|| {
            pieces.push(Piece::empty());
            pieces.len() - 1
        });
        pieces[at].nodes.push(i);
        pieces[at].include(c.x, c.y, c.w, c.h);
    }
    for (ei, e) in edges.iter().enumerate() {
        let Some(at) = slot[root(&mut parent, e.src)] else {
            continue;
        };
        let piece = &mut pieces[at];
        piece.edges.push(ei);
        piece.include_edge(e);
    }
    pieces
}

/// Moves a drawing to the corner of its page, and gives the size of what
/// is drawn: the room kept beside the boxes is not always used.
pub(super) fn crop(nodes: &mut [CNode], edges: &mut [CEdge]) -> CompoundResult {
    let mut page = Piece::empty();
    for c in nodes.iter() {
        page.include(c.x, c.y, c.w, c.h);
    }
    for e in edges.iter() {
        page.include_edge(e);
    }
    if nodes.is_empty() {
        return CompoundResult::default();
    }
    shift_layout(nodes, edges, -page.left, -page.top);
    CompoundResult {
        width: page.right - page.left,
        height: page.bottom - page.top,
    }
}

/// Moves the separate pieces of a graph into rows no wider than `width`,
/// `gap` apart, and leaves the layout inside each one. Gives the new
/// size, or none for one piece, or when the rows would be no narrower.
pub(crate) fn wrap_pieces(
    nodes: &mut [CNode],
    edges: &mut [CEdge],
    width: f64,
    gap: f64,
) -> Option<CompoundResult> {
    let pieces = pieces_of(nodes, edges);
    if pieces.len() < 2 {
        return None;
    }
    let (mut x, mut y, mut row_height, mut right) = (0.0, 0.0, 0.0, 0.0);
    let (mut from, mut to) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut shifts = Vec::new();
    for piece in &pieces {
        let w = piece.right - piece.left;
        let h = piece.bottom - piece.top;
        if x > 0.0 && x + w > width {
            y += row_height + gap;
            x = 0.0;
            row_height = 0.0;
        }
        shifts.push((x - piece.left, y - piece.top));
        from = min(from, piece.left);
        to = max(to, piece.right);
        right = max(right, x + w);
        row_height = max(row_height, h);
        x += w + gap;
    }
    if right >= to - from {
        return None;
    }
    for (piece, (ox, oy)) in pieces.iter().zip(shifts) {
        for &i in &piece.nodes {
            nodes[i].x += ox;
            nodes[i].y += oy;
        }
        for &ei in &piece.edges {
            edges[ei].shift(ox, oy);
        }
    }
    Some(CompoundResult {
        width: right,
        height: y + row_height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(x: f64, y: f64) -> CNode {
        CNode {
            w: 100.0,
            h: 40.0,
            x,
            y,
            ..CNode::default()
        }
    }

    #[test]
    fn pieces_go_to_the_next_row() {
        let mut nodes = vec![placed(50.0, 20.0), placed(250.0, 20.0)];
        let size = wrap_pieces(&mut nodes, &mut [], 150.0, 10.0);
        assert_eq!(
            size,
            Some(CompoundResult {
                width: 100.0,
                height: 90.0
            })
        );
        assert_eq!((nodes[0].x, nodes[0].y), (50.0, 20.0));
        assert_eq!((nodes[1].x, nodes[1].y), (50.0, 70.0));
    }

    #[test]
    fn one_piece_and_one_row_stay() {
        let mut nodes = vec![placed(50.0, 20.0)];
        assert_eq!(wrap_pieces(&mut nodes, &mut [], 150.0, 10.0), None);
        let mut nodes = vec![placed(50.0, 20.0), placed(160.0, 20.0)];
        assert_eq!(wrap_pieces(&mut nodes, &mut [], 1000.0, 10.0), None);
    }
}
