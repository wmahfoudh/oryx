//! The colors an author writes in a diagram.

use crate::shape::Color;

/// Reads a color as CSS writes it: a name (`green`), `#rgb`, `#rgba`,
/// `#rrggbb`, `#rrggbbaa`, `rgb(…)` and `hsl(…)`, with an opacity or
/// not. The numbers are between commas, or between spaces with a `/`
/// before the opacity. None for any other text: the part then keeps the
/// color the host gives it.
pub(crate) fn parse(text: &str) -> Option<Color> {
    let lower = text.trim().to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#') {
        return parse_hex(hex);
    }
    if let Some((form, rest)) = lower.split_once('(') {
        return parse_form(form, rest.strip_suffix(')')?);
    }
    if lower == "transparent" {
        return Some([0; 4]);
    }
    let name = lower.replace("grey", "gray");
    let at = NAMES.binary_search_by_key(&name.as_str(), |(name, _)| name);
    let [_, r, g, b] = NAMES[at.ok()?].1.to_be_bytes();
    Some([r, g, b, 255])
}

/// Reads the color of a fill or of a line: a color, or `none`, which
/// draws nothing, as in CSS. A text is read with `parse`, where `none`
/// is no color: the text would disappear.
pub(crate) fn paint(text: &str) -> Option<Color> {
    if text.trim().eq_ignore_ascii_case("none") {
        return Some([0; 4]);
    }
    parse(text)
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

/// Reads what is between the parentheses of `rgb(…)` or `hsl(…)`.
fn parse_form(form: &str, inner: &str) -> Option<Color> {
    let parts: Vec<&str> = if inner.contains(',') {
        inner.split(',').collect()
    } else {
        let (main, alpha) = match inner.split_once('/') {
            Some((main, alpha)) => (main, Some(alpha)),
            None => (inner, None),
        };
        main.split_whitespace().chain(alpha).collect()
    };
    let (&[a, b, c], alpha) = match parts.as_slice() {
        [a, b, c] => (&[*a, *b, *c], None),
        [a, b, c, alpha] => (&[*a, *b, *c], Some(*alpha)),
        _ => return None,
    };
    let byte = |share: f64| (share * 255.0).round() as u8;
    let alpha = byte(alpha.map_or(Some(1.0), |alpha| share(alpha, 1.0))?);
    let [r, g, b] = match form {
        "rgb" | "rgba" => [share(a, 255.0)?, share(b, 255.0)?, share(c, 255.0)?],
        "hsl" | "hsla" => {
            let turn = finite(a.trim().trim_end_matches("deg"))?;
            from_hsl(
                turn.rem_euclid(360.0) / 30.0,
                share(b, 1.0)?,
                share(c, 1.0)?,
            )
        }
        _ => return None,
    };
    Some([byte(r), byte(g), byte(b), alpha])
}

fn finite(text: &str) -> Option<f64> {
    let value: f64 = text.trim().parse().ok()?;
    value.is_finite().then_some(value)
}

/// A number as a share of `whole`, or a percentage, from 0 to 1.
fn share(text: &str, whole: f64) -> Option<f64> {
    let share = match text.trim().strip_suffix('%') {
        Some(percent) => finite(percent)? / 100.0,
        None => finite(text)? / whole,
    };
    Some(share.clamp(0.0, 1.0))
}

/// Red, green and blue from a hue in twelfths of a turn, a saturation
/// and a lightness, by the formula of CSS Color 4.
fn from_hsl(hue: f64, saturation: f64, lightness: f64) -> [f64; 3] {
    let reach = saturation * lightness.min(1.0 - lightness);
    [0.0, 8.0, 4.0].map(|offset| {
        let k = (offset + hue) % 12.0;
        lightness - reach * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    })
}

/// The names of CSS Color 4, in the order of the alphabet. A name with
/// `grey` is the one with `gray`.
#[rustfmt::skip]
const NAMES: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff),
    ("antiquewhite", 0xfaebd7),
    ("aqua", 0x00ffff),
    ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc),
    ("bisque", 0xffe4c4),
    ("black", 0x000000),
    ("blanchedalmond", 0xffebcd),
    ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2),
    ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e),
    ("coral", 0xff7f50),
    ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc),
    ("crimson", 0xdc143c),
    ("cyan", 0x00ffff),
    ("darkblue", 0x00008b),
    ("darkcyan", 0x008b8b),
    ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400),
    ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00),
    ("darkorchid", 0x9932cc),
    ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f),
    ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969),
    ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222),
    ("floralwhite", 0xfffaf0),
    ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc),
    ("ghostwhite", 0xf8f8ff),
    ("gold", 0xffd700),
    ("goldenrod", 0xdaa520),
    ("gray", 0x808080),
    ("green", 0x008000),
    ("greenyellow", 0xadff2f),
    ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082),
    ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd),
    ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2),
    ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90),
    ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899),
    ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0),
    ("lime", 0x00ff00),
    ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff),
    ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa),
    ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead),
    ("navy", 0x000080),
    ("oldlace", 0xfdf5e6),
    ("olive", 0x808000),
    ("olivedrab", 0x6b8e23),
    ("orange", 0xffa500),
    ("orangered", 0xff4500),
    ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f),
    ("pink", 0xffc0cb),
    ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6),
    ("purple", 0x800080),
    ("rebeccapurple", 0x663399),
    ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee),
    ("sienna", 0xa0522d),
    ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd),
    ("slategray", 0x708090),
    ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f),
    ("tan", 0xd2b48c),
    ("teal", 0x008080),
    ("thistle", 0xd8bfd8),
    ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee),
    ("wheat", 0xf5deb3),
    ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00),
    ("yellowgreen", 0x9acd32),
];

#[cfg(test)]
mod tests {
    use super::{paint, parse, NAMES};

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
        assert_eq!(parse("rgb(100% 60% 0% / 50%)"), Some([255, 153, 0, 128]));
    }

    #[test]
    fn reads_the_hsl_forms() {
        assert_eq!(parse("hsl(0, 0%, 80%)"), Some([204, 204, 204, 255]));
        assert_eq!(parse("hsl(120deg 100% 25%)"), Some([0, 128, 0, 255]));
        assert_eq!(parse("hsla(-120, 100%, 50%, 0.5)"), Some([0, 0, 255, 128]));
    }

    #[test]
    fn reads_the_names() {
        assert_eq!(parse("green"), Some([0, 128, 0, 255]));
        assert_eq!(parse(" Red "), Some([255, 0, 0, 255]));
        assert_eq!(parse("SlateGrey"), parse("slategray"));
        assert_eq!(parse("transparent"), Some([0, 0, 0, 0]));
        // A search by halves asks for the order.
        assert!(NAMES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for (name, _) in NAMES {
            assert!(parse(name).is_some(), "{name}");
        }
    }

    #[test]
    fn a_fill_or_a_line_can_be_none() {
        assert_eq!(paint(" None "), Some([0; 4]));
        assert_eq!(paint("green"), parse("green"));
        assert_eq!(paint("nothing"), None);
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
            "reddish",
            "none",
            "rgb(1, 2)",
            "rgb(1, 2, 3, 4, 5)",
            "rgb(a, b, c)",
            "rgb(1, 2, NaN)",
            "rgba(1, 2, 3, inf)",
            "rgb(1, 2, 3",
            "hsl(1, 2)",
            "lab(1 2 3)",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }
}
