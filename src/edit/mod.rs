//! Edit mode: the door in and out, and the Escape ladder.
//!
//! Reading and editing are two surfaces and one is on screen at a time.
//! Reading draws the rendered page; editing draws the file's own bytes
//! as source lines and hands the caret every bare key. The transitions
//! are pure functions so the tables are testable on their own; `App`
//! owns the wiring.

pub mod attach;
pub mod autosave;
pub mod caret;
pub mod focus;
pub mod manners;
pub mod splice;
pub mod undo;

use crate::doc::load::{self, FileKind};
use crate::doc::model::{BlockKind, Document};
use crate::style::highlight::SyntaxRole;

/// The app-wide mode. Reading is the default; editing is entered
/// through Ctrl+E and left through Escape or Ctrl+E again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Read,
    Edit,
}

/// Why the door stays shut. A book's bytes live inside a zip and a
/// lossy read can never promise byte fidelity back to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Book,
    Lossy,
}

impl Refusal {
    /// The corner-notice line shown for the refusal.
    pub fn message(self) -> &'static str {
        match self {
            Refusal::Book => "Books cannot be edited",
            Refusal::Lossy => "This file did not decode cleanly and cannot be edited",
        }
    }
}

/// Answers Ctrl+E: the flipped mode, or the refusal the notice shows.
/// Leaving edit mode never refuses.
pub fn toggle(mode: Mode, kind: FileKind, lossy: bool) -> Result<Mode, Refusal> {
    if mode == Mode::Edit {
        return Ok(Mode::Read);
    }
    match kind {
        // Undisplayable never becomes a document; the arm keeps the
        // match total.
        FileKind::Epub
        | FileKind::Fb2
        | FileKind::Kindle
        | FileKind::Comic
        | FileKind::Undisplayable => Err(Refusal::Book),
        _ if lossy => Err(Refusal::Lossy),
        FileKind::Markdown | FileKind::Code(_) | FileKind::Text | FileKind::Unknown => {
            Ok(Mode::Edit)
        }
    }
}

/// Whether a file just read opens in the editor instead of on the page:
/// it has nothing to read, empty or whitespace only, and the door would
/// open on it.
pub fn opens_in_editor(kind: FileKind, lossy: bool, text: &str) -> bool {
    text.trim().is_empty() && toggle(Mode::Read, kind, lossy) == Ok(Mode::Edit)
}

/// The document the editor works on, or None when the kind already
/// shows its own bytes. A code or text file reads and edits the same
/// characters, so nothing is swapped; markdown renders to something
/// other than its source, so editing it means opening the file's own
/// lines, colored by the markdown grammar.
pub fn source_document(kind: FileKind, text: &str) -> Option<Document> {
    match kind {
        FileKind::Markdown => Some(load::code_document(Some("md"), text)),
        _ => None,
    }
}

/// The document reading shows for these bytes: the inverse of
/// `source_document`, and the same table `load::open` uses once the
/// bytes are in hand.
pub fn rendered_document(kind: FileKind, text: &str) -> Document {
    match kind {
        FileKind::Markdown => crate::doc::markdown::parse(text),
        FileKind::Code(token) => load::code_document(Some(token), text),
        FileKind::Text => load::text_document(text),
        _ => load::code_document(None, text),
    }
}

/// Re-derives the document after a ledger edit: the current text
/// reparsed by its kind, with every computed highlight carried over so
/// no row flashes plain while the worker re-runs. The touched rows wear
/// their old colors as far as they still cover the row, and the rest of
/// the row reads plain until the worker corrects it: the engine draws
/// only spanned bytes, so carried spans must tile a row to its end or
/// its tail would vanish. Rows past the colored prefix stay absent, as
/// `splice_document` leaves them, the touched rows among them. A block
/// with no grammar, a plain file among them, carries no colors and
/// comes back fresh. `old_touched` and `new_touched` are the edit's line
/// ranges before and after.
pub fn reparse(
    kind: FileKind,
    current: &str,
    old: &Document,
    old_touched: std::ops::Range<usize>,
    new_touched: std::ops::Range<usize>,
) -> Document {
    let mut new = match kind {
        FileKind::Code(token) => load::code_document(Some(token), current),
        // Editing a markdown file edits its source, so a keystroke
        // re-derives the same source view the door opened, colors and
        // all. `source_document` names that shape.
        FileKind::Markdown => load::code_document(Some("md"), current),
        // A path that names no language: the open read the text for
        // one (a shebang, a modeline), and the document keeps it
        // through its edits.
        FileKind::Unknown => {
            let language = match old.blocks.first().map(|b| &b.kind) {
                Some(BlockKind::CodeBlock { language, .. }) => language.as_deref(),
                _ => None,
            };
            load::code_document(language, current)
        }
        _ => load::text_document(current),
    };
    let grammar = matches!(
        new.blocks.first().map(|b| &b.kind),
        Some(BlockKind::CodeBlock {
            language: Some(_),
            ..
        })
    );
    if new.plain_file || !grammar {
        return new;
    }
    let empty = Vec::new();
    let (old_high, old_exact) = match old.blocks.first().map(|b| &b.kind) {
        Some(BlockKind::CodeBlock {
            highlights, exact, ..
        }) => (highlights, *exact),
        _ => (&empty, 0),
    };
    if let Some(BlockKind::CodeBlock {
        highlights,
        lines,
        exact,
        ..
    }) = new.blocks.first_mut().map(|b| &mut b.kind)
    {
        let mut carried = if old_touched.start >= old_high.len() {
            old_high.to_vec()
        } else {
            let mut carried = old_high[..old_touched.start].to_vec();
            for i in 0..new_touched.len() {
                let mut spans = old_high
                    .get(old_touched.start + i)
                    .filter(|_| old_touched.start + i < old_touched.end)
                    .cloned()
                    .unwrap_or_default();
                let line_index = new_touched.start + i;
                if line_index < lines.len() {
                    cover_row(&mut spans, lines.line(current, line_index));
                } else {
                    spans.clear();
                }
                carried.push(spans);
            }
            if old_touched.end < old_high.len() {
                carried.extend_from_slice(&old_high[old_touched.end..]);
            }
            carried
        };
        carried.truncate(lines.len());
        *highlights = carried;
        // The carried prefix before the edit stays verified; the rest
        // waits for the resumed sweep, same clamp as the fast path.
        *exact = old_exact.min(new_touched.start);
    }
    new
}

