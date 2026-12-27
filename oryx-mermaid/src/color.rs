//! The colors an author writes in a diagram.

use crate::shape::Color;

/// Reads a color as CSS writes it: `#rgb`, `#rgba`, `#rrggbb`,
/// `#rrggbbaa`, `rgb(r, g, b)` and `rgba(r, g, b, a)`. None for any
/// other text: the part then keeps the color the host gives it.
pub(crate) fn parse(text: &str) -> Option<Color> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        return parse_hex(hex);
    }
    let lower = text.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let mut parts = inner.split(',').map(str::trim);
    let mut channel = || -> Option<u8> {
        let value: f64 = parts.next()?.parse().ok()?;
        value
            .is_finite()
            .then(|| value.clamp(0.0, 255.0).round() as u8)
    };
    let (r, g, b) = (channel()?, channel()?, channel()?);
    let alpha = match parts.next() {
        None => 255,
        Some(text) => {
            let value: f64 = text.parse().ok()?;
            if !value.is_finite() {
                return None;
            }
            (value.clamp(0.0, 1.0) * 255.0).round() as u8
        }
    };
    if parts.next().is_some() {
        return None;
    }
    Some([r, g, b, alpha])
}

fn parse_hex(hex: &str) -> Option<Color> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |at: usize| u8::from_str_radix(&hex[at..at + 1], 16).ok();
    let pair = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    match hex.len() {
        3 => Some([digit(0)? * 17, digit(1)? * 17, digit(2)? * 17, 255]),
        4 => Some([
            digit(0)? * 17,
            digit(1)? * 17,
            digit(2)? * 17,
            digit(3)? * 17,
        ]),
        6 => Some([pair(0)?, pair(2)?, pair(4)?, 255]),
        8 => Some([pair(0)?, pair(2)?, pair(4)?, pair(6)?]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn reads_the_hex_forms() {
        assert_eq!(parse("#f90"), Some([255, 153, 0, 255]));
        assert_eq!(parse("#f908"), Some([255, 153, 0, 136]));
        assert_eq!(parse(" #FF9900 "), Some([255, 153, 0, 255]));
        assert_eq!(parse("#ff990080"), Some([255, 153, 0, 128]));
    }

    #[test]
    fn reads_the_rgb_forms() {
        assert_eq!(parse("rgb(255, 153, 0)"), Some([255, 153, 0, 255]));
        assert_eq!(parse("RGBA(255,153,0,0.5)"), Some([255, 153, 0, 128]));
        assert_eq!(parse("rgb(300, -4, 0)"), Some([255, 0, 0, 255]));
    }

    #[test]
    fn refuses_what_is_no_color() {
        for text in [
            "",
            "#",
            "#12",
            "#12345",
            "#ggg",
            "#é12",
            "red",
            "rgb(1, 2)",
            "rgb(1, 2, 3, 4, 5)",
            "rgb(a, b, c)",
            "rgb(1, 2, NaN)",
            "rgba(1, 2, 3, inf)",
            "rgb(1, 2, 3",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }
}
