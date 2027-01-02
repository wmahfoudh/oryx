//! The cursor of the flowchart's parser.
//!
//! The grammar of a flowchart has its own rules for a comment, a name
//! and a quoted text, so it does not use the reader that the other types
//! share. A comment is a whole line, `%%` inside a line is text, and a
//! quoted text has no escape.

use super::model::Stroke;
use crate::ends::Head;
use crate::error::Error;

/// The words that open a statement and name no box. A name can start
/// with one that a letter, a digit or `_` follows: `ending`.
const KEYWORDS: [&str; 15] = [
    "style",
    "subgraph",
    "linkStyle",
    "interpolate",
    "flowchart-elk",
    "flowchart",
    "graph",
    "end",
    "classDef",
    "class",
    "swimlane-beta",
    "_self",
    "_blank",
    "_parent",
    "_top",
];

/// A line of a flowchart as it is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Link {
    pub stroke: Stroke,
    /// The mark before the line: `<`, `x` or `o`.
    pub start: Head,
    pub end: Head,
    pub length: usize,
}

/// What opens at the cursor where a line can be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Opening {
    /// A whole line: `-->`.
    Whole(Link),
    /// The first part of a line with its words in it: `-- words -->`.
    Words(Stroke, Head),
}

pub(super) struct Scan<'a> {
    /// The source without its comments.
    text: &'a str,
    at: usize,
    /// Where each line of the text starts, with its number in the source.
    lines: Vec<(usize, usize)>,
    /// The last run of characters that was searched for a name of a line.
    /// A source can be one long run, so it is searched once.
    run: Run,
}

/// A run of characters that the name of a line can have: where it starts
/// and ends, and the last `@` in it that opens no `@{` and no quote.
#[derive(Debug, Clone, Copy, Default)]
struct Run {
    start: usize,
    end: usize,
    last: Option<usize>,
}

/// The source without the lines that are comments, each other line ended
/// by a line feed, and where each line starts with its number.
pub(super) fn uncomment(source: &str) -> (String, Vec<(usize, usize)>) {
    let mut text = String::with_capacity(source.len() + 1);
    let mut lines = Vec::new();
    for (index, line) in source.lines().enumerate() {
        let start = line.trim_start();
        if start.starts_with("%%") && !start.starts_with("%%{") {
            continue;
        }
        lines.push((text.len(), index + 1));
        text.push_str(line);
        text.push('\n');
    }
    (text, lines)
}

impl<'a> Scan<'a> {
    pub(super) fn new(text: &'a str, lines: Vec<(usize, usize)>) -> Scan<'a> {
        Scan {
            text,
            at: 0,
            lines,
            run: Run::default(),
        }
    }

    pub(super) fn at(&self) -> usize {
        self.at
    }

    pub(super) fn go_to(&mut self, at: usize) {
        self.at = at;
    }

    pub(super) fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    /// The line of the source that the cursor is on.
    pub(super) fn line(&self) -> usize {
        self.line_of(self.at)
    }

    fn line_of(&self, at: usize) -> usize {
        // The end of the text is on its last line.
        let at = at.min(self.text.len().saturating_sub(1));
        let after = self.lines.partition_point(|(start, _)| *start <= at);
        after.checked_sub(1).map_or(1, |index| self.lines[index].1)
    }

    /// What is left of the line, for a message.
    pub(super) fn rest_of_line(&self) -> &'a str {
        self.rest().lines().next().unwrap_or("").trim()
    }

    pub(super) fn starts(&self, text: &str) -> bool {
        self.rest().starts_with(text)
    }

    /// Passes over `text` when it is at the cursor.
    pub(super) fn mark(&mut self, text: &str) -> bool {
        let found = self.starts(text);
        if found {
            self.at += text.len();
        }
        found
    }

    /// Whether `word` is at the cursor as a whole word.
    pub(super) fn at_word(&self, word: &str) -> bool {
        self.rest().strip_prefix(word).is_some_and(|after| {
            !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        })
    }