/// Tiles a row from ordered, disjoint spans: every gap fills with
/// Plain, adjacent Plain pieces merge, and the row covers its text to
/// the end. The engine draws only spanned bytes, so a tiled row never
/// loses text; only the bytes an edit introduced read plain until the
/// worker colors them.
fn tile_row(
    spans: Vec<(std::ops::Range<usize>, SyntaxRole)>,
    len: usize,
) -> Vec<(std::ops::Range<usize>, SyntaxRole)> {
    let mut out: Vec<(std::ops::Range<usize>, SyntaxRole)> = Vec::with_capacity(spans.len() + 2);
    let push = |range: std::ops::Range<usize>,
                role: SyntaxRole,
                out: &mut Vec<(std::ops::Range<usize>, SyntaxRole)>| {
        if range.is_empty() {
            return;
        }
        if let Some((last, last_role)) = out.last_mut() {
            if *last_role == role && last.end == range.start {
                last.end = range.end;
                return;
            }
        }
        out.push((range, role));
    };
    let mut covered = 0;
    for (range, role) in spans {
        let (start, end) = (range.start.max(covered), range.end.min(len));
        if start >= end {
            continue;
        }
        if start > covered {
            push(covered..start, SyntaxRole::Plain, &mut out);
        }
        push(start..end, role, &mut out);
        covered = end;
    }
    if covered < len {
        push(covered..len, SyntaxRole::Plain, &mut out);
    }
    out
}

/// Keeps a carried row's spans only while they tile the line
/// contiguously from its start, then fills the rest with Plain: the
/// engine draws only spanned bytes, so a covered row never loses text,
/// and the worker's next pass restores exact colors.
fn cover_row(spans: &mut Vec<(std::ops::Range<usize>, SyntaxRole)>, text: &str) {
    let mut covered = 0;
    spans.retain(|(range, _)| {
        let keep =
            range.start == covered && range.end <= text.len() && text.is_char_boundary(range.end);
        if keep {
            covered = range.end;
        }
        keep
    });
    if covered < text.len() {
        match spans.last_mut() {
            Some((range, SyntaxRole::Plain)) => range.end = text.len(),
            _ => spans.push((covered..text.len(), SyntaxRole::Plain)),
        }
    }
}

/// The line ranges an edit touched, as the line tables count them: the
/// ledger's ranges count the row after a final line break, which the
/// tables do not have, so an edit that reaches the end of the old lines
/// touches the new lines to their end, and the lines deleted to the end
/// of the text leave an empty new range. Both arms of a key shift the
/// seam table by these ranges.
pub fn effective_lines(
    old_len: usize,
    new_len: usize,
    old_touched: &std::ops::Range<usize>,
    new_touched: &std::ops::Range<usize>,
) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
    let reaches_end = old_touched.end >= old_len;
    let old_eff = old_touched.start.min(old_len)..if reaches_end {
        old_len
    } else {
        old_touched.end
    };
    let new_eff = if reaches_end {
        old_eff.start..new_len
    } else {
        new_touched.clone()
    };
    (old_eff, new_eff)
}

