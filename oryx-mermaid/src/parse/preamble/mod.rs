//! What a source can say before and around its diagram, read before
//! the diagram's own parser sees the source:
//!
//! - a front matter between two `---` lines at the top, with a `title`
//!   and a `config` map;
//! - `%%{init: {...}}%%` directives, anywhere;
//! - `accTitle:` and `accDescr:` statements, the second one also as a
//!   block between braces. They describe the diagram to a screen
//!   reader, and a drawing has no place for them.
//!
//! The config of the front matter and of the directives is one map of
//! dotted keys (`pie.textPosition`). A diagram reads the keys it
//! applies, and the keys of a look (`theme`, `themeVariables`,
//! `fontFamily`) are read by no one: the host decides the look.
//!
//! `strip` answers the source with each of these parts blanked: a space
//! in place of each of its characters, and its line ends kept. A line
//! of the cleaned source is then the same line of the source, for the
//! line an error names. A directive is blanked alone, as Mermaid
//! removes it: what else its line holds is left for the diagram's
//! parser (`%%{init: {...}}%% pie title Pets`).

mod frontmatter;
mod init;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;

use crate::error::Error;
use frontmatter::read_frontmatter;
use init::parse_init_object;

/// The longest dotted key of the config that is kept. The keys a
/// diagram reads are short (`flowchart.wrappingWidth`), and a key
/// without a bound is copied once per value under it: a source of
/// 131 KB took 1 GB.
pub(super) const KEY_MOST: usize = 128;

/// What the preamble of a source says.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Meta {
    /// The `title` of the front matter.
    pub title: Option<String>,
    /// The config as dotted keys. A directive wins over the front
    /// matter, and the last directive over the ones before it.
    pub config: BTreeMap<String, String>,
}

/// A line of the source: where it starts, and its text without its
/// line end.
pub(super) type Line<'a> = (usize, &'a str);

/// Reads the preamble and answers it with the source that is left. A
/// source with no preamble is not copied.
pub(crate) fn strip(input: &str) -> Result<(Meta, Cow<'_, str>), Error> {
    let mut meta = Meta::default();
    let lines = lines_of(input);
    let mut blanks: Vec<Range<usize>> = Vec::new();

    // Directives above the front matter are read too, and none inside
    // it: what is between the two `---` lines is YAML.
    let body = match read_frontmatter(&lines, &mut meta)? {
        Some(block) => {
            let end = lines[block.end - 1].0 + lines[block.end - 1].1.len();
            blanks.push(lines[block.start].0..end);
            read_directives(input, &lines[..block.start], &mut meta, &mut blanks)?;
            block.end
        }
        None => 0,
    };
    read_directives(input, &lines[body..], &mut meta, &mut blanks)?;
    blank_descriptions(&lines[body..], body, &mut blanks)?;

    if blanks.is_empty() {
        return Ok((meta, Cow::Borrowed(input)));
    }
    let mut bytes = input.as_bytes().to_vec();
    for range in blanks {
        for byte in &mut bytes[range] {
            if *byte != b'\n' && *byte != b'\r' {
                *byte = b' ';
            }
        }
    }
    // A blanked part starts and ends at a mark of plain letters or at
    // the end of a line, so the bytes are still text.
    let cleaned = String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    Ok((meta, Cow::Owned(cleaned)))
}

/// The lines of the source, each with where it starts.
fn lines_of(input: &str) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    let mut at = 0;
    for piece in input.split_inclusive('\n') {
        let line = piece.strip_suffix('\n').unwrap_or(piece);
        lines.push((at, line.strip_suffix('\r').unwrap_or(line)));
        at += piece.len();
    }
    lines
}

/// Whether the line is a `%%` comment: a directive inside it is text
/// of the comment.
pub(super) fn is_comment(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("%%") && !line.starts_with("%%{")
}

