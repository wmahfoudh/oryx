//! Mermaid diagrams as shapes.
//!
//! The crate reads the source of a [Mermaid](https://mermaid.js.org/)
//! diagram and lays it out as a list of shapes: rectangles, ellipses,
//! paths and labels. It paints nothing and holds no font and no color.
//! The host measures each text through [`Measure`], gives each part of
//! the diagram its color, and paints the shapes as it paints the rest
//! of its page.
//!
//! The crate is inspired by Mermaid and Pele. `LICENSE` has the
//! notices.
//!
//! ```
//! use oryx_mermaid::{draw, Extent, Limits, Measure, Shape};
//!
//! /// A host with one font, whose characters are all half their size.
//! struct Fixed;
//!
//! impl Measure for Fixed {
//!     fn text(&self, text: &str, size: f32, _weight: u16, _italic: bool) -> Extent {
//!         Extent {
//!             width: text.chars().count() as f32 * size / 2.0,
//!             ascent: size * 0.8,
//!             descent: size * 0.2,
//!         }
//!     }
//! }
//!
//! let drawing = draw("pie\n\"A\" : 1\n\"B\" : 2\n", &Fixed, &Limits::default()).unwrap();
//! let parts = drawing.kind.parts();
//! for shape in &drawing.shapes {
//!     if let Shape::Label(label) = shape {
//!         println!("{} in the color of {}", label.text, parts[label.ink.part as usize].name);
//!     }
//! }
//! ```

mod color;
mod ends;
mod error;
mod flowchart;
mod graph;
mod label;
mod limits;
mod measure;
mod parse;
mod pie;
#[cfg(test)]
mod print;
mod route;
mod shape;
mod shapes;
mod style;

pub use error::{Error, Limit, SyntaxKind};
pub use limits::Limits;
pub use measure::{left_to_right, Extent, Measure, Part, Piece, Row, BOLD, REGULAR};
pub use parse::{parse, Parsed};
pub use shape::{Color, Drawing, Figure, Ink, Joint, Label, Line, Outline, Seg, Shape, MITER};

/// The size of a diagram's text in the units of a drawing. A host draws
/// a diagram at the scale of its own text size over this one.
pub const TEXT_SIZE: f32 = label::BASE_SIZE as f32;

/// A type of diagram the crate draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Flowchart,
    Pie,
}

/// A part of a type of diagram, with the colors it takes. A host has
/// up to three colors for a part, one per use: a slice of a pie is a
/// fill with a text on it, and a box of a flowchart has an outline too.
/// A figure and a label name one part, and where the ink is says which
/// of its colors is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindPart {
    pub name: &'static str,
    /// Whether a figure of this part is filled.
    pub fill: bool,
    /// Whether a line is drawn for this part.
    pub line: bool,
    /// Whether a label is written for this part.
    pub text: bool,
}

impl KindPart {
    pub(crate) const fn of(name: &'static str) -> KindPart {
        KindPart {
            name,
            fill: false,
            line: false,
            text: false,
        }
    }

    pub(crate) const fn fill(self) -> KindPart {
        KindPart { fill: true, ..self }
    }

    pub(crate) const fn line(self) -> KindPart {
        KindPart { line: true, ..self }
    }

    pub(crate) const fn text(self) -> KindPart {
        KindPart { text: true, ..self }
    }
}

impl Kind {
    /// Each type the crate draws.
    pub const ALL: &'static [Kind] = &[Kind::Flowchart, Kind::Pie];

    /// The name of the type, one word in lower case.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Flowchart => "flowchart",
            Kind::Pie => "pie",
        }
    }

    /// The parts of a diagram of this type that a host colors. A fill,
    /// a line and a label name their part by its index here
    /// ([`Ink::part`]).
    pub fn parts(self) -> &'static [KindPart] {
        match self {
            Kind::Flowchart => flowchart::PARTS,
            Kind::Pie => pie::PARTS,
        }
    }
}

impl Parsed {
    /// Lays the diagram out with the host's measurer.
    pub fn draw(&self, measure: &dyn Measure, limits: &Limits) -> Result<Drawing, Error> {
        match &self.diagram {
            parse::Diagram::Flowchart(chart) => flowchart::draw(chart, measure, limits),
            parse::Diagram::Pie(pie) => pie::draw(pie, measure, limits),
        }
    }
}

/// Reads a source and lays its diagram out: [`parse`], then
/// [`Parsed::draw`].
pub fn draw(source: &str, measure: &dyn Measure, limits: &Limits) -> Result<Drawing, Error> {
    parse(source, limits)?.draw(measure, limits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::print::{print, ByCount};

    #[test]
    fn a_source_gives_its_drawing() {
        let drawing = draw(
            "pie title Time of a key press\n\"Layout\" : 42\n\"Paint\" : 28\n",
            &ByCount,
            &Limits::default(),
        )
        .unwrap();
        let out = print(&drawing);
        assert!(out.contains(">Time of a key press</text>"));
        assert!(out.contains(">60%</text>") && out.contains(">40%</text>"));
    }

    #[test]
    fn a_fault_of_the_source_gives_no_drawing() {
        assert_eq!(
            draw("pie\n\"A\" : -1\n", &ByCount, &Limits::default()).map(|_| ()),
            Err(Error::Syntax {
                kind: SyntaxKind::InvalidNumber,
                message: "a value cannot be negative: '-1'".to_string(),
                line: 2,
            })
        );
    }

    #[test]
    fn each_part_of_a_kind_has_one_name() {
        for kind in Kind::ALL {
            let parts = kind.parts();
            assert!(!parts.is_empty() && parts.len() <= usize::from(u16::MAX));
            for (index, part) in parts.iter().enumerate() {
                let twice = parts[..index].iter().any(|other| other.name == part.name);
                assert!(!twice, "{} is named twice", part.name);
                assert!(
                    !part.name.is_empty() && !part.name.contains(char::is_whitespace),
                    "{part:?}"
                );
            }
        }
    }

    #[test]
    fn a_part_has_the_colors_its_drawing_asks_and_no_other() {
        for kind in Kind::ALL {
            check_parts(*kind);
        }
    }

    /// Sources whose drawings have each part of a type.
    fn sources(kind: Kind) -> Vec<String> {
        match kind {
            Kind::Flowchart => {
                let source = "---\ntitle: T\n---\ngraph TD\nsubgraph g\na -- w --> b\nend\n";
                vec![source.to_string()]
            }
            Kind::Pie => {
                let entries = (0..30).map(|i| format!("\"s{i}\" : {}\n", i + 1));
                vec![
                    format!("pie showData title T\n{}", entries.collect::<String>()),
                    "pie\n".to_string(),
                    "%%{init: {'pie': {'donutHole': 0.4}}}%%\npie\n\"a\" : 1\n".to_string(),
                ]
            }
        }
    }

    fn check_parts(kind: Kind) {
        let mut asked = vec![[false; 3]; kind.parts().len()];
        for source in sources(kind) {
            let drawing = draw(&source, &ByCount, &Limits::default()).unwrap();
            assert_eq!(drawing.kind, kind);
            for shape in &drawing.shapes {
                let inks = match shape {
                    Shape::Label(label) => [None, None, Some(label.ink)],
                    Shape::Figure(figure) => [figure.fill, figure.line.map(|line| line.ink), None],
                };
                for (color, ink) in inks.iter().enumerate() {
                    if let Some(ink) = ink {
                        asked[usize::from(ink.part)][color] = true;
                    }
                }
            }
        }
        for (part, asked) in kind.parts().iter().zip(asked) {
            assert_eq!([part.fill, part.line, part.text], asked, "{}", part.name);
        }
    }
}
