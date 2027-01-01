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
//! Any other tag of HTML is taken out and its text kept. A `<` that
//! opens no tag of HTML is text, so `Vec<String>` is shown whole. The
//! tags are read before the codes are decoded: a `<` written as `#lt;`
//! is text.
//!
//! A label is read in one pass, whatever it holds: a label is a part of
//! a file the host shows, and its reading time follows its length.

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
/// source writes them. Each line is trimmed. A written `\n` inside a
/// formula, from a `$$` to the next one, belongs to the formula, as in
/// Mermaid: `$$a \neq b$$` is one line.
pub(crate) fn split_label_lines(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut lines: Vec<&str> = Vec::new();
    let mut start = 0;
    let mut i = 0;
    // Where the formula that holds `i` ends.
    let mut formula_end = 0;
    // A `$$` with no second one is no formula, and no `$$` after it has
    // a second one either: the search is made once.
    let mut formulas = true;
    while i < b.len() {
        if formulas && i >= formula_end && b[i] == b'$' && b.get(i + 1) == Some(&b'$') {
            match s[i + 2..].find("$$") {
                Some(len) => formula_end = i + 2 + len + 2,
                None => formulas = false,
            }
        }
        if b[i] == b'\n' {
            lines.push(s[start..i].trim());
            i += 1;
            start = i;
        } else if i >= formula_end && b[i] == b'\\' && i + 1 < b.len() && b[i + 1] == b'n' {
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
                out.push(on_one_line(decoded));
                rest = &rest[len..];
                continue;
            }
        }
        out.push(on_one_line(ch));
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// A character as a text of one line has it: a line break is a space.
/// A code can write one (`#10;`) and the source can hold a separator of
/// Unicode, and a host's measurer is told that a text has no line
/// break (`Measure::text`).
fn on_one_line(ch: char) -> char {
    match ch {
        '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => ' ',
        _ => ch,
    }
}

/// The longest name or number of a `#…;` code, in bytes.
const CODE_MOST: usize = 10;

/// The character of the `#…;` code at the start of `s`, with the bytes
/// the code takes.
fn decode_entity(s: &str) -> Option<(char, usize)> {
    let body = s.strip_prefix('#')?;
    // A code is ten bytes at most: its `;` is looked for no further,
    // or a label of `#` would be read once per `#`.
    let end = body
        .as_bytes()
        .iter()
        .take(CODE_MOST + 1)
        .position(|c| *c == b';')?;
    let token = &body[..end];
    if token.is_empty() {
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
    let mut open = Open::default();
    lines
        .iter()
        .map(|line| parse_line(line, &mut cur, &mut open))
        .collect()
}

/// Reads one line with the style and the open tags the lines before
/// left.
fn parse_line(line: &str, cur: &mut Style, open: &mut Open) -> Vec<Span> {
    // A line that is a markdown string of its own reads its marks and
    // leaves the open tags as they are.
    if let Some(inner) = fenced_markdown(line) {
        return parse_markdown_line(inner, &mut Style::default());
    }
    let mut spans: Vec<Span> = Vec::new();
    let mut buf = String::new();
    let mut ends = Ends::default();
    let mut at = 0;
    while let Some(ch) = line[at..].chars().next() {
        if ch == '<' {
            if let Some((tag, len)) = parse_tag(line, at, &mut ends) {
                flush(&mut spans, &mut buf, cur);
                apply_tag(&tag, cur, open);
                at += len;
                continue;
            }
        }
        buf.push(ch);
        at += ch.len_utf8();
    }
    flush(&mut spans, &mut buf, cur);
    if spans.is_empty() {
        spans.push(Span::default());
    }
    spans
}

/// The text between the backticks of a markdown string, when `s` is
/// one.
pub(crate) fn fenced_markdown(s: &str) -> Option<&str> {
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

/// The names of HTML that a label can hold as tags, in lower case. A
/// name outside the list opens no tag: its `<` is text.
const HTML_NAMES: &[&str] = &[
    "a",
    "abbr",
    "address",
    "area",
    "article",
    "aside",
    "audio",
    "b",
    "base",
    "bdi",
    "bdo",
    "big",
    "blockquote",
    "body",
    "br",
    "button",
    "canvas",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "data",
    "datalist",
    "dd",
    "del",
    "details",
    "dfn",
    "dialog",
    "div",
    "dl",
    "dt",
    "em",
    "embed",
    "fieldset",
    "figcaption",
    "figure",
    "font",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "i",
    "iframe",
    "img",
    "input",
    "ins",
    "kbd",
    "label",
    "legend",
    "li",
    "link",
    "main",
    "map",
    "mark",
    "menu",
    "meta",
    "meter",
    "nav",
    "noscript",
    "object",
    "ol",
    "optgroup",
    "option",
    "output",
    "p",
    "picture",
    "pre",
    "progress",
    "q",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "script",
    "search",
    "section",
    "select",
    "slot",
    "small",
    "source",
    "span",
    "strike",
    "strong",
    "style",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "template",
    "textarea",
    "tfoot",
    "th",
    "thead",
    "time",
    "title",
    "tr",
    "track",
    "tt",
    "u",
    "ul",
    "var",
    "video",
    "wbr",
];

/// The longest name of HTML, in bytes.
const HTML_NAME_MOST: usize = 10;

/// The tags that change the text after them. A closing tag closes the
/// tag of its own name.
const STYLED: [&str; 7] = ["b", "strong", "i", "em", "u", "span", "a"];

/// The name of HTML that `name` writes. A tag is written in lower case
/// or in capitals: `Option` and `Map` are the types of a program.
fn html_name(name: &str) -> Option<&'static str> {
    let b = name.as_bytes();
    if b.len() > HTML_NAME_MOST {
        return None;
    }
    let lower = !b.iter().any(u8::is_ascii_uppercase);
    let upper = !b.iter().any(u8::is_ascii_lowercase);
    if !lower && !upper {
        return None;
    }
    HTML_NAMES
        .iter()
        .copied()
        .find(|html| html.eq_ignore_ascii_case(name))
}

/// A search for the end of a tag is outside quotes, inside `"…"` or
/// inside `'…'`.
const OUTSIDE: usize = 0;
const DOUBLE: usize = 1;
const SINGLE: usize = 2;

/// What the reader of a line knows of the ends of its tags. A search
/// for the `>` of a tag goes to the end of the line when there is none,
/// so a line of `<a ` would be read once per tag. `none[state]` says
/// that a search in that state at the byte `at` finds no `>`. The marks
/// follow the reading: a quote moves a search from one state to
/// another.
#[derive(Default)]
struct Ends {
    at: usize,
    none: [bool; 3],
}

impl Ends {
    /// The index of the `>` that ends a tag whose attributes start at
    /// `from`: the first one outside quotes, so a `>` in a value
    /// (`title="a>b"`) does not end the tag. A line asks its ends from
    /// left to right.
    fn find(&mut self, b: &[u8], from: usize) -> Option<usize> {
        debug_assert!(from >= self.at, "a line asks its ends from left to right");
        if self.none.contains(&true) {
            for &c in b.get(self.at..from).unwrap_or_default() {
                match c {
                    b'"' => self.none.swap(OUTSIDE, DOUBLE),
                    b'\'' => self.none.swap(OUTSIDE, SINGLE),
                    _ => {}
                }
            }
        }
        self.at = self.at.max(from);
        if self.none[OUTSIDE] {
            return None;
        }
        let mut state = OUTSIDE;
        for (index, &c) in b.iter().enumerate().skip(from) {
            match (state, c) {
                (OUTSIDE, b'>') => return Some(index),
                (OUTSIDE, b'"') => state = DOUBLE,
                (OUTSIDE, b'\'') => state = SINGLE,
                (DOUBLE, b'"') | (SINGLE, b'\'') => state = OUTSIDE,
                _ => {}
            }
        }
        self.none[OUTSIDE] = true;
        None
    }
}

struct Tag<'a> {
    close: bool,
    self_closing: bool,
    /// The name, as HTML writes it.
    name: &'static str,
    attrs: &'a str,
}

/// Reads the tag of HTML that starts at the byte `start` of `line`, a
/// `<`, with the bytes it takes. None when the `<` opens no tag, and it
/// is then text. A tag is `<`, an optional `/`, a name of HTML,
/// attributes, an optional `/`, and `>`.
fn parse_tag<'a>(line: &'a str, start: usize, ends: &mut Ends) -> Option<(Tag<'a>, usize)> {
    let b = line.as_bytes();
    let mut j = start + 1;
    let close = b.get(j) == Some(&b'/');
    if close {
        j += 1;
    }
    let name_start = j;
    while j < b.len() && b[j].is_ascii_alphanumeric() {
        j += 1;
    }
    // A name ends at a blank, at `/` or at the end of the tag: `<b,>`
    // and `<a<` open no tag.
    let ended = b
        .get(j)
        .is_some_and(|c| c.is_ascii_whitespace() || matches!(c, b'/' | b'>'));
    if !ended {
        return None;
    }
    let name = html_name(&line[name_start..j])?;
    let end = ends.find(b, j)?;
    let mut attrs = line[j..end].trim();
    let self_closing = attrs.ends_with('/');
    if self_closing {
        attrs = attrs[..attrs.len() - 1].trim_end();
    }
    Some((
        Tag {
            close,
            self_closing,
            name,
            attrs,
        },
        end + 1 - start,
    ))
}

