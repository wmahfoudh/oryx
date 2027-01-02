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

use std::ops::Range;

use crate::color;
use crate::shape::Color;

/// The distance between the baselines of two lines of a label, in the
/// units of the drawing at the text size of 14.
const LINE_HEIGHT: f64 = 18.0;
/// The text size that the lengths of the layouts are set for.
pub(crate) const BASE_SIZE: f64 = 14.0;

/// The distance between the baselines of two lines at `size`.
pub(crate) fn line_height(size: f64) -> f64 {
    LINE_HEIGHT * size / BASE_SIZE
}

/// How a piece of a label is written.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// The color the author wrote.
    pub color: Option<Color>,
}

/// A piece of a line, in one style.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Span {
    pub text: String,
    pub style: Style,
}

/// The lines of a label, each a list of pieces. An empty line has one
/// piece with no text. A style goes on from one line to the next:
/// `<b>a<br>b</b>` is bold on both lines.
pub(crate) fn lines(label: &str) -> Vec<Vec<Span>> {
    let mut style = Style::default();
    // The backticks of a markdown text are around the whole label, its
    // line breaks included.
    if let Some(markdown) = fenced_markdown(label) {
        let lines = split_label_lines(markdown).into_iter();
        return lines.map(|line| read_markdown(line, &mut style)).collect();
    }
    let mut open = Open::default();
    let lines = split_label_lines(label).into_iter();
    lines
        .map(|line| match fenced_markdown(line) {
            // A line can be a markdown text too. The tags that are open
            // around it do not change it.
            Some(markdown) => read_markdown(markdown, &mut Style::default()),
            None => read_tags(line, &mut style, &mut open),
        })
        .collect()
}

/// A word of a line, which no cut of the line parts, and the blanks
/// after it. A word can have several styles: `<b>bo</b>ld`.
#[derive(Debug, Default)]
pub(crate) struct Word {
    pub spans: Vec<Span>,
    pub blanks: Vec<Span>,
}

/// The words of a line. Chinese and Japanese have no blanks, and a line
/// is cut between two of their characters.
pub(crate) fn words(line: &[Span]) -> Vec<Word> {
    let mut words = Vec::new();
    let mut word = Word::default();
    let mut last = None;
    for span in line {
        for c in span.text.chars() {
            if is_blank(c) {
                add(&mut word.blanks, c, span.style);
            } else {
                let cut = last.is_some_and(|last| can_part(last, c));
                if !word.blanks.is_empty() || cut {
                    words.push(std::mem::take(&mut word));
                }
                add(&mut word.spans, c, span.style);
            }
            last = Some(c);
        }
    }
    words.push(word);
    words
}

/// Adds a character to pieces of text, to the last one when it has the
/// same style.
fn add(spans: &mut Vec<Span>, c: char, style: Style) {
    match spans.last_mut().filter(|last| last.style == style) {
        Some(last) => last.text.push(c),
        None => spans.push(Span {
            text: c.to_string(),
            style,
        }),
    }
}

/// Whether a line can be cut at a blank. The blanks `#nbsp;` and the one
/// between a number and its unit keep their two sides together.
fn is_blank(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{a0}' | '\u{2007}' | '\u{202f}')
}

/// Whether a line can be cut between two characters with no blank: next
/// to one of Chinese or of Japanese, unless the second is a mark that
/// starts no line or the first one that ends none.
fn can_part(before: char, after: char) -> bool {
    let whole = |c: char| {
        matches!(c, '\u{2e80}'..='\u{312f}' | '\u{31f0}'..='\u{31ff}' | '\u{3400}'..='\u{4dbf}'
            | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff01}'..='\u{ff60}'
            | '\u{20000}'..='\u{3ffff}')
    };
    // Closing marks, marks of a sentence, small kana, and the marks that
    // are drawn on the character before them.
    const STARTS_NONE: &str = ")]},.!?:;%\u{2026}\u{3001}\u{3002}\u{3005}\u{3009}\u{300b}\u{300d}\
        \u{300f}\u{3011}\u{3015}\u{3041}\u{3043}\u{3045}\u{3047}\u{3049}\u{3063}\u{3083}\u{3085}\
        \u{3087}\u{3099}\u{309a}\u{309d}\u{309e}\u{30a1}\u{30a3}\u{30a5}\u{30a7}\u{30a9}\u{30c3}\
        \u{30e3}\u{30e5}\u{30e7}\u{30fb}\u{30fc}\u{30fd}\u{30fe}\u{ff01}\u{ff05}\u{ff09}\u{ff0c}\
        \u{ff0e}\u{ff1a}\u{ff1b}\u{ff1f}\u{ff3d}\u{ff5d}";
    const ENDS_NONE: &str =
        "([{\u{3008}\u{300a}\u{300c}\u{300e}\u{3010}\u{3014}\u{ff08}\u{ff3b}\u{ff5b}";
    let joined = matches!(after, '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}');
    (whole(before) || whole(after))
        && !joined
        && !STARTS_NONE.contains(after)
        && !ENDS_NONE.contains(before)
}

