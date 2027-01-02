//! The fuzzers: random steps against a plain model. Ignored under
//! `make check`; `make fuzz` runs them in the debug profile, where the
//! assertions fire, and `PROPTEST_CASES=5000 make fuzz` runs them deep.
//! A failing case is shrunk by proptest and printed with its seed, and
//! is then kept as a plain test beside the code it caught.

use oryx::doc::load::FileKind;
use oryx::doc::markdown;
use oryx::doc::model::{BlockKind, Document, Span};
use oryx::edit::manners::case_edit;
use oryx::edit::splice::{combine, line_pieces, Ledger, Placed, Replay};
use oryx::edit::undo::{Kind, Undo};
use oryx::edit::{rendered_document, splice_document};
use oryx::layout::DocY;
use oryx::paint::scroll::{self, Edge, EdgeScroll};
use oryx::ui::search;
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The marker whose place the park's ledger must follow through the
/// edits: two bytes, so an offset inside it is a boundary fault too.
const MARK: char = '\u{a7}';

/// One step of an editing session. A place is a fraction of the text,
/// mapped onto a character boundary when the step applies.
#[derive(Debug, Clone)]
enum Step {
    Insert {
        at: u16,
        text: String,
        rest: bool,
    },
    Delete {
        at: u16,
        to: u16,
        rest: bool,
    },
    Undo,
    Redo,
    Park,
    Save,
    /// Replace All: every occurrence of a needle of `NEEDLES`, left to
    /// right, replaced by `with`.
    ReplaceAll {
        needle: usize,
        with: String,
    },
    /// A line command over the whole lines between two places: a mark
    /// set before each line, the line breaks untouched.
    Lines {
        at: u16,
        to: u16,
    },
}

/// What Replace All looks for: letters, a line break, and both.
const NEEDLES: &[&str] = &["a", "b", "\n", "a\n", "ab"];

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => (any::<u16>(), "[a-z \n]{1,5}", any::<bool>())
            .prop_map(|(at, text, rest)| Step::Insert { at, text, rest }),
        3 => (any::<u16>(), any::<u16>(), any::<bool>())
            .prop_map(|(at, to, rest)| Step::Delete { at, to, rest }),
        2 => Just(Step::Undo),
        1 => Just(Step::Redo),
        1 => Just(Step::Park),
        1 => Just(Step::Save),
        1 => (0..NEEDLES.len(), "[a-z\n]{0,3}")
            .prop_map(|(needle, with)| Step::ReplaceAll { needle, with }),
        1 => (any::<u16>(), any::<u16>()).prop_map(|(at, to)| Step::Lines { at, to }),
    ]
}

/// A character boundary of `text` at about `frac` of its length.
fn boundary(text: &str, frac: u16) -> usize {
    let mut at = (text.len() as u64 * u64::from(frac) / (u64::from(u16::MAX) + 1)) as usize;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// What the app parks at a crossing into the editor: the page's text,
/// a ledger over it for the edits since, and where the marker stood.
struct Park {
    ledger: Ledger,
    text: String,
    mark: Option<usize>,
}

impl Park {
    fn at(text: &str) -> Park {
        Park {
            ledger: Ledger::new(Arc::from(text), Vec::new()),
            text: text.to_string(),
            mark: text.find(MARK),
        }
    }
}

/// The session: the ledger, the undo stack and the park driven the way
/// the app drives them, beside a plain string.
struct Session {
    led: Ledger,
    undo: Undo,
    park: Option<Park>,
    model: String,
    saved: String,
    /// The ending of each line break of the model that no edit wrote:
    /// `Some(true)` a return before it, `Some(false)` none, `None` for a
    /// line break an edit wrote, whose ending is the file's usual one.
    endings: Vec<Option<bool>>,
    now: Instant,
}

impl Session {
    fn apply(&mut self, step: &Replay) {
        self.led.replay(step);
        if let Some(park) = self.park.as_mut() {
            park.ledger.splice(step.range.clone(), &step.text);
        }
        if step.pieces.is_empty() {
            self.replace(step.range.clone(), &step.text);
        } else {
            for (range, text) in step.pieces.iter().rev() {
                self.replace(range.clone(), text);
            }
        }
    }

    /// One replacement in the model and its record of endings: the line
    /// breaks it removes leave the record, and the ones it writes join it
    /// as edited.
    fn replace(&mut self, range: std::ops::Range<usize>, text: &str) {
        let at = self.model[..range.start].matches('\n').count();
        let removed = self.model[range.clone()].matches('\n').count();
        let written = text.matches('\n').count();
        self.endings
            .splice(at..at + removed, std::iter::repeat_n(None, written));
        self.model.replace_range(range, text);
    }

    fn edit(&mut self, range: std::ops::Range<usize>, text: &str, kind: Kind, rest: bool) {
        if rest {
            self.now += Duration::from_secs(2);
        }
        let replaced = self.model[range.clone()].to_string();
        let caret = (range.end, range.start + text.len());
        self.apply(&Replay {
            range: range.clone(),
            text: text.to_string(),
            pieces: Vec::new(),
        });
        self.undo
            .record(range, text, &replaced, caret, kind, self.now);
    }

    fn step(&mut self, step: &Step) {
        match step {
            Step::Insert { at, text, rest } => {
                let at = boundary(&self.model, *at);
                self.edit(at..at, text, Kind::Insert, *rest);
            }
            Step::Delete { at, to, rest } => {
                let a = boundary(&self.model, *at);
                let b = boundary(&self.model, *to).max(a);
                if a == b {
                    return;
                }
                let kind = if self.model[a..b].chars().count() == 1 {
                    Kind::Delete
                } else {
                    Kind::Structural
                };
                self.edit(a..b, "", kind, *rest);
            }
            Step::Undo => {
                if let Some((step, _)) = self.undo.undo() {
                    self.apply(&step);
                }
            }
            Step::Redo => {
                if let Some((step, _)) = self.undo.redo() {
                    self.apply(&step);
                }
            }
            Step::ReplaceAll { needle, with } => {
                let needle = NEEDLES[*needle];
                let edits: Vec<(std::ops::Range<usize>, String)> = self
                    .model
                    .match_indices(needle)
                    .map(|(at, _)| (at..at + needle.len(), with.clone()))
                    .collect();
                let Some((range, text)) = combine(&self.model, &edits) else {
                    return;
                };
                let before = self.model.clone();
                self.apply(&Replay {
                    range,
                    text,
                    pieces: edits.clone(),
                });
                self.undo.record_each(&before, &edits, (0, 0), self.now);
            }
            Step::Lines { at, to } => {
                let a = boundary(&self.model, *at);
                let b = boundary(&self.model, *to).max(a);
                let start = self.model[..a].rfind('\n').map_or(0, |i| i + 1);
                let end = self.model[b..]
                    .find('\n')
                    .map_or(self.model.len(), |i| b + i);
                let old = self.model[start..end].to_string();
                let new = old
                    .split('\n')
                    .map(|line| format!("> {line}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let Some(pieces) = line_pieces(&old, &new, start) else {
                    return;
                };
                let Some((range, text)) = combine(&self.model, &pieces) else {
                    return;
                };
                let before = self.model.clone();
                let step = Replay {
                    range,
                    text,
                    pieces: pieces.clone(),
                };
                self.led.replay(&step);
                if let Some(park) = self.park.as_mut() {
                    park.ledger.splice(step.range.clone(), &step.text);
                }
                // The model sets the marks on its own, at each line's
                // start, so a piece that took a line break shows.
                let starts: Vec<usize> = std::iter::once(start)
                    .chain(old.match_indices('\n').map(|(i, _)| start + i + 1))
                    .collect();
                for at in starts.into_iter().rev() {
                    self.replace(at..at, "> ");
                }
                self.undo.record_each(&before, &pieces, (0, 0), self.now);
            }
            Step::Park => self.park = Some(Park::at(&self.model)),
            Step::Save => {
                let written = self.led.commit();
                self.endings = endings_of(&written).into_iter().map(Some).collect();
                self.undo.mark_saved();
                self.saved = self.model.clone();
                // The app rebuilds the parked page at a save when the
                // bytes moved, and the park's ledger starts afresh.
                if self.park.as_ref().is_some_and(|p| p.text != self.model) {
                    self.park = Some(Park::at(&self.model));
                }
            }
        }
    }

    fn check(&self) -> Result<(), TestCaseError> {
        prop_assert_eq!(&self.led.current(), &self.model, "the ledger's text");
        let bytes = self.led.emit();
        let written = endings_of(&bytes);
        prop_assert_eq!(written.len(), self.endings.len(), "a line break each");
        for (index, (written, kept)) in written.iter().zip(&self.endings).enumerate() {
            if let Some(kept) = kept {
                prop_assert_eq!(
                    written,
                    kept,
                    "line break {} keeps its ending, no edit wrote it",
                    index
                );
            }
        }
        let emitted = String::from_utf8(bytes).expect("utf-8 out");
        let normalized = emitted.replace("\r\n", "\n");
        prop_assert_eq!(&normalized, &self.model, "the emitted bytes");
        prop_assert!(!normalized.contains('\r'), "no lone return");
        prop_assert!(
            self.led.is_dirty() || self.model == self.saved,
            "a clean ledger means the saved text"
        );
        if let Some(park) = &self.park {
            prop_assert!(
                park.ledger.is_dirty() || park.text == self.model,
                "a clean park ledger means the park's bytes"
            );
            if let (Some(at_park), Some(now_at)) = (park.mark, self.model.find(MARK)) {
                match park.ledger.place_of(at_park) {
                    Placed::Exact(at) => {
                        prop_assert_eq!(
                            at,
                            now_at,
                            "the marker's place through the edits since the park"
                        );
                    }
                    Placed::Replaced(start) => {
                        prop_assert!(start <= now_at, "the marker inside its replaced region");
                    }
                }
            }
        }
        Ok(())
    }
}

/// For each line break of the written bytes, whether a return stands
/// before it.
fn endings_of(bytes: &[u8]) -> Vec<bool> {
    bytes
        .iter()
        .enumerate()
        .filter(|&(_, &byte)| byte == b'\n')
        .map(|(at, _)| at > 0 && bytes[at - 1] == b'\r')
        .collect()
}

fn run(a: &str, b: &str, endings: &[bool], steps: &[Step]) -> Result<(), TestCaseError> {
    let base = format!("{a}{MARK}{b}");
    let crlf: Vec<u32> = base
        .match_indices('\n')
        .zip(endings)
        .filter(|(_, &crlf)| crlf)
        .map(|((at, _), _)| at as u32)
        .collect();
    let mut session = Session {
        led: Ledger::new(Arc::from(base.as_str()), crlf),
        undo: Undo::new(),
        park: None,
        model: base.clone(),
        endings: base
            .match_indices('\n')
            .enumerate()
            .map(|(index, _)| Some(endings.get(index).copied().unwrap_or(false)))
            .collect(),
        saved: base,
        now: Instant::now(),
    };
    for step in steps {
        session.step(step);
        session.check()?;
    }
    Ok(())
}

/// The editor's ledger, undo stack and park: random typing, deletions,
/// Replace All, undos, redos, crossings and saves against a plain string,
/// in a file of mixed endings whose untouched lines keep theirs.
#[test]
#[ignore]
fn fuzz_ledger() {
    // A failing case is printed shrunk and kept as a plain test, not in
    // a regressions file beside the sources.
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(
        a in "[a-z\n]{0,40}",
        b in "[a-z\n]{0,40}",
        endings in prop::collection::vec(any::<bool>(), 0..40),
        steps in prop::collection::vec(step(), 1..200),
    )| {
        run(&a, &b, &endings, &steps)?;
    });
}

/// The page's shape that the case key must leave alone: for each block
/// its kind and its spans, or its formula.
#[derive(Debug, PartialEq)]
enum Shape {
    Spans(Vec<SpanShape>),
    Math(String),
    /// A code block, fenced or indented: its source.
    Code(String),
}

#[derive(Debug, PartialEq, Clone)]
struct SpanShape {
    text: String,
    kept: bool,
    link: Option<String>,
    image: Option<String>,
    range: std::ops::Range<u32>,
    style: (bool, bool, bool, bool, bool),
}

fn span_shape(s: &Span, source: &str) -> SpanShape {
    SpanShape {
        text: s.text(source).to_string(),
        kept: s.code || s.math,
        link: s.link.clone(),
        image: s.image.as_ref().map(|i| i.src.clone()),
        range: s.range.clone(),
        style: (s.bold, s.italic, s.strike, s.underline, s.mark),
    }
}

/// None for a block kind the fuzzer does not shape, which ends the case.
fn shapes(doc: &Document) -> Option<Vec<Shape>> {
    doc.blocks
        .iter()
        .map(|b| match &b.kind {
            BlockKind::Paragraph { spans }
            | BlockKind::Heading { spans, .. }
            | BlockKind::ListItem { spans, .. } => Some(Shape::Spans(
                spans.iter().map(|s| span_shape(s, &doc.source)).collect(),
            )),
            BlockKind::MathBlock { tex } => Some(Shape::Math(tex.clone())),
            BlockKind::CodeBlock { .. } => {
                Some(Shape::Code(doc.source[b.range.clone()].to_string()))
            }
            _ => None,
        })
        .collect()
}

/// The page after a press is the page before with its text in another
/// form: the same blocks, the same spans, the formulas and the code
/// identical, the addresses and the styles identical, the text equal up
/// to case. Over the cycle of forms, one press upper-cases every text.
fn check_case(text: &str) -> Result<(), TestCaseError> {
    if text.lines().any(|l| l.starts_with('<')) {
        return Ok(());
    }
    let before = markdown::parse(text);
    let Some(shape_before) = shapes(&before) else {
        return Ok(());
    };
    let mut current = text.to_string();
    let mut upper_seen = false;
    for _press in 0..3 {
        let Some(edit) = case_edit(&current, Some(0..current.len()), current.len(), true) else {
            break;
        };
        prop_assert_eq!(edit.replace, 0..current.len());
        current = edit.text;
        let after = markdown::parse(current.as_str());
        let Some(shape_after) = shapes(&after) else {
            prop_assert!(false, "the page's blocks changed kind: {:?}", current);
            unreachable!();
        };
        prop_assert_eq!(
            shape_after.len(),
            shape_before.len(),
            "the blocks: {:?}",
            current
        );
        let mut all_upper = true;
        for (a, b) in shape_before.iter().zip(&shape_after) {
            match (a, b) {
                (Shape::Math(x), Shape::Math(y)) => {
                    prop_assert_eq!(x, y, "a formula block changed")
                }
                (Shape::Code(x), Shape::Code(y)) => {
                    prop_assert_eq!(x, y, "a code block changed: {:?}", current)
                }
                (Shape::Spans(x), Shape::Spans(y)) => {
                    prop_assert_eq!(x.len(), y.len(), "the spans of a block: {:?}", current);
                    for (s, u) in x.iter().zip(y) {
                        prop_assert_eq!(&s.range, &u.range, "a span's source range");
                        prop_assert_eq!(&s.link, &u.link, "an address changed");
                        prop_assert_eq!(&s.image, &u.image, "a picture's source changed");
                        prop_assert_eq!(s.style, u.style, "a style changed");
                        prop_assert_eq!(s.kept, u.kept, "a kept span's kind");
                        if s.kept {
                            prop_assert_eq!(
                                &s.text,
                                &u.text,
                                "a formula or code changed: {:?}",
                                current
                            );
                        } else {
                            prop_assert!(
                                s.text.eq_ignore_ascii_case(&u.text),
                                "text changed beyond its case: {:?} to {:?} in {:?}",
                                s.text,
                                u.text,
                                current
                            );
                            if u.text != s.text.to_ascii_uppercase() {
                                all_upper = false;
                            }
                        }
                    }
                }
                _ => prop_assert!(false, "a block changed kind: {:?}", current),
            }
        }
        upper_seen |= all_upper;
    }
    let has_text = shape_before.iter().any(|s| match s {
        Shape::Spans(v) => v
            .iter()
            .any(|s| !s.kept && s.text.bytes().any(|b| b.is_ascii_lowercase())),
        Shape::Math(_) | Shape::Code(_) => false,
    });
    if has_text {
        prop_assert!(
            upper_seen,
            "no press upper-cased the page's text: {:?}",
            text
        );
    }
    Ok(())
}

/// The case key against the page: random paragraphs of letters, dollar
/// signs, braces, backticks, brackets, angle brackets and the rest.
#[test]
#[ignore]
fn fuzz_case() {
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(text in "[a-z $\\n{}`\\[\\]()<>!/=\"0-9.*-]{0,60}")| {
        check_case(&text)?;
    });
}

