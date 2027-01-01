//! A text print of a drawing and a measurer with no font, for the
//! tests. The print names each shape as SVG would, with the name of
//! its part where SVG has a color, so that a test reads a drawing as
//! the tests of mermaid-svg read its SVG.

use std::fmt::Write as _;

use crate::measure::{Extent, Measure, BOLD, REGULAR};
use crate::shape::{Drawing, Figure, Ink, Outline, Seg, Shape};

/// A measurer that counts: a character is half its size wide, a tenth
/// more in bold, and a text rises 0.8 of its size and goes 0.2 under
/// its baseline.
pub(crate) struct ByCount;

impl Measure for ByCount {
    fn text(&self, text: &str, size: f32, weight: u16, _italic: bool) -> Extent {
        let width = text.chars().count() as f32 * size * 0.5;
        Extent {
            width: if weight >= BOLD { width * 1.1 } else { width },
            ascent: size * 0.8,
            descent: size * 0.2,
        }
    }
}

/// A number with three decimals at most and no trailing zero.
pub(crate) fn fnum(v: f32) -> String {
    if v.fract().abs() < 1e-4 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub(crate) fn print(drawing: &Drawing) -> String {
    let parts = drawing.kind.parts();
    let name = |ink: &Ink| {
        let color = match ink.author {
            Some([r, g, b, a]) => format!("#{r:02x}{g:02x}{b:02x}{a:02x}"),
            None => parts[ink.part as usize].name.to_string(),
        };
        // The author's opacity, when it is not whole.
        if ink.opacity == u8::MAX {
            color
        } else {
            format!("{color}/{}", ink.opacity)
        }
    };
    let mut out = format!(
        "<svg width=\"{}\" height=\"{}\">\n",
        fnum(drawing.width),
        fnum(drawing.height)
    );
    for shape in &drawing.shapes {
        match shape {
            Shape::Figure(Figure {
                outline,
                joint,
                fill,
                line,
            }) => {
                match outline {
                    Outline::Rect {
                        x,
                        y,
                        width,
                        height,
                        radius,
                    } => {
                        let _ = write!(
                            out,
                            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\"",
                            fnum(*x),
                            fnum(*y),
                            fnum(*width),
                            fnum(*height),
                            fnum(*radius)
                        );
                    }
                    Outline::Ellipse { cx, cy, rx, ry } => {
                        let _ = write!(
                            out,
                            "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\"",
                            fnum(*cx),
                            fnum(*cy),
                            fnum(*rx),
                            fnum(*ry)
                        );
                    }
                    Outline::Path(segs) => {
                        out.push_str("<path d=\"");
                        for seg in segs {
                            let _ = match *seg {
                                Seg::Move { x, y } => write!(out, "M{} {}", fnum(x), fnum(y)),
                                Seg::Line { x, y } => write!(out, "L{} {}", fnum(x), fnum(y)),
                                Seg::Cubic {
                                    x1,
                                    y1,
                                    x2,
                                    y2,
                                    x,
                                    y,
                                } => write!(
                                    out,
                                    "C{} {} {} {} {} {}",
                                    fnum(x1),
                                    fnum(y1),
                                    fnum(x2),
                                    fnum(y2),
                                    fnum(x),
                                    fnum(y)
                                ),
                                Seg::Close => write!(out, "Z"),
                            };
                        }
                        out.push('"');
                    }
                }
                let fill = fill.as_ref().map_or("none".to_string(), name);
                let _ = write!(out, " fill=\"{fill}\"");
                if let Some(line) = line {
                    let _ = write!(
                        out,
                        " stroke=\"{}\" stroke-width=\"{}\"",
                        name(&line.ink),
                        fnum(line.width)
                    );
                    if let Some([on, off]) = line.dash {
                        let _ = write!(out, " stroke-dasharray=\"{} {}\"", fnum(on), fnum(off));
                    }
                    if line.round {
                        out.push_str(" stroke-linecap=\"round\"");
                    }
                }
                if let Some(joint) = joint {
                    let (x, y) = (fnum(joint.x), fnum(joint.y));
                    let _ = write!(out, " joint=\"{x} {y} {}\"", fnum(joint.width));
                }
                out.push_str("/>\n");
            }
            Shape::Label(label) => {
                let _ = write!(
                    out,
                    "<text x=\"{}\" y=\"{}\" width=\"{}\" size=\"{}\"",
                    fnum(label.x),
                    fnum(label.y),
                    fnum(label.width),
                    fnum(label.size)
                );
                if ![REGULAR, BOLD].contains(&label.weight) {
                    let _ = write!(out, " weight=\"{}\"", label.weight);
                }
                for (set, word) in [
                    (label.weight == BOLD, "bold"),
                    (label.italic, "italic"),
                    (label.underline, "underline"),
                ] {
                    if set {
                        let _ = write!(out, " {word}");
                    }
                }
                if label.turn != 0.0 {
                    let _ = write!(out, " turn=\"{}\"", fnum(label.turn));
                }
                if label.tag != 0 {
                    let _ = write!(out, " tag=\"{}\"", label.tag);
                }
                let _ = writeln!(out, " fill=\"{}\">{}</text>", name(&label.ink), label.text);
            }
        }
    }
    out.push_str("</svg>");
    out
}

#[cfg(test)]
mod tests {
    use super::fnum;

    #[test]
    fn formats_numbers() {
        assert_eq!(fnum(1.0), "1");
        assert_eq!(fnum(1.5), "1.5");
        assert_eq!(fnum(1.123_456), "1.123");
        assert_eq!(fnum(-2.0), "-2");
    }
}