/// The text between the two backticks of a markdown text, when `label`
/// is one.
pub(crate) fn fenced_markdown(label: &str) -> Option<&str> {
    label.trim().strip_prefix('`')?.strip_suffix('`')
}

/// The lines of a label, each without the blanks around it. A break is
/// a `<br>`, a line feed, or `\n` written as two characters. In a
/// formula, `\n` is the start of a command such as `\neq` and breaks no
/// line.
pub(crate) fn split_label_lines(label: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut formula = next_formula(label, 0);
    let (mut start, mut from) = (0, 0);
    while let Some(found) = label[from..].find(['\n', '\\', '<']) {
        let at = from + found;
        while formula.as_ref().is_some_and(|formula| formula.end <= at) {
            formula = formula.and_then(|formula| next_formula(label, formula.end));
        }
        let in_formula = formula
            .as_ref()
            .is_some_and(|formula| formula.contains(&at));
        match break_length(&label[at..], in_formula) {
            Some(length) => {
                lines.push(label[start..at].trim());
                start = at + length;
                from = start;
            }
            None => from = at + 1,
        }
    }
    lines.push(label[start..].trim());
    lines
}

/// The length of the line break at the start of `text`, if it has one.
/// A `<br>` is in any case and can have a slash, with blanks around it.
fn break_length(text: &str, in_formula: bool) -> Option<usize> {
    if text.starts_with('\n') {
        return Some(1);
    }
    if text.starts_with("\\n") {
        return (!in_formula).then_some(2);
    }
    let blank = |c: char| c.is_ascii_whitespace();
    let name = text.get(..3)?;
    let after = text[name.len()..].trim_start_matches(blank);
    let after = after.strip_prefix('/').unwrap_or(after);
    let after = after.trim_start_matches(blank).strip_prefix('>')?;
    let is_break = name.eq_ignore_ascii_case("<br");
    is_break.then_some(text.len() - after.len())
}

/// The bytes of the next formula, from its `$$` to the one that closes
/// it. A `$$` with no second one opens no formula.
fn next_formula(text: &str, from: usize) -> Option<Range<usize>> {
    let start = from + text[from..].find("$$")?;
    let length = text[start + 2..].find("$$")?;
    Some(start..start + 2 + length + 2)
}

/// The text of a label as it is drawn: a formula without its `$$`,
/// since the crate sets no math, and each `#` code as its character.
pub(crate) fn decode_label(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut from = 0;
    while let Some(formula) = next_formula(text, from) {
        plain.push_str(&text[from..formula.start]);
        plain.push_str(text[formula.start + 2..formula.end - 2].trim());
        from = formula.end;
    }
    plain.push_str(&text[from..]);

    let mut pieces = plain.split('#');
    let mut decoded = pieces.next().unwrap_or_default().to_string();
    for piece in pieces {
        let code = piece.split_once(';');
        match code.and_then(|(code, after)| Some((character(code)?, after))) {
            Some((character, after)) => {
                decoded.push(character);
                decoded.push_str(after);
            }
            None => {
                decoded.push('#');
                decoded.push_str(piece);
            }
        }
    }
    // A host is told that a text has no line break (`Measure::text`). A
    // code can write one (`#10;`), and the source can have a separator
    // of Unicode.
    decoded.replace(
        [
            '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
        ],
        " ",
    )
}

