//! The text of a label, from the source to lines of styled pieces.
//!
//! A label of a Mermaid source can break its lines with `<br>` or
//! `\n`, write a character as a `#` code (`#quot;`, `#9829;`), and
//! carry a little inline HTML or, between backticks, a little markdown.
//! A small list of tags is read:
//!
//! - `<b>` and `<strong>`: bold
//! - `<i>` and `<em>`: italic
//! - `<u>`: underlined
//! - `<span style="color:…">`: the color the author wrote
//! - `<a href="…">`: its text, with no link
//!
//! Any other tag is taken out and its text kept, so that a label never
//! shows tags. The tags are read before the codes are decoded: a `<`
//! written as `#lt;` is text.

use crate::color;
use crate::shape::Color;

/// The distance between the baselines of two lines of a label, in the
/// units of the drawing at the text size of 14.
const LINE_HEIGHT: f64 = 18.0;
/// The text size the constants of mermaid-svg are set for.
pub(crate) const BASE_SIZE: f64 = 14.0;

/// The distance between the baselines of two lines at `size`.
pub(crate) fn line_height(size: f64) -> f64 {
    LINE_HEIGHT * size / BASE_SIZE
}

/// One piece of a line, in one style.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub color: Option<Color>,
}

impl Span {
    fn styled_like(&self, style: &Style) -> bool {
        self.bold == style.bold
            && self.italic == style.italic
            && self.underline == style.underline
            && self.color == style.color
    }
}

#[derive(Clone, Default)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    color: Option<Color>,
}

/// The lines of a label, each a list of pieces. A label with no break
/// and no markup is one line of one piece.
pub(crate) fn lines(content: &str) -> Vec<Vec<Span>> {
    // The backticks of a markdown string wrap the whole label, its line
    // breaks included: they are looked for before the label is split.
    if let Some(inner) = fenced_markdown(content) {
        parse_markdown_lines(&split_label_lines(inner))
    } else {
        parse_lines(&split_label_lines(content))
    }
}

/// Splits a label at the breaks Mermaid reads: `<br>`, `<br/>` and
/// `<br />` in any case, a line feed, and the two characters `\n` as a
/// source writes them. Each line is trimmed.
pub(crate) fn split_label_lines(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut lines: Vec<&str> = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\n' {
            lines.push(s[start..i].trim());
            i += 1;
            start = i;
        } else if b[i] == b'\\' && i + 1 < b.len() && b[i + 1] == b'n' {
            lines.push(s[start..i].trim());
            i += 2;
            start = i;
        } else if let Some(len) = match_br(&b[i..]) {
            lines.push(s[start..i].trim());
            i += len;
            start = i;
        } else {
            i += 1;
        }
    }
    lines.push(s[start..].trim());
    lines
}

/// The length of a `<br>` tag at the start of `b`: `<br`, spaces, an
/// optional `/`, spaces, `>`.
fn match_br(b: &[u8]) -> Option<usize> {
    if b.len() < 4 || b[0] != b'<' {
        return None;
    }
    if !b[1].eq_ignore_ascii_case(&b'b') || !b[2].eq_ignore_ascii_case(&b'r') {
        return None;
    }
    let mut j = 3;
    while j < b.len() && b[j].is_ascii_whitespace() {
        j += 1;
    }
    if j < b.len() && b[j] == b'/' {
        j += 1;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
    }
    if j < b.len() && b[j] == b'>' {
        Some(j + 1)
    } else {
        None
    }
}

/// Decodes the text of a label as Mermaid does before it draws it: the
/// `$$` of a formula are taken off, then the `#` codes are read.
/// Mermaid's codes open with `#`, not `&`: `#quot;` is `"`, `#35;` is
/// `#`, `#9829;` and `#x2665;` are `♥`.
pub(crate) fn decode_label(s: &str) -> String {
    decode_entities(&strip_math(s))
}

