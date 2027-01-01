//! The reader of statements: a cursor over the cleaned source of a
//! diagram.
//!
//! The grammars of Mermaid share their marks: a statement ends with its
//! line, `%%` starts a comment, a keyword ends at a blank, a text is
//! between quotes of either kind, and `accTitle` and `accDescr` describe
//! the diagram anywhere in it. The cursor reads these and counts the
//! lines, so a parser says only what its own grammar adds.
//!
//! A blank is a space or a tab, as in Mermaid: any other white space
//! between two words is a fault.

use crate::error::Error;

pub(crate) struct Reader<'a> {
    text: &'a str,
    at: usize,
    line: usize,
}

const BLANKS: [char; 2] = [' ', '\t'];

impl<'a> Reader<'a> {
    /// A cursor on the first statement of the source.
    pub(crate) fn new(text: &'a str) -> Reader<'a> {
        let mut reader = Reader {
            text,
            at: 0,
            line: 1,
        };
        reader.go(text.len() - text.trim_start().len());
        reader.next_line();
        reader
    }

    /// The line the cursor is on, from 1.
    pub(crate) fn line(&self) -> usize {
        self.line
    }

    fn left(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn go(&mut self, to: usize) {
        let passed = &self.text.as_bytes()[self.at..to];
        self.line += passed.iter().filter(|b| **b == b'\n').count();
        self.at = to;
    }

    /// Goes past blanks, then past a comment, up to the end of the line.
    fn blanks(&mut self) {
        let left = self.left();
        self.at += left.len() - left.trim_start_matches(BLANKS).len();
        if self.left().starts_with("%%") {
            self.at += self.to_line_end().len();
        }
    }

    /// The text from the cursor to the end of its line.
    fn to_line_end(&self) -> &'a str {
        let left = self.left();
        let end = left.find(['\n', '\r']).unwrap_or(left.len());
        &left[..end]
    }

    pub(crate) fn at_end(&self) -> bool {
        self.left().is_empty()
    }

    /// Whether the line has no more than blanks and a comment.
    pub(crate) fn at_line_end(&mut self) -> bool {
        self.blanks();
        self.to_line_end().is_empty()
    }

    /// Goes to the next statement, past the end of the line, the empty
    /// lines and the comments. False at the end of the source.
    pub(crate) fn next_line(&mut self) -> bool {
        loop {
            if self.at_line_end() {
                if self.at_end() {
                    return false;
                }
                self.go(self.at + 1);
                continue;
            }
            // Mermaid takes the lines of comments away first, and any
            // white space can come before their `%%`.
            let line = self.to_line_end();
            if !line.trim_start().starts_with("%%") {
                return true;
            }
            self.at += line.len();
        }
    }

    /// Reads a keyword, which ends at a blank, at a comment or at the
    /// end of the line.
    pub(crate) fn word(&mut self, word: &str) -> bool {
        self.blanks();
        let Some(after) = self.to_line_end().strip_prefix(word) else {
            return false;
        };
        let ends = after.is_empty() || after.starts_with(BLANKS) || after.starts_with("%%");
        if ends {
            self.at += word.len();
        }
        ends
    }

    /// Reads a mark of the grammar.
    pub(crate) fn mark(&mut self, mark: char) -> bool {
        self.blanks();
        let found = self.left().starts_with(mark);
        if found {
            self.at += mark.len_utf8();
        }
        found
    }

    /// Reads up to a blank, a comment or the end of the line.
    pub(crate) fn token(&mut self) -> &'a str {
        self.blanks();
        let line = self.to_line_end();
        let end = line.find(BLANKS).unwrap_or(line.len());
        let token = &line[..line.find("%%").map_or(end, |comment| comment.min(end))];
        self.at += token.len();
        token
    }

    /// Reads the rest of the line up to a comment, a quote or not, as
    /// one text: trimmed, with each run of blanks as one space.
    pub(crate) fn rest(&mut self) -> String {
        let line = self.to_line_end();
        let tail = &line[..line.find("%%").unwrap_or(line.len())];
        self.at += tail.len();
        let mut text = String::with_capacity(tail.len());
        let mut run = 0;
        for c in tail.trim().chars() {
            run = if BLANKS.contains(&c) { run + 1 } else { 0 };
            match run {
                0 | 1 => text.push(c),
                2 => {
                    text.pop();
                    text.push(' ');
                }
                _ => {}
            }
        }
        text
    }

    /// Reads a text between two double quotes or two single ones, over
    /// several lines too. A `\` before a character writes it: a quote,
    /// another `\`, or the line feed of `\n`. None when no quote is
    /// there.
    pub(crate) fn quoted(&mut self) -> Result<Option<String>, Error> {
        self.blanks();
        let left = self.left();
        let mut chars = left.char_indices();
        let Some((_, quote @ ('"' | '\''))) = chars.next() else {
            return Ok(None);
        };
        let mut text = String::new();
        while let Some((at, c)) = chars.next() {
            match c {
                _ if c == quote => {
                    self.go(self.at + at + 1);
                    return Ok(Some(text));
                }
                '\\' => match chars.next() {
                    None | Some((_, '\n' | '\r' | '\u{2028}' | '\u{2029}')) => break,
                    Some((_, c)) => text.push(escaped(c)),
                },
                // The line feed after it ends the line.
                '\r' => {}
                _ => text.push(c),
            }
        }
        Err(Error::unclosed(
            self.line,
            format!("the text is not closed: a second {quote} is missing"),
        ))
    }