/// The names that a `#` code can have. Any other character is written by
/// its number.
const CODES: [(&str, char); 9] = [
    ("amp", '&'),
    ("apos", '\''),
    ("colon", ':'),
    ("gt", '>'),
    ("hearts", '♥'),
    ("lt", '<'),
    ("nbsp", '\u{a0}'),
    ("quot", '"'),
    ("semi", ';'),
];

/// The character of a code, from what is between its `#` and its `;`: a
/// name, a number, or `x` and a number in base 16.
fn character(code: &str) -> Option<char> {
    if let Some((_, character)) = CODES.iter().find(|(name, _)| *name == code) {
        return Some(*character);
    }
    let (digits, base) = match code.strip_prefix(['x', 'X']) {
        Some(digits) => (digits, 16),
        None => (code, 10),
    };
    // `from_str_radix` reads a sign too.
    if !digits.chars().all(|c| c.is_digit(base)) {
        return None;
    }
    char::from_u32(u32::from_str_radix(digits, base).ok()?)
}

/// The pieces of a line while it is read.
#[derive(Default)]
struct Pieces(Vec<Span>);

impl Pieces {
    /// Adds a text of the source. It is a part of the last piece when
    /// both have the same style.
    fn add(&mut self, text: &str, style: Style) {
        if text.is_empty() {
            return;
        }
        let text = decode_label(text);
        match self.0.last_mut().filter(|last| last.style == style) {
            Some(last) => last.text += &text,
            None => self.0.push(Span { text, style }),
        }
    }

    fn line(mut self) -> Vec<Span> {
        if self.0.is_empty() {
            self.0.push(Span::default());
        }
        self.0
    }
}

/// Reads a line of a markdown text: `**` and `__` switch bold, `*` and
/// `_` switch italic.
fn read_markdown(line: &str, style: &mut Style) -> Vec<Span> {
    let mut pieces = Pieces::default();
    let mut rest = line;
    while let Some(at) = rest.find(['*', '_']) {
        pieces.add(&rest[..at], *style);
        let (mark, after) = rest[at..].split_at(1);
        match after.strip_prefix(mark) {
            Some(after) => {
                style.bold = !style.bold;
                rest = after;
            }
            None => {
                style.italic = !style.italic;
                rest = after;
            }
        }
    }
    pieces.add(rest, *style);
    pieces.line()
}