/// The case key against the page on the lines that open and close
/// code: fences, list items and the paragraphs indented under them.
#[test]
#[ignore]
fn fuzz_case_blocks() {
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(lines in prop::collection::vec(prop::sample::select(CASE_LINES), 0..12))| {
        check_case(&lines.join("\n"))?;
    });
}

const CASE_LINES: &[&str] = &[
    "",
    "",
    "plain words here",
    "- an item",
    "1. a numbered item",
    "  - a nested item",
    "    four spaces in",
    "  two spaces in",
    "      six spaces in",
    "\tone tab in",
    "```",
    "```rust",
    "~~~",
    "````",
    "    ```",
    "  ```",
    "\t```",
    "  ~~~",
    "let x = 1;",
    "# a heading",
    "---",
    "a `code span` here",
    "text[^n] here",
    "[^n]: a footnote",
    "    ",
    "  ",
];

/// The patterns of the search fuzzer: greedy runs that would cross the
/// blocks, anchors, word boundaries, and patterns that match empty.
const PATTERNS: &[&str] = &[
    r"[\s\S]+",
    r"(?s).+",
    r"\D+",
    r"[^q]+",
    r"\w+",
    r"[a-z]+ [a-z]+",
    r"a.",
    r"^\w",
    r"\w$",
    r"b*",
    r"e\b",
    r"\bc",
    r"\s+",
    r".",
];

/// One page of paragraphs against the model: the pattern run on each
/// paragraph's own text. The search finds the same non-empty matches,
/// block by block, and the replace walk the same selections.
fn check_search(paragraphs: &[String], pattern: &str) -> Result<(), TestCaseError> {
    let page = paragraphs.join("\n\n") + "\n";
    let doc = markdown::parse(page.as_str());
    let model = fancy_regex::Regex::new(&format!("(?m){pattern}")).expect("a valid pattern");
    let mut expected = Vec::new();
    for (block, text) in paragraphs.iter().enumerate() {
        for found in model.find_iter(text) {
            let found = found.expect("no backtracking limit on these patterns");
            if !found.as_str().is_empty() {
                expected.push((block, found.start(), found.end()));
            }
        }
    }
    let matches = search::regex_matches(&doc, pattern).expect("a valid pattern");
    let mut got = Vec::new();
    for selection in &matches {
        prop_assert_eq!(
            selection.start.block,
            selection.end.block,
            "a match crossed a block"
        );
        prop_assert_eq!(selection.start.span, 0);
        prop_assert_eq!(selection.end.span, 0);
        got.push((
            selection.start.block,
            selection.start.byte,
            selection.end.byte,
        ));
    }
    prop_assert_eq!(&got, &expected, "pattern {:?} on {:?}", pattern, page);
    let paired: Vec<_> = search::regex_replacements(&doc, pattern, "x")
        .expect("a valid pattern")
        .into_iter()
        .map(|(selection, _)| selection)
        .collect();
    prop_assert_eq!(paired, matches, "the replace walk left the search's");
    Ok(())
}

/// The regex search against a plain model: pages of paragraphs of
/// lowercase words, and a pattern from `PATTERNS`.
#[test]
#[ignore]
fn fuzz_search() {
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(
        paragraphs in prop::collection::vec("[a-e]{1,4}( [a-e]{1,4}){0,5}", 1..12),
        pattern in prop::sample::select(PATTERNS),
    )| {
        check_search(&paragraphs, pattern)?;
    });
}

/// One edit of a code file's line table against a fresh build: the
/// table spliced in place must hold the rows the loader builds from the
/// edited text.
fn check_lines(text: &str, at: u16, to: u16, insert: &str) -> Result<(), TestCaseError> {
    let kind = FileKind::Code("rust");
    let a = boundary(text, at);
    let b = boundary(text, to).max(a);
    let mut current = text.to_string();
    current.replace_range(a..b, insert);
    let start_line = text[..a].matches('\n').count();
    let touched = start_line..start_line + insert.matches('\n').count() + 1;
    let mut spliced = rendered_document(kind, text);
    prop_assert!(
        splice_document(&mut spliced, &current, a..b, touched).is_some(),
        "a code file takes the splice"
    );
    let fresh = rendered_document(kind, &current);
    let rows = |doc: &Document| -> Vec<String> {
        match &doc.blocks[0].kind {
            BlockKind::CodeBlock { lines, .. } => {
                lines.iter(&doc.source).map(str::to_string).collect()
            }
            _ => Vec::new(),
        }
    };
    prop_assert_eq!(
        rows(&spliced),
        rows(&fresh),
        "{:?} after {:?} at {}..{}",
        text,
        insert,
        a,
        b
    );
    Ok(())
}

/// A code file's line table: random texts of letters, returns and line
/// breaks, one edit spliced in place against a fresh build.
#[test]
#[ignore]
fn fuzz_lines() {
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(
        text in "[ab\r\n]{0,30}",
        at in any::<u16>(),
        to in any::<u16>(),
        insert in "[ab\r\n]{0,4}",
    )| {
        check_lines(&text, at, to, &insert)?;
    });
}

/// One step on the coloring of a code block, as the app drives it.
#[derive(Debug, Clone)]
enum Color {
    /// A key: `del` bytes replaced by `text` at a place, the end of the
    /// text when none is given, its walk cut after `walk` lines, as a
    /// budget running out cuts it, or run to the end of the touched
    /// lines.
    Key {
        at: Option<u16>,
        del: u8,
        text: String,
        walk: Option<u8>,
    },
    /// The worker's resume from the frontier, `chunk` lines a chunk,
    /// killed after a few chunks or run to the end.
    Sweep { chunk: u8, deliver: Option<u8> },
    /// A caret seam asked for the line at a place, landed.
    Caret { at: u16 },
    /// A guess over `len` lines from a place, landed.
    Guess { at: u16, len: u8 },
    /// A line marked slow by hand, as a parse over the budget marks it.
    Slow { at: u16 },
    /// A key on the fallback arm: the document reparsed whole, the table
    /// shifted, no walk.
    Fallback {
        at: Option<u16>,
        del: u8,
        text: String,
    },
}

fn color_step() -> impl Strategy<Value = Color> {
    prop_oneof![
        4 => (prop::option::of(any::<u16>()), 0..8u8, "[a*/\" \n]{0,3}", prop::option::of(0..6u8))
            .prop_map(|(at, del, text, walk)| Color::Key { at, del, text, walk }),
        3 => (1..6u8, prop::option::of(0..4u8))
            .prop_map(|(chunk, deliver)| Color::Sweep { chunk, deliver }),
        1 => any::<u16>().prop_map(|at| Color::Caret { at }),
        1 => (any::<u16>(), 1..8u8).prop_map(|(at, len)| Color::Guess { at, len }),
        1 => any::<u16>().prop_map(|at| Color::Slow { at }),
        1 => (prop::option::of(any::<u16>()), 0..8u8, "[a*/\" \n]{0,3}")
            .prop_map(|(at, del, text)| Color::Fallback { at, del, text }),
    ]
}

/// The bytes a key replaces: from a place, the end of the text when
/// none is given, over `del` bytes, cut to the text and to a character
/// boundary.
fn edit_span(text: &str, at: Option<u16>, del: u8) -> std::ops::Range<usize> {
    let a = at.map_or(text.len(), |at| boundary(text, at));
    let mut b = (a + del as usize).min(text.len());
    while !text.is_char_boundary(b) {
        b += 1;
    }
    a..b
}

const COLOR_KIND: FileKind = FileKind::Code("rust");

/// The coloring of one code file driven step by step: the document,
/// its seam table and the ledger, the way the app holds them.
struct Coloring {
    doc: Document,
    table: oryx::style::seams::Table,
    led: Ledger,
    key_lines: std::ops::Range<usize>,
}

