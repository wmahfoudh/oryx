//! The parser of a pie.
//!
//! The grammar is Mermaid's:
//!
//! ```text
//! pie [showData] [statement]
//! statement
//! ...
//! ```
//!
//! A statement is a slice (`"label" : number`), `title` with its text,
//! `accTitle` or `accDescr`. Each is on a line of its own, and the first
//! can be on the line of `pie`.

use crate::color;
use crate::error::{Error, Limit};
use crate::limits::Limits;
use crate::parse::{Meta, Reader};
use crate::shape::Color;

/// The slices that have a color of their own. The next ones take the
/// colors again from the first.
pub(super) const SLICE_COLORS: usize = 12;

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PieDiagram {
    pub title: Option<String>,
    /// `showData`: the legend gives each value after its label.
    pub show_data: bool,
    /// The slices as written, one per label. A value is finite and not
    /// negative. The sum of them can pass the largest number.
    pub entries: Vec<PieEntry>,
    /// `pie.textPosition` of the config: where the percentage of a
    /// slice is, as a part of the radius. Mermaid has 0.75.
    pub text_position: Option<f64>,
    /// `pie.donutHole` of the config: the radius of a hole in the
    /// middle, as a part of the radius. Mermaid has none.
    pub donut_hole: Option<f64>,
    /// `pie.legendPosition` of the config: `right`, `left`, `top`,
    /// `bottom` or `center`. Mermaid has `right`.
    pub legend_position: Option<String>,
    /// `pie.highlightSlice` of the config: the label of a slice that is
    /// drawn larger.
    pub highlight: Option<String>,
    pub colors: PieColors,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PieEntry {
    pub label: String,
    pub value: f64,
}

/// The colors the author wrote in the `themeVariables` of the config.
/// One that is not written, or is no color, is the host's.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PieColors {
    /// `pie1` to `pie12`.
    pub slices: [Option<Color>; SLICE_COLORS],
    /// `pieTitleTextColor`.
    pub title: Option<Color>,
    /// `pieSectionTextColor`, the percentages.
    pub percentage: Option<Color>,
    /// `pieLegendTextColor`.
    pub legend: Option<Color>,
    /// `pieStrokeColor`, the lines between the slices.
    pub line: Option<Color>,
    /// `pieOuterStrokeColor`, the line around the pie.
    pub outline: Option<Color>,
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
        self.highlight = meta.config.get("pie.highlightSlice").cloned();

        let written = |name: &str| meta.config.get(&format!("themeVariables.{name}"));
        let paint = |name: &str| color::paint(written(name)?);
        let text = |name: &str| color::parse(written(name)?);
        self.colors = PieColors {
            slices: std::array::from_fn(|slice| paint(&format!("pie{}", slice + 1))),
            title: text("pieTitleTextColor"),
            percentage: text("pieSectionTextColor"),
            legend: text("pieLegendTextColor"),
            line: paint("pieStrokeColor"),
            outline: paint("pieOuterStrokeColor"),
        };
    }
}

pub(crate) fn parse(input: &str, limits: &Limits) -> Result<PieDiagram, Error> {
    let mut reader = Reader::new(input);
    if reader.at_end() {
        return Err(Error::Empty);
    }
    if !reader.word("pie") {
        return Err(Error::header(reader.line(), "a pie starts with 'pie'"));
    }
    let mut pie = PieDiagram {
        show_data: reader.word("showData"),
        ..PieDiagram::default()
    };
    // The slices read so far, those that are left out included. Past
    // the limit they are counted alone, for the message.
    let mut read = 0;
    loop {
        if !reader.at_line_end() {
            if let Some(entry) = statement(&mut reader, &mut pie)? {
                read += 1;
                // Mermaid keeps the first value of a label, and leaves
                // out a value past the largest number.
                let keeps = read <= limits.nodes
                    && entry.value.is_finite()
                    && pie.entries.iter().all(|known| known.label != entry.label);
                if keeps {
                    pie.entries.push(entry);
                }
            }
            if !reader.at_line_end() {
                return Err(Error::unknown(
                    reader.line(),
                    format!(
                        "each slice goes on its own line: unexpected '{}'",
                        reader.rest()
                    ),
                ));
            }
        }
        if !reader.next_line() {
            break;
        }
    }
    if read > limits.nodes {
        return Err(Error::Limit(Limit::Nodes {
            name: "entries",
            count: read,
            most: limits.nodes,
        }));
    }
    Ok(pie)
}