    /// Passes over the blanks of the line, and says whether there is one.
    pub(super) fn blanks(&mut self) -> bool {
        self.pass(|c| c.is_whitespace() && c != '\n')
    }

    /// Passes over the blanks and the line ends.
    pub(super) fn spaces(&mut self) -> bool {
        self.pass(char::is_whitespace)
    }

    fn pass(&mut self, is: impl Fn(char) -> bool) -> bool {
        let rest = self.rest();
        let length = rest.find(|c| !is(c)).unwrap_or(rest.len());
        self.at += length;
        length > 0
    }

    /// Whether a statement ends at the cursor.
    pub(super) fn at_end(&self) -> bool {
        self.rest().is_empty() || self.starts("\n") || self.starts(";")
    }

    /// The text up to the end of the statement.
    pub(super) fn statement(&mut self) -> &'a str {
        let rest = self.rest();
        let length = rest.find(['\n', ';']).unwrap_or(rest.len());
        self.at += length;
        rest[..length].trim()
    }

    /// The word at the cursor that names no box.
    pub(super) fn keyword(&self) -> Option<&'static str> {
        KEYWORDS
            .into_iter()
            .find(|word| self.at_word(word))
            .or_else(|| {
                // These three are keywords when a blank follows.
                ["click", "call", "href"].into_iter().find(|word| {
                    let after = self.rest().strip_prefix(word);
                    after.is_some_and(|after| after.starts_with(char::is_whitespace))
                })
            })
    }

    /// The name of a box, of a group or of a class. It has no blank and
    /// no bracket. A `-` is a part of it when no line starts there, and
    /// so are an `x` and an `o`.
    pub(super) fn name(&mut self) -> Option<&'a str> {
        let start = self.at;
        while self.line_name_end().is_none() {
            let length = self.piece();
            if length == 0 {
                break;
            }
            self.at += length;
        }
        (self.at > start).then(|| &self.text[start..self.at])
    }

    /// The length of the next part of a name, zero at its end.
    fn piece(&self) -> usize {
        let rest = self.rest();
        let Some(c) = rest.chars().next() else {
            return 0;
        };
        if self.keyword().is_some() {
            return 0;
        }
        match c {
            '0'..='9' => rest.bytes().take_while(u8::is_ascii_digit).count(),
            ':' if rest.starts_with(":::") => 0,
            ':' | ',' | '&' | '*' => 1,
            '#' if is_code(rest) => 0,
            'x' | 'o' | '.' | '-' if self.opening().is_some() => 0,
            '-' => part_of_name(rest).max(1),
            '@' | '"' => 0,
            c if c.is_ascii() => part_of_name(rest),
            c if c.is_alphabetic() => c.len_utf8(),
            _ => 0,
        }
    }

    /// The name of a line before it, `name@-->`, without its `@`.
    pub(super) fn line_name(&mut self) -> Option<&'a str> {
        let end = self.line_name_end()?;
        let name = &self.text[self.at..end];
        self.at = end + 1;
        Some(name)
    }

    /// Where the name of a line that starts at the cursor ends, at its `@`.
    fn line_name_end(&mut self) -> Option<usize> {
        if !(self.run.start..self.run.end).contains(&self.at) {
            self.run = self.run();
        }
        self.run.last.filter(|last| *last > self.at)
    }

    fn run(&self) -> Run {
        let rest = self.rest();
        let stops = |c: char| c.is_whitespace() || "\"[](){}|".contains(c);
        let length = rest.find(stops).unwrap_or(rest.len());
        let run = &rest[..length];
        let last = run.rmatch_indices('@').map(|(at, _)| at).find(|at| {
            let after = &rest[at + 1..];
            !after.is_empty() && !after.starts_with(['{', '"'])
        });
        Run {
            start: self.at,
            end: self.at + length,
            last: last.map(|at| self.at + at),
        }
    }

    /// The line that opens at the cursor, the blanks and the line ends
    /// before it included. The cursor does not move.
    fn opening(&self) -> Option<(Opening, usize)> {
        let rest = self.rest();
        let from = rest.trim_start();
        let (start, body) = match from.chars().next()? {
            '<' => (Head::Arrow, &from[1..]),
            'x' => (Head::Cross, &from[1..]),
            'o' => (Head::Circle, &from[1..]),
            _ => (Head::None, from),
        };
        let before = rest.len() - body.len();
        for stroke in [Stroke::Normal, Stroke::Thick, Stroke::Dotted] {
            if let Some((link, length)) = whole(body, stroke) {
                let link = Link { start, ..link };
                return Some((Opening::Whole(link), before + length));
            }
        }
        if start == Head::None {
            if let Some((link, length)) = whole(body, Stroke::Invisible) {
                return Some((Opening::Whole(link), before + length));
            }
        }
        let words = [
            ("--", Stroke::Normal),
            ("==", Stroke::Thick),
            ("-.", Stroke::Dotted),
        ];
        let (mark, stroke) = words.into_iter().find(|(mark, _)| body.starts_with(mark))?;
        Some((Opening::Words(stroke, start), before + mark.len()))
    }

    /// Reads the line that opens at the cursor, with the blanks and the
    /// line ends around it.
    pub(super) fn link(&mut self) -> Option<Opening> {
        let (opening, length) = self.opening()?;
        self.at += length;
        self.spaces();
        Some(opening)
    }

    /// Reads the words in a line, then the end of the line, which has the
    /// stroke of its start.
    pub(super) fn words(&mut self, stroke: Stroke) -> Result<(String, Link), Error> {
        let opened = self.line();
        let own = match stroke {
            Stroke::Thick => '=',
            Stroke::Dotted => '.',
            _ => '-',
        };
        let mut words = String::new();
        let quoted = self.starts("\"");
        if quoted {
            words = self.quoted()?;
        }
        loop {
            let rest = self.rest();
            let blank = rest.len() - rest.trim_start().len();
            let after = &rest[blank..];
            let body = after.strip_prefix(['<', 'x', 'o']).unwrap_or(after);
            if let Some((mut link, length)) = whole(body, stroke) {
                // `x--x` has a head at each end, as `<-->`.
                let start = match after.chars().next() {
                    Some('<') => Head::Arrow,
                    Some('x') => Head::Cross,
                    Some('o') => Head::Circle,
                    _ => Head::None,
                };
                if body.len() < after.len() && start == link.end {
                    link.start = start;
                }
                self.at += rest.len() - body.len() + length;
                self.spaces();
                return Ok((words, link));
            }
            let Some(c) = after.chars().next() else {
                let message = "the words of a line are not closed: an arrow such as --> is missing";
                return Err(Error::unclosed(opened, message));
            };
            let double = c != '-' || after.starts_with("--");
            if quoted || c == '"' || c == own && double {
                let found = self.rest_of_line();
                return Err(Error::malformed(
                    self.line_of(self.at + blank),
                    format!("the words of a line end with an arrow such as -->: '{found}'"),
                ));
            }
            let length = blank + c.len_utf8();
            words.push_str(&rest[..length]);
            self.at += length;
        }
    }

    /// The text of a label, up to one of the marks that close it. The
    /// cursor is after the mark that opens it. Answers the text and the
    /// mark that closed it.
    ///
    /// A label with a bracket or a quote inside goes between quotes. A
    /// `|` is a part of the labels whose sides are slanted or round.
    pub(super) fn label(
        &mut self,
        opened: usize,
        closes: &[&'static str],
        bar: bool,
    ) -> Result<(String, &'static str), Error> {
        let mut text = String::new();
        if self.starts("\"") {
            text = self.quoted()?;
        }
        loop {
            if let Some(close) = closes.iter().find(|close| self.starts(close)) {
                self.at += close.len();
                return Ok((text, close));
            }
            let close = closes[0];
            let Some(c) = self.rest().chars().next() else {
                let message = format!("the label is not closed: '{close}' is missing");
                return Err(Error::unclosed(opened, message));
            };
            if "[](){}\"".contains(c) || c == '|' && !bar {
                let line = self.line();
                // A label that goes on over other lines is one that was
                // not closed on its own.
                return Err(if line > opened {
                    let message = format!("the label is not closed: '{close}' is missing");
                    Error::unclosed(opened, message)
                } else {
                    let message = format!("a label with '{c}' in it goes between quotes: \"...\"");
                    Error::malformed(line, message)
                });
            }
            text.push(c);
            self.at += c.len_utf8();
        }
    }

    /// The text between the quote at the cursor and the next one. A
    /// markdown text, `"` and a backtick on each side, has its backticks.
    pub(super) fn quoted(&mut self) -> Result<String, Error> {
        let opened = self.line();
        let rest = &self.rest()[1..];
        let close = if rest.starts_with('`') { "`\"" } else { "\"" };
        let from = usize::from(rest.starts_with('`'));
        let Some(length) = rest[from..].find(close) else {
            let message = "a quote is not closed: a second one is missing";
            return Err(Error::unclosed(opened, message));
        };
        let end = from + length + close.len() - 1;
        self.at += end + 2;
        Ok(rest[..end].to_string())
    }
}

