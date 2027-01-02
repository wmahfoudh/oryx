//! The parser: from the source of a diagram to its parsed form.
//!
//! What the types share is here: the preamble, the quotes of a tag, and
//! the reader of statements. Each type has its grammar in its folder.

mod preamble;
mod statement;

pub(crate) use preamble::Meta;
pub(crate) use statement::Reader;

use std::borrow::Cow;

use crate::error::{Error, Limit};
use crate::flowchart::{self, Flowchart};
use crate::limits::Limits;
use crate::pie::{self, PieDiagram};
use crate::Kind;

/// A diagram as its source says it, before any layout: what
/// [`parse`] answers and [`Parsed::draw`](crate::Parsed::draw) lays
/// out. It needs no font.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub(crate) diagram: Diagram,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Diagram {
    Flowchart(Flowchart),
    Pie(PieDiagram),
}

impl Parsed {
    pub fn kind(&self) -> Kind {
        match self.diagram {
            Diagram::Flowchart(_) => Kind::Flowchart,
            Diagram::Pie(_) => Kind::Pie,
        }
    }
}

/// Reads the source of a diagram.
pub fn parse(source: &str, limits: &Limits) -> Result<Parsed, Error> {
    if source.len() > limits.source {
        return Err(Error::Limit(Limit::Source {
            bytes: source.len(),
            most: limits.source,
        }));
    }
    // An editor on Windows can open a file with a byte order mark, which
    // `trim` leaves: it would be read as part of the first word.
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let source = line_feeds(source);
    let (meta, cleaned) = preamble::strip(&source)?;
    let mut diagram = dispatch(&tag_quotes(cleaned), limits)?;
    match &mut diagram {
        Diagram::Flowchart(chart) => chart.configure(&meta),
        Diagram::Pie(pie) => pie.configure(&meta),
    }
    Ok(Parsed { diagram })
}