/// Reads a statement. One that is a slice is the answer, and a title is
/// set on the pie: the last one wins, an empty one too.
fn statement(reader: &mut Reader<'_>, pie: &mut PieDiagram) -> Result<Option<PieEntry>, Error> {
    if reader.description()? {
        return Ok(None);
    }
    if reader.word("title") {
        pie.title = Some(reader.rest()).filter(|title| !title.is_empty());
        return Ok(None);
    }
    let opened = reader.line();
    if let Some(label) = reader.quoted()? {
        let line = reader.line();
        if !reader.mark(':') {
            // A quote that is not closed on its line goes on to the
            // next quote of the source, in the middle of another slice.
            return Err(if line > opened {
                Error::unclosed(
                    opened,
                    format!("a quote is missing: the label goes on to line {line}"),
                )
            } else {
                Error::malformed(line, "':' and a value are missing after the label")
            });
        }
        let value = value(reader.token(), line)?;
        return Ok(Some(PieEntry { label, value }));
    }
    let line = reader.line();
    if reader.word("showData") {
        return Err(Error::unknown(
            line,
            "'showData' goes on the first line, after 'pie'",
        ));
    }
    let found = reader.rest();
    Err(if found.contains(':') {
        Error::malformed(line, format!("a label goes between quotes: '{found}'"))
    } else {
        Error::unknown(
            line,
            format!("expected \"label\" : number, found '{found}'"),
        )
    })
}

/// A number as Mermaid's grammar has it: digits, with a point and more
/// digits after them or not. A number of one digit or more starts with
/// no zero, unless it has a point.
fn value(text: &str, line: usize) -> Result<f64, Error> {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let size = text.strip_prefix('-').unwrap_or(text);
    let reads = match size.split_once('.') {
        Some((whole, part)) => digits(whole) && digits(part),
        None => digits(size) && (size == "0" || !size.starts_with('0')),
    };
    if text.is_empty() {
        return Err(Error::number(line, "a value is missing after ':'"));
    }
    let Some(value) = reads.then(|| text.parse::<f64>().ok()).flatten() else {
        return Err(Error::number(
            line,
            format!("a value is a number such as 42 or 3.5, not '{text}'"),
        ));
    };
    if value < 0.0 {
        return Err(Error::number(
            line,
            format!("a value cannot be negative: '{text}'"),
        ));
    }
    // `-0` is zero.
    Ok(value.abs())
}

#[cfg(test)]
mod tests {
    use super::super::cases::{Pie, CASES};
    use super::super::layout::number;
    use super::*;
    use crate::error::SyntaxKind;

    fn parse(input: &str) -> Result<PieDiagram, Error> {
        super::parse(input, &Limits::default())
    }

    /// The pie of a whole source, its preamble included.
    fn read(source: &str) -> PieDiagram {
        match crate::parse::parse(source, &Limits::default()).map(|parsed| parsed.diagram) {
            Ok(crate::parse::Diagram::Pie(pie)) => pie,
            Err(e) => panic!("{source:?}: {e:?}"),
        }
    }

    fn fault(input: &str) -> (SyntaxKind, usize, String) {
        match parse(input) {
            Err(Error::Syntax {
                kind,
                line,
                message,
            }) => (kind, line, message),
            other => panic!("{input:?}: {other:?}"),
        }
    }

    /// The sources of Mermaid's tests that the crate answers another
    /// way, each with its answer.
    const DEPARTURES: &[(&str, Result<usize, usize>)] = &[
        // A block between two `---` lines inside the diagram: Mermaid
        // passes over it, and here it is a fault at its first line.
        ("pie\n---\nbody: yaml\n---\n\"a\": 1", Err(2)),
        ("pie\n---\n---\n\"a\": 1", Err(2)),
        ("pie\n---  \nx\n---x\n---\n\"a\": 1", Err(2)),
        ("pie\n\"a\": 1 ---\n---", Err(2)),
        ("pie\n---\n---\n\"a\": 1\n---", Err(2)),
        ("pie\n\"a\": 1\n---\n---\n\"b\": 2\n--- \n\"c\": 3", Err(3)),
        ("pie\n\"a\": 1\n\"b\": 2 ---\n---", Err(3)),
        ("pie\n\"a\": 1\n---\n---\n\"b\": 2\n---\n---\n", Err(3)),
        // A directive that is never closed: Mermaid warns and draws
        // what it can, and here it is a fault at its line.
        ("pie\n%%{ never closed\n\"a\": 1", Err(2)),
        ("pie\n%%{init: {\n\"a\": 1", Err(2)),
        // Mermaid takes the `;` off a line with `style` and a color, for
        // the types that have such a statement. A title is as written.
        ("pie\ntitle style a:#f00;\n\"a\": 1", Ok(1)),
        // A quote that is not closed: Mermaid names the line of the
        // next quote, and here the line is the one of the first.
        ("pie\n\"never closed: 1\n\"b\": 2", Err(2)),
    ];

