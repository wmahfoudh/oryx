//! The parser of a pie chart.
//!
//! The grammar, a statement per line:
//!
//! ```text
//! pie [showData] [title <text>]
//! [title <text>]
//! "label" : <number>
//! ...
//! ```
//!
//! The title is on the first line or on a line of its own. Blank lines
//! and `%%` comments are skipped.

use super::preamble::Meta;
use super::strip_comment;
use super::token::unquote;
use crate::error::{Error, Limit};
use crate::limits::Limits;

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PieDiagram {
    pub title: Option<String>,
    /// `showData`: the legend gives each value after its label.
    pub show_data: bool,
    /// The slices as written. A value is finite and not negative, and
    /// so is their sum.
    pub entries: Vec<PieEntry>,
    /// `pie.textPosition` of the config: where the percentage of a
    /// slice is, as a part of the radius. Mermaid has 0.75.
    pub text_position: Option<f64>,
    /// `pie.donutHole` of the config: the radius of a hole in the
    /// middle, as a part of the radius. Mermaid has none.
    pub donut_hole: Option<f64>,
    /// `pie.legendPosition` of the config: `right`, `left`, `top` or
    /// `bottom`. Mermaid has `right`.
    pub legend_position: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PieEntry {
    pub label: String,
    pub value: f64,
}

impl PieDiagram {
    /// Applies what the preamble says: its title when the diagram has
    /// none of its own, and the keys of the config a pie reads.
    pub(crate) fn configure(&mut self, meta: &Meta) {
        if self.title.is_none() {
            self.title = meta.title.clone();
        }
        let number = |key: &str| {
            meta.config
                .get(key)
                .and_then(|value| value.trim().parse::<f64>().ok())
                .filter(|value| value.is_finite())
        };
        self.text_position = number("pie.textPosition");
        self.donut_hole = number("pie.donutHole");
        self.legend_position = meta.config.get("pie.legendPosition").cloned();
    }
}

pub(crate) fn parse(input: &str, limits: &Limits) -> Result<PieDiagram, Error> {
    let mut pie = PieDiagram::default();
    let mut header_seen = false;
    let mut total = 0.0;

    for (idx, raw) in input.lines().enumerate() {
        let line_no = idx + 1;
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }

        if !header_seen {
            parse_header(line, &mut pie, line_no)?;
            header_seen = true;
            continue;
        }

        if let Some(after_title) = strip_title_keyword(line) {
            if after_title.is_empty() {
                return Err(Error::malformed(line_no, "empty title after 'title'"));
            }
            pie.title = Some(after_title.to_string());
            continue;
        }

        let entry = parse_entry(line, line_no)?;
        if pie.entries.len() >= limits.nodes {
            return Err(Error::Limit(Limit::Nodes));
        }
        total += entry.value;
        if !total.is_finite() {
            return Err(Error::number(line_no, "the values are too large to add"));
        }
        pie.entries.push(entry);
    }

    if !header_seen {
        return Err(Error::Empty);
    }
    Ok(pie)
}

fn parse_header(line: &str, pie: &mut PieDiagram, line_no: usize) -> Result<(), Error> {
    let rest = line
        .strip_prefix("pie")
        .ok_or_else(|| Error::header(line_no, "expected 'pie' header"))?;
    let rest = rest.trim_start();

    let rest = if let Some(r) = rest.strip_prefix("showData") {
        pie.show_data = true;
        r.trim_start()
    } else {
        rest
    };

    if let Some(title) = strip_title_keyword(rest) {
        if title.is_empty() {
            return Err(Error::malformed(line_no, "empty title after 'title'"));
        }
        pie.title = Some(title.to_string());
    } else if !rest.is_empty() {
        return Err(Error::unknown(
            line_no,
            format!("unexpected text after 'pie': '{rest}'"),
        ));
    }
    Ok(())
}

/// The text after the word `title`, trimmed, or None when the line is
/// no title. A word that starts with `title`, as the label `titles`, is
/// not the word.
fn strip_title_keyword(s: &str) -> Option<&str> {
    let rest = s.strip_prefix("title")?;
    match rest.chars().next() {
        None => Some(""),
        Some(c) if c.is_whitespace() => Some(rest.trim()),
        _ => None,
    }
}

