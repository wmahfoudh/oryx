//! The front matter of a markdown file: the lines between its two
//! fences, and the table of keys and values read from them.
//!
//! The reader takes the common shapes of YAML and nothing else. A value
//! of another shape is kept as the file has it, so a cell of the table
//! holds what YAML means or the text as written, never a guess. The
//! reader goes through the lines once for each level of nesting, and
//! the nesting is bounded.

use std::ops::Range;

/// The blanks of YAML.
const WS: &[char] = &[' ', '\t'];

/// How deep the keys of a table go. A key at the last level keeps what
/// is under it as written.
const MAX_DEPTH: usize = 8;

/// A slice of one line of the block: the line's number in the block and
/// the bytes in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub line: u32,
    pub range: Range<u32>,
}

/// How the pieces of a value read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// One value on the key's line, or none.
    Scalar,
    /// The items of a list, shown on one line.
    List,
    /// The lines of a value written under `|` or `>`.
    Text,
    /// A value the reader does not read: its lines as the file has
    /// them.
    Raw,
}

/// A row of the table: a key and its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// 0 for a key of the block, one more for each key it is under.
    pub depth: u8,
    pub key: Piece,
    pub shape: Shape,
    pub value: Vec<Piece>,
}

impl Row {
    /// Whether the pieces of the value are shown one under the other.
    pub fn stacked(&self) -> bool {
        matches!(self.shape, Shape::Text | Shape::Raw)
    }
}

/// A front matter block as the model holds it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FrontMatter {
    /// The lines between the two fences, as ranges of the source. A
    /// place in the block is a line and a byte in it, whatever the page
    /// shows of the block.
    lines: Vec<Range<u32>>,
    /// The rows of the table. None when the block is not a list of
    /// keys: the page then shows its lines.
    rows: Option<Vec<Row>>,
    /// The block is the first of its file. A block between two fences
    /// further down is read as one too, and only the first can be
    /// hidden.
    pub leading: bool,
}

impl FrontMatter {
    /// Reads the block whose lines are `content` in `source`.
    pub fn read(source: &str, content: Range<usize>, leading: bool) -> FrontMatter {
        let mut lines = Vec::new();
        let mut start = content.start;
        for piece in source[content].split_inclusive('\n') {
            let line = piece.strip_suffix('\n').unwrap_or(piece);
            let line = line.strip_suffix('\r').unwrap_or(line);
            lines.push(start as u32..(start + line.len()) as u32);
            start += piece.len();
        }
        let texts: Vec<&str> = lines
            .iter()
            .map(|range| &source[range.start as usize..range.end as usize])
            .collect();
        let rows = read(&texts);
        FrontMatter {
            lines,
            rows,
            leading,
        }
    }

    /// The number of lines.
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// A line as the file has it, empty past the last.
    pub fn line<'a>(&self, source: &'a str, index: usize) -> &'a str {
        self.lines.get(index).map_or("", |range| {
            &source[range.start as usize..range.end as usize]
        })
    }

    /// The rows of the table, when the block reads as one.
    pub fn rows(&self) -> Option<&[Row]> {
        self.rows.as_deref()
    }

    /// Whether the hidden look takes the block out of the page: the
    /// first block of its file, when it reads as a list of keys. A
    /// block that does not is shown as its lines under each look, so
    /// that no text of a page goes out of view: the parser takes as a
    /// front matter a file that opens with `---` directly over a line
    /// of text and has a line `---` further down.
    pub fn hides(&self) -> bool {
        self.leading && self.rows.is_some()
    }

    /// The text of a piece.
    pub fn text<'a>(&self, source: &'a str, piece: &Piece) -> &'a str {
        let line = self.line(source, piece.line as usize);
        line.get(piece.range.start as usize..piece.range.end as usize)
            .unwrap_or("")
    }

    /// The web address that the value at `byte` of `line` is, when a
    /// value or an item of a list is one whole address.
    pub fn link_at<'a>(&self, source: &'a str, line: usize, byte: usize) -> Option<&'a str> {
        let rows = self.rows.as_deref()?;
        // The rows are in the order of their lines, and a value is on
        // its key's line or under it.
        let row = rows
            .partition_point(|row| row.key.line as usize <= line)
            .checked_sub(1)
            .map(|index| &rows[index])?;
        if row.stacked() {
            return None;
        }
        row.value
            .iter()
            .find(|piece| {
                piece.line as usize == line
                    && (piece.range.start as usize..=piece.range.end as usize).contains(&byte)
            })
            .map(|piece| self.text(source, piece))
            .filter(|text| web_address(text))
    }
}

/// Whether a value is one web address.
pub fn web_address(text: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        text.strip_prefix(scheme)
            .is_some_and(|rest| !rest.is_empty() && !rest.contains(char::is_whitespace))
    })
}