    #[test]
    fn each_source_of_mermaid_s_tests_reads_as_mermaid_reads_it() {
        let mut wrong = Vec::new();
        for (source, wanted) in CASES {
            let given = crate::parse::parse(source, &Limits::default());
            let given = match &given {
                Ok(parsed) => {
                    let crate::parse::Diagram::Pie(pie) = &parsed.diagram;
                    Ok(pie)
                }
                Err(Error::Syntax { line, .. }) => Err(*line),
                // The first word is no `pie`, on the first line here.
                Err(Error::UnknownType(_)) => Err(1),
                Err(other) => panic!("{source:?}: {other:?}"),
            };
            if let Some((_, known)) = DEPARTURES.iter().find(|(known, _)| known == source) {
                if given.map(|pie| pie.entries.len()) != *known {
                    wrong.push(format!("{source:?}: {given:?}, a departure: {known:?}"));
                }
                continue;
            }
            let same = match (&given, wanted) {
                (Err(line), Err(wanted)) => line == wanted,
                (Ok(pie), Ok(wanted)) => is(pie, wanted),
                _ => false,
            };
            if !same {
                let wanted = wanted.as_ref().map(|w| (w.title, w.slices));
                wrong.push(format!("{source:?}: {given:?}, Mermaid: {wanted:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}\n{}", wrong.len(), wrong.join("\n"));
    }

    fn is(pie: &PieDiagram, wanted: &Pie) -> bool {
        pie.title.as_deref() == wanted.title
            && pie.show_data == wanted.show_data
            && pie.entries.len() == wanted.slices.len()
            && pie
                .entries
                .iter()
                .zip(wanted.slices)
                .all(|(entry, (label, value))| {
                    entry.label == *label && number(entry.value) == *value
                })
    }

    #[test]
    fn a_statement_can_follow_pie_on_its_line() {
        let p = parse("pie \"A\" : 1 %% one\n\"B\" : 2").unwrap();
        assert_eq!(p.entries.len(), 2);
        let p = parse("pie showData accTitle: Pets\ntitle T\n'A' : 1").unwrap();
        assert!(p.show_data && p.entries.len() == 1);
        assert_eq!(p.title.as_deref(), Some("T"));
    }

    #[test]
    fn the_last_title_wins_and_an_empty_one_is_none() {
        let title = |source: &str| read(source).title;
        assert_eq!(title("pie title one\ntitle two").as_deref(), Some("two"));
        assert_eq!(title("pie title one\ntitle\n"), None);
        let front = "---\ntitle: Front\n---\npie\n";
        assert_eq!(title(&format!("{front}title")).as_deref(), Some("Front"));
        assert_eq!(title(&format!("{front}title T")).as_deref(), Some("T"));
    }

    #[test]
    fn a_label_written_twice_keeps_its_first_value() {
        let p = parse("pie\n\"A\" : 1\n\"A\" : 2\n'A' : 3\n\"a\" : 4\n").unwrap();
        let read: Vec<(&str, f64)> = p
            .entries
            .iter()
            .map(|e| (e.label.as_str(), e.value))
            .collect();
        assert_eq!(read, [("A", 1.0), ("a", 4.0)]);
    }

    #[test]
    fn a_value_past_the_largest_number_is_left_out() {
        let huge = "9".repeat(400);
        let p = parse(&format!("pie\n\"A\" : {huge}\n\"B\" : 1\n")).unwrap();
        assert_eq!(p.entries.len(), 1);
        assert_eq!(p.entries[0].label, "B");
    }

    #[test]
    fn a_label_can_hold_a_tag_with_its_quotes() {
        let p = read("pie\n\"<span style=\"color:red\">hot</span>\" : 1\n");
        assert_eq!(p.entries[0].label, "<span style='color:red'>hot</span>");
    }

    #[test]
    fn a_fault_says_what_to_write() {
        use SyntaxKind::{InvalidNumber, Malformed, Unclosed, UnknownStatement};
        for (source, kind, line, says) in [
            ("pie\nDogs : 3", Malformed, 2, "between quotes: 'Dogs : 3'"),
            (
                "pie\nno colon here",
                UnknownStatement,
                2,
                "expected \"label\" : number",
            ),
            ("pie\n\"A\" 3", Malformed, 2, "':' and a value are missing"),
            ("pie\n\"A\" :\n3", InvalidNumber, 2, "a value is missing"),
            ("pie\n\"A\" : 1e5", InvalidNumber, 2, "not '1e5'"),
            ("pie\n\"A\" : +5", InvalidNumber, 2, "not '+5'"),
            ("pie\n\"A\" : NaN", InvalidNumber, 2, "not 'NaN'"),
            ("pie\n\"A\" : inf", InvalidNumber, 2, "not 'inf'"),
            (
                "pie\n\"A\" : -5",
                InvalidNumber,
                2,
                "cannot be negative: '-5'",
            ),
            (
                "pie\n\"A\" : 1 \"B\" : 2",
                UnknownStatement,
                2,
                "on its own line",
            ),
            ("pie\n\"A : 1\n\"B\" : 2", Unclosed, 2, "goes on to line 3"),
            ("pie\n\"A : 1", Unclosed, 2, "a second \" is missing"),
            ("pie\nshowData", UnknownStatement, 2, "on the first line"),
        ] {
            let (given, at, message) = fault(source);
            assert_eq!((given, at), (kind, line), "{source:?}: {message}");
            assert!(message.contains(says), "{source:?}: {message}");
        }
    }

    #[test]
    fn a_source_with_no_pie_is_empty_or_lacks_its_header() {
        assert_eq!(parse("\n\n"), Err(Error::Empty));
        assert_eq!(fault("notpie\n").0, SyntaxKind::MissingHeader);
    }

    #[test]
    fn refuses_more_slices_than_the_limit() {
        let limits = Limits {
            nodes: 2,
            ..Limits::default()
        };
        let past = |count| {
            Err(Error::Limit(Limit::Nodes {
                name: "entries",
                count,
                most: 2,
            }))
        };
        let two = "pie\n\"a\": 1\n\"b\": 1\n";
        assert!(super::parse(two, &limits).is_ok());
        // A slice that is left out counts: it was read.
        for third in ["\"c\": 1", "\"a\": 1"] {
            assert_eq!(super::parse(&format!("{two}{third}"), &limits), past(3));
        }
        // The slices are counted to the last one.
        let many = format!("{two}{}", "\"c\": 1\n".repeat(7));
        assert_eq!(super::parse(&many, &limits), past(9));
    }

    #[test]
    fn the_colors_of_the_author_are_read() {
        let p = read(
            "---\nconfig:\n  themeVariables:\n    pie1: green\n    pie12: '#e63946'\n    \
             pieTitleTextColor: rgb(1, 2, 3)\n    pieStrokeColor: nothing\n---\npie\n\"A\" : 1\n",
        );
        assert_eq!(p.colors.slices[0], Some([0, 128, 0, 255]));
        assert_eq!(p.colors.slices[11], Some([0xe6, 0x39, 0x46, 255]));
        assert_eq!(p.colors.title, Some([1, 2, 3, 255]));
        assert_eq!((p.colors.slices[1], p.colors.line), (None, None));
    }

    #[test]
    fn none_is_clear_for_a_slice_and_a_line_and_no_color_for_a_text() {
        let p = read(
            "%%{init: {'themeVariables': {'pie2': 'none', 'pieStrokeColor': 'None', \
             'pieOuterStrokeColor': 'none', 'pieTitleTextColor': 'none', \
             'pieSectionTextColor': 'none', 'pieLegendTextColor': 'none'}}}%%\npie\n\"A\" : 1\n",
        );
        let clear = Some([0; 4]);
        assert_eq!((p.colors.slices[0], p.colors.slices[1]), (None, clear));
        assert_eq!((p.colors.line, p.colors.outline), (clear, clear));
        assert_eq!((p.colors.title, p.colors.percentage), (None, None));
        assert_eq!(p.colors.legend, None);
    }

    #[test]
    fn the_keys_of_a_pie_are_read() {
        let p = read(
            "%%{init: {'pie': {'donutHole': 0.4, 'textPosition': 0.5, \
             'legendPosition': 'center', 'highlightSlice': 'A'}}}%%\npie\n\"A\" : 1\n",
        );
        assert_eq!((p.donut_hole, p.text_position), (Some(0.4), Some(0.5)));
        assert_eq!(p.legend_position.as_deref(), Some("center"));
        assert_eq!(p.highlight.as_deref(), Some("A"));
    }
}