/// Applies one edit to a code or text document in place, the keystroke
/// fast path: the source swaps to `current`, the touched line entries
/// rebuild through `CodeBody::splice`, the touched highlight rows
/// splice with their spans mapped through the edit, and the block range
/// follows. Colors follow the text: a split carries the suffix's spans
/// to the new row, a join concatenates both rows' spans, and only the
/// inserted bytes themselves read plain until the worker colors them.
/// `edit` is the replaced range in the pre-edit text and `new_touched`
/// the ledger's touched line range. Answers the line ranges actually
/// spliced, the layout splice's input; None means the document is not
/// a single-block file and must reparse.
pub fn splice_document(
    doc: &mut Document,
    current: &str,
    edit: std::ops::Range<usize>,
    new_touched: std::ops::Range<usize>,
) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    if !doc.code_file && !doc.plain_file {
        return None;
    }
    let plain = doc.plain_file;
    let removed = doc
        .source
        .get(edit.clone())
        .map_or(0, |cut| cut.matches('\n').count());
    let old_touched = new_touched.start..new_touched.start + removed + 1;
    let delta = current.len() as isize - doc.source.len() as isize;
    let [block] = &mut doc.blocks[..] else {
        return None;
    };
    let BlockKind::CodeBlock {
        language,
        lines,
        highlights,
        exact,
    } = &mut block.kind
    else {
        return None;
    };
    let old_len = lines.len();
    let (old_eff, _) = effective_lines(old_len, old_len, &old_touched, &new_touched);
    // The touched rows' spans lifted into region coordinates before the
    // line vector splices the old geometry away. The region starts at
    // the first touched line, whose start the edit cannot move.
    let mut mapped: Vec<(std::ops::Range<usize>, SyntaxRole)> = Vec::new();
    let mut region_start = 0;
    if !plain && old_eff.start < old_len {
        if let Some(first) = lines.line_range(old_eff.start) {
            region_start = first.start;
            let pos = edit.start.saturating_sub(region_start);
            let pos_end = pos + edit.len();
            for i in old_eff.clone() {
                let Some(range) = lines.line_range(i) else {
                    break;
                };
                let base = range.start - region_start;
                for (r, role) in highlights.get(i).into_iter().flatten() {
                    let (s, e) = (base + r.start, base + r.end);
                    // The edit cuts a span in two: what stands before
                    // it keeps its place, what stands after shifts by
                    // the length delta, and the replaced middle drops.
                    if e <= pos {
                        mapped.push((s..e, *role));
                        continue;
                    }
                    if s < pos {
                        mapped.push((s..pos, *role));
                    }
                    if e > pos_end {
                        let ns = (s.max(pos_end) as isize + delta) as usize;
                        let ne = (e as isize + delta) as usize;
                        mapped.push((ns..ne, *role));
                    }
                }
            }
        }
    }
    if !lines.splice(current, old_touched.clone(), new_touched.clone(), delta) {
        return None;
    }
    let new_len = lines.len();
    let (_, new_eff) = effective_lines(old_len, new_len, &old_touched, &new_touched);
    // Rows splice only as far as the computed prefix reaches; rows the
    // worker never colored stay absent and draw whole.
    if highlights.len() > old_eff.start {
        let upto = old_eff.end.min(highlights.len());
        let rows: Vec<Vec<(std::ops::Range<usize>, SyntaxRole)>> = new_eff
            .clone()
            .map(|j| {
                let mut spans: Vec<(std::ops::Range<usize>, SyntaxRole)> = Vec::new();
                if !plain {
                    if let Some(row) = lines.line_range(j) {
                        let (lo, hi) = (row.start - region_start, row.end - region_start);
                        for (r, role) in &mapped {
                            let (s, e) = (r.start.max(lo), r.end.min(hi));
                            if s < e {
                                spans.push((s - lo..e - lo, *role));
                            }
                        }
                        spans = tile_row(spans, lines.line(current, j).len());
                    }
                }
                spans
            })
            .collect();
        highlights.splice(old_eff.start..upto, rows);
    }
    // Lines before the edit stay verified; the touched rows and the
    // carried tail wait for the key's walk and the resumed sweep, so the
    // frontier is clamped to the first touched line. A block with no
    // grammar has no colors to verify: its frontier stays at its line
    // count.
    *exact = if language.is_some() {
        (*exact).min(new_eff.start)
    } else {
        new_len
    };
    block.range = 0..current.len();
    doc.source = std::sync::Arc::from(current);
    Some((old_eff, new_eff))
}

/// What one Escape press closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscapeAct {
    CloseField,
    CloseFind,
    ClearSelection,
    LeaveEdit,
    Quit,
}