fn arrival_of(c: oryx::style::highlight::Chunk) -> oryx::style::highlight::Arrival {
    oryx::style::highlight::Arrival {
        block: 0,
        start_line: c.start_line,
        spans: c.spans,
        seam: Some(c.seam),
        converged: c.converged,
        reach: c.reach,
        speculative: false,
        slow: c.slow,
    }
}

fn code_parts(
    doc: &Document,
) -> (
    &oryx::doc::model::CodeBody,
    &Vec<oryx::style::highlight::LineSpans>,
    usize,
) {
    match &doc.blocks[0].kind {
        BlockKind::CodeBlock {
            lines,
            highlights,
            exact,
            ..
        } => (lines, highlights, *exact),
        _ => panic!("a code file is one code block"),
    }
}

/// The full parse of the block: the spans of every line, and the state
/// before each line and after the last.
fn oracle(
    doc: &Document,
) -> (
    Vec<oryx::style::highlight::LineSpans>,
    Vec<oryx::style::highlight::Seam>,
) {
    use oryx::style::highlight::{spans_chunked, walk};
    let (lines, _, _) = code_parts(doc);
    let mut rows = Vec::new();
    let initial = walk(
        &doc.source,
        lines,
        Some("rust"),
        0,
        None,
        0,
        0,
        Duration::MAX,
        &[],
        || true,
    )
    .seam;
    let mut states = vec![initial];
    spans_chunked(
        &doc.source,
        lines,
        Some("rust"),
        1,
        Duration::MAX,
        None,
        || true,
        |c| {
            rows.extend(c.spans);
            states.push(c.seam);
            true
        },
    );
    (rows, states)
}

/// The worker's sweep in miniature: the resume from the frontier,
/// chunks folded in order, killed after `deliver` chunks when given.
fn sweep_into(
    doc: &mut Document,
    table: &mut oryx::style::seams::Table,
    chunk: usize,
    cuts: &[usize],
    deliver: Option<usize>,
) {
    let (lines, _, exact) = code_parts(doc);
    let lines = lines.clone();
    let resume = table.resume(exact, cuts);
    let source = Arc::clone(&doc.source);
    let mut chunks = Vec::new();
    oryx::style::highlight::spans_chunked(
        &source,
        &lines,
        Some("rust"),
        chunk,
        Duration::MAX,
        Some(&resume),
        || true,
        |c| {
            chunks.push(c);
            deliver.is_none_or(|n| chunks.len() <= n)
        },
    );
    for c in chunks {
        table.fold(doc, &arrival_of(c));
    }
}

impl Coloring {
    fn new(text: &str) -> Coloring {
        let doc = rendered_document(COLOR_KIND, text);
        let led = Ledger::new(Arc::clone(&doc.source), Vec::new());
        Coloring {
            doc,
            table: oryx::style::seams::Table::default(),
            led,
            key_lines: 0..0,
        }
    }

    /// The line of a place, the last line past the end.
    fn line_at(&self, at: u16) -> usize {
        let (lines, _, _) = code_parts(&self.doc);
        let offset = boundary(&self.doc.source, at);
        lines
            .line_at(offset)
            .unwrap_or(0)
            .min(lines.len().saturating_sub(1))
    }

    fn step(&mut self, step: &Color) -> Result<(), TestCaseError> {
        match step {
            Color::Key {
                at,
                del,
                text,
                walk,
            } => {
                let span = edit_span(&self.doc.source, *at, *del);
                if span.is_empty() && text.is_empty() {
                    return Ok(());
                }
                let exact0 = code_parts(&self.doc).2;
                let touched = self.led.edit(span.clone(), text);
                let current = self.led.current();
                let spliced = splice_document(&mut self.doc, &current, span, touched);
                let Some((old, new)) = spliced else {
                    prop_assert!(false, "a code file takes the splice");
                    unreachable!()
                };
                self.key_lines = new.clone();
                let source = Arc::clone(&self.doc.source);
                let mut left = walk.map(|n| n as usize);
                let BlockKind::CodeBlock {
                    language,
                    lines,
                    highlights,
                    exact,
                } = &mut self.doc.blocks[0].kind
                else {
                    unreachable!()
                };
                self.table.on_key(
                    &source,
                    lines,
                    language.as_deref(),
                    highlights,
                    exact,
                    exact0,
                    &old,
                    &new,
                    Duration::MAX,
                    || match left.as_mut() {
                        Some(0) => false,
                        Some(n) => {
                            *n -= 1;
                            true
                        }
                        None => true,
                    },
                );
            }
            Color::Sweep { chunk, deliver } => {
                let cuts = [self.key_lines.start, self.key_lines.end];
                sweep_into(
                    &mut self.doc,
                    &mut self.table,
                    *chunk as usize,
                    &cuts,
                    deliver.map(|n| n as usize),
                );
            }
            Color::Caret { at } => {
                let line = self.line_at(*at);
                let (lines, _, exact) = code_parts(&self.doc);
                let Some((start, seam)) = self.table.caret_ask(exact, line, 2) else {
                    return Ok(());
                };
                let walked = oryx::style::highlight::walk(
                    &self.doc.source,
                    lines,
                    Some("rust"),
                    start,
                    seam,
                    line,
                    line,
                    Duration::MAX,
                    &[],
                    || true,
                );
                let arrival = oryx::style::highlight::Arrival {
                    block: 0,
                    start_line: line,
                    spans: Vec::new(),
                    seam: Some(walked.seam),
                    converged: false,
                    reach: 0,
                    speculative: false,
                    slow: Vec::new(),
                };
                self.table.fold(&mut self.doc, &arrival);
            }
            Color::Guess { at, len } => {
                let (lines, _, exact) = code_parts(&self.doc);
                // As the app: no guess while a seam stands past the
                // frontier, where a converged stop would vouch for it.
                if self.table.past_frontier(exact) {
                    return Ok(());
                }
                let start = self.line_at(*at);
                let end = (start + *len as usize).min(lines.len());
                if start >= end {
                    return Ok(());
                }
                let spans = oryx::style::highlight::spans_band(
                    &self.doc.source,
                    lines,
                    Some("rust"),
                    start..end,
                );
                let arrival = oryx::style::highlight::Arrival {
                    block: 0,
                    start_line: start,
                    spans,
                    seam: None,
                    converged: false,
                    reach: 0,
                    speculative: true,
                    slow: Vec::new(),
                };
                self.table.fold(&mut self.doc, &arrival);
            }
            Color::Slow { at } => {
                let line = self.line_at(*at);
                if line < code_parts(&self.doc).0.len() {
                    self.table.mark_slow(line);
                }
            }
            Color::Fallback { at, del, text } => {
                let span = edit_span(&self.doc.source, *at, *del);
                if span.is_empty() && text.is_empty() {
                    return Ok(());
                }
                let removed = self.doc.source[span.clone()].matches('\n').count();
                let old_len = code_parts(&self.doc).0.len();
                let touched = self.led.edit(span, text);
                let current = self.led.current();
                let old_touched = touched.start..touched.start + removed + 1;
                self.doc = oryx::edit::reparse(
                    COLOR_KIND,
                    &current,
                    &self.doc,
                    old_touched.clone(),
                    touched.clone(),
                );
                let new_len = code_parts(&self.doc).0.len();
                let (old_eff, new_eff) =
                    oryx::edit::effective_lines(old_len, new_len, &old_touched, &touched);
                self.table.shift(&old_eff, &new_eff);
                self.key_lines = new_eff;
            }
        }
        Ok(())
    }

    /// The invariants against the full parse: the rows and the seams at
    /// or before the frontier are the full parse's; a chained seam
    /// whose state is the full parse's has its rows and its next seam
    /// equal to the full parse's; the seams stand within the rows.
    fn check(&self, what: &str) -> Result<(), TestCaseError> {
        let (lines, highlights, exact) = code_parts(&self.doc);
        let (rows, states) = oracle(&self.doc);
        prop_assert!(
            exact <= highlights.len() && highlights.len() <= lines.len(),
            "{}: the frontier {} within the rows {} within the lines {}",
            what,
            exact,
            highlights.len(),
            lines.len()
        );
        for i in 0..exact {
            prop_assert!(
                highlights[i] == rows[i],
                "{}: row {} before the frontier {}: {:?} against {:?}",
                what,
                i,
                exact,
                highlights[i],
                rows[i]
            );
        }
        let seams = self.table.seams();
        for (i, f) in seams.iter().enumerate() {
            prop_assert!(
                f.line <= highlights.len(),
                "{}: the seam at {} within the rows",
                what,
                f.line
            );
            if f.line <= exact {
                prop_assert!(
                    f.seam == states[f.line],
                    "{}: the seam at {} before the frontier {} holds the full parse's state",
                    what,
                    f.line,
                    exact
                );
            }
            if !f.chained || f.seam != states[f.line] {
                continue;
            }
            let next = seams.get(i + 1);
            let end = next.map_or(lines.len(), |n| n.line);
            for l in f.line..end {
                prop_assert!(
                    highlights[l] == rows[l],
                    "{}: the chained seam at {} whose state holds vouches for row {}",
                    what,
                    f.line,
                    l
                );
            }
            if let Some(n) = next {
                prop_assert!(
                    n.seam == states[n.line],
                    "{}: the chained seam at {} whose state holds vouches for the seam at {}",
                    what,
                    f.line,
                    n.line
                );
            }
        }
        Ok(())
    }
}

/// A resume run to its end from the state as it stands leaves every
/// row and every seam equal to the full parse's.
fn settle(
    mut doc: Document,
    mut table: oryx::style::seams::Table,
    what: &str,
) -> Result<(), TestCaseError> {
    sweep_into(&mut doc, &mut table, 7, &[], None);
    let (rows, states) = oracle(&doc);
    let (lines, highlights, exact) = code_parts(&doc);
    prop_assert!(
        exact == lines.len(),
        "{}: the frontier reaches the end after the resume ({} of {})",
        what,
        exact,
        lines.len()
    );
    let wrong: Vec<usize> = (0..lines.len())
        .filter(|i| highlights[*i] != rows[*i])
        .collect();
    prop_assert!(
        wrong.is_empty(),
        "{}: rows wrong after the resume: {:?}",
        what,
        wrong
    );
    for f in table.seams() {
        prop_assert!(
            f.seam == states[f.line],
            "{}: the seam at {} after the resume holds the full parse's state",
            what,
            f.line
        );
    }
    Ok(())
}

fn run_coloring(text: &str, steps: &[Color]) -> Result<(), TestCaseError> {
    let mut c = Coloring::new(text);
    c.check("at the open")?;
    for (i, step) in steps.iter().enumerate() {
        c.step(step)?;
        let what = format!("after step {i}, {step:?}");
        c.check(&what)?;
        settle(c.doc.clone(), c.table.clone(), &what)?;
    }
    Ok(())
}

/// The coloring of a code block against a full parse: random texts of
/// Rust lines, comments and strings among them, and random keys, among
/// them deletions and edits at the very end of the text, walks cut
/// short, sweeps killed early, caret seams, guesses, slow marks and
/// fallback reparses, the invariants of the seam table checked after
/// each step and a resume run to the end from each state.
#[test]
#[ignore]
fn fuzz_seams() {
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(
        text in "((let a = 1;|/\\*|\\*/|\" x|fn f\\(\\) \\{|\\}|)\n){3,16}",
        steps in prop::collection::vec(color_step(), 1..8),
    )| {
        run_coloring(&text, &steps)?;
    });
}

/// One step of a selection drag held near the view's edge.
#[derive(Debug, Clone, Copy)]
enum EdgeStep {
    /// The pointer moves to a y: inside the view or past an edge.
    Move(f32),
    /// A tick, that many milliseconds after the last step.
    Tick(u16),
    /// The drag ends.
    Stop,
}

fn edge_step() -> impl Strategy<Value = EdgeStep> {
    prop_oneof![
        (-200f32..800f32).prop_map(EdgeStep::Move),
        (0u16..200).prop_map(EdgeStep::Tick),
        Just(EdgeStep::Stop),
    ]
}