/// Reads a line with tags of HTML, from the style and the open tags that
/// the line before it left.
fn read_tags(line: &str, style: &mut Style, open: &mut Open) -> Vec<Span> {
    let mut pieces = Pieces::default();
    let mut ends = Ends::default();
    let (mut start, mut from) = (0, 0);
    while let Some(found) = line[from..].find('<') {
        let at = from + found;
        match parse_tag(line, at, &mut ends) {
            Some((tag, length)) => {
                pieces.add(&line[start..at], *style);
                apply_tag(&tag, style, open);
                start = at + length;
                from = start;
            }
            None => from = at + 1,
        }
    }
    pieces.add(&line[start..], *style);
    pieces.line()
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
    let before = *cur;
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

/// The color in the `style` of a tag, when it has one the crate reads.
fn style_color(attrs: &str) -> Option<Color> {
    let declared = attribute(attrs, "style")?.split(';');
    let mut colors = declared.filter_map(|declared| {
        let (name, value) = declared.split_once(':')?;
        name.trim().eq_ignore_ascii_case("color").then_some(value)
    });
    color::parse(colors.next()?)
}

/// The value of an attribute, when it is between quotes.
fn attribute<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = attrs;
    while let Some((before, after)) = rest.split_once('=') {
        let between = |c: char| c.is_whitespace() || c == '/';
        let found = before.trim_end().rsplit(between).next();
        rest = after.trim_start();
        let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            continue;
        };
        let (value, after) = rest[1..].split_once(quote)?;
        if found.is_some_and(|found| found.eq_ignore_ascii_case(name)) {
            return Some(value);
        }
        rest = after;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Span {
        Span {
            text: text.to_string(),
            style: Style::default(),
        }
    }

    /// The pieces of a label of one line.
    fn line_of(label: &str) -> Vec<Span> {
        let mut read = lines(label);
        assert_eq!(read.len(), 1, "one line: {label:?}");
        read.remove(0)
    }

    /// A label as one text: its lines are joined with ` / `, and a piece
    /// with a style is in brackets after the letters of its style.
    fn shown(label: &str) -> String {
        let piece = |span: &Span| {
            let style = span.style;
            let mut marks = String::new();
            for (on, mark) in [
                (style.bold, 'b'),
                (style.italic, 'i'),
                (style.underline, 'u'),
                (style.color.is_some(), 'c'),
            ] {
                if on {
                    marks.push(mark);
                }
            }
            match marks.is_empty() {
                true => span.text.clone(),
                false => format!("[{marks}:{}]", span.text),
            }
        };
        let line = |line: &Vec<Span>| line.iter().map(piece).collect::<String>();
        lines(label)
            .iter()
            .map(line)
            .collect::<Vec<_>>()
            .join(" / ")
    }

    #[test]
    fn a_label_breaks_at_its_three_marks() {
        for (label, wanted) in [
            ("Night shift", "Night shift"),
            ("Night<br>shift", "Night / shift"),
            ("Night <BR/> shift", "Night / shift"),
            ("Night<br\t/ >shift", "Night / shift"),
            ("Night\nshift\\nends", "Night / shift / ends"),
            ("Night<br><br>shift", "Night /  / shift"),
            ("<br>", " / "),
            ("abroad <bridge> <br", "abroad <bridge> <br"),
            ("C:\\temp", "C:\\temp"),
        ] {
            assert_eq!(shown(label), wanted, "{label:?}");
        }
    }

    #[test]
    fn a_written_break_in_a_formula_is_a_part_of_it() {
        for (label, wanted) in [
            ("$$a \\neq b$$", "a \\neq b"),
            ("x\\n$$\\nu$$\\ny $$\\nabla$$", "x / \\nu / y \\nabla"),
            // A `$$` with no second one opens no formula.
            ("cost $$ a\\nb", "cost $$ a / b"),
            ("$$a$$ b $$ c\\nd", "a b $$ c / d"),
            // The other two marks break a formula.
            ("$$a\nb$$", "$$a / b$$"),
            ("$$a<br>b$$", "$$a / b$$"),
        ] {
            assert_eq!(shown(label), wanted, "{label:?}");
        }
    }

    #[test]
    fn a_label_is_decoded() {
        for (label, wanted) in [
            ("say #quot;wake up#quot;", "say \"wake up\""),
            ("#35;1 #amp; #semi;#colon;", "#1 & ;:"),
            ("#9829; #x2665; #X2665; #hearts;", "♥ ♥ ♥ ♥"),
            ("#lt;b#gt;#apos;", "<b>'"),
            ("a#nbsp;b", "a\u{a0}b"),
            // These are no codes.
            ("F#minor", "F#minor"),
            ("#1 then; #;", "#1 then; #;"),
            ("##35;", "##"),
            (
                "#xD800; #1114112; #99999999999;",
                "#xD800; #1114112; #99999999999;",
            ),
            ("#é; #x; #+41; #x+41;", "#é; #x; #+41; #x+41;"),
            // A formula is without its marks, a price is as it is.
            ("area $$ r^2 $$!", "area r^2!"),
            ("$3 or $4, $$", "$3 or $4, $$"),
            // No text has a line break. A tab is none.
            ("a#10;b#13;c#11;d#12;e#x85;f", "a b c d e f"),
            ("a#x2028;b#x2029;c\u{2028}d\u{85}e", "a b c d e"),
            ("a#9;b", "a\tb"),
            // The marks of markdown are text outside the backticks.
            ("on_call * 2", "on_call * 2"),
        ] {
            assert_eq!(decode_label(label), wanted, "{label:?}");
            assert_eq!(line_of(label), [plain(wanted)], "{label:?}");
        }
    }

    #[test]
    fn a_tag_gives_a_style() {
        for (label, wanted) in [
            ("<b>ring</b> <strong>ring</strong>", "[b:ring] [b:ring]"),
            ("<i>ring</i> <em>ring</em>", "[i:ring] [i:ring]"),
            ("<u>ring</u>, <B>ring</B>", "[u:ring], [b:ring]"),
            ("a<b>b<i>c</i></b>d", "a[b:b][bi:c]d"),
            // A closing tag closes what is open in it.
            ("<b>a<i>b</b>c</i>", "[b:a][bi:b]c"),
            ("<b>a<br>b</b><br>c", "[b:a] / [b:b] / c"),
            ("<u>a<i>b</u>c</i>", "[u:a][iu:b]c"),
            ("<i>a</u>b</i>", "[i:ab]"),
            ("<b/>a<b\t>b", "a[b:b]"),
            // The tags are read before the codes.
            ("<b>#hearts;</b> #lt;b#gt;", "[b:♥] <b>"),
            ("夜<b>勤</b>é", "夜[b:勤]é"),
            // A tag with no style of its own leaves its text.
            ("<a href=\"https://x\">log</a>", "log"),
            ("a<div>b</div><DIV>c</DIV>", "abc"),
            ("<script>x</script>y", "xy"),
        ] {
            assert_eq!(shown(label), wanted, "{label:?}");
        }
    }

    #[test]
    fn a_span_has_the_color_of_its_style() {
        let red = Some([255, 0, 0, 255]);
        for (attrs, wanted) in [
            ("style=\"color:#f00\"", red),
            ("style = 'width: 2px; COLOR : red'", red),
            ("class=\"a\"STYLE=\"color:red\"", red),
            ("class=\"a\" style=\"color:red\"", red),
            ("style=\"color:#f00\" title=\"a>b\"", red),
            ("style=\"color:reddish\"", None),
            ("style=\"background-color:red\"", None),
            // Only the attribute of that name counts.
            ("data-style=\"color:red\"", None),
            ("title=\"style='color:red'\"", None),
            ("style=color:red", None),
        ] {
            let read = line_of(&format!("<span {attrs}>alarm</span>"));
            assert_eq!(read[0].text, "alarm", "{attrs}");
            assert_eq!(read[0].style.color, wanted, "{attrs}");
        }
    }

    #[test]
    fn a_bracket_that_opens_no_tag_is_text() {
        for label in [
            "a < b",
            "x <",
            "<é>",
            "<b,>x",
            "Vec<String>",
            "HashMap<K, V>",
            "Result<Map, Error>",
            "a <Object> b",
        ] {
            assert_eq!(line_of(label), [plain(label)], "{label}");
        }
        assert_eq!(shown("<a<a>x"), "<ax");
    }

    #[test]
    fn a_markdown_text_is_between_backticks() {
        for (label, wanted) in [
            ("`a log`", "a log"),
            (" `*a*`\t", "[i:a]"),
            ("`**a** __b__ *c* _d_`", "[b:a] [b:b] [i:c] [i:d]"),
            ("`**a _b_** c`", "[b:a ][bi:b] c"),
            ("`夜 **勤** é`", "夜 [b:勤] é"),
            // A style that is open goes on after a break.
            ("`**a\nb** c`", "[b:a] / [b:b] c"),
            // One line of a label can be markdown.
            ("<b>a<br>`*b*`<br>c", "[b:a] / [i:b] / [b:c]"),
        ] {
            assert_eq!(shown(label), wanted, "{label:?}");
        }
    }

    #[test]
    fn a_long_label_gives_the_pieces_of_a_short_one() {
        // A reader that looks for an end from each mark takes a time with
        // the square of the length of these.
        let tags = "<a".repeat(50_000);
        assert_eq!(line_of(&tags), vec![plain(&tags)]);
        let blanks = "<a ".repeat(40_000);
        assert_eq!(line_of(&blanks), vec![plain(blanks.trim())]);
        let quoted = format!("{blanks}\">");
        assert_eq!(line_of(&quoted), vec![plain(&quoted)]);
        let codes = "#".repeat(100_000);
        assert_eq!(line_of(&codes), vec![plain(&codes)]);
        let open = format!("{}{}x", "<b>".repeat(30_000), "</i>".repeat(30_000));
        assert_eq!(shown(&open), "[b:x]");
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
}