/// The Escape ladder, innermost out, one press each: the path field
/// or the go to line field, then the find bar, then the selection,
/// then the mode while editing, then the app. A field closes its own
/// plain Escape; its rung is for a press it returns, Escape with Alt
/// held, which must not reach the rungs under an open field. The
/// sidebar is not a rung: Escape leaves it as it stands, and hiding
/// belongs to Ctrl+Shift+B alone. Overlays intercept upstream and
/// never reach here.
pub fn escape(mode: Mode, field_open: bool, find_open: bool, has_selection: bool) -> EscapeAct {
    if field_open {
        return EscapeAct::CloseField;
    }
    if find_open {
        return EscapeAct::CloseFind;
    }
    if has_selection {
        return EscapeAct::ClearSelection;
    }
    match mode {
        Mode::Edit => EscapeAct::LeaveEdit,
        Mode::Read => EscapeAct::Quit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_door_opens_on_every_editable_kind() {
        assert_eq!(toggle(Mode::Read, FileKind::Text, false), Ok(Mode::Edit));
        assert_eq!(
            toggle(Mode::Read, FileKind::Code("rust"), false),
            Ok(Mode::Edit)
        );
        assert_eq!(
            toggle(Mode::Read, FileKind::Markdown, false),
            Ok(Mode::Edit),
            "markdown edits as its own source"
        );
        assert_eq!(
            toggle(Mode::Read, FileKind::Unknown, false),
            Ok(Mode::Edit),
            "an unknown file displays as code and edits as code"
        );
    }

    #[test]
    fn the_door_refuses_books_and_lossy_reads() {
        assert_eq!(
            toggle(Mode::Read, FileKind::Epub, false),
            Err(Refusal::Book)
        );
        assert_eq!(
            toggle(Mode::Read, FileKind::Text, true),
            Err(Refusal::Lossy),
            "a lossy read refuses whatever the kind"
        );
        assert_eq!(
            toggle(Mode::Read, FileKind::Markdown, true),
            Err(Refusal::Lossy),
            "a lossy markdown refuses as lossy, not as markdown"
        );
    }

    #[test]
    fn a_file_with_nothing_in_it_opens_in_the_editor() {
        assert!(opens_in_editor(FileKind::Markdown, false, ""));
        assert!(opens_in_editor(FileKind::Code("rust"), false, ""));
        assert!(opens_in_editor(FileKind::Text, false, ""));
        assert!(opens_in_editor(FileKind::Unknown, false, ""));
        assert!(
            opens_in_editor(FileKind::Markdown, false, " \n\t\n\n"),
            "spaces and line breaks are nothing to read"
        );
    }

    #[test]
    fn a_file_with_text_or_behind_the_door_opens_for_reading() {
        assert!(!opens_in_editor(FileKind::Markdown, false, "a"));
        assert!(!opens_in_editor(FileKind::Text, false, "\n\na\n"));
        assert!(
            !opens_in_editor(FileKind::Epub, false, ""),
            "a book is never edited"
        );
        assert!(
            !opens_in_editor(FileKind::Text, true, ""),
            "a lossy read is never edited"
        );
    }

    #[test]
    fn markdown_edits_the_bytes_it_was_parsed_from() {
        let text = "# Title\n\nA paragraph with **bold** in it.\n\n- one\n- two\n";
        let doc = source_document(FileKind::Markdown, text).expect("markdown swaps to its source");
        assert!(doc.code_file, "the source view is line-oriented like code");
        assert_eq!(&*doc.source, text, "the editor sees the file's own bytes");
        assert_eq!(doc.blocks.len(), 1, "one block, the whole file");
        let BlockKind::CodeBlock {
            lines, language, ..
        } = &doc.blocks[0].kind
        else {
            panic!("the source view is one code block");
        };
        assert_eq!(
            language.as_deref(),
            Some("md"),
            "the markdown grammar colors it"
        );
        assert_eq!(lines.len(), 6, "every source line is a row");
    }

    // The rendered page's checkbox click as the stack sees it: one
    // structural unit with the caret pair at the marker, healed whole
    // by one undo.
    #[test]
    fn the_checkbox_flip_round_trips_through_the_stack() {
        use crate::edit::splice::Ledger;
        use crate::edit::undo::{Kind, Undo};
        let text = "- [ ] task\n";
        let mut doc = rendered_document(FileKind::Markdown, text);
        let mut ledger = Ledger::new(doc.source.clone(), Vec::new());
        let mut undo = Undo::new();
        let (range, t) = doc.flip_task(0).expect("a task flips");
        ledger.edit(range.clone(), t);
        undo.record(
            range.clone(),
            t,
            " ",
            (range.start, range.start),
            Kind::Structural,
            std::time::Instant::now(),
        );
        assert_eq!(ledger.current(), "- [x] task\n");
        assert!(undo.is_dirty(), "the flip raises the asterisk");
        let (splice, caret) = undo.undo().expect("one unit stands");
        assert_eq!(caret, range.start, "the caret pair stands at the marker");
        ledger.edit(splice.range.clone(), &splice.text);
        assert_eq!(ledger.current(), text, "one undo heals the flip");
        assert!(!ledger.is_dirty(), "the ledger is back at its baseline");
    }

    #[test]
    fn a_keystroke_keeps_the_markdown_source_view() {
        let before = source_document(FileKind::Markdown, "# Title\n\nBody.\n").unwrap();
        let after = reparse(
            FileKind::Markdown,
            "# Title!\n\nBody.\n",
            &before,
            0..1,
            0..1,
        );
        assert!(
            after.code_file,
            "a keystroke re-derives the source view, not a plain text file"
        );
        let BlockKind::CodeBlock { language, .. } = &after.blocks[0].kind else {
            panic!("the source view is one code block");
        };
        assert_eq!(
            language.as_deref(),
            Some("md"),
            "the markdown grammar survives the keystroke"
        );
    }

    #[test]
    fn a_file_already_showing_its_source_needs_no_swap() {
        for kind in [FileKind::Code("rust"), FileKind::Text, FileKind::Unknown] {
            assert!(
                source_document(kind, "let a = 1;\n").is_none(),
                "{kind:?} is already its own source"
            );
        }
    }

    #[test]
    fn leaving_markdown_renders_the_edited_bytes() {
        let doc = rendered_document(FileKind::Markdown, "# Title\n\nA paragraph.\n");
        assert!(!doc.code_file, "the page returns rendered, not as source");
        assert_eq!(doc.blocks.len(), 2, "a heading and a paragraph");
        assert!(matches!(doc.blocks[0].kind, BlockKind::Heading { .. }));
    }

    #[test]
    fn ctrl_e_always_leads_back_to_reading() {
        assert_eq!(toggle(Mode::Edit, FileKind::Text, false), Ok(Mode::Read));
        assert_eq!(
            toggle(Mode::Edit, FileKind::Code("rust"), true),
            Ok(Mode::Read),
            "leaving never refuses"
        );
    }

    #[test]
    fn refusals_carry_distinct_messages() {
        let texts = [Refusal::Book.message(), Refusal::Lossy.message()];
        for text in texts {
            assert!(!text.is_empty());
        }
        assert_ne!(texts[0], texts[1]);
    }

    use crate::style::highlight::{self, LineSpans};

    fn fixture() -> (Document, [LineSpans; 3]) {
        // Rows tile their lines with no gap, the way worker spans
        // arrive: plain pieces included, every byte covered.
        let mut old = load::code_document(Some("rust"), "let a = 1;\nlet b = 2;\nlet c = 3;\n");
        let rows = [
            vec![(0..3, SyntaxRole::Keyword), (3..10, SyntaxRole::Plain)],
            vec![
                (0..3, SyntaxRole::Keyword),
                (3..8, SyntaxRole::Plain),
                (8..9, SyntaxRole::Number),
                (9..10, SyntaxRole::Plain),
            ],
            vec![(0..3, SyntaxRole::Type), (3..10, SyntaxRole::Plain)],
        ];
        let BlockKind::CodeBlock { highlights, .. } = &mut old.blocks[0].kind else {
            panic!("a code file is one code block");
        };
        *highlights = rows.to_vec();
        (old, rows)
    }

    fn rows_of(doc: &Document) -> &[LineSpans] {
        let BlockKind::CodeBlock { highlights, .. } = &doc.blocks[0].kind else {
            panic!("a code file stays one code block");
        };
        highlights
    }

    /// The app's sweep in miniature: chunked highlighting folded into
    /// the document and the table, the way `fold_highlights` maintains
    /// them.
    fn sweep(
        doc: &mut Document,
        table: &mut crate::style::seams::Table,
        chunk: usize,
        resume: Option<highlight::Resume>,
    ) -> usize {
        use crate::style::highlight::{spans_chunked, Arrival};
        let (language, lines) = match &doc.blocks[0].kind {
            BlockKind::CodeBlock {
                language, lines, ..
            } => (language.clone(), lines.clone()),
            _ => panic!("a code file is one code block"),
        };
        let source = std::sync::Arc::clone(&doc.source);
        let mut arrivals = Vec::new();
        spans_chunked(
            &source,
            &lines,
            language.as_deref(),
            chunk,
            std::time::Duration::MAX,
            resume.as_ref(),
            || true,
            |c| {
                arrivals.push(Arrival {
                    block: 0,
                    start_line: c.start_line,
                    spans: c.spans,
                    seam: Some(c.seam),
                    converged: c.converged,
                    reach: c.reach,
                    speculative: false,
                    slow: c.slow,
                });
                true
            },
        );
        let delivered = arrivals.len();
        for arrival in &arrivals {
            table.fold(doc, arrival);
        }
        delivered
    }

    #[test]
    fn a_resumed_sweep_after_any_edit_matches_a_fresh_parse() {
        use crate::edit::splice::Ledger;
        let text: String = (0..600)
            .map(|i| match i % 20 {
                0 => format!("fn f{i}(x: u64) -> u64 {{\n"),
                7 => format!("    /* a note on v{i} */\n"),
                19 => "}\n".to_string(),
                _ => format!("    let v{i} = {i}; // n\n"),
            })
            .collect();
        // Edits across the file: replacements, an insert splitting a
        // line, a delete joining two, a comment opener that changes
        // every downstream state, and a tail edit.
        let cases: &[(usize, usize, &str)] = &[
            (14_000, 6, "renamed"),
            (7_003, 0, "very_long_new_name"),
            (2_500, 40, ""),
            (11_111, 0, "\n"),
            (5_050, 1, ""),
            (9_000, 0, "/*"),
            (14_050, 3, "end"),
            (100, 2, "zz"),
        ];
        let chunk = 64;
        for (pos, del, insert) in cases {
            let mut doc = load::code_document(Some("rust"), &text);
            let mut table = crate::style::seams::Table::default();
            let full = sweep(&mut doc, &mut table, chunk, None);
            let mut ledger = Ledger::new(std::sync::Arc::clone(&doc.source), Vec::new());
            let range = *pos..*pos + *del;
            let touched = ledger.edit(range.clone(), insert);
            let current = ledger.current();
            let spliced = splice_document(&mut doc, &current, range.clone(), touched.clone());
            let (old_eff, new_eff) = spliced.expect("the splice fixture stays on the fast path");
            table.shift(&old_eff, &new_eff);
            let resume = table.resume(new_eff.start, &[]);
            let delivered = sweep(&mut doc, &mut table, chunk, Some(resume));
            let BlockKind::CodeBlock {
                language,
                lines,
                highlights,
                exact,
            } = &doc.blocks[0].kind
            else {
                panic!("a code file stays one code block");
            };
            let fresh = highlight::spans(&doc.source, lines, language.as_deref());
            assert_eq!(
                highlights, &fresh,
                "edit at {pos}: the resumed sweep settles on the fresh parse"
            );
            assert_eq!(
                *exact,
                lines.len(),
                "edit at {pos}: the frontier reaches the end"
            );
            if *insert != "/*" {
                assert!(
                    delivered < full,
                    "edit at {pos}: a local edit converges before the block's end"
                );
            }
        }
    }

    #[test]
    fn reparse_keeps_every_row_colored_through_an_edit() {
        let (old, rows) = fixture();
        let new = reparse(
            FileKind::Code("rust"),
            "let a = 1;\nlet bb = 2;\nlet c = 3;\n",
            &old,
            1..2,
            1..2,
        );
        assert!(new.code_file, "the reparse keeps the document a code file");
        let high = rows_of(&new);
        assert_eq!(high.len(), 3, "no row goes blank while the worker runs");
        assert_eq!(high[0], rows[0]);
        assert_eq!(
            high[1],
            vec![
                (0..3, SyntaxRole::Keyword),
                (3..8, SyntaxRole::Plain),
                (8..9, SyntaxRole::Number),
                (9..11, SyntaxRole::Plain),
            ],
            "the touched row wears its old colors, covered to its end"
        );
        assert_eq!(high[2], rows[2], "the tail keeps its colors");
    }

    #[test]
    fn a_split_shifts_the_highlight_tail_and_drops_unfit_spans() {
        let (old, rows) = fixture();
        let new = reparse(
            FileKind::Code("rust"),
            "let a = 1;\nlet b\n = 2;\nlet c = 3;\n",
            &old,
            1..2,
            1..3,
        );
        let high = rows_of(&new);
        assert_eq!(high.len(), 4);
        assert_eq!(high[0], rows[0]);
        assert_eq!(
            high[1],
            vec![(0..3, SyntaxRole::Keyword), (3..5, SyntaxRole::Plain)],
            "the spans past the shortened row drop and plain covers the rest"
        );
        assert_eq!(
            high[2],
            vec![(0..5, SyntaxRole::Plain)],
            "the just-opened row reads plain until the worker colors it"
        );
        assert_eq!(high[3], rows[2], "the tail shifts down intact");
    }

    #[test]
    fn a_join_pulls_the_highlight_tail_up() {
        let (old, rows) = fixture();
        let new = reparse(
            FileKind::Code("rust"),
            "let a = 1;let b = 2;\nlet c = 3;\n",
            &old,
            0..2,
            0..1,
        );
        let high = rows_of(&new);
        assert_eq!(high.len(), 2);
        assert_eq!(
            high[0],
            vec![(0..3, SyntaxRole::Keyword), (3..20, SyntaxRole::Plain)],
            "the joined row wears the first old row, covered to its end"
        );
        assert_eq!(high[1], rows[2]);
    }

    use crate::style::highlight::SyntaxRole;

    #[test]
    fn a_text_file_edit_keeps_every_line_fully_spanned() {
        // A plain file has no worker to correct a stale carried span,
        // and the engine draws only spanned bytes, whole rows when a
        // row has no spans at all: a carried span shorter than its
        // grown line makes the line's tail vanish from the page. The
        // opened file's rows carry the open pass's all-plain spans.
        let mut old = load::text_document("hello\nworld\n");
        let BlockKind::CodeBlock { highlights, .. } = &mut old.blocks[0].kind else {
            panic!("a text file is one line-oriented block");
        };
        *highlights = vec![
            vec![(0..5, SyntaxRole::Plain)],
            vec![(0..5, SyntaxRole::Plain)],
        ];
        let new = reparse(FileKind::Text, "hello there\nworld\n", &old, 0..1, 0..1);
        let BlockKind::CodeBlock {
            highlights, lines, ..
        } = &new.blocks[0].kind
        else {
            panic!("the reparse keeps the block");
        };
        for (i, row) in highlights.iter().enumerate() {
            if row.is_empty() {
                continue;
            }
            let text = lines.line(&new.source, i);
            let mut covered = 0;
            for (range, _) in row {
                assert_eq!(range.start, covered, "row {i} spans tile with no gap");
                covered = range.end;
            }
            assert_eq!(covered, text.len(), "row {i} spans cover it whole");
        }
    }

    #[test]
    fn a_grown_code_line_keeps_its_tail_covered() {
        let (old, rows) = fixture();
        let new = reparse(
            FileKind::Code("rust"),
            "let a = 1;\nlet b = 2 + 2;\nlet c = 3;\n",
            &old,
            1..2,
            1..2,
        );
        let high = rows_of(&new);
        let grown = "let b = 2 + 2;".len();
        assert_eq!(
            high[1].last().map(|(range, _)| range.end),
            Some(grown),
            "the carried spans still cover the line to its end"
        );
        let mut covered = 0;
        for (range, _) in &high[1] {
            assert_eq!(range.start, covered, "spans tile with no gap");
            covered = range.end;
        }
        assert_eq!(high[0], rows[0]);
        assert_eq!(high[2], rows[2]);
    }

    #[test]
    fn reparse_of_a_text_file_stays_line_oriented_prose() {
        let old = load::text_document("hello\n");
        let new = reparse(FileKind::Text, "hello world\n", &old, 0..1, 0..1);
        assert!(matches!(
            new.blocks[0].kind,
            BlockKind::CodeBlock { language: None, .. }
        ));
        assert!(new.plain_file);
        assert!(!new.code_file);
        assert_eq!(&*new.source, "hello world\n");
    }

    /// The fallback arm of a key on a line past the colored rows, as a
    /// key during the measuring pass of a big file: the touched rows
    /// land at their own lines, and the rows the worker never colored
    /// stay absent, as `splice_document` leaves them. Before, the touched
    /// rows landed right after the colored prefix, and the layout sliced
    /// a shorter line with their spans (claim 7 of the hunt of Task 328).
    #[test]
    fn the_fallback_lands_the_touched_rows_at_their_lines() {
        use crate::edit::splice::Ledger;
        let text: String = (0..400).map(|i| format!("let v{i} = {i};\n")).collect();
        let mut doc = load::code_document(Some("rust"), &text);
        let full = match &doc.blocks[0].kind {
            BlockKind::CodeBlock {
                lines, language, ..
            } => highlight::spans(&doc.source, lines, language.as_deref()),
            _ => unreachable!(),
        };
        if let BlockKind::CodeBlock {
            highlights, exact, ..
        } = &mut doc.blocks[0].kind
        {
            *highlights = full[..100].to_vec();
            *exact = 100;
        }
        let pos = text
            .match_indices('\n')
            .nth(299)
            .map(|(i, _)| i + 1)
            .expect("line 300");
        let mut ledger = Ledger::new(std::sync::Arc::clone(&doc.source), Vec::new());
        let touched = ledger.edit(pos..pos, "x");
        let current = ledger.current();
        let new = reparse(FileKind::Code("rust"), &current, &doc, 300..301, touched);
        let BlockKind::CodeBlock {
            highlights,
            lines,
            exact,
            ..
        } = &new.blocks[0].kind
        else {
            panic!("a code file stays one code block");
        };
        assert_eq!(*exact, 100, "the colored prefix stays verified");
        assert_eq!(&highlights[..100], &full[..100], "the prefix is carried");
        assert_eq!(
            highlights.len(),
            100,
            "the rows past the prefix stay absent"
        );
        for (i, row) in highlights.iter().enumerate() {
            let len = lines.line(&new.source, i).len();
            assert!(
                row.iter().all(|(r, _)| r.end <= len),
                "row {i} fits its line: {row:?} on {len} bytes"
            );
        }
    }

    /// Finding 2 of the read of `0174a42`: the fallback arm shifted the
    /// seam table by the ledger's ranges, which count the row after a
    /// final line break; the seam at the end then stood one line past
    /// the file. Both arms take the ranges the line tables count.
    #[test]
    fn the_touched_lines_are_clamped_to_the_line_tables() {
        assert_eq!(
            effective_lines(3, 2, &(2..3), &(2..3)),
            (2..3, 2..2),
            "the last line's text deleted, the file ending with a line break: nothing of it left"
        );
        assert_eq!(
            effective_lines(10, 10, &(4..5), &(4..5)),
            (4..5, 4..5),
            "a key inside the lines"
        );
        assert_eq!(
            effective_lines(5, 7, &(4..5), &(4..7)),
            (4..5, 4..7),
            "lines added at the end"
        );
        assert_eq!(
            effective_lines(5, 5, &(5..6), &(5..6)),
            (5..5, 5..5),
            "a key on the row after the final line break, before it opens a line"
        );
    }

    /// A block with no grammar carries no colors and its frontier is its
    /// line count, through the splice as through the fallback: nothing
    /// walks it and nothing resumes it (claim 23 of the hunt of Task
    /// 328, a plain file walked on every key).
    #[test]
    fn a_block_without_a_grammar_keeps_its_frontier_at_its_line_count() {
        let exact_of = |doc: &Document| match &doc.blocks[0].kind {
            BlockKind::CodeBlock {
                exact,
                lines,
                highlights,
                ..
            } => (*exact, lines.len(), highlights.len()),
            _ => unreachable!(),
        };
        let mut plain = load::text_document("a\nb\nc\n");
        assert_eq!(exact_of(&plain), (3, 3, 0), "a plain file at its open");
        let spliced = splice_document(&mut plain, "a\nbb\nc\n", 2..3, 1..2);
        assert!(spliced.is_some(), "a plain file takes the splice");
        assert_eq!(exact_of(&plain), (3, 3, 0), "a plain file after a key");
        let unknown = load::code_document(None, "a\nb\nc\n");
        assert_eq!(exact_of(&unknown), (3, 3, 0), "a file with no grammar");
        let new = reparse(FileKind::Unknown, "a\nb\nc\nd\n", &unknown, 2..3, 2..4);
        assert_eq!(exact_of(&new), (4, 4, 0), "after the fallback arm");
    }

    #[test]
    fn reparse_keeps_the_language_a_file_without_an_extension_opened_with() {
        // The path alone says unknown; the open read the shebang and
        // named the grammar, and an edit must not lose it.
        let old = load::code_document(Some("Python"), "#!/usr/bin/env python3\nprint(1)\n");
        let new = reparse(
            FileKind::Unknown,
            "#!/usr/bin/env python3\nprint(12)\n",
            &old,
            1..2,
            1..2,
        );
        assert!(new.code_file);
        assert!(matches!(
            &new.blocks[0].kind,
            BlockKind::CodeBlock { language: Some(name), .. } if name == "Python"
        ));
        // A file the open could not name stays without a language.
        let old = load::code_document(None, "some words\n");
        let new = reparse(FileKind::Unknown, "some more words\n", &old, 0..1, 0..1);
        assert!(matches!(
            new.blocks[0].kind,
            BlockKind::CodeBlock { language: None, .. }
        ));
    }

    /// A return before a line break, which an edit can make out of a
    /// lone return, stays in its line for the loader as for the splice,
    /// so an edit on the next line splices the rows the reparse builds.
    #[test]
    fn a_return_before_a_line_break_keeps_the_splice_in_step() {
        let kind = FileKind::Code("rust");
        let mut fast = load::code_document(Some("rust"), "ab\r\nef\ngh\n");
        let mut slow = load::code_document(Some("rust"), "ab\r\nef\ngh\n");
        edit_both(&mut fast, &mut slow, kind, 4..4, "X");
        assert_docs_match(&fast, &slow);
    }

    /// Drives one edit through both pipes: the in-place splice on `fast`
    /// and the full reparse on `slow`, which is the splice's referee.
    fn edit_both(
        fast: &mut Document,
        slow: &mut Document,
        kind: FileKind,
        range: std::ops::Range<usize>,
        text: &str,
    ) {
        let removed = slow.source[range.clone()].matches('\n').count();
        let start_line = slow.source[..range.start].matches('\n').count();
        let old_touched = start_line..start_line + removed + 1;
        let new_touched = start_line..start_line + text.matches('\n').count() + 1;
        let mut current = slow.source.to_string();
        current.replace_range(range.clone(), text);
        let spliced = splice_document(fast, &current, range, new_touched.clone());
        assert!(spliced.is_some(), "a file document takes the splice");
        *slow = reparse(kind, &current, slow, old_touched, new_touched);
    }

    fn assert_docs_match(fast: &Document, slow: &Document) {
        assert_eq!(&*fast.source, &*slow.source, "sources match");
        assert_eq!(fast.blocks[0].range, slow.blocks[0].range, "ranges match");
        let (BlockKind::CodeBlock {
            lines: fl,
            highlights: fh,
            ..
        },) = (&fast.blocks[0].kind,)
        else {
            panic!("a file is one block");
        };
        let (BlockKind::CodeBlock {
            lines: sl,
            highlights: sh,
            ..
        },) = (&slow.blocks[0].kind,)
        else {
            panic!("the referee is one block");
        };
        assert_eq!(fl.len(), sl.len(), "line counts match");
        for i in 0..fl.len() {
            assert_eq!(
                fl.line(&fast.source, i),
                sl.line(&slow.source, i),
                "line {i} matches"
            );
        }
        // The carries differ by design: the splice maps spans through
        // the edit while the reparse keeps a row-aligned prefix. Both
        // must hold the engine's covering invariant: a row is empty and
        // draws whole, or its spans tile the line to its end.
        let _ = sh;
        for (i, row) in fh.iter().enumerate() {
            if row.is_empty() {
                continue;
            }
            let text = fl.line(&fast.source, i);
            let mut covered = 0;
            for (range, _) in row {
                assert_eq!(range.start, covered, "row {i} tiles");
                covered = range.end;
            }
            assert_eq!(covered, text.len(), "row {i} covers its line");
        }
    }

    #[test]
    fn the_splice_matches_the_reparse_on_a_code_file() {
        let (mut fast, _) = fixture();
        let (mut slow, _) = fixture();
        let kind = FileKind::Code("rust");
        // Typing, a split, a join, an edit on the last line, an edit at
        // the very end of the file.
        edit_both(&mut fast, &mut slow, kind, 15..15, "x");
        assert_docs_match(&fast, &slow);
        edit_both(&mut fast, &mut slow, kind, 16..16, "\n");
        assert_docs_match(&fast, &slow);
        edit_both(&mut fast, &mut slow, kind, 10..11, "");
        assert_docs_match(&fast, &slow);
        let end = fast.source.len();
        edit_both(&mut fast, &mut slow, kind, end - 1..end, "");
        assert_docs_match(&fast, &slow);
        let end = fast.source.len();
        edit_both(&mut fast, &mut slow, kind, end..end, "tail");
        assert_docs_match(&fast, &slow);
    }

    #[test]
    fn the_splice_matches_the_reparse_on_a_text_file() {
        let mut fast = load::text_document("hello\nworld\n\ntail\n");
        let mut slow = load::text_document("hello\nworld\n\ntail\n");
        let kind = FileKind::Text;
        edit_both(&mut fast, &mut slow, kind, 2..2, "y");
        assert_docs_match(&fast, &slow);
        edit_both(&mut fast, &mut slow, kind, 4..4, "\n");
        assert_docs_match(&fast, &slow);
        edit_both(&mut fast, &mut slow, kind, 8..9, "");
        assert_docs_match(&fast, &slow);
        let end = fast.source.len();
        edit_both(&mut fast, &mut slow, kind, end..end, "\n\n");
        assert_docs_match(&fast, &slow);
    }

    #[test]
    fn a_split_carries_the_colors_through() {
        // Enter at a line's start moves the whole line down one row;
        // its colors must move with it, or the line flashes plain
        // until the worker re-colors it.
        let (mut doc, rows) = fixture();
        let current = "let a = 1;\n\nlet b = 2;\nlet c = 3;\n";
        splice_document(&mut doc, current, 11..11, 1..3).expect("a code file splices");
        let high = rows_of(&doc);
        assert!(high[1].is_empty(), "the new blank row carries nothing");
        assert_eq!(high[2], rows[1], "the moved line keeps its colors");
        assert_eq!(high[3], rows[2], "the tail is untouched");
    }

    #[test]
    fn a_mid_line_split_cuts_the_colors_at_the_break() {
        // Enter after "let b" of "let b = 2;": the prefix keeps its
        // spans, the suffix's spans move down rebased to the new row.
        let (mut doc, rows) = fixture();
        let current = "let a = 1;\nlet b\n = 2;\nlet c = 3;\n";
        splice_document(&mut doc, current, 16..16, 1..3).expect("a code file splices");
        let high = rows_of(&doc);
        assert_eq!(high[0], rows[0]);
        assert_eq!(
            high[1],
            vec![(0..3, SyntaxRole::Keyword), (3..5, SyntaxRole::Plain)],
            "the prefix keeps its colors to the break"
        );
        assert_eq!(
            high[2],
            vec![
                (0..3, SyntaxRole::Plain),
                (3..4, SyntaxRole::Number),
                (4..5, SyntaxRole::Plain),
            ],
            "the suffix colors follow the text down"
        );
        assert_eq!(high[3], rows[2]);
    }

    #[test]
    fn a_join_merges_the_colors() {
        // Backspace at a line's start joins it onto the one above; both
        // lines' colors survive on the joined row.
        let (mut doc, rows) = fixture();
        let current = "let a = 1;\nlet b = 2;let c = 3;\n";
        splice_document(&mut doc, current, 21..22, 1..2).expect("a code file splices");
        let high = rows_of(&doc);
        assert_eq!(high[0], rows[0]);
        assert_eq!(
            high[1],
            vec![
                (0..3, SyntaxRole::Keyword),
                (3..8, SyntaxRole::Plain),
                (8..9, SyntaxRole::Number),
                (9..10, SyntaxRole::Plain),
                (10..13, SyntaxRole::Type),
                (13..20, SyntaxRole::Plain),
            ],
            "both lines' colors stand on the joined row"
        );
    }

    #[test]
    fn a_markdown_document_declines_the_splice() {
        let mut doc = crate::doc::markdown::parse("# title\n\nbody\n");
        assert!(
            splice_document(&mut doc, "# title\n\nbodyx\n", 2..3, 2..3).is_none(),
            "only single-block files splice"
        );
    }

    #[test]
    fn an_open_field_is_the_first_rung_of_the_escape_ladder() {
        for mode in [Mode::Edit, Mode::Read] {
            for find in [false, true] {
                for selection in [false, true] {
                    assert_eq!(
                        escape(mode, true, find, selection),
                        EscapeAct::CloseField,
                        "{mode:?} find {find} selection {selection}"
                    );
                }
            }
        }
    }

    #[test]
    fn escape_layers_innermost_out_while_editing() {
        assert_eq!(escape(Mode::Edit, false, true, true), EscapeAct::CloseFind);
        assert_eq!(
            escape(Mode::Edit, false, false, true),
            EscapeAct::ClearSelection
        );
        assert_eq!(
            escape(Mode::Edit, false, false, false),
            EscapeAct::LeaveEdit
        );
    }

    // The sidebar is not a rung: Escape quits with the panel as it
    // stands, so a quit by Escape never saves a sidebar-less start.
    // Hiding belongs to Ctrl+Shift+B alone.
    #[test]
    fn escape_layers_innermost_out_while_reading_and_leaves_the_sidebar_alone() {
        assert_eq!(escape(Mode::Read, false, true, true), EscapeAct::CloseFind);
        assert_eq!(
            escape(Mode::Read, false, false, true),
            EscapeAct::ClearSelection,
            "a selection is cleared before the window closes"
        );
        assert_eq!(escape(Mode::Read, false, false, false), EscapeAct::Quit);
    }
}