/// Reads each `%%{name: …}%%` that opens in `lines` and adds the part
/// of the source it takes to `blanks`. A directive ends at the first
/// `}%%` after it, on its line or on a later one. Only `init` and
/// `initialize` say something a diagram reads.
///
/// The scan passes once over the source: after a directive it goes on
/// from its end, and one that is never closed is the answer.
fn read_directives(
    input: &str,
    lines: &[Line<'_>],
    meta: &mut Meta,
    blanks: &mut Vec<Range<usize>>,
) -> Result<(), Error> {
    let Some(&(last_start, last)) = lines.last() else {
        return Ok(());
    };
    let region_end = last_start + last.len();
    // Where the scan is: past the end of the last directive read.
    let mut pos = lines[0].0;
    for &(start, line) in lines {
        let line_end = start + line.len();
        if pos > line_end || (pos <= start && is_comment(line)) {
            continue;
        }
        let mut from = pos.max(start);
        while let Some(found) = input[from..line_end].find("%%{") {
            let open = from + found;
            let after = open + 3;
            let name_start = after + (input[after..].len() - input[after..].trim_start().len());
            let name_len = input[name_start..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            if name_len == 0 {
                // Mermaid takes a `%%{` with no word after it as text.
                from = after;
                continue;
            }
            let Some(close) = input[after..region_end].find("}%%") else {
                return Err(Error::unclosed(
                    line_of(input, open),
                    "the directive is not closed: '}%%' is missing",
                ));
            };
            let close = after + close;
            let name = &input[name_start..name_start + name_len];
            if name.eq_ignore_ascii_case("init") || name.eq_ignore_ascii_case("initialize") {
                for (key, value) in parse_init_object(&input[name_start + name_len..close]) {
                    meta.config.insert(key, value);
                }
            }
            blanks.push(open..close + 3);
            pos = close + 3;
            from = pos;
            if from > line_end {
                break;
            }
        }
    }
    Ok(())
}

/// Adds the `accTitle:` and `accDescr:` lines to `blanks`, and the
/// lines of an `accDescr { … }` block. `first` is the index of
/// `lines[0]` in the source.
fn blank_descriptions(
    lines: &[Line<'_>],
    first: usize,
    blanks: &mut Vec<Range<usize>>,
) -> Result<(), Error> {
    let mut i = 0;
    while i < lines.len() {
        let (start, line) = lines[i];
        let trimmed = line.trim_start();
        let mut last = i;
        let is_one = if let Some(rest) = strip_prefix_ci(trimmed, "accTitle") {
            rest.trim_start().starts_with(':')
        } else if let Some(rest) = strip_prefix_ci(trimmed, "accDescr") {
            let rest = rest.trim_start();
            if rest.starts_with('{') && !rest[1..].contains('}') {
                last = (i + 1..lines.len())
                    .find(|&j| lines[j].1.contains('}'))
                    .ok_or_else(|| {
                        Error::unclosed(
                            first + i + 1,
                            "the description is not closed: '}' is missing after 'accDescr {'",
                        )
                    })?;
            }
            rest.starts_with(':') || rest.starts_with('{')
        } else {
            false
        };
        if is_one {
            blanks.push(start..lines[last].0 + lines[last].1.len());
        }
        i = last + 1;
    }
    Ok(())
}

/// The number of the line that holds the byte at `at`, from 1.
fn line_of(input: &str, at: usize) -> usize {
    input.as_bytes()[..at]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        + 1
}

/// `strip_prefix` in any case. A cut inside a character of several
/// bytes matches no prefix of plain letters, and is not sliced.
fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SyntaxKind;

    /// What the preamble says and the lines the diagram's parser sees,
    /// each without the spaces at its end.
    fn read(src: &str) -> (Meta, String) {
        let (meta, cleaned) = strip(src).expect("a preamble that reads");
        assert_eq!(cleaned.len(), src.len(), "no byte moves");
        let seen: Vec<&str> = cleaned.lines().map(str::trim_end).collect();
        (meta, seen.join("\n"))
    }

    fn config_of(src: &str) -> BTreeMap<String, String> {
        read(src).0.config
    }

    fn get<'a>(config: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
        config.get(key).map(String::as_str)
    }

    /// The line and the kind of the fault a preamble is refused for.
    fn fault(src: &str) -> (usize, SyntaxKind) {
        match strip(src) {
            Err(Error::Syntax { kind, line, .. }) => (line, kind),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn no_preamble_is_identity() {
        let src = "flowchart TD\nA --> B\n";
        let (m, s) = strip(src).unwrap();
        assert_eq!(m, Meta::default());
        assert!(matches!(s, Cow::Borrowed(text) if text == src));
    }

    #[test]
    fn frontmatter_title_and_theme() {
        let src = "---\ntitle: My Flow\nconfig:\n  theme: forest\n---\nflowchart TD\nA --> B\n";
        let (m, s) = read(src);
        assert_eq!(m.title.as_deref(), Some("My Flow"));
        assert_eq!(get(&m.config, "theme"), Some("forest"));
        // The five lines of the front matter are empty, and none is gone.
        assert_eq!(s, "\n\n\n\n\nflowchart TD\nA --> B");
    }

    #[test]
    fn quoted_frontmatter_title() {
        let (m, _) = read("---\ntitle: \"Quoted: Title\"\n---\npie\n");
        assert_eq!(m.title.as_deref(), Some("Quoted: Title"));
    }

    #[test]
    fn init_directive_theme() {
        let src = "%%{init: {'theme': 'dark'}}%%\nflowchart TD\nA --> B\n";
        let (m, s) = read(src);
        assert_eq!(get(&m.config, "theme"), Some("dark"));
        assert_eq!(s, "\nflowchart TD\nA --> B");
    }

    #[test]
    fn frontmatter_theme_variables() {
        let src = "---\nconfig:\n  theme: base\n  themeVariables:\n    primaryColor: \"#ff0000\"\n    lineColor: \"#00ff00\"\n---\nflowchart TD\nA --> B\n";
        let config = config_of(src);
        assert_eq!(get(&config, "theme"), Some("base"));
        assert_eq!(get(&config, "themeVariables.primaryColor"), Some("#ff0000"));
        assert_eq!(get(&config, "themeVariables.lineColor"), Some("#00ff00"));
    }

    #[test]
    fn init_directive_nested_theme_variables() {
        let src = "%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#abcdef'}}}%%\nflowchart TD\nA --> B\n";
        let config = config_of(src);
        assert_eq!(get(&config, "theme"), Some("base"));
        assert_eq!(get(&config, "themeVariables.primaryColor"), Some("#abcdef"));
    }

    #[test]
    fn generic_config_map_captures_per_diagram_keys() {
        let config = config_of("---\nconfig:\n  flowchart:\n    htmlLabels: false\n    curve: linear\n---\nflowchart TD\nA --> B\n");
        assert_eq!(get(&config, "flowchart.htmlLabels"), Some("false"));
        assert_eq!(get(&config, "flowchart.curve"), Some("linear"));
    }

    #[test]
    fn acc_title_and_descr_line() {
        let src = "flowchart TD\naccTitle: The Title\naccDescr: The description\nA --> B\n";
        let (m, s) = read(src);
        assert_eq!(m, Meta::default());
        assert_eq!(s, "flowchart TD\n\n\nA --> B");
        // Mermaid reads blanks before the colon.
        assert_eq!(read("pie\naccTitle : Pets\naccDescr\t: all\n").1, "pie\n\n");
        // A word that starts as one of them is the diagram's.
        assert_eq!(read("pie\naccTitles: 3\n").1, "pie\naccTitles: 3");
    }

    #[test]
    fn acc_descr_block() {
        let src = "flowchart TD\naccDescr {\n  line one\n  line two\n}\nA --> B\n";
        assert_eq!(read(src).1, "flowchart TD\n\n\n\n\nA --> B");
        // A block closed on its first line.
        assert_eq!(
            read("pie\naccDescr { one }\n\"A\": 1\n").1,
            "pie\n\n\"A\": 1"
        );
    }

    #[test]
    fn a_description_that_is_never_closed_is_a_fault_at_its_line() {
        assert_eq!(
            fault("pie\naccDescr {\n  the pets\n\"A\": 1\n"),
            (2, SyntaxKind::Unclosed)
        );
        // The line is the one of the source, under a front matter too.
        assert_eq!(
            fault("---\ntitle: T\n---\npie\naccDescr {\n"),
            (5, SyntaxKind::Unclosed)
        );
    }

    #[test]
    fn init_directive_pie_config() {
        let src = "%%{init: {\"pie\": {\"textPosition\": 0.2, \"donutHole\": 0.5, \"legendPosition\": \"bottom\"}}}%%\npie\n\"A\": 1\n";
        let config = config_of(src);
        assert_eq!(get(&config, "pie.textPosition"), Some("0.2"));
        assert_eq!(get(&config, "pie.donutHole"), Some("0.5"));
        assert_eq!(get(&config, "pie.legendPosition"), Some("bottom"));
    }

    #[test]
    fn multiline_init_directive() {
        let src = "%%{init: {\n  \"theme\": \"dark\",\n  \"flowchart\": { \"useMaxWidth\": false }\n}}%%\nflowchart TD\nA --> B\n";
        let (m, s) = read(src);
        assert_eq!(get(&m.config, "theme"), Some("dark"));
        assert_eq!(get(&m.config, "flowchart.useMaxWidth"), Some("false"));
        // The four lines of the directive are empty: none reaches the
        // diagram's parser.
        assert_eq!(s, "\n\n\n\nflowchart TD\nA --> B");
    }

    #[test]
    fn a_directive_is_blanked_alone_on_its_line() {
        // Mermaid removes the directive and reads the rest of the line.
        let (m, s) = read("%%{init: {\"theme\": \"forest\"}}%% pie title Pets\n\"Dogs\" : 386\n");
        assert_eq!(get(&m.config, "theme"), Some("forest"));
        assert_eq!(s.trim_start(), "pie title Pets\n\"Dogs\" : 386");
        // After the diagram's text, and two on one line.
        let (m, s) = read("pie %%{init: {'a': 1}}%% %%{initialize: {'b': 2}}%%\n\"A\" : 1\n");
        assert_eq!(
            (get(&m.config, "a"), get(&m.config, "b")),
            (Some("1"), Some("2"))
        );
        assert_eq!(s, "pie\n\"A\" : 1");
        // One that ends in the middle of a later line.
        let (_, s) = read("%%{init: {\n'a': 1}}%% pie\n");
        assert_eq!(s.trim_start(), "pie");
    }

    #[test]
    fn a_directive_of_another_name_says_nothing_and_is_blanked() {
        let (m, s) = read("%%{wrap}%%\npie\n");
        assert_eq!(m, Meta::default());
        assert_eq!(s, "\npie");
    }

    #[test]
    fn a_directive_in_a_comment_or_with_no_name_is_text() {
        let src = "%% see %%{init: {'theme': 'dark'}}%%\npie\n";
        let (m, s) = strip(src).unwrap();
        assert_eq!(m, Meta::default());
        assert_eq!(s, src);
        let src = "pie\n\"%%{ }%%\" : 1\n";
        assert_eq!(strip(src).unwrap().1, src);
    }

    #[test]
    fn directive_overrides_frontmatter_and_last_init_wins() {
        let src = "---\nconfig:\n  theme: forest\n---\n%%{init: {'theme': 'dark'}}%%\n%%{init: {'theme': 'neutral'}}%%\nflowchart TD\nA --> B\n";
        assert_eq!(get(&config_of(src), "theme"), Some("neutral"));
    }

    #[test]
    fn a_directive_above_the_front_matter_is_read_and_none_inside_it() {
        let src = "%% a comment\n%%{init: {'theme': 'dark'}}%%\n---\ntitle: \"%%{init: {'x': 1}}%%\"\n---\npie\n";
        let (m, s) = read(src);
        assert_eq!(get(&m.config, "theme"), Some("dark"));
        assert_eq!(get(&m.config, "x"), None);
        assert_eq!(m.title.as_deref(), Some("%%{init: {'x': 1}}%%"));
        assert_eq!(s, "%% a comment\n\n\n\n\npie");
    }

    #[test]
    fn frontmatter_only_when_at_top() {
        // A `---` after the first line of the diagram is no front matter.
        let src = "flowchart TD\n---\nA --> B\n";
        let (m, s) = strip(src).unwrap();
        assert_eq!(m, Meta::default());
        assert_eq!(s, src);
    }

    #[test]
    fn multibyte_lines_do_not_panic() {
        // `accDescr` is 8 bytes, and byte 8 of the second line is inside
        // a character.
        let src = "flowchart TD\n  A[\"漢字漢字\"]\n";
        let (m, s) = strip(src).unwrap();
        assert_eq!(m, Meta::default());
        assert!(s.contains("漢字漢字"));
        // A directive with characters of several bytes is blanked
        // whole, and what follows it is whole.
        let (_, s) = read("%%{init: {'é': '漢'}}%% pie\n\"漢\" : 1\n");
        assert_eq!(s.trim_start(), "pie\n\"漢\" : 1");
    }

    #[test]
    fn a_directive_that_is_never_closed_is_a_fault_at_its_line() {
        assert_eq!(
            fault("pie\n%%{init: {'theme': 'dark'\n\"A\" : 1\n"),
            (2, SyntaxKind::Unclosed)
        );
    }

    #[test]
    fn openers_that_are_never_closed_are_read_once() {
        // 80,000 openers: the first one is the answer, and none of the
        // others looks for its end.
        let src = format!("pie\n{}\n", "%%{a ".repeat(80_000));
        assert_eq!(fault(&src), (2, SyntaxKind::Unclosed));
        // With no name they are text, each passed once.
        let src = format!("pie\n{}\n", "%%{ ".repeat(80_000));
        assert_eq!(strip(&src).unwrap().1, src);
    }

    #[test]
    fn an_object_nested_past_the_limit_is_left_out() {
        // 100,000 objects one inside the other: read with no deep
        // recursion, and the keys before them are kept.
        let deep = "{a:".repeat(100_000);
        let src = format!("%%{{init: {{'theme': 'dark', 'x': {deep}1}}%%\npie\n");
        let (m, _) = read(&src);
        assert_eq!(get(&m.config, "theme"), Some("dark"));
    }

    #[test]
    fn a_long_key_is_not_copied_for_each_value_under_it() {
        // 64 KB of key over 8,000 values took 400 MB as dotted keys.
        let key = "k".repeat(64 * 1024);
        let values = "a:1,".repeat(8_000);
        let init = format!("%%{{init: {{\"{key}\": {{{values}}}, 'theme': 'dark'}}}}%%\npie\n");
        let rows = " a: 1\n".repeat(8_000);
        let yaml = format!("---\n{key}:\n{rows}config:\n  theme: dark\n---\npie\n");
        for src in [init, yaml] {
            let config = config_of(&src);
            assert_eq!(get(&config, "theme"), Some("dark"));
            let held: usize = config.iter().map(|(k, v)| k.len() + v.len()).sum();
            assert!(held < 1024, "{held} bytes of config");
        }
    }
}
