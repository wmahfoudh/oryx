//! The icons of the status bar: SVG files built into the binary. resvg
//! renders an icon once per size as a mask, its coverage alone, and
//! the painter fills the mask with a color of the theme.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    /// The sidebar has the keys.
    PaneSidebar,
    /// The document has the keys, beside an open sidebar.
    PaneDocument,
    /// The sidebar is hidden.
    PaneAlone,
    Reading,
    Editing,
    Modified,
    DirectionLtr,
    DirectionRtl,
}

impl Icon {
    pub const ALL: [Icon; 8] = [
        Icon::PaneSidebar,
        Icon::PaneDocument,
        Icon::PaneAlone,
        Icon::Reading,
        Icon::Editing,
        Icon::Modified,
        Icon::DirectionLtr,
        Icon::DirectionRtl,
    ];

    fn svg(self) -> &'static str {
        match self {
            Icon::PaneSidebar => include_str!("../../assets/icons/pane-sidebar.svg"),
            Icon::PaneDocument => include_str!("../../assets/icons/pane-document.svg"),
            Icon::PaneAlone => include_str!("../../assets/icons/pane-alone.svg"),
            Icon::Reading => include_str!("../../assets/icons/reading.svg"),
            Icon::Editing => include_str!("../../assets/icons/editing.svg"),
            Icon::Modified => include_str!("../../assets/icons/modified.svg"),
            Icon::DirectionLtr => include_str!("../../assets/icons/direction-ltr.svg"),
            Icon::DirectionRtl => include_str!("../../assets/icons/direction-rtl.svg"),
        }
    }
}

/// The coverage of an icon, a byte per pixel, row by row, in physical
/// pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mask {
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u8>,
}

/// The masks rendered so far, by icon and by side in pixels. A display
/// scale or an interface scale that changes asks for another side, and
/// the older masks stay: eight icons a few hundred bytes each.
#[derive(Default)]
pub struct Icons {
    masks: HashMap<(Icon, u32), Option<Mask>>,
}

impl Icons {
    /// The mask of `icon` in a square `side` pixels wide. None for a
    /// side of zero.
    pub fn mask(&mut self, icon: Icon, side: u32) -> Option<&Mask> {
        self.masks
            .entry((icon, side))
            .or_insert_with(|| render(icon, side))
            .as_ref()
    }
}

fn render(icon: Icon, side: u32) -> Option<Mask> {
    let options = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(icon.svg(), &options).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(side, side)?;
    let size = tree.size();
    let transform = resvg::tiny_skia::Transform::from_scale(
        side as f32 / size.width(),
        side as f32 / size.height(),
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some(Mask {
        width: side,
        height: side,
        alpha: pixmap.pixels().iter().map(|px| px.alpha()).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each file parses and draws something at the sizes of a display
    /// scale of 1, 1.25 and 2, and not its whole square.
    #[test]
    fn each_icon_renders_at_each_size() {
        let mut icons = Icons::default();
        for icon in Icon::ALL {
            for side in [14, 18, 28] {
                let mask = icons.mask(icon, side).expect("the icon renders");
                assert_eq!((mask.width, mask.height), (side, side), "{icon:?}");
                assert_eq!(mask.alpha.len(), (side * side) as usize, "{icon:?}");
                let inked = mask.alpha.iter().filter(|a| **a > 127).count();
                assert!(inked > (side * side / 12) as usize, "{icon:?} at {side}");
                assert!(inked < (side * side * 4 / 5) as usize, "{icon:?} at {side}");
            }
        }
        assert!(icons.mask(Icon::Reading, 0).is_none(), "no side, no mask");
    }

    /// The icons of a pair differ, so that a state reads from its icon.
    #[test]
    fn the_icons_of_a_pair_differ() {
        let mut icons = Icons::default();
        let mut mask = |icon| icons.mask(icon, 28).cloned().expect("the icon renders");
        for (a, b) in [
            (Icon::Reading, Icon::Editing),
            (Icon::DirectionLtr, Icon::DirectionRtl),
            (Icon::PaneSidebar, Icon::PaneDocument),
            (Icon::PaneDocument, Icon::PaneAlone),
        ] {
            let differ = mask(a)
                .alpha
                .iter()
                .zip(&mask(b).alpha)
                .filter(|(x, y)| x.abs_diff(**y) > 127)
                .count();
            assert!(differ > 28, "{a:?} and {b:?} differ by {differ} pixels");
        }
    }
}