/// The edge scroll against a plain model: a view of `view_h` pixels on
/// a document of `doc_h`, the pointer moving, passes of the loop and
/// the drag's end. The view moves only while the drag is live and the
/// pointer is at or past an edge, at a pass 16 ms or more after the
/// last tick or the arrival at the edge, toward that edge, by the speed
/// of the pixels past it times that time, and it stays within the
/// document.
fn check_edge_scroll(view_h: f32, doc_h: f32, steps: &[EdgeStep]) -> Result<(), TestCaseError> {
    let row_h = 24.0;
    let mut now = Instant::now();
    let mut edge = EdgeScroll::default();
    let mut scroll_y = scroll::clamp(DocY::from(doc_h / 2.0), DocY::from(doc_h), view_h);
    let mut at: Option<(Edge, f32)> = None;
    let mut since: Option<Instant> = None;
    for step in steps {
        match *step {
            EdgeStep::Move(y) => {
                edge.moved(y, view_h, now);
                at = scroll::edge_of(y, view_h);
                since = at.map(|_| since.unwrap_or(now));
                prop_assert_eq!(edge.running(), at.is_some(), "moved to {}", y);
            }
            EdgeStep::Tick(ms) => {
                now += Duration::from_millis(u64::from(ms));
                let got = edge.tick(now, row_h, view_h);
                let Some((side, past)) = at else {
                    prop_assert_eq!(got, None, "idle, no step");
                    continue;
                };
                let clock = since.expect("the model's clock runs with its edge");
                if now < clock + scroll::EDGE_SCROLL_TICK {
                    prop_assert_eq!(got, None, "not due, no step");
                    continue;
                }
                let elapsed = (now - clock).as_secs_f32();
                since = Some(now);
                let rows = scroll::edge_speed(past / row_h, view_h / row_h) * elapsed;
                let expected = match side {
                    Edge::Top => -rows * row_h,
                    Edge::Bottom => rows * row_h,
                };
                let Some(step) = got else {
                    prop_assert!(false, "no step while {:?} by {} px", side, past);
                    unreachable!();
                };
                prop_assert!(
                    (step - expected).abs() <= 0.001 * expected.abs().max(1.0),
                    "{:?} by {} px after {} ms: {} px, not {}",
                    side,
                    past,
                    ms,
                    step,
                    expected
                );
                scroll_y = scroll::clamp(scroll_y + DocY::from(step), DocY::from(doc_h), view_h);
                prop_assert!(
                    scroll_y >= 0.0
                        && scroll_y <= (DocY::from(doc_h) - DocY::from(view_h)).max(0.0),
                    "the view left the document: {}",
                    scroll_y
                );
            }
            EdgeStep::Stop => {
                edge.stop();
                at = None;
                since = None;
                prop_assert!(!edge.running(), "stopped");
            }
        }
    }
    Ok(())
}

/// The edge scroll of a selection drag: views of 200 to 1200 pixels on
/// documents up to 12,000, random moves of the pointer inside or past
/// the edges, ticks of up to 200 ms and the drag's end, against the
/// plain model.
#[test]
#[ignore]
fn fuzz_edge_scroll() {
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(
        view_h in 200f32..1200f32,
        doc_h in 100f32..12000f32,
        steps in prop::collection::vec(edge_step(), 1..40),
    )| {
        check_edge_scroll(view_h, doc_h, &steps)?;
    });
}

/// The math font noad lays out with, the one the app ships.
const MATH_FONT: &[u8] = include_bytes!("../assets/fonts/STIXTwoMath-Regular.otf");

/// What a mutation inserts into a formula: TeX's syntax characters, a
/// character of two bytes, and what a writer types that the math font
/// lacks or joins: a Chinese character, an Arabic letter, a combining
/// mark the font lacks, the zero-width joiner.
const MATH_SPECIALS: &[char] = &[
    '\\', '{', '}', '^', '_', '&', '#', '[', ']', '%', '\'', '$', '~', 'é', '测', 'م', '\u{036F}',
    '\u{200D}',
];
const MATH_SYMBOLS: &[&str] = &[
    "+", "-", "=", "<", ">", ",", ";", ":", "!", "(", ")", "[", "]", "|", "/", "*", ".",
];
const MATH_DELIMS: &[&str] = &["(", ")", "[", "]", "|", "."];
const MATH_FRACTIONS: &[&str] = &[
    "frac", "tfrac", "dfrac", "cfrac", "binom", "tbinom", "dbinom",
];
const MATH_ENVIRONMENTS: &[&str] = &[
    "matrix",
    "pmatrix",
    "bmatrix",
    "Bmatrix",
    "vmatrix",
    "Vmatrix",
    "smallmatrix",
    "cases",
];
const MATH_ALPHABETS: &[&str] = &[
    "mathbb",
    "mathbf",
    "mathcal",
    "mathfrak",
    "mathit",
    "mathsf",
    "mathtt",
    "boldsymbol",
    "bm",
    "Bbb",
    "bold",
    "frak",
    "mathscr",
    "scr",
    "mathnormal",
];
const MATH_TEXT: &[&str] = &[
    "text",
    "mathrm",
    "textrm",
    "textnormal",
    "textup",
    "hbox",
    "mbox",
];
const MATH_CLASSES: &[&str] = &[
    "mathop",
    "mathrel",
    "mathbin",
    "mathord",
    "mathopen",
    "mathclose",
    "mathpunct",
    "mathinner",
];
const MATH_MODULO: &[&str] = &["pmod", "mod", "bmod"];
/// The boxes of category D (Task 353): the lines and the phantoms over one
/// operand, the braces with a limit, the stacks, the long arrows, the
/// symbols `\not` negates (one with no negated form among them), and the
/// colors.
const MATH_LINES: &[&str] = &["overline", "underline", "phantom", "vphantom", "hphantom"];
const MATH_BRACES: &[&str] = &["overbrace", "underbrace"];
const MATH_STACKS: &[&str] = &["stackrel", "overset", "underset"];
const MATH_ARROWS: &[&str] = &[
    "xrightarrow",
    "xleftarrow",
    "xRightarrow",
    "xLeftarrow",
    "xleftrightarrow",
    "xLeftrightarrow",
    "xmapsto",
];
const MATH_NEGATED: &[&str] = &["\\in", "=", "<", "\\equiv", "\\subset", "\\leq", "\\alpha"];
/// The colors by name alone: a `#rgb` form inside a macro's body reads as
/// a parameter mark, in TeX as in noad, and the generator nests freely.
const MATH_COLORS: &[&str] = &["red", "blue", "teal", "gray", "violet", "black"];
/// TeX's infix fraction words and its switches, which act on the group
/// they stand in (Task 352).
const MATH_INFIX: &[&str] = &["over", "atop", "choose", "brace", "brack"];
const MATH_SWITCHES: &[&str] = &[
    "bf",
    "rm",
    "it",
    "sf",
    "tt",
    "cal",
    "displaystyle",
    "textstyle",
    "scriptstyle",
    "scriptscriptstyle",
];
/// The sixteen words of TeX's sized delimiters (Task 351).
const MATH_SIZES: &[&str] = &[
    "big", "Big", "bigg", "Bigg", "bigl", "Bigl", "biggl", "Biggl", "bigr", "Bigr", "biggr",
    "Biggr", "bigm", "Bigm", "biggm", "Biggm",
];
/// The commands that read one operand, the place a macro expanding to
/// nothing used to crash.
const MATH_OPERAND_TAKERS: &[&str] = &[
    "sqrt",
    "mathbf",
    "hat",
    "mathop",
    "mathrel",
    "pmod",
    "boldsymbol",
    "tfrac1",
    "frac1",
];
const MATH_SPACES: &[&str] = &[
    ",",
    ":",
    ";",
    "!",
    " ",
    "quad",
    "qquad",
    "enspace",
    "thinspace",
    "medspace",
    "thickspace",
    "negthinspace",
    "negmedspace",
    "negthickspace",
    "nobreakspace",
    "space",
];

/// One leaf of a formula: a letter, a digit, a symbol command, an
/// operator name or a plain symbol.
fn math_leaf() -> impl Strategy<Value = String> {
    use noad::parse::{OP_NAMES, VOCABULARY};
    prop_oneof![
        4 => "[a-zA-Z]".prop_map(String::from),
        2 => "[0-9]".prop_map(String::from),
        3 => (0..VOCABULARY.len()).prop_map(|i| format!("\\{} ", VOCABULARY[i].0)),
        1 => (0..OP_NAMES.len()).prop_map(|i| format!("\\{} ", OP_NAMES[i].0)),
        1 => prop::sample::select(MATH_SYMBOLS).prop_map(String::from),
    ]
}

/// A delimiter after `\left` or `\right`: a character or a command.
fn math_delimiter() -> impl Strategy<Value = String> {
    use noad::parse::DELIMITERS;
    prop_oneof![
        3 => prop::sample::select(MATH_DELIMS).prop_map(String::from),
        2 => (0..DELIMITERS.len()).prop_map(|i| format!("\\{}", DELIMITERS[i].0)),
    ]
}