/// Whether a code such as `#quot;` or `#35;` starts the text.
fn is_code(text: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let Some(after) = text.strip_prefix('#') else {
        return false;
    };
    let length = after.find(|c| !word(c)).unwrap_or(after.len());
    length > 0 && after[length..].starts_with(';')
}

/// The length of the letters, the digits and the marks that a name has
/// at the start of the text. A `-` is one when no line can start there.
fn part_of_name(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut at = 0;
    while let Some(&b) = bytes.get(at) {
        let is = match b {
            b'#' => !is_code(&text[at..]),
            b'-' => bytes.get(at + 1).is_some_and(|next| !b">-.".contains(next)),
            _ => b.is_ascii_alphanumeric() || b"!\"$%&'*+.`?\\_/".contains(&b),
        };
        if !is {
            break;
        }
        at += 1;
    }
    at
}

/// A whole line of one stroke at the start of the text, after its first
/// mark, with its length in the text. The heads are `>`, `x` and `o`.
fn whole(text: &str, stroke: Stroke) -> Option<(Link, usize)> {
    let count = |text: &str, mark: u8| text.bytes().take_while(|b| *b == mark).count();
    let (mut at, length) = match stroke {
        Stroke::Normal | Stroke::Thick => {
            let marks = count(text, if stroke == Stroke::Normal { b'-' } else { b'=' });
            if marks < 2 {
                return None;
            }
            (marks, marks - 1)
        }
        Stroke::Dotted => {
            let dash = usize::from(text.starts_with('-'));
            let dots = count(&text[dash..], b'.');
            if dots == 0 || !text[dash + dots..].starts_with('-') {
                return None;
            }
            (dash + dots + 1, dots)
        }
        Stroke::Invisible => {
            let marks = count(text, b'~');
            return (marks > 2).then(|| {
                let link = Link {
                    stroke,
                    start: Head::None,
                    end: Head::None,
                    length: marks - 2,
                };
                (link, marks)
            });
        }
    };
    let end = match text.as_bytes().get(at) {
        Some(b'>') => Head::Arrow,
        Some(b'x') => Head::Cross,
        Some(b'o') => Head::Circle,
        _ => Head::None,
    };
    let mut length = length;
    if end != Head::None {
        at += 1;
    } else if stroke != Stroke::Dotted {
        // The last mark of a line with no head stands for it: `---` is as
        // long as `-->`, and `--` opens a line with words.
        if at < 3 {
            return None;
        }
        length -= 1;
    }
    let link = Link {
        stroke,
        start: Head::None,
        end,
        length,
    };
    Some((link, at))
}
