//! The front matter of a source, between two `---` lines, read into the
//! title and the config.

use std::ops::Range;

use super::init::parse_init_object;
use super::{is_comment, Line, Meta, KEY_MOST};
use crate::error::Error;

/// Reads the front matter that opens the source, when it has one: its
/// `title` and the values under `config`. Answers its lines, from the
/// opening `---` to the closing one, or None with no front matter.
///
/// As in Mermaid, the opening `---` is on the first line that is not
/// blank, a `%%` comment or a whole directive, and a front matter that
/// no second `---` closes takes the rest of the source: no diagram is
/// left, and that is the fault to name.
pub(super) fn read_frontmatter(
    lines: &[Line<'_>],
    meta: &mut Meta,
) -> Result<Option<Range<usize>>, Error> {
    let before = |line: &str| {
        let line = line.trim();
        line.is_empty() || is_comment(line) || (line.starts_with("%%{") && line.ends_with("}%%"))
    };
    let Some(start) = lines.iter().position(|(_, line)| !before(line)) else {
        return Ok(None);
    };
    if lines[start].1.trim() != "---" {
        return Ok(None);
    }
    let Some(end) = lines[start + 1..]
        .iter()
        .position(|(_, line)| line.trim() == "---")
    else {
        return Err(Error::unclosed(
            start + 1,
            "the front matter is not closed: a second '---' line is missing",
        ));
    };
    let end = start + 1 + end;
    read_yaml(&lines[start + 1..end], meta);
    Ok(Some(start..end + 1))
}

/// Reads a small part of YAML into the title and the config: maps
/// nested by their indent, whose values are plain or between quotes, a
/// map on one line between braces, a text over several lines after `|`
/// or `>`, and comments. A config has no list.
///
/// A key is kept while its dotted form is at most `KEY_MOST` bytes, so
/// that a long key is not copied for each value under it.
fn read_yaml(lines: &[Line<'_>], meta: &mut Meta) {
    // The maps that are open: the indent of each key, its text, and
    // the length of the dotted key down to it.
    let mut open: Vec<(usize, &str, usize)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = uncomment(lines[i].1);
        i += 1;
        let trimmed = line.trim();
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let (key, value) = (unquote_any(key), value.trim());
        if key.is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        while open.last().is_some_and(|(at, _, _)| *at >= indent) {
            open.pop();
        }
        let above = open.last().map_or(0, |(_, _, length)| length + 1);
        let length = above + key.len();
        if value.is_empty() {
            open.push((indent, key, length));
            continue;
        }
        let text = if is_block_mark(value) {
            let first = i;
            while i < lines.len() && inside(lines[i].1, indent) {
                i += 1;
            }
            block_text(&lines[first..i], value.starts_with('>'))
        } else {
            unquote_any(value).to_string()
        };
        if length > KEY_MOST {
            continue;
        }
        let mut dotted = String::with_capacity(length);
        for (_, name, _) in &open {
            dotted.push_str(name);
            dotted.push('.');
        }
        dotted.push_str(key);
        if value.starts_with('{') {
            for (inner, value) in parse_init_object(value) {
                set(meta, format!("{dotted}.{inner}"), value);
            }
        } else {
            set(meta, dotted, text);
        }
    }
}

/// Gives a value of the front matter its place: the title, or a key of
/// the config.
fn set(meta: &mut Meta, dotted: String, value: String) {
    if dotted == "title" {
        meta.title = Some(value);
    } else if let Some(key) = dotted.strip_prefix("config.") {
        if key.len() <= KEY_MOST {
            meta.config.insert(key.to_string(), value);
        }
    }
}

/// The line without its comment: a `#` at the start of the line or
/// after a space, outside quotes. A quote opens a quoted text only
/// after a space, so the apostrophe of `Bob's` opens none.
fn uncomment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut after_space = true;
    for (at, c) in line.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '#' && after_space => return &line[..at],
            None if (c == '"' || c == '\'') && after_space => quote = Some(c),
            None => {}
        }
        after_space = c.is_whitespace() || c == ':';
    }
    line
}

/// Whether the value opens a text over the next lines: `|` or `>`,
/// with the marks YAML allows after it (`>-`, `|+`, `>2`).
fn is_block_mark(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some('|' | '>'))
        && chars.all(|c| c == '-' || c == '+' || c.is_ascii_digit())
}