fn blank(line: &str) -> bool {
    line.trim_matches(WS).is_empty()
}

fn comment(line: &str) -> bool {
    line.trim_start_matches(WS).starts_with('#')
}

/// A line that is neither a key nor a value.
fn quiet(line: &str) -> bool {
    blank(line) || comment(line)
}

/// The spaces a line starts with. A tab is no indentation in YAML.
fn indent(line: &str) -> usize {
    line.bytes().take_while(|byte| *byte == b' ').count()
}

fn spaced(c: Option<char>) -> bool {
    c.is_none_or(|c| WS.contains(&c))
}

/// Whether a colon or a dash followed by `next` is a mark of YAML: a
/// space or the end of the line follows it. A tab there is refused by
/// some readers of YAML, so the reader does not take it.
fn marked(next: Option<char>) -> bool {
    next.is_none_or(|c| c == ' ')
}

/// `range` of `line` without the blanks at its two ends.
fn trimmed(line: &str, range: Range<usize>) -> Range<usize> {
    let text = &line[range.clone()];
    let start = range.start + (text.len() - text.trim_start_matches(WS).len());
    let end = range.start + text.trim_end_matches(WS).len();
    start..end.max(start)
}

fn piece(line: usize, range: Range<usize>) -> Piece {
    Piece {
        line: line as u32,
        range: range.start as u32..range.end as u32,
    }
}

/// A mapping the reader is in: the indentation of its keys, the row of
/// the key it is under, and the lines it takes.
struct Frame {
    indent: usize,
    row: usize,
    start: usize,
    end: usize,
}

/// The rows of a block, None when its lines are not a list of keys.
pub fn read(lines: &[&str]) -> Option<Vec<Row>> {
    let mut rows: Vec<Row> = Vec::new();
    let mut frames = vec![Frame {
        indent: 0,
        row: usize::MAX,
        start: 0,
        end: lines.len(),
    }];
    let mut at = 0;
    while at < lines.len() {
        while frames.len() > 1 && frames.last().is_some_and(|frame| at >= frame.end) {
            frames.pop();
        }
        let line = lines[at];
        // A comment after a tab is refused by some readers of YAML: it
        // goes on as a line that is no key.
        if quiet(line) && !line.trim_start_matches(' ').starts_with('\t') {
            at += 1;
            continue;
        }
        let level = frames.last()?.indent;
        let key = (indent(line) == level)
            .then(|| split_key(line, level))
            .flatten();
        let Some((key, rest)) = key else {
            // The line is not a key of the mapping it is in. At the top
            // the block is not a list of keys. Under a key, that key
            // keeps its lines as written.
            if frames.len() == 1 {
                return None;
            }
            let frame = frames.pop()?;
            rows.truncate(frame.row + 1);
            let parent = rows.last_mut()?;
            parent.shape = Shape::Raw;
            parent.value = raw_lines(lines, frame.start..frame.end, None);
            at = frame.end;
            continue;
        };
        let depth = frames.len() - 1;
        let end = body_end(lines, at, level);
        let body = at + 1..end;
        let first = body.clone().find(|&index| !quiet(lines[index]));
        let inline = trimmed(line, rest..line.len());
        let text = &line[inline.clone()];
        let mut next = end;
        let mut nested = None;
        let (shape, value) = if text.is_empty() || text.starts_with('#') {
            match first {
                None => (Shape::Scalar, Vec::new()),
                Some(index) if item_text(lines[index]).is_some() => {
                    match list_under(lines, body.clone(), indent(lines[index])) {
                        Some(items) => (Shape::List, items),
                        None => (Shape::Raw, raw_lines(lines, body.clone(), None)),
                    }
                }
                Some(index) if depth + 1 < MAX_DEPTH => {
                    nested = Some(indent(lines[index]));
                    (Shape::Scalar, Vec::new())
                }
                Some(_) => (Shape::Raw, raw_lines(lines, body.clone(), None)),
            }
        } else if block_header(text) {
            // The text under `|` or `>` goes to the first line that is
            // not indented under the key, a line that looks like a
            // comment included.
            next = text_end(lines, at, level);
            let under = at + 1..next;
            if text_aligned(lines, under.clone()) {
                (Shape::Text, raw_lines(lines, under, None))
            } else {
                (Shape::Raw, raw_lines(lines, under, Some(piece(at, inline))))
            }
        } else {
            match inline_value(line, inline.clone()) {
                Some((shape, ranges)) if body.is_empty() => (
                    shape,
                    ranges.into_iter().map(|range| piece(at, range)).collect(),
                ),
                // A value that goes on under its line, or of a shape
                // the reader does not read.
                _ => (
                    Shape::Raw,
                    raw_lines(lines, body.clone(), Some(piece(at, inline))),
                ),
            }
        };
        rows.push(Row {
            depth: depth as u8,
            key: piece(at, key),
            shape,
            value,
        });
        match nested {
            Some(indent) => {
                frames.push(Frame {
                    indent,
                    row: rows.len() - 1,
                    start: at + 1,
                    end,
                });
                at += 1;
            }
            None => at = next,
        }
    }
    (!rows.is_empty()).then_some(rows)
}