/// The source with each lone carriage return as a line feed. Markdown
/// ends a line at a line feed, at a carriage return or at the two
/// together, and the scanners go by `str::lines`, which does not end a
/// line at a carriage return alone. A source with none is not copied,
/// and no line changes its number.
fn line_feeds(source: &str) -> Cow<'_, str> {
    if !source.contains('\r') {
        return Cow::Borrowed(source);
    }
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' && chars.peek() != Some(&'\n') {
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// The source with the double quotes of the attributes of a tag as
/// single ones, as Mermaid has it before its parsers: a label between
/// double quotes can then hold `<span style="color:red">`. Each quote is
/// one byte, so no byte moves.
fn tag_quotes(source: Cow<'_, str>) -> Cow<'_, str> {
    let mut quotes: Vec<usize> = Vec::new();
    let mut at = 0;
    while let Some(open) = source[at..].find('<') {
        let inside = at + open + 1;
        let named = source[inside..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
        if !named {
            at = inside;
            continue;
        }
        let Some(length) = source[inside..].find('>') else {
            break;
        };
        let tag = &source[inside..inside + length];
        let mut from = 0;
        while let Some(found) = tag[from..].find("=\"") {
            let first = from + found + 1;
            let Some(value) = tag[first + 1..].find('"') else {
                break;
            };
            let second = first + 1 + value;
            quotes.extend([inside + first, inside + second]);
            from = second + 1;
        }
        at = inside + length + 1;
    }
    if quotes.is_empty() {
        return source;
    }
    let mut bytes = source.into_owned().into_bytes();
    for quote in quotes {
        bytes[quote] = b'\'';
    }
    // A quote is a whole character, so the bytes are still text.
    Cow::Owned(
        String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
    )
}

fn dispatch(input: &str, limits: &Limits) -> Result<Diagram, Error> {
    let header = input
        .lines()
        .filter_map(|line| line.split("%%").next())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or(Error::Empty)?;
    let word = header
        .split(char::is_whitespace)
        .next()
        .unwrap_or("")
        // Mermaid reads a colon after the first word (`gitGraph:`).
        .trim_end_matches(':');
    // A flowchart can have its direction right after its name, and a
    // statement after a `;`.
    let name = word.split([';', '<', '>', '^']).next().unwrap_or("");
    if matches!(name, "flowchart" | "graph" | "flowchart-elk") {
        return flowchart::parse(input, limits).map(Diagram::Flowchart);
    }
    match word {
        "pie" => pie::parse(input, limits).map(Diagram::Pie),
        _ => Err(match not_drawn(word) {
            Some(name) => Error::NotDrawn(name),
            None => Error::UnknownType(word.chars().take(40).collect()),
        }),
    }
}

/// The name of a type of diagram that Mermaid draws and this crate does
/// not, from its first word. The words are those of Mermaid's own list,
/// where most of the newer types can have `-beta` after them, and where
/// three are read in any case.
fn not_drawn(word: &str) -> Option<&'static str> {
    let word = word.trim_end_matches(';');
    let word = word.strip_suffix("-beta").unwrap_or(word);
    Some(match word {
        "sequenceDiagram" => "sequence diagram",
        "stateDiagram" | "stateDiagram-v2" => "state diagram",
        "classDiagram" | "classDiagram-v2" => "class diagram",
        "erDiagram" => "entity relationship diagram",
        "agentflow" => "agent flow",
        "architecture" => "architecture diagram",
        "block" => "block diagram",
        "c4" | "C4Context" | "C4Container" | "C4Component" | "C4Dynamic" | "C4Deployment" => {
            "C4 diagram"
        }
        "cynefin" => "cynefin diagram",
        "eventmodeling" => "event modeling diagram",
        "gantt" => "gantt chart",
        "gitGraph" => "git graph",
        "info" => "info diagram",
        "journey" => "user journey",
        "json" => "JSON diagram",
        "kanban" => "kanban board",
        "mindmap" => "mindmap",
        "packet" => "packet diagram",
        "quadrantChart" => "quadrant chart",
        "radar" => "radar chart",
        "requirement" | "requirementDiagram" => "requirement diagram",
        "sankey" => "sankey diagram",
        "swimlane" => "swimlane diagram",
        "timeline" => "timeline",
        "treemap" => "treemap",
        "treeView" => "tree view",
        "usecase" => "use case diagram",
        "venn" => "venn diagram",
        "xychart" => "XY chart",
        "yaml" => "YAML diagram",
        "zenuml" => "ZenUML diagram",
        _ => match word.to_ascii_lowercase().as_str() {
            "ishikawa" => "ishikawa diagram",
            "railroad" | "railroad-ebnf" | "railroad-abnf" | "railroad-peg" => "railroad diagram",
            "wardley" => "wardley map",
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SyntaxKind;

    fn parse(input: &str) -> Result<Parsed, Error> {
        super::parse(input, &Limits::default())
    }

    fn pie(input: &str) -> PieDiagram {
        match parse(input).unwrap().diagram {
            Diagram::Pie(pie) => pie,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_byte_order_mark_is_passed() {
        assert_eq!(pie("\u{feff}pie\n\"A\" : 1\n"), pie("pie\n\"A\" : 1\n"));
    }

    #[test]
    fn a_lone_carriage_return_ends_a_line() {
        // The three line ends of markdown: a title and two entries each
        // time, not one long title.
        let unix = pie("pie title T\n\"A\" : 1\n\"B\" : 2\n");
        assert_eq!(unix.title.as_deref(), Some("T"));
        assert_eq!(unix.entries.len(), 2);
        assert_eq!(pie("pie title T\r\"A\" : 1\r\"B\" : 2\r"), unix);
        assert_eq!(pie("pie title T\r\n\"A\" : 1\r\n\"B\" : 2\r\n"), unix);
        assert_eq!(pie("pie title T\r\"A\" : 1\n\"B\" : 2\r\n"), unix);
        // A fault names its line as a reader counts the lines.
        for source in [
            "pie\r\"A\" : 1\r\"B\" : -2\r",
            "pie\r\n\"A\" : 1\r\n\"B\" : -2\r\n",
            "pie\n\"A\" : 1\n\"B\" : -2\n",
        ] {
            assert!(
                matches!(parse(source), Err(Error::Syntax { line: 3, .. })),
                "{source:?}"
            );
        }
    }

    #[test]
    fn a_fault_has_its_kind() {
        for (source, wanted) in [
            ("pie\n\"A\" : many\n", SyntaxKind::InvalidNumber),
            ("pie\n : 3\n", SyntaxKind::Malformed),
            ("pie slices\n", SyntaxKind::UnknownStatement),
        ] {
            let fault = parse(source).unwrap_err();
            assert!(
                matches!(fault, Error::Syntax { kind, .. } if kind == wanted),
                "{source:?}: {fault:?}"
            );
        }
    }

    #[test]
    fn a_pie_gets_its_config() {
        let pie = pie("%%{init: {'pie': {'donutHole': 0.4, 'textPosition': 0.6, 'legendPosition': 'top'}}}%%\npie\n\"A\" : 1\n");
        assert_eq!((pie.donut_hole, pie.text_position), (Some(0.4), Some(0.6)));
        assert_eq!(pie.legend_position.as_deref(), Some("top"));
    }

    #[test]
    fn a_config_value_that_is_no_number_is_left_out() {
        let src = "%%{init: {\"pie\": {\"textPosition\": \"inf\", \"donutHole\": \"half\"}}}%%\npie\n\"A\": 1\n";
        let p = pie(src);
        assert_eq!((p.text_position, p.donut_hole), (None, None));
    }

    #[test]
    fn the_title_of_the_front_matter_is_the_diagram_s_unless_it_has_one() {
        assert_eq!(
            pie("---\ntitle: From the top\n---\npie\n\"A\": 1\n")
                .title
                .as_deref(),
            Some("From the top")
        );
        assert_eq!(
            pie("---\ntitle: From the top\n---\npie title Its own\n\"A\": 1\n")
                .title
                .as_deref(),
            Some("Its own")
        );
    }

    #[test]
    fn the_keys_of_a_look_change_nothing() {
        let plain = parse("pie\n\"A\": 1\n\"B\": 2\n").unwrap();
        for look in [
            "%%{init: {'theme': 'dark'}}%%\n",
            "%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#ff0000', 'pieOpacity': '0.5'}}}%%\n",
            "---\nconfig:\n  theme: forest\n  fontFamily: \"Courier New\"\n  fontSize: 30\n  look: handDrawn\n---\n",
        ] {
            let with_look = parse(&format!("{look}pie\n\"A\": 1\n\"B\": 2\n")).unwrap();
            assert_eq!(with_look, plain, "{look:?}");
        }
    }

    #[test]
    fn an_error_names_its_line_in_the_source_as_given() {
        // The fault is on line 7 of the source: the front matter and
        // the init line before it count.
        let src =
            "---\ntitle: T\n---\n%%{init: {'theme': 'dark'}}%%\npie\n\"A\": 1\nno colon here\n";
        match parse(src).unwrap_err() {
            Error::Syntax { line, .. } => assert_eq!(line, 7),
            e => panic!("unexpected: {e:?}"),
        }
    }

    #[test]
    fn a_source_with_no_diagram_is_empty() {
        for src in [
            "",
            "\n\n",
            "   ",
            "%% a comment alone\n",
            "---\ntitle: T\n---\n",
        ] {
            assert_eq!(parse(src).unwrap_err(), Error::Empty, "{src:?}");
        }
    }

    #[test]
    fn a_type_that_is_not_drawn_is_named() {
        assert_eq!(
            parse("gantt\n  title A plan\n").unwrap_err(),
            Error::NotDrawn("gantt chart")
        );
        assert_eq!(
            parse("gitGraph:\n  commit\n").unwrap_err(),
            Error::NotDrawn("git graph")
        );
        assert_eq!(
            parse("%% first\nxychart-beta\n").unwrap_err(),
            Error::NotDrawn("XY chart")
        );
    }

    /// A word of each type in Mermaid's list (`detectors.gen.ts`, read on
    /// 02/01/2027), in its order, without the ones that are drawn.
    #[test]
    fn each_type_of_mermaid_has_a_name() {
        let words = "mindmap architecture-beta agentflow-beta c4-beta C4Context \
            kanban classDiagram-v2 erDiagram gantt info requirementDiagram sequenceDiagram \
            swimlane-beta timeline gitGraph: stateDiagram-v2 journey quadrantChart \
            sankey-beta packet-beta xychart-beta block-beta eventmodeling treeView-beta \
            radar-beta Ishikawa-beta treemap-beta railroad-beta Railroad-EBNF railroad-abnf-beta \
            railroad-peg venn-beta Wardley-beta cynefin-beta usecase-beta json-beta yaml zenuml";
        for word in words.split_whitespace() {
            let error = parse(&format!("{word}\n")).unwrap_err();
            assert!(matches!(error, Error::NotDrawn(_)), "{word}: {error}");
        }
    }

    #[test]
    fn an_unknown_first_word_is_answered_cut() {
        assert_eq!(
            parse("vena\n").unwrap_err(),
            Error::UnknownType("vena".to_string())
        );
        let long = "é".repeat(500);
        assert_eq!(
            parse(&long).unwrap_err(),
            Error::UnknownType("é".repeat(40))
        );
    }

    #[test]
    fn a_source_past_the_limit_is_refused_unread() {
        let limits = Limits {
            source: 10,
            ..Limits::default()
        };
        assert!(super::parse("pie\n'a':1\n", &limits).is_ok());
        assert_eq!(
            super::parse("pie\n'a':12\n", &limits),
            Err(Error::Limit(Limit::Source {
                bytes: 11,
                most: 10
            }))
        );
    }
}
