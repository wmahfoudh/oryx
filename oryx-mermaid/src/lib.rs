//! Mermaid diagrams as shapes.
//!
//! The crate reads the source of a [Mermaid](https://mermaid.js.org/)
//! diagram and lays it out as a list of shapes: rectangles, ellipses,
//! paths and labels. It paints nothing and holds no font and no color.
//! The host measures each text through [`Measure`], gives each part of
//! the diagram its color, and paints the shapes as it paints the rest
//! of its page.
//!
//! The parsers and the layouts come from mermaid-svg 0.8.0 by Martin
//! Mikšaník, under the MIT license in `LICENSE`. mermaid-svg writes
//! SVG with its own themes and estimates the width of a text from its
//! characters.
//!
//! ```
//! use oryx_mermaid::{draw, Extent, Limits, Measure, Shape};
//!
//! /// A host with one font, whose characters are all half their size.
//! struct Fixed;
//!
//! impl Measure for Fixed {
//!     fn text(&self, text: &str, size: f32, _bold: bool, _italic: bool) -> Extent {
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
//!         println!("{} in the color of {}", label.text, parts[label.ink.part as usize]);
//!     }
//! }
//! ```

mod color;
mod error;
mod label;
mod limits;
mod measure;
mod parse;
mod pie;
#[cfg(test)]
mod print;
mod shape;

pub use error::{Error, Limit, SyntaxKind};
pub use limits::Limits;
pub use measure::{left_to_right, Extent, Measure, Part, Piece, Row};
pub use parse::{parse, Parsed};
pub use shape::{Color, Drawing, Figure, Ink, Label, Line, Outline, Seg, Shape, MITER};

/// The size of a diagram's text in the units of a drawing. A host draws
/// a diagram at the scale of its own text size over this one.
pub const TEXT_SIZE: f32 = label::BASE_SIZE as f32;

/// A type of diagram the crate draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Pie,
}

impl Kind {
    /// Each type the crate draws.
    pub const ALL: &'static [Kind] = &[Kind::Pie];

    /// The name of the type, one word in lower case.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Pie => "pie",
        }
    }

    /// The parts of a diagram of this type that a host colors, by
    /// name. A fill, a line and a label name their part by its index
    /// here ([`Ink::part`]).
    pub fn parts(self) -> &'static [&'static str] {
        match self {
            Kind::Pie => pie::PARTS,
        }
    }
}

impl Parsed {
    /// Lays the diagram out with the host's measurer.
    pub fn draw(&self, measure: &dyn Measure, limits: &Limits) -> Result<Drawing, Error> {
        match &self.diagram {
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
                message: "pie slice value must be non-negative: '-1'".to_string(),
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
                assert!(!parts[..index].contains(part), "{part} is named twice");
                assert!(
                    !part.is_empty() && !part.contains(char::is_whitespace),
                    "{part:?}"
                );
            }
        }
    }

    #[test]
    fn each_ink_of_a_drawing_names_a_part() {
        let entries: String = (0..30).map(|i| format!("\"s{i}\" : {}\n", i + 1)).collect();
        for source in [
            format!("pie showData title T\n{entries}"),
            "pie\n".to_string(),
            "%%{init: {'pie': {'donutHole': 0.4}}}%%\npie\n\"a\" : 1\n".to_string(),
        ] {
            let drawing = draw(&source, &ByCount, &Limits::default()).unwrap();
            let parts = drawing.kind.parts().len();
            for shape in &drawing.shapes {
                let inks = match shape {
                    Shape::Label(label) => vec![label.ink],
                    Shape::Figure(figure) => figure
                        .fill
                        .into_iter()
                        .chain(figure.line.map(|line| line.ink))
                        .collect(),
                };
                assert!(inks.iter().all(|ink| usize::from(ink.part) < parts));
            }
        }
    }
}