/// A well-formed formula over the vocabulary noad knows, nested a few
/// levels deep. Each math category adds its productions here.
fn math_formula() -> impl Strategy<Value = String> {
    use noad::parse::ACCENTS;
    math_leaf().prop_recursive(3, 48, 4, |inner| {
        let i = move || inner.clone();
        prop_oneof![
            3 => (i(), i()).prop_map(|(a, b)| format!("{a} {b}")),
            2 => i().prop_map(|a| format!("{{{a}}}")),
            2 => (prop::sample::select(MATH_FRACTIONS), i(), i())
                .prop_map(|(f, a, b)| format!("\\{f}{{{a}}}{{{b}}}")),
            1 => i().prop_map(|a| format!("\\sqrt{{{a}}}")),
            // The degree is braced: a `]` inside it would end the optional
            // argument, in LaTeX as here.
            1 => (i(), i()).prop_map(|(a, b)| format!("\\sqrt[{{{a}}}]{{{b}}}")),
            2 => (i(), i()).prop_map(|(a, b)| format!("{{{a}}}^{{{b}}}")),
            2 => (i(), i()).prop_map(|(a, b)| format!("{{{a}}}_{{{b}}}")),
            1 => (i(), i(), i()).prop_map(|(a, b, c)| format!("{{{a}}}^{{{b}}}_{{{c}}}")),
            1 => (i(), i(), i()).prop_map(|(a, b, c)| format!("\\sum_{{{a}}}^{{{b}}} {c}")),
            1 => (i(), i()).prop_map(|(a, b)| format!("\\lim_{{{a}}} {b}")),
            1 => i().prop_map(|a| format!("{a}'")),
            2 => (math_delimiter(), i(), math_delimiter())
                .prop_map(|(l, a, r)| format!("\\left{l} {a} \\right{r}")),
            1 => (prop::sample::select(MATH_ENVIRONMENTS), i(), i(), i(), i()).prop_map(
                |(e, a, b, c, d)| format!("\\begin{{{e}}} {a} & {b} \\\\ {c} & {d} \\end{{{e}}}")
            ),
            1 => (i(), i()).prop_map(|(a, b)| {
                format!("\\begin{{aligned}} {a} &= {b} \\\\ {b} &= {a} \\end{{aligned}}")
            }),
            1 => (0..ACCENTS.len(), i()).prop_map(|(k, a)| format!("\\{}{{{a}}}", ACCENTS[k].0)),
            2 => (prop::sample::select(MATH_ALPHABETS), i())
                .prop_map(|(al, a)| format!("\\{al}{{{a}}}")),
            // A text of letters and spaces, and one with the characters
            // the math font lacks or joins among them.
            1 => (prop::sample::select(MATH_TEXT), "[a-z ]{1,6}")
                .prop_map(|(t, s)| format!("\\{t}{{{s}}}")),
            1 => (prop::sample::select(MATH_TEXT), "[a-c 测试م\u{036F}\u{200D}]{1,8}")
                .prop_map(|(t, s)| format!("\\{t}{{{s}}}")),
            1 => "[a-z]".prop_map(|t| format!("\\mathrm {t}")),
            1 => "[a-z]{1,5}".prop_map(|t| format!("\\operatorname{{{t}}}")),
            // Read as math since Task 368: a formula inside the upright
            // alphabet and inside an operator's name, and the names of
            // two words.
            1 => i().prop_map(|a| format!("\\mathrm{{{a}}}")),
            1 => (i(), any::<bool>()).prop_map(|(a, star)| {
                format!("\\operatorname{}{{{a}}}", if star { "*" } else { "" })
            }),
            1 => (prop::sample::select(&["argmax", "argmin", "liminf", "limsup", "injlim", "projlim"][..]), i())
                .prop_map(|(name, a)| format!("\\{name}_{{{a}}}")),
            1 => (prop::sample::select(MATH_CLASSES), i())
                .prop_map(|(s, a)| format!("\\{s}{{{a}}}")),
            1 => (prop::sample::select(MATH_MODULO), i(), i())
                .prop_map(|(m, a, b)| format!("{a} \\{m}{{{b}}}")),
            1 => (prop::sample::select(MATH_SPACES), i(), i())
                .prop_map(|(s, a, b)| format!("{a}\\{s} {b}")),
            1 => (i(), i()).prop_map(|(a, b)| format!("{a}~{b}")),
            // A macro defined and used: as an atom, and as the operand of
            // a construct, its body a formula or nothing (Task 350).
            2 => ("[A-Z]{2,3}", prop::option::of(i()), i(), prop::sample::select(MATH_OPERAND_TAKERS))
                .prop_map(|(name, body, a, taker)| {
                    let body = body.unwrap_or_default();
                    format!("\\newcommand{{\\{name}}}{{{body}}} \\{name} {a} \\{taker}\\{name}")
                }),
            // A macro with a parameter, its argument mixed into a text or
            // a formula of the body (Task 350).
            1 => ("[A-Z]{2,3}", i(), i(), any::<bool>()).prop_map(|(name, body, arg, in_text)| {
                let body = if in_text { format!("\\text{{#1 {body}}}") } else { format!("#1 {body}") };
                format!("\\newcommand{{\\{name}}}[1]{{{body}}} \\{name}{{{arg}}}")
            }),
            // The boxes of category D (Task 353).
            1 => (prop::sample::select(MATH_LINES), i()).prop_map(|(w, a)| format!("\\{w}{{{a}}}")),
            1 => (prop::sample::select(MATH_BRACES), i(), i()).prop_map(|(w, a, b)| {
                let marker = if w == "overbrace" { '^' } else { '_' };
                format!("\\{w}{{{a}}}{marker}{{{b}}}")
            }),
            1 => (prop::sample::select(MATH_STACKS), i(), i())
                .prop_map(|(w, a, b)| format!("\\{w}{{{a}}}{{{b}}}")),
            1 => (prop::sample::select(MATH_ARROWS), i(), prop::option::of(i())).prop_map(
                |(w, a, b)| match b {
                    Some(b) => format!("\\{w}[{{{b}}}]{{{a}}}"),
                    None => format!("\\{w}{{{a}}}"),
                },
            ),
            1 => prop::sample::select(MATH_NEGATED).prop_map(|r| format!("a \\not{r} b")),
            // A `\not` with nothing after it: at the end of the formula,
            // before a column break, a row break and `\end` (Task 354).
            1 => i().prop_map(|a| format!("{a} \\not")),
            1 => (i(), i(), i()).prop_map(|(a, b, c)| {
                format!("\\begin{{matrix}} {a} \\not & {b} \\\\ {c} \\not \\end{{matrix}}")
            }),
            1 => (prop::sample::select(MATH_COLORS), i(), i())
                .prop_map(|(c, a, b)| format!("{{\\color{{{c}}} {a}}} \\textcolor{{{c}}}{{{b}}}")),
            // An infix word between two halves of a group, and a switch over
            // the rest of one (Task 352).
            2 => (prop::sample::select(MATH_INFIX), i(), i())
                .prop_map(|(w, a, b)| format!("{{{a} \\{w} {b}}}")),
            1 => (prop::sample::select(MATH_SWITCHES), i(), i())
                .prop_map(|(w, a, b)| format!("{{{a} \\{w} {b}}}")),
            // A sized delimiter on each side of a formula (Task 351).
            2 => (
                prop::sample::select(MATH_SIZES),
                math_delimiter(),
                i(),
                prop::sample::select(MATH_SIZES),
                math_delimiter(),
            )
                .prop_map(|(s1, l, a, s2, r)| format!("\\{s1}{l} {a} \\{s2}{r}")),
        ]
    })
}

/// One mutation of a formula: a truncation, a deletion, an insertion of
/// a syntax character, a duplicated run or a swap, on character
/// boundaries.
fn mutate_math(src: &str, kind: u8, at: u16, ch: char) -> String {
    let mut out: Vec<char> = src.chars().collect();
    if out.is_empty() {
        return String::new();
    }
    let i = at as usize % out.len();
    match kind % 5 {
        0 => out.truncate(i),
        1 => {
            out.remove(i);
        }
        2 => out.insert(i, ch),
        3 => {
            let j = (i * 7 + 3) % out.len();
            let (a, b) = (i.min(j), i.max(j));
            let run: Vec<char> = out[a..b].to_vec();
            out.splice(a..a, run);
        }
        _ => {
            let j = (i * 5 + 1) % out.len();
            out.swap(i, j);
        }
    }
    out.into_iter().collect()
}

/// Every span of a math list lies inside the source on character
/// boundaries, and a nucleus inside its atom.
fn check_math_spans(list: &noad::mlist::MathList, tex: &str) -> Result<(), TestCaseError> {
    use noad::mlist::Field;
    for atom in list.atoms() {
        for span in [&atom.span, &atom.nucleus_span] {
            prop_assert!(
                span.start <= span.end
                    && span.end <= tex.len()
                    && tex.is_char_boundary(span.start)
                    && tex.is_char_boundary(span.end),
                "span {span:?} in {tex:?}"
            );
        }
        prop_assert!(
            atom.span.start <= atom.nucleus_span.start && atom.nucleus_span.end <= atom.span.end,
            "nucleus {:?} outside its atom {:?} in {tex:?}",
            atom.nucleus_span,
            atom.span
        );
        match &atom.nucleus {
            Field::List(l) => check_math_spans(l, tex)?,
            Field::Fraction {
                numerator,
                denominator,
                ..
            } => {
                check_math_spans(numerator, tex)?;
                check_math_spans(denominator, tex)?;
            }
            Field::Radical { radicand, degree } => {
                check_math_spans(radicand, tex)?;
                if let Some(d) = degree {
                    check_math_spans(d, tex)?;
                }
            }
            Field::LeftRight { body, .. }
            | Field::Phantom { body, .. }
            | Field::Colored { body, .. } => check_math_spans(body, tex)?,
            Field::Line { base, .. } | Field::Brace { base, .. } | Field::Negated { base } => {
                check_math_spans(base, tex)?
            }
            Field::Arrow { above, below, .. } => {
                check_math_spans(above, tex)?;
                check_math_spans(below, tex)?;
            }
            Field::Accent { base, .. } => check_math_spans(base, tex)?,
            Field::Table { rows, .. } => {
                for row in rows {
                    for cell in row {
                        check_math_spans(cell, tex)?;
                    }
                }
            }
            Field::Symbol(_)
            | Field::Sized { .. }
            | Field::Text(_)
            | Field::Kern(_)
            | Field::Literal(_)
            | Field::Empty => {}
        }
        if let Some(s) = &atom.sup {
            check_math_spans(s, tex)?;
        }
        if let Some(s) = &atom.sub {
            check_math_spans(s, tex)?;
        }
    }
    Ok(())
}

/// The properties of a formula: parsed whole when `whole` (no literal),
/// its spans inside the source, its geometry finite and bounded in both
/// styles, every glyph's source inside the formula.
fn check_math(tex: &str, font: &noad::font::TtfMathFont, whole: bool) -> Result<(), TestCaseError> {
    use noad::layout::{layout, MathStyle};
    let list = noad::parse::parse(tex);
    if whole {
        let literals = list.literals();
        prop_assert!(literals.is_empty(), "literals {literals:?} in {tex:?}");
    }
    check_math_spans(&list, tex)?;
    // A glyph is at most a few ems; a formula cannot be wider or taller
    // than a few ems per byte of its source. A formula that defines a
    // macro can multiply its content up to noad's expansion cap (a
    // mutation can make a macro call itself), so it is held to finite
    // geometry alone.
    let bound = if tex.contains("\\newcommand") {
        f32::INFINITY
    } else {
        60.0 * (tex.len() as f32 + 4.0)
    };
    for style in [MathStyle::Display, MathStyle::Text] {
        let l = layout(tex, style, 20.0, font);
        for v in [l.width, l.ascent, l.descent] {
            prop_assert!(
                v.is_finite() && v >= 0.0 && v <= bound,
                "geometry {v} of {tex:?}"
            );
        }
        let sources = l
            .glyphs
            .iter()
            .map(|g| g.source.clone())
            .chain(l.literals.iter().map(|t| t.source.clone()));
        for source in sources {
            prop_assert!(
                source.start <= source.end
                    && source.end <= tex.len()
                    && tex.is_char_boundary(source.start)
                    && tex.is_char_boundary(source.end),
                "source {source:?} in {tex:?}"
            );
        }
    }
    Ok(())
}

/// The math fuzzer (Task 349): well-formed formulas from the vocabulary
/// noad knows, nested, against four properties: no panic, no literal,
/// finite and bounded geometry in both styles, every span inside the
/// source on a character boundary. The formula mutated keeps the first
/// and the last.
#[test]
#[ignore]
fn fuzz_math() {
    let font = noad::font::TtfMathFont::from_bytes(MATH_FONT).expect("the math font");
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(
        tex in math_formula(),
        kind in 0..5u8,
        at in any::<u16>(),
        ch in prop::sample::select(MATH_SPECIALS),
    )| {
        check_math(&tex, &font, true)?;
        check_math(&mutate_math(&tex, kind, at, ch), &font, false)?;
    });
}

/// The cells of the cells fuzzer: text, formulas, both, a display
/// formula, a right-to-left text with a formula.
const CELLS: &[&str] = &[
    "",
    "text",
    "a longer cell of text that wraps in a narrow column",
    "$x^2$",
    "$\\frac{a}{b}$",
    "$\\sum_{i=1}^{n} i$",
    "$\\int_0^1 f(x)\\,dx$",
    "t $x$ t",
    "see $\\alpha + \\beta$ here",
    "$$\\sum_{k=0}^\\infty \\frac{x^k}{k!}$$",
    "$\\left( \\frac{a}{b} \\right)^2$",
    "**bold** $y$",
    "$\\not$",
    "$x\\_1 \\%$",
    "مرحبا $x^2$ بالعالم",
    "$x$<br>more",
    "$x$<br><br>$y$",
    "t $\\frac{a}{b}$<br>a second line that wraps in a narrow column",
    "$x$<br>",
];
const MARKS: &[&str] = &["---", ":--", ":-:", "--:"];