/// Whether the line belongs to the text that a key at `indent` opened:
/// a blank line, or one indented further.
fn inside(line: &str, indent: usize) -> bool {
    line.trim().is_empty() || line.len() - line.trim_start().len() > indent
}

/// The text of a block: its lines without their indent, joined by a
/// space when the block is folded (`>`) and by a line end otherwise.
fn block_text(lines: &[Line<'_>], folded: bool) -> String {
    let mut text = String::new();
    for (_, line) in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push(if folded { ' ' } else { '\n' });
        }
        text.push_str(line);
    }
    text
}

/// The text without the pair of quotes around it, double or single.
fn unquote_any(s: &str) -> &str {
    let s = s.trim();
    let mut chars = s.chars();
    if let (Some(first), Some(last)) = (chars.next(), chars.next_back()) {
        if first == last && (first == '"' || first == '\'') {
            return &s[1..s.len() - 1];
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::super::strip;
    use super::*;
    use crate::error::SyntaxKind;

    fn meta_of(src: &str) -> Meta {
        strip(src).expect("a preamble that reads").0
    }

    fn key<'a>(meta: &'a Meta, key: &str) -> Option<&'a str> {
        meta.config.get(key).map(String::as_str)
    }

    #[test]
    fn a_comment_after_a_value_is_not_the_value() {
        let meta = meta_of("---\n# the pets\ntitle: Pets # draft\nconfig:\n  pie:\n    donutHole: 0.4 # wide\n---\npie\n");
        assert_eq!(meta.title.as_deref(), Some("Pets"));
        assert_eq!(key(&meta, "pie.donutHole"), Some("0.4"));
        // A `#` inside quotes, in a color and after a letter is text.
        let meta = meta_of("---\ntitle: \"Pets # all\"\nconfig:\n  themeVariables:\n    pie1: '#ff0000'\n    note: Bob's C# pets\n---\npie\n");
        assert_eq!(meta.title.as_deref(), Some("Pets # all"));
        assert_eq!(key(&meta, "themeVariables.pie1"), Some("#ff0000"));
        assert_eq!(key(&meta, "themeVariables.note"), Some("Bob's C# pets"));
    }

    #[test]
    fn a_map_on_one_line_is_read() {
        let meta = meta_of("---\nconfig: {pie: {donutHole: 0.4, textPosition: 0.5}}\n---\npie\n");
        assert_eq!(key(&meta, "pie.donutHole"), Some("0.4"));
        assert_eq!(key(&meta, "pie.textPosition"), Some("0.5"));
        let meta = meta_of("---\nconfig:\n  pie: {legendPosition: left}\n---\npie\n");
        assert_eq!(key(&meta, "pie.legendPosition"), Some("left"));
    }

    #[test]
    fn a_text_over_several_lines_is_the_value() {
        let meta =
            meta_of("---\ntitle: >-\n  Pets of\n  the year\nconfig:\n  theme: dark\n---\npie\n");
        assert_eq!(meta.title.as_deref(), Some("Pets of the year"));
        assert_eq!(key(&meta, "theme"), Some("dark"));
        let meta = meta_of("---\ntitle: |\n  Pets\n\n  of the year\n---\npie\n");
        assert_eq!(meta.title.as_deref(), Some("Pets\nof the year"));
    }

    #[test]
    fn a_front_matter_follows_comments_and_whole_directives() {
        let meta =
            meta_of("\n%% the pets\n%%{init: {'theme': 'dark'}}%%\n---\ntitle: Pets\n---\npie\n");
        assert_eq!(meta.title.as_deref(), Some("Pets"));
        assert_eq!(key(&meta, "theme"), Some("dark"));
    }

    #[test]
    fn a_front_matter_that_is_never_closed_is_a_fault_at_its_line() {
        for (src, line) in [
            ("---\ntitle: Pets\npie\n\"A\" : 1\n", 1),
            ("\n\n---\npie\n", 3),
        ] {
            match strip(src) {
                Err(Error::Syntax { kind, line: at, .. }) => {
                    assert_eq!((at, kind), (line, SyntaxKind::Unclosed), "{src:?}");
                }
                other => panic!("{other:?}"),
            }
        }
    }
}