/// One past the last line that is of the key at `at`, whose mapping is
/// indented by `level`: the lines indented further, and the items of a
/// list written at the key's own indent. A blank line, and a comment
/// that is not indented further, belong to no key.
fn body_end(lines: &[&str], at: usize, level: usize) -> usize {
    let mut end = at + 1;
    let mut list_at_level = None;
    for (index, line) in lines.iter().enumerate().skip(at + 1) {
        if blank(line) {
            continue;
        }
        let deeper = indent(line) > level;
        if comment(line) {
            if deeper {
                end = index + 1;
            }
            continue;
        }
        let item = indent(line) == level && item_text(line).is_some();
        let listed = *list_at_level.get_or_insert(item);
        if deeper || (item && listed) {
            end = index + 1;
        } else {
            break;
        }
    }
    end
}

/// One past the last line of a text under `|` or `>`: its lines are
/// blank or indented further than `level`.
fn text_end(lines: &[&str], at: usize, level: usize) -> usize {
    (at + 1..lines.len())
        .find(|&index| !blank(lines[index]) && indent(lines[index]) <= level)
        .unwrap_or(lines.len())
}

/// Whether the lines of a text under `|` or `>` are indented as YAML
/// asks: none starts before the first one, and no blank line above the
/// first one is longer than its indentation.
fn text_aligned(lines: &[&str], range: Range<usize>) -> bool {
    let Some(first) = range.clone().find(|&index| !blank(lines[index])) else {
        return true;
    };
    let margin = indent(lines[first]);
    range.into_iter().all(|index| {
        let line = lines[index];
        match blank(line) {
            true => index > first || line.len() <= margin,
            false => indent(line) >= margin,
        }
    })
}

/// The lines of `range` as written, less the indentation they share and
/// the blank lines at their end, after `head` when the value starts on
/// its key's line.
fn raw_lines(lines: &[&str], range: Range<usize>, head: Option<Piece>) -> Vec<Piece> {
    let mut end = range.end.min(lines.len());
    while end > range.start && blank(lines[end - 1]) {
        end -= 1;
    }
    let margin = (range.start..end)
        .filter(|&index| !blank(lines[index]))
        .map(|index| indent(lines[index]))
        .min()
        .unwrap_or(0);
    head.into_iter()
        .chain((range.start..end).map(|index| {
            let line = lines[index];
            let from = margin.min(indent(line));
            let to = line.trim_end_matches(WS).len().max(from);
            piece(index, from..to)
        }))
        .collect()
}

/// Where the text of a list's item starts in its line: after the dash
/// and its blanks. None for a line that is not an item.
fn item_text(line: &str) -> Option<usize> {
    let start = indent(line);
    let rest = line[start..].strip_prefix('-')?;
    marked(rest.chars().next()).then(|| line.len() - rest.trim_start_matches(WS).len())
}

/// The items of a list written on the lines of `body`, each a dash at
/// `level` and a plain or quoted value. None for a list of another
/// shape.
fn list_under(lines: &[&str], body: Range<usize>, level: usize) -> Option<Vec<Piece>> {
    let mut items = Vec::new();
    for index in body {
        let line = lines[index];
        if quiet(line) {
            continue;
        }
        if indent(line) != level {
            return None;
        }
        let start = item_text(line)?;
        let range = scalar(line, trimmed(line, start..line.len()), false)?;
        items.push(piece(index, range));
    }
    Some(items)
}

/// Whether the text after a key's colon opens a text on the lines
/// under it: `|` or `>`, the mark of how it ends, then nothing but a
/// comment.
fn block_header(text: &str) -> bool {
    let Some(rest) = text.strip_prefix(['|', '>']) else {
        return false;
    };
    let mut rest = rest;
    // A digit there gives the indentation of the text by hand: such a
    // text is kept as written.
    rest = rest.strip_prefix(['+', '-']).unwrap_or(rest);
    only_a_comment(rest)
}

/// Whether `after`, the text that follows a value, is blank or a
/// comment set off by a blank.
fn only_a_comment(after: &str) -> bool {
    let tail = after.trim_start_matches(WS);
    tail.is_empty() || (tail.starts_with('#') && tail.len() < after.len())
}