    /// Reads an `accTitle` or an `accDescr`, and answers whether one was
    /// there. They describe the diagram to a screen reader, and a
    /// drawing has no place for them.
    pub(crate) fn description(&mut self) -> Result<bool, Error> {
        self.blanks();
        let left = self.left();
        if let Some(after) = left.strip_prefix("accTitle") {
            if !after.trim_start_matches(BLANKS).starts_with(':') {
                return Err(Error::malformed(
                    self.line,
                    "':' is missing after 'accTitle'",
                ));
            }
            self.rest();
            return Ok(true);
        }
        let Some(after) = left.strip_prefix("accDescr") else {
            return Ok(false);
        };
        if after.trim_start_matches(BLANKS).starts_with(':') {
            self.rest();
            return Ok(true);
        }
        let Some(inside) = after.trim_start().strip_prefix('{') else {
            return Err(Error::malformed(
                self.line,
                "':' or '{' is missing after 'accDescr'",
            ));
        };
        let Some(close) = inside.find('}') else {
            return Err(Error::unclosed(
                self.line,
                "the description is not closed: '}' is missing after 'accDescr {'",
            ));
        };
        self.go(self.text.len() - inside.len() + close + 1);
        Ok(true)
    }
}

/// The character that `\` and `c` write.
fn escaped(c: char) -> char {
    match c {
        'b' => '\u{8}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\u{b}',
        '0' => '\0',
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SyntaxKind;

    #[test]
    fn a_line_ends_at_its_comment() {
        let mut reader = Reader::new("\n %% first\n\n  one %% a comment\n\t\n%% two\r\nthree%%x\n");
        assert_eq!((reader.line(), reader.word("one")), (4, true));
        assert!(reader.at_line_end());
        assert!(reader.next_line());
        assert_eq!((reader.line(), reader.word("three")), (7, true));
        assert!(reader.at_line_end() && !reader.next_line());
    }

    #[test]
    fn a_keyword_ends_at_a_blank() {
        for text in ["pie", "pie ", "pie\tx", "pie%% x", "pie\n"] {
            assert!(Reader::new(text).word("pie"), "{text:?}");
        }
        for text in ["pies", "pie:", "pie\"a\"", "pie\u{a0}x", "pi"] {
            assert!(!Reader::new(text).word("pie"), "{text:?}");
        }
    }

    #[test]
    fn a_text_is_between_two_quotes_of_one_kind() {
        let read = |text: &str| Reader::new(text).quoted();
        assert_eq!(read("no quote"), Ok(None));
        assert_eq!(read("\"it's\" : 1"), Ok(Some("it's".into())));
        assert_eq!(read("'a \"b\"'"), Ok(Some("a \"b\"".into())));
        assert_eq!(
            read(r#""a\"b\\c\nd\x""#),
            Ok(Some("a\"b\\c\ndx".to_string()))
        );
        // `%%` between the quotes is text.
        assert_eq!(read("\"100%% sure\""), Ok(Some("100%% sure".into())));
    }

    #[test]
    fn a_text_over_two_lines_counts_them() {
        let mut reader = Reader::new("\"a\r\nb\" : 1");
        assert_eq!(reader.quoted(), Ok(Some("a\nb".into())));
        assert_eq!(reader.line(), 2);
    }

    #[test]
    fn a_text_that_is_never_closed_is_a_fault_at_its_quote() {
        for text in ["\n\"a\nb", "\n'a\"", "\n\"a\\", "\n\"a\\\n\""] {
            let mut reader = Reader::new(text);
            assert!(
                matches!(
                    reader.quoted(),
                    Err(Error::Syntax {
                        kind: SyntaxKind::Unclosed,
                        line: 2,
                        ..
                    })
                ),
                "{text:?}"
            );
        }
    }

    #[test]
    fn the_rest_of_a_line_is_one_text() {
        let rest = |text: &str| Reader::new(text).rest();
        assert_eq!(rest("a   b \t c  %% d\ne"), "a b c");
        assert_eq!(rest("a\tb\u{a0}"), "a\tb");
        assert_eq!(rest("\"100%% sure\""), "\"100");
    }

    #[test]
    fn a_description_is_passed_over() {
        for text in [
            "accTitle: Pets",
            "accTitle : Pets %% c",
            "accDescr\t: all",
            "accDescr { one }",
            "accDescr\n{\n  one\n\n  two\n} %% c",
        ] {
            let mut reader = Reader::new(text);
            assert_eq!(reader.description(), Ok(true), "{text:?}");
            assert!(reader.at_line_end(), "{text:?}");
        }
        assert_eq!(Reader::new("title x").description(), Ok(false));
        // What follows the brace is left to read.
        let mut reader = Reader::new("accDescr {\n} more");
        assert_eq!(reader.description(), Ok(true));
        assert!(reader.line() == 2 && reader.word("more"));
    }

    #[test]
    fn a_description_with_a_part_missing_is_a_fault_at_its_line() {
        for (text, wanted) in [
            ("\naccTitle Pets", SyntaxKind::Malformed),
            ("\naccDescription: x", SyntaxKind::Malformed),
            ("\naccDescr {\n  the pets\n", SyntaxKind::Unclosed),
        ] {
            match Reader::new(text).description() {
                Err(Error::Syntax { kind, line, .. }) => {
                    assert_eq!((kind, line), (wanted, 2), "{text:?}");
                }
                other => panic!("{text:?}: {other:?}"),
            }
        }
    }
}