/// The cells fuzzer (Task 355): random tables whose cells mix text and
/// formulas, laid out at random widths under random column marks,
/// against three properties: no panic, every formula's box inside one
/// row band of its table, and no formula past the table's outline or
/// across a column border, unless the formula is at its half-size floor.
#[test]
#[ignore]
fn fuzz_cells() {
    use oryx::doc::images::MediaCache;
    use oryx::layout::{layout, ViewConfig};
    use oryx::style::fonts::FontStore;
    use oryx::style::theme::Theme;
    // The closure of the runner is `Fn`: the font store lives in a cell.
    let fonts = std::cell::RefCell::new(FontStore::new());
    let theme = Theme::default_dark();
    let cfg = ViewConfig::default();
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(
        cols in 1..4usize,
        rows in 1..4usize,
        cells in prop::collection::vec(prop::sample::select(CELLS), 16),
        marks in prop::collection::vec(prop::sample::select(MARKS), 4),
        width in 200.0f32..1200.0,
    )| {
        let mut md = String::new();
        let line = |md: &mut String, r: usize| {
            md.push('|');
            for c in 0..cols {
                md.push(' ');
                md.push_str(cells[(r * cols + c) % cells.len()]);
                md.push_str(" |");
            }
            md.push('\n');
        };
        line(&mut md, 0);
        md.push('|');
        for c in 0..cols {
            md.push_str(marks[c % marks.len()]);
            md.push('|');
        }
        md.push('\n');
        for r in 1..=rows {
            line(&mut md, r);
        }
        let doc = markdown::parse(md.as_str());
        let mut media = MediaCache::offline(std::path::PathBuf::from("."));
        let l = layout(&doc, &theme, &mut fonts.borrow_mut(), &mut media, &cfg, width);
        let outline = l.rects.iter().find(|r| r.stroke > 0.0);
        let borders: Vec<f32> = l
            .rects
            .iter()
            .filter(|r| r.stroke == 0.0 && r.width <= 1.5 && r.height > 20.0)
            .map(|r| r.x)
            .collect();
        // The text of a cell is inside a row's band too: a line after a
        // formula and a break is below it, not over the next row.
        for r in &l.runs {
            prop_assert!(
                l.table_rows
                    .iter()
                    .any(|row| row.top - 0.01 <= r.y && r.y + DocY::from(r.size) <= row.bottom + 0.01),
                "a run at {} of size {} in a row of {:?}\n{md}",
                r.y,
                r.size,
                l.table_rows
            );
        }
        for g in &l.math_glyphs {
            prop_assert!(
                g.x.is_finite() && g.right.is_finite() && g.top.is_finite() && g.bottom.is_finite(),
                "finite\n{md}"
            );
            prop_assert!(
                l.table_rows
                    .iter()
                    .any(|r| r.top - 0.01 <= g.top && g.bottom <= r.bottom + 0.01),
                "glyph {:?} box [{}, {}] in a row of {:?}\n{md}",
                g.ch,
                g.top,
                g.bottom,
                l.table_rows
            );
            let formula_size = l
                .math_glyphs
                .iter()
                .filter(|h| h.right == g.right && h.top == g.top)
                .map(|h| h.size)
                .fold(0.0, f32::max);
            if formula_size <= 0.5 * cfg.body_size + 0.01 {
                continue;
            }
            if let Some(o) = outline {
                prop_assert!(
                    g.x >= o.x - 0.01 && g.right <= o.x + o.width + 0.01,
                    "inside the outline [{}, {}]: [{}, {}]\n{md}",
                    o.x,
                    o.x + o.width,
                    g.x,
                    g.right
                );
            }
            prop_assert!(
                borders.iter().all(|&b| b <= g.x + 0.01 || b >= g.right - 0.01),
                "across a border of {borders:?}: [{}, {}]\n{md}",
                g.x,
                g.right
            );
        }
    });
}

/// The lines the mermaid fuzzers draw from: the statements of a pie
/// and of its preamble, right and wrong, and the first lines of other
/// types. The first six open a pie.
const MERMAID_LINES: &[&str] = &[
    "pie",
    "pie showData",
    "pie title Time of a key press",
    "pie showData title <b>Bold</b> and plain",
    "  pie title Indented",
    "pie title <b>\u{5e9}\u{5dc}\u{5d5}\u{5dd}</b> \u{5e2}\u{5d5}\u{5dc}\u{5dd}, 12 <i>abc</i>",
    "title <u>\u{645}\u{631}\u{62d}\u{628}\u{627}</u> \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645} $$a \\neq b$$ #10;",
    "pie title <u>Tom \u{5d5} Jerry</u>, qamats \u{25cc}\u{5b8}",
    "title Year 1445 \u{647}\u{200d}",
    "\"kasra -\u{650}, fatha \u{25cc}\u{64e}\" : 4",
    "pie showData \"first\" : 3",
    "pie accTitle: on its line",
    "PIE",
    "pie:",
    "pie title",
    "title A second title",
    "title A title that is longer than the pie and its legend are wide, so that the drawing grows around it to hold it whole",
    "title Two lines<br>of a title<br/>and a third",
    "title",
    "showData",
    "\"Layout\" : 42",
    "\"Paint\" : 28.5",
    "\"A\":1",
    "\"A\" : 7",
    "'B' : 2",
    "'it\\'s' : 2",
    "\"two",
    "lines\" : 3",
    "\"<span style=\"color:hsl(120, 50%, 40%)\">a</span>\" : 2",
    "\"past\" : 99999999999999999999999999999999999999999999999999",
    "C : 3",
    "\"\" : 4",
    "\"zero\" : 0",
    "\"zero\" : 0.0",
    "\"small\" : 0.004",
    "\"below\" : -1",
    "\"large\" : 1e308",
    "\"past\" : 1e309",
    "\"nan\" : NaN",
    "\"inf\" : inf",
    "\"tiny\" : 1e-320",
    "\"hex\" : 0x10",
    "\"grouped\" : 1_000",
    "\"signed\" : +3",
    "\"dot\" : .5",
    "\"dots\" : 1.2.3",
    "\"no value\" :",
    ": 5",
    "\"two\" : 1 : 2",
    "\"open : 3",
    "\"<b>Bold</b> and <i>slanted</i>\" : 6",
    "\"line<br/>two<br>three\" : 7",
    "\"A label of the legend that is wider than the pie itself, with <b>bold words</b> and <i>slanted ones</i> in it\" : 12",
    "\"1<br>2<br>3<br>4<br>5<br>6<br>7<br>8<br>9<br>10<br>11<br>12<br>13<br>14<br>15<br>16<br>17<br>18<br>19<br>20<br>21<br>22<br>23<br>24\" : 3",
    "\"a\\nb\" : 8",
    "\"#quot;q#quot; #9829; #amp; #x41; #nope;\" : 9",
    "\"<span style='color:#f00'>red</span> <span style=\\\"color: rgb(0, 0, 255)\\\">blue</span>\" : 3",
    "\"<u>under</u> <a href='x'>link</a> <b>open\" : 2",
    "\"`**strong** *slanted* text`\" : 2",
    "\"$$x^2$$\" : 1",
    "\"\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}\" : 5",
    "\"\u{5e9}\u{5dc}\u{5d5}\u{5dd} <b>\u{5e2}\u{5d5}\u{5dc}\u{5dd}</b>\" : 5",
    "\"\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{30e9}\u{30d9}\u{30eb}\" : 5",
    "\"e\u{301} \u{1f44d}\u{1f3fd} a\u{200d}b\" : 4",
    "%% a comment",
    "\"100%% sure\" : 1 %% after",
    "%%{init: {'theme': 'dark', 'themeVariables': {'pie1': '#ff0000'}}}%%",
    "%%{init: {'pie': {'textPosition': 0.5}}}%%",
    "%%{init: {\"pie\": {\"donutHole\": 0.4, \"legendPosition\": \"bottom\"}}}%%",
    "%%{init: {'pie': {'textPosition': -3, 'donutHole': 9}}}%%",
    "%%{init: {'pie': {'textPosition': NaN, 'donutHole': inf}}}%%",
    "%%{init: {'pie': {'legendPosition': 'left'}}}%%",
    "%%{init: {'pie': {'legendPosition': 'center', 'donutHole': 0.9}}}%%",
    "%%{init: {'pie': {'highlightSlice': 'A', 'textPosition': 1}}}%%",
    "%%{init: {'themeVariables': {'pie1': 'green', 'pie2': 'transparent', 'pie3': 'none', 'pieSectionTextColor': '#fff'}}}%%",
    "%%{init: {'themeVariables': {'pieStrokeColor': 'rgb(1 2 3 / 50%)', 'pieTitleTextColor': 'red'}}}%%",
    "%%{init: {'pie': {'legendPosition': 'top'",
    "%%{init: {{{{{{{{{{{{{{{{{{{{'a': 1}}}}}}}}}}}}}}}}}}}}%%",
    "%%{",
    "}%%",
    "---",
    "config:",
    "  pie:",
    "    textPosition: 0.2",
    "    donutHole: 0.5",
    "    legendPosition: top",
    "title: From the front matter",
    "accTitle: A title for readers",
    "accDescr: A description",
    "accDescr {",
    "accDescr { one } two",
    "accTitle A title",
    "}",
    "",
    "flowchart TD",
    "sequenceDiagram",
    "A --> B",
    "\u{feff}pie",
];

/// The lines of a flowchart, good and bad: each bracket, each link, the
/// groups, the styles, the texts that are hard to measure.
const FLOW_LINES: &[&str] = &[
    "flowchart TD",
    "flowchart LR",
    "graph BT",
    "graph RL;",
    "flowchart-elk TB",
    "flowchart LR\nA --> B",
    "A",
    "A --> B",
    "A --> B --> C --> A",
    "A --> A",
    "B ==> D",
    "C -.-> D",
    "A --- C",
    "A ~~~ D",
    "D --o A",
    "B x--x C",
    "A <--> D",
    "A ------> F",
    "A & B & C --> D & E & F",
    "A -->|yes| B",
    "B -- no --> E",
    "C == a longer text on a line that is cut ==> E",
    "D -. \"<b>dotted</b>\" .-> F",
    "E -->|\"1<br>2<br>3\"| F",
    "A e1@--> C",
    "e1@{ animate: true, curve: linear }",
    "B[Box]",
    "C(Rounded)",
    "D([Stadium])",
    "E[[Subroutine]]",
    "F[(Database)]",
    "A((Circle))",
    "B(((Double circle)))",
    "C{Is it so?}",
    "D{{Hexagon}}",
    "E(-Ellipse-)",
    "F>Odd]",
    "A[/Lean right/]",
    "B[\\Lean left\\]",
    "C[/Trapezoid\\]",
    "D[\\Inverted/]",
    "E@{ shape: diam, label: \"By name\" }",
    "F@{ shape: manual-file }",
    "A[\"A label of several words that goes on for quite a while in a box\"]",
    "B[\"Averyveryveryveryverylongwordwithnoplacetocutitinthemiddleofit\"]",
    "C{\"1<br>2<br>3<br>4<br>5<br>6<br>7<br>8<br>9\"}",
    "D((\"`**strong** *slanted*\nand a second line`\"))",
    "E[\"\"]",
    "F[\" \"]",
    "A[\"#quot;q#quot; #9829; #amp; <u>under</u> fa:fa-car $$x^2$$\"]",
    "B[\"<span style='color:#f00'>red</span> text\"]",
    "C([\"\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645} Oryx 42 \u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}\"])",
    "D[\"\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{30e9}\u{30d9}\u{30eb}\u{306f}\u{9577}\u{3044}\u{306e}\u{3067}\u{5207}\u{308a}\u{307e}\u{3059}\"]",
    "E{{\"e\u{301} \u{1f44d}\u{1f3fd} a\u{200d}b\"}}",
    "subgraph one\nA --> B\nend",
    "subgraph two [A group of two]\ndirection LR\nC --> D\nend",
    "subgraph out\nsubgraph in [\"<b>Inner</b>\"]\nE\nend\nF\nend",
    "subgraph empty\nend",
    "one --> two",
    "two --> A",
    "empty --> out",
    "subgraph",
    "subgraph open",
    "end",
    "direction RL",
    "classDef hot fill:#f96,stroke:#333,stroke-width:4px,color:#fff",
    "classDef default fill:none,stroke-dasharray:5 5",
    "classDef wide stroke-width:1e9px,stroke:,fill:nocolor,opacity:-4",
    "class A,B hot",
    "class one,C wide;",
    "A:::hot --> B",
    "style A fill:#300,stroke:transparent",
    "style two fill:#111,stroke-width:20px",
    "style B font-weight:bold,font-style:italic,text-decoration:underline",
    "linkStyle default stroke:red",
    "linkStyle 0 stroke-width:12px,stroke-dasharray:0 0",
    "linkStyle 0,1 interpolate basis stroke:#123",
    "click A \"https://example.org\" \"A tip\"",
    "click B call back(1; 2)",
    "%% a comment",
    "%%{init: {'flowchart': {'curve': 'basis'}}}%%",
    "%%{init: {'flowchart': {'curve': 'linear', 'rankSpacing': 0}}}%%",
    "%%{init: {'flowchart': {'curve': 'step', 'nodeSpacing': 2000, 'wrappingWidth': 0.001}}}%%",
    "%%{init: {'flowchart': {'minNodeWidth': 900, 'inheritDir': true, 'nodeSpacing': -1}}}%%",
    "accTitle: A title for readers",
    "accDescr { one }",
    "---\ntitle: A title\n---",
    "",
    "pie",
    "\"A\" : 1",
];

