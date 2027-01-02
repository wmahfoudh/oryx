//! The names of the shapes in a source.

use super::Shape;

/// The names that `@{ shape: ... }` takes for a shape.
const NAMES: &[(Shape, &str)] = &[
    (Shape::Rect, "rect proc process rectangle"),
    (Shape::Rounded, "rounded event"),
    (Shape::Stadium, "stadium terminal pill"),
    (
        Shape::Subroutine,
        "fr-rect subprocess subproc framed-rectangle subroutine",
    ),
    (Shape::Cylinder, "cyl db database cylinder"),
    (Shape::Circle, "circle circ"),
    (Shape::DoubleCircle, "dbl-circ double-circle"),
    (Shape::Diamond, "diam decision diamond question"),
    (Shape::Hexagon, "hex hexagon prepare"),
    (Shape::Odd, "odd"),
    (Shape::LeanRight, "lean-r lean-right in-out"),
    (Shape::LeanLeft, "lean-l lean-left out-in"),
    (
        Shape::Trapezoid,
        "trap-b priority trapezoid-bottom trapezoid",
    ),
    (
        Shape::InvTrapezoid,
        "trap-t manual trapezoid-top inv-trapezoid",
    ),
];

/// The names that Mermaid takes too, for the shapes that are drawn as a
/// rectangle.
const PLAIN: &str = "note state \
    notch-rect card notched-rectangle \
    lin-rect lined-rectangle lined-process lin-proc shaded-process \
    sm-circ start small-circle \
    fr-circ stop framed-circle \
    fork join \
    hourglass collate \
    brace comment brace-l brace-r braces \
    bolt com-link lightning-bolt \
    doc document \
    delay half-rounded-rectangle \
    h-cyl das horizontal-cylinder \
    lin-cyl disk lined-cylinder \
    curv-trap curved-trapezoid display \
    div-rect div-proc divided-rectangle divided-process \
    tri extract triangle \
    win-pane internal-storage window-pane \
    f-circ junction filled-circle \
    notch-pent loop-limit notched-pentagon \
    flip-tri manual-file flipped-triangle \
    sl-rect manual-input sloped-rectangle \
    docs documents st-doc stacked-document \
    st-rect procs processes stacked-rectangle \
    bow-rect stored-data bow-tie-rectangle \
    cross-circ summary crossed-circle \
    tag-doc tagged-document \
    tag-rect tagged-rectangle tag-proc tagged-process \
    flag paper-tape \
    lin-doc lined-document \
    datastore data-store \
    folder directory \
    text \
    bucket console browser person bang cloud choice composite icon anchor";

impl Shape {
    /// The shape that a name of `@{ shape: ... }` asks for.
    pub(crate) fn named(name: &str) -> Option<Shape> {
        let has = |names: &str| names.split_ascii_whitespace().any(|known| known == name);
        let drawn = NAMES.iter().find(|(_, names)| has(names));
        drawn
            .map(|(shape, _)| *shape)
            .or_else(|| has(PLAIN).then_some(Shape::Rect))
    }
}