/// The key of a line of a mapping indented by `level`, and where the
/// text after its colon starts. None for a line that is not a key.
fn split_key(line: &str, level: usize) -> Option<(Range<usize>, usize)> {
    let text = &line[level..];
    let mut chars = text.chars();
    let first = chars.next()?;
    if first == '"' || first == '\'' {
        let inner = &text[1..];
        let close = inner.find(first)?;
        if close == 0 || (first == '"' && inner[..close].contains('\\')) {
            return None;
        }
        let after = &inner[close + 1..];
        let colon = after.trim_start_matches(WS);
        let rest = colon.strip_prefix(':')?;
        if !marked(rest.chars().next()) {
            return None;
        }
        return Some((level + 1..level + 1 + close, line.len() - rest.len()));
    }
    if text.starts_with("---") || text.starts_with("...") {
        return None;
    }
    if !plain_start(first, chars.next(), false) {
        return None;
    }
    let bytes = text.as_bytes();
    for (index, c) in text.char_indices() {
        let after_blank = index > 0 && matches!(bytes[index - 1], b' ' | b'\t');
        match c {
            ':' if marked(text[index + 1..].chars().next()) => {
                let key = text[..index].trim_end_matches(WS).len();
                return (key > 0).then_some((level..level + key, level + index + 1));
            }
            // A colon before a tab is a key's colon for some readers of
            // YAML and not for others, and so is a tab in a key.
            ':' if text[index + 1..].starts_with('\t') => return None,
            '\t' => return None,
            '#' if after_blank => return None,
            _ => {}
        }
    }
    None
}

/// Whether a plain value can start with `first`, followed by `second`.
fn plain_start(first: char, second: Option<char>, in_list: bool) -> bool {
    match first {
        ' ' | '\t' | ',' | '[' | ']' | '{' | '}' | '#' | '&' | '*' | '!' | '|' | '>' | '\''
        | '"' | '%' | '@' | '`' => false,
        '-' | '?' | ':' if spaced(second) => false,
        '?' | ':' if in_list => false,
        '-' if in_list => second.is_some_and(|c| c.is_alphanumeric() || c == '.'),
        _ => true,
    }
}

/// The value written after a key's colon, on its line: a plain or
/// quoted value, or a list between brackets. None for another shape.
fn inline_value(line: &str, range: Range<usize>) -> Option<(Shape, Vec<Range<usize>>)> {
    if line[range.clone()].starts_with('[') {
        return bracket_list(line, range).map(|items| (Shape::List, items));
    }
    scalar(line, range, false).map(|value| (Shape::Scalar, vec![value]))
}

/// The bytes of a value that is plain, or in quotes with no escape: the
/// quotes and a comment after the value are left out. `in_list` is for
/// an item between brackets, which ends at a comma and has no comment.
/// None for another shape.
fn scalar(line: &str, range: Range<usize>, in_list: bool) -> Option<Range<usize>> {
    let text = &line[range.clone()];
    let first = text.chars().next()?;
    if first == '"' || first == '\'' {
        let inner = &text[1..];
        let close = inner.find(first)?;
        if first == '"' && inner[..close].contains('\\') {
            return None;
        }
        let after = &inner[close + 1..];
        // Two quotes in a row are a quote of the value in YAML.
        if after.starts_with(first) {
            return None;
        }
        let ends = if in_list {
            blank(after)
        } else {
            only_a_comment(after)
        };
        return ends.then_some(range.start + 1..range.start + 1 + close);
    }
    plain(line, range, in_list)
}

/// The bytes of a plain value, a comment after it left out. None when
/// the text is not one plain value.
fn plain(line: &str, range: Range<usize>, in_list: bool) -> Option<Range<usize>> {
    let text = &line[range.clone()];
    let mut chars = text.chars();
    let first = chars.next()?;
    if !plain_start(first, chars.next(), in_list) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut end = text.len();
    for (index, c) in text.char_indices() {
        let after_blank = index > 0 && matches!(bytes[index - 1], b' ' | b'\t');
        let before_blank = bytes
            .get(index + 1)
            .is_none_or(|byte| matches!(byte, b' ' | b'\t'));
        match c {
            '#' if after_blank && in_list => return None,
            '#' if after_blank => {
                end = index;
                break;
            }
            // A colon before a blank would open a key.
            ':' if before_blank || in_list => return None,
            ',' | '[' | ']' | '{' | '}' if in_list => return None,
            _ => {}
        }
    }
    let end = text[..end].trim_end_matches(WS).len();
    (end > 0).then_some(range.start..range.start + end)
}

