//! The icons of the status bar and the signs of the panels: SVG files
//! built into the binary. resvg
//! renders an icon once per size as a mask, its coverage alone, and
//! the painter fills the mask with a color of the theme.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use image::RgbaImage;

use crate::style::theme::Rgba;

/// The side of an icon where the window draws one, in logical pixels:
/// in the status bar, and for the busy sign of the corner.
pub const SIDE: f32 = 14.0;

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
    /// Focus mode is on: a figure sitting cross-legged.
    Focus,
    /// Typewriter mode is on: a typewriter.
    Typewriter,
    DirectionLtr,
    DirectionRtl,
    /// Oryx works in the background: a filled diamond.
    Busy,
}

impl Icon {
    pub const ALL: [Icon; 11] = [
        Icon::PaneSidebar,
        Icon::PaneDocument,
        Icon::PaneAlone,
        Icon::Reading,
        Icon::Editing,
        Icon::Modified,
        Icon::Focus,
        Icon::Typewriter,
        Icon::DirectionLtr,
        Icon::DirectionRtl,
        Icon::Busy,
    ];

    /// The icon's name, its file's.
    pub fn name(self) -> &'static str {
        match self {
            Icon::PaneSidebar => "pane-sidebar",
            Icon::PaneDocument => "pane-document",
            Icon::PaneAlone => "pane-alone",
            Icon::Reading => "reading",
            Icon::Editing => "editing",
            Icon::Modified => "modified",
            Icon::Focus => "focus",
            Icon::Typewriter => "typewriter",
            Icon::DirectionLtr => "direction-ltr",
            Icon::DirectionRtl => "direction-rtl",
            Icon::Busy => "busy",
        }
    }

    fn svg(self) -> &'static str {
        match self {
            Icon::PaneSidebar => include_str!("../../assets/icons/pane-sidebar.svg"),
            Icon::PaneDocument => include_str!("../../assets/icons/pane-document.svg"),
            Icon::PaneAlone => include_str!("../../assets/icons/pane-alone.svg"),
            Icon::Reading => include_str!("../../assets/icons/reading.svg"),
            Icon::Editing => include_str!("../../assets/icons/editing.svg"),
            Icon::Modified => include_str!("../../assets/icons/modified.svg"),
            Icon::Focus => include_str!("../../assets/icons/focus.svg"),
            Icon::Typewriter => include_str!("../../assets/icons/typewriter.svg"),
            Icon::DirectionLtr => include_str!("../../assets/icons/direction-ltr.svg"),
            Icon::DirectionRtl => include_str!("../../assets/icons/direction-rtl.svg"),
            Icon::Busy => include_str!("../../assets/icons/busy.svg"),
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
/// the older masks stay: a mask is a few hundred bytes.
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
    render_svg(icon.svg(), side)
}

/// A small sign of a panel or of a dialog: what a field is for, what a
/// line of a header names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sign {
    /// The find field: a magnifier.
    Find,
    /// The replace field: two arrows.
    Replace,
    /// A file's name: a page.
    Document,
    /// A question of the launch: a question mark.
    Question,
}

impl Sign {
    pub const ALL: [Sign; 4] = [Sign::Find, Sign::Replace, Sign::Document, Sign::Question];

    fn svg(self) -> &'static str {
        match self {
            Sign::Find => include_str!("../../assets/icons/field-find.svg"),
            Sign::Replace => include_str!("../../assets/icons/field-replace.svg"),
            Sign::Document => include_str!("../../assets/icons/side-text.svg"),
            Sign::Question => include_str!("../../assets/icons/question.svg"),
        }
    }
}

/// The mask of `sign` in a square `side` pixels wide, rendered once per
/// side for the process: the panels that draw a sign are free functions
/// with no place to keep it. None for a side of zero.
pub fn sign(sign: Sign, side: u32) -> Option<Arc<Mask>> {
    static MASKS: OnceLock<Mutex<SignMasks>> = OnceLock::new();
    let mut masks = MASKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    masks
        .entry((sign, side))
        .or_insert_with(|| render_svg(sign.svg(), side).map(Arc::new))
        .clone()
}

type SignMasks = HashMap<(Sign, u32), Option<Arc<Mask>>>;

/// The mask of an SVG drawn in a square `side` pixels wide. None for a
/// side of zero or a text resvg cannot read.
pub fn render_svg(svg: &str, side: u32) -> Option<Mask> {
    let options = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(svg, &options).ok()?;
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

/// An icon as pixels in one color, `side` wide and high, for a page
/// that shows it as a picture. It is drawn from the mask, so no font
/// is listed for it, where the first SVG a page decodes lists the
/// system's.
pub fn picture(icon: Icon, side: u32, color: Rgba) -> Option<RgbaImage> {
    let mask = render(icon, side)?;
    let mut picture = RgbaImage::new(side, side);
    for (pixel, cover) in picture.pixels_mut().zip(&mask.alpha) {
        let alpha = u32::from(*cover) * u32::from(color.a) / 255;
        *pixel = image::Rgba([color.r, color.g, color.b, alpha as u8]);
    }
    Some(picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each sign renders, and a second ask gives the mask of the first.
    #[test]
    fn a_sign_renders_once_per_side() {
        for which in Sign::ALL {
            let first = sign(which, 24).expect("the sign renders");
            assert_eq!((first.width, first.height), (24, 24), "{which:?}");
            assert!(first.alpha.iter().any(|&a| a > 0), "{which:?} has ink");
            let second = sign(which, 24).expect("the sign renders");
            assert!(Arc::ptr_eq(&first, &second), "{which:?} is kept");
            assert!(sign(which, 0).is_none(), "{which:?} at no size");
        }
    }

    /// A picture is the icon's mask in the color asked: a page shows
    /// the icon the bar shows.
    #[test]
    fn a_picture_is_the_mask_in_one_color() {
        let color = Rgba {
            r: 10,
            g: 200,
            b: 30,
            a: 255,
        };
        let mut icons = Icons::default();
        for icon in Icon::ALL {
            let drawn = picture(icon, 28, color).expect("the icon renders");
            let mask = icons.mask(icon, 28).expect("the icon renders");
            assert_eq!(drawn.dimensions(), (28, 28), "{icon:?}");
            for (pixel, cover) in drawn.pixels().zip(&mask.alpha) {
                assert_eq!(pixel.0, [10, 200, 30, *cover], "{icon:?}");
            }
        }
        assert!(
            picture(Icon::Reading, 0, color).is_none(),
            "no side, no picture"
        );
    }

    /// A name is a file's, and no two icons have one name: a page
    /// asks for an icon by it.
    #[test]
    fn each_icon_has_a_name_of_its_own() {
        let mut names: Vec<_> = Icon::ALL.iter().map(|icon| icon.name()).collect();
        for name in &names {
            let file = format!("{}/assets/icons/{name}.svg", env!("CARGO_MANIFEST_DIR"));
            assert!(std::path::Path::new(&file).exists(), "{file}");
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Icon::ALL.len());
    }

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