/// The characters a mutated line of a mermaid source takes: the marks
/// of the grammar and of a label's markup.
const MERMAID_MARKS: &[char] = &[
    '"', '\'', ':', '%', '{', '}', '<', '>', '/', '#', ';', '&', '`', '*', '$', '\\', '-', '.',
    ' ', '\t', '\r', '0', '9', 'e', 'b', 'r', 'n',
];

/// One line of a mermaid source: a line of a list as it is,
/// with marks added at a random place, or cut at one, and lines of
/// marks alone. With `wide`, any character can be added too.
fn mermaid_line(lines: &'static [&'static str], wide: bool) -> impl Strategy<Value = String> {
    let marks = prop::collection::vec(prop::sample::select(MERMAID_MARKS), 0..4)
        .prop_map(|marks| marks.into_iter().collect::<String>());
    let more = if wide {
        prop_oneof![
            marks,
            prop::collection::vec(any::<char>(), 0..3)
                .prop_map(|chars| chars.into_iter().collect::<String>()),
        ]
        .boxed()
    } else {
        marks.boxed()
    };
    let place = |line: &str, at: u16| {
        let mut at = usize::from(at) % (line.len() + 1);
        while !line.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    prop_oneof![
        6 => prop::sample::select(lines).prop_map(str::to_string),
        3 => (prop::sample::select(lines), any::<u16>(), more).prop_map(
            move |(line, at, more)| {
                let at = place(line, at);
                format!("{}{more}{}", &line[..at], &line[at..])
            }
        ),
        1 => (prop::sample::select(lines), any::<u16>())
            .prop_map(move |(line, at)| line[..place(line, at)].to_string()),
        1 => prop::collection::vec(prop::sample::select(MERMAID_MARKS), 0..24)
            .prop_map(|marks| marks.into_iter().collect::<String>()),
    ]
}

/// The lines of a list that a diagram reads with no fault, asked of the
/// crate: a source made of them gives a drawing. A source with one of
/// the lines has `first` before it and `last` after it.
fn sound_lines(lines: &[&'static str], first: &str, last: &str) -> Vec<&'static str> {
    let measure = CountMeasure {
        wild: None,
        tall: false,
        calls: std::cell::Cell::new(0),
    };
    lines
        .iter()
        .copied()
        .filter(|line| {
            let source = format!("{first}\n{line}\n{last}\n");
            oryx_mermaid::draw(&source, &measure, &oryx_mermaid::Limits::default()).is_ok()
        })
        .collect()
}

/// A mermaid source, a pie or a flowchart. Half read, with one line of
/// any kind in one of three: a wrong line refuses a whole diagram, and a
/// source of lines of any kind seldom has a slice. The lines end as a
/// file of Linux, of Windows or of an old Mac ends them.
fn mermaid_source(wide: bool) -> impl Strategy<Value = String> {
    prop_oneof![
        source_of(MERMAID_LINES, 6, ("pie", "\"k\" : 1"), wide),
        source_of(FLOW_LINES, 6, ("flowchart TD", "k --> l"), wide),
    ]
}

/// A source of the lines of a list, whose first `heads` can start it.
fn source_of(
    list: &'static [&'static str],
    heads: usize,
    (first, last): (&str, &str),
    wide: bool,
) -> impl Strategy<Value = String> {
    let read = (
        prop::collection::vec(prop::sample::select(sound_lines(list, first, last)), 0..14),
        prop::option::weighted(0.33, (mermaid_line(list, wide), any::<u16>())),
    )
        .prop_map(|(lines, odd)| {
            let mut lines: Vec<String> = lines.into_iter().map(str::to_string).collect();
            if let Some((line, at)) = odd {
                lines.insert(usize::from(at) % (lines.len() + 1), line);
            }
            lines
        });
    let lines = prop_oneof![read, prop::collection::vec(mermaid_line(list, wide), 0..14)];
    (0..=heads, lines, 0..4u8).prop_map(move |(head, mut lines, ends)| {
        if head < heads {
            lines.insert(0, list[head].to_string());
        }
        let end = match ends {
            0 | 1 => "\n",
            2 => "\r\n",
            _ => "\r",
        };
        lines.join(end) + end
    })
}

/// A measurer by the count of characters, which counts its calls. With
/// a seed it answers what no font does for some texts: a width that is
/// not a number, is not finite, is negative or is very large. A tall
/// one answers a text three times its size high, as the face of a
/// script with tall marks does.
struct CountMeasure {
    wild: Option<u64>,
    tall: bool,
    calls: std::cell::Cell<usize>,
}

impl oryx_mermaid::Measure for CountMeasure {
    fn text(&self, text: &str, size: f32, weight: u16, _italic: bool) -> oryx_mermaid::Extent {
        self.calls.set(self.calls.get() + 1);
        let width = text.chars().count() as f32 * size * if weight == 700 { 0.55 } else { 0.5 };
        let (ascent, descent) = if self.tall { (2.0, 1.0) } else { (0.8, 0.2) };
        let plain = oryx_mermaid::Extent {
            width,
            ascent: size * ascent,
            descent: size * descent,
        };
        let Some(seed) = self.wild else {
            return plain;
        };
        match (text.len() as u64).wrapping_add(seed) % 8 {
            0 => oryx_mermaid::Extent {
                width: f32::NAN,
                ..plain
            },
            1 => oryx_mermaid::Extent {
                width: f32::INFINITY,
                ascent: f32::NEG_INFINITY,
                descent: f32::NAN,
            },
            2 => oryx_mermaid::Extent {
                width: -width,
                ascent: -size,
                descent: -size,
            },
            3 => oryx_mermaid::Extent {
                width: 1.0e30,
                ascent: 1.0e30,
                descent: 1.0e30,
            },
            4 => oryx_mermaid::Extent {
                width: 99_000.0,
                ..plain
            },
            _ => plain,
        }
    }
}

/// The properties of `oryx-mermaid` on one source.
fn check_mermaid(
    source: &str,
    limits: &oryx_mermaid::Limits,
    wild: Option<u64>,
    tall: bool,
) -> Result<(), TestCaseError> {
    use oryx_mermaid::{Error, Limit, Measure, Outline, Seg, Shape};
    let measure = CountMeasure {
        wild,
        tall,
        calls: std::cell::Cell::new(0),
    };
    let first = oryx_mermaid::draw(source, &measure, limits);
    let calls = measure.calls.get();
    // A text is measured a few times, and a source has no more texts
    // than characters.
    prop_assert!(
        calls <= 64 * (source.len() + 16),
        "{calls} measures for {source:?}"
    );
    let again =
        oryx_mermaid::parse(source, limits).and_then(|parsed| parsed.draw(&measure, limits));
    prop_assert_eq!(&first, &again, "two answers for {:?}", source);

    let drawing = match first {
        Ok(drawing) => drawing,
        Err(Error::Syntax { line, .. }) => {
            prop_assert!(
                line >= 1 && line <= source.split(['\n', '\r']).count(),
                "line {line} of {source:?}"
            );
            return Ok(());
        }
        Err(Error::Limit(Limit::Source { .. })) => {
            prop_assert!(source.len() > limits.source, "{source:?}");
            return Ok(());
        }
        Err(Error::UnknownType(word)) => {
            prop_assert!(word.chars().count() <= 40, "{word:?}");
            return Ok(());
        }
        Err(_) => return Ok(()),
    };

    prop_assert!(source.len() <= limits.source, "{source:?}");
    prop_assert!(drawing.shapes.len() <= limits.shapes, "{source:?}");
    for side in [drawing.width, drawing.height] {
        prop_assert!(
            side.is_finite() && side > 0.0 && side <= 100_000.0,
            "a side of {side} for {source:?}"
        );
    }
    let parts = drawing.kind.parts();
    let real = |v: f32| v.is_finite() && v.abs() <= 1_000_000.0;
    // With a measurer that answers as a font does, each shape is inside
    // the drawing: a figure by the points of its outline, a label by
    // the corners of its box, which its width, its ascent, its descent
    // and its turn give.
    let inside = |x: f32, y: f32| {
        wild.is_some()
            || ((-0.01..=drawing.width + 0.01).contains(&x)
                && (-0.01..=drawing.height + 0.01).contains(&y))
    };
    for shape in &drawing.shapes {
        match shape {
            Shape::Label(label) => {
                prop_assert!(parts[usize::from(label.ink.part)].text);
                prop_assert!(
                    !label.text.is_empty() && !label.text.contains(['\n', '\r']),
                    "the label {:?} of {source:?}",
                    label.text
                );
                prop_assert!(
                    [label.x, label.y, label.width, label.size, label.turn]
                        .into_iter()
                        .all(real)
                        && label.size > 0.0
                        && label.width >= 0.0,
                    "{label:?} of {source:?}"
                );
                let extent = measure.text(&label.text, label.size, label.weight, label.italic);
                let (sin, cos) = label.turn.to_radians().sin_cos();
                for (across, down) in [
                    (0.0, -extent.ascent),
                    (label.width, -extent.ascent),
                    (label.width, extent.descent),
                    (0.0, extent.descent),
                ] {
                    prop_assert!(
                        inside(
                            label.x + across * cos - down * sin,
                            label.y + across * sin + down * cos
                        ),
                        "{label:?} is outside {} by {} for {source:?}",
                        drawing.width,
                        drawing.height
                    );
                }
            }
            Shape::Figure(figure) => {
                if let Some(ink) = figure.fill {
                    prop_assert!(parts[usize::from(ink.part)].fill);
                }
                if let Some(line) = figure.line {
                    prop_assert!(parts[usize::from(line.ink.part)].line);
                    prop_assert!(real(line.width) && line.width >= 0.0, "{line:?}");
                }
                let points: Vec<(f32, f32)> = match &figure.outline {
                    &Outline::Rect {
                        x,
                        y,
                        width,
                        height,
                        radius,
                    } => {
                        prop_assert!(real(radius) && width >= 0.0 && height >= 0.0);
                        vec![(x, y), (x + width, y + height)]
                    }
                    &Outline::Ellipse { cx, cy, rx, ry } => {
                        prop_assert!(rx >= 0.0 && ry >= 0.0);
                        vec![(cx - rx, cy - ry), (cx + rx, cy + ry)]
                    }
                    Outline::Path(segs) => {
                        prop_assert!(
                            matches!(segs.first(), Some(Seg::Move { .. })),
                            "a path with no first move for {source:?}"
                        );
                        segs.iter()
                            .flat_map(|seg| match *seg {
                                Seg::Move { x, y } | Seg::Line { x, y } => vec![(x, y)],
                                Seg::Cubic {
                                    x1,
                                    y1,
                                    x2,
                                    y2,
                                    x,
                                    y,
                                } => {
                                    // The control points are numbers a
                                    // host can place, and the end is in
                                    // the drawing.
                                    if [x1, y1, x2, y2].into_iter().all(real) {
                                        vec![(x, y)]
                                    } else {
                                        vec![(f32::NAN, f32::NAN)]
                                    }
                                }
                                Seg::Close => Vec::new(),
                            })
                            .collect()
                    }
                };
                for (x, y) in points {
                    prop_assert!(
                        real(x) && real(y) && inside(x, y),
                        "a point at {x}, {y} is outside {} by {} for {source:?}",
                        drawing.width,
                        drawing.height
                    );
                }
            }
        }
    }
    Ok(())
}

/// The fuzzer of `oryx-mermaid` (Task 593): sources made of the lines
/// of a pie and of a flowchart, whole, cut and mixed with any
/// character, under limits and measurers drawn at random, one of tall
/// text among them. No source stops the crate. A drawing has sides and
/// numbers a host can place, inks that name a part, no more shapes than
/// its limit and, with a measurer that answers as a font does, each
/// shape inside it. A fault names a line of the source, a source has
/// one answer, and the measurer is asked a bounded number of times.
#[test]
#[ignore]
fn fuzz_mermaid() {
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    // The macro takes its count of cases from `PROPTEST_CASES` over a
    // count written here, so the count is multiplied by rounds: the
    // crate answers in microseconds.
    for _ in 0..200 {
        proptest!(config, |(
            source in mermaid_source(true),
            bound in 0..8u8,
            wild in prop::option::weighted(0.3, any::<u64>()),
            tall in any::<bool>(),
        )| {
            let limits = match bound {
                0 => oryx_mermaid::Limits { source: 64, ..Default::default() },
                1 => oryx_mermaid::Limits { nodes: 3, ..Default::default() },
                2 => oryx_mermaid::Limits { shapes: 12, ..Default::default() },
                3 => oryx_mermaid::Limits { source: 0, nodes: 0, lines: 0, depth: 0, shapes: 0 },
                _ => oryx_mermaid::Limits::default(),
            };
            check_mermaid(&source, &limits, wild, tall)?;
        });
    }
}

/// The pieces that a long mermaid source repeats: the marks of a
/// preamble.
const MERMAID_LONG: &[&str] = &[
    "%%{",
    "%%{init: {",
    "%%{a ",
    "}%%",
    "{a:",
    "a:1,",
    "\"k\":{",
    "'k': 'v', ",
    "k",
    "---\n",
    "k:\n",
    " a: 1\n",
    "  a:\n",
    "accDescr {\n",
    "accTitle: t\n",
    "%% c\n",
    "# c\n",
    "}\n",
    "\n",
];

/// The pieces that a long label or a long title repeats: the marks of
/// a tag, of a code, of a line break and of a markdown text. None is a
/// double quote, which ends a label.
const MERMAID_LABEL: &[&str] = &[
    "<a",
    "<a ",
    "<a '",
    "<b>",
    "</i>",
    "<b>a</b>b",
    "<b>\u{5e9}</b>\u{5e2} ",
    "#10;",
    "<span style='",
    "#",
    "#quot;",
    "<br>",
    "a\\n",
    "$$",
    "`",
    "**a",
    ">",
    "a",
];

/// A frame of a long mermaid source: what it opens with, the pieces of
/// its first run, what is between its two runs, the pieces of its
/// second run, and what it ends with.
type MermaidFrame = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static [&'static str],
    &'static str,
);

/// The frames of a long mermaid source: none, a pie, a directive and a
/// front matter whose key is the first run over the values of the
/// second, a config, a description, a title and a label.
const MERMAID_FRAMES: &[MermaidFrame] = &[
    ("", MERMAID_LONG, "", MERMAID_LONG, ""),
    ("pie\n", MERMAID_LONG, "\n", MERMAID_LONG, "\n\"a\" : 1\n"),
    (
        "%%{init: {\"",
        &["k", "a ", "%%{"],
        "\": {",
        &["a:1,", "'k': 'v', ", "{a:"],
        "}}}%%\npie\n\"a\" : 1\n",
    ),
    (
        "---\n",
        &["k", "a "],
        ":\n",
        &[" a: 1\n", "  a:\n", " a: {b: 1}\n"],
        "\n---\npie\n\"a\" : 1\n",
    ),
    (
        "---\nconfig:\n",
        MERMAID_LONG,
        "\n",
        MERMAID_LONG,
        "\n---\npie\n\"a\" : 1\n",
    ),
    (
        "pie\naccDescr {",
        MERMAID_LONG,
        "",
        MERMAID_LONG,
        "}\n\"a\" : 1\n",
    ),
    (
        "pie title ",
        MERMAID_LABEL,
        "",
        MERMAID_LABEL,
        "\n\"a\" : 1\n",
    ),
    (
        "pie showData\n\"",
        MERMAID_LABEL,
        "",
        MERMAID_LABEL,
        "\" : 1\n",
    ),
];

/// The longest time the crate may take for one source of
/// `fuzz_mermaid_long`. A source of 128 KB is answered in 30 ms in the
/// debug build, and the faults this fuzzer looks for took seconds.
const MERMAID_LONG_MOST: std::time::Duration = std::time::Duration::from_secs(2);

/// A long mermaid source: a frame and its two runs of one piece, each
/// of up to 64 KB, and long in one case of two.
fn mermaid_long() -> impl Strategy<Value = String> {
    let run = |pieces: &'static [&'static str]| {
        (
            prop::sample::select(pieces),
            prop_oneof![0..2_000usize, 2_000..64_000usize],
        )
            .prop_map(|(piece, count)| piece.repeat(count.min(64 * 1024 / piece.len())))
    };
    prop::sample::select(MERMAID_FRAMES).prop_flat_map(
        move |(open, first, middle, second, close)| {
            (run(first), run(second))
                .prop_map(move |(first, second)| format!("{open}{first}{middle}{second}{close}"))
        },
    )
}

/// The fuzzer of `oryx-mermaid` on long sources (Task 595): the
/// properties of `fuzz_mermaid` on sources of up to 128 KB made of one
/// or two pieces repeated, and an answer in a time that does not grow
/// with the square of the source. A directive whose long key was
/// copied for each value under it took 1 GB and half a second for
/// 131 KB, and a label of `<a` took 22 seconds.
#[test]
#[ignore]
fn fuzz_mermaid_long() {
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(
        source in mermaid_long(),
        wild in prop::option::weighted(0.3, any::<u64>()),
        tall in any::<bool>(),
    )| {
        let start = std::time::Instant::now();
        check_mermaid(&source, &oryx_mermaid::Limits::default(), wild, tall)?;
        let took = start.elapsed();
        prop_assert!(
            took < MERMAID_LONG_MOST,
            "a source of {} bytes took {took:?}, the limit is {MERMAID_LONG_MOST:?}: it opens with {:?}",
            source.len(),
            source.chars().take(48).collect::<String>()
        );
    });
}