/// The tags that are open, the innermost last, each with the style
/// before it, and their count by name: a closing tag with no tag of its
/// name open searches nothing.
#[derive(Default)]
struct Open {
    stack: Vec<(usize, Style)>,
    count: [usize; STYLED.len()],
}

fn apply_tag(tag: &Tag, cur: &mut Style, open: &mut Open) {
    // A tag that styles nothing is never open, so its closing tag
    // changes nothing.
    let Some(kind) = STYLED.iter().position(|name| *name == tag.name) else {
        return;
    };
    if tag.close {
        if open.count[kind] == 0 {
            return;
        }
        // The innermost tag of the name, with what is open inside it.
        while let Some((inner, before)) = open.stack.pop() {
            open.count[inner] -= 1;
            if inner == kind {
                *cur = before;
                break;
            }
        }
        return;
    }
    // A tag that closes itself (`<b/>`) styles nothing.
    if tag.self_closing {
        return;
    }
    let before = cur.clone();
    match tag.name {
        "b" | "strong" => cur.bold = true,
        "i" | "em" => cur.italic = true,
        "u" => cur.underline = true,
        "span" => {
            if let Some(color) = style_color(tag.attrs) {
                cur.color = Some(color);
            }
        }
        // A link: its text is kept, and a diagram follows no link.
        _ => {}
    }
    open.stack.push((kind, before));
    open.count[kind] += 1;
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
    fn a_line_break_from_a_code_or_the_source_is_a_space() {
        assert_eq!(decode_label("a#10;b"), "a b");
        assert_eq!(decode_label("a#13;b"), "a b");
        assert_eq!(decode_label("a#x2028;b#x2029;c"), "a b c");
        assert_eq!(decode_label("a#11;b#12;c#x85;d"), "a b c d");
        assert_eq!(decode_label("a\u{2028}b\u{85}c"), "a b c");
        // A tab is no line break.
        assert_eq!(decode_label("a#9;b"), "a\tb");
        assert_eq!(parse_spans("pets#10;here"), vec![plain("pets here")]);
    }

    #[test]
    fn a_written_break_inside_a_formula_stays() {
        assert_eq!(split_label_lines("$$a \\neq b$$"), vec!["$$a \\neq b$$"]);
        assert_eq!(parse_spans("$$a \\neq b$$"), vec![plain("a \\neq b")]);
        // Outside a formula it cuts the line, before one and after one.
        assert_eq!(
            split_label_lines("x\\n$$\\nu$$\\ny $$\\nabla$$"),
            vec!["x", "$$\\nu$$", "y $$\\nabla$$"]
        );
        // A `$$` with no second one is no formula.
        assert_eq!(split_label_lines("cost $$ a\\nb"), vec!["cost $$ a", "b"]);
        assert_eq!(
            split_label_lines("$$a$$ b $$ c\\nd"),
            vec!["$$a$$ b $$ c", "d"]
        );
        // A line feed and a `<br>` cut a formula, as they did.
        assert_eq!(split_label_lines("$$a\nb$$"), vec!["$$a", "b$$"]);
        assert_eq!(split_label_lines("$$a<br>b$$"), vec!["$$a", "b$$"]);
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
            parse_spans("<span style=\"color:reddish\">r</span>"),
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
    fn a_text_between_angle_brackets_that_is_no_tag_stays() {
        for label in [
            "Vec<String>",
            "HashMap<K, V>",
            "Vec<Option<T>>",
            "Result<Map, Error>",
            "a <Object> b",
        ] {
            assert_eq!(parse_spans(label), vec![plain(label)], "{label}");
        }
        // A name of HTML in capitals is a tag, as in lower case.
        assert_eq!(parse_spans("a<DIV>b</DIV>c"), vec![plain("abc")]);
        assert!(parse_spans("<B>x</B>")[0].bold);
    }

    #[test]
    fn a_tag_name_ends_at_a_blank_a_slash_or_the_end_of_the_tag() {
        assert_eq!(parse_spans("<b,>x"), vec![plain("<b,>x")]);
        assert_eq!(parse_spans("<a<a>x"), vec![plain("<ax")]);
        assert_eq!(parse_spans("<b/>x"), vec![plain("x")]);
        assert_eq!(parse_spans("<b\t>x")[0].text, "x");
    }

    #[test]
    fn a_long_label_gives_the_pieces_of_a_short_one() {
        // Each of these took a time with the square of its length.
        let tags = "<a".repeat(50_000);
        assert_eq!(parse_spans(&tags), vec![plain(&tags)]);
        let blanks = "<a ".repeat(40_000);
        assert_eq!(parse_spans(&blanks), vec![plain(blanks.trim())]);
        let quoted = format!("{blanks}\">");
        assert_eq!(parse_spans(&quoted), vec![plain(&quoted)]);
        let codes = "#".repeat(100_000);
        assert_eq!(parse_spans(&codes), vec![plain(&codes)]);
        let open = format!("{}{}x", "<b>".repeat(30_000), "</i>".repeat(30_000));
        let spans = parse_spans(&open);
        assert_eq!(spans.len(), 1);
        assert!(spans[0].bold && spans[0].text == "x");
    }

    /// The end of a tag by a search from one start: the model of `Ends`.
    fn end_from(b: &[u8], from: usize) -> Option<usize> {
        let mut quote: Option<u8> = None;
        for (index, &c) in b.iter().enumerate().skip(from) {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if c == b'"' || c == b'\'' => quote = Some(c),
                None if c == b'>' => return Some(index),
                None => {}
            }
        }
        None
    }

    #[test]
    fn the_ends_of_a_line_are_those_of_a_search_from_each_start() {
        // Each line of eight bytes over the marks of a tag, asked from
        // left to right at each start, at each second and each third.
        let marks = *b"\"'>a";
        for code in 0..4usize.pow(8) {
            let line: Vec<u8> = (0..8).map(|place| marks[code >> (2 * place) & 3]).collect();
            for step in 1..=3 {
                let mut ends = Ends::default();
                for from in (0..=line.len()).step_by(step) {
                    assert_eq!(
                        ends.find(&line, from),
                        end_from(&line, from),
                        "{:?} from {from}",
                        String::from_utf8_lossy(&line)
                    );
                }
            }
        }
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
