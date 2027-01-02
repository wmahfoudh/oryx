//! What an author writes of the look of a box or of a line, in the words
//! of CSS: `fill:#f9f,stroke:#333,stroke-width:4px`.
//!
//! The types of diagram with boxes have the same statements for it
//! (`style`, `classDef`, `linkStyle`). Each statement is read once into
//! values, so that a class costs the same whatever its text is and
//! however many boxes have it.

use crate::color;
use crate::shape::Color;

/// The widest line, in units. The layout has room for no wider one
/// between two boxes.
const WIDEST: f64 = 20.0;
/// The longest dash and the longest gap of a line.
const LONGEST_DASH: f64 = 100.0;

/// The values that are written. One that is not there is the host's.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Style {
    pub fill: Option<Color>,
    pub line: Option<Color>,
    pub text: Option<Color>,
    /// The width of the line. Zero is no line.
    pub width: Option<f64>,
    /// A dash and the gap after it. Two zeros are a line with no gap.
    pub dash: Option<[f64; 2]>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    /// The opacities, from 0 to 1: of the whole, of the fill, of the line.
    pub opacity: Option<f64>,
    pub fill_opacity: Option<f64>,
    pub line_opacity: Option<f64>,
}

impl Style {
    /// Reads the styles of a statement. A comma parts two of them, but
    /// for one in brackets and for one after a `\`, which is a part of
    /// its value: `stroke-dasharray:5\,5`.
    pub(crate) fn read(text: &str) -> Style {
        let (mut style, mut one, mut depth) = (Style::default(), String::new(), 0usize);
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek() == Some(&',') => {
                    one.extend(chars.next());
                    continue;
                }
                ',' if depth == 0 => {
                    style.add(&one);
                    one.clear();
                    continue;
                }
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            one.push(c);
        }
        style.add(&one);
        style
    }

    /// Adds one style, `name:value`. A name that says nothing of a
    /// drawing and a value that does not read change nothing.
    pub(crate) fn add(&mut self, written: &str) {
        let Some((name, value)) = written.split_once(':') else {
            return;
        };
        let value = value.trim();
        let value = value.strip_suffix("!important").unwrap_or(value).trim();
        match name.trim() {
            "fill" => set(&mut self.fill, color::paint(value)),
            "stroke" => set(&mut self.line, color::paint(value)),
            "color" => set(&mut self.text, color::parse(value)),
            "stroke-width" => set(&mut self.width, length(value).map(|w| w.min(WIDEST))),
            "stroke-dasharray" => set(&mut self.dash, dash(value)),
            "font-weight" => set(
                &mut self.bold,
                match value {
                    "bold" | "bolder" => Some(true),
                    "normal" | "lighter" => Some(false),
                    _ => length(value).map(|weight| weight >= 600.0),
                },
            ),
            "font-style" => set(
                &mut self.italic,
                match value {
                    "italic" | "oblique" => Some(true),
                    "normal" => Some(false),
                    _ => None,
                },
            ),
            "text-decoration" => set(
                &mut self.underline,
                match value {
                    "underline" => Some(true),
                    "none" => Some(false),
                    _ => None,
                },
            ),
            "opacity" => set(&mut self.opacity, share(value)),
            "fill-opacity" => set(&mut self.fill_opacity, share(value)),
            "stroke-opacity" => set(&mut self.line_opacity, share(value)),
            _ => {}
        }
    }

    /// Puts the values of `over` in place of these.
    pub(crate) fn put(&mut self, over: &Style) {
        set(&mut self.fill, over.fill);
        set(&mut self.line, over.line);
        set(&mut self.text, over.text);
        set(&mut self.width, over.width);
        set(&mut self.dash, over.dash);
        set(&mut self.bold, over.bold);
        set(&mut self.italic, over.italic);
        set(&mut self.underline, over.underline);
        set(&mut self.opacity, over.opacity);
        set(&mut self.fill_opacity, over.fill_opacity);
        set(&mut self.line_opacity, over.line_opacity);
    }
}

fn set<T>(place: &mut Option<T>, value: Option<T>) {
    if value.is_some() {
        *place = value;
    }
}