/// The fuzzer of a diagram in Oryx (Task 593): the sources of
/// `fuzz_mermaid`, without the characters drawn at random, through the
/// layout with Oryx's fonts and, for one case in eight each, the
/// painter and the sample PDF. The text size, the zoom, the screen and
/// the theme are any a user can have, a poor theme too. No source makes
/// `oryx-mermaid` or the shaper stop under the layout, a diagram fits
/// its column with labels a page can place, and the painter and the PDF
/// writer draw it, the painter alike at two places of the page. The
/// shapes no source gives yet are those of `fuzz_drawing`, beside the
/// PDF writer.
#[test]
#[ignore]
fn fuzz_diagram() {
    use oryx::export::pdf::diagram::sample;
    use oryx::export::ExportSettings;
    use oryx::layout::diagram::{layout, Refused};
    use oryx::layout::ViewConfig;
    use oryx::paint::diagram::paint;
    use oryx::style::diagram::Table;
    use oryx::style::fonts::FontStore;
    use oryx::style::theme::{self, Rgba, Theme};

    let fonts = std::cell::RefCell::new(FontStore::new());
    let settings = ExportSettings::default();
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    let roles = prop::collection::vec((0..theme::ROLES.len(), any::<[u8; 4]>()), 0..6);
    // Eight rounds of the run's count of cases, as in `fuzz_mermaid`:
    // a source takes a few milliseconds.
    for _ in 0..8 {
        proptest!(config, |(
            source in mermaid_source(false),
            avail in prop::sample::select(&[4_000.0f32, 300.0, 0.0][..]),
            look in 0..8u8,
            body_size in prop::sample::select(&[8.0f32, 11.0, 16.0, 18.0, 22.0, 32.0][..]),
            tenths in 5..=30u8,
            screen in prop::sample::select(&[1.0f32, 1.25, 1.5, 2.0][..]),
            roles in roles.clone(),
            corner in (0..40u8, 0..40u8),
        )| {
            let mut fonts = fonts.borrow_mut();
            let cfg = ViewConfig {
                body_size,
                zoom: f32::from(tenths) / 10.0 * screen,
                ..ViewConfig::default()
            };
            let mut theme = Theme::default_dark();
            for (role, [r, g, b, a]) in roles {
                *theme::role_mut(&mut theme, role) = Rgba { r, g, b, a };
            }
            let themes = [("any".to_string(), theme.clone())];
            let diagram = match layout(&mut fonts, &cfg, &source, avail) {
                Ok(diagram) => diagram,
                Err(Refused::Fault) => {
                    prop_assert!(false, "a fault under the layout of {:?}", source);
                    unreachable!()
                }
                Err(Refused::Source(_)) => return Ok(()),
            };
            prop_assert!(diagram.scale.is_finite() && diagram.scale > 0.0, "{:?}", source);
            prop_assert!(
                diagram.width > 0.0 && diagram.height > 0.0,
                "{} by {} for {:?}", diagram.width, diagram.height, source
            );
            prop_assert!(
                diagram.width <= avail.max(1.0) + 0.01,
                "{} wide in {avail} for {:?}", diagram.width, source
            );
            for label in diagram.labels() {
                prop_assert!(
                    [label.x, label.baseline, label.width, label.size, label.ascent, label.descent, label.turn]
                        .into_iter()
                        .all(f32::is_finite)
                        && label.size > 0.0,
                    "{label:?} of {:?}", source
                );
            }
            let palette = Table::shipped().palette(diagram.kind, &theme, theme.surface.background);
            // A diagram at its size, up to a picture of 2,000 by 2,000.
            let (width, height) = (diagram.width.ceil(), diagram.height.ceil());
            if look == 0 && width * height <= 4_000_000.0 {
                let (dx, dy) = (usize::from(corner.0), usize::from(corner.1));
                let mut picture = |dx: usize, dy: usize| {
                    let (width, height) = (width as u32 + dx as u32, height as u32 + dy as u32);
                    let mut pixmap = tiny_skia::Pixmap::new(width, height)
                        .expect("a pixmap of the diagram's size");
                    let (x, y) = (dx as f32, dy as f32);
                    paint(&mut pixmap, &mut fonts, &cfg.measures, &diagram, &palette, x, y);
                    pixmap
                };
                let (one, other) = (picture(0, 0), picture(dx, dy));
                let inked = one.pixels().iter().filter(|pixel| pixel.alpha() > 0).count();
                prop_assert!(
                    inked > 0 || diagram.scale < 0.05,
                    "nothing is painted of {:?}", source
                );
                // The same pixels from another corner. A curve can
                // differ in a few of them, by the last digit of its
                // points. A straight side halfway between two samples of
                // the rasterizer is on one or on the other by that digit
                // too: a quarter of the coverage, along the whole side.
                let step = 64 + 8;
                let (wide, moved) = (one.width() as usize, other.width() as usize);
                let mut differ = 0;
                for (row, pixels) in one.pixels().chunks(wide).enumerate() {
                    let from = (row + dy) * moved + dx;
                    for (a, b) in pixels.iter().zip(&other.pixels()[from..from + wide]) {
                        let far = [
                            a.red().abs_diff(b.red()),
                            a.green().abs_diff(b.green()),
                            a.blue().abs_diff(b.blue()),
                            a.alpha().abs_diff(b.alpha()),
                        ];
                        differ += usize::from(far.iter().any(|far| *far > step));
                    }
                }
                let most = 20.0 * diagram.scale.max(1.0);
                prop_assert!(differ as f32 <= most, "{differ} pixels differ at {corner:?} for {source:?}");
            }
            if look == 1 {
                let sources = [("fuzz".to_string(), source.clone())];
                match sample(&sources, Table::shipped(), &themes, &settings, &mut fonts) {
                    Ok(bytes) => {
                        let pdf = lopdf::Document::load_mem(&bytes).expect("the PDF reads");
                        let page = *pdf.get_pages().values().next().expect("a page");
                        let content = pdf.get_page_content(page);
                        let ops = lopdf::content::Content::decode(&content).expect("its operators");
                        let count = |name: &str| {
                            ops.operations.iter().filter(|op| op.operator == name).count()
                        };
                        prop_assert_eq!(count("q"), count("Q"), "{:?}", source);
                        // A pie has a path for each slice, and the
                        // labels that are drawn and the caption are
                        // text, or a picture for an emoji of a font of
                        // pictures. A label of no opacity is not drawn.
                        let labels = diagram
                            .labels()
                            .filter(|label| palette.text(label.ink, label.over).is_some())
                            .count();
                        prop_assert!(count("f") + count("S") + count("B") > 1, "{:?}", source);
                        prop_assert!(count("BT") + count("Do") > labels, "{:?}", source);
                    }
                    Err(refused) => prop_assert!(
                        !refused.contains("could not be drawn"),
                        "{refused} for {:?}", source
                    ),
                }
            }
        });
    }
}
