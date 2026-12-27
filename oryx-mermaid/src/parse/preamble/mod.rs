//! What a source can say before and around its diagram, read before
//! the diagram's own parser sees the source:
//!
//! - a front matter between two `---` lines at the top, with a `title`
//!   and a `config` map;
//! - `%%{init: {...}}%%` lines, anywhere;
//! - `accTitle:` and `accDescr:` statements, the second one also as a
//!   block between braces. They describe the diagram to a screen
//!   reader, and a drawing has no place for them.
//!
//! The config of the front matter and of the init lines is one map of
//! dotted keys (`pie.textPosition`). A diagram reads the keys it
//! applies, and the keys of a look (`theme`, `themeVariables`,
//! `fontFamily`) are read by no one: the host decides the look.
//!
//! `strip` answers the source with each of these lines emptied and none
//! removed, so that the line an error names is the line of the source.

mod frontmatter;
mod init;

use std::collections::BTreeMap;

use frontmatter::strip_frontmatter;
use init::{collect_init, parse_init_object};

/// What the preamble of a source says.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Meta {
    /// The `title` of the front matter.
    pub title: Option<String>,
    /// The config as dotted keys. An init line wins over the front
    /// matter, and the last init line over the ones before it.
    pub config: BTreeMap<String, String>,
}

/// Reads the preamble and answers it with the source that is left.
pub(crate) fn strip(input: &str) -> (Meta, String) {
    let mut meta = Meta::default();
    let lines: Vec<&str> = input.lines().collect();
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());

    let mut i = strip_frontmatter(&lines, &mut meta);
    out.resize(i, "");
    // An init line that is never closed was read to the end of the
    // source: no line after it can close either, and none is tried.
    let mut closes = true;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        let next = if trimmed.starts_with("%%{") {
            let init = if closes {
                collect_init(&lines, i)
            } else {
                None
            };
            closes = init.is_some();
            init.map(|(inner, next)| {
                for (key, value) in parse_init_object(&inner) {
                    meta.config.insert(key, value);
                }
                next
            })
        } else if strip_prefix_ci(trimmed, "accTitle:").is_some()
            || strip_prefix_ci(trimmed, "accDescr:").is_some()
        {
            Some(i + 1)
        } else {
            strip_prefix_ci(trimmed, "accDescr")
                .map(str::trim_start)
                .filter(|rest| rest.starts_with('{'))
                .map(|rest| end_of_descr_block(&lines, i, rest))
        };

        match next {
            Some(next) => {
                out.resize(out.len() + (next - i), "");
                i = next;
            }
            None => {
                out.push(line);
                i += 1;
            }
        }
    }

    (meta, out.join("\n"))
}

/// The index of the line after the `accDescr { … }` block that opens at
/// line `i`. `first` is the text of that line from its brace.
fn end_of_descr_block(lines: &[&str], i: usize, first: &str) -> usize {
    if first[1..].contains('}') {
        return i + 1;
    }
    let mut j = i + 1;
    while j < lines.len() {
        let closes = lines[j].contains('}');
        j += 1;
        if closes {
            break;
        }
    }
    j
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

    fn config_of(src: &str) -> BTreeMap<String, String> {
        strip(src).0.config
    }

    fn get<'a>(config: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
        config.get(key).map(String::as_str)
    }

    #[test]
    fn no_preamble_is_identity() {
        let (m, s) = strip("flowchart TD\nA --> B\n");
        assert_eq!(m, Meta::default());
        assert_eq!(s, "flowchart TD\nA --> B");
    }

    #[test]
    fn frontmatter_title_and_theme() {
        let src = "---\ntitle: My Flow\nconfig:\n  theme: forest\n---\nflowchart TD\nA --> B\n";
        let (m, s) = strip(src);
        assert_eq!(m.title.as_deref(), Some("My Flow"));
        assert_eq!(get(&m.config, "theme"), Some("forest"));
        // The five lines of the front matter are empty, and none is gone.
        assert_eq!(s, "\n\n\n\n\nflowchart TD\nA --> B");
    }

    #[test]
    fn quoted_frontmatter_title() {
        let (m, _) = strip("---\ntitle: \"Quoted: Title\"\n---\npie\n");
        assert_eq!(m.title.as_deref(), Some("Quoted: Title"));
    }

    #[test]
    fn init_directive_theme() {
        let src = "%%{init: {'theme': 'dark'}}%%\nflowchart TD\nA --> B\n";
        let (m, s) = strip(src);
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
        let (m, s) = strip(src);
        assert_eq!(m, Meta::default());
        assert_eq!(s, "flowchart TD\n\n\nA --> B");
    }

    #[test]
    fn acc_descr_block() {
        let src = "flowchart TD\naccDescr {\n  line one\n  line two\n}\nA --> B\n";
        let (_, s) = strip(src);
        assert_eq!(s, "flowchart TD\n\n\n\n\nA --> B");
        // A block closed on its first line, and one that is never closed.
        assert_eq!(
            strip("pie\naccDescr { one }\n\"A\": 1\n").1,
            "pie\n\n\"A\": 1"
        );
        assert_eq!(strip("pie\naccDescr {\n\"A\": 1\n").1, "pie\n\n");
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
        let (m, s) = strip(src);
        assert_eq!(get(&m.config, "theme"), Some("dark"));
        assert_eq!(get(&m.config, "flowchart.useMaxWidth"), Some("false"));
        // The four lines of the directive are empty: none reaches the
        // diagram's parser.
        assert_eq!(s, "\n\n\n\nflowchart TD\nA --> B");
    }

    #[test]
    fn directive_overrides_frontmatter_and_last_init_wins() {
        let src = "---\nconfig:\n  theme: forest\n---\n%%{init: {'theme': 'dark'}}%%\n%%{init: {'theme': 'neutral'}}%%\nflowchart TD\nA --> B\n";
        assert_eq!(get(&config_of(src), "theme"), Some("neutral"));
    }

    #[test]
    fn frontmatter_only_when_at_top() {
        // A `---` after the first line of the diagram is no front matter.
        let src = "flowchart TD\n---\nA --> B\n";
        let (m, s) = strip(src);
        assert_eq!(m, Meta::default());
        assert_eq!(s, src.trim_end());
    }

    #[test]
    fn multibyte_lines_do_not_panic() {
        // `accDescr` is 8 bytes, and byte 8 of the second line is inside
        // a character.
        let src = "flowchart TD\n  A[\"漢字漢字\"]\n";
        let (m, s) = strip(src);
        assert_eq!(m, Meta::default());
        assert!(s.contains("漢字漢字"));
        let (_, s) = strip("pie\n\"漢\" : 1\n");
        assert!(s.contains('漢'));
    }

    #[test]
    fn an_init_line_that_is_never_closed_stays_in_the_source() {
        let (m, s) = strip("%%{init: {'theme': 'dark'\npie\n");
        assert_eq!(m, Meta::default());
        assert_eq!(s, "%%{init: {'theme': 'dark'\npie");
    }

    #[test]
    fn an_object_nested_past_the_limit_is_left_out() {
        // 100,000 objects one inside the other: read with no deep
        // recursion, and the keys before them are kept.
        let deep = "{a:".repeat(100_000);
        let src = format!("%%{{init: {{'theme': 'dark', 'x': {deep}1}}%%\npie\n");
        let (m, _) = strip(&src);
        assert_eq!(get(&m.config, "theme"), Some("dark"));
    }
}