/// Takes the `$$` off a formula and keeps what is between them: the
/// crate sets no math. A `$$` with no second one stays.
fn strip_math(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains("$$") {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("$$") {
        match rest[start + 2..].find("$$") {
            Some(end_rel) => {
                out.push_str(&rest[..start]);
                out.push_str(rest[start + 2..start + 2 + end_rel].trim());
                rest = &rest[start + 2 + end_rel + 2..];
            }
            None => break,
        }
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(ch) = rest.chars().next() {
        if ch == '#' {
            if let Some((decoded, len)) = decode_entity(rest) {
                out.push(decoded);
                rest = &rest[len..];
                continue;
            }
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// The character of the `#…;` code at the start of `s`, with the bytes
/// the code takes.
fn decode_entity(s: &str) -> Option<(char, usize)> {
    let body = s.strip_prefix('#')?;
    let end = body.find(';')?;
    let token = &body[..end];
    if token.is_empty() || token.len() > 10 {
        return None;
    }
    let len = 1 + end + 1;
    let ch = if let Some(hex) = token.strip_prefix(['x', 'X']) {
        char::from_u32(u32::from_str_radix(hex, 16).ok()?)?
    } else if token.bytes().all(|c| c.is_ascii_digit()) {
        char::from_u32(token.parse().ok()?)?
    } else {
        match token {
            "quot" => '"',
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "apos" => '\'',
            "nbsp" => '\u{a0}',
            "hearts" => '♥',
            "colon" => ':',
            "semi" => ';',
            _ => return None,
        }
    };
    Some((ch, len))
}

/// Reads the lines of a label that is no markdown string. The open tags
/// are kept from one line to the next: `<b>a<br>b</b>` is bold on both
/// lines.
fn parse_lines(lines: &[&str]) -> Vec<Vec<Span>> {
    let mut cur = Style::default();
    let mut stack: Vec<(String, Style)> = Vec::new();
    lines
        .iter()
        .map(|line| parse_line(line, &mut cur, &mut stack))
        .collect()
}

/// Reads one line with the style and the open tags the lines before
/// left.
fn parse_line(line: &str, cur: &mut Style, stack: &mut Vec<(String, Style)>) -> Vec<Span> {
    // A line that is a markdown string of its own reads its marks and
    // leaves the open tags as they are.
    if let Some(inner) = fenced_markdown(line) {
        return parse_markdown_line(inner, &mut Style::default());
    }
    let mut spans: Vec<Span> = Vec::new();
    let mut buf = String::new();
    let mut rest = line;
    while let Some(ch) = rest.chars().next() {
        if ch == '<' {
            if let Some((tag, len)) = parse_tag(rest) {
                flush(&mut spans, &mut buf, cur);
                apply_tag(&tag, cur, stack);
                rest = &rest[len..];
                continue;
            }
        }
        buf.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    flush(&mut spans, &mut buf, cur);
    if spans.is_empty() {
        spans.push(Span::default());
    }
    spans
}

/// The text between the backticks of a markdown string, when `s` is
/// one.
fn fenced_markdown(s: &str) -> Option<&str> {
    s.trim().strip_prefix('`')?.strip_suffix('`')
}

/// Reads the lines of a markdown string: `**` and `__` switch bold, `*`
/// and `_` switch italic, and a style left open goes on on the next
/// line.
fn parse_markdown_lines(lines: &[&str]) -> Vec<Vec<Span>> {
    let mut cur = Style::default();
    lines
        .iter()
        .map(|line| parse_markdown_line(line, &mut cur))
        .collect()
}

fn parse_markdown_line(inner: &str, cur: &mut Style) -> Vec<Span> {
    let b = inner.as_bytes();
    let mut spans: Vec<Span> = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    while i < b.len() {
        if (b[i] == b'*' || b[i] == b'_') && i + 1 < b.len() && b[i + 1] == b[i] {
            flush(&mut spans, &mut buf, cur);
            cur.bold = !cur.bold;
            i += 2;
        } else if b[i] == b'*' || b[i] == b'_' {
            flush(&mut spans, &mut buf, cur);
            cur.italic = !cur.italic;
            i += 1;
        } else {
            // `i` is at the start of a character: a mark is one byte,
            // and the other branch steps a whole character.
            let Some(ch) = inner[i..].chars().next() else {
                break;
            };
            buf.push(ch);
            i += ch.len_utf8();
        }
    }
    flush(&mut spans, &mut buf, cur);
    if spans.is_empty() {
        spans.push(Span::default());
    }
    spans
}

/// Ends the piece being read: its text is decoded, and it joins the
/// piece before it when both have one style.
fn flush(spans: &mut Vec<Span>, buf: &mut String, cur: &Style) {
    if buf.is_empty() {
        return;
    }
    let text = decode_label(buf);
    buf.clear();
    if let Some(last) = spans.last_mut() {
        if last.styled_like(cur) {
            last.text.push_str(&text);
            return;
        }
    }
    spans.push(Span {
        text,
        bold: cur.bold,
        italic: cur.italic,
        underline: cur.underline,
        color: cur.color,
    });
}

struct Tag {
    close: bool,
    self_closing: bool,
    name: String,
    attrs: String,
}

/// Reads one HTML tag at the start of `s`, with the bytes it takes.
/// None when the `<` opens no tag, and it is then text. A tag is `<`, an
/// optional `/`, a name that starts with a letter, attributes, an
/// optional `/`, and `>`.
fn parse_tag(s: &str) -> Option<(Tag, usize)> {
    let b = s.as_bytes();
    if b.is_empty() || b[0] != b'<' {
        return None;
    }
    let mut j = 1;
    let close = j < b.len() && b[j] == b'/';
    if close {
        j += 1;
    }
    let name_start = j;
    if j >= b.len() || !b[j].is_ascii_alphabetic() {
        return None;
    }
    while j < b.len() && b[j].is_ascii_alphanumeric() {
        j += 1;
    }
    let name = s[name_start..j].to_string();
    // The attributes end at the first `>` outside quotes: a `>` in a
    // value (`title="a>b"`) does not close the tag.
    let attr_start = j;
    let mut quote: Option<u8> = None;
    while j < b.len() {
        let c = b[j];
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => {
                if c == b'"' || c == b'\'' {
                    quote = Some(c);
                } else if c == b'>' {
                    break;
                }
            }
        }
        j += 1;
    }
    if j >= b.len() {
        return None;
    }
    let mut attrs = s[attr_start..j].trim();
    let self_closing = attrs.ends_with('/');
    if self_closing {
        attrs = attrs[..attrs.len() - 1].trim_end();
    }
    Some((
        Tag {
            close,
            self_closing,
            name,
            attrs: attrs.to_string(),
        },
        j + 1,
    ))
}

fn apply_tag(tag: &Tag, cur: &mut Style, stack: &mut Vec<(String, Style)>) {
    let name = tag.name.to_ascii_lowercase();
    if tag.close {
        if let Some(pos) = stack.iter().rposition(|(n, _)| *n == name) {
            *cur = stack[pos].1.clone();
            stack.truncate(pos);
        }
        return;
    }
    let saved = cur.clone();
    let recognized = match name.as_str() {
        "b" | "strong" => {
            cur.bold = true;
            true
        }
        "i" | "em" => {
            cur.italic = true;
            true
        }
        "u" => {
            cur.underline = true;
            true
        }
        "span" => {
            if let Some(color) = style_color(&tag.attrs) {
                cur.color = Some(color);
            }
            true
        }
        // A link: its text is kept, and a diagram follows no link.
        "a" => true,
        _ => false,
    };
    // A tag that closes itself (`<b/>`) styles nothing. A tag that is
    // not read is never open, so its closing tag changes nothing.
    if recognized && !tag.self_closing {
        stack.push((name, saved));
    } else if tag.self_closing {
        *cur = saved;
    }
}

/// The color of a `style="…"` attribute, when it has one the crate
/// reads.
fn style_color(attrs: &str) -> Option<Color> {
    let style = attr_value(attrs, "style")?;
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case("color") {
            return color::parse(v);
        }
    }
    None
}

/// The value of the attribute `key` among the attributes of a tag,
/// between double or single quotes.
fn attr_value(attrs: &str, key: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find(key) {
        let at = from + rel;
        // A key starts a word: `href` is not found inside another name.
        let boundary = at == 0 || !lower.as_bytes()[at - 1].is_ascii_alphanumeric();
        let after = &attrs[at + key.len()..];
        let trimmed = after.trim_start();
        if boundary && trimmed.starts_with('=') {
            let rest = trimmed[1..].trim_start();
            let mut chars = rest.chars();
            let quote = chars.next()?;
            if quote == '"' || quote == '\'' {
                let val = chars.as_str();
                let end = val.find(quote)?;
                return Some(val[..end].to_string());
            }
        }
        from = at + key.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Span {
        Span {
            text: text.to_string(),
            ..Span::default()
        }
    }

    /// The pieces of a label of one line.
    fn parse_spans(line: &str) -> Vec<Span> {
        let mut parsed = lines(line);
        assert_eq!(parsed.len(), 1, "one line: {line:?}");
        parsed.remove(0)
    }

    #[test]
    fn splits_labels_on_br_and_newlines() {
        assert_eq!(split_label_lines("one line"), vec!["one line"]);
        assert_eq!(split_label_lines("a<br>b"), vec!["a", "b"]);
        assert_eq!(split_label_lines("a<br/>b<br />c"), vec!["a", "b", "c"]);
        assert_eq!(split_label_lines("a<BR/>b"), vec!["a", "b"]);
        assert_eq!(split_label_lines("a<br  / >b"), vec!["a", "b"]);
        assert_eq!(split_label_lines("a\nb"), vec!["a", "b"]);
        assert_eq!(split_label_lines("a\\nb"), vec!["a", "b"]);
        assert_eq!(split_label_lines("a <br/> b"), vec!["a", "b"]);
    }

    #[test]
    fn br_not_matched_inside_words() {
        assert_eq!(split_label_lines("abrupt"), vec!["abrupt"]);
        assert_eq!(split_label_lines("<break>"), vec!["<break>"]);
    }

    #[test]
    fn decodes_entity_codes() {
        assert_eq!(decode_label("a #quot;b#quot; c"), "a \"b\" c");
        assert_eq!(decode_label("#35; hash"), "# hash");
        assert_eq!(decode_label("#9829; and #x2665;"), "♥ and ♥");
        assert_eq!(decode_label("a #lt; b #gt; c"), "a < b > c");
        // Not a code: left as it is.
        assert_eq!(decode_label("C#Sharp"), "C#Sharp");
        assert_eq!(decode_label("#notclosed"), "#notclosed");
        // A number that is no character, and a code cut inside a
        // character of several bytes.
        assert_eq!(decode_label("#xD800; #1114112;"), "#xD800; #1114112;");
        assert_eq!(decode_label("#é;"), "#é;");
    }

    #[test]
    fn strips_math_fences() {
        assert_eq!(decode_label("$$x^2$$"), "x^2");
        assert_eq!(decode_label("a $$x + y$$ b"), "a x + y b");
        // A lone `$$` stays, and so does a price.
        assert_eq!(decode_label("cost is $$"), "cost is $$");
        assert_eq!(decode_label("$5 and $10"), "$5 and $10");
    }

    #[test]
    fn leaves_markdown_marks_of_a_plain_label() {
        assert_eq!(decode_label("snake_case"), "snake_case");
        assert_eq!(decode_label("a * b"), "a * b");
        assert_eq!(parse_spans("snake_case"), vec![plain("snake_case")]);
    }

    #[test]
    fn plain_label_is_single_unstyled_span() {
        assert_eq!(parse_spans("hello world"), vec![plain("hello world")]);
    }

    #[test]
    fn bold_italic_underline() {
        assert_eq!(
            parse_spans("<b>x</b>"),
            vec![Span {
                text: "x".into(),
                bold: true,
                ..Span::default()
            }]
        );
        assert!(parse_spans("<i>x</i>")[0].italic);
        assert!(parse_spans("<em>x</em>")[0].italic);
        assert!(parse_spans("<strong>x</strong>")[0].bold);
        assert!(parse_spans("<u>x</u>")[0].underline);
    }

    #[test]
    fn mixed_and_nested_runs() {
        let spans = parse_spans("a<b>b<i>c</i></b>d");
        assert_eq!(spans.len(), 4);
        assert_eq!(spans[0], plain("a"));
        assert!(spans[1].bold && !spans[1].italic);
        assert!(spans[2].bold && spans[2].italic);
        assert_eq!(spans[3], plain("d"));
    }

    #[test]
    fn span_color_and_link() {
        let s = parse_spans("<span style=\"color:#f00\">r</span>");
        assert_eq!(s[0].color, Some([255, 0, 0, 255]));
        // A color the crate does not read leaves the piece plain.
        assert_eq!(
            parse_spans("<span style=\"color:red\">r</span>"),
            vec![plain("r")]
        );
        // A link keeps its text.
        assert_eq!(parse_spans("<a href=\"https://x\">y</a>"), vec![plain("y")]);
    }

    #[test]
    fn unknown_tags_are_stripped_not_escaped() {
        assert_eq!(parse_spans("a<div>b</div>c"), vec![plain("abc")]);
        assert_eq!(parse_spans("<script>x</script>y"), vec![plain("xy")]);
    }

    #[test]
    fn bare_angle_brackets_stay_literal() {
        assert_eq!(parse_spans("a < b"), vec![plain("a < b")]);
        assert_eq!(parse_spans("x <"), vec![plain("x <")]);
    }

    #[test]
    fn entities_decode_inside_runs() {
        // `#gt;` is no tag: it is decoded after the tags are read.
        assert_eq!(parse_spans("a #lt;b#gt; c"), vec![plain("a <b> c")]);
        assert_eq!(parse_spans("<b>#hearts;</b>")[0].text, "♥");
    }

    #[test]
    fn markdown_string_emphasis_becomes_styled_spans() {
        let bold = parse_spans("`**bold**`");
        assert_eq!(
            bold,
            vec![Span {
                text: "bold".into(),
                bold: true,
                ..Span::default()
            }]
        );
        let italic = parse_spans("`*it*`");
        assert!(italic[0].italic && !italic[0].bold);
        assert!(parse_spans("`__b__`")[0].bold);
        assert!(parse_spans("`_i_`")[0].italic);
    }

    #[test]
    fn markdown_string_mixes_plain_and_emphasis() {
        let spans = parse_spans("`a **b** c`");
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0], plain("a "));
        assert!(spans[1].bold && spans[1].text == "b");
        assert_eq!(spans[2], plain(" c"));
    }

    #[test]
    fn markdown_string_nests_bold_and_italic() {
        let spans = parse_spans("`**b _bi_**`");
        assert!(spans[0].bold && !spans[0].italic);
        let bi = spans.iter().find(|s| s.text == "bi").unwrap();
        assert!(bi.bold && bi.italic);
    }

    #[test]
    fn plain_fenced_string_is_single_span() {
        assert_eq!(parse_spans("`plain`"), vec![plain("plain")]);
    }

    #[test]
    fn a_markdown_string_of_several_lines_keeps_its_style() {
        // The backticks wrap the whole label, and a bold left open goes
        // on after the break.
        let parsed = lines("`**one\ntwo** three`");
        assert_eq!(parsed.len(), 2);
        assert!(parsed[0][0].bold && parsed[0][0].text == "one");
        assert!(parsed[1][0].bold && parsed[1][0].text == "two");
        assert_eq!(parsed[1][1], plain(" three"));
    }

    #[test]
    fn tag_stack_carries_across_lines() {
        let parsed = lines("<b>line1<br>line2</b><br>plain");
        assert!(parsed[0][0].bold);
        assert!(parsed[1][0].bold);
        assert!(!parsed[2][0].bold);
    }

    #[test]
    fn quoted_gt_in_attr_does_not_close_early() {
        let s = parse_spans("<span style=\"color:#f00\" title=\"a>b\">z</span>");
        assert_eq!(s[0].text, "z");
        assert_eq!(s[0].color, Some([255, 0, 0, 255]));
    }

    #[test]
    fn an_empty_line_keeps_its_row() {
        let parsed = lines("a<br><br>b");
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[1], vec![Span::default()]);
    }

    #[test]
    fn characters_of_several_bytes_are_read_whole() {
        assert_eq!(parse_spans("漢<b>字</b>é"), {
            let mut bold = plain("字");
            bold.bold = true;
            vec![plain("漢"), bold, plain("é")]
        });
        assert_eq!(parse_spans("`漢 **字** é`").len(), 3);
        assert_eq!(parse_spans("<é>"), vec![plain("<é>")]);
    }
}