fn parse_entry(line: &str, line_no: usize) -> Result<PieEntry, Error> {
    let (label_raw, value_raw) = line.rsplit_once(':').ok_or_else(|| {
        Error::malformed(line_no, format!("expected '<label> : <number>': '{line}'"))
    })?;
    let label = unquote(label_raw).to_string();
    if label.is_empty() {
        return Err(Error::malformed(line_no, "empty label"));
    }
    let value: f64 = value_raw
        .trim()
        .parse()
        .map_err(|_| Error::number(line_no, format!("invalid number: '{}'", value_raw.trim())))?;
    // `parse` reads `NaN` and `inf` as numbers: a slice has neither.
    if !value.is_finite() {
        return Err(Error::number(
            line_no,
            format!("invalid number: '{}'", value_raw.trim()),
        ));
    }
    // Mermaid refuses a negative value. It is not drawn as an empty
    // slice.
    if value < 0.0 {
        return Err(Error::number(
            line_no,
            format!(
                "pie slice value must be non-negative: '{}'",
                value_raw.trim()
            ),
        ));
    }
    Ok(PieEntry { label, value })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SyntaxKind;

    fn parse(input: &str) -> Result<PieDiagram, Error> {
        super::parse(input, &Limits::default())
    }

    #[test]
    fn minimal() {
        let p = parse("pie\n\"A\" : 10\n\"B\" : 20\n").unwrap();
        assert_eq!(p.title, None);
        assert!(!p.show_data);
        assert_eq!(p.entries.len(), 2);
        assert_eq!(p.entries[0].label, "A");
        assert_eq!(p.entries[0].value, 10.0);
        assert_eq!(p.entries[1].label, "B");
        assert_eq!(p.entries[1].value, 20.0);
    }

    #[test]
    fn with_title_and_show_data() {
        let p = parse("pie showData title My Chart\n\"X\" : 1.5\n").unwrap();
        assert_eq!(p.title.as_deref(), Some("My Chart"));
        assert!(p.show_data);
        assert_eq!(p.entries[0].value, 1.5);
    }

    #[test]
    fn standalone_title_line() {
        let p =
            parse("pie showData\ntitle Key elements in Product X\n\"Calcium\" : 42.96\n").unwrap();
        assert_eq!(p.title.as_deref(), Some("Key elements in Product X"));
        assert!(p.show_data);
        assert_eq!(p.entries.len(), 1);
        assert_eq!(p.entries[0].label, "Calcium");
        assert_eq!(p.entries[0].value, 42.96);
    }

    #[test]
    fn empty_standalone_title_errors() {
        let err = parse("pie\ntitle\n").unwrap_err();
        match err {
            Error::Syntax { line, message, .. } => {
                assert_eq!(line, 2);
                assert!(message.contains("empty title"));
            }
            e => panic!("unexpected: {e:?}"),
        }
    }

    #[test]
    fn title_prefixed_label_is_a_slice() {
        let p = parse("pie\n\"titles\" : 3\n").unwrap();
        assert_eq!(p.title, None);
        assert_eq!(p.entries[0].label, "titles");
        assert_eq!(p.entries[0].value, 3.0);
    }

    #[test]
    fn unquoted_label() {
        let p = parse("pie\nFoo : 3\n").unwrap();
        assert_eq!(p.entries[0].label, "Foo");
    }

    #[test]
    fn skips_comments_and_blanks() {
        let p = parse("pie\n%% a comment\n\n\"A\" : 1\n%% trailing\n").unwrap();
        assert_eq!(p.entries.len(), 1);
    }

    #[test]
    fn rejects_bad_entry() {
        let err = parse("pie\nno colon here\n").unwrap_err();
        match err {
            Error::Syntax { line, .. } => assert_eq!(line, 2),
            e => panic!("unexpected: {e:?}"),
        }
    }

    #[test]
    fn rejects_bad_number() {
        let err = parse("pie\n\"A\" : not-a-number\n").unwrap_err();
        match err {
            Error::Syntax { line, message, .. } => {
                assert_eq!(line, 2);
                assert!(message.contains("invalid number"));
            }
            e => panic!("unexpected: {e:?}"),
        }
    }

    #[test]
    fn rejects_negative_value() {
        let err = parse("pie\n\"A\" : -5\n").unwrap_err();
        match err {
            Error::Syntax { line, message, .. } => {
                assert_eq!(line, 2);
                assert!(message.contains("non-negative"));
            }
            e => panic!("unexpected: {e:?}"),
        }
    }

    #[test]
    fn missing_header_is_empty() {
        assert_eq!(parse("\n\n").unwrap_err(), Error::Empty);
    }

    #[test]
    fn classifies_missing_header() {
        assert!(matches!(
            parse("notpie\n").unwrap_err(),
            Error::Syntax {
                kind: SyntaxKind::MissingHeader,
                ..
            }
        ));
    }

    #[test]
    fn rejects_a_value_that_is_no_finite_number() {
        for value in ["NaN", "inf", "-inf", "infinity", "1e999"] {
            let err = parse(&format!("pie\n\"A\" : {value}\n")).unwrap_err();
            assert!(
                matches!(
                    err,
                    Error::Syntax {
                        kind: SyntaxKind::InvalidNumber,
                        line: 2,
                        ..
                    }
                ),
                "{value}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_values_whose_sum_is_not_finite() {
        let err = parse("pie\n\"A\" : 1e308\n\"B\" : 1e308\n").unwrap_err();
        assert!(matches!(
            err,
            Error::Syntax {
                kind: SyntaxKind::InvalidNumber,
                line: 3,
                ..
            }
        ));
    }

    #[test]
    fn refuses_more_slices_than_the_limit() {
        let limits = Limits {
            nodes: 2,
            ..Limits::default()
        };
        assert!(super::parse("pie\na: 1\nb: 1\n", &limits).is_ok());
        assert_eq!(
            super::parse("pie\na: 1\nb: 1\nc: 1\n", &limits),
            Err(Error::Limit(Limit::Nodes))
        );
    }

    #[test]
    fn a_colon_and_a_comment_mark_inside_quotes_are_text() {
        let p = parse("pie\n\"a: b %% c\" : 2 %% two\n").unwrap();
        assert_eq!(p.entries[0].label, "a: b %% c");
        assert_eq!(p.entries[0].value, 2.0);
    }
}