/// The items of a list between brackets on one line, each plain or
/// quoted. None for a list that holds another list or keys, or that
/// does not close on its line.
fn bracket_list(line: &str, range: Range<usize>) -> Option<Vec<Range<usize>>> {
    let text = &line[range.clone()];
    let mut bounds = Vec::new();
    let mut quote = None;
    let mut close = None;
    let mut start = 1;
    for (index, c) in text.char_indices().skip(1) {
        match quote {
            Some(open) if c == open => quote = None,
            Some('"') if c == '\\' => return None,
            Some(_) => {}
            None => match c {
                '"' | '\'' => quote = Some(c),
                '[' | '{' | '}' => return None,
                ',' => {
                    bounds.push(start..index);
                    start = index + 1;
                }
                ']' => {
                    bounds.push(start..index);
                    close = Some(index);
                    break;
                }
                _ => {}
            },
        }
    }
    let close = close?;
    if !only_a_comment(&text[close + 1..]) {
        return None;
    }
    let last = bounds.len() - 1;
    let mut items = Vec::new();
    for (index, bound) in bounds.into_iter().enumerate() {
        let item = trimmed(line, range.start + bound.start..range.start + bound.end);
        if item.is_empty() {
            // `[]`, and the comma YAML allows after the last item.
            if index == last {
                continue;
            }
            return None;
        }
        items.push(scalar(line, item, true)?);
    }
    Some(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row as a test reads it: its depth, its key, its shape and the
    /// pieces of its value.
    type Read = (u8, String, Shape, Vec<String>);

    /// A block as its rows.
    fn table(text: &str) -> Option<Vec<Read>> {
        let matter = FrontMatter::read(text, 0..text.len(), true);
        let rows = matter.rows()?;
        Some(
            rows.iter()
                .map(|row| {
                    (
                        row.depth,
                        matter.text(text, &row.key).to_string(),
                        row.shape,
                        row.value
                            .iter()
                            .map(|piece| matter.text(text, piece).to_string())
                            .collect(),
                    )
                })
                .collect(),
        )
    }

    fn row(depth: u8, key: &str, shape: Shape, value: &[&str]) -> Read {
        (
            depth,
            key.to_string(),
            shape,
            value.iter().map(|piece| piece.to_string()).collect(),
        )
    }

    #[test]
    fn plain_values_are_read_with_their_blanks_and_comments_left_out() {
        let text = "title:   Field notes \ndate: 2026-07-26 # the day\n\n# a comment\ndraft: false\nempty:\nnote: a#b\n";
        assert_eq!(
            table(text).unwrap(),
            vec![
                row(0, "title", Shape::Scalar, &["Field notes"]),
                row(0, "date", Shape::Scalar, &["2026-07-26"]),
                row(0, "draft", Shape::Scalar, &["false"]),
                row(0, "empty", Shape::Scalar, &[]),
                row(0, "note", Shape::Scalar, &["a#b"]),
            ]
        );
    }

    #[test]
    fn a_quoted_value_is_read_without_its_quotes() {
        let text = "a: \"one: two\"\nb: 'it is' # said\n\"c d\": x\ne: \"\"\n";
        assert_eq!(
            table(text).unwrap(),
            vec![
                row(0, "a", Shape::Scalar, &["one: two"]),
                row(0, "b", Shape::Scalar, &["it is"]),
                row(0, "c d", Shape::Scalar, &["x"]),
                row(0, "e", Shape::Scalar, &[""]),
            ]
        );
    }

    #[test]
    fn a_list_is_read_on_one_line_or_on_several() {
        let text = "tags: [reading, \"mark, down\", 'type']\nnone: []\nmore:\n  - one\n  - \"two\" # second\nsame:\n- three\n- four\nlast: [a, b,]\n";
        assert_eq!(
            table(text).unwrap(),
            vec![
                row(0, "tags", Shape::List, &["reading", "mark, down", "type"]),
                row(0, "none", Shape::List, &[]),
                row(0, "more", Shape::List, &["one", "two"]),
                row(0, "same", Shape::List, &["three", "four"]),
                row(0, "last", Shape::List, &["a", "b"]),
            ]
        );
    }

    #[test]
    fn nested_keys_are_rows_under_their_key() {
        let text = "author:\n  name: W. M.\n  links:\n    site: https://example.org\n  tags: [a]\nafter: 1\n";
        assert_eq!(
            table(text).unwrap(),
            vec![
                row(0, "author", Shape::Scalar, &[]),
                row(1, "name", Shape::Scalar, &["W. M."]),
                row(1, "links", Shape::Scalar, &[]),
                row(2, "site", Shape::Scalar, &["https://example.org"]),
                row(1, "tags", Shape::List, &["a"]),
                row(0, "after", Shape::Scalar, &["1"]),
            ]
        );
    }

    #[test]
    fn a_text_on_several_lines_keeps_its_lines() {
        let text = "summary: |\n  First line.\n\n    Indented.\n  # not a comment\nfolded: >-\n  one\n  two\n\nend: x\n";
        assert_eq!(
            table(text).unwrap(),
            vec![
                row(
                    0,
                    "summary",
                    Shape::Text,
                    &["First line.", "", "  Indented.", "# not a comment"]
                ),
                row(0, "folded", Shape::Text, &["one", "two"]),
                row(0, "end", Shape::Scalar, &["x"]),
            ]
        );
    }

    #[test]
    fn a_value_of_another_shape_is_kept_as_written() {
        let cases: &[(&str, &[&str])] = &[
            ("k: Foo: Bar\n", &["Foo: Bar"]),
            ("k: \"a \\\"b\\\"\"\n", &["\"a \\\"b\\\"\""]),
            ("k: 'it''s'\n", &["'it''s'"]),
            ("k: {a: 1} # c\n", &["{a: 1} # c"]),
            ("k: &anchor v\n", &["&anchor v"]),
            ("k: *anchor\n", &["*anchor"]),
            ("k: !!str 1\n", &["!!str 1"]),
            ("k: [a, [b]]\n", &["[a, [b]]"]),
            ("k: [a: b]\n", &["[a: b]"]),
            ("k: first\n  second\n", &["first", "second"]),
            (
                "k:\n  - name: a\n    url: b\n  - name: c\n",
                &["- name: a", "  url: b", "- name: c"],
            ),
            (
                "k:\n  plain text\n  on two lines\n",
                &["plain text", "on two lines"],
            ),
            ("k:\n  - a\n  -\n", &["- a", "-"]),
            (
                "k: \"open\n  # still the value\"\n",
                &["\"open", "# still the value\""],
            ),
            ("k: 1\n- b\n", &["1", "- b"]),
            ("k: |2\n   a\n", &["|2", "a"]),
            ("k: |\n    deep\n  shallow\n", &["|", "  deep", "shallow"]),
            ("k: [http://a.example, b]\n", &["[http://a.example, b]"]),
        ];
        for (text, value) in cases {
            assert_eq!(
                table(text).unwrap(),
                vec![row(0, "k", Shape::Raw, value)],
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_key_whose_keys_do_not_read_keeps_its_lines_and_the_next_key_is_read() {
        let text = "a:\n  b: 1\n  c:\n    d: 2\n   odd: 3\nz: 9\n";
        assert_eq!(
            table(text).unwrap(),
            vec![
                row(0, "a", Shape::Scalar, &[]),
                row(1, "b", Shape::Scalar, &["1"]),
                row(1, "c", Shape::Raw, &[" d: 2", "odd: 3"]),
                row(0, "z", Shape::Scalar, &["9"]),
            ]
        );
    }

    #[test]
    fn a_block_that_is_not_a_list_of_keys_is_not_read() {
        for text in [
            "- a\n- b\n",
            "just a line\n",
            "a: 1\nno key here\n",
            "a:\n\tb: 1\n",
            "\ta: 1\n",
            "# a comment alone\n",
            "? a\n: b\n",
            "--- a: 1\n",
            ": v\n",
            "a:\tv\n",
            "a\tb: v\n",
            "a: 1\n\t# a comment after a tab\n",
        ] {
            assert_eq!(table(text), None, "{text:?}");
        }
    }

    #[test]
    fn keys_past_the_last_level_are_kept_as_written() {
        let mut text = String::new();
        for depth in 0..MAX_DEPTH + 2 {
            text.push_str(&" ".repeat(depth));
            text.push_str("k:\n");
        }
        text.push_str(&" ".repeat(MAX_DEPTH + 2));
        text.push_str("v: 1\n");
        let rows = table(&text).unwrap();
        assert_eq!(rows.len(), MAX_DEPTH);
        assert_eq!(rows[MAX_DEPTH - 1].0 as usize, MAX_DEPTH - 1);
        assert_eq!(rows[MAX_DEPTH - 1].2, Shape::Raw);
        assert_eq!(rows[MAX_DEPTH - 1].3, ["k:", " k:", "  v: 1"]);
    }

    #[test]
    fn the_lines_of_a_block_are_those_of_the_file() {
        let source = "---\r\ntitle: \u{e9}t\u{e9}\r\ntags:\r\n  - a\r\n---\r\n";
        let content = source.find("title").unwrap()..source.rfind("---").unwrap();
        let matter = FrontMatter::read(source, content, true);
        assert_eq!(matter.len(), 3);
        assert_eq!(matter.line(source, 0), "title: \u{e9}t\u{e9}");
        assert_eq!(matter.line(source, 2), "  - a");
        assert_eq!(matter.line(source, 3), "");
        let rows = matter.rows().unwrap();
        assert_eq!(matter.text(source, &rows[0].value[0]), "\u{e9}t\u{e9}");
        assert_eq!(matter.text(source, &rows[1].value[0]), "a");
    }

    #[test]
    fn a_value_that_is_a_web_address_is_a_link() {
        let text = "site: https://example.org/a?b=1\nlist:\n  - http://a.example\n  - b\nnot: see https://example.org\nraw: |\n  https://example.org\n";
        let matter = FrontMatter::read(text, 0..text.len(), true);
        assert_eq!(
            matter.link_at(text, 0, 8),
            Some("https://example.org/a?b=1")
        );
        assert_eq!(matter.link_at(text, 0, 2), None, "the key is no link");
        assert_eq!(matter.link_at(text, 2, 6), Some("http://a.example"));
        assert_eq!(matter.link_at(text, 3, 4), None);
        assert_eq!(matter.link_at(text, 4, 10), None);
        assert_eq!(matter.link_at(text, 6, 4), None);
        assert!(!web_address("https://"));
    }

    /// What a block is made of, with no styles: for the reader's rows
    /// and for the events of yaml-rust2.
    #[derive(Debug, Clone, PartialEq)]
    enum Node {
        MapStart,
        MapEnd,
        ListStart,
        ListEnd,
        Value(String),
        /// A text on several lines, compared without its blanks: the
        /// reader keeps the lines and YAML joins them.
        Text(String),
    }

    struct Events(Vec<Node>);

    impl yaml_rust2::parser::EventReceiver for Events {
        fn on_event(&mut self, event: yaml_rust2::parser::Event) {
            use yaml_rust2::parser::Event;
            match event {
                Event::MappingStart(..) => self.0.push(Node::MapStart),
                Event::MappingEnd => self.0.push(Node::MapEnd),
                Event::SequenceStart(..) => self.0.push(Node::ListStart),
                Event::SequenceEnd => self.0.push(Node::ListEnd),
                Event::Scalar(value, ..) => self.0.push(Node::Value(value)),
                Event::Alias(_) => self.0.push(Node::Value("*".into())),
                _ => {}
            }
        }
    }

    /// The block as yaml-rust2 reads it, None when it refuses it.
    fn reference(text: &str) -> Option<Vec<Node>> {
        let mut events = Events(Vec::new());
        yaml_rust2::parser::Parser::new_from_str(text)
            .load(&mut events, false)
            .ok()?;
        Some(events.0)
    }

    /// The block as the reader's rows say it. None when a row keeps its
    /// value as written: the reader then claims nothing about it.
    fn claimed(text: &str) -> Option<Vec<Node>> {
        let matter = FrontMatter::read(text, 0..text.len(), true);
        let rows = matter.rows()?;
        let mut out = vec![Node::MapStart];
        let mut depth = 0;
        for (index, row) in rows.iter().enumerate() {
            while depth > row.depth {
                out.push(Node::MapEnd);
                depth -= 1;
            }
            out.push(Node::Value(matter.text(text, &row.key).to_string()));
            let texts: Vec<&str> = row.value.iter().map(|p| matter.text(text, p)).collect();
            let parent = rows
                .get(index + 1)
                .is_some_and(|next| next.depth > row.depth);
            match row.shape {
                Shape::Raw => return None,
                Shape::Scalar if parent => {
                    out.push(Node::MapStart);
                    depth += 1;
                }
                // No value is an empty value in the events.
                Shape::Scalar => out.push(Node::Value(
                    texts.first().map_or(String::new(), |t| t.to_string()),
                )),
                Shape::List => {
                    out.push(Node::ListStart);
                    out.extend(texts.iter().map(|t| Node::Value(t.to_string())));
                    out.push(Node::ListEnd);
                }
                Shape::Text => out.push(Node::Text(texts.join("\n"))),
            }
        }
        out.extend(std::iter::repeat_n(Node::MapEnd, depth as usize + 1));
        Some(out)
    }

    fn squeezed(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Whether what the reader claims is what the reference reads.
    fn agree(claimed: &[Node], reference: &[Node]) -> bool {
        claimed.len() == reference.len()
            && claimed.iter().zip(reference).all(|pair| match pair {
                (Node::Text(ours), Node::Value(theirs)) => squeezed(ours) == squeezed(theirs),
                (ours, theirs) => ours == theirs,
            })
    }

    /// Each place of the table is in its line, on a character.
    fn places_hold(text: &str) {
        let matter = FrontMatter::read(text, 0..text.len(), true);
        for row in matter.rows().unwrap_or(&[]) {
            for piece in std::iter::once(&row.key).chain(&row.value) {
                let line = matter.line(text, piece.line as usize);
                let (start, end) = (piece.range.start as usize, piece.range.end as usize);
                assert!((piece.line as usize) < matter.len(), "{text:?}");
                assert!(start <= end && end <= line.len(), "{piece:?} in {text:?}");
                assert!(
                    line.is_char_boundary(start) && line.is_char_boundary(end),
                    "{piece:?} in {text:?}"
                );
            }
        }
    }

    #[test]
    fn the_reader_agrees_with_yaml_on_front_matters_as_people_write_them() {
        let blocks = [
            "title: Field notes on the Arabian oryx\nauthor: W. Mahfoudh\ndate: 2026-07-26\nstatus: published\ntags: reading, markdown, typography\ndraft: false\n",
            "layout: post\ntitle:  \"Welcome to Jekyll!\"\ndate:   2015-11-17 16:16:01 -0600\ncategories: jekyll update\n",
            "title: 'My first post'\ndate: 2024-01-15T10:00:00+01:00\ndraft: true\ntags:\n  - hugo\n  - static site\ncategories: [dev, notes]\nparams:\n  toc: true\n  math: false\n",
            "aliases:\n- Notes\n- Journal\ncssclasses: []\ncreated: 2025-03-02\nsource: https://example.org/a/b?c=d#e\n",
            "id: intro\nsidebar_position: 1\nslug: /\ndescription: >-\n  A short page\n  about the project.\nkeywords: [docs, intro]\n",
            "# front matter of a paper\ntitle: A study   # working title\n\nauthor:\n  name: A. Writer\n  affiliation:\n    name: A lab\n    city: Tunis\nabstract: |\n  First paragraph.\n\n  Second paragraph.\nlang: fr\n",
            "\"quoted key\": 1\n'single': \"two words\"\nempty:\nlast: -3.5\n",
        ];
        for text in blocks {
            places_hold(text);
            let claimed = claimed(text).unwrap_or_else(|| panic!("not read whole: {text:?}"));
            let reference = reference(text).unwrap_or_else(|| panic!("refused: {text:?}"));
            assert!(
                agree(&claimed, &reference),
                "{text:?}\n ours   {claimed:?}\n theirs {reference:?}"
            );
        }
    }

    const KEYS: &[&str] = &[
        "a",
        "b c",
        "k1",
        "x-y",
        "\"q k\"",
        "'s'",
        "a:b",
        "\u{e9}",
        "-k",
        "?k",
        "k ",
        "#k",
        "[k]",
        "k#",
        "- k",
        "? k",
        "\"e\\\"\"",
        "k\t",
    ];
    const VALUES: &[&str] = &[
        "v",
        "1",
        "true",
        "~",
        "a b",
        "\"q\"",
        "'s'",
        "\"a\\\"b\"",
        "'it''s'",
        "[a, b]",
        "[]",
        "[a, \"b, c\"]",
        "[a,]",
        "[a: b]",
        "{a: 1}",
        "a: b",
        "a #c",
        "a#c",
        "#c",
        "",
        "|",
        ">-",
        "|2",
        "|+",
        "&a v",
        "*a",
        "!t v",
        "- x",
        "-x",
        "http://e.x/y",
        "a:b",
        "@x",
        "`x`",
        "%x",
        "\u{e9} \u{fc}",
        "a\tb",
        "[a, [b]]",
        "\"open",
        "x, y",
        "[a] b",
        "\"a\" b",
        "'a' # c",
        ":x",
        "?x",
        ": x",
        "a:",
        "a ]",
        "] a",
        "[ a , 'b' ] # c",
        "[a, , b]",
        "[-1, -x]",
        "\"\"",
        "''",
        "> x",
        "|x",
        "[\"a\\\"\"]",
        "a  b",
        "-",
        "?",
        "[a #c]",
        "'a' 'b'",
        "[a,b]",
    ];
    const INDENTS: &[&str] = &[
        "", "", "", "", "", "", "  ", "  ", "  ", "  ", "    ", "    ", " ", "   ", "\t", "  \t",
    ];

    /// Lines made of the marks of YAML, in any order and at any
    /// indentation: where the reader claims to read a block whole,
    /// yaml-rust2 reads the same keys and values, and each place of
    /// the table is in its line. About one block in forty is read
    /// whole, the others hold a value kept as written or are no list
    /// of keys.
    #[test]
    #[ignore]
    fn fuzz_front_matter() {
        use proptest::prelude::*;

        fn line() -> impl Strategy<Value = String> {
            (
                prop::sample::select(INDENTS),
                0..9usize,
                prop::sample::select(KEYS),
                prop::sample::select(VALUES),
            )
                .prop_map(|(indent, shape, key, value)| match shape {
                    0..=2 => format!("{indent}{key}: {value}"),
                    3 => format!("{indent}{key}:"),
                    4 => format!("{indent}- {value}"),
                    5 => format!("{indent}# {value}"),
                    6 => String::new(),
                    7 => format!("{indent}{value}"),
                    _ => format!("{indent}{key}:\t{value}"),
                })
        }

        proptest!(ProptestConfig::with_cases(200_000), |(lines in prop::collection::vec(line(), 1..9))| {
            let text = lines.join("\n") + "\n";
            places_hold(&text);
            if let Some(claimed) = claimed(&text) {
                let reference = reference(&text);
                prop_assert!(
                    reference.as_deref().is_some_and(|theirs| agree(&claimed, theirs)),
                    "{:?}\n ours   {:?}\n theirs {:?}", text, claimed, reference
                );
            }
        });
    }
}