/// A length in pixels, which has no sign: `4px`, `1.5`.
fn length(text: &str) -> Option<f64> {
    let number = text.strip_suffix("px").unwrap_or(text).trim();
    let plain = number.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let value = number.parse::<f64>().ok().filter(|_| plain)?;
    value.is_finite().then_some(value)
}

/// A part of one: `0.5` or `50%`.
fn share(text: &str) -> Option<f64> {
    let value = match text.strip_suffix('%') {
        Some(percent) => length(percent.trim())? / 100.0,
        None => length(text)?,
    };
    Some(value.min(1.0))
}

/// The first dash of a list and the gap after it, which is as long when
/// it is not written.
fn dash(text: &str) -> Option<[f64; 2]> {
    if text == "none" {
        return Some([0.0, 0.0]);
    }
    let mut parts = text.split([' ', ',']).filter(|part| !part.is_empty());
    let first = length(parts.next()?)?;
    let gap = parts.next().map_or(Some(first), length)?;
    let [first, gap] = [first, gap].map(|part| part.min(LONGEST_DASH));
    Some(if gap == 0.0 { [0.0, 0.0] } else { [first, gap] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_styles_of_a_box_are_read_into_values() {
        let style = Style::read("fill:#f9f,stroke: #333 ,stroke-width:4px,color:white !important");
        assert_eq!(style.fill, Some([0xff, 0x99, 0xff, 255]));
        assert_eq!(style.line, Some([0x33, 0x33, 0x33, 255]));
        assert_eq!(style.text, Some([255, 255, 255, 255]));
        assert_eq!(style.width, Some(4.0));
        let style = Style::read("font-weight:bold,font-style:italic,text-decoration:underline");
        assert_eq!(
            (style.bold, style.italic, style.underline),
            (Some(true), Some(true), Some(true))
        );
        assert_eq!(Style::read("font-weight:400").bold, Some(false));
        let style = Style::read("opacity:0.5,fill-opacity:30%,stroke-opacity:7");
        assert_eq!(
            (style.opacity, style.fill_opacity, style.line_opacity),
            (Some(0.5), Some(0.3), Some(1.0))
        );
    }

    #[test]
    fn a_comma_can_be_a_part_of_a_value() {
        let dash = |text: &str| Style::read(text).dash;
        assert_eq!(dash("stroke-dasharray: 5 3"), Some([5.0, 3.0]));
        assert_eq!(dash("stroke-dasharray:5\\,3,fill:red"), Some([5.0, 3.0]));
        assert_eq!(dash("stroke-dasharray:5"), Some([5.0, 5.0]));
        assert_eq!(dash("stroke-dasharray:0"), Some([0.0, 0.0]));
        assert_eq!(dash("stroke-dasharray:none"), Some([0.0, 0.0]));
        let style = Style::read("fill:rgb(1, 2, 3),stroke:red");
        assert_eq!(style.fill, Some([1, 2, 3, 255]));
        assert_eq!(style.line, Some([255, 0, 0, 255]));
    }

    #[test]
    fn a_value_that_does_not_read_changes_nothing() {
        for text in [
            "",
            ",,",
            "fill",
            "fill:",
            "fill:url(#a)",
            "stroke-width:-3px",
            "stroke-width:NaN",
            "stroke-width:inf",
            "stroke-width:2em",
            "stroke-width:",
            "stroke-dasharray:a b",
            "stroke-dasharray:-1 2",
            "opacity:half",
            "font-size:400px",
            "background:#fff",
        ] {
            assert_eq!(Style::read(text), Style::default(), "{text:?}");
        }
        // A number has a largest value.
        let long = "9".repeat(400);
        assert_eq!(Style::read(&format!("stroke-width:{long}px")).width, None);
        assert_eq!(Style::read("stroke-width:900px").width, Some(WIDEST));
        let dash = Style::read("stroke-dasharray:9999 2").dash;
        assert_eq!(dash, Some([LONGEST_DASH, 2.0]));
    }

    #[test]
    fn a_style_goes_over_another_by_its_values() {
        let mut style = Style::read("fill:red,stroke-width:3");
        style.put(&Style::read("fill:none,color:blue"));
        assert_eq!(style, Style::read("fill:none,stroke-width:3,color:blue"));
    }
}
