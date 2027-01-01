use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use oryx::doc::images::MediaCache;
use oryx::doc::load;
use oryx::doc::markdown;
use oryx::doc::model::{BlockKind, Document, Marker, SpanScript};
use oryx::doc::stream::{self, Swap};
use oryx::layout::{
    code_lines_in, layout, layout_begin, layout_extend, layout_more, layout_step, metrics,
    recolor_batch, recolor_code_lines, window_to, DecoRect, DirectionMode, DocY, FrontMatterLook,
    ImagePlace, LayoutDoc, MathGlyph, Placed, ShapePool, TextRef, TextRun, ViewConfig,
};
use oryx::style::fonts::{FontStore, ARABIC_FAMILY, BODY_FAMILY, CODE_FAMILY, HEBREW_FAMILY};
use oryx::style::highlight::{self, Arrival};
use oryx::style::theme::Theme;
use oryx::ui::settings;
use oryx::ui::{search, selection};

fn fonts() -> FontStore {
    FontStore::new()
}

fn cfg() -> ViewConfig {
    ViewConfig::default()
}

fn lay_doc(doc: &Document, width: f32, fonts: &mut FontStore) -> LayoutDoc {
    let mut media = MediaCache::offline(PathBuf::from("."));
    layout(
        doc,
        &Theme::default_dark(),
        fonts,
        &mut media,
        &cfg(),
        width,
    )
}

fn lay(source: &str, width: f32) -> LayoutDoc {
    lay_doc(&markdown::parse(source), width, &mut fonts())
}

/// As `lay`, keeping the document so tests can read run text, family
/// and link through the accessors.
fn lay2(source: &str, width: f32) -> (Document, LayoutDoc) {
    let doc = markdown::parse(source);
    let l = lay_doc(&doc, width, &mut fonts());
    (doc, l)
}

/// As `find_text`, the run's text read without the blanks around it.
fn find_word<'a>(l: &'a LayoutDoc, doc: &'a Document, word: &str) -> &'a TextRun {
    l.runs
        .iter()
        .find(|r| l.run_text(doc, r).trim() == word)
        .unwrap_or_else(|| panic!("no run with the word {word:?}"))
}

fn find_text<'a>(l: &'a LayoutDoc, doc: &'a Document, text: &str) -> &'a TextRun {
    l.runs
        .iter()
        .find(|r| l.run_text(doc, r) == text)
        .unwrap_or_else(|| panic!("no run with text {text:?}"))
}

/// Folds full highlights into every code block, as the budget pass or
/// the worker would.
fn highlight_all(doc: &mut Document) {
    let source = std::sync::Arc::clone(&doc.source);
    for i in 0..doc.blocks.len() {
        let BlockKind::CodeBlock {
            language, lines, ..
        } = &doc.blocks[i].kind
        else {
            continue;
        };
        let spans = highlight::spans(&source, lines, language.as_deref());
        oryx::style::seams::Table::default().fold(
            doc,
            &Arrival {
                block: i,
                start_line: 0,
                spans,
                seam: None,
                converged: false,
                reach: 0,
                speculative: false,
                slow: Vec::new(),
            },
        );
    }
}

fn body_run(l: &LayoutDoc) -> &TextRun {
    l.runs.iter().find(|r| r.size == 22.0).expect("no body run")
}

#[test]
fn h1_larger_and_spaced() {
    let l = lay("# Title\n\nBody text", 800.0);
    let title = &l.runs[0];
    assert_eq!(title.size, 44.0);
    assert_eq!(title.weight, 700);
    let body = body_run(&l);
    assert!(title.y < body.y);
}

#[test]
fn wrapping_respects_margins() {
    let l = lay(&"word ".repeat(200), 500.0);
    assert!(l.runs.len() > 1, "expected wrapped lines");
    for r in &l.runs {
        assert!(r.x >= 40.0 - 0.5, "run starts left of margin: {}", r.x);
        assert!(
            r.x + r.width <= 460.0 + 0.5,
            "run exceeds right margin: {}",
            r.x + r.width
        );
    }
}

#[test]
fn empty_document_has_zero_height() {
    let l = lay("", 800.0);
    assert_eq!(l.height, 0.0);
    assert!(l.runs.is_empty());
}

#[test]
fn zoom_doubles_sizes_and_grows_height() {
    let source = "# Title\n\nSome body text here";
    let normal = lay(source, 800.0);
    let doc = markdown::parse(source);
    let mut config = cfg();
    config.zoom = 2.0;
    let mut media = MediaCache::offline(PathBuf::from("."));
    let zoomed = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &config,
        800.0,
    );
    assert_eq!(zoomed.runs[0].size, 88.0);
    assert!(zoomed.height > normal.height);
}

#[test]
fn paragraphs_separated_lines_flush() {
    let l = lay(
        "alpha beta gamma delta epsilon zeta eta theta\n\nsecond paragraph",
        320.0,
    );
    let tops: Vec<DocY> = l.runs.iter().map(|r| r.y).collect();
    let mut gaps: Vec<DocY> = Vec::new();
    for pair in tops.windows(2) {
        if pair[1] > pair[0] {
            gaps.push(pair[1] - pair[0]);
        }
    }
    assert!(gaps.len() >= 2, "expected several line transitions");
    let line_height = 22.0 * 1.5;
    let flush = gaps
        .iter()
        .filter(|g| (**g - line_height).abs() < 0.5)
        .count();
    let separated = gaps.iter().filter(|g| **g > line_height + 1.0).count();
    assert!(flush >= 1, "no flush line transition found in {gaps:?}");
    assert_eq!(separated, 1, "expected one paragraph gap in {gaps:?}");
}

#[test]
fn anchors_carry_heading_positions() {
    let l = lay("# One\n\ntext\n\n## Two More\n\ntext", 800.0);
    assert_eq!(l.anchors.len(), 2);
    assert_eq!(l.anchors[0].0, "one");
    assert_eq!(l.anchors[1].0, "two-more");
    assert!(l.anchors[1].1 > l.anchors[0].1);
    let h2 = l
        .runs
        .iter()
        .find(|r| (r.size - 22.0 * 1.6).abs() < 0.01)
        .unwrap();
    assert!((l.anchors[1].1 - h2.y).abs() < 0.5);
}

#[test]
fn inline_code_uses_code_font() {
    let (doc, l) = lay2("body `mono` body", 800.0);
    let code = l
        .runs
        .iter()
        .find(|r| l.run_family(r) == CODE_FAMILY)
        .unwrap();
    assert_eq!(l.run_text(&doc, code), "mono");
    assert_eq!(code.size, 20.0);
}

#[test]
fn link_color_and_target() {
    let (doc, l) = lay2("[click](https://a.tld)", 800.0);
    let t = Theme::default_dark();
    let link = l
        .runs
        .iter()
        .find(|r| l.run_link(&doc, r).is_some())
        .unwrap();
    assert_eq!(link.color, t.text.link);
    assert_eq!(l.run_link(&doc, link), Some("https://a.tld"));
}

#[test]
fn code_block_panel_and_highlighting() {
    let mut doc = markdown::parse("```rust\nfn main() {\n    let s = \"hi\";\n}\n```");
    highlight_all(&mut doc);
    let l = lay_doc(&doc, 800.0, &mut fonts());
    let t = Theme::default_dark();
    assert!(l.rects.iter().any(|r| r.color == t.blocks.code_bg));
    assert!(l.rects.iter().any(|r| r.color == t.blocks.code_border));
    let kw = l
        .runs
        .iter()
        .find(|r| r.color == t.syntax.keyword)
        .expect("keyword-colored run");
    assert_eq!(l.run_family(kw), CODE_FAMILY);
    assert!(l.runs.iter().any(|r| r.color == t.syntax.string));
    let rows: std::collections::BTreeSet<i64> = l.runs.iter().map(|r| r.y as i64).collect();
    assert!(rows.len() >= 3, "one row per source line, got {rows:?}");
}

#[test]
fn unhighlighted_tail_renders_in_foreground() {
    let mut doc = markdown::parse("```rust\nfn main() {}\nlet x = 1;\n```");
    let source = std::sync::Arc::clone(&doc.source);
    let BlockKind::CodeBlock {
        language, lines, ..
    } = &doc.blocks[0].kind
    else {
        panic!("expected code block")
    };
    let spans = highlight::spans(&source, lines, language.as_deref());
    oryx::style::seams::Table::default().fold(
        &mut doc,
        &Arrival {
            block: 0,
            start_line: 0,
            spans: spans[0..1].to_vec(),
            seam: None,
            converged: false,
            reach: 0,
            speculative: false,
            slow: Vec::new(),
        },
    );
    let l = lay_doc(&doc, 800.0, &mut fonts());
    let t = Theme::default_dark();
    assert!(l.runs.iter().any(|r| r.color == t.syntax.keyword));
    let tail_y = l.runs.iter().map(|r| r.y as i64).max().unwrap();
    assert!(l
        .runs
        .iter()
        .filter(|r| r.y as i64 == tail_y)
        .all(|r| r.color == t.surface.foreground));
}

#[test]
fn recolor_in_place_matches_full_relayout() {
    let source = "# Title\n\nintro paragraph\n\n\
        ```rust\nfn main() {\n    let s = \"hi\";\n}\n```\n\ntail paragraph";
    let mut doc = markdown::parse(source);
    let mut store = fonts();
    let mut lazy = lay_doc(&doc, 800.0, &mut store);
    highlight_all(&mut doc);
    let block = doc
        .blocks
        .iter()
        .position(|b| matches!(b.kind, BlockKind::CodeBlock { .. }))
        .unwrap();
    recolor_code_lines(
        &mut lazy,
        &doc,
        &Theme::default_dark(),
        &mut store,
        &cfg(),
        block,
        0..3,
    );
    let full = lay_doc(&doc, 800.0, &mut store);
    assert_eq!(lazy.runs, full.runs);
    assert_eq!(lazy.height, full.height);
}

#[test]
fn recolor_in_chunks_matches_full_relayout() {
    let mut source = String::from("```rust\n");
    for i in 0..11 {
        source.push_str(&format!("let value_{i} = {i}; // note {i}\n"));
    }
    source.push_str(&format!(
        "let long = \"{}\"; // wraps\n```",
        "x".repeat(200)
    ));
    let mut doc = markdown::parse(source.as_str());
    let mut store = fonts();
    let mut lazy = lay_doc(&doc, 500.0, &mut store);
    highlight_all(&mut doc);
    let theme = Theme::default_dark();
    recolor_code_lines(&mut lazy, &doc, &theme, &mut store, &cfg(), 0, 0..5);
    recolor_code_lines(&mut lazy, &doc, &theme, &mut store, &cfg(), 0, 5..12);
    let full = lay_doc(&doc, 500.0, &mut store);
    assert_eq!(lazy.runs, full.runs);
}

#[test]
fn code_lines_wrap_inside_the_panel() {
    let src = "```rust\n// this comment is long enough that it must wrap into more than one visual line at a narrow width\nlet x = 1;\n```";
    let (doc, l) = lay2(src, 420.0);
    let t = Theme::default_dark();
    let panel = l
        .rects
        .iter()
        .find(|r| r.color == t.blocks.code_bg)
        .unwrap();
    let right = panel.x + panel.width;
    for r in l.runs.iter().filter(|r| l.run_family(r) == CODE_FAMILY) {
        assert!(
            r.x + r.width <= right + 0.5,
            "run overflows the panel: {:?}",
            l.run_text(&doc, r)
        );
    }
    let rows: std::collections::BTreeSet<i64> = l.runs.iter().map(|r| r.y as i64).collect();
    assert!(rows.len() >= 3, "expected wrapped rows, got {rows:?}");
    let bottom = l
        .runs
        .iter()
        .map(|r| r.y + DocY::from(1.5 * r.size))
        .fold(0.0, DocY::max);
    assert!(
        panel.y + panel.height >= (bottom - 0.5),
        "panel covers the wrapped lines"
    );
}

#[test]
fn inline_code_gets_pill() {
    let l = lay("with `mono` inside", 800.0);
    let t = Theme::default_dark();
    let run = l
        .runs
        .iter()
        .find(|r| l.run_family(r) == CODE_FAMILY)
        .unwrap();
    let pill = l
        .rects
        .iter()
        .find(|r| r.color == t.text.inline_code_bg)
        .expect("pill rect");
    assert!(pill.x <= run.x && pill.x + pill.width >= run.x + run.width);
}

#[test]
fn a_highlight_on_a_right_to_left_line_keeps_its_pill_whole() {
    // The bidi rules place the final period of the highlight at its left
    // end, as a run of its own; the pill must cover that run too.
    let (doc, l) = lay2("نص عربي ثم ==highlight here.== ثم نهاية.\n", 800.0);
    let t = Theme::default_dark();
    let pills: Vec<&DecoRect> = l
        .rects
        .iter()
        .filter(|r| r.color == t.ui.search_match_bg)
        .collect();
    assert_eq!(pills.len(), 1, "one pill for the highlight");
    let pill = pills[0];
    let mut seen = 0;
    for r in &l.runs {
        let text = l.run_text(&doc, r);
        if text.trim().is_empty() || !"highlight here.".contains(text.trim()) {
            continue;
        }
        seen += 1;
        assert!(
            pill.x <= r.x + 0.5 && pill.x + pill.width >= r.x + r.width - 0.5,
            "the run {text:?} at {} + {} is outside the pill at {} + {}",
            r.x,
            r.width,
            pill.x,
            pill.width
        );
    }
    assert!(
        seen >= 2,
        "the period is a run of its own: {seen} runs seen"
    );
}

#[test]
fn inline_code_on_a_right_to_left_line_is_one_run() {
    // Code is drawn as written: its group is not cut where the bidi
    // rules move its brackets to the other end.
    let (doc, l) = lay2("نص عربي `print()` ثم نهاية.\n", 800.0);
    let code: Vec<&str> = l
        .runs
        .iter()
        .filter(|r| l.run_family(r) == CODE_FAMILY)
        .map(|r| l.run_text(&doc, r))
        .collect();
    assert_eq!(code, vec!["print()"]);
}

#[test]
fn justified_inline_code_on_a_right_to_left_line_does_not_overlap() {
    // With justification on, the words of a code span are groups of
    // their own, so a gap the bidi rules open is cut like any other:
    // a group that kept it would span the bytes of the other words.
    let src = "استخدم `--help` ثم `abc def.` هنا، و **bold words.** في النهاية.\n";
    for w in [800.0, 1000.0] {
        let (doc, l) = lay_justified(src, w);
        let found = overlapping_runs(&l, &doc);
        assert!(found.is_empty(), "runs overlap at {w} wide: {found:?}");
        // A code span without a space is one group whatever the
        // justification, so it is drawn as written there too.
        let code: Vec<&str> = l
            .runs
            .iter()
            .filter(|r| l.run_family(r) == CODE_FAMILY)
            .map(|r| l.run_text(&doc, r))
            .collect();
        assert!(
            code.contains(&"--help"),
            "the code without a space is one run at {w} wide: {code:?}"
        );
        // A run paints its whole text from its x: a byte in two runs is
        // drawn twice, the second time over the other run.
        let mut ranges: Vec<(usize, u32, u32)> = l
            .runs
            .iter()
            .filter_map(|r| match r.text {
                TextRef::Model { start, len } => Some((r.span, start, start + len)),
                TextRef::Side { .. } => None,
            })
            .collect();
        ranges.sort_unstable();
        for pair in ranges.windows(2) {
            let (sa, _, a1) = pair[0];
            let (sb, b0, _) = pair[1];
            assert!(
                sa != sb || b0 >= a1,
                "a byte is covered twice at {w} wide: {:?} then {:?}",
                pair[0],
                pair[1]
            );
        }
    }
}

#[test]
fn quote_indents_with_bar_and_panel() {
    let plain = lay("text", 800.0);
    let quoted = lay("> text", 800.0);
    let deep = lay("> > text", 800.0);
    let t = Theme::default_dark();
    let px = plain.runs[0].x;
    assert!(quoted.runs[0].x >= px + 24.0);
    assert!(deep.runs[0].x >= px + 48.0);
    assert!(quoted.rects.iter().any(|r| r.color == t.blocks.quote_bar));
    assert!(quoted.rects.iter().any(|r| r.color == t.blocks.quote_bg));
    assert_eq!(
        deep.rects
            .iter()
            .filter(|r| r.color == t.blocks.quote_bar)
            .count(),
        2
    );
}

// The box is 0.9 of the font size and the check mark 0.8, so the mark
// fills the box; the web's native box is 0.81 and read small at 1x.
#[test]
fn task_items_draw_checkboxes() {
    let (doc, l) = lay2("- [x] done\n- [ ] todo", 800.0);
    let t = Theme::default_dark();
    let size = cfg().body_size;
    let fill = l
        .rects
        .iter()
        .find(|r| r.color == t.text.link)
        .expect("checked box fill");
    assert!(
        (fill.width - 0.9 * size).abs() < 0.01,
        "box side {}",
        fill.width
    );
    assert_eq!(DocY::from(fill.width), fill.height, "the box is square");
    let outline = l
        .rects
        .iter()
        .find(|r| r.color == t.blocks.rule && r.stroke > 0.0)
        .expect("unchecked box outline");
    assert!(
        (outline.width - 0.9 * size).abs() < 0.01,
        "outline side {}",
        outline.width
    );
    let mark = find_text(&l, &doc, "\u{2713}");
    assert!(
        (mark.size - 0.8 * size).abs() < 0.01,
        "mark size {}",
        mark.size
    );
    let done = find_text(&l, &doc, "done");
    assert!(
        (mark.y - (done.y + 1.0)).abs() < 0.01,
        "the mark sits one pixel below its line's text: mark {} text {}",
        mark.y,
        done.y
    );
}

// The squares are the click's hit targets, the same square that is
// drawn: a point inside each box answers its own block, a point just
// outside the drawn edge and the gutter beside the text answer nothing.
#[test]
fn checkboxes_answer_the_click() {
    let (doc, l) = lay2("- [x] done\n- [ ] todo", 800.0);
    let t = Theme::default_dark();
    let done = find_text(&l, &doc, "done");
    let todo = find_text(&l, &doc, "todo");
    let fill = l
        .rects
        .iter()
        .find(|r| r.color == t.text.link)
        .expect("checked box fill");
    let first = l
        .checkbox_at(fill.x + fill.width / 2.0, fill.y + fill.height / 2.0)
        .expect("the first box answers at its drawn center");
    assert_eq!(
        l.checkbox_at(fill.x - 3.0, fill.y + fill.height / 2.0),
        None,
        "just left of the drawn box is nothing"
    );
    assert_eq!(
        l.checkbox_at(done.x - 14.0, done.y + 6.0),
        Some(first),
        "inside the box beside the text"
    );
    let second = l
        .checkbox_at(todo.x - 14.0, todo.y + 6.0)
        .expect("the second box answers");
    assert_ne!(first, second, "each box names its own block");
    assert!(
        matches!(
            doc.blocks[first].kind,
            BlockKind::ListItem {
                marker: Marker::Task { checked: true, .. },
                ..
            }
        ),
        "the first hit is the checked item"
    );
    assert_eq!(
        l.checkbox_at(done.x + 40.0, done.y + 6.0),
        None,
        "the text is not a checkbox"
    );
}

#[test]
fn ordered_markers_number_text() {
    let (doc, l) = lay2("1. one\n2. two\n3. three", 800.0);
    assert!(l.runs.iter().any(|r| l.run_text(&doc, r) == "3."));
    let one = find_text(&l, &doc, "one");
    let marker = find_text(&l, &doc, "1.");
    assert!(marker.x < one.x);
}

#[test]
fn nested_items_indent_deeper() {
    let (doc, l) = lay2("- outer\n  - inner", 800.0);
    let outer = find_text(&l, &doc, "outer");
    let inner = find_text(&l, &doc, "inner");
    assert!(inner.x >= outer.x + 24.0 - 0.5);
}

#[test]
fn rule_spans_content_width() {
    let l = lay("above\n\n***\n\nbelow", 800.0);
    let t = Theme::default_dark();
    let rule = l
        .rects
        .iter()
        .find(|r| r.color == t.blocks.rule)
        .expect("rule rect");
    assert!((rule.width - 672.0).abs() < 1.0);
}

#[test]
fn underline_and_mark_emit_their_rects() {
    let (doc, l) = lay2("plain <u>lined</u> then <mark>lit</mark> end", 800.0);
    let t = Theme::default_dark();
    let lined = find_text(&l, &doc, "lined");
    assert!(
        l.rects.iter().any(|r| {
            r.color == lined.color
                && r.y > lined.baseline
                && r.y < lined.baseline + DocY::from(0.3 * lined.size)
                && (r.x - lined.x).abs() < 1.0
                && (r.width - lined.width).abs() < 2.0
        }),
        "an underline rect sits under the baseline"
    );
    let lit = find_text(&l, &doc, "lit");
    assert!(
        l.rects.iter().any(|r| {
            r.color == t.ui.search_match_bg && r.x <= lit.x && r.x + r.width >= lit.x + lit.width
        }),
        "a mark background covers the run"
    );
    let plain = find_text(&l, &doc, "plain ");
    assert!(
        (plain.size - lined.size).abs() < 0.01,
        "underline changes no metrics"
    );
}

#[test]
fn closed_details_fold_and_reopen_exactly() {
    let src_closed = "<details>\n<summary>More</summary>\n\n### Hidden Head\n\n\
                      Hidden body text.\n\n</details>\n\nAfter.";
    let mut doc = markdown::parse(src_closed);
    let mut fs = fonts();
    let closed = lay_doc(&doc, 800.0, &mut fs);
    let all: String = closed
        .runs
        .iter()
        .map(|r| closed.run_text(&doc, r))
        .collect();
    assert!(all.contains("More") && all.contains("After."));
    assert!(!all.contains("Hidden"), "closed content emits nothing");
    find_text(&closed, &doc, "\u{25B8}");
    assert!(
        closed.anchors.iter().all(|(a, _)| a != "hidden-head"),
        "a folded heading records no anchor"
    );

    doc.toggle_details(0);
    let reopened = lay_doc(&doc, 800.0, &mut fs);
    let twin = markdown::parse(&*src_closed.replace("<details>", "<details open>"));
    let open = lay_doc(&twin, 800.0, &mut fs);
    assert_eq!(reopened.runs.len(), open.runs.len());
    assert_eq!(reopened.rects.len(), open.rects.len());
    assert!((reopened.height - open.height).abs() < 0.5);
    assert!(reopened.height > closed.height);
    find_text(&reopened, &doc, "\u{25BE}");
    assert!(
        reopened.anchors.iter().any(|(a, _)| a == "hidden-head"),
        "reopening places the anchor"
    );
}

#[test]
fn headerless_html_table_draws_no_header_band() {
    let (doc, l) = lay2(
        "<table><tr><td>alpha</td><td>beta</td></tr>\
         <tr><td>gamma</td><td>delta</td></tr></table>",
        800.0,
    );
    let t = Theme::default_dark();
    assert!(
        l.rects.iter().all(|r| r.color != t.blocks.table_header_bg),
        "no header band"
    );
    assert!(
        l.rects.iter().any(|r| r.color == t.blocks.table_row_alt_bg),
        "second body row keeps its stripe"
    );
    let alpha = find_text(&l, &doc, "alpha");
    let beta = find_text(&l, &doc, "beta");
    assert!(alpha.x < beta.x, "columns increase");
    assert_eq!(alpha.weight, 400, "first row is body, not header");
}

#[test]
fn table_columns_header_and_stripes() {
    let (doc, l) = lay2("|alpha|beta|gamma|\n|-|-|-|\n|a|b|c|\n|d|e|f|", 800.0);
    let t = Theme::default_dark();
    let alpha = find_text(&l, &doc, "alpha");
    let beta = find_text(&l, &doc, "beta");
    let gamma = find_text(&l, &doc, "gamma");
    assert!(alpha.x < beta.x && beta.x < gamma.x, "columns increase");
    assert_eq!(alpha.weight, 700, "header bold");
    assert!(l.rects.iter().any(|r| r.color == t.blocks.table_header_bg));
    assert!(l.rects.iter().any(|r| r.color == t.blocks.table_row_alt_bg));
    assert!(
        l.rects
            .iter()
            .filter(|r| r.color == t.blocks.table_border)
            .count()
            >= 5,
        "grid lines"
    );
    let outline = l
        .rects
        .iter()
        .find(|r| r.color == t.blocks.table_border && r.stroke > 0.0)
        .expect("rounded outline");
    assert!(outline.radius_top > 0.0 && outline.radius_bottom > 0.0);
    let header_bg = l
        .rects
        .iter()
        .find(|r| r.color == t.blocks.table_header_bg)
        .unwrap();
    assert!(header_bg.radius_top > 0.0, "header stripe rounds on top");
    let a = find_text(&l, &doc, "a");
    assert!(a.y > alpha.y, "body row below header");
    assert!((a.x - alpha.x).abs() < 1.0, "same column aligns");
}

/// Every math glyph of a table lies inside one of its row bands.
fn assert_math_in_rows(l: &LayoutDoc) {
    assert!(!l.math_glyphs.is_empty(), "the cell's formula typesets");
    for g in &l.math_glyphs {
        assert!(
            l.table_rows
                .iter()
                .any(|r| r.top - 0.01 <= g.top && g.bottom <= r.bottom + 0.01),
            "glyph {:?} box [{}, {}] inside a row of {:?}",
            g.ch,
            g.top,
            g.bottom,
            l.table_rows
        );
    }
}

/// The table's outline and the x of its column borders.
fn table_frame(l: &LayoutDoc) -> (DecoRect, Vec<f32>) {
    let outline = l
        .rects
        .iter()
        .find(|r| r.stroke > 0.0)
        .copied()
        .expect("the table's outline");
    let mut borders: Vec<f32> = l
        .rects
        .iter()
        .filter(|r| r.stroke == 0.0 && r.width <= 1.5 && r.height > 20.0)
        .map(|r| r.x)
        .collect();
    borders.sort_by(f32::total_cmp);
    (outline, borders)
}

/// A formula in a cell is typeset (Task 355), its escaped characters as
/// glyphs. Before, the cell showed the formula's text, where Task 320 had
/// corrected the escapes.
#[test]
fn a_formula_in_a_cell_is_typeset_with_its_escaped_characters() {
    let (doc, l) = lay2("| cell |\n|---|\n| $15\\%$ and $x\\_1$ |\n", 800.0);
    let chars: Vec<char> = l.math_glyphs.iter().filter_map(|g| g.ch).collect();
    assert!(
        chars.contains(&'%'),
        "the percent sign typeset, got {chars:?}"
    );
    assert!(
        chars.contains(&'_'),
        "the underscore typeset, got {chars:?}"
    );
    assert!(
        l.runs.iter().all(|r| l.run_text(&doc, r) != "15%"),
        "the text fallback is gone"
    );
    assert_math_in_rows(&l);
}

/// A control word as a script's argument is typeset in a cell (claim 10
/// of the hunt of Task 328 read it whole in the text fallback).
#[test]
fn a_formula_in_a_cell_typesets_a_control_word_as_its_script() {
    let l = lay("| a |\n|---|\n| $e^\\pi$ and $90^\\circ$ |\n", 800.0);
    let pi = l
        .math_glyphs
        .iter()
        .find(|g| g.ch == Some('\u{1D70B}'))
        .expect("the italic pi");
    let e = l
        .math_glyphs
        .iter()
        .find(|g| g.ch == Some('\u{1D452}'))
        .expect("the e");
    assert!(pi.size < e.size, "the script smaller than its base");
    assert!(
        l.math_glyphs.iter().any(|g| g.ch == Some('\u{2218}')),
        "the degree ring"
    );
    assert_math_in_rows(&l);
}

/// A formula between two words of a cell sits on their line, on their
/// baseline, as in a paragraph.
#[test]
fn a_formula_in_a_cell_sits_on_the_text_s_line() {
    let (doc, l) = lay2("| a |\n|---|\n| energy $E=mc^2$ inline |\n", 800.0);
    let energy = find_word(&l, &doc, "energy");
    let after = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).contains("inline"))
        .expect("the word after");
    let first = l.math_glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
    let right = l.math_glyphs.iter().map(|g| g.right).fold(0.0, f32::max);
    assert!(
        l.run_text(&doc, energy).ends_with(' ') && first >= energy.x + energy.width - 0.01,
        "the formula after the word and its space"
    );
    assert!(after.x >= right - 0.01, "the next word after the formula");
    assert!(
        l.math_glyphs
            .iter()
            .any(|g| (g.y - energy.baseline).abs() < 2.0),
        "the base glyphs on the text's baseline"
    );
    assert_eq!(l.table_rows.len(), 2);
    assert_math_in_rows(&l);
}

#[test]
fn a_row_grows_to_its_formula() {
    let l = lay("| a |\n|---|\n| plain |\n| $\\frac{a}{b}$ |\n", 800.0);
    assert_eq!(l.table_rows.len(), 3);
    let plain = l.table_rows[1].bottom - l.table_rows[1].top;
    let fraction = l.table_rows[2].bottom - l.table_rows[2].top;
    assert!(
        fraction > plain + 4.0,
        "the fraction's row taller: {fraction} against {plain}"
    );
    assert_math_in_rows(&l);
}

#[test]
fn a_column_is_as_wide_as_its_formula() {
    let (doc, l) = lay2(
        "| a | b |\n|---|---|\n| $\\sum_{i=1}^{n} x_i + y_i$ | t |\n",
        800.0,
    );
    let t = find_text(&l, &doc, "t");
    let right = l.math_glyphs.iter().map(|g| g.right).fold(0.0, f32::max);
    assert!(
        t.x > right,
        "the next column starts after the formula: {} against {right}",
        t.x
    );
    let (outline, borders) = table_frame(&l);
    assert!(right <= outline.x + outline.width);
    assert_eq!(borders.len(), 1);
    assert!(borders[0] >= right, "the border after the formula");
    assert_math_in_rows(&l);
    let row = l.table_rows[1];
    assert!(
        row.bottom - row.top < DocY::from(2.5 * metrics::LINE_HEIGHT * cfg().body_size),
        "the formula on one line of the cell"
    );
}

/// A formula wider than its cell shrinks into it, as a display block
/// wider than the column does.
#[test]
fn a_formula_wider_than_its_cell_shrinks() {
    let body = cfg().body_size;
    let l = lay(
        "| a | b | c |\n|---|---|---|\n| $\\sum_{i=1}^{n} \\frac{x_i + y_i}{z_i} = \\int_0^1 f(x) \\, dx$ | t | u |\n",
        300.0,
    );
    assert_math_in_rows(&l);
    let (outline, borders) = table_frame(&l);
    let left = l.math_glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
    let right = l.math_glyphs.iter().map(|g| g.right).fold(0.0, f32::max);
    assert!(
        right <= outline.x + outline.width + 0.01,
        "inside the table: {right} against {}",
        outline.x + outline.width
    );
    let widest = l.math_glyphs.iter().map(|g| g.size).fold(0.0, f32::max);
    assert!(
        widest < body - 0.5,
        "the glyphs shrunk: {widest} against {body}"
    );
    assert_eq!(borders.len(), 2);
    assert!(
        borders.iter().all(|&b| b <= left || b >= right),
        "the formula crosses no border: {borders:?} against [{left}, {right}]"
    );
}

/// A cell with a formula follows its column's mark: centered under
/// `:-:`, at the right under `--:`, at the left without a mark.
#[test]
fn a_formula_in_an_aligned_column_moves_with_the_cell() {
    let l = lay("| a | b | c |\n|:-:|--:|---|\n| $x$ | $y$ | $z$ |\n", 800.0);
    assert_math_in_rows(&l);
    let (outline, borders) = table_frame(&l);
    assert_eq!(borders.len(), 2);
    let glyph = |c: char| {
        l.math_glyphs
            .iter()
            .find(|g| g.ch == Some(c))
            .unwrap_or_else(|| panic!("{c}"))
    };
    let (x, y, z) = (glyph('\u{1D465}'), glyph('\u{1D466}'), glyph('\u{1D467}'));
    let col_mid = (outline.x + borders[0]) / 2.0;
    assert!(
        ((x.x + x.right) / 2.0 - col_mid).abs() < 3.0,
        "centered: {} against {col_mid}",
        (x.x + x.right) / 2.0
    );
    assert!(
        borders[1] - y.right > 4.0 && borders[1] - y.right < 12.0,
        "at the right: {} against the border at {}",
        y.right,
        borders[1]
    );
    assert!(
        z.x - borders[1] > 4.0 && z.x - borders[1] < 12.0,
        "at the left: {} against the border at {}",
        z.x,
        borders[1]
    );
}

#[test]
fn an_arabic_cell_with_a_formula_stays_in_its_row() {
    let l = lay("| a |\n|---|\n| مرحبا $x^2$ بالعالم |\n", 800.0);
    assert_math_in_rows(&l);
    let (outline, _) = table_frame(&l);
    for g in &l.math_glyphs {
        assert!(g.x >= outline.x && g.right <= outline.x + outline.width);
    }
}

/// `$$` inside a cell is the cell's formula, in display style: the sum's
/// limits above and below deepen the row. Before, the formula left the
/// cell as a display block before the table.
#[test]
fn a_display_formula_in_a_cell_takes_display_style() {
    let text = lay("| a |\n|---|\n| $\\sum_{i=1}^{n} i$ |\n", 800.0);
    let (doc, display) = lay2("| a |\n|---|\n| $$\\sum_{i=1}^{n} i$$ |\n", 800.0);
    assert_eq!(doc.blocks.len(), 1, "the formula stays in the table");
    assert_eq!(display.table_rows.len(), 2);
    assert_math_in_rows(&display);
    let band = |l: &LayoutDoc| l.table_rows[1].bottom - l.table_rows[1].top;
    assert!(
        band(&display) > band(&text) + 4.0,
        "the limits deepen the row: {} against {}",
        band(&display),
        band(&text)
    );
    assert!(display.math_glyphs.iter().any(|g| g.ch == Some('\u{2211}')));
}

/// An inline formula wider than its column shrinks into it, to half size
/// at least, as a display block does (Task 355 brought the rule for the
/// cells, and a paragraph takes it too).
#[test]
fn a_formula_wider_than_its_column_shrinks() {
    let body = cfg().body_size;
    let l = lay(
        "Text $\\sum_{i=1}^{n} \\frac{x_i + y_i}{z_i} = \\int_0^1 f(x) \\, dx + \\prod_{k} a_k$ after.\n",
        220.0,
    );
    let widest = l.math_glyphs.iter().map(|g| g.size).fold(0.0, f32::max);
    assert!(
        widest < body - 0.5,
        "the glyphs shrunk: {widest} against {body}"
    );
    assert!(widest >= 0.5 * body - 0.5, "not below the floor: {widest}");
    let right = l.math_glyphs.iter().map(|g| g.right).fold(0.0, f32::max);
    assert!(right <= 220.0 + 0.01, "inside the column: {right}");
}

/// Every glyph of a formula carries the box's right edge, as it carries
/// its top and bottom.
#[test]
fn math_glyphs_carry_their_box_s_right_edge() {
    let l = lay("a $x^2 + y$ b\n", 800.0);
    let right = l.math_glyphs[0].right;
    assert!(
        l.math_glyphs.iter().all(|g| g.right == right),
        "one box, one right edge"
    );
    let last_x = l.math_glyphs.iter().map(|g| g.x).fold(0.0, f32::max);
    assert!(right > last_x, "the box ends after the last glyph's origin");
    let left = l.math_glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
    assert!(
        right - left > 2.0 * cfg().body_size,
        "about four symbols wide"
    );
}

/// The math glyph of a layout that renders `c`.
fn glyph_of(l: &LayoutDoc, c: char) -> &MathGlyph {
    l.math_glyphs
        .iter()
        .find(|g| g.ch == Some(c))
        .unwrap_or_else(|| panic!("no glyph for {c}"))
}

/// A table inside a centered or right-aligned division moves with its
/// formulas (the read of Task 355): the line aligner moves the math
/// glyphs as it moves the runs. A paragraph in such a division had the
/// same fault before.
#[test]
fn a_table_in_an_aligned_div_moves_its_formulas() {
    for word in ["center", "right"] {
        let l = lay(
            &format!("<div align=\"{word}\">\n\n| a | b |\n|---|---|\n| $\\frac{{a}}{{b}}$ | t |\n\n</div>\n"),
            800.0,
        );
        let (outline, _) = table_frame(&l);
        assert!(
            outline.x > 200.0,
            "{word}: the table moved to {}",
            outline.x
        );
        assert_math_in_rows(&l);
        for g in &l.math_glyphs {
            assert!(
                g.x >= outline.x && g.right <= outline.x + outline.width + 0.01,
                "{word}: glyph {:?} at [{}, {}] against the table [{}, {}]",
                g.ch,
                g.x,
                g.right,
                outline.x,
                outline.x + outline.width
            );
        }
    }
}

#[test]
fn a_formula_in_a_centered_paragraph_moves_with_its_line() {
    let (doc, l) = lay2(
        "<div align=\"center\">\n\nsome $\\frac{a}{b}$ text\n\n</div>\n",
        800.0,
    );
    let some = find_word(&l, &doc, "some");
    let text = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).contains("text"))
        .expect("the word after");
    let left = l.math_glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
    let right = l.math_glyphs.iter().map(|g| g.right).fold(0.0, f32::max);
    assert!(
        left >= some.x + some.width - 0.01,
        "the fraction after the first word: {left} against {}",
        some.x + some.width
    );
    assert!(
        right <= text.x + 0.01,
        "the fraction before the second word: {right} against {}",
        text.x
    );
}

/// `$$a \over b$$` in a cell is the whole formula in display style: the
/// numerator and the denominator at the body size, as in a block. The
/// read of Task 355 found the denominator at script size when the style
/// was written as a word before the TeX.
#[test]
fn a_display_formula_in_a_cell_keeps_tex_s_sizes_in_an_infix_fraction() {
    let l = lay("| a |\n|---|\n| $$a \\over b$$ |\n", 800.0);
    let (a, b) = (
        glyph_of(&l, '\u{1D44E}').size,
        glyph_of(&l, '\u{1D44F}').size,
    );
    assert!((a - b).abs() < 0.01, "a at {a}, b at {b}");
    assert!(
        (a - cfg().body_size).abs() < 0.01,
        "the numerator at the body size: {a}"
    );
}

/// A cell with an image and a formula shows the image's text, as every
/// cell shows an image. The read of Task 355: the flow would have looked
/// the image up, in the shaping pool's empty cache.
#[test]
fn a_cell_with_an_image_and_a_formula_shows_the_image_s_text() {
    let (doc, l) = lay2("| a |\n|---|\n| ![alt](oryx-test.png) $x$ |\n", 800.0);
    assert!(l.images.is_empty(), "no image placed in a cell");
    find_text(&l, &doc, "alt");
    assert_math_in_rows(&l);
}

/// A hard break before a formula starts a new line, in a cell as in a
/// paragraph. The read of Task 355: the flow let the formula join the
/// line above the break, and an empty line followed.
#[test]
fn a_hard_break_before_a_formula_starts_a_new_line() {
    let lh = metrics::LINE_HEIGHT * cfg().body_size;
    let l = lay("| a |\n|---|\n| $x$<br>$y$ |\n", 800.0);
    let (x, y) = (glyph_of(&l, '\u{1D465}'), glyph_of(&l, '\u{1D466}'));
    assert!(
        y.top >= x.bottom - 0.01,
        "y below x: {} against {}",
        y.top,
        x.bottom
    );
    let band = l.table_rows[1].bottom - l.table_rows[1].top;
    assert!(
        band > DocY::from(1.6 * lh) && band < DocY::from(2.6 * lh),
        "two lines: {band}"
    );

    let (doc, l) = lay2("| a |\n|---|\n| text<br>$y$ |\n", 800.0);
    let text = find_text(&l, &doc, "text");
    let y = glyph_of(&l, '\u{1D466}');
    assert!(
        y.top >= text.y + DocY::from(lh) - 0.01,
        "y below the text: {} against {}",
        y.top,
        text.y + DocY::from(lh)
    );
    let band = l.table_rows[1].bottom - l.table_rows[1].top;
    assert!(band < DocY::from(2.6 * lh), "no empty line: {band}");

    let (doc, l) = lay2("text<br>$y$ after\n", 800.0);
    let text = find_text(&l, &doc, "text");
    let y = glyph_of(&l, '\u{1D466}');
    assert!(
        y.top >= text.y + DocY::from(lh) - 0.01,
        "paragraph: y below the text"
    );
    let after = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).contains("after"))
        .expect("the word after");
    assert!(
        (after.baseline - y.y).abs() < 2.0,
        "the word after on the formula's line: {} against {}",
        after.baseline,
        y.y
    );
}

/// A right-to-left cell with a formula follows its column's mark (the
/// read of Task 355). Under a right mark and under none, the text hugs
/// the right edge and the formula's row stands at the right too; under a
/// center mark the text is centered, and the formula hangs on its line
/// inside the cell, in the flow's order for right-to-left text.
#[test]
fn text_after_a_formula_and_a_hard_break_starts_the_next_line() {
    let lh = metrics::LINE_HEIGHT * cfg().body_size;
    // In a cell: the text below the formula, at the cell's left edge,
    // inside its row.
    let (doc, l) = lay2("| a |\n|---|\n| $x$<br>more |\n", 800.0);
    let (x, more) = (glyph_of(&l, '\u{1D465}'), find_text(&l, &doc, "more"));
    assert!(
        (more.x - x.left).abs() < 1.0,
        "at the left edge: {} against {}",
        more.x,
        x.left
    );
    assert!(more.y >= x.bottom - 0.01, "below the formula");
    assert!(
        more.y + DocY::from(lh) <= l.table_rows[1].bottom + 0.01,
        "inside the row: {} against {}",
        more.y + DocY::from(lh),
        l.table_rows[1].bottom
    );

    // In a paragraph: below its line, at the margin, above the next block.
    let (doc, l) = lay2("Some $x^2$\\\nmore\n\nNext\n", 800.0);
    let (some, more, next) = (
        find_word(&l, &doc, "Some"),
        find_word(&l, &doc, "more"),
        find_word(&l, &doc, "Next"),
    );
    assert!((more.x - some.x).abs() < 1.0, "at the margin: {}", more.x);
    assert!(
        more.y >= some.y + DocY::from(lh) - 0.01,
        "below the first line"
    );
    assert!(
        next.y >= more.y + DocY::from(lh) - 0.01,
        "the next paragraph below: {} against {}",
        next.y,
        more.y + DocY::from(lh)
    );
}

#[test]
fn a_break_that_opens_a_paragraph_leaves_a_blank_line_before_a_formula_too() {
    let lh = metrics::LINE_HEIGHT * cfg().body_size;
    // How far the word "Line" is below the paragraph before it.
    let drop = |source: &str| {
        let (doc, l) = lay2(source, 800.0);
        let y = |word: &str| {
            l.runs
                .iter()
                .find(|r| l.run_text(&doc, r).contains(word))
                .unwrap_or_else(|| panic!("no run with {word:?}"))
                .y
        };
        y("Line") - y("Before")
    };
    let plain = drop("Before\n\n<br>Line one\n");
    let formula = drop("Before\n\n<br>Line one $x$\n");
    assert!(
        (formula - plain).abs() < DocY::from(0.2 * lh),
        "as the paragraph without a formula: {formula} against {plain}"
    );
    let two = drop("Before\n\n<br><br>Line one $x$\n");
    assert!(
        (two - formula - DocY::from(lh)).abs() < DocY::from(0.2 * lh),
        "a second break, a second blank line: {two} against {formula}"
    );
}

#[test]
fn two_hard_breaks_between_two_formulas_leave_a_blank_line() {
    let lh = metrics::LINE_HEIGHT * cfg().body_size;
    let gap = |source: &str| {
        let l = lay(source, 800.0);
        glyph_of(&l, '\u{1D466}').y - glyph_of(&l, '\u{1D465}').y
    };
    let one = gap("| a |\n|---|\n| $x$<br>$y$ |\n");
    let two = gap("| a |\n|---|\n| $x$<br><br>$y$ |\n");
    assert!(
        (two - one - DocY::from(lh)).abs() < DocY::from(0.2 * lh),
        "a line more: {two} against {one}"
    );
    let two = gap("$x$<br><br>$y$\n");
    let one = gap("$x$<br>$y$\n");
    assert!(
        (two - one - DocY::from(lh)).abs() < DocY::from(0.2 * lh),
        "in a paragraph: {two} against {one}"
    );
}

#[test]
fn a_formula_in_a_footnote_definition_is_typeset() {
    let (doc, l) = lay2("Text.[^1]\n\n[^1]: See $\\frac{a}{b}$ here.\n", 800.0);
    assert!(
        l.math_glyphs.iter().any(|g| g.ch == Some('\u{1D44E}')),
        "the numerator is a math glyph"
    );
    assert!(
        l.runs.iter().all(|r| !l.run_text(&doc, r).contains("frac")),
        "no TeX text on the page"
    );
    let (see, here) = (find_word(&l, &doc, "See"), find_word(&l, &doc, "here."));
    let a = glyph_of(&l, '\u{1D44E}');
    assert!(a.x > see.x && a.x < here.x, "the formula between its words");
}

#[test]
fn a_centered_line_counts_a_formula_s_leading_phantom() {
    let x_of = |tex: &str| {
        let l = lay(
            &format!("<div align=\"center\">\n\n{tex} centered\n\n</div>\n"),
            800.0,
        );
        glyph_of(&l, '\u{1D44E}').x
    };
    let (plain, phantom) = (x_of("$a$"), x_of("$\\hphantom{xxxxxxxx}a$"));
    assert!(
        phantom > plain + 10.0,
        "the letter moves right by half the phantom: {phantom} against {plain}"
    );
}

#[test]
fn a_tall_delimiter_is_indexed_by_its_formula_s_box() {
    let l = lay("$$\\Bigg( x \\Bigg)$$\n", 800.0);
    let paren = glyph_of(&l, '(');
    // A strip that only meets the top of the formula's box still finds
    // the delimiter.
    let (head, tail) = l.math_in(paren.top, paren.top + 0.5);
    let found = l.math_glyphs[head]
        .iter()
        .chain(&l.math_glyphs[tail])
        .any(|g| g.ch == Some('('));
    assert!(found, "the delimiter is in the strip at its box's top");
}

#[test]
fn a_right_to_left_cell_with_a_formula_follows_its_column_s_mark() {
    for mark in ["--:", "---", ":-:"] {
        let (doc, l) = lay2(
            &format!("| a | b |\n|{mark}|---|\n| مرحبا $x^2$ بالعالم | t |\n"),
            800.0,
        );
        assert_math_in_rows(&l);
        let (outline, borders) = table_frame(&l);
        assert_eq!(borders.len(), 1);
        let content = (outline.x + 8.0, borders[0] - 8.0);
        let left = l.math_glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
        let right = l.math_glyphs.iter().map(|g| g.right).fold(0.0, f32::max);
        assert!(
            left >= content.0 - 0.01 && right <= content.1 + 0.01,
            "{mark}: the formula [{left}, {right}] inside the content [{}, {}]",
            content.0,
            content.1
        );
        let word = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r).contains("مرحبا"))
            .expect("the first word");
        // The cell is one line, set from the right: the first word,
        // the formula, the second word.
        let after = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r).contains("بالعالم"))
            .expect("the second word");
        assert!(
            after.x + after.width <= left + 0.5 && right <= word.x + 0.5,
            "{mark}: the formula [{left}, {right}] between its words, which end at {} and start at {}",
            after.x + after.width,
            word.x
        );
        if mark == ":-:" {
            let mid = (content.0 + content.1) / 2.0;
            let line = (after.x + word.x + word.width) / 2.0;
            assert!(
                (line - mid).abs() < 4.0,
                "{mark}: the line centered at {line} against {mid}"
            );
        } else {
            assert!(
                content.1 - (word.x + word.width) < 12.0,
                "{mark}: the word at the right: {} against {}",
                word.x + word.width,
                content.1
            );
        }
    }
}

/// The marks of the separator row align the column: `:---:` centers the
/// cell's lines in the column, `---:` puts them against its right edge,
/// `:---` and `---` leave them at the left. The example of SYNTAX.md.
#[test]
fn table_columns_follow_their_alignment_marks() {
    let (doc, l) = lay2(
        "| Left | Center | Right |\n|:-----|:------:|------:|\n| a | b | c |\n| long cells wrap | stripes alternate | columns size to content |\n",
        800.0,
    );
    let t = Theme::default_dark();
    let outline = l
        .rects
        .iter()
        .find(|r| r.color == t.blocks.table_border && r.stroke > 0.0)
        .expect("the outline");
    let mut lines: Vec<f32> = l
        .rects
        .iter()
        .filter(|r| {
            r.color == t.blocks.table_border && r.stroke == 0.0 && r.height > DocY::from(r.width)
        })
        .map(|r| r.x)
        .collect();
    lines.sort_by(f32::total_cmp);
    assert_eq!(lines.len(), 2, "two inner column lines");
    let (x1, x2, x3) = (lines[0], lines[1], outline.x + outline.width);
    let pad = 8.0;
    let a = find_text(&l, &doc, "a");
    let b = find_text(&l, &doc, "b");
    let c = find_text(&l, &doc, "c");
    let header = find_text(&l, &doc, "Center");
    assert!(
        (a.x - (outline.x + pad)).abs() < 1.5,
        "a at the left edge: {} against {}",
        a.x,
        outline.x + pad
    );
    let mid = (x1 + x2) / 2.0;
    assert!(
        (b.x + b.width / 2.0 - mid).abs() < 1.5,
        "b centered: {} against {mid}",
        b.x + b.width / 2.0
    );
    assert!(
        (header.x + header.width / 2.0 - mid).abs() < 1.5,
        "the header is centered too: {} against {mid}",
        header.x + header.width / 2.0
    );
    assert!(
        (c.x + c.width - (x3 - pad)).abs() < 1.5,
        "c at the right edge: {} against {}",
        c.x + c.width,
        x3 - pad
    );
}

#[test]
fn table_cells_wrap_within_capped_columns() {
    let (doc, l) = lay2(
        "|short|this long cell has quite a lot of text and must wrap|\n|-|-|\n|x|y|",
        500.0,
    );
    for r in &l.runs {
        assert!(
            r.x + r.width <= 460.5,
            "run exceeds table bounds: {} {}",
            l.run_text(&doc, r),
            r.x + r.width
        );
    }
    let header_rows: std::collections::BTreeSet<i64> = l
        .runs
        .iter()
        .filter(|r| r.weight == 700)
        .map(|r| r.y as i64)
        .collect();
    assert!(
        header_rows.len() >= 2,
        "long header cell should wrap onto multiple lines: {header_rows:?}"
    );
    let header_cells = l.runs.iter().filter(|r| r.weight == 700).count();
    assert!(header_cells >= 2, "both header cells present");
}

#[test]
fn compact_table_stays_narrow() {
    let l = lay("|a|b|\n|-|-|\n|1|2|", 800.0);
    let t = Theme::default_dark();
    let outline = l
        .rects
        .iter()
        .find(|r| r.color == t.blocks.table_border && r.stroke > 0.0)
        .unwrap();
    assert!(
        outline.width < 250.0,
        "tiny table should not stretch: {}",
        outline.width
    );
}

#[test]
fn dominant_column_grows_into_leftover() {
    let long = "one dominant column with a long descriptive sentence that wants space";
    let l = lay(&format!("|id|note|\n|-|-|\n|1|{long}|"), 800.0);
    let t = Theme::default_dark();
    let outline = l
        .rects
        .iter()
        .find(|r| r.color == t.blocks.table_border && r.stroke > 0.0)
        .unwrap();
    assert!(
        outline.width > 672.0 * 0.8,
        "table with one wordy column should use most of the width: {}",
        outline.width
    );
}

fn lay_with_images(source: &str, width: f32, dir: PathBuf) -> LayoutDoc {
    let doc = markdown::parse(source);
    let mut media = MediaCache::offline(dir);
    layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &cfg(),
        width,
    )
}

#[test]
fn oversized_image_scales_to_content_width() {
    let dir = std::env::temp_dir().join(format!("oryx-laytest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let img = image::RgbaImage::from_pixel(2000, 1000, image::Rgba([10, 20, 30, 255]));
    img.save(dir.join("wide.png")).unwrap();
    let l = lay_with_images("![big](wide.png)", 800.0, dir);
    let place = &l.images[0];
    assert!((place.width - 672.0).abs() < 0.5, "fits content width");
    assert!(
        (place.height - 336.0).abs() < 0.5,
        "aspect preserved: {}",
        place.height
    );
}

#[test]
fn small_image_keeps_natural_size() {
    let dir = std::env::temp_dir().join(format!("oryx-laytest2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let img = image::RgbaImage::from_pixel(100, 50, image::Rgba([10, 20, 30, 255]));
    img.save(dir.join("small.png")).unwrap();
    let l = lay_with_images("![small](small.png)", 800.0, dir);
    assert!((l.images[0].width - 100.0).abs() < 0.5, "no upscaling");
}

#[test]
fn missing_image_becomes_placeholder() {
    let dir = std::env::temp_dir().join("oryx-laytest-none");
    std::fs::create_dir_all(&dir).unwrap();
    let doc = markdown::parse("![the alt text](gone.png)");
    let mut media = MediaCache::offline(dir);
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &cfg(),
        800.0,
    );
    let t = Theme::default_dark();
    assert!(l.images.is_empty());
    assert!(
        l.rects
            .iter()
            .any(|r| r.color == t.blocks.code_border && r.stroke > 0.0),
        "placeholder outline"
    );
    assert!(
        l.runs
            .iter()
            .any(|r| l.run_text(&doc, r).contains("the alt text")),
        "alt text shown"
    );
}

#[test]
fn strike_emits_line_rect() {
    let l = lay("~~gone~~", 800.0);
    let run = &l.runs[0];
    let rect = l
        .rects
        .iter()
        .find(|r| r.y > run.y && r.y < run.y + 33.0)
        .expect("no strike rect");
    assert!((rect.width - run.width).abs() < 1.0);
}

#[test]
fn link_at_returns_target_inside_run() {
    let (doc, l) = lay2("intro [click here](https://a.tld) outro", 800.0);
    let link = l
        .runs
        .iter()
        .find(|r| l.run_link(&doc, r).is_some())
        .unwrap();
    let hit = l.link_at(
        &doc,
        link.x + link.width / 2.0,
        link.y + DocY::from(link.size / 2.0),
    );
    assert_eq!(hit, Some("https://a.tld"));
}

#[test]
fn link_at_returns_none_outside_links() {
    let (doc, l) = lay2("intro [click here](https://a.tld) outro", 800.0);
    let plain = l
        .runs
        .iter()
        .find(|r| l.run_link(&doc, r).is_none())
        .unwrap();
    assert_eq!(l.link_at(&doc, plain.x + 1.0, plain.y + 1.0), None);
    assert_eq!(l.link_at(&doc, -10.0, -10.0), None);
}

#[test]
fn anchor_target_resolves_to_heading_y() {
    let l = lay("# One\n\n[jump](#two-more)\n\n## Two More\n\ntext", 800.0);
    let heading_y = l.anchors.iter().find(|(s, _)| s == "two-more").unwrap().1;
    assert_eq!(l.anchor_y("#two-more"), Some(heading_y));
    assert_eq!(l.anchor_y("#absent"), None);
}

#[test]
fn repeated_headings_resolve_to_their_own_positions() {
    let l = lay("# Gate\n\ntext\n\n# Gate\n\ntext\n\n# Gate\n\ntext", 800.0);
    let first = l.anchor_y("#gate").unwrap();
    let second = l.anchor_y("#gate-1").unwrap();
    let third = l.anchor_y("#gate-2").unwrap();
    assert!(first < second && second < third, "{first} {second} {third}");
}

#[test]
fn consecutive_quoted_blocks_tile_without_gap() {
    let t = Theme::default_dark();
    for source in ["> one\n>\n> two", "> [!CAUTION]\n> one\n>\n> two"] {
        let l = lay(source, 800.0);
        let mut panels: Vec<_> = l
            .rects
            .iter()
            .filter(|r| r.color == t.blocks.quote_bg)
            .collect();
        panels.sort_by(|a, b| a.y.total_cmp(&b.y));
        assert_eq!(panels.len(), 2, "{source}: expected two quote panels");
        assert!(
            panels[0].y + panels[0].height >= panels[1].y - 0.01,
            "{source}: gap between panels: first ends {}, second starts {}",
            panels[0].y + panels[0].height,
            panels[1].y
        );
    }
}

/// The pad of a quote's panel under `config`.
fn quote_pad_of(config: &ViewConfig) -> DocY {
    DocY::from(metrics::QUOTE_PAD * config.body_size * config.zoom)
}

fn lay_with(source: &str, config: &ViewConfig) -> (Document, LayoutDoc) {
    let doc = markdown::parse(source);
    let mut media = MediaCache::offline(PathBuf::from("."));
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        config,
        800.0,
    );
    (doc, l)
}

/// The panels of a page, top and bottom: the rectangles of a quote
/// that touch are one panel.
fn panels_of(l: &LayoutDoc) -> Vec<(DocY, DocY)> {
    let background = Theme::default_dark().blocks.quote_bg;
    let mut spans: Vec<(DocY, DocY)> = l
        .rects
        .iter()
        .filter(|r| r.color == background)
        .map(|r| (r.y, r.y + r.height))
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut panels: Vec<(DocY, DocY)> = Vec::new();
    for (top, bottom) in spans {
        match panels.last_mut() {
            Some(last) if top <= last.1 + 0.01 => last.1 = last.1.max(bottom),
            _ => panels.push((top, bottom)),
        }
    }
    panels
}

/// The top of the first row of text inside a panel and the bottom of
/// its last.
fn text_inside(l: &LayoutDoc, panel: (DocY, DocY)) -> (DocY, DocY) {
    let rows: Vec<(DocY, DocY)> = l
        .runs
        .iter()
        .filter(|r| r.y >= panel.0 - 0.01 && r.y < panel.1)
        .map(|r| (r.y, r.y + DocY::from(l.measures().row(r.size))))
        .collect();
    assert!(!rows.is_empty(), "a panel holds text");
    (
        rows.iter().map(|r| r.0).fold(DocY::MAX, DocY::min),
        rows.iter().map(|r| r.1).fold(DocY::MIN, DocY::max),
    )
}

/// The room a panel has above its first row and under its last.
fn pads_of(l: &LayoutDoc, panel: (DocY, DocY)) -> (DocY, DocY) {
    let (first, last) = text_inside(l, panel);
    (first - panel.0, panel.1 - last)
}

/// The text of a quote or of an alert is not against the edges of its
/// panel: a pad above the first line, the title of an alert when there
/// is one, and the same under the last line.
#[test]
fn a_panel_has_a_pad_above_its_first_line_and_under_its_last() {
    let pad = quote_pad_of(&cfg());
    assert!(pad > 0.0, "the pad is some room");
    for source in [
        "before\n\n> one line\n\nafter",
        "> one\n>\n> two",
        "> [!NOTE]\n> body of the note",
        "> outer\n>\n> > inner",
        "before\n\n> > inner first\n>\n> outer",
        "> - one\n> - two",
        "> # Heading in a quote\n>\n> text",
    ] {
        let l = lay(source, 800.0);
        let panels = panels_of(&l);
        assert_eq!(panels.len(), 1, "{source}: one panel");
        let (above, under) = pads_of(&l, panels[0]);
        assert!((above - pad).abs() < 0.01, "{source}: {above} above");
        assert!((under - pad).abs() < 0.01, "{source}: {under} under");
    }
}

/// The pad is once per panel: two paragraphs of one quote are as far
/// apart as two paragraphs of the page.
#[test]
fn two_blocks_of_one_panel_have_no_pad_between_them() {
    let (quoted_doc, quoted) = lay2("> one\n>\n> two", 800.0);
    let (plain_doc, plain) = lay2("one\n\ntwo", 800.0);
    let pitch =
        |doc: &Document, l: &LayoutDoc| find_text(l, doc, "two").y - find_text(l, doc, "one").y;
    assert_eq!(
        pitch(&quoted_doc, &quoted).to_bits(),
        pitch(&plain_doc, &plain).to_bits()
    );
}

/// The pad is the panel's own: the line spacing does not move it, and
/// it grows with the body size and with the zoom.
#[test]
fn the_pad_of_a_panel_follows_the_body_size_and_no_line_spacing() {
    let source = "before\n\n> [!TIP]\n> first\n>\n> second\n\nafter";
    for percent in [40, 100, 200] {
        for (body_size, zoom) in [(22.0, 1.0), (15.0, 1.25), (30.0, 2.0)] {
            let config = ViewConfig {
                body_size,
                zoom,
                measures: metrics::Measures::spaced(percent),
                ..cfg()
            };
            let pad = quote_pad_of(&config);
            let (_, l) = lay_with(source, &config);
            let panels = panels_of(&l);
            assert_eq!(panels.len(), 1);
            let (above, under) = pads_of(&l, panels[0]);
            let what = format!("{percent}% at {body_size} and a zoom of {zoom}");
            assert!((above - pad).abs() < 0.01, "{what}: {above} above");
            assert!((under - pad).abs() < 0.01, "{what}: {under} under");
        }
    }
}

/// Two panels in a row each have their pads, and are as far apart as
/// two blocks of the page.
#[test]
fn two_panels_in_a_row_each_have_their_pads() {
    let config = cfg();
    let pad = quote_pad_of(&config);
    let l = lay("> [!WARNING]\n> first\n\n> [!TIP]\n> second", 800.0);
    let panels = panels_of(&l);
    assert_eq!(panels.len(), 2, "an alert of another kind opens a panel");
    for panel in &panels {
        let (above, under) = pads_of(&l, *panel);
        assert!((above - pad).abs() < 0.01, "{above} above");
        assert!((under - pad).abs() < 0.01, "{under} under");
    }
    let size = config.body_size * config.zoom;
    let between = config.measures.space_below(size) + config.measures.space_above(None, size);
    let apart = panels[1].0 - panels[0].1;
    assert!((apart - DocY::from(between)).abs() < 0.01, "{apart} apart");
}

/// A code block in a quote has the quote's pad around its own panel.
#[test]
fn a_code_block_that_opens_and_ends_a_panel_is_a_pad_inside_it() {
    let t = Theme::default_dark();
    let pad = quote_pad_of(&cfg());
    let l = lay("before\n\n> ```\n> code\n> ```\n\nafter", 800.0);
    let panels = panels_of(&l);
    assert_eq!(panels.len(), 1);
    let code = l
        .rects
        .iter()
        .find(|r| r.color == t.blocks.code_bg)
        .expect("the code panel");
    let above = code.y - panels[0].0;
    let under = panels[0].1 - (code.y + code.height);
    assert!((above - pad).abs() < 0.01, "{above} above");
    assert!((under - pad).abs() < 0.01, "{under} under");
}

/// The span of a block that opens and ends a panel is the panel's: a
/// jump to the block shows the panel's top, and the window of a big
/// page keeps the block while a row of its panel is in reach.
#[test]
fn the_span_of_a_block_in_a_quote_is_its_panel() {
    let l = lay("before\n\n> one line\n\nafter", 800.0);
    let panels = panels_of(&l);
    let span = l.block_span(1).expect("the quote is placed");
    assert!((span.start - panels[0].0).abs() < 0.01, "{span:?}");
    assert!((span.end - panels[0].1).abs() < 0.01, "{span:?}");
}

/// A long page of panels of each shape: an alert of two paragraphs, a
/// quote that holds a quote, a quote that is a code block.
fn page_of_panels() -> Document {
    let mut source = String::new();
    for i in 0..60 {
        source.push_str(&format!(
            "Paragraph {i} of the page.\n\n\
             > [!NOTE]\n> Note {i}, first paragraph.\n>\n> Second paragraph of note {i}.\n\n\
             > Quote {i}.\n>\n> > A quote inside quote {i}.\n\n\
             > ```\n> code of {i}\n> ```\n\n"
        ));
    }
    markdown::parse(source.as_str())
}

/// The window of a big page builds a block again from the pass's
/// record of it: the title of an alert, the panel and its pads are
/// where the pass put them.
#[test]
fn the_window_of_a_page_of_panels_is_the_page_laid_out_whole() {
    let doc = page_of_panels();
    let mut fonts = fonts();
    let full = lay_doc(&doc, 800.0, &mut fonts);
    let vh = (full.height / 40.0) as f32;
    let last = full.height - DocY::from(vh);
    let mut windowed = windowed_doc(&doc, 800.0, &mut fonts, 0.0, vh);
    assert!(windowed.window_span().is_some(), "retention is bounded");
    for frac in [0.5, 0.13, 1.0, 0.77, 0.0, 0.31] {
        let scroll = last * frac;
        slide_to(&doc, &mut fonts, &mut windowed, scroll, vh);
        assert_band_covered(
            &windowed,
            &full,
            &doc,
            scroll,
            vh,
            &format!("after a slide to {frac}"),
        );
    }
    assert_eq!(windowed.height, full.height);
}

/// An inline image with no pixels draws its alt text inside its box,
/// italic like the block placeholder, so a broken badge says what it
/// was; the box keeps the size a later arrival needs.
#[test]
fn a_missing_inline_image_shows_its_alt_inside_the_box() {
    let (doc, l) = lay2("see ![the badge](gone.png) here", 800.0);
    let img = &l.images[0];
    let run = find_text(&l, &doc, "the badge");
    assert!(run.italic, "the placeholder's style");
    assert!(
        run.x >= img.x && run.x + run.width <= img.x + img.width + 0.5,
        "inside the box: run {}..{} in {}..{}",
        run.x,
        run.x + run.width,
        img.x,
        img.x + img.width
    );
    assert!(
        run.baseline > img.y && run.baseline <= img.y + DocY::from(img.height),
        "on the box's line: baseline {} in {}..{}",
        run.baseline,
        img.y,
        img.y + DocY::from(img.height)
    );
    let t = Theme::default_dark();
    assert!(
        l.rects
            .iter()
            .any(|r| r.color == t.blocks.frontmatter_bg && r.x == img.x && r.y == img.y),
        "the box is filled like the block placeholder"
    );
}

#[test]
fn a_missing_inline_image_without_alt_names_its_file_and_a_long_alt_is_shortened() {
    let (doc, l) = lay2(
        "<p><img src=\"pics/gone.png\" width=\"200\" height=\"40\"> and \
         <img src=\"x.png\" width=\"60\" height=\"24\" alt=\"a rather long alternative text\"></p>",
        800.0,
    );
    assert_eq!(l.images.len(), 2);
    assert!(
        find_text(&l, &doc, "gone.png").width <= 200.0,
        "the file name stands in for an empty alt"
    );
    let narrow = &l.images[1];
    let shortened = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).ends_with('\u{2026}'))
        .expect("a shortened alt ending in an ellipsis");
    assert!(
        shortened.x >= narrow.x && shortened.x + shortened.width <= narrow.x + narrow.width + 0.5,
        "the shortened alt fits the narrow box"
    );
}

#[test]
fn badge_row_centers_and_shares_a_line() {
    let l = lay(
        "<p align=\"center\"><img src=\"a.png\" width=\"40\" height=\"20\"> <img src=\"b.png\" width=\"40\" height=\"20\"></p>",
        800.0,
    );
    assert_eq!(l.images.len(), 2, "two inline images placed");
    assert_eq!(l.images[0].y, l.images[1].y, "badges share a row");
    let left = l.images[0].x;
    let right = l.images[1].x + l.images[1].width;
    let mid = (left + right) / 2.0;
    assert!((mid - 400.0).abs() < 20.0, "row centered, mid {mid}");
}

// A right-aligned block ends where a full line would: the text's right
// edge meets the content's right edge, and a plain block starts at the
// left as before.
#[test]
fn right_aligned_text_ends_at_the_right_edge() {
    let (doc, l) = lay2("plain\n\n<p align=\"right\">\n\nshort\n\n</p>\n", 800.0);
    let plain = find_text(&l, &doc, "plain");
    let short = find_text(&l, &doc, "short");
    let right_edge = 800.0 - plain.x;
    assert!(
        (short.x + short.width - right_edge).abs() < 2.0,
        "ends at {} for an edge at {right_edge}",
        short.x + short.width
    );
    assert!(short.x > plain.x + 300.0, "moved right, x {}", short.x);
}

// A left block inside a centered one starts at the left edge, and the
// centered text around it stays in the middle.
#[test]
fn a_left_block_inside_a_centered_one_starts_at_the_left_edge() {
    let (doc, l) = lay2(
        "plain\n\n<div align=\"center\">\n\nmiddle\n\n<p align=\"left\">\n\nshort\n\n</p>\n\n</div>\n",
        800.0,
    );
    let plain = find_text(&l, &doc, "plain");
    let middle = find_text(&l, &doc, "middle");
    let short = find_text(&l, &doc, "short");
    assert!(
        (short.x - plain.x).abs() < 1.0,
        "at the left, x {}",
        short.x
    );
    let mid = middle.x + middle.width / 2.0;
    assert!((mid - 400.0).abs() < 2.0, "still centered, mid {mid}");
}

// Under a forced right-to-left direction every line sits on the right;
// `align="left"` brings a block back to the left edge and `center` to
// the middle.
#[test]
fn align_left_and_center_hold_under_a_forced_rtl_direction() {
    let (doc, l) = lay_dir(
        "plain\n\n<p align=\"left\">\n\nshort\n\n</p>\n\n<p align=\"center\">\n\nmiddle\n\n</p>\n",
        800.0,
        DirectionMode::Rtl,
    );
    let plain = find_text(&l, &doc, "plain");
    let short = find_text(&l, &doc, "short");
    let middle = find_text(&l, &doc, "middle");
    let margin = 800.0 - (plain.x + plain.width);
    assert!(
        plain.x > 400.0,
        "the plain line sits on the right, x {}",
        plain.x
    );
    assert!(
        (short.x - margin).abs() < 2.0,
        "at the left edge {margin}, x {}",
        short.x
    );
    let mid = middle.x + middle.width / 2.0;
    assert!((mid - 400.0).abs() < 2.0, "centered, mid {mid}");
}

/// The left and right ends of each visual line of `l`, top to bottom.
fn line_spans(l: &LayoutDoc) -> Vec<(f32, f32)> {
    let mut lines: Vec<(DocY, f32, f32)> = Vec::new();
    for r in &l.runs {
        match lines.iter_mut().find(|line| line.0 == r.y) {
            Some(line) => {
                line.1 = line.1.min(r.x);
                line.2 = line.2.max(r.x + r.width);
            }
            None => lines.push((r.y, r.x, r.x + r.width)),
        }
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines
        .into_iter()
        .map(|(_, left, right)| (left, right))
        .collect()
}

/// At a zoom step the row's height is not exact in binary, and
/// cosmic-text adds up the line tops of a paragraph in f32: a line can
/// start a rounding above the bottom of the line before it. Each line
/// of a centered or right-aligned paragraph is still placed on its own
/// (the third read of Task 418, finding 1).
#[test]
fn each_line_of_an_aligned_paragraph_is_placed_on_its_own_at_a_zoom_step() {
    let words: Vec<String> = (0..160)
        .map(|i| format!("{}{i}", "x".repeat([3, 2, 12, 25, 1, 18, 1, 3][i % 8])))
        .collect();
    let text = words.join(" ");
    let mut zoom = 1.0;
    for _ in 0..5 {
        zoom = settings::step_zoom(zoom, settings::ZOOM_STEP);
        let c = ViewConfig { zoom, ..cfg() };
        for (align, at) in [("center", 0.5_f32), ("right", 1.0)] {
            let lay_at = |source: &str| {
                let doc = markdown::parse(source);
                let mut media = MediaCache::offline(PathBuf::from("."));
                layout(
                    &doc,
                    &Theme::default_dark(),
                    &mut fonts(),
                    &mut media,
                    &c,
                    1000.0,
                )
            };
            let one = lay_at(&format!("<p align=\"{align}\">x</p>"));
            let mark = one.runs[0].x + one.runs[0].width * at;
            let lines = line_spans(&lay_at(&format!("<p align=\"{align}\">\n{text}\n</p>\n")));
            assert!(lines.len() > 10, "zoom {zoom}: {} lines", lines.len());
            for (n, (left, right)) in lines.iter().enumerate() {
                let place = left + (right - left) * at;
                assert!(
                    (place - mark).abs() < 1.0,
                    "zoom {zoom}, {align}, line {n}: at {place}, not {mark}"
                );
            }
        }
    }
}

/// The left and right ends of each visual line of block `block` in `l`,
/// top to bottom, its runs and the pills behind its inline code. A
/// raised or lowered run has a top of its own, so the runs are grouped
/// by baseline: a run sits at most 0.3 of the body size above its line's
/// baseline and 0.12 below it, and the next line's baseline is 1.5 body
/// sizes down. A pill is 0.8 of the line high, its middle about 0.35 of
/// the body size above the baseline, and reaches 3 px past its text.
fn line_spans_by_baseline(l: &LayoutDoc, block: usize, body: f32) -> Vec<(f32, f32)> {
    let mut runs: Vec<&TextRun> = l.runs.iter().filter(|r| r.block == block).collect();
    runs.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
    let mut lines: Vec<(DocY, f32, f32)> = Vec::new();
    for r in runs {
        match lines.last_mut() {
            Some(line) if r.baseline - line.0 < DocY::from(0.6 * body) => {
                line.1 = line.1.min(r.x);
                line.2 = line.2.max(r.x + r.width);
            }
            _ => lines.push((r.baseline, r.x, r.x + r.width)),
        }
    }
    for rect in l.rects.iter().filter(|r| r.height < DocY::from(1.5 * body)) {
        let middle = rect.y + rect.height / 2.0;
        // The line's baseline here is its first run's, the highest of
        // the line: a superscript's when one leads.
        if let Some(line) = lines.iter_mut().find(|line| {
            let lowest = line.0 + DocY::from(0.42 * body);
            middle > line.0 - DocY::from(0.9 * body) && middle < lowest
        }) {
            line.1 = line.1.min(rect.x);
            line.2 = line.2.max(rect.x + rect.width);
        }
    }
    lines
        .into_iter()
        .map(|(_, left, right)| (left, right))
        .collect()
}

/// Each line of block `block` of the layout of `body` in a centered and
/// a right-aligned division, against the place of one word aligned the
/// same way. The zooms are 1.0 and five steps up. A line wider than the
/// content stays where it is, as `align_lines` leaves it: a pill reaches
/// 3 px past the text, so a full line that starts or ends with inline
/// code is one.
fn assert_each_aligned_line_in_place(body: &str, notes: &str, base: ViewConfig) {
    let mut zoom = 1.0;
    for step in 0..6 {
        if step > 0 {
            zoom = settings::step_zoom(zoom, settings::ZOOM_STEP);
        }
        let c = ViewConfig {
            zoom,
            ..base.clone()
        };
        for (align, at) in [("center", 0.5_f32), ("right", 1.0)] {
            let lay_at = |source: &str| {
                let doc = markdown::parse(source);
                let mut media = MediaCache::offline(PathBuf::from("."));
                let l = layout(
                    &doc,
                    &Theme::default_dark(),
                    &mut fonts(),
                    &mut media,
                    &c,
                    1000.0,
                );
                (doc, l)
            };
            let (_, one) = lay_at(&format!("<div align=\"{align}\">\n\nx\n\n</div>\n"));
            let mark = one.runs[0].x + one.runs[0].width * at;
            let (_, left_one) = lay_at("x\n");
            let (_, right_one) = lay_at("<div align=\"right\">\n\nx\n\n</div>\n");
            let content = right_one.runs[0].x + right_one.runs[0].width - left_one.runs[0].x;
            let (doc, l) = lay_at(&format!(
                "<div align=\"{align}\">\n\n{body}\n\n</div>\n\n{notes}"
            ));
            let block = doc
                .blocks
                .iter()
                .position(|b| matches!(b.kind, BlockKind::Paragraph { .. }))
                .expect("the aligned paragraph");
            let lines = line_spans_by_baseline(&l, block, c.body_size * zoom);
            assert!(
                lines.len() > 4,
                "zoom {zoom}, {align}: {} lines",
                lines.len()
            );
            let placed = lines
                .iter()
                .enumerate()
                .filter(|(_, (left, right))| right - left <= content + 0.5);
            let mut checked = 0;
            for (n, (left, right)) in placed {
                let place = left + (right - left) * at;
                assert!(
                    (place - mark).abs() < 1.0,
                    "zoom {zoom}, {align}, line {n} of {}: at {place}, not {mark}",
                    lines.len()
                );
                checked += 1;
            }
            assert!(checked > 4, "zoom {zoom}, {align}: {checked} lines placed");
        }
    }
}

/// A raised or lowered run starts above or below its line's top, and its
/// box reached the line before or after it: the paragraph became one
/// group and its short last line was not aligned (the fourth read of
/// Task 418, finding 3).
#[test]
fn superscripts_subscripts_and_footnote_marks_keep_each_aligned_line_in_place() {
    let words: Vec<String> = (0..200)
        .map(|i| match i % 6 {
            0 => format!("x<sup>{i}</sup>"),
            2 => format!("y<sub>{i}</sub>"),
            4 => format!("z[^n{i}]"),
            _ => format!("w{i}"),
        })
        .collect();
    let notes: String = (0..200)
        .filter(|i| i % 6 == 4)
        .map(|i| format!("[^n{i}]: Note {i}.\n"))
        .collect();
    assert_each_aligned_line_in_place(&words.join(" "), &notes, cfg());
}

/// Inline code larger than the body text had a box of 1.5 times its own
/// size, taller than the body's line, which reached the next line (the
/// fourth read of Task 418, finding 4).
#[test]
fn larger_inline_code_keeps_each_aligned_line_in_place() {
    let words: Vec<String> = (0..150)
        .map(|i| match i % 3 {
            0 => format!("`code {i}`"),
            1 => format!("text{i} more"),
            _ => format!("plain{i}"),
        })
        .collect();
    let base = ViewConfig {
        body_size: 14.0,
        code_size: 20.0,
        ..cfg()
    };
    assert_each_aligned_line_in_place(&words.join(" "), "", base);
}

/// The runs whose box was right keep it, to the bit: a plain run of the
/// text, a list's marker and a code line have no rise and a line height
/// of 1.5 times their size, the box `align_lines` read before Task 429.
#[test]
fn plain_runs_markers_and_code_lines_keep_their_box_for_alignment() {
    let doc = markdown::parse(
        "A plain line with **bold** and *italic* words.\n\n- an item\n- another\n\n1. first\n\n```rust\nfn main() {}\n```\n",
    );
    let l = lay_doc(&doc, 800.0, &mut fonts());
    assert!(l.runs.len() > 8, "{} runs", l.runs.len());
    for r in &l.runs {
        assert_eq!(r.rise, 0.0, "{:?}", l.run_text(&doc, r));
        assert_eq!(
            r.line_height.to_bits(),
            (metrics::LINE_HEIGHT * r.size).to_bits(),
            "{:?}",
            l.run_text(&doc, r)
        );
    }
}

/// A book's centered paragraph with superscripts, the common shape of a
/// book's footnote marks, goes through the same alignment.
#[test]
fn a_book_s_centered_paragraph_with_superscripts_keeps_each_line_in_place() {
    let words: Vec<String> = (0..200)
        .map(|i| match i % 5 {
            0 => format!("x<sup>{i}</sup>"),
            2 => format!("y<sub>{i}</sub>"),
            _ => format!("w{i}"),
        })
        .collect();
    let css = "p { text-align: center }";
    let one = lay_book(css, "<html><body><p>x</p></body></html>", 1000.0);
    let mark = one.runs[0].x + one.runs[0].width * 0.5;
    let l = lay_book(
        css,
        &format!("<html><body><p>{}</p></body></html>", words.join(" ")),
        1000.0,
    );
    let lines = line_spans_by_baseline(&l, l.runs[0].block, cfg().body_size);
    assert!(lines.len() > 4, "{} lines", lines.len());
    for (n, (left, right)) in lines.iter().enumerate() {
        let place = (left + right) / 2.0;
        assert!(
            (place - mark).abs() < 1.0,
            "line {n} of {}: at {place}, not {mark}",
            lines.len()
        );
    }
}

/// The text of each visual line of `l`, its runs joined in order, top
/// to bottom, with the line's top.
fn line_texts(l: &LayoutDoc, doc: &Document) -> Vec<(DocY, String)> {
    let mut lines: Vec<(DocY, String)> = Vec::new();
    for r in &l.runs {
        let text = l.run_text(doc, r).trim();
        match lines.iter_mut().find(|line| line.0 == r.y) {
            Some(line) => {
                line.1.push(' ');
                line.1.push_str(text);
            }
            None => lines.push((r.y, text.to_string())),
        }
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines
}

/// A paragraph past the cap of pieces is shaped in chunks. A chunk's
/// last line is shaped again at the head of the next one, so no line
/// ends short where a chunk ends (Task 428).
#[test]
fn a_paragraph_past_the_cap_of_pieces_has_no_short_line_at_its_cuts() {
    let source = vec!["[word](x)"; 2000].join(" ");
    let (doc, l) = lay2(&source, 1000.0);
    let lines = line_texts(&l, &doc);
    let words: Vec<usize> = lines
        .iter()
        .map(|(_, text)| text.split_whitespace().count())
        .collect();
    assert_eq!(words.iter().sum::<usize>(), 2000);
    let full = words[0];
    for (n, count) in words[..words.len() - 1].iter().enumerate() {
        assert_eq!(*count, full, "line {n} holds {count} words, not {full}");
    }
}

/// A plain paragraph is one piece. Over 64 KB it is shaped in chunks
/// cut inside that piece: the runs still read its text once and in
/// order, each line is full but the last, and the rows are evenly
/// spaced (Task 428).
#[test]
fn a_paragraph_of_one_huge_piece_reads_as_one_paragraph() {
    // Numbered words: a run that points at other bytes reads another
    // number.
    let words: Vec<String> = (0..25_000).map(|n| format!("w{n:06}")).collect();
    let source: String = words
        .chunks(16)
        .map(|line| format!("{}\n", line.join(" ")))
        .collect();
    let (doc, l) = lay2(&source, 1000.0);
    let lines = line_texts(&l, &doc);
    let read: Vec<&str> = lines
        .iter()
        .flat_map(|(_, text)| text.split_whitespace())
        .collect();
    assert!(read == words, "the words read back differ from the words");
    let full = lines[0].1.split_whitespace().count();
    for (n, (_, text)) in lines[..lines.len() - 1].iter().enumerate() {
        let count = text.split_whitespace().count();
        assert_eq!(count, full, "line {n} holds {count} words, not {full}");
    }
    let gap = lines[1].0 - lines[0].0;
    for pair in lines.windows(2) {
        assert!(
            (pair[1].0 - pair[0].0 - gap).abs() < 0.01,
            "a gap of {} at {}, not {gap}",
            pair[1].0 - pair[0].0,
            pair[0].0
        );
    }
}

/// The cut of a chunk falls on a character boundary: a cut inside a
/// character of several bytes moves back to its first byte, and the
/// characters read back whole and in order (Task 428).
#[test]
fn a_huge_paragraph_of_wide_characters_reads_back_whole() {
    let line = format!("{}\n", ["été", "€uro", "ﬁn"].repeat(6).join(" "));
    let body = line.repeat(100_000 / line.len());
    // The first chunk ends at 64 KB: a short word in front puts that
    // byte inside a character.
    let source = (1..8)
        .map(|n| format!("{} {body}", "x".repeat(n)))
        .find(|s| !s.is_char_boundary(65_536))
        .unwrap();
    let (doc, l) = lay2(&source, 1000.0);
    let read: String = line_texts(&l, &doc)
        .iter()
        .flat_map(|(_, text)| text.chars().filter(|c| !c.is_whitespace()))
        .collect();
    let written: String = source.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(read == written, "the text read back differs from the text");
}

/// A justified paragraph over 64 KB: each line but the last reaches
/// the right edge, the lines at the cuts of the chunks too (Task 428).
#[test]
fn a_huge_justified_paragraph_keeps_its_lines_justified() {
    let line = format!("{}\n", ["word", "a", "longer", "of"].repeat(5).join(" "));
    let source = line.repeat(120_000 / line.len());
    let doc = markdown::parse(source.as_str());
    let mut media = MediaCache::offline(PathBuf::from("."));
    let c = ViewConfig {
        justify: true,
        ..cfg()
    };
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &c,
        1000.0,
    );
    let lines = line_spans(&l);
    let right = lines[0].1;
    for (n, (_, end)) in lines[..lines.len() - 1].iter().enumerate() {
        assert!(
            (end - right).abs() < 1.0,
            "line {n} ends at {end}, not {right}"
        );
    }
}

/// The number of rows of `l` with a run on the model bytes `from..to`.
fn rows_holding(l: &LayoutDoc, from: u32, to: u32) -> usize {
    let mut tops: Vec<DocY> = l
        .runs
        .iter()
        .filter_map(|r| match r.text {
            TextRef::Model { start, len } if start < to && start + len > from => Some(r.y),
            _ => None,
        })
        .collect();
    tops.sort_by(|a, b| a.total_cmp(b));
    tops.dedup();
    tops.len()
}

/// A cluster of 70 KB, emoji joined by ZWJ, fills the first chunk from
/// its first byte, and no line after the first starts on a byte of its
/// own: the chunk keeps its lines, the next chunk starts at the cut, the
/// layout ends, and each emoji is drawn once (Task 428, finding 1 of its
/// read, and finding 3 of the read of its correction).
#[test]
fn a_joined_emoji_chain_longer_than_a_chunk_is_laid_out_once() {
    let source = format!("{}😀", "😀\u{200d}".repeat(10_000));
    let (_, l) = lay2(&source, 1000.0);
    // Each row of the cluster draws its own emoji: a row dropped or
    // drawn twice changes the sum of the widths.
    let (_, one) = lay2("😀", 1000.0);
    let emoji = one.runs[0].width;
    let drawn: f32 = l.runs.iter().map(|r| r.width).sum();
    assert!(
        (drawn - 10_001.0 * emoji).abs() < emoji / 2.0,
        "the rows draw {drawn} px of emoji, not {}",
        10_001.0 * emoji
    );
    // The rows of one cluster all point at its bytes: the ranges, each
    // taken once and in order, cover the paragraph.
    let mut ranges: Vec<(u32, u32)> = l
        .runs
        .iter()
        .filter_map(|r| match r.text {
            TextRef::Model { start, len } => Some((start, start + len)),
            TextRef::Side { .. } => None,
        })
        .collect();
    ranges.sort();
    ranges.dedup();
    let mut at = 0;
    for (start, end) in ranges {
        assert_eq!(start, at, "bytes {start}..{end} after byte {at}");
        at = end;
    }
    assert_eq!(at as usize, source.len());
}

/// A cluster wider than a line, emoji joined by ZWJ, crosses the cut
/// of a chunk: the next chunk starts at the cluster's first row, and
/// the cluster takes as many rows as alone in a short paragraph, none
/// drawn twice (Task 428, finding 2 of its read).
#[test]
fn a_joined_emoji_chain_across_a_cut_is_drawn_once() {
    let words: String = (0..9_290).map(|n| format!("w{n:05} ")).collect();
    let chain = format!("{}😀", "😀\u{200d}".repeat(199));
    let tail: String = (0..1_000).map(|n| format!(" t{n:05}")).collect();
    assert!(words.len() < 65_536 && words.len() + chain.len() > 65_536);
    let (_, l) = lay2(&format!("{words}{chain}{tail}"), 1000.0);
    let (_, alone) = lay2(&format!("{chain}{tail}"), 1000.0);
    let (at, len) = (words.len() as u32, chain.len() as u32);
    assert_eq!(
        rows_holding(&l, at, at + len),
        rows_holding(&alone, 0, len),
        "the rows of the chain, against the chain alone"
    );
}

/// One unbroken word over 64 KB wraps letter by letter, each row
/// starting on the byte where the row before it ends: a chunk stops at
/// such a row, and no row is short at the cut (Task 428, finding 3 of
/// the read of its correction).
#[test]
fn an_unbroken_word_across_a_cut_has_no_short_row() {
    let source = "a".repeat(100_000);
    let (doc, l) = lay2(&source, 1000.0);
    let lines = line_texts(&l, &doc);
    let full = lines[0].1.len();
    for (n, (_, text)) in lines[..lines.len() - 1].iter().enumerate() {
        assert_eq!(
            text.len(),
            full,
            "row {n} holds {} letters, not {full}",
            text.len()
        );
    }
    let letters: usize = lines.iter().map(|(_, text)| text.len()).sum();
    assert_eq!(letters, source.len());
}

#[test]
fn inline_badge_joins_the_text_line() {
    let (doc, l) = lay2(
        "coverage: <img src=\"c.png\" width=\"40\" height=\"20\">",
        800.0,
    );
    let text = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).contains("coverage"))
        .unwrap();
    let img = &l.images[0];
    assert!(img.x >= text.x + text.width - 1.0, "badge after the text");
    assert!(
        img.y >= text.y - 1.0 && img.y + DocY::from(img.height) <= text.y + 34.0,
        "badge inside the text line box"
    );
}

#[test]
fn linked_inline_image_is_clickable() {
    let (doc, l) = lay2(
        "<p align=\"center\"><a href=\"https://z.tld\"><img src=\"d.png\" width=\"40\" height=\"20\"></a></p>",
        800.0,
    );
    let img = &l.images[0];
    assert_eq!(
        l.link_at(&doc, img.x + 5.0, img.y + 5.0),
        Some("https://z.tld"),
        "image hit box carries the link"
    );
}

#[test]
fn footnote_reference_superscript_and_definitions_last() {
    let t = Theme::default_dark();
    // The definition sits mid-document; layout must still render it last.
    let (doc, l) = lay2("body text[^n]\n\n[^n]: the note itself\n\nmore", 800.0);
    let reference = l
        .runs
        .iter()
        .find(|r| l.run_link(&doc, r) == Some("footnote:n"))
        .expect("reference run");
    assert!(
        (reference.size - 22.0 * 0.7).abs() < 0.5,
        "superscript size"
    );
    assert_eq!(reference.color, t.text.link);
    let body = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).contains("body"))
        .unwrap();
    assert!(
        reference.baseline < body.baseline - 2.0,
        "reference baseline raised"
    );
    let note = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).contains("the note itself"))
        .expect("definition text");
    let more = find_text(&l, &doc, "more");
    assert!(note.y > more.y, "definitions collect at the end");
    let anchor = l.anchor_y("footnote:n").expect("footnote anchor");
    assert!((anchor - note.y).abs() < 60.0);
    assert!(
        l.rects
            .iter()
            .any(|r| r.color == t.blocks.rule && r.y > more.y && r.y < note.y),
        "rule above the definitions"
    );
}

#[test]
fn math_spans_typeset_inline_on_the_baseline() {
    let t = Theme::default_dark();
    let (doc, l) = lay2("energy $E=mc^2$ inline", 800.0);
    assert!(!l.math_glyphs.is_empty(), "the equation typesets");
    let energy = find_word(&l, &doc, "energy");
    let word = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).contains("inline"))
        .expect("the continuation run exists");
    let first = l.math_glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
    let last = l.math_glyphs.iter().map(|g| g.x).fold(0.0, f32::max);
    assert!(
        l.run_text(&doc, energy).ends_with(' ') && first >= energy.x + energy.width - 0.01,
        "the typed space before the equation is in the run before it, gap={}",
        first - (energy.x + energy.width)
    );
    assert!(word.x > last, "before the second word");
    assert!(
        l.math_glyphs
            .iter()
            .any(|g| (g.y - energy.baseline).abs() < 2.0),
        "base glyphs share the text baseline"
    );
    assert!(l
        .math_glyphs
        .iter()
        .all(|g| g.color == t.surface.foreground));
}

#[test]
fn math_block_typesets_centered_without_a_panel() {
    let t = Theme::default_dark();
    let l = lay("$$E=mc^2$$", 800.0);
    assert!(!l.math_glyphs.is_empty(), "the equation typesets");
    assert!(
        l.rects.iter().all(|r| r.color != t.blocks.code_bg),
        "typeset math sits on the page, no panel"
    );
    let min_x = l.math_glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
    let max_x = l.math_glyphs.iter().map(|g| g.x).fold(0.0, f32::max);
    let mid = (min_x + max_x) / 2.0;
    assert!((mid - 400.0).abs() < 40.0, "centered, mid={mid}");
    assert!(l
        .math_glyphs
        .iter()
        .all(|g| g.color == t.surface.foreground));
    let base = l.math_glyphs[0].size;
    assert!(
        l.math_glyphs.iter().any(|g| g.size < base - 1.0),
        "the superscript renders at script size"
    );
}

#[test]
fn wide_display_math_scales_to_fit_and_floors_at_half() {
    let base = cfg().body_size;
    let avail = 800.0 - 2.0 * 0.08 * 800.0;
    let extent = |l: &LayoutDoc| {
        let min_x = l.math_glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
        let max_x = l.math_glyphs.iter().map(|g| g.x).fold(0.0, f32::max);
        (min_x, max_x)
    };
    // Wide enough to need a shrink, not enough to hit the floor.
    let eq = vec!["ab"; 20].join("+");
    let l = lay(&format!("$${eq}$$"), 800.0);
    assert!(!l.math_glyphs.is_empty(), "the equation typesets");
    let size = l.math_glyphs[0].size;
    assert!(size < base - 0.5, "the equation shrank, size={size}");
    assert!(size > base * 0.5 + 0.5, "above the half floor, size={size}");
    assert!(
        l.math_glyphs.iter().all(|g| (g.size - size).abs() < 0.01),
        "one uniform scale over every glyph"
    );
    let (min_x, max_x) = extent(&l);
    assert!(max_x - min_x <= avail + 1.0, "fits the column");
    assert!(max_x - min_x >= avail - 40.0, "shrunk to fit, not further");
    // Past the floor the equation keeps half size and clips.
    let eq = vec!["ab"; 90].join("+");
    let l = lay(&format!("$${eq}$$"), 800.0);
    let size = l.math_glyphs[0].size;
    assert!(
        (size - base * 0.5).abs() < 0.01,
        "the half-size floor holds, size={size}"
    );
    let (min_x, max_x) = extent(&l);
    assert!(
        max_x - min_x > avail + 1.0,
        "below the floor the width overflows and clips"
    );
    assert!(
        min_x >= 0.08 * 800.0 - 1.0,
        "the left edge holds the margin"
    );
}

#[test]
fn math_glyphs_reach_the_pixels() {
    let t = Theme::default_dark();
    let doc = markdown::parse("$$E=mc^2$$");
    let mut media = MediaCache::offline(PathBuf::from("."));
    let mut f = fonts();
    let l = layout(&doc, &t, &mut f, &mut media, &cfg(), 800.0);
    let g = &l.math_glyphs[0];
    let pixels = oryx::paint::band(&l, &doc, &t, &mut f, &mut media, &[], 0.0, 800, 400);
    let bg = t.surface.background;
    let bgpx = oryx::paint::pixel(bg.r, bg.g, bg.b);
    // Ink lands somewhere in the box around the first glyph's baseline.
    let mut inked = false;
    for y in (g.y - DocY::from(g.size)) as usize..(g.y + DocY::from(0.4 * g.size)) as usize {
        for x in g.x as usize..(g.x + 2.0 * g.size) as usize {
            if pixels[y * 800 + x] != bgpx {
                inked = true;
            }
        }
    }
    assert!(inked, "the equation paints ink");
}

#[test]
fn math_fallback_runs_in_courier_and_math_color() {
    let t = Theme::default_dark();
    let (doc, l) = lay2("$$\\foobar + x$$", 800.0);
    let lit = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r) == "\\foobar")
        .expect("literal fallback run");
    assert_eq!(lit.color, t.text.math);
    assert_eq!(l.run_family(lit), CODE_FAMILY);
    assert!(!l.math_glyphs.is_empty(), "the known tail still typesets");
}

/// The runs of a layout whose text is one of `texts`, from left to right.
fn runs_of<'a>(doc: &Document, l: &'a LayoutDoc, texts: &[&str]) -> Vec<&'a TextRun> {
    let mut runs: Vec<&TextRun> = l
        .runs
        .iter()
        .filter(|r| texts.contains(&l.run_text(doc, r)))
        .collect();
    runs.sort_by(|a, b| a.x.total_cmp(&b.x));
    runs
}

/// GitHub issue 22: a character the math font lacks takes the width it
/// is drawn at, so it does not run over the next one. It is text of
/// the formula: the body family and the ink, not the code family and
/// the math color of TeX shown as written.
#[test]
fn characters_the_math_font_lacks_take_the_width_they_are_drawn_at() {
    let t = Theme::default_dark();
    for source in ["$$测试内容$$", "a line with $测试内容$ in it"] {
        let (doc, l) = lay2(source, 800.0);
        let runs = runs_of(&doc, &l, &["测", "试", "内", "容"]);
        assert_eq!(runs.len(), 4, "{source}");
        for pair in runs.windows(2) {
            let gap = pair[1].x - (pair[0].x + pair[0].width);
            assert!(
                gap.abs() < 0.01,
                "{source}: {gap} px between two characters"
            );
        }
        for run in runs {
            assert_eq!(run.color, t.surface.foreground, "{source}");
            assert_eq!(l.run_family(run), BODY_FAMILY, "{source}");
        }
    }
}

/// The sample of the issue: the Chinese text of a `\text{}` ends where
/// "back" starts, and "front" and "back" stay glyphs of the math font.
#[test]
fn a_text_the_math_font_lacks_ends_where_the_next_text_starts() {
    let t = Theme::default_dark();
    let (doc, l) = lay2("$$\\text{front}\\text{测试内容}\\text{back}$$", 800.0);
    let text = runs_of(&doc, &l, &["测试内容"]);
    assert_eq!(text.len(), 1);
    let text = text[0];
    let mut glyphs: Vec<f32> = l.math_glyphs.iter().map(|g| g.x).collect();
    glyphs.sort_by(|a, b| a.total_cmp(b));
    assert_eq!(glyphs.len(), 9, "front and back");
    assert!(glyphs[4] < text.x, "the text is after front");
    let gap = glyphs[5] - (text.x + text.width);
    assert!(gap.abs() < 0.01, "{gap} px between the text and back");
    assert_eq!(text.color, t.surface.foreground);
    assert_eq!(l.run_family(text), BODY_FAMILY);
    // One text holds words of both kinds: the words the math font draws
    // stay its glyphs.
    let (doc, l) = lay2("$$\\text{front 测试 back}$$", 800.0);
    assert_eq!(l.math_glyphs.len(), 9);
    assert_eq!(runs_of(&doc, &l, &["测试"]).len(), 1);
    // A word of both kinds is one run, its Latin letters with it.
    let (doc, l) = lay2("$$\\text{front测试back}$$", 800.0);
    assert!(l.math_glyphs.is_empty());
    let word = runs_of(&doc, &l, &["front测试back"]);
    assert_eq!(word.len(), 1);
    assert_eq!(l.run_family(word[0]), BODY_FAMILY);
}

/// A right-to-left text of a formula is one run, which the shaper
/// orders: its words are not cut at a comma, a digit or a non-joiner,
/// and an emoji is not cut from its skin tone. The read of Task 574.
#[test]
fn a_right_to_left_text_of_a_formula_is_one_run() {
    for text in [
        "שלום, עולם",
        "سنة 808 هـ",
        "می\u{200C}شود",
        "☝\u{1F3FD}",
        "⛹\u{200D}♀\u{FE0F}",
    ] {
        let (doc, l) = lay2(&format!("$$x + \\text{{{text}}} + y$$"), 800.0);
        let runs: Vec<&TextRun> = l.runs.iter().collect();
        assert_eq!(runs.len(), 1, "{text:?}");
        assert_eq!(l.run_text(&doc, runs[0]), text);
        assert_eq!(l.math_glyphs.len(), 4, "{text:?}: x, two signs and y");
        let mut glyphs: Vec<f32> = l.math_glyphs.iter().map(|g| g.x).collect();
        glyphs.sort_by(|a, b| a.total_cmp(b));
        let run = runs[0];
        assert!(
            glyphs[1] < run.x && run.x + run.width < glyphs[2],
            "{text:?}"
        );
    }
}

/// A color of the formula applies to the text the math font lacks.
#[test]
fn a_color_of_the_formula_applies_to_the_text_the_math_font_lacks() {
    let (doc, l) = lay2("$$\\textcolor{red}{\\text{测试}} + \\text{内容}$$", 800.0);
    let red = runs_of(&doc, &l, &["测试"])[0];
    assert_eq!((red.color.r, red.color.g, red.color.b), (255, 0, 0));
    let plain = runs_of(&doc, &l, &["内容"])[0];
    assert_eq!(plain.color, Theme::default_dark().surface.foreground);
}

/// A command Oryx does not know keeps the place it is drawn in, in a
/// code family of any advance: the sign after it is a medium space
/// from its end.
#[test]
fn an_unknown_command_reserves_the_width_it_is_drawn_at() {
    let t = Theme::default_dark();
    for family in [CODE_FAMILY, BODY_FAMILY] {
        let config = ViewConfig {
            code_family: family.to_string(),
            ..cfg()
        };
        let (doc, l) = lay_with("$$\\foobar + x$$", &config);
        let lit = runs_of(&doc, &l, &["\\foobar"])[0];
        assert_eq!(lit.color, t.text.math);
        assert_eq!(l.run_family(lit), family);
        let plus = l.math_glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
        let gap = plus - (lit.x + lit.width);
        let medium = config.body_size * 4.0 / 18.0;
        assert!(
            (gap - medium).abs() < 0.1,
            "{family}: {gap} px against {medium}"
        );
    }
}

#[test]
fn math_rules_paint_anti_aliased() {
    let l = lay("$$\\frac{1}{2}$$", 800.0);
    let bar = l
        .rects
        .iter()
        .find(|r| r.height < 3.0 && r.width > 4.0)
        .expect("the fraction bar");
    assert!(
        bar.anti_alias,
        "math rules join anti-aliased glyphs and must paint the same way"
    );
}

#[test]
fn math_scales_with_zoom() {
    let doc = markdown::parse("$$x^2$$");
    let t = Theme::default_dark();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let mut config = cfg();
    let l1 = layout(&doc, &t, &mut fonts(), &mut media, &config, 800.0);
    config.zoom = 2.0;
    let l2 = layout(&doc, &t, &mut fonts(), &mut media, &config, 800.0);
    let s1 = l1.math_glyphs.iter().map(|g| g.size).fold(0.0, f32::max);
    let s2 = l2.math_glyphs.iter().map(|g| g.size).fold(0.0, f32::max);
    assert!((s2 - 2.0 * s1).abs() < 0.01, "zoom doubles glyph size");
}

#[test]
fn quote_region_paints_without_seam() {
    let t = Theme::default_dark();
    // Fractional zooms move the panel junction across sub-pixel positions;
    // independent edge rounding used to leave an uncovered row at some of
    // them, so the whole sweep must paint solid.
    for zoom in [1.0, 1.03, 1.07, 1.13, 1.17, 1.23, 1.29] {
        let doc = markdown::parse("# Head\n\ntext\n\n> [!CAUTION]\n> one\n>\n> two paragraphs");
        let mut config = cfg();
        config.zoom = zoom;
        let mut media = MediaCache::offline(PathBuf::from("."));
        let l = layout(&doc, &t, &mut fonts(), &mut media, &config, 800.0);
        let panels: Vec<_> = l
            .rects
            .iter()
            .filter(|r| r.color == t.blocks.quote_bg)
            .collect();
        assert_eq!(panels.len(), 2, "zoom {zoom}");
        let top = panels.iter().map(|r| r.y).fold(DocY::MAX, DocY::min);
        let bottom = panels.iter().map(|r| r.y + r.height).fold(0.0, DocY::max);
        let pixels = oryx::paint::band(&l, &doc, &t, &mut fonts(), &mut media, &[], 0.0, 800, 900);
        let bg = t.surface.background;
        let bgpx = oryx::paint::pixel(bg.r, bg.g, bg.b);
        let x = (0.08 * 800.0) as usize + 30;
        for row in (top.ceil() as usize + 1)..(bottom.floor() as usize - 1) {
            assert_ne!(
                pixels[row * 800 + x],
                bgpx,
                "background shows through at zoom {zoom}, row {row}"
            );
        }
    }
}

#[test]
fn alert_titles_bold_and_colored_per_kind() {
    let theme = Theme::default_dark();
    for (tag, title_text, color) in [
        ("NOTE", "Note", theme.alerts.note),
        ("TIP", "Tip", theme.alerts.tip),
        ("IMPORTANT", "Important", theme.alerts.important),
        ("WARNING", "Warning", theme.alerts.warning),
        ("CAUTION", "Caution", theme.alerts.caution),
    ] {
        let (doc, l) = lay2(&format!("> [!{tag}]\n> Body here."), 800.0);
        let title = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r) == title_text)
            .unwrap_or_else(|| panic!("{tag}: no title run"));
        assert_eq!(title.weight, 700, "{tag}");
        assert_eq!(title.color, color, "{tag}");
        let body = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r).contains("Body here"))
            .unwrap();
        assert!(title.y < body.y, "{tag}: title above the body");
        assert!(
            l.rects
                .iter()
                .any(|r| r.color == color && r.width <= 4.0 && r.height > 0.0),
            "{tag}: no bar in the alert color"
        );
    }
}

/// A page laid out with a look of its front matter.
fn lay_front(source: &str, width: f32, look: FrontMatterLook) -> (Document, LayoutDoc) {
    let doc = markdown::parse(source);
    let mut media = MediaCache::offline(PathBuf::from("."));
    let cfg = ViewConfig {
        front_matter: look,
        ..cfg()
    };
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &cfg,
        width,
    );
    (doc, l)
}

/// The runs of the first block, each with its text.
fn front_runs<'a>(doc: &'a Document, l: &'a LayoutDoc) -> Vec<(&'a str, &'a TextRun)> {
    l.runs
        .iter()
        .filter(|run| run.block == 0)
        .map(|run| (l.run_text(doc, run), run))
        .collect()
}

const FRONT: &str = "---\ntitle: Field notes\ntags: [reading, markdown]\nauthor:\n  name: W. M.\n  site: https://example.org/w\nsummary: |\n  First line.\n  Second line.\n---\n\n# Head\n\nBody\n";

#[test]
fn a_front_matter_is_a_table_of_its_keys_and_values() {
    let theme = Theme::default_dark();
    let (doc, l) = lay_front(FRONT, 800.0, FrontMatterLook::Table);
    let runs = front_runs(&doc, &l);
    let texts: Vec<&str> = runs.iter().map(|(text, _)| *text).collect();
    assert_eq!(
        texts,
        [
            "title",
            "Field notes",
            "tags",
            "reading",
            ", ",
            "markdown",
            "author",
            "name",
            "W. M.",
            "site",
            "https://example.org/w",
            "summary",
            "First line.",
            "Second line.",
        ]
    );
    let run = |text: &str| {
        runs.iter()
            .find(|(t, _)| *t == text)
            .map(|(_, run)| *run)
            .unwrap_or_else(|| panic!("no run {text:?}"))
    };
    // The keys in the faint color at the left, the values in the text
    // color in one column.
    for key in ["title", "tags", "author", "summary"] {
        assert_eq!(run(key).color, theme.blocks.frontmatter_fg, "{key}");
        assert_eq!(run(key).x, run("title").x, "{key}");
    }
    for value in [
        "Field notes",
        "reading",
        "W. M.",
        "First line.",
        "Second line.",
    ] {
        assert_eq!(run(value).color, theme.text.body, "{value}");
        assert_eq!(run(value).x, run("Field notes").x, "{value}");
    }
    // The key column is as wide as the widest key, "summary", set in
    // by nothing; the values start past it.
    assert!(run("Field notes").x > run("summary").x + run("summary").width);
    assert!(
        run("Field notes").x < 400.0,
        "the key column is not half the page"
    );
    assert_eq!(run("title").y, run("Field notes").y);
    assert!(run("tags").y > run("title").y);
    // A list on one line.
    assert_eq!(run("reading").y, run("markdown").y);
    assert!(run(", ").x > run("reading").x && run("markdown").x > run(", ").x);
    // Nested keys are set in under their key, a row each.
    assert!(run("name").x > run("author").x);
    assert_eq!(run("name").x, run("site").x);
    assert!(run("name").y > run("author").y && run("site").y > run("name").y);
    // A value on several lines, one under the other.
    assert_eq!(run("summary").y, run("First line.").y);
    assert!(run("Second line.").y > run("First line.").y);
    // A value that is a web address is a link.
    let site = run("https://example.org/w");
    assert_eq!(site.color, theme.text.link);
    assert_eq!(l.run_link(&doc, site), Some("https://example.org/w"));
    assert_eq!(l.run_link(&doc, run("title")), None);
    assert_eq!(l.run_link(&doc, run("Field notes")), None);
    // A place in the table is a place in the file: a run is a slice
    // of its line of the block.
    assert_eq!(run("Field notes").span, 0);
    assert_eq!(run("W. M.").span, 3);
    assert_eq!(run("Second line.").span, 7);
    assert_eq!(run("markdown").span, 1);
    assert!(matches!(
        run("markdown").text,
        TextRef::Model { start: 16, len: 8 }
    ));
    assert_eq!(run(", ").span, usize::MAX, "a comma is no text of the file");
    // A band per row, for the page breaks of the export.
    assert_eq!(
        l.table_rows.iter().filter(|band| band.block == 0).count(),
        6
    );
    let panel = l
        .rects
        .iter()
        .find(|r| r.color == theme.blocks.frontmatter_bg)
        .expect("no frontmatter panel");
    let last = run("Second line.");
    assert!(panel.y + panel.height > last.y + DocY::from(last.size));
    assert!(panel.y + panel.height <= find_text(&l, &doc, "Head").y);
}

#[test]
fn the_text_look_shows_the_lines_of_the_file() {
    let theme = Theme::default_dark();
    let (doc, l) = lay_front(FRONT, 800.0, FrontMatterLook::Text);
    let runs = front_runs(&doc, &l);
    let texts: Vec<&str> = runs.iter().map(|(text, _)| text.trim_start()).collect();
    assert_eq!(
        texts,
        [
            "title: Field notes",
            "tags: [reading, markdown]",
            "author:",
            "name: W. M.",
            "site: https://example.org/w",
            "summary: |",
            "First line.",
            "Second line.",
        ]
    );
    for (line, (text, run)) in runs.iter().enumerate() {
        assert_eq!(run.color, theme.blocks.frontmatter_fg, "{text}");
        assert_eq!(run.span, line, "{text}");
        assert_eq!(l.run_link(&doc, run), None, "{text}");
    }
    // The indentation of a nested key is shown.
    let (author, name) = (&runs[2], &runs[3]);
    assert!(
        name.1.x > author.1.x || name.0.starts_with("  "),
        "{:?} at {} under {:?} at {}",
        name.0,
        name.1.x,
        author.0,
        author.1.x
    );
}

#[test]
fn the_hidden_look_takes_the_first_front_matter_out_and_no_other() {
    let source = "---\ntitle: A\n---\n\nBody\n\n---\nlater: 1\n---\n\nEnd\n";
    let (doc, shown) = lay_front(source, 800.0, FrontMatterLook::Table);
    let (_, hidden) = lay_front(source, 800.0, FrontMatterLook::Hidden);
    assert!(shown.runs.iter().any(|run| run.block == 0));
    assert!(!hidden.runs.iter().any(|run| run.block == 0));
    assert!(hidden.block_span(0).is_none());
    assert!(hidden.height < shown.height);
    // A block between two fences further down stays, as a table.
    let later: Vec<&str> = hidden
        .runs
        .iter()
        .filter(|run| run.block == 2)
        .map(|run| hidden.run_text(&doc, run))
        .collect();
    assert_eq!(later, ["later", "1"]);
    // The page starts as a page with no front matter starts.
    let (bare_doc, bare) = lay2("Body\n\n---\nlater: 1\n---\n\nEnd\n", 800.0);
    assert_eq!(
        find_text(&hidden, &doc, "Body").y,
        find_text(&bare, &bare_doc, "Body").y
    );
    assert_eq!(hidden.height, bare.height);
}

/// The parser takes as a front matter a file that opens with `---`
/// directly over a line of text and has a line `---` further down.
/// Such a block is no list of keys: it stays on the page under the
/// hidden look, so that no text of a page goes out of view.
#[test]
fn the_hidden_look_leaves_a_first_block_that_is_no_list_of_keys() {
    let source = "---\nNotes from the meeting.\n\n---\n\nMore text.\n";
    let (doc, shown) = lay_front(source, 800.0, FrontMatterLook::Table);
    let BlockKind::Frontmatter(matter) = &doc.blocks[0].kind else {
        panic!("the parser takes the block: {:?}", doc.blocks[0].kind)
    };
    assert!(matter.leading && matter.rows().is_none());
    let (_, hidden) = lay_front(source, 800.0, FrontMatterLook::Hidden);
    let lines = |l: &LayoutDoc| -> Vec<String> {
        l.runs
            .iter()
            .filter(|run| run.block == 0)
            .map(|run| l.run_text(&doc, run).to_string())
            .collect()
    };
    assert_eq!(lines(&hidden), ["Notes from the meeting."]);
    assert_eq!(lines(&hidden), lines(&shown));
    assert_eq!(hidden.height, shown.height);
}

/// A query typed in the search bar starts from the view: the first
/// match at the top of the view or under it, among the matches the
/// page shows. A match in the front matter that the hidden look took
/// out of the page, or inside a closed details group, has no place.
#[test]
fn a_query_starts_from_the_view_past_the_matches_the_page_does_not_show() {
    let paragraphs: String = (1..=40)
        .map(|n| format!("Paragraph {n} names the oryx.\n\n"))
        .collect();
    let source = format!("---\ntitle: The oryx\n---\n\n{paragraphs}");
    let (doc, l) = lay_front(&source, 800.0, FrontMatterLook::Hidden);
    let matches = search::matches(&doc, "oryx");
    assert_eq!(matches.len(), 41);
    assert_eq!(matches[0].ordered().0.block, 0, "a match in the block");
    let tops = selection::match_tops(&l, &doc, &matches);
    assert_eq!(
        search::first_from_view(&l, &doc, &matches, tops[20] - 1.0),
        Some(20)
    );
    // Under the last match the search goes around to the first match
    // the page shows.
    assert_eq!(
        search::first_from_view(&l, &doc, &matches, l.height),
        Some(1)
    );
    // With the table, the match of the title is the first of the page.
    let (doc, l) = lay_front(&source, 800.0, FrontMatterLook::Table);
    assert_eq!(search::first_from_view(&l, &doc, &matches, 0.0), Some(0));
    assert_eq!(
        search::first_from_view(&l, &doc, &matches, l.height),
        Some(0)
    );

    let source = format!(
        "<details>\n<summary>Notes</summary>\n\nA folded oryx.\n\n</details>\n\n{paragraphs}"
    );
    let (doc, l) = lay2(&source, 800.0);
    let matches = search::matches(&doc, "oryx");
    assert_eq!(matches.len(), 41);
    assert!(
        !doc.block_visible(matches[0].ordered().0.block),
        "the group is closed"
    );
    let tops = selection::match_tops(&l, &doc, &matches);
    assert_eq!(
        search::first_from_view(&l, &doc, &matches, tops[20] - 1.0),
        Some(20)
    );
    assert_eq!(
        search::first_from_view(&l, &doc, &matches, l.height),
        Some(1)
    );
}

/// A footnote written in the middle of a file is shown at the end of
/// the page. A typed query starts from it only when no match of the
/// body is at the view or under it.
#[test]
fn a_query_starts_from_a_note_only_after_the_matches_of_the_body() {
    let paragraphs: String = (1..=40)
        .map(|n| format!("Paragraph {n} names the oryx.\n\n"))
        .collect();
    let source = format!("Intro.[^1]\n\n[^1]: A note on the oryx.\n\n{paragraphs}");
    let (doc, l) = lay2(&source, 800.0);
    let matches = search::matches(&doc, "oryx");
    assert_eq!(matches.len(), 41);
    let tops = selection::match_tops(&l, &doc, &matches);
    assert!(tops[0] > tops[40], "the note is under the body");
    assert_eq!(
        search::first_from_view(&l, &doc, &matches, tops[20] - 1.0),
        Some(20),
        "a match in view"
    );
    assert_eq!(search::first_from_view(&l, &doc, &matches, 0.0), Some(1));
    assert_eq!(
        search::first_from_view(&l, &doc, &matches, tops[40] + 1.0),
        Some(0),
        "under the body the note is next on the page"
    );
    assert_eq!(
        search::first_from_view(&l, &doc, &matches, l.height),
        Some(1),
        "under the note the search goes around to the top of the page"
    );

    // Two notes written in the other order than the page shows them:
    // the one higher on the page is taken.
    let source = format!(
        "One.[^a] Two.[^b]\n\n[^b]: The second oryx.\n\n[^a]: The first oryx.\n\n{paragraphs}"
    );
    let (doc, l) = lay2(&source, 800.0);
    let matches = search::matches(&doc, "oryx");
    let tops = selection::match_tops(&l, &doc, &matches);
    assert!(tops[1] < tops[0], "the first note is above the second");
    assert_eq!(
        search::first_from_view(&l, &doc, &matches, tops[41] + 1.0),
        Some(1)
    );
}

/// On a page with no footnote, a typed query starts where the rule of
/// before started it: the first match of the file at the view or under
/// it that the page shows, two cells of a table row included.
#[test]
fn a_query_on_a_page_with_no_note_starts_as_before() {
    let mut source = String::from("---\ntitle: The oryx\n---\n\n");
    for n in 1..=12 {
        source.push_str(&format!("Paragraph {n} names the oryx.\n\n"));
        if n % 4 == 0 {
            source.push_str(
                "| Name | Note |\n|---|---|\n| A cell written long enough to wrap over \
                 several lines of its column before it names the oryx | oryx |\n\n",
            );
            source.push_str(
                "<details>\n<summary>The oryx</summary>\n\nA folded oryx.\n\n</details>\n\n",
            );
            source.push_str("> A quoted oryx.\n\n- An oryx in a list.\n\n");
        }
    }
    for look in [FrontMatterLook::Table, FrontMatterLook::Hidden] {
        let (doc, l) = lay_front(&source, 420.0, look);
        let matches = search::matches(&doc, "oryx");
        let tops = selection::match_tops(&l, &doc, &matches);
        assert!(
            tops.windows(2).any(|pair| pair[1] < pair[0]),
            "two cells of a row are not in the order of their tops"
        );
        let shown = |index: usize| {
            tops[index] != oryx::layout::DocY::MAX
                || l.shows(&doc, matches[index].ordered().0.block)
        };
        let mut y = 0.0;
        while y <= l.height + 20.0 {
            let before = (0..matches.len())
                .find(|&index| tops[index] >= y && shown(index))
                .or_else(|| (0..matches.len()).find(|&index| shown(index)));
            assert_eq!(
                search::first_from_view(&l, &doc, &matches, y),
                before,
                "at {y}"
            );
            y += 7.0;
        }
    }
}

/// A query typed while a place waits, and the step after a replace,
/// start from a place of the file: the first match at that place or
/// after it that the page shows.
#[test]
fn a_query_from_a_place_of_the_file_passes_over_what_the_page_does_not_show() {
    let paragraphs: String = (1..=40)
        .map(|n| format!("Paragraph {n} names the oryx.\n\n"))
        .collect();
    let source = format!(
        "{paragraphs}<details>\n<summary>Notes</summary>\n\nA folded oryx.\n\n</details>\n\n{paragraphs}"
    );
    let (doc, l) = lay2(&source, 800.0);
    let matches = search::matches(&doc, "oryx");
    assert_eq!(matches.len(), 81);
    assert!(
        !doc.block_visible(matches[40].ordered().0.block),
        "the group is closed"
    );
    let at = |index: usize| {
        oryx::edit::caret::model_offset(&doc, &matches[index].ordered().0).expect("a place")
    };
    assert_eq!(
        search::first_from_offset(&l, &doc, &matches, at(20)),
        Some(20)
    );
    assert_eq!(
        search::first_from_offset(&l, &doc, &matches, at(20) + 1),
        Some(21)
    );
    assert_eq!(
        search::first_from_offset(&l, &doc, &matches, at(39) + 1),
        Some(41),
        "the match in the closed group is passed over"
    );
    assert_eq!(
        search::first_from_offset(&l, &doc, &matches, source.len()),
        Some(0),
        "past the last match, around to the first"
    );

    let source = format!("---\ntitle: The oryx\n---\n\n{paragraphs}");
    let (doc, l) = lay_front(&source, 800.0, FrontMatterLook::Hidden);
    let matches = search::matches(&doc, "oryx");
    assert_eq!(matches.len(), 41);
    assert_eq!(search::first_from_offset(&l, &doc, &matches, 0), Some(1));
    assert_eq!(
        search::first_from_offset(&l, &doc, &matches, source.len()),
        Some(1)
    );
    assert_eq!(search::first_from_offset(&l, &doc, &[], 0), None);

    // A replace is made in the editor, whose document is one code
    // block that the page shows whole: its step is the one of before.
    let lines: String = (1..=30)
        .map(|n| format!("Line {n} names the oryx.\n"))
        .collect();
    let path = std::env::temp_dir().join("oryx_first_from_offset_test.txt");
    std::fs::write(&path, &lines).unwrap();
    let doc = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let l = lay_doc(&doc, 800.0, &mut fonts());
    let matches = search::matches(&doc, "oryx");
    assert_eq!(matches.len(), 30);
    for index in [0, 7, 29] {
        let at = oryx::edit::caret::model_offset(&doc, &matches[index].ordered().0).unwrap();
        assert_eq!(
            search::first_from_offset(&l, &doc, &matches, at),
            Some(index)
        );
        assert_eq!(
            search::first_from_offset(&l, &doc, &matches, at + 1),
            Some((index + 1) % 30)
        );
    }
}

#[test]
fn a_front_matter_that_is_no_list_of_keys_shows_its_lines() {
    let theme = Theme::default_dark();
    let (doc, l) = lay_front(
        "---\n- a\n- b\n---\n\nBody\n",
        800.0,
        FrontMatterLook::Table,
    );
    let runs = front_runs(&doc, &l);
    let texts: Vec<&str> = runs.iter().map(|(text, _)| *text).collect();
    assert_eq!(texts, ["- a", "- b"]);
    assert!(runs
        .iter()
        .all(|(_, run)| run.color == theme.blocks.frontmatter_fg));
}

#[test]
fn a_place_in_the_table_is_a_place_in_the_file() {
    use oryx::ui::selection::{self, ModelPos, Selection};
    let (doc, l) = lay_front(FRONT, 800.0, FrontMatterLook::Table);
    let mut fonts = fonts();
    let runs = front_runs(&doc, &l);
    let run = |text: &str| {
        runs.iter()
            .find(|(t, _)| *t == text)
            .map(|(_, r)| *r)
            .unwrap()
    };
    let (key, value) = (run("title"), run("Field notes"));
    let at = |byte: usize| ModelPos {
        block: 0,
        span: 0,
        byte,
    };
    // A click in the value lands in the value's bytes of the line
    // `title: Field notes`.
    let click = selection::pos_at(
        &l,
        &doc,
        &mut fonts,
        value.x + value.width * 0.75,
        value.y + 2.0,
    )
    .expect("a place");
    assert_eq!((click.block, click.span), (0, 0));
    assert!((13..18).contains(&click.byte), "{click:?}");
    // A double click takes the word, and its box is a part of the run.
    let word = selection::word_at(&doc, at(8)).expect("a word");
    assert_eq!((word.start, word.end), (at(7), at(12)));
    let boxes = selection::rects(&word, &l, &doc, &mut fonts);
    assert_eq!(boxes.len(), 1, "{boxes:?}");
    let (x, _, width, _) = boxes[0];
    assert!((x - value.x).abs() < 1.0, "{x} at {}", value.x);
    assert!(
        width > 0.0 && width < value.width * 0.6,
        "{width} of {}",
        value.width
    );
    // A triple click takes the row's line.
    let line = selection::paragraph_at(&doc, click).expect("a line");
    assert_eq!((line.start, line.end), (at(0), at(18)));
    // From inside the key to inside the value: a box on each, and the
    // copy is the text of the file between the two ends.
    let across = Selection {
        start: at(2),
        end: at(10),
    };
    assert_eq!(selection::plain_text(&across, &doc), "tle: Fie");
    let boxes = selection::rects(&across, &l, &doc, &mut fonts);
    assert_eq!(boxes.len(), 2, "{boxes:?}");
    assert!(boxes[0].0 > key.x && boxes[0].0 + boxes[0].2 <= key.x + key.width + 1.0);
    assert!((boxes[1].0 - value.x).abs() < 1.0);
    // Over two rows the copy has the line break of the file.
    let rows = Selection {
        start: at(13),
        end: ModelPos {
            block: 0,
            span: 1,
            byte: 14,
        },
    };
    assert_eq!(selection::plain_text(&rows, &doc), "notes\ntags: [reading");
    // A match of the search is boxed on its own letters, at the end of
    // the value here.
    let found = oryx::ui::search::matches(&doc, "notes");
    assert_eq!((found[0].start, found[0].end), (at(13), at(18)));
    let boxes = selection::rects(&found[0], &l, &doc, &mut fonts);
    assert_eq!(boxes.len(), 1, "{boxes:?}");
    let (x, _, width, _) = boxes[0];
    assert!(x > value.x + value.width * 0.4, "{x} in {}", value.x);
    assert!(x + width <= value.x + value.width + 1.0);
}

/// The text look is the panel of before the table: faint lines above
/// the page.
#[test]
fn frontmatter_panel_precedes_all_blocks() {
    let theme = Theme::default_dark();
    let (doc, l) = lay_front(
        "---\ntitle: Oryx\ntags: docs\n---\n\n# Head\n\nBody",
        800.0,
        FrontMatterLook::Text,
    );
    let panel = l
        .rects
        .iter()
        .find(|r| r.color == theme.blocks.frontmatter_bg)
        .expect("no frontmatter panel");
    let meta = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).contains("title: Oryx"))
        .expect("no metadata line");
    assert_eq!(meta.color, theme.blocks.frontmatter_fg);
    let heading = find_text(&l, &doc, "Head");
    assert!(panel.y < heading.y);
    assert!(panel.y + panel.height <= heading.y);
    assert!(meta.y < heading.y);
}

// A resumable pass must place exactly what one pass places, wherever the
// slice boundaries fall.

/// One block of every kind, so a boundary can land between any two of
/// them and every field carried across a boundary is exercised.
const ONE_OF_EACH: &str = r#"---
title: Sweep
tags: layout
---

# Heading

A paragraph with **bold**, *italic*, `code` and a [link](https://example.com).

> Quoted first.
>
> Quoted second.

> [!NOTE]
> An alert body.

- First item
- Second item
  - Nested item
- [ ] Task item

1. Ordered one
2. Ordered two

| Column | Other |
|---|---:|
| a | b |
| c | d |

```rust
fn main() {
    let x = 1;
    println!("{x}");
}
```

---

![missing](nope.png)

$$
x^2 + y_i
$$

Text with a footnote[^1].

[^1]: The definition.
"#;

/// Consecutive quoted blocks and an alert: the panel top is derived from
/// the previous block's trailing space and gap.
const QUOTE_REGION: &str = "Lead in.\n\n> Quoted first.\n>\n> Quoted second.\n\n\
     > [!TIP]\n> Alert body.\n\nTail.";

/// Consecutive list items take the tight gap, not the paragraph gap.
const TIGHT_LIST: &str = "- One\n- Two\n- Three\n\nAfter.";

/// Footnote definitions move to the end under a separator rule.
const FOOTNOTES: &str = "Body[^a] and more[^b].\n\n[^a]: First note.\n\n[^b]: Second note.";

/// A code block long enough that a boundary falls between its lines.
const CODE_LINES: &str =
    "Intro.\n\n```rust\nfn a() {}\nfn b() {}\nfn c() {}\nfn d() {}\n```\n\nOutro.";

fn theme() -> Theme {
    Theme::default_dark()
}

/// Runs `k` steps, then finishes the pass without a deadline.
fn lay_in_two(doc: &Document, width: f32, fonts: &mut FontStore, k: usize) -> LayoutDoc {
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(doc, &cfg(), width);
    for _ in 0..k {
        if layout_step(
            doc,
            &theme(),
            fonts,
            &mut media,
            &cfg(),
            &mut out,
            &mut pass,
        ) {
            break;
        }
    }
    layout_more(
        doc,
        &theme(),
        fonts,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
        None,
    );
    out
}

/// Steps a complete pass takes, which is the number of boundaries to sweep.
fn step_count(doc: &Document, width: f32, fonts: &mut FontStore) -> usize {
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(doc, &cfg(), width);
    let mut steps = 1;
    while !layout_step(
        doc,
        &theme(),
        fonts,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
    ) {
        steps += 1;
    }
    steps
}

fn assert_same(split: &LayoutDoc, whole: &LayoutDoc, at: usize) {
    assert_eq!(split.height, whole.height, "height, boundary after {at}");
    assert_eq!(split.runs, whole.runs, "runs, boundary after {at}");
    assert_eq!(split.rects, whole.rects, "rects, boundary after {at}");
    assert_eq!(split.images, whole.images, "images, boundary after {at}");
    assert_eq!(split.anchors, whole.anchors, "anchors, boundary after {at}");
    assert_eq!(
        split.code_lines, whole.code_lines,
        "code lines, boundary after {at}"
    );
}

/// Every boundary in the document produces the same layout as one pass.
fn assert_sweep(source: &str) {
    let doc = markdown::parse(source);
    let mut fonts = fonts();
    let whole = lay_doc(&doc, 800.0, &mut fonts);
    let steps = step_count(&doc, 800.0, &mut fonts);
    // A sweep over a fixture that takes one step would pass while testing
    // nothing, so the step count is part of the assertion.
    assert!(steps > 2, "fixture sweeps only {steps} boundaries");
    for k in 0..=steps {
        let split = lay_in_two(&doc, 800.0, &mut fonts, k);
        assert_same(&split, &whole, k);
    }
}

#[test]
fn an_unbounded_pass_matches_layout() {
    let doc = markdown::parse(ONE_OF_EACH);
    let mut fonts = fonts();
    let whole = lay_doc(&doc, 800.0, &mut fonts);
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    let done = layout_more(
        &doc,
        &theme(),
        &mut fonts,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
        None,
    );
    assert!(done, "an unbounded pass completes");
    assert_same(&out, &whole, 0);
}

#[test]
fn sweep_over_one_of_each() {
    assert_sweep(ONE_OF_EACH);
}

#[test]
fn sweep_over_a_quote_region() {
    assert_sweep(QUOTE_REGION);
}

#[test]
fn sweep_over_a_tight_list() {
    assert_sweep(TIGHT_LIST);
}

#[test]
fn sweep_over_footnotes() {
    assert_sweep(FOOTNOTES);
}

#[test]
fn sweep_over_code_lines() {
    assert_sweep(CODE_LINES);
}

#[test]
fn a_past_deadline_places_nothing() {
    let doc = markdown::parse(ONE_OF_EACH);
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    let done = layout_more(
        &doc,
        &theme(),
        &mut fonts,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
        Some(Instant::now() - Duration::from_millis(1)),
    );
    assert!(!done, "a past deadline cannot complete the document");
    assert_eq!(out.height, 0.0);
    assert!(out.runs.is_empty());
    assert!(out.rects.is_empty());
    assert!(out.anchors.is_empty());
}

#[test]
fn a_partial_pass_is_a_prefix_of_the_complete_one() {
    let doc = markdown::parse(QUOTE_REGION);
    let mut fonts = fonts();
    let whole = lay_doc(&doc, 800.0, &mut fonts);
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    for k in 0..step_count(&doc, 800.0, &mut fonts) {
        layout_step(
            &doc,
            &theme(),
            &mut fonts,
            &mut media,
            &cfg(),
            &mut out,
            &mut pass,
        );
        assert_eq!(out.runs, whole.runs[..out.runs.len()], "runs after {k}");
        assert_eq!(out.rects, whole.rects[..out.rects.len()], "rects after {k}");
        assert_eq!(
            out.anchors,
            whole.anchors[..out.anchors.len()],
            "anchors after {k}"
        );
    }
}

#[test]
fn height_grows_to_the_complete_height() {
    let doc = markdown::parse(ONE_OF_EACH);
    let mut fonts = fonts();
    let whole = lay_doc(&doc, 800.0, &mut fonts);
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    let mut previous: DocY = 0.0;
    loop {
        let done = layout_step(
            &doc,
            &theme(),
            &mut fonts,
            &mut media,
            &cfg(),
            &mut out,
            &mut pass,
        );
        assert!(out.height >= previous, "height shrank to {}", out.height);
        assert!(out.height <= whole.height, "height passed the complete one");
        previous = out.height;
        if done {
            break;
        }
    }
    assert_eq!(out.height, whole.height);
}

#[test]
fn a_partial_code_panel_covers_the_placed_lines() {
    let doc = markdown::parse(CODE_LINES);
    let mut fonts = fonts();
    let theme = theme();
    let whole = lay_doc(&doc, 800.0, &mut fonts);
    let complete = whole
        .rects
        .iter()
        .find(|r| r.color == theme.blocks.code_bg)
        .expect("no code panel");
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    // The intro paragraph, then two of the four code lines.
    for _ in 0..3 {
        layout_step(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &cfg(),
            &mut out,
            &mut pass,
        );
    }
    let panel = out
        .rects
        .iter()
        .find(|r| r.color == theme.blocks.code_bg)
        .expect("no partial code panel");
    let last = out.runs.last().expect("no placed run");
    let bottom = last.y + DocY::from(metrics::LINE_HEIGHT * last.size);
    assert!(
        panel.y + panel.height >= bottom,
        "panel stops above the lines it holds"
    );
    assert!(
        panel.height < complete.height,
        "a partial panel is already at full height"
    );
}

#[test]
fn a_table_grants_each_column_more_than_its_text_needs() {
    // The measuring pass shapes a cell with no wrap width; the layout pass
    // shapes it inside the column. Font fallback can resolve differently
    // between the two, so a column granted exactly the measured width wraps
    // its cell in a table with room to spare.
    let (doc, l) = lay2(
        "| Shortcut | Action | Notes |\n|---|---|---|\n\
         | Ctrl+F | Find in document | Smart case matching |\n",
        1200.0,
    );
    let pad = 8.0;
    let cell = find_text(&l, &doc, "Find in document");
    let next_column = l
        .runs
        .iter()
        .filter(|r| r.x > cell.x + cell.width)
        .map(|r| r.x)
        .fold(f32::MAX, f32::min);
    let inner = next_column - pad - cell.x;
    assert!(
        inner > cell.width,
        "column holds {inner} for text needing {}",
        cell.width
    );
}

#[test]
fn table_rows_record_their_bands() {
    let doc = markdown::parse("| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |");
    let l = lay_doc(&doc, 800.0, &mut fonts());
    assert_eq!(l.table_rows.len(), 3, "header and two body rows");
    for pair in l.table_rows.windows(2) {
        assert!(pair[0].bottom <= pair[1].top + 0.01, "bands do not overlap");
        assert!(pair[0].bottom > pair[0].top, "a band has height");
    }
}

#[test]
fn an_image_scales_with_the_reading_size() {
    let doc = markdown::parse("![logo](oryx-test.png)");
    let laid = |body: f32| {
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let cfg = ViewConfig {
            body_size: body,
            ..cfg()
        };
        layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts(),
            &mut media,
            &cfg,
            2000.0,
        )
    };
    let reference = laid(oryx::layout::metrics::REFERENCE_BODY);
    let half = laid(oryx::layout::metrics::REFERENCE_BODY / 2.0);
    assert!(!reference.images.is_empty(), "the fixture has an image");
    assert!(
        (half.images[0].width - reference.images[0].width / 2.0).abs() < 0.5,
        "halving the text halves the image"
    );
    assert!(
        (half.images[0].height - reference.images[0].height / 2.0).abs() < 0.5,
        "and keeps its aspect"
    );
}

/// The index answers with a superset of the linear scan and stays a
/// search rather than a scan once the document is indexed.
#[test]
fn the_y_index_never_misses_an_element() {
    let source = std::fs::read_to_string("tests/fixtures/tour.md").unwrap();
    let mut fonts = fonts();
    for width in [420.0, 640.0, 900.0] {
        let mut lay = lay_doc(&markdown::parse(source.as_str()), width, &mut fonts);
        lay.index_more();
        assert!(lay.height > 2000.0, "the tour is tall enough to matter");
        let slices = 37;
        let step = lay.height / DocY::from(slices as f32);
        for i in 0..slices {
            let y0 = step * DocY::from(i as f32);
            let y1 = y0 + 300.0;
            let (head, tail) = lay.runs_in(y0, y1);
            for (index, run) in lay.runs.iter().enumerate() {
                let touches =
                    run.y <= y1 && run.y + DocY::from(metrics::LINE_HEIGHT * run.size) >= y0;
                assert!(
                    !touches || head.contains(&index) || tail.contains(&index),
                    "run {index} missed at width {width} slice {i}"
                );
            }
            assert!(tail.is_empty(), "everything is indexed after index_more");
            assert!(
                head.len() <= lay.runs.len() / 3 + 64,
                "a slice answers {} of {} runs at width {width}",
                head.len(),
                lay.runs.len()
            );
            let (rect_head, rect_tail) = lay.rects_in(y0, y1);
            for (index, rect) in lay.rects.iter().enumerate() {
                let touches = rect.y <= y1 && rect.y + rect.height >= y0;
                assert!(
                    !touches || rect_head.contains(&index) || rect_tail.contains(&index),
                    "rect {index} missed at width {width} slice {i}"
                );
            }
            let (image_head, image_tail) = lay.images_in(y0, y1);
            for (index, image) in lay.images.iter().enumerate() {
                let touches = image.y <= y1 && image.y + DocY::from(image.height) >= y0;
                assert!(
                    !touches || image_head.contains(&index) || image_tail.contains(&index),
                    "image {index} missed at width {width} slice {i}"
                );
            }
        }
    }
}

/// The unindexed tail keeps queries honest between index calls while a
/// resumable pass appends.
#[test]
fn the_y_index_stays_honest_while_a_pass_grows() {
    let source = std::fs::read_to_string("tests/fixtures/tour.md").unwrap();
    let doc = markdown::parse(source.as_str());
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(&doc, &cfg(), 640.0);
    let mut steps = 0usize;
    loop {
        let done = layout_step(
            &doc,
            &theme(),
            &mut fonts,
            &mut media,
            &cfg(),
            &mut out,
            &mut pass,
        );
        steps += 1;
        // Index on a stride so some checks run against a stale index
        // with a real tail.
        if steps.is_multiple_of(11) {
            out.index_more();
        }
        if steps.is_multiple_of(5) || done {
            let (head, tail) = out.runs_in(0.0, out.height);
            for (index, _) in out.runs.iter().enumerate() {
                assert!(
                    head.contains(&index) || tail.contains(&index),
                    "run {index} missed after {steps} steps"
                );
            }
            if out.height > 1500.0 && steps.is_multiple_of(11) {
                let (head, tail) = out.runs_in(0.0, 200.0);
                assert!(
                    head.len() + tail.len() < out.runs.len(),
                    "a slice query mid-pass is not a full scan"
                );
            }
        }
        if done {
            break;
        }
    }
}

/// Lays out a prefix of the source, splices the parse worker's tail the
/// way the app does, and hands back the extended layout with its pass.
fn splice_at(
    source: &str,
    cut: usize,
    width: f32,
    store: &mut FontStore,
) -> (Document, LayoutDoc, oryx::layout::LayoutPass) {
    let mut doc = markdown::parse(&source[..cut]);
    doc.source = std::sync::Arc::from(source);
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut lazy, mut pass) = layout_begin(&doc, &cfg(), width);
    layout_more(
        &doc,
        &Theme::default_dark(),
        store,
        &mut media,
        &cfg(),
        &mut lazy,
        &mut pass,
        None,
    );
    assert!(pass.is_complete(), "the prefix lays out whole");
    let full = markdown::parse(source);
    let Swap::Splice(tail) = stream::swap(&doc.blocks, full.blocks) else {
        panic!("the fixture cut splices")
    };
    doc.blocks.extend(tail);
    assert!(layout_extend(&doc, &mut pass), "a note-free prefix extends");
    layout_more(
        &doc,
        &Theme::default_dark(),
        store,
        &mut media,
        &cfg(),
        &mut lazy,
        &mut pass,
        None,
    );
    (doc, lazy, pass)
}

#[test]
fn an_extended_pass_matches_a_from_scratch_layout() {
    let source = "# Title\n\nintro paragraph\n\n```rust\nfn a() {}\n```\n\n\
        - item one\n- item two\n\ntail paragraph\n\n> a closing quote\n";
    let cut = source.find("- item").expect("the fixture holds a list");
    let mut store = fonts();
    let (doc, lazy, pass) = splice_at(source, cut, 800.0, &mut store);
    assert!(pass.is_complete());
    let scratch = lay_doc(&doc, 800.0, &mut store);
    assert_eq!(lazy.runs, scratch.runs);
    assert_eq!(lazy.rects, scratch.rects);
    assert_eq!(lazy.height, scratch.height);
}

#[test]
fn tail_footnotes_extend_into_the_note_section() {
    let source = "intro paragraph\n\nbody with a note[^1]\n\n[^1]: the note text\n";
    let cut = source.find("body").expect("the fixture holds a body");
    let mut store = fonts();
    let (doc, lazy, _) = splice_at(source, cut, 800.0, &mut store);
    let scratch = lay_doc(&doc, 800.0, &mut store);
    assert_eq!(lazy.runs, scratch.runs);
    assert_eq!(lazy.rects, scratch.rects);
    assert_eq!(lazy.height, scratch.height);
}

#[test]
fn a_prefix_with_placed_footnotes_refuses_extension() {
    let source = "a paragraph with a note[^1]\n\n[^1]: placed early\n\nlate paragraph\n";
    let cut = source.find("late").expect("the fixture holds a tail");
    let mut doc = markdown::parse(&source[..cut]);
    doc.source = std::sync::Arc::from(source);
    let mut store = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut lazy, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    layout_more(
        &doc,
        &Theme::default_dark(),
        &mut store,
        &mut media,
        &cfg(),
        &mut lazy,
        &mut pass,
        None,
    );
    let full = markdown::parse(source);
    let Swap::Splice(tail) = stream::swap(&doc.blocks, full.blocks) else {
        panic!("the fixture cut splices")
    };
    doc.blocks.extend(tail);
    assert!(
        !layout_extend(&doc, &mut pass),
        "a placed note section cannot take body blocks after it"
    );
}

/// A pass that placed its last block in a quote closed the panel
/// there, with the pad under it. When the page grows by a block that
/// goes on with that panel, the pass cannot extend: the pad would stay
/// in the middle of the panel.
#[test]
fn a_prefix_that_closed_a_panel_refuses_a_block_of_that_panel() {
    let source = "intro\n\n> first quote\n\n> second quote\n\ntail\n";
    let cut = source
        .find("> second")
        .expect("the fixture holds a second quote");
    let mut doc = markdown::parse(&source[..cut]);
    doc.source = std::sync::Arc::from(source);
    let mut store = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut lazy, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    layout_more(
        &doc,
        &Theme::default_dark(),
        &mut store,
        &mut media,
        &cfg(),
        &mut lazy,
        &mut pass,
        None,
    );
    assert!(pass.is_complete(), "the prefix lays out whole");
    let full = markdown::parse(source);
    let Swap::Splice(tail) = stream::swap(&doc.blocks, full.blocks) else {
        panic!("the fixture cut splices")
    };
    doc.blocks.extend(tail);
    assert!(
        !layout_extend(&doc, &mut pass),
        "a closed panel cannot take a block that goes on with it"
    );
}

/// The same page cut before the quote, and cut under a quote that a
/// paragraph follows: the pass extends, and the panels have their pads
/// as in a layout made at once.
#[test]
fn an_extension_around_a_panel_matches_a_from_scratch_layout() {
    let source = "intro\n\n> first quote\n\n> second quote\n\ntail\n\n> last quote\n";
    for at in ["> first", "tail", "> last"] {
        let cut = source.find(at).expect("the fixture holds the cut");
        let mut store = fonts();
        let (doc, lazy, pass) = splice_at(source, cut, 800.0, &mut store);
        assert!(pass.is_complete());
        let scratch = lay_doc(&doc, 800.0, &mut store);
        assert_eq!(lazy.runs, scratch.runs, "cut at {at}");
        assert_eq!(lazy.rects, scratch.rects, "cut at {at}");
        assert_eq!(lazy.height, scratch.height, "cut at {at}");
    }
}

#[test]
fn a_mid_pass_extension_matches_a_from_scratch_layout() {
    let source = "# Title\n\none paragraph\n\nanother paragraph\n\nlast paragraph\n";
    let cut = source.find("another").expect("the fixture holds a middle");
    let mut doc = markdown::parse(&source[..cut]);
    doc.source = std::sync::Arc::from(source);
    let mut store = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut lazy, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    layout_step(
        &doc,
        &Theme::default_dark(),
        &mut store,
        &mut media,
        &cfg(),
        &mut lazy,
        &mut pass,
    );
    assert!(!pass.is_complete(), "the prefix is mid-pass");
    let full = markdown::parse(source);
    let Swap::Splice(tail) = stream::swap(&doc.blocks, full.blocks) else {
        panic!("the fixture cut splices")
    };
    doc.blocks.extend(tail);
    assert!(layout_extend(&doc, &mut pass));
    layout_more(
        &doc,
        &Theme::default_dark(),
        &mut store,
        &mut media,
        &cfg(),
        &mut lazy,
        &mut pass,
        None,
    );
    let scratch = lay_doc(&doc, 800.0, &mut store);
    assert_eq!(lazy.runs, scratch.runs);
    assert_eq!(lazy.height, scratch.height);
}

#[test]
fn splice_offsets_positions_and_carried_indices() {
    let mut store = fonts();
    // The target holds unrelated content first, so the splice must shift
    // the carried record indices by the existing lengths, not only the
    // positions.
    let doc_a = markdown::parse("# Alpha\n\na paragraph without code\n\n> quoted\n");
    let mut target = lay_doc(&doc_a, 800.0, &mut store);
    let base_runs = target.runs.len();
    let base_rects = target.rects.len();
    let base_anchors = target.anchors.len();
    let height_a = target.height;

    let mut doc_b = markdown::parse(
        "second heading text\n-------\n\n```rust\nfn main() {}\nlet x = 1;\n```\n\n\
         |a|b|\n|-|-|\n|1|2|\n",
    );
    let mut reference = lay_doc(&doc_b, 800.0, &mut store);
    let mut scratch = lay_doc(&doc_b, 800.0, &mut store);
    let top = 4096.0;
    target.splice(&mut scratch, top);

    assert_eq!(target.height, height_a, "the caller owns the height");
    assert!(scratch.runs.is_empty(), "the scratch drains for reuse");
    assert_eq!(target.runs.len(), base_runs + reference.runs.len());
    for (spliced, direct) in target.runs[base_runs..].iter().zip(&reference.runs) {
        assert_eq!(spliced.text, direct.text);
        assert_eq!(spliced.x, direct.x);
        assert_eq!(spliced.y, direct.y + top);
        assert_eq!(spliced.baseline, direct.baseline + top);
    }
    assert_eq!(target.rects.len(), base_rects + reference.rects.len());
    for (spliced, direct) in target.rects[base_rects..].iter().zip(&reference.rects) {
        assert_eq!(spliced.x, direct.x);
        assert_eq!(spliced.y, direct.y + top);
        assert_eq!(spliced.height, direct.height);
    }
    for (spliced, direct) in target.anchors[base_anchors..]
        .iter()
        .zip(&reference.anchors)
    {
        assert_eq!(spliced.0, direct.0);
        assert_eq!(spliced.1, direct.1 + top);
    }
    assert_eq!(target.table_rows.len(), reference.table_rows.len());
    for (spliced, direct) in target.table_rows.iter().zip(&reference.table_rows) {
        assert_eq!(spliced.top, direct.top + top);
        assert_eq!(spliced.bottom, direct.bottom + top);
    }

    // The code line records must re-shape at the spliced position: a
    // recolor through them lands on the appended runs, moves nothing,
    // and leaves the head untouched.
    highlight_all(&mut doc_b);
    let block = doc_b
        .blocks
        .iter()
        .position(|b| matches!(b.kind, BlockKind::CodeBlock { .. }))
        .expect("the fixture holds code");
    let theme = Theme::default_dark();
    recolor_code_lines(
        &mut reference,
        &doc_b,
        &theme,
        &mut store,
        &cfg(),
        block,
        0..2,
    );
    recolor_code_lines(&mut target, &doc_b, &theme, &mut store, &cfg(), block, 0..2);
    assert_eq!(target.runs.len(), base_runs + reference.runs.len());
    for (spliced, direct) in target.runs[base_runs..].iter().zip(&reference.runs) {
        assert_eq!(spliced.color, direct.color);
        assert_eq!(spliced.text, direct.text);
        assert_eq!(spliced.y, direct.y + top);
    }
    let a_reference = lay_doc(&doc_a, 800.0, &mut store);
    for (kept, direct) in target.runs[..base_runs].iter().zip(&a_reference.runs) {
        assert_eq!(kept.text, direct.text);
        assert_eq!(kept.y, direct.y);
    }
}

/// Three code blocks with prose between them, highlighted in full, for
/// the batch recolor equivalences.
fn batch_fixture() -> (Document, String) {
    let source = "intro paragraph\n\n\
        ```rust\nfn one() {}\nlet a = \"s\";\n```\n\n\
        middle paragraph\n\n\
        ```rust\nfn two() {}\nlet b = 1;\n```\n\n\
        ```python\ndef three():\n    return 3\n```\n\n\
        closing paragraph\n"
        .to_string();
    (markdown::parse(source.as_str()), source)
}

#[test]
fn a_multi_patch_batch_matches_the_sequential_path() {
    let (mut doc, _) = batch_fixture();
    let mut store = fonts();
    let mut batched = lay_doc(&doc, 800.0, &mut store);
    let mut sequential = lay_doc(&doc, 800.0, &mut store);
    highlight_all(&mut doc);
    let blocks: Vec<usize> = doc
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| matches!(b.kind, BlockKind::CodeBlock { .. }))
        .map(|(i, _)| i)
        .collect();
    let theme = Theme::default_dark();
    let patches: Vec<(usize, std::ops::Range<usize>)> = blocks.iter().map(|&b| (b, 0..2)).collect();
    recolor_batch(
        &mut batched,
        &doc,
        &theme,
        &mut store,
        &cfg(),
        &patches,
        None,
    );
    for &b in &blocks {
        recolor_code_lines(&mut sequential, &doc, &theme, &mut store, &cfg(), b, 0..2);
    }
    assert_eq!(batched.runs, sequential.runs);
    let scratch = lay_doc(&doc, 800.0, &mut store);
    assert_eq!(batched.runs, scratch.runs, "and both match a fresh layout");
}

#[test]
fn a_middle_patch_shifts_later_records_like_the_sequential_path() {
    let (mut doc, _) = batch_fixture();
    let mut store = fonts();
    let mut batched = lay_doc(&doc, 800.0, &mut store);
    let mut sequential = lay_doc(&doc, 800.0, &mut store);
    highlight_all(&mut doc);
    let blocks: Vec<usize> = doc
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| matches!(b.kind, BlockKind::CodeBlock { .. }))
        .map(|(i, _)| i)
        .collect();
    let middle = blocks[1];
    let theme = Theme::default_dark();
    recolor_batch(
        &mut batched,
        &doc,
        &theme,
        &mut store,
        &cfg(),
        &[(middle, 0..2)],
        None,
    );
    recolor_code_lines(
        &mut sequential,
        &doc,
        &theme,
        &mut store,
        &cfg(),
        middle,
        0..2,
    );
    assert_eq!(batched.runs, sequential.runs);
    // The record shift is observable through a later recolor: it must
    // land on the last block's runs in both.
    recolor_code_lines(
        &mut batched,
        &doc,
        &theme,
        &mut store,
        &cfg(),
        blocks[2],
        0..2,
    );
    recolor_code_lines(
        &mut sequential,
        &doc,
        &theme,
        &mut store,
        &cfg(),
        blocks[2],
        0..2,
    );
    assert_eq!(batched.runs, sequential.runs);
}

#[test]
fn an_empty_batch_is_a_no_op() {
    let (doc, _) = batch_fixture();
    let mut store = fonts();
    let mut lay = lay_doc(&doc, 800.0, &mut store);
    let before = lay.runs.clone();
    recolor_batch(
        &mut lay,
        &doc,
        &Theme::default_dark(),
        &mut store,
        &cfg(),
        &[],
        None,
    );
    assert_eq!(lay.runs, before);
}

#[test]
fn a_pooled_store_lays_out_identically() {
    let (mut doc, _) = batch_fixture();
    highlight_all(&mut doc);
    let mut template = fonts();
    let seed = template.seed();
    let direct = lay_doc(&doc, 800.0, &mut template);
    let mut pooled = FontStore::pooled(&seed);
    let clone = lay_doc(&doc, 800.0, &mut pooled);
    assert_eq!(direct.runs, clone.runs);
    assert_eq!(direct.rects, clone.rects);
    assert_eq!(direct.height, clone.height);
}

/// Lays out with the shaping pool attached, the way the app will.
fn lay_pooled(
    doc: &Document,
    width: f32,
    store: &mut FontStore,
    pool: &std::sync::Arc<ShapePool>,
) -> LayoutDoc {
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(doc, &cfg(), width);
    pass.attach_pool(std::sync::Arc::clone(pool));
    // Seed with an expired slice, then give the workers a moment, so the
    // pass provably consumes pooled steps instead of racing them.
    layout_more(
        doc,
        &Theme::default_dark(),
        store,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
        Some(Instant::now()),
    );
    let seeded = Instant::now();
    while pool.completed() == 0 && seeded.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(1));
    }
    layout_more(
        doc,
        &Theme::default_dark(),
        store,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
        None,
    );
    out
}

#[test]
fn a_pooled_pass_matches_the_serial_pass() {
    let (mut doc, _) = batch_fixture();
    highlight_all(&mut doc);
    let mut store = fonts();
    let serial = lay_doc(&doc, 800.0, &mut store);
    let pool = std::sync::Arc::new(ShapePool::new(2, &store.seed()));
    let pooled = lay_pooled(&doc, 800.0, &mut store, &pool);
    assert!(pool.completed() > 0, "the pool did real work");
    assert_eq!(serial.runs, pooled.runs);
    assert_eq!(serial.rects, pooled.rects);
    assert_eq!(serial.anchors, pooled.anchors);
    assert_eq!(serial.table_rows, pooled.table_rows);
    assert_eq!(serial.height, pooled.height);
}

#[test]
fn a_pooled_code_file_matches_the_serial_pass() {
    let mut source = String::from("```rust\n");
    for i in 0..120 {
        source.push_str(&format!("let value_{i} = compute({i}); // line {i}\n"));
    }
    source.push_str("```\n");
    let mut doc = markdown::parse(source.as_str());
    highlight_all(&mut doc);
    let mut store = fonts();
    let serial = lay_doc(&doc, 700.0, &mut store);
    let pool = std::sync::Arc::new(ShapePool::new(3, &store.seed()));
    let pooled = lay_pooled(&doc, 700.0, &mut store, &pool);
    assert!(pool.completed() > 0, "the pool shaped code lines");
    assert_eq!(serial.runs, pooled.runs);
    assert_eq!(serial.rects, pooled.rects);
    assert_eq!(serial.height, pooled.height);
}

#[test]
fn an_image_and_alert_document_matches_serial_under_the_pool() {
    // Blocks the pool must refuse: an image block and an alert region.
    // The assembler shapes them itself and the result stays identical.
    let source = "before paragraph\n\n\
        ![a missing image](nowhere.png)\n\n\
        > [!NOTE]\n> the alert body\n\n\
        after paragraph\n";
    let doc = markdown::parse(source);
    let mut store = fonts();
    let serial = lay_doc(&doc, 800.0, &mut store);
    let pool = std::sync::Arc::new(ShapePool::new(2, &store.seed()));
    let pooled = lay_pooled(&doc, 800.0, &mut store, &pool);
    assert_eq!(serial.runs, pooled.runs);
    assert_eq!(serial.rects, pooled.rects);
    assert_eq!(serial.height, pooled.height);
}

#[test]
fn a_stale_pool_generation_reseeds_and_completes() {
    let (mut doc, _) = batch_fixture();
    highlight_all(&mut doc);
    let mut store = fonts();
    let serial = lay_doc(&doc, 800.0, &mut store);
    let pool = std::sync::Arc::new(ShapePool::new(2, &store.seed()));
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    pass.attach_pool(std::sync::Arc::clone(&pool));
    for _ in 0..3 {
        layout_step(
            &doc,
            &Theme::default_dark(),
            &mut store,
            &mut media,
            &cfg(),
            &mut out,
            &mut pass,
        );
    }
    // Another pass claimed the pool in between, the export scenario.
    pool.begin();
    layout_more(
        &doc,
        &Theme::default_dark(),
        &mut store,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
        None,
    );
    assert_eq!(serial.runs, out.runs);
    assert_eq!(serial.height, out.height);
}

#[test]
fn recolor_reports_the_spliced_range() {
    let (mut doc, _) = batch_fixture();
    let mut store = fonts();
    let mut lay = lay_doc(&doc, 800.0, &mut store);
    highlight_all(&mut doc);
    let middle = doc
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| matches!(b.kind, BlockKind::CodeBlock { .. }))
        .map(|(i, _)| i)
        .nth(1)
        .expect("the fixture holds three code blocks");
    let snapshot = lay.runs.clone();
    let theme = Theme::default_dark();
    let (lo, hi, delta) =
        recolor_code_lines(&mut lay, &doc, &theme, &mut store, &cfg(), middle, 0..2)
            .expect("a recolor that changed runs reports its splice");
    assert_eq!(
        lay.runs.len(),
        snapshot.len().wrapping_add_signed(delta),
        "the delta accounts for the length change"
    );
    assert!(lo < hi && hi <= snapshot.len());
    assert_eq!(lay.runs[..lo], snapshot[..lo], "the head is untouched");
    assert_eq!(
        lay.runs[hi.wrapping_add_signed(delta)..],
        snapshot[hi..],
        "the tail moved whole"
    );
    let missing = recolor_code_lines(&mut lay, &doc, &theme, &mut store, &cfg(), 9999, 0..2);
    assert!(missing.is_none(), "a no-op recolor reports nothing");
}

/// The source with its invisible HTML forms cut out: comments, the
/// doctype, CDATA sections, processing instructions. The model never
/// holds them, so no copy can reproduce them.
fn without_invisible_html(source: &str) -> String {
    const FORMS: [(&str, &str); 4] = [
        ("<!--", "-->"),
        ("<![CDATA[", "]]>"),
        ("<?", "?>"),
        ("<!", ">"),
    ];
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(open) = rest.find('<') {
        let (before, from) = rest.split_at(open);
        out.push_str(before);
        let form = FORMS.iter().find(|(opener, _)| from.starts_with(opener));
        match form {
            Some((opener, closer)) => match from[opener.len()..].find(closer) {
                Some(at) => rest = &from[opener.len() + at + closer.len()..],
                None => return out,
            },
            None => {
                out.push('<');
                rest = &from[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The field scenario behind the coverage walk in markdown copy: the
/// showcase collection carries footnote definitions three files in, the
/// notes section lays out last, and a select-all copy must still cover
/// the source tail. Comments and the other invisible HTML forms are
/// the one thing a copy may drop.
#[test]
fn showcase_select_all_markdown_copy_covers_the_whole_source() {
    let mut names: Vec<_> = std::fs::read_dir("tests/showcase")
        .expect("showcase directory")
        .map(|entry| entry.expect("entry").path())
        .collect();
    names.sort();
    let mut source = String::new();
    for path in names {
        source.push_str(&std::fs::read_to_string(path).expect("showcase file"));
    }
    let doc = markdown::parse(source.as_str());
    let sel = oryx::ui::selection::all(&doc).expect("the document selects");
    let md = oryx::ui::selection::markdown(&sel, &doc);
    let visible = without_invisible_html(&source);
    assert!(
        md.len() >= visible.trim_end().len(),
        "the copy dropped {} of {} visible source bytes",
        visible.len().saturating_sub(md.len()),
        visible.len()
    );
}

/// The accessor pins for runs without text: whatever representation a
/// run carries, these answers must not move.
#[test]
fn run_accessors_answer_text_family_and_link() {
    let source = "# Head\n\npara with [tied](https://a.example/x) and `pill` here\n\n```rust\nlet a = 1;\n```\n\n- item one\n\nfoot[^n]\n\n[^n]: note body\n";
    let doc = markdown::parse(source);
    let mut fonts = FontStore::new();
    let lay = lay_doc(&doc, 900.0, &mut fonts);

    let texts: Vec<&str> = lay.runs.iter().map(|r| lay.run_text(&doc, r)).collect();
    let joined = texts.concat();
    assert!(joined.contains("para with "), "got {joined:?}");
    assert!(joined.contains("tied"), "got {joined:?}");
    assert!(joined.contains("let a = 1;"), "got {joined:?}");
    assert!(joined.contains("item one"), "got {joined:?}");

    let link_run = lay
        .runs
        .iter()
        .find(|r| lay.run_text(&doc, r) == "tied")
        .expect("the link run exists");
    assert_eq!(
        lay.run_link(&doc, link_run),
        Some("https://a.example/x"),
        "the link answers through the run"
    );

    let code_run = lay
        .runs
        .iter()
        .find(|r| lay.run_text(&doc, r).contains("let a"))
        .expect("the code run exists");
    assert_eq!(lay.run_family(code_run), CODE_FAMILY);

    let foot_run = lay
        .runs
        .iter()
        .find(|r| lay.run_text(&doc, r) == "1" && lay.run_link(&doc, r).is_some())
        .expect("the footnote reference run shows its number");
    assert_eq!(lay.run_link(&doc, foot_run), Some("footnote:n"));

    let marker = lay
        .runs
        .iter()
        .find(|r| r.span == oryx::ui::selection::MARKER_SPAN)
        .expect("the list marker run exists");
    assert!(!lay.run_text(&doc, marker).is_empty(), "markers keep text");
}

/// Table cells and math expansion have no flat span list; their runs
/// must still answer text and links through the accessors.
#[test]
fn run_accessors_cover_tables_and_math() {
    let source = "| a | b |\n|---|---|\n| one | [t](https://t.example) |\n\n$$x^2 + y$$\n";
    let doc = markdown::parse(source);
    let mut fonts = FontStore::new();
    let lay = lay_doc(&doc, 900.0, &mut fonts);
    let joined: String = lay
        .runs
        .iter()
        .map(|r| lay.run_text(&doc, r))
        .collect::<Vec<_>>()
        .concat();
    assert!(joined.contains("one"), "got {joined:?}");
    let cell_link = lay
        .runs
        .iter()
        .find(|r| lay.run_text(&doc, r) == "t")
        .expect("the cell link run exists");
    assert_eq!(lay.run_link(&doc, cell_link), Some("https://t.example"));
    assert!(
        !lay.math_glyphs.is_empty(),
        "the math block typesets glyphs"
    );
}

/// Recoloring rebuilds code runs; their accessor texts must survive.
#[test]
fn recolor_preserves_accessor_texts() {
    let mut doc = markdown::parse("```rust\nfn main() {}\nlet x = 1;\n```");
    let mut fonts = FontStore::new();
    let source = std::sync::Arc::clone(&doc.source);
    let BlockKind::CodeBlock {
        language, lines, ..
    } = &doc.blocks[0].kind
    else {
        panic!()
    };
    let spans = highlight::spans(&source, lines, language.as_deref());
    let mut lay = lay_doc(&doc, 900.0, &mut fonts);
    let before: Vec<String> = lay
        .runs
        .iter()
        .map(|r| lay.run_text(&doc, r).to_string())
        .collect();
    let BlockKind::CodeBlock { highlights, .. } = &mut doc.blocks[0].kind else {
        panic!()
    };
    *highlights = spans;
    recolor_batch(
        &mut lay,
        &doc,
        &Theme::default_dark(),
        &mut fonts,
        &cfg(),
        &[(0, 0..2)],
        None,
    );
    let after: String = lay
        .runs
        .iter()
        .map(|r| lay.run_text(&doc, r))
        .collect::<Vec<_>>()
        .concat();
    assert_eq!(before.concat(), after, "texts survive the rebuild");
}

/// Task 51 pins: selection and search anchor on the model, so neither
/// needs the layout. The copy separators are the display rules: blocks
/// join with a blank line, table cells with a tab, rows and code lines
/// with newlines, footnote definitions carry their number.
#[test]
fn select_all_and_copy_need_no_layout() {
    let source = "# Title\n\npara one **bold** tail\n\n- item `code`\n\n```rust\nlet a = 1;\n\nlet b = 2;\n```\n\n|h1|h2|\n|-|-|\n|c1|c2|\n\nline one  \nline two\n\n> [!NOTE]\n> alert body\n\nfoot[^n]\n\n[^n]: note text\n";
    let doc = markdown::parse(source);
    let sel = oryx::ui::selection::all(&doc).expect("the document selects");
    let plain = oryx::ui::selection::plain_text(&sel, &doc);
    assert_eq!(
        plain,
        "Title\n\npara one bold tail\n\nitem code\n\nlet a = 1;\n\nlet b = 2;\n\nh1\th2\nc1\tc2\n\nline one\nline two\n\nalert body\n\nfoot 1\n\n1.\tnote text"
    );
    let md = oryx::ui::selection::markdown(&sel, &doc);
    assert!(md.starts_with("# Title"), "got {md:?}");
    assert!(md.ends_with("[^n]: note text"), "got {md:?}");
}

#[test]
fn search_matches_need_no_layout() {
    let source = "one two\n\ntwo three\n\n|ab|cd|\n|-|-|\n|two|x|\n";
    let doc = markdown::parse(source);
    let found = oryx::ui::search::matches(&doc, "two");
    assert_eq!(found.len(), 3);
    assert!(oryx::ui::search::matches(&doc, "onetwo").is_empty());
    assert!(
        oryx::ui::search::matches(&doc, "abcd").is_empty(),
        "cells never join"
    );
}

// Task 52: the layout window. The pass measures the whole document but
// retains geometry only for a band around the scroll position; a block
// table records y and height for everything else, and re-entering a
// cold region re-shapes it at the recorded positions bit for bit.

/// The paint band at a scroll position: the viewport plus two viewport
/// heights each side, clamped the way the band cache clamps it.
fn band_at(scroll: DocY, vh: f32, height: DocY) -> (DocY, DocY) {
    let band_h = DocY::from(5.0 * vh);
    let top = (scroll - DocY::from(2.0 * vh)).clamp(0.0, (height - band_h).max(0.0));
    (top, (top + band_h).min(height))
}

/// A complete pass with retention bounded around `scroll`.
fn windowed_doc(
    doc: &Document,
    width: f32,
    fonts: &mut FontStore,
    scroll: DocY,
    vh: f32,
) -> LayoutDoc {
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(doc, &cfg(), width);
    pass.retain_around(scroll, vh);
    layout_more(
        doc,
        &theme(),
        fonts,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
        None,
    );
    out
}

fn slide_to(doc: &Document, fonts: &mut FontStore, lay: &mut LayoutDoc, scroll: DocY, vh: f32) {
    let mut media = MediaCache::offline(PathBuf::from("."));
    window_to(
        doc,
        &theme(),
        fonts,
        &mut media,
        &cfg(),
        lay,
        None,
        scroll,
        vh,
        true,
    );
}

/// Every field of a run with its references resolved, so two layouts
/// compare across their private side buffers and family tables.
type RunKey = (
    u64,
    u32,
    u32,
    u64,
    u32,
    u16,
    bool,
    (u8, u8, u8, u8),
    usize,
    usize,
    String,
    String,
);

fn run_keys_in(lay: &LayoutDoc, doc: &Document, y0: DocY, y1: DocY) -> Vec<RunKey> {
    let mut keys: Vec<RunKey> = lay
        .runs
        .iter()
        .filter(|r| r.y >= y0 && r.y <= y1)
        .map(|r| {
            (
                r.y.to_bits(),
                r.x.to_bits(),
                r.width.to_bits(),
                r.baseline.to_bits(),
                r.size.to_bits(),
                r.weight,
                r.italic,
                (r.color.r, r.color.g, r.color.b, r.color.a),
                r.block,
                r.span,
                lay.run_text(doc, r).to_string(),
                lay.run_family(r).to_string(),
            )
        })
        .collect();
    keys.sort();
    keys
}

type RectKey = (u64, u32, u32, u64, (u8, u8, u8, u8), u32, u32, u32);

fn rect_keys_in(lay: &LayoutDoc, y0: DocY, y1: DocY) -> Vec<RectKey> {
    let mut keys: Vec<RectKey> = lay
        .rects
        .iter()
        .filter(|r| r.y < y1 && r.y + r.height > y0)
        .map(|r| {
            (
                r.y.to_bits(),
                r.x.to_bits(),
                r.width.to_bits(),
                r.height.to_bits(),
                (r.color.r, r.color.g, r.color.b, r.color.a),
                r.radius_top.to_bits(),
                r.radius_bottom.to_bits(),
                r.stroke.to_bits(),
            )
        })
        .collect();
    keys.sort();
    keys
}

/// What is at a place, with the runs of a note resolved.
fn placed_key(image: &ImagePlace) -> String {
    match &image.what {
        Placed::File(src) => format!("{} {src}", image.block),
        Placed::Diagram { diagram, palette } => {
            format!("{} {palette:?} {diagram:?}", image.block)
        }
        Placed::Note { note } => {
            let none = Document::default();
            let runs: Vec<String> = note
                .text
                .runs
                .iter()
                .map(|run| {
                    let text = note.text.run_text(&none, run);
                    format!("{text} {:?} {:?}", (run.x, run.y, run.size), run.color)
                })
                .collect();
            format!("{} {runs:?}", image.block)
        }
    }
}

fn image_keys_in(lay: &LayoutDoc, y0: DocY, y1: DocY) -> Vec<(String, u32, u64, u32, u32)> {
    let mut keys: Vec<(String, u32, u64, u32, u32)> = lay
        .images
        .iter()
        .filter(|i| i.y < y1 && i.y + DocY::from(i.height) > y0)
        .map(|i| {
            (
                placed_key(i),
                i.x.to_bits(),
                i.y.to_bits(),
                i.width.to_bits(),
                i.height.to_bits(),
            )
        })
        .collect();
    keys.sort();
    keys
}

/// The windowed layout holds exactly the full layout's elements over the
/// band at `scroll`, bit for bit.
fn assert_band_covered(
    windowed: &LayoutDoc,
    full: &LayoutDoc,
    doc: &Document,
    scroll: DocY,
    vh: f32,
    what: &str,
) {
    let (y0, y1) = band_at(scroll, vh, full.height);
    let got = run_keys_in(windowed, doc, y0, y1);
    let want = run_keys_in(full, doc, y0, y1);
    assert_eq!(
        got.len(),
        want.len(),
        "{what}: {} runs over the band, the full layout has {}",
        got.len(),
        want.len()
    );
    assert_eq!(got, want, "{what}: runs over the band");
    let got = rect_keys_in(windowed, y0, y1);
    let want = rect_keys_in(full, y0, y1);
    assert_eq!(got, want, "{what}: rects over the band");
    let got = image_keys_in(windowed, y0, y1);
    let want = image_keys_in(full, y0, y1);
    assert_eq!(got, want, "{what}: images over the band");
}

fn tour_doc() -> Document {
    let source = std::fs::read_to_string("tests/fixtures/tour.md").expect("the tour fixture");
    markdown::parse(source)
}

#[test]
fn a_windowed_pass_covers_the_band_bit_for_bit() {
    let doc = tour_doc();
    let mut fonts = fonts();
    let full = lay_doc(&doc, 800.0, &mut fonts);
    let vh = (full.height / 30.0) as f32;
    for frac in [0.0_f32, 0.4, 0.8] {
        let scroll = (full.height * DocY::from(frac)).min(full.height - DocY::from(vh));
        let windowed = windowed_doc(&doc, 800.0, &mut fonts, scroll, vh);
        assert_eq!(
            windowed.height, full.height,
            "height with the window at {frac}"
        );
        assert_eq!(
            windowed.anchors, full.anchors,
            "anchors with the window at {frac}"
        );
        assert!(
            windowed.window_span().is_some(),
            "retention is bounded at {frac}"
        );
        assert!(
            windowed.runs.len() * 2 < full.runs.len(),
            "at {frac} the window keeps {} of {} runs",
            windowed.runs.len(),
            full.runs.len()
        );
        assert_band_covered(
            &windowed,
            &full,
            &doc,
            scroll,
            vh,
            &format!("window at {frac}"),
        );
    }
}

#[test]
fn sliding_the_window_reproduces_evicted_geometry() {
    let doc = tour_doc();
    let mut fonts = fonts();
    let full = lay_doc(&doc, 800.0, &mut fonts);
    let vh = (full.height / 30.0) as f32;
    let mut windowed = windowed_doc(&doc, 800.0, &mut fonts, 0.0, vh);
    let (top0, top1) = band_at(0.0, vh, full.height);
    let before = run_keys_in(&windowed, &doc, top0, top1);
    assert!(!before.is_empty(), "the top band is materialized");

    let bottom = full.height - DocY::from(vh);
    slide_to(&doc, &mut fonts, &mut windowed, bottom, vh);
    assert_band_covered(&windowed, &full, &doc, bottom, vh, "after the slide down");
    assert!(
        run_keys_in(&windowed, &doc, top0, top1).is_empty(),
        "the top band evicted"
    );

    slide_to(&doc, &mut fonts, &mut windowed, 0.0, vh);
    assert_eq!(
        run_keys_in(&windowed, &doc, top0, top1),
        before,
        "re-entry reproduces the evicted geometry"
    );
    assert_band_covered(&windowed, &full, &doc, 0.0, vh, "after the return");
}

#[test]
fn height_and_anchors_hold_wherever_the_window_sits() {
    let doc = tour_doc();
    let mut fonts = fonts();
    let full = lay_doc(&doc, 800.0, &mut fonts);
    let vh = (full.height / 30.0) as f32;
    let mut windowed = windowed_doc(&doc, 800.0, &mut fonts, 0.0, vh);
    for frac in [0.15_f32, 0.35, 0.55, 0.75, 0.95] {
        let scroll = (full.height * DocY::from(frac)).min(full.height - DocY::from(vh));
        slide_to(&doc, &mut fonts, &mut windowed, scroll, vh);
        assert_eq!(
            windowed.height, full.height,
            "height with the window at {frac}"
        );
        assert_eq!(
            windowed.anchors, full.anchors,
            "anchors with the window at {frac}"
        );
    }
}

#[test]
fn select_all_and_copies_ignore_the_window() {
    let doc = tour_doc();
    let sel = oryx::ui::selection::all(&doc).expect("the tour selects");
    let plain = oryx::ui::selection::plain_text(&sel, &doc);
    let md = oryx::ui::selection::markdown(&sel, &doc);

    let mut fonts = fonts();
    let mut windowed = windowed_doc(&doc, 800.0, &mut fonts, 0.0, 300.0);
    let deep = windowed.height - 300.0;
    slide_to(&doc, &mut fonts, &mut windowed, deep, 300.0);
    assert_eq!(
        oryx::ui::selection::plain_text(&sel, &doc),
        plain,
        "plain copy is indifferent to the window"
    );
    assert_eq!(
        oryx::ui::selection::markdown(&sel, &doc),
        md,
        "markdown copy is indifferent to the window"
    );
}

#[test]
fn a_code_file_windows_by_line_range() {
    let mut source = String::from("```rust\n");
    for i in 0..400 {
        source.push_str(&format!("let value_{i} = compute({i}); // line {i}\n"));
    }
    source.push_str("```\n");
    let doc = markdown::parse(source.as_str());
    let mut fonts = fonts();
    let full = lay_doc(&doc, 700.0, &mut fonts);
    let vh = (full.height / 30.0) as f32;
    let scroll = full.height * 0.5;
    let windowed = windowed_doc(&doc, 700.0, &mut fonts, scroll, vh);
    assert_eq!(
        windowed.height, full.height,
        "height of the windowed code file"
    );
    assert!(
        windowed.code_lines.len() * 2 < full.code_lines.len(),
        "the window keeps {} of {} line records",
        windowed.code_lines.len(),
        full.code_lines.len()
    );
    let lines: Vec<usize> = windowed.code_lines.iter().map(|c| c.line).collect();
    assert!(
        lines.windows(2).all(|w| w[1] == w[0] + 1),
        "the materialized lines are one contiguous range"
    );
    assert_band_covered(&windowed, &full, &doc, scroll, vh, "the code band");

    // A far jump inside the one block re-materializes only the landing,
    // never the lines between the old window and the new.
    let mut sliding = windowed_doc(&doc, 700.0, &mut fonts, 0.0, vh);
    for frac in [0.5_f32, 1.0, 0.25] {
        let stop = (full.height * DocY::from(frac)).clamp(0.0, full.height - DocY::from(vh));
        slide_to(&doc, &mut fonts, &mut sliding, stop, vh);
        assert!(
            sliding.code_lines.len() * 2 < full.code_lines.len(),
            "after the jump to {frac} the window keeps {} of {} line records",
            sliding.code_lines.len(),
            full.code_lines.len()
        );
        assert_band_covered(
            &sliding,
            &full,
            &doc,
            stop,
            vh,
            &format!("the jump to {frac}"),
        );
    }
}

#[test]
fn a_cold_highlight_arrival_is_a_model_only_no_op() {
    let mut source = String::new();
    for i in 0..80 {
        source.push_str(&format!(
            "Filler paragraph number {i} with several words to give it body.\n\n"
        ));
    }
    source.push_str(
        "```rust\nfn main() {\n    let s = \"hi\";\n}\nlet tail = 9;\n```\n\nclosing paragraph\n",
    );
    let mut doc = markdown::parse(source.as_str());
    let code_block = doc
        .blocks
        .iter()
        .position(|b| matches!(b.kind, BlockKind::CodeBlock { .. }))
        .expect("the fixture holds code");
    let mut fonts = fonts();
    let vh = 300.0;
    let mut windowed = windowed_doc(&doc, 800.0, &mut fonts, 0.0, vh);
    assert!(
        windowed.code_lines.is_empty(),
        "the code block is cold under the top window"
    );
    let runs_before = windowed.runs.len();

    highlight_all(&mut doc);
    let spliced = recolor_code_lines(
        &mut windowed,
        &doc,
        &theme(),
        &mut fonts,
        &cfg(),
        code_block,
        0..4,
    );
    assert!(spliced.is_none(), "a cold arrival touches no records");
    assert_eq!(windowed.runs.len(), runs_before, "the layout is untouched");

    let full = lay_doc(&doc, 800.0, &mut fonts);
    let code_top = full
        .runs
        .iter()
        .filter(|r| r.block == code_block)
        .map(|r| r.y)
        .fold(DocY::MAX, DocY::min);
    let scroll = code_top.clamp(0.0, full.height - DocY::from(vh));
    slide_to(&doc, &mut fonts, &mut windowed, scroll, vh);
    assert_band_covered(
        &windowed,
        &full,
        &doc,
        scroll,
        vh,
        "a later entry shapes colored",
    );
}

#[test]
fn a_pooled_slide_matches_the_serial_window() {
    let doc = tour_doc();
    let mut fonts = fonts();
    let full = lay_doc(&doc, 800.0, &mut fonts);
    let vh = (full.height / 30.0) as f32;
    let pool = std::sync::Arc::new(ShapePool::new(3, &fonts.seed()));
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut windowed, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    pass.attach_pool(std::sync::Arc::clone(&pool));
    pass.retain_around(0.0, vh);
    layout_more(
        &doc,
        &theme(),
        &mut fonts,
        &mut media,
        &cfg(),
        &mut windowed,
        &mut pass,
        None,
    );
    let before = pool.completed();
    let mid = full.height * 0.5;
    // The interactive hop fills only the viewport, through the pool.
    window_to(
        &doc,
        &theme(),
        &mut fonts,
        &mut media,
        &cfg(),
        &mut windowed,
        Some(&pool),
        mid,
        vh,
        false,
    );
    let viewport = run_keys_in(&windowed, &doc, mid, mid + DocY::from(vh));
    assert_eq!(
        viewport,
        run_keys_in(&full, &doc, mid, mid + DocY::from(vh)),
        "the viewport fill"
    );
    assert!(!viewport.is_empty(), "the viewport holds runs");
    // The release fills the band around the same scroll.
    window_to(
        &doc,
        &theme(),
        &mut fonts,
        &mut media,
        &cfg(),
        &mut windowed,
        Some(&pool),
        mid,
        vh,
        true,
    );
    assert_band_covered(&windowed, &full, &doc, mid, vh, "the band fill on release");
    // Seeded jobs drain even past the calls; the pool provably worked.
    let waited = Instant::now();
    while pool.completed() == before && waited.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(pool.completed() > before, "the pool shaped window fills");
}

// The pass holds a code block open across steps and remembers the run
// count at its start, to drop the block whole when it lands outside the
// view. Colors arriving meanwhile for a block above add runs before it;
// the drop must then cut at the block's moved start, not into the lines
// above it. Found 18/09/2026 on `huge.md:100000`, a panic in the recolor.
#[test]
fn a_recolor_while_a_far_code_block_is_open_keeps_the_records_in_step() {
    let mut source = String::from("```rust\nlet a = 1;\nlet b = \"two\";\n```\n\n");
    for i in 0..60 {
        source.push_str(&format!(
            "Paragraph {i} pushes the second block far below.\n\n"
        ));
    }
    source.push_str("```rust\nfn far() {\n    let c = 3;\n    let d = 4;\n}\n```\n");
    let mut doc = markdown::parse(source.as_str());
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut lay, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    pass.retain_around(0.0, 200.0);
    // Steps until the pass is inside (or back outside) a code block.
    {
        let mut step_until = |open: bool,
                              lay: &mut LayoutDoc,
                              pass: &mut oryx::layout::LayoutPass,
                              fonts: &mut FontStore| {
            while pass.has_open_code() != open {
                assert!(
                    !layout_step(&doc, &theme(), fonts, &mut media, &cfg(), lay, pass),
                    "the pass ended before the far block opened"
                );
            }
        };
        step_until(true, &mut lay, &mut pass, &mut fonts);
        step_until(false, &mut lay, &mut pass, &mut fonts);
        step_until(true, &mut lay, &mut pass, &mut fonts);
    }
    assert_eq!(
        lay.code_lines.len(),
        2,
        "the first block's two lines are kept"
    );
    lay.records_consistent().expect("in step before the colors");

    // The first block's colors arrive while the far block is open.
    let (first, spans) = {
        let BlockKind::CodeBlock {
            language, lines, ..
        } = &doc.blocks[0].kind
        else {
            panic!("the first block is code")
        };
        (0, highlight::spans(&doc.source, lines, language.as_deref()))
    };
    let BlockKind::CodeBlock { highlights, .. } = &mut doc.blocks[first].kind else {
        panic!()
    };
    *highlights = spans;
    let (_, _, delta) = recolor_batch(
        &mut lay,
        &doc,
        &theme(),
        &mut fonts,
        &cfg(),
        &[(first, 0..2)],
        Some(&mut pass),
    )
    .expect("the colors move runs");
    assert!(delta > 0, "colored lines hold more runs, delta {delta}");
    lay.records_consistent().expect("in step after the colors");

    // The far block closes outside the view and is dropped whole.
    let mut media = MediaCache::offline(PathBuf::from("."));
    layout_more(
        &doc,
        &theme(),
        &mut fonts,
        &mut media,
        &cfg(),
        &mut lay,
        &mut pass,
        None,
    );
    lay.records_consistent()
        .expect("in step after the far block dropped");
    let text: String = lay
        .runs
        .iter()
        .filter(|run| run.block == first)
        .map(|run| lay.run_text(&doc, run))
        .collect();
    assert_eq!(
        text, "let a = 1;let b = \"two\";",
        "both lines keep every run"
    );
}

#[test]
fn zoom_rebuilds_the_table() {
    let doc = tour_doc();
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let z2 = ViewConfig {
        zoom: 2.0,
        ..ViewConfig::default()
    };
    let full2 = layout(&doc, &theme(), &mut fonts, &mut media, &z2, 800.0);
    let vh = (full2.height / 30.0) as f32;
    let (mut windowed2, mut pass) = layout_begin(&doc, &z2, 800.0);
    pass.retain_around(0.0, vh);
    layout_more(
        &doc,
        &theme(),
        &mut fonts,
        &mut media,
        &z2,
        &mut windowed2,
        &mut pass,
        None,
    );
    assert_eq!(
        windowed2.height, full2.height,
        "zoomed height from the zoomed table"
    );
    assert_band_covered(&windowed2, &full2, &doc, 0.0, vh, "the zoomed window");

    let windowed1 = windowed_doc(&doc, 800.0, &mut fonts, 0.0, vh);
    let deep = doc.blocks.len() / 2;
    let top1 = windowed1.approx_top(deep, 0).expect("the table answers");
    let top2 = windowed2
        .approx_top(deep, 0)
        .expect("the zoomed table answers");
    assert!(
        top2 > 1.5 * top1,
        "a deep block's recorded position scales with zoom: {top1} to {top2}"
    );
}

#[test]
fn approx_top_answers_cold_positions() {
    let doc = tour_doc();
    let mut fonts = fonts();
    let full = lay_doc(&doc, 800.0, &mut fonts);
    let vh = (full.height / 30.0) as f32;
    let windowed = windowed_doc(&doc, 800.0, &mut fonts, 0.0, vh);
    let deep_run = full
        .runs
        .iter()
        .filter(|r| r.y > 0.7 * full.height && r.span != oryx::ui::selection::MARKER_SPAN)
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .expect("the tour has deep runs");
    // Raised scripts (footnote references, superscripts) sit above their
    // line's top, so they are excluded from the block-top estimate.
    let spans = match &doc.blocks[deep_run.block].kind {
        BlockKind::Paragraph { spans } | BlockKind::Heading { spans, .. } => spans.as_slice(),
        _ => &[],
    };
    let block_top = full
        .runs
        .iter()
        .filter(|r| r.block == deep_run.block)
        .filter(|r| {
            !spans
                .get(r.span)
                .is_some_and(|s| s.script != SpanScript::None)
        })
        .map(|r| r.y)
        .fold(DocY::MAX, DocY::min);
    let approx = windowed
        .approx_top(deep_run.block, 0)
        .expect("the table answers a cold block");
    assert!(
        approx <= block_top + 0.5 && block_top - approx < 60.0,
        "the recorded top {approx} sits at the block top {block_top}"
    );

    let mut source = String::from("```rust\n");
    for i in 0..400 {
        source.push_str(&format!("let value_{i} = compute({i}); // line {i}\n"));
    }
    source.push_str("```\n");
    let code = markdown::parse(source.as_str());
    let code_full = lay_doc(&code, 700.0, &mut fonts);
    let code_windowed = windowed_doc(
        &code,
        700.0,
        &mut fonts,
        0.0,
        (code_full.height / 30.0) as f32,
    );
    let line_top = code_full
        .runs
        .iter()
        .filter(|r| r.span == 300)
        .map(|r| r.y)
        .fold(DocY::MAX, DocY::min);
    assert_eq!(
        code_windowed.approx_top(0, 300),
        Some(line_top),
        "a cold code line's recorded top is exact"
    );
}

#[test]
fn model_selection_survives_recolor_and_relayout() {
    let mut doc = markdown::parse("intro\n\n```rust\nfn main() {}\n```\n\ntail");
    let mut fonts = FontStore::new();
    let sel = oryx::ui::selection::all(&doc).expect("selects");
    let before = oryx::ui::selection::plain_text(&sel, &doc);
    highlight_all(&mut doc);
    let mut lay = lay_doc(&doc, 900.0, &mut fonts);
    recolor_batch(
        &mut lay,
        &doc,
        &Theme::default_dark(),
        &mut fonts,
        &cfg(),
        &[(1, 0..1)],
        None,
    );
    assert_eq!(
        oryx::ui::selection::plain_text(&sel, &doc),
        before,
        "the anchor is the model; nothing to remap"
    );
}

fn assert_math_clear_of_text(l: &LayoutDoc) {
    for g in &l.math_glyphs {
        let g_top = g.y - DocY::from(0.8 * g.size);
        let g_bottom = g.y + DocY::from(0.2 * g.size);
        // Stretched bars and assembly pieces are far narrower than an em.
        let g_width = match g.ch {
            Some('|') | Some('\u{2016}') | None => 0.15 * g.size,
            _ => 0.45 * g.size,
        };
        for r in &l.runs {
            let x_overlap = g.x < r.x + r.width - 2.0 && r.x < g.x + g_width - 2.0;
            let r_top = r.baseline - DocY::from(0.75 * r.size);
            let r_bottom = r.baseline + DocY::from(0.2 * r.size);
            let y_overlap = g_top < r_bottom - 2.0 && r_top < g_bottom - 2.0;
            assert!(
                !(x_overlap && y_overlap),
                "glyph ink at ({}, {}..{}) collides with run at ({}..{}, {}..{})",
                g.x,
                g_top,
                g_bottom,
                r.x,
                r.x + r.width,
                r_top,
                r_bottom
            );
        }
    }
}

#[test]
fn a_tall_inline_matrix_keeps_clear_of_neighboring_lines() {
    // The paragraph-start case: the matrix descends toward the lines
    // laid below it.
    let src = "The family covers determinants and norms, \
$\\begin{vmatrix} a & b \\\\ c & d \\end{vmatrix}$ and \
$\\begin{Vmatrix} v \\end{Vmatrix}$, and a small matrix rides its \
sentence: $\\begin{smallmatrix} 1 & 0 \\\\ 0 & 1 \\end{smallmatrix}$. \
Ten rows assemble their fences from extenders and this sentence wraps \
far enough to lay several more lines below the matrix.";
    let (_, l) = lay2(src, 1000.0);
    assert!(!l.math_glyphs.is_empty(), "the matrices typeset");
    assert_math_clear_of_text(&l);
    // The mid-paragraph case: the matrix lands on a wrapped line and
    // its ink reaches toward the line above as well.
    let src = "This opening sentence is written long enough to wrap onto \
a second line well before the determinant appears so the matrix joins a \
line with text above it $\\begin{vmatrix} a & b \\\\ c & d \\end{vmatrix}$ \
mid paragraph, and the tail also wraps far enough to lay several more \
lines below the matrix so the descent side is exercised too.";
    let (_, l) = lay2(src, 1000.0);
    assert!(!l.math_glyphs.is_empty(), "the matrix typesets");
    assert_math_clear_of_text(&l);
}

#[test]
fn inline_code_pills_ride_their_runs_around_equations() {
    // A text chunk that merges back onto an equation's line, or moves
    // below an equation row, must carry its code pills with it: a pill
    // with no run under it is the ghost-rectangle bug.
    let t = Theme::default_dark();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let mut f = fonts();
    let src = "Roots take an optional degree: $\\sqrt[23]{x+1}$. `\\left` and \
`\\right` delimiters grow with their content:";
    let doc = markdown::parse(src);
    for zoom in [1.0f32, 1.5, 2.0, 2.5, 3.0] {
        for width in [700.0f32, 1000.0, 1300.0] {
            let mut config = cfg();
            config.zoom = zoom;
            let l = layout(&doc, &t, &mut f, &mut media, &config, width);
            let pills: Vec<&DecoRect> = l
                .rects
                .iter()
                .filter(|r| r.color == t.text.inline_code_bg)
                .collect();
            assert!(!pills.is_empty(), "the code spans paint pills");
            for pill in pills {
                let riding = l.runs.iter().any(|run| {
                    let x_overlap = pill.x < run.x + run.width && run.x < pill.x + pill.width;
                    let y_overlap = pill.y < run.baseline && run.y < pill.y + pill.height;
                    x_overlap && y_overlap
                });
                assert!(
                    riding,
                    "pill without a run under it at zoom {zoom} width {width}: \
pill x={} y={} w={}",
                    pill.x, pill.y, pill.width
                );
            }
        }
    }
}

#[test]
fn punctuation_glued_to_an_equation_stays_on_its_line() {
    // The continuation after the equation is too long to merge back
    // whole: the words that fit stay on the equation's line, the period
    // glued to the equation first, and the rest wraps below.
    let src = "Roots take an optional degree: $\\sqrt[23]{x+1}$. Now this \
continuation is deliberately long enough that it cannot merge back as a \
single line and must wrap onto several more lines below the equation.";
    let (doc, l) = lay2(src, 700.0);
    assert!(!l.math_glyphs.is_empty(), "the equation typesets");
    let eq_base = l.math_glyphs.iter().map(|g| g.y).fold(0.0, DocY::max);
    let eq_end = l.math_glyphs.iter().map(|g| g.x).fold(0.0, f32::max);
    let period = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).starts_with('.'))
        .expect("the period starts the run after the equation");
    assert!(
        (period.baseline - eq_base).abs() < 2.0,
        "the period stays on the equation's line: period baseline {} vs \
equation baseline {}",
        period.baseline,
        eq_base
    );
    assert!(period.x >= eq_end, "and sits right after the equation");
    // The continuation reads in order, on the equation's line and then
    // below it, and its runs resolve the right model text after the
    // offset shift.
    let mut after: Vec<&TextRun> = l
        .runs
        .iter()
        .filter(|r| {
            r.baseline > (eq_base + 2.0) || (r.x >= eq_end && (r.baseline - eq_base).abs() < 2.0)
        })
        .collect();
    after.sort_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap());
    assert!(
        after.iter().any(|r| r.baseline > (eq_base + 2.0)),
        "the long chunk wraps below"
    );
    let read: Vec<&str> = after.iter().map(|r| l.run_text(&doc, r)).collect();
    let read = read.join(" ");
    let read: Vec<&str> = read.split_whitespace().collect();
    let chunk = &src[src.find("$.").unwrap() + 1..];
    let expected: Vec<&str> = chunk.split_whitespace().collect();
    assert_eq!(read, expected);
}

#[test]
fn flow_lines_stay_ordered_after_a_row_break() {
    let t = Theme::default_dark();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let mut f = fonts();
    let src = "Greek reads italic in lowercase, upright in capitals:\n$\\alpha \\beta \\gamma \\delta \\pi \\sigma \\omega$ beside\n$\\Gamma \\Delta \\Sigma \\Omega$. Relations space themselves:\n$a \\leq b \\neq c \\approx d \\equiv e$. Binary operators sit tighter:\n$x \\pm y \\times z \\cdot w$. The big symbols exist ahead of their limit\nmachinery: $\\sum$, $\\prod$, $\\int$, and the singletons $\\infty$,\n$\\nabla$, $\\partial$.";
    let doc = markdown::parse(src);
    for zoom in [2.0f32, 2.5, 3.0, 3.5, 4.0] {
        for width in [700.0f32, 900.0, 1100.0, 1300.0] {
            let mut config = cfg();
            config.zoom = zoom;
            let l = layout(&doc, &t, &mut f, &mut media, &config, width);
            let lh = 1.5 * 22.0 * zoom;
            for g in &l.math_glyphs {
                for r in &l.runs {
                    let x_overlap = g.x < r.x + r.width - 2.0 && r.x < g.x + g.size - 2.0;
                    let dy = (r.baseline - g.y).abs();
                    assert!(
                        !(x_overlap && dy > 4.0 && dy < DocY::from(0.7 * lh)),
                        "collision at zoom {zoom} width {width}: glyph y={} vs run y={} x={}..{}",
                        g.y,
                        r.baseline,
                        r.x,
                        r.x + r.width
                    );
                }
            }
        }
    }
}

#[test]
fn justified_paragraph_fills_the_line_and_leaves_the_last_natural() {
    let doc = markdown::parse(format!("{}end.\n", "justify word ".repeat(30)));
    let mut fonts = fonts();
    let plain = lay_doc(&doc, 700.0, &mut fonts);
    let mut media = MediaCache::offline(PathBuf::from("."));
    let just_cfg = ViewConfig {
        justify: true,
        ..cfg()
    };
    let just = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts,
        &mut media,
        &just_cfg,
        700.0,
    );
    let first_y = plain.runs.iter().map(|r| r.y).fold(DocY::MAX, DocY::min);
    let last_y = plain.runs.iter().map(|r| r.y).fold(DocY::MIN, DocY::max);
    let right = |l: &LayoutDoc, y: DocY| {
        l.runs
            .iter()
            .filter(|r| (r.y - y).abs() < 0.5)
            .map(|r| r.x + r.width)
            .fold(f32::MIN, f32::max)
    };
    assert!(
        right(&just, first_y) > right(&plain, first_y) + 1.0,
        "a justified line reaches past the ragged edge: {} vs {}",
        right(&just, first_y),
        right(&plain, first_y)
    );
    assert!(
        (right(&just, last_y) - right(&plain, last_y)).abs() < 0.5,
        "the paragraph's last line stays natural"
    );
}

#[test]
fn justified_word_runs_stay_byte_contiguous() {
    let doc = markdown::parse(format!("{}end.\n", "justify word ".repeat(30)));
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let just_cfg = ViewConfig {
        justify: true,
        ..cfg()
    };
    let laid = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts,
        &mut media,
        &just_cfg,
        700.0,
    );
    let first_y = laid.runs.iter().map(|r| r.y).fold(DocY::MAX, DocY::min);
    let mut line: Vec<&TextRun> = laid
        .runs
        .iter()
        .filter(|r| (r.y - first_y).abs() < 0.5)
        .collect();
    line.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
    assert!(line.len() > 1, "a justified line splits into word runs");
    for pair in line.windows(2) {
        let (TextRef::Model { start: s0, len: l0 }, TextRef::Model { start: s1, .. }) =
            (pair[0].text, pair[1].text)
        else {
            panic!("prose runs reference the model");
        };
        assert_eq!(s0 + l0, s1, "each space stays with the word before it");
    }
}

#[test]
fn justify_leaves_headings_and_code_natural() {
    let src = "# A heading long enough to wrap over the narrow width laid against here\n\n\
               Body words fill this paragraph so that it wraps and justifies over lines.\n\n\
               ```\nlet code = \"stays put\";\n```\n";
    let doc = markdown::parse(src);
    let mut fonts = fonts();
    let plain = lay_doc(&doc, 500.0, &mut fonts);
    let mut media = MediaCache::offline(PathBuf::from("."));
    let just_cfg = ViewConfig {
        justify: true,
        ..cfg()
    };
    let just = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts,
        &mut media,
        &just_cfg,
        500.0,
    );
    let untouched: Vec<usize> = doc
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            matches!(
                b.kind,
                BlockKind::Heading { .. } | BlockKind::CodeBlock { .. }
            )
        })
        .map(|(i, _)| i)
        .collect();
    assert_eq!(untouched.len(), 2, "the fixture has a heading and a fence");
    for index in untouched {
        let geo = |l: &LayoutDoc| -> Vec<(f32, DocY, f32)> {
            l.runs
                .iter()
                .filter(|r| r.block == index)
                .map(|r| (r.x, r.y, r.width))
                .collect()
        };
        assert_eq!(geo(&plain), geo(&just), "block {index} keeps its geometry");
    }
}

/// A keystroke in a text file walks the app's edit pipe: the ledger
/// splices, the document reparses with the highlight carry, and the
/// relayout must still place every line of the file.
#[test]
fn a_text_file_keystroke_keeps_every_line_placed() {
    use oryx::edit::{self, splice::Ledger};
    let base = "The quick brown fox jumps over the lazy dog.\n\
                A second line to edit and undo.\n\
                \n\
                A paragraph after a blank line,\n\
                with a trailing line below.\n";
    let path = std::env::temp_dir().join("oryx_edit_relayout_test.txt");
    std::fs::write(&path, base).unwrap();
    let opened = load::open(&path, None).unwrap();
    std::fs::remove_file(&path).ok();
    let mut doc = opened.document;
    let mut fonts = fonts();
    let before = lay_doc(&doc, 800.0, &mut fonts);
    let mut led = Ledger::new(std::sync::Arc::from(base), Vec::new());
    for (i, ch) in ["t", "e", "s", "t"].iter().enumerate() {
        let touched = led.edit(i..i, ch);
        doc = edit::reparse(
            load::FileKind::Text,
            &led.current(),
            &doc,
            touched.clone(),
            touched,
        );
    }
    assert_eq!(&*doc.source, format!("test{base}").as_str());
    let after = lay_doc(&doc, 800.0, &mut fonts);
    assert_eq!(
        after.runs.len(),
        before.runs.len(),
        "every line of the file is still placed"
    );
    assert!(
        after.height >= before.height,
        "the document keeps its height ({} was {})",
        after.height,
        before.height
    );
    // The edited document must lay out as the same text loaded fresh:
    // a carried span shorter than its line would silently drop the
    // line's tail here.
    std::fs::write(&path, led.current()).unwrap();
    let reference = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let fresh = lay_doc(&reference, 800.0, &mut fonts);
    assert_eq!(fresh.height, after.height);
    assert_eq!(fresh.runs.len(), after.runs.len());
    for (a, b) in after.runs.iter().zip(fresh.runs.iter()) {
        assert_eq!(after.run_text(&doc, a), fresh.run_text(&reference, b));
        assert_eq!((a.x, a.y, a.width), (b.x, b.y, b.width));
    }
}

/// The same keystroke pipe through the app's frame mechanics: the
/// shared shaping pool, deadline slices, retention, and the window
/// slide. The relayout after each keystroke must place the whole file.
#[test]
fn typing_keeps_every_line_through_the_pooled_pass() {
    use oryx::edit::{self, splice::Ledger};
    let base = "The quick brown fox jumps over the lazy dog.\n\
                A second line to edit and undo.\n\
                \n\
                A paragraph after a blank line,\n\
                with a trailing line below.\n";
    let path = std::env::temp_dir().join("oryx_edit_pooled_test.txt");
    std::fs::write(&path, base).unwrap();
    let opened = load::open(&path, None).unwrap();
    std::fs::remove_file(&path).ok();
    let mut doc = opened.document;
    let mut store = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let pool = std::sync::Arc::new(ShapePool::new(2, &store.seed()));
    let first = lay_pooled(&doc, 800.0, &mut store, &pool);
    let mut led = Ledger::new(std::sync::Arc::from(base), Vec::new());
    let mut lay = first;
    for (i, ch) in ["t", "e", "s", "t"].iter().enumerate() {
        let touched = led.edit(i..i, ch);
        doc = edit::reparse(
            load::FileKind::Text,
            &led.current(),
            &doc,
            touched.clone(),
            touched,
        );
        let (mut out, mut pass) = layout_begin(&doc, &cfg(), 800.0);
        pass.attach_pool(std::sync::Arc::clone(&pool));
        pass.retain_around(0.0, 600.0);
        // An expired first slice seeds the pool, a pause lets workers
        // race it with jobs from the pre-edit document, then short
        // slices finish the pass the way frames do.
        layout_more(
            &doc,
            &Theme::default_dark(),
            &mut store,
            &mut media,
            &cfg(),
            &mut out,
            &mut pass,
            Some(Instant::now()),
        );
        std::thread::sleep(Duration::from_millis(2));
        while !layout_more(
            &doc,
            &Theme::default_dark(),
            &mut store,
            &mut media,
            &cfg(),
            &mut out,
            &mut pass,
            Some(Instant::now() + Duration::from_millis(1)),
        ) {}
        window_to(
            &doc,
            &Theme::default_dark(),
            &mut store,
            &mut media,
            &cfg(),
            &mut out,
            Some(&pool),
            0.0,
            600.0,
            true,
        );
        out.index_more();
        lay = out;
    }
    // The reference is the same text loaded fresh, so a stale carry or
    // a stale pooled step surfaces as a geometry difference.
    std::fs::write(&path, led.current()).unwrap();
    let reference = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let fresh = lay_doc(&reference, 800.0, &mut fonts());
    assert_eq!(
        lay.runs.len(),
        fresh.runs.len(),
        "every line is placed after typing"
    );
    assert_eq!(lay.height, fresh.height, "the document keeps its height");
    for (a, b) in lay.runs.iter().zip(fresh.runs.iter()) {
        assert_eq!(lay.run_text(&doc, a), fresh.run_text(&reference, b));
    }
}

/// The app's windowed layout of a file document: begin, retain around
/// the scroll, complete, slide the window there.
fn windowed(doc: &Document, width: f32, scroll: DocY, viewport: f32) -> LayoutDoc {
    windowed_as(doc, None, width, scroll, viewport)
}

/// `windowed`, the long lines cut in the pieces `pieces` holds: an edit
/// cuts again the pieces it touches alone, so the pieces of an edited
/// line are not those a pass cuts from the line's start.
fn windowed_as(
    doc: &Document,
    pieces: Option<&LayoutDoc>,
    width: f32,
    scroll: DocY,
    viewport: f32,
) -> LayoutDoc {
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(doc, &cfg(), width);
    if let Some(pieces) = pieces {
        out.adopt_pieces(pieces);
    }
    pass.retain_around(scroll, viewport);
    layout_more(
        doc,
        &theme(),
        &mut fonts,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
        None,
    );
    window_to(
        doc,
        &theme(),
        &mut fonts,
        &mut media,
        &cfg(),
        &mut out,
        None,
        scroll,
        viewport,
        true,
    );
    out.index_more();
    out
}

/// One keystroke through the fast path: the model splice, the layout
/// splice, and the window slide the next frame performs. The slow-pipe
/// reference document advances beside it through `edit::reparse`, so
/// highlight rows, and with them run splits, stay identical between
/// the pipes.
#[allow(clippy::too_many_arguments)]
fn fast_keystroke(
    doc: &mut Document,
    reference: &mut Document,
    kind: load::FileKind,
    lay: &mut LayoutDoc,
    range: std::ops::Range<usize>,
    text: &str,
    scroll: DocY,
    viewport: f32,
) -> oryx::layout::KeySplice {
    let removed = doc.source[range.clone()].matches('\n').count();
    let start_line = doc.source[..range.start].matches('\n').count();
    let old_touched = start_line..start_line + removed + 1;
    let new_touched = start_line..start_line + text.matches('\n').count() + 1;
    let mut current = doc.source.to_string();
    current.replace_range(range.clone(), text);
    let edit = range.start..range.start + text.len();
    let (old_lines, new_lines) =
        oryx::edit::splice_document(doc, &current, range, new_touched.clone())
            .expect("a file document splices");
    let mut fonts = fonts();
    let spliced = oryx::layout::edit_code_lines(
        lay,
        doc,
        &theme(),
        &mut fonts,
        &cfg(),
        0,
        old_lines,
        new_lines,
        edit,
    );
    assert_ne!(
        spliced,
        oryx::layout::KeySplice::Declined,
        "a placed code entry takes the splice"
    );
    let mut media = MediaCache::offline(PathBuf::from("."));
    window_to(
        doc,
        &theme(),
        &mut fonts,
        &mut media,
        &cfg(),
        lay,
        None,
        scroll,
        viewport,
        true,
    );
    lay.index_more();
    *reference = oryx::edit::reparse(kind, &current, reference, old_touched, new_touched);
    // The splice's carry maps spans through the edit, finer than the
    // reparse's row-aligned one; the reference adopts the spliced
    // rows, since the comparison is about geometry, not the carry.
    if let (
        oryx::doc::model::BlockKind::CodeBlock { highlights, .. },
        oryx::doc::model::BlockKind::CodeBlock {
            highlights: rows, ..
        },
    ) = (&mut reference.blocks[0].kind, &doc.blocks[0].kind)
    {
        highlights.clone_from(rows);
    }
    spliced
}

/// A text file with this text, loaded as the app loads it.
fn text_file(name: &str, text: &str) -> Document {
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, text).unwrap();
    let doc = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    doc
}

/// One edit as a key makes it, the model splice then the layout
/// splice: whether the layout took it.
fn layout_takes(
    doc: &mut Document,
    lay: &mut LayoutDoc,
    range: std::ops::Range<usize>,
    text: &str,
) -> bool {
    let start_line = doc.source[..range.start].matches('\n').count();
    let new_touched = start_line..start_line + text.matches('\n').count() + 1;
    let mut current = doc.source.to_string();
    current.replace_range(range.clone(), text);
    let edit = range.start..range.start + text.len();
    let (old_lines, new_lines) = oryx::edit::splice_document(doc, &current, range, new_touched)
        .expect("a file document splices");
    oryx::layout::edit_code_lines(
        lay,
        doc,
        &theme(),
        &mut fonts(),
        &cfg(),
        0,
        old_lines,
        new_lines,
        edit,
    ) != oryx::layout::KeySplice::Declined
}

/// A line of 64 bytes with its line break.
const LINE_64: &str = "the channel of the evening news, in high definition, number 042\n";

/// Replace All reaches the page as the one range that covers its
/// matches. From the first line of a big file to its last, the key
/// would shape each line between them on the window's thread: over
/// the key's budget the layout leaves the edit to a new pass.
#[test]
fn an_edit_over_the_keys_budget_is_left_to_a_new_pass() {
    assert_eq!(LINE_64.len(), 64);
    let budget = oryx::layout::KEY_SHAPE_BYTES;
    // Many short lines, a quarter over the budget.
    let base = LINE_64.repeat(budget / 64 * 5 / 4);
    let mut doc = text_file("oryx_key_budget_lines.txt", &base);
    let mut lay = windowed(&doc, 800.0, 0.0, 600.0);
    let range = 4..base.len() - 10;
    let text = base[range.clone()].replace("channel", "station");
    assert!(
        !layout_takes(&mut doc, &mut lay, range, &text),
        "the lines from the first match to the last are over the budget"
    );
    // One line twice the budget, in pieces: a comma replaced from its
    // start to its end.
    let base = format!("{}\n", "ab, ".repeat(budget / 2));
    let mut doc = text_file("oryx_key_budget_line.txt", &base);
    let mut lay = windowed(&doc, 800.0, 0.0, 600.0);
    let range = 2..base.len() - 3;
    let text = base[range.clone()].replace(',', ";");
    assert!(
        !layout_takes(&mut doc, &mut lay, range, &text),
        "the pieces from the first match to the last are over the budget"
    );
}

/// Under the budget an edit of many lines is spliced as before, and
/// the layout is the one a fresh pass gives. A letter typed in a line
/// of megabytes shapes its piece alone, whatever the line's size.
#[test]
fn an_edit_at_the_keys_budget_is_spliced() {
    let budget = oryx::layout::KEY_SHAPE_BYTES;
    let base = LINE_64.repeat(budget / 64 * 3 / 4);
    let mut doc = text_file("oryx_key_budget_under.txt", &base);
    let mut lay = windowed(&doc, 800.0, 0.0, 600.0);
    let range = 4..base.len() - 10;
    let text = base[range.clone()].replace("channel", "station");
    assert!(layout_takes(&mut doc, &mut lay, range, &text));
    let mut media = MediaCache::offline(PathBuf::from("."));
    window_to(
        &doc,
        &theme(),
        &mut fonts(),
        &mut media,
        &cfg(),
        &mut lay,
        None,
        0.0,
        600.0,
        true,
    );
    lay.index_more();
    let reference = text_file("oryx_key_budget_under_ref.txt", &doc.source);
    let fresh = windowed(&reference, 800.0, 0.0, 600.0);
    assert_same_layout(&lay, &doc, &fresh, &reference);

    let base = format!("{}\n", "ab, ".repeat(budget / 2));
    let mut doc = text_file("oryx_key_budget_letter.txt", &base);
    let mut lay = windowed(&doc, 800.0, 0.0, 600.0);
    let middle = base.len() / 2;
    assert!(
        layout_takes(&mut doc, &mut lay, middle..middle, "x"),
        "a letter in a long line is on the key"
    );
}

/// A duplicate, an indent or a paste of a few thousand lines stays on
/// the key, where it takes a quarter of a second: in a big file a new
/// pass would measure the whole file for it.
#[test]
fn an_edit_of_a_few_thousand_lines_is_spliced() {
    let base = LINE_64.repeat(6000);
    let mut doc = text_file("oryx_key_budget_few.txt", &base);
    let mut lay = windowed(&doc, 800.0, 0.0, 600.0);
    // 5,400 lines, 345 KB.
    let range = 64 * 300..64 * 5700;
    let text = base[range.clone()].replace("channel", "station");
    assert!(layout_takes(&mut doc, &mut lay, range, &text));
}

/// The budget counts the bytes to shape, not the lines they are in:
/// 150 short lines pasted into a line over the budget shape those
/// lines and the two pieces around them.
#[test]
fn a_small_edit_in_a_line_over_the_budget_is_spliced() {
    let budget = oryx::layout::KEY_SHAPE_BYTES;
    let base = format!("{}\n{}", "ab, ".repeat(budget * 5 / 16), LINE_64.repeat(10));
    let mut doc = text_file("oryx_key_budget_beside.txt", &base);
    let mut lay = windowed(&doc, 800.0, 0.0, 600.0);
    let middle = budget * 5 / 8;
    let pasted = format!("\n{}", LINE_64.repeat(150));
    assert!(layout_takes(&mut doc, &mut lay, middle..middle, &pasted));
}

/// A cut shapes what is left around it, not what it removes: any size
/// is spliced.
#[test]
fn a_large_cut_is_spliced() {
    let budget = oryx::layout::KEY_SHAPE_BYTES;
    let lines = budget / 64 * 5 / 4;
    let base = LINE_64.repeat(lines);
    let mut doc = text_file("oryx_key_budget_cut.txt", &base);
    let mut lay = windowed(&doc, 800.0, 0.0, 600.0);
    assert!(layout_takes(&mut doc, &mut lay, 64..64 * (lines - 1), ""));
    assert_eq!(doc.source.len(), 128);
}

fn assert_same_layout(a: &LayoutDoc, doc_a: &Document, b: &LayoutDoc, doc_b: &Document) {
    assert_eq!(a.height, b.height, "document heights match");
    assert_eq!(a.runs.len(), b.runs.len(), "run counts match");
    for (x, y) in a.runs.iter().zip(b.runs.iter()) {
        assert_eq!(a.run_text(doc_a, x), b.run_text(doc_b, y), "texts match");
        assert_eq!(
            (x.x, x.y, x.width),
            (y.x, y.y, y.width),
            "geometry matches for {:?}",
            a.run_text(doc_a, x)
        );
    }
}

#[test]
fn the_layout_splice_matches_a_fresh_pass_on_a_text_file() {
    let base = "The quick brown fox jumps over the lazy dog, and keeps going for a while.\n\
                second line\n\
                \n\
                fourth line\n";
    let path = std::env::temp_dir().join("oryx_fastpath_text_test.txt");
    std::fs::write(&path, base).unwrap();
    let mut doc = load::open(&path, None).unwrap().document;
    let mut reference = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let kind = load::FileKind::Text;
    let (width, viewport) = (420.0, 300.0);
    let mut lay = windowed(&doc, width, 0.0, viewport);
    // Typing that crosses the wrap boundary, a split, a join, an edit
    // at the very end of the file.
    let steps: &[(usize, usize, &str)] = &[
        (4, 4, "very "),
        (10, 10, "extremely long and wordy "),
        (80, 80, "\n"),
        (76, 77, ""),
        (0, 1, ""),
    ];
    for &(start, end, text) in steps {
        fast_keystroke(
            &mut doc,
            &mut reference,
            kind,
            &mut lay,
            start..end,
            text,
            0.0,
            viewport,
        );
        let fresh = windowed(&reference, width, 0.0, viewport);
        assert_same_layout(&lay, &doc, &fresh, &reference);
    }
    let end = doc.source.len();
    fast_keystroke(
        &mut doc,
        &mut reference,
        kind,
        &mut lay,
        end..end,
        "\ntail",
        0.0,
        viewport,
    );
    let fresh = windowed(&reference, width, 0.0, viewport);
    assert_same_layout(&lay, &doc, &fresh, &reference);
}

#[test]
fn the_layout_splice_matches_a_fresh_pass_on_a_code_file() {
    let mut source = String::new();
    for i in 0..40 {
        source.push_str(&format!("let value_{i} = compute({i});\n"));
    }
    let path = std::env::temp_dir().join("oryx_fastpath_code_test.rs");
    std::fs::write(&path, &source).unwrap();
    let mut doc = load::open(&path, None).unwrap().document;
    let mut reference = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let kind = load::FileKind::Code("rust");
    let (width, viewport) = (700.0, 300.0);
    let mut lay = windowed(&doc, width, 0.0, viewport);
    let steps: &[(usize, usize, &str)] = &[
        (10, 10, "x"),
        (
            40,
            40,
            " + extra_term_making_the_line_wrap_around_the_panel_width",
        ),
        (100, 100, "\n"),
        (100, 101, ""),
    ];
    for &(start, end, text) in steps {
        fast_keystroke(
            &mut doc,
            &mut reference,
            kind,
            &mut lay,
            start..end,
            text,
            0.0,
            viewport,
        );
        let fresh = windowed(&reference, width, 0.0, viewport);
        assert_same_layout(&lay, &doc, &fresh, &reference);
    }
}

/// `assert_same_layout`, with each field of a run a reader or the
/// painter takes, and the records of the code lines: what a key
/// spliced in place leaves is what a fill makes.
fn assert_same_window(a: &LayoutDoc, doc_a: &Document, b: &LayoutDoc, doc_b: &Document, at: &str) {
    assert_same_layout(a, doc_a, b, doc_b);
    for (x, y) in a.runs.iter().zip(b.runs.iter()) {
        let text = a.run_text(doc_a, x);
        assert_eq!(
            (
                x.baseline,
                x.size,
                x.line_height,
                x.weight,
                x.italic,
                x.color
            ),
            (
                y.baseline,
                y.size,
                y.line_height,
                y.weight,
                y.italic,
                y.color
            ),
            "{at}: the run {text:?}"
        );
        assert_eq!(
            (x.block, x.span),
            (y.block, y.span),
            "{at}: the run {text:?}"
        );
        assert_eq!(a.run_family(x), b.run_family(y), "{at}: the run {text:?}");
    }
    assert_eq!(a.code_lines, b.code_lines, "{at}: the records of the lines");
}

/// A key that moves no row is spliced in place, and the window is
/// what a fill makes of the new text. A key on an empty line, one
/// that empties a line, a line break, a join and a line that gains a
/// row clear the window, as before.
#[test]
fn a_key_that_moves_no_row_is_spliced_in_place() {
    use oryx::layout::KeySplice::{Cleared, InPlace};
    let long =
        "let wrapped = a_long_name_one + a_long_name_two + a_long_name_three + a_long_name_four;";
    let mut source = String::new();
    for i in 0..12 {
        source.push_str(&format!("let value_{i} = compute({i});\n"));
    }
    source.push('\n');
    source.push_str(long);
    source.push_str("\nx\nlast();\n");
    let path = std::env::temp_dir().join("oryx_key_in_place_test.rs");
    std::fs::write(&path, &source).unwrap();
    let mut doc = load::open(&path, None).unwrap().document;
    let mut reference = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let kind = load::FileKind::Code("rust");
    let (width, viewport) = (420.0, 600.0);
    let mut lay = windowed(&doc, width, 0.0, viewport);
    // The edit by the text it is found at, its distance from that
    // text's start, the bytes it replaces, its text, and what the
    // layout answers.
    let steps: &[(&str, usize, usize, &str, oryx::layout::KeySplice, &str)] = &[
        ("value_3", 0, 0, "x", InPlace, "a letter"),
        ("xvalue_3", 0, 1, "", InPlace, "a letter deleted"),
        (
            "a_long_name_two",
            0,
            1,
            "A",
            InPlace,
            "a letter replaced in a line of several rows",
        ),
        (
            "compute(11);\n\n",
            13,
            0,
            "y",
            Cleared,
            "a letter on an empty line",
        ),
        (
            "\ny\nlet wrapped",
            1,
            1,
            "",
            Cleared,
            "the one letter of a line deleted",
        ),
        ("last();", 0, 0, "\n", Cleared, "a line break"),
        ("\nlast();", 0, 1, "", Cleared, "a join"),
        ("x\nlast();", 0, 1, "", Cleared, "a line emptied"),
        (
            "compute(5)",
            0,
            0,
            "a_term_long_enough_to_take_the_line_onto_a_second_row + ",
            Cleared,
            "a line that gains a row",
        ),
        (
            "compute(5)",
            0,
            1,
            "C",
            InPlace,
            "a letter in the line of two rows",
        ),
    ];
    for &(needle, offset, cut, text, expected, name) in steps {
        let start = doc
            .source
            .find(needle)
            .unwrap_or_else(|| panic!("{name}: {needle:?}"))
            + offset;
        let spliced = fast_keystroke(
            &mut doc,
            &mut reference,
            kind,
            &mut lay,
            start..start + cut,
            text,
            0.0,
            viewport,
        );
        assert_eq!(spliced, expected, "{name}");
        let fresh = windowed(&reference, width, 0.0, viewport);
        assert_same_window(&lay, &doc, &fresh, &reference, name);
    }
}

/// Random keys inside one line, on a file with an empty line, a line
/// of two rows, right-to-left text, tabs and an emoji: after each key
/// the window is what a fill makes of the new text, whether the key
/// was spliced in place or the window was cleared.
#[test]
#[ignore]
fn fuzz_key_in_place() {
    use proptest::prelude::*;
    const LINES: [&str; 10] = [
        "fn main() {",
        "    let value = compute(1, 2);",
        "",
        "let wrapped = a_long_name_one + a_long_name_two + a_long_name_three + a_long_name_four;",
        "\tif ready {\treturn;\t}",
        "// \u{647}\u{630}\u{627} \u{646}\u{635} \u{639}\u{631}\u{628}\u{64a} and Latin",
        "let face = \"\u{1f600}\";",
        "x",
        "    }",
        "// the end",
    ];
    const TEXTS: [&str; 9] = [
        "",
        "a",
        "\u{e9}",
        "x y",
        "\t",
        "\u{639}",
        "\u{1f600}",
        "a_token_long_enough_to_take_a_line_onto_another_row_",
        "(){}",
    ];
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    let in_place = std::cell::Cell::new(0usize);
    proptest!(config, |(
        text_file in any::<bool>(),
        keys in prop::collection::vec((0usize..30, 0usize..200, 0usize..3, 0usize..9), 1..14),
    )| {
        let source: String = (0..30).map(|i| format!("{}\n", LINES[i % 10])).collect();
        let name = if text_file { "oryx_fuzz_key_in_place.txt" } else { "oryx_fuzz_key_in_place.rs" };
        let path = std::env::temp_dir().join(format!("{}_{name}", std::process::id()));
        std::fs::write(&path, &source).unwrap();
        let mut doc = load::open(&path, None).unwrap().document;
        let mut reference = load::open(&path, None).unwrap().document;
        std::fs::remove_file(&path).ok();
        let kind = if text_file { load::FileKind::Text } else { load::FileKind::Code("rust") };
        let (width, viewport) = (420.0, 600.0);
        let mut lay = windowed(&doc, width, 0.0, viewport);
        for (step, (line, column, cut, text)) in keys.into_iter().enumerate() {
            // The key's place: a character of the line, and up to two
            // characters after it replaced.
            let start_of: Vec<usize> = std::iter::once(0)
                .chain(doc.source.match_indices('\n').map(|(i, _)| i + 1))
                .collect();
            let line = line % (start_of.len() - 1);
            let text_of = &doc.source[start_of[line]..start_of[line + 1] - 1];
            let bounds: Vec<usize> = text_of
                .char_indices()
                .map(|(i, _)| i)
                .chain(std::iter::once(text_of.len()))
                .collect();
            let from = column % bounds.len();
            let to = (from + cut).min(bounds.len() - 1);
            let range = start_of[line] + bounds[from]..start_of[line] + bounds[to];
            let spliced = fast_keystroke(
                &mut doc,
                &mut reference,
                kind,
                &mut lay,
                range.clone(),
                TEXTS[text],
                0.0,
                viewport,
            );
            if spliced == oryx::layout::KeySplice::InPlace {
                in_place.set(in_place.get() + 1);
            }
            let fresh = windowed(&reference, width, 0.0, viewport);
            let at = format!("step {step}, line {line}, bytes {range:?}, {:?}, {spliced:?}", TEXTS[text]);
            assert_same_window(&lay, &doc, &fresh, &reference, &at);
        }
    });
    assert!(in_place.get() > 0, "no key was spliced in place");
}

#[test]
fn enters_at_the_end_of_a_code_file_add_placed_rows() {
    let mut source = String::new();
    for i in 0..40 {
        source.push_str(&format!("let value_{i} = compute({i});\n"));
    }
    let path = std::env::temp_dir().join("oryx_fastpath_tail_rows.rs");
    std::fs::write(&path, &source).unwrap();
    let mut doc = load::open(&path, None).unwrap().document;
    let mut reference = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let kind = load::FileKind::Code("rust");
    let (width, viewport) = (700.0, 2000.0);
    let mut lay = windowed(&doc, width, 0.0, viewport);
    let before = lay.height;
    let row = lay
        .code_line_seat(0, 0)
        .expect("a placed code block")
        .height;
    for _ in 0..3 {
        let end = doc.source.len();
        fast_keystroke(
            &mut doc,
            &mut reference,
            kind,
            &mut lay,
            end..end,
            "\n",
            0.0,
            viewport,
        );
    }
    assert!(
        ((lay.height - before) - DocY::from(3.0 * row)).abs() < 0.5,
        "three rows taller: {} against {}",
        lay.height - before,
        3.0 * row
    );
    let last = lay
        .code_line_seat(0, 42)
        .expect("the third new row is placed");
    let mut fonts = fonts();
    // After the final newline the caret opens a row of its own, below
    // the last placed row and still inside the page's bottom margin.
    let seat = oryx::edit::caret::Caret::at(doc.source.len())
        .geometry(&lay, &doc, &mut fonts)
        .expect("the caret has a row");
    assert!(
        (seat.y - (last.y + DocY::from(row))).abs() < 0.5
            && seat.y + DocY::from(seat.h) <= lay.height + 0.5,
        "the caret stands one row below the last row, inside the page: {} vs {} in {}",
        seat.y,
        last.y + DocY::from(row),
        lay.height
    );
    let fresh = windowed(&reference, width, 0.0, viewport);
    assert_same_layout(&lay, &doc, &fresh, &reference);
}

#[test]
fn the_layout_splice_holds_in_a_mid_document_band() {
    let mut source = String::new();
    for i in 0..400 {
        source.push_str(&format!("line number {i} with a few words on it\n"));
    }
    let path = std::env::temp_dir().join("oryx_fastpath_band_test.txt");
    std::fs::write(&path, &source).unwrap();
    let mut doc = load::open(&path, None).unwrap().document;
    let mut reference = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let kind = load::FileKind::Text;
    let (width, viewport) = (800.0, 200.0);
    let full = windowed(&doc, width, 0.0, viewport);
    let scroll = full.height / 2.0;
    let mut lay = windowed(&doc, width, scroll, viewport);
    // An edit inside the band: the offset of a line near the middle.
    let at = doc.source.len() / 2;
    fast_keystroke(
        &mut doc,
        &mut reference,
        kind,
        &mut lay,
        at..at,
        "inserted words \n",
        scroll,
        viewport,
    );
    let fresh = windowed(&reference, width, scroll, viewport);
    assert_same_layout(&lay, &doc, &fresh, &reference);
}

/// The speculation trigger reads the visible code lines off the placed
/// layout: which block, which line range, padded a screen each way.
#[test]
fn visible_code_lines_cover_the_padded_viewport() {
    let source: String = (0..600).map(|i| format!("let v{i} = {i};\n")).collect();
    let path = std::env::temp_dir().join("oryx_visible_lines_test.rs");
    std::fs::write(&path, &source).unwrap();
    let doc = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let mut fonts = fonts();
    let l = lay_doc(&doc, 800.0, &mut fonts);
    let step = l.approx_top(0, 1).unwrap() - l.approx_top(0, 0).unwrap();
    assert!(step > 0.0, "code lines advance down the page");

    let top = l.approx_top(0, 300).unwrap();
    let visible = code_lines_in(&l, &doc, top..top + step * 10.0);
    assert_eq!(visible.len(), 1, "one block answers");
    let (block, lines) = &visible[0];
    assert_eq!(*block, 0);
    assert!(
        lines.start <= 300 && lines.end >= 310,
        "the band's lines are covered, got {lines:?}"
    );
    assert!(
        lines.start >= 299 && lines.end <= 312,
        "the answer stays tight around the band, got {lines:?}"
    );

    let all = code_lines_in(&l, &doc, 0.0..l.height);
    assert_eq!(all[0].1, 0..600, "the whole page answers every line");
    assert!(
        code_lines_in(&l, &doc, l.height + 1000.0..l.height + 2000.0).is_empty(),
        "past the document nothing is visible"
    );
}

/// The reader's ask, end to end: Ctrl+End on a document the pass is
/// still placing lands short of the file's end, and the held jump
/// seats the view at the true end once the pass completes.
#[test]
fn a_held_bottom_jump_reaches_the_document_end() {
    use oryx::paint::scroll::{self, BottomHold};
    let source: String = (0..20_000)
        .map(|i| format!("line number {i} with a few words on it\n"))
        .collect();
    let path = std::env::temp_dir().join("oryx_bottom_hold_test.txt");
    std::fs::write(&path, &source).unwrap();
    let doc = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let theme = Theme::default_dark();
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let cfg = cfg();
    let viewport = 800.0;
    let (mut lay, mut pass) = layout_begin(&doc, &cfg, 1000.0);
    let slice = Duration::from_millis(16);
    // The first slice, then the reader's jump: the app's Bottom.
    layout_more(
        &doc,
        &theme,
        &mut fonts,
        &mut media,
        &cfg,
        &mut lay,
        &mut pass,
        Some(Instant::now() + slice),
    );
    let mut hold = BottomHold::default();
    let mut scroll_y = scroll::clamp(lay.height, lay.height, viewport);
    hold.take(scroll_y, pass.is_complete());
    let landed_first = scroll_y;
    // The pass runs on, a slice per frame, as the app drives it.
    loop {
        let done = layout_more(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &cfg,
            &mut lay,
            &mut pass,
            Some(Instant::now() + slice),
        );
        if hold.settle(scroll_y, done) {
            scroll_y = scroll::clamp(lay.height, lay.height, viewport);
        }
        if done {
            break;
        }
    }
    assert!(
        landed_first < lay.height - DocY::from(viewport),
        "the fixture must outlast one slice, or it proves nothing"
    );
    assert_eq!(
        scroll_y,
        lay.height - DocY::from(viewport),
        "the held jump seats the view at the completed document's end"
    );
}

/// The markdown source view draws bold and italic in the mono face's
/// own styles. A monospace family draws them at the regular advance, so
/// a styled line must occupy exactly the width of a plain line of the
/// same length: the source view is a grid and a marker must not shift
/// the character under it.
#[test]
fn markdown_source_styles_keep_the_grid() {
    let mut doc =
        oryx::edit::source_document(load::FileKind::Markdown, "**bold**\n*slant*\n12345678\n")
            .expect("markdown opens its source");
    highlight_all(&mut doc);
    let l = lay_doc(&doc, 900.0, &mut fonts());
    let row_width = |row: usize| -> f32 {
        l.runs
            .iter()
            .filter(|r| r.span == row)
            .map(|r| r.width)
            .sum()
    };
    let plain = row_width(2);
    assert!(plain > 0.0, "the plain row laid out");
    assert!(
        (row_width(0) - plain).abs() < 0.01,
        "bold row {} vs plain row {plain}",
        row_width(0)
    );
    let slant = row_width(1);
    assert!(
        (slant - plain * 7.0 / 8.0).abs() < 0.01,
        "italic row {slant} vs seven columns of {plain} over eight"
    );
    let styled: Vec<&TextRun> = l.runs.iter().filter(|r| r.span == 0).collect();
    assert!(
        styled.iter().any(|r| r.weight > 400),
        "the bold row carries the bold face"
    );
    assert!(
        l.runs.iter().filter(|r| r.span == 1).any(|r| r.italic),
        "the italic row carries the slanted face"
    );
}

// ---- Script routing to the designated faces ----

/// The first run whose resolved text contains the needle.
fn find_containing<'a>(l: &'a LayoutDoc, doc: &'a Document, needle: &str) -> &'a TextRun {
    l.runs
        .iter()
        .find(|r| l.run_text(doc, r).contains(needle))
        .unwrap_or_else(|| panic!("no run containing {needle:?}"))
}

#[test]
fn arabic_and_hebrew_runs_render_in_their_faces() {
    let (doc, l) = lay2("سلام hello שלום", 600.0);
    let arabic = find_containing(&l, &doc, "سلام");
    assert_eq!(l.run_family(arabic), ARABIC_FAMILY);
    let latin = find_containing(&l, &doc, "hello");
    assert_eq!(l.run_family(latin), BODY_FAMILY);
    let hebrew = find_containing(&l, &doc, "שלום");
    assert_eq!(l.run_family(hebrew), HEBREW_FAMILY);
}

#[test]
fn a_vowel_mark_is_in_the_run_of_the_sign_that_shows_it() {
    // A text on the vowel marks shows each on a dotted circle or on a
    // dash. The sign has no script of its own and goes with its mark:
    // in a run without it, the mark is drawn beside the sign.
    for (src, shown, family) in [
        (
            "qamats \u{25cc}\u{5b8} x\n",
            "\u{25cc}\u{5b8} ",
            HEBREW_FAMILY,
        ),
        (
            "fatha \u{25cc}\u{64e} x\n",
            "\u{25cc}\u{64e} ",
            ARABIC_FAMILY,
        ),
        ("hiriq -\u{5b4} x\n", "-\u{5b4} ", HEBREW_FAMILY),
    ] {
        let (doc, l) = lay2(src, 700.0);
        let runs: Vec<(&str, &str)> = l
            .runs
            .iter()
            .map(|run| (l.run_text(&doc, run), l.run_family(run)))
            .collect();
        assert!(runs.contains(&(shown, family)), "{src:?}: {runs:?}");
    }
}

#[test]
fn bold_arabic_keeps_its_weight_in_the_arabic_face() {
    let (doc, l) = lay2("**اعلم** أن", 600.0);
    let bold = find_containing(&l, &doc, "اعلم");
    assert_eq!(l.run_family(bold), ARABIC_FAMILY);
    assert_eq!(bold.weight, 700, "the bold span keeps its weight");
    let plain = find_containing(&l, &doc, "أن");
    assert_eq!(l.run_family(plain), ARABIC_FAMILY);
    assert_eq!(plain.weight, 400);
}

#[test]
fn italic_arabic_shapes_upright() {
    let (doc, l) = lay2("*سلام* عليكم", 600.0);
    let routed = find_containing(&l, &doc, "سلام");
    assert_eq!(l.run_family(routed), ARABIC_FAMILY);
    assert!(
        !routed.italic,
        "no italic cut exists; the face stays upright"
    );
}

#[test]
fn arabic_in_inline_code_keeps_the_code_face() {
    let (doc, l) = lay2("`سلام` text", 600.0);
    let code = find_containing(&l, &doc, "سلام");
    assert_eq!(l.run_family(code), CODE_FAMILY);
}

#[test]
fn a_hebrew_heading_routes_like_body_text() {
    let (doc, l) = lay2("# שלום עולם", 600.0);
    let heading = find_containing(&l, &doc, "שלום");
    assert_eq!(l.run_family(heading), HEBREW_FAMILY);
}

// ---- RTL paragraphs: paint agreement and mirrored furniture ----

const ARABIC_PARAGRAPH: &str = "اعلم أن فن التاريخ فن عزيز المذهب جم الفوائد شريف الغاية إذ هو يوقفنا على أحوال الماضين من الأمم في أخلاقهم والأنبياء في سيرهم والملوك في دولهم وسياستهم";

fn lay_justified(source: &str, width: f32) -> (Document, LayoutDoc) {
    let doc = markdown::parse(source);
    let mut media = MediaCache::offline(PathBuf::from("."));
    let mut c = cfg();
    c.justify = true;
    let mut f = fonts();
    let l = layout(&doc, &Theme::default_dark(), &mut f, &mut media, &c, width);
    (doc, l)
}

/// Right extents of every visual line, keyed by the runs' line top.
fn line_edges(l: &LayoutDoc) -> Vec<(DocY, f32)> {
    let mut lines: Vec<(DocY, f32)> = Vec::new();
    for r in &l.runs {
        match lines.iter_mut().find(|(y, _)| (*y - r.y).abs() < 0.5) {
            Some((_, edge)) => *edge = edge.max(r.x + r.width),
            None => lines.push((r.y, r.x + r.width)),
        }
    }
    lines
}

#[test]
fn a_ragged_rtl_paragraph_stays_inside_the_column_and_ends_flush_right() {
    let (_, l) = lay2(ARABIC_PARAGRAPH, 500.0);
    for r in &l.runs {
        assert!(r.x >= -0.5, "a run starts left of the page: x {}", r.x);
        assert!(
            r.x + r.width <= 500.5,
            "a run leaves the column: x {} width {}",
            r.x,
            r.width
        );
    }
    let lines = line_edges(&l);
    assert!(
        lines.len() >= 3,
        "the fixture wraps, got {} lines",
        lines.len()
    );
    let right = lines.iter().map(|(_, e)| *e).fold(f32::MIN, f32::max);
    for (y, edge) in &lines {
        assert!(
            (edge - right).abs() < 1.0,
            "flush right: the line at y {y} ends at {edge}, the paragraph at {right}"
        );
    }
}

#[test]
fn a_justified_rtl_paragraph_tiles_without_overlap() {
    let (doc, l) = lay_justified(ARABIC_PARAGRAPH, 500.0);
    let mut lines: Vec<(DocY, Vec<&TextRun>)> = Vec::new();
    for r in &l.runs {
        match lines.iter_mut().find(|(y, _)| (*y - r.y).abs() < 0.5) {
            Some((_, runs)) => runs.push(r),
            None => lines.push((r.y, vec![r])),
        }
    }
    assert!(
        lines.len() >= 3,
        "the fixture wraps, got {} lines",
        lines.len()
    );
    for (y, runs) in lines.iter_mut() {
        runs.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
        for pair in runs.windows(2) {
            assert!(
                pair[1].x >= pair[0].x + pair[0].width - 0.5,
                "runs overlap on the line at y {y}: [{} + {}] then [{}]",
                pair[0].x,
                pair[0].width,
                pair[1].x
            );
        }
    }
    for r in &l.runs {
        assert!(
            r.width > 0.0,
            "every run spans left to right: x {} width {}",
            r.x,
            r.width
        );
        let t = l.run_text(&doc, r);
        assert!(
            ARABIC_PARAGRAPH.contains(t.trim()),
            "a run's text is not a piece of the source: {t:?}"
        );
        assert!(
            !t.trim().contains(' '),
            "a stretched space hides inside a group: {t:?}"
        );
    }
}

#[test]
fn an_rtl_list_item_carries_its_bullet_on_the_right() {
    let (doc, l) = lay2("- سلام عليكم", 600.0);
    let text = find_containing(&l, &doc, "سلام");
    let marker = find_text(&l, &doc, "\u{2022}");
    assert!(
        marker.x >= text.x + text.width - 0.5,
        "the bullet sits right of the text: bullet x {}, text ends {}",
        marker.x,
        text.x + text.width
    );
}

#[test]
fn nested_rtl_items_indent_from_the_right() {
    let (doc, l) = lay2("- خارجي\n  - داخلي", 800.0);
    let outer = find_containing(&l, &doc, "خارجي");
    let inner = find_containing(&l, &doc, "داخلي");
    assert!(
        inner.x + inner.width <= outer.x + outer.width - 24.0 + 0.5,
        "the nested item steps in from the right: outer ends {}, inner ends {}",
        outer.x + outer.width,
        inner.x + inner.width
    );
}

#[test]
fn an_rtl_quote_carries_its_bar_on_the_right() {
    let (doc, l) = lay2("> سلام عليكم", 600.0);
    let t = Theme::default_dark();
    let text = find_containing(&l, &doc, "سلام");
    let bar = l
        .rects
        .iter()
        .filter(|r| r.color == t.blocks.quote_bar)
        .max_by(|a, b| a.x.partial_cmp(&b.x).unwrap())
        .expect("the quote bar exists");
    assert!(
        bar.x >= text.x + text.width - 0.5,
        "the bar sits right of the text: bar x {}, text ends {}",
        bar.x,
        text.x + text.width
    );
}

#[test]
fn an_rtl_heading_ends_flush_right() {
    let (doc, l) = lay2("# مقدمة\n\nاعلم أن فن التاريخ فن عزيز المذهب", 600.0);
    let heading = find_containing(&l, &doc, "مقدمة");
    let body = find_containing(&l, &doc, "اعلم");
    let body_right = l
        .runs
        .iter()
        .filter(|r| (r.y - body.y).abs() < 0.5)
        .map(|r| r.x + r.width)
        .fold(f32::MIN, f32::max);
    assert!(
        (heading.x + heading.width - body_right).abs() < 1.0,
        "the heading ends where the body does: heading {}, body {}",
        heading.x + heading.width,
        body_right
    );
}

#[test]
fn mixed_direction_blocks_interleave() {
    let (doc, l) = lay2(
        "اعلم أن فن التاريخ\n\nplain latin paragraph\n\nשלום עולם",
        600.0,
    );
    let arabic = find_containing(&l, &doc, "اعلم");
    let latin = find_containing(&l, &doc, "plain");
    let hebrew = find_containing(&l, &doc, "שלום");
    assert!(
        latin.x < arabic.x,
        "the latin block starts at the left, the arabic at the right"
    );
    assert!(
        (arabic.x + arabic.width) > (latin.x + latin.width),
        "the arabic block reaches the right edge"
    );
    assert!(
        ((hebrew.x + hebrew.width) - (arabic.x + arabic.width)).abs() < 1.0,
        "hebrew and arabic share the right edge"
    );
}

// ---- The direction cycle: forced RTL and LTR ----

fn lay_dir(source: &str, width: f32, direction: DirectionMode) -> (Document, LayoutDoc) {
    let doc = markdown::parse(source);
    let mut media = MediaCache::offline(PathBuf::from("."));
    let c = ViewConfig { direction, ..cfg() };
    let mut f = fonts();
    let l = layout(&doc, &Theme::default_dark(), &mut f, &mut media, &c, width);
    (doc, l)
}

#[test]
fn the_direction_cycle_steps_auto_rtl_ltr() {
    assert_eq!(DirectionMode::Auto.step(), DirectionMode::Rtl);
    assert_eq!(DirectionMode::Rtl.step(), DirectionMode::Ltr);
    assert_eq!(DirectionMode::Ltr.step(), DirectionMode::Auto);
}

#[test]
fn a_latin_paragraph_under_forced_rtl_aligns_right() {
    let text = "plain latin words keep their own order ".repeat(4);
    let (_, l) = lay_dir(&text, 500.0, DirectionMode::Rtl);
    let lines = line_edges(&l);
    assert!(lines.len() >= 2, "the fixture wraps, got {}", lines.len());
    let right = lines.iter().map(|(_, e)| *e).fold(f32::MIN, f32::max);
    assert!(right > 400.0, "the paragraph uses the width, got {right}");
    for (y, edge) in &lines {
        assert!(
            (edge - right).abs() < 1.0,
            "forced RTL is flush right: the line at y {y} ends at {edge}, the paragraph at {right}"
        );
    }
}

#[test]
fn a_latin_list_item_under_forced_rtl_mirrors_its_bullet() {
    let (doc, l) = lay_dir("- latin item", 600.0, DirectionMode::Rtl);
    let text = find_containing(&l, &doc, "latin");
    let marker = find_text(&l, &doc, "\u{2022}");
    assert!(
        marker.x >= text.x + text.width - 0.5,
        "the bullet mirrors to the right: bullet x {}, text ends {}",
        marker.x,
        text.x + text.width
    );
}

#[test]
fn an_arabic_paragraph_under_forced_ltr_aligns_left() {
    let (_, l) = lay_dir(ARABIC_PARAGRAPH, 500.0, DirectionMode::Ltr);
    let mut lines: Vec<(DocY, f32)> = Vec::new();
    for r in &l.runs {
        match lines.iter_mut().find(|(y, _)| (*y - r.y).abs() < 0.5) {
            Some((_, lo)) => *lo = lo.min(r.x),
            None => lines.push((r.y, r.x)),
        }
    }
    assert!(lines.len() >= 3, "the fixture wraps, got {}", lines.len());
    let left = lines.iter().map(|(_, lo)| *lo).fold(f32::MAX, f32::min);
    for (y, lo) in &lines {
        assert!(
            (lo - left).abs() < 1.0,
            "forced LTR is flush left: the line at y {y} starts at {lo}, the paragraph at {left}"
        );
    }
    let (doc, l) = lay_dir("- سلام عليكم", 600.0, DirectionMode::Ltr);
    let text = find_containing(&l, &doc, "سلام");
    let marker = find_text(&l, &doc, "\u{2022}");
    assert!(
        marker.x < text.x,
        "the bullet returns to the left: bullet x {}, text x {}",
        marker.x,
        text.x
    );
}

#[test]
fn code_and_tables_ignore_the_forced_direction() {
    let code = "```\nlet x = 1;\n```";
    let (_, auto) = lay_dir(code, 600.0, DirectionMode::Auto);
    let (_, forced) = lay_dir(code, 600.0, DirectionMode::Rtl);
    assert_eq!(auto.runs.len(), forced.runs.len());
    for (a, f) in auto.runs.iter().zip(&forced.runs) {
        assert!((a.x - f.x).abs() < 0.01, "code lays out identically");
    }
    let table = "| alpha | beta |\n|---|---|\n| gamma | delta |";
    let (_, auto) = lay_dir(table, 600.0, DirectionMode::Auto);
    let (_, forced) = lay_dir(table, 600.0, DirectionMode::Rtl);
    assert_eq!(auto.runs.len(), forced.runs.len());
    for (a, f) in auto.runs.iter().zip(&forced.runs) {
        assert!((a.x - f.x).abs() < 0.01, "columns keep their order");
    }
}

/// The runs of each visual line, from the top, each line from the left.
fn rows_of(l: &LayoutDoc) -> Vec<Vec<&TextRun>> {
    let mut rows: Vec<(DocY, Vec<&TextRun>)> = Vec::new();
    for run in &l.runs {
        let top = run.y + DocY::from(run.rise);
        match rows.iter_mut().find(|(y, _)| (*y - top).abs() < 0.5) {
            Some((_, row)) => row.push(run),
            None => rows.push((top, vec![run])),
        }
    }
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter()
        .map(|(_, mut row)| {
            row.sort_by(|a, b| a.x.total_cmp(&b.x));
            row
        })
        .collect()
}

/// The texts of a line's runs, from the left.
fn texts_of(l: &LayoutDoc, doc: &Document, row: &[&TextRun]) -> Vec<String> {
    row.iter()
        .map(|run| l.run_text(doc, run).to_string())
        .collect()
}

#[test]
fn a_line_after_a_hard_break_has_the_direction_of_its_paragraph() {
    // The second line reads the other way alone. In its paragraph it is
    // at the paragraph's side, its full stop at the end of that side.
    let (doc, l) = lay2("שלום עולם.\\\nabc def.\n", 600.0);
    let rows = rows_of(&l);
    assert_eq!(rows.len(), 2, "two lines");
    assert!(
        l.runs.iter().all(|run| run.line_rtl),
        "each line reads right to left"
    );
    assert_eq!(texts_of(&l, &doc, &rows[1]), [".", "abc def"]);
    let right = |row: &[&TextRun]| row.iter().map(|r| r.x + r.width).fold(f32::MIN, f32::max);
    assert!(
        (right(&rows[0]) - right(&rows[1])).abs() < 0.5,
        "the two lines end at the right margin: {} and {}",
        right(&rows[0]),
        right(&rows[1])
    );

    let (doc, l) = lay2("abc def.\\\nשלום עולם.\n", 600.0);
    let rows = rows_of(&l);
    assert_eq!(rows.len(), 2, "two lines");
    assert!(
        l.runs.iter().all(|run| !run.line_rtl),
        "each line reads left to right"
    );
    assert_eq!(texts_of(&l, &doc, &rows[1]), ["שלום עולם", "."]);
    assert!(
        (rows[0][0].x - rows[1][0].x).abs() < 0.5,
        "the two lines start at the left margin: {} and {}",
        rows[0][0].x,
        rows[1][0].x
    );
}

#[test]
fn a_forced_direction_is_the_direction_of_a_paragraph() {
    // A forced direction is the paragraph's own: the full stop of a
    // sentence is at the end of that side, as with a direction given
    // to a page of a browser.
    let (doc, l) = lay_dir("Hello world.\n", 600.0, DirectionMode::Rtl);
    let rows = rows_of(&l);
    assert_eq!(texts_of(&l, &doc, &rows[0]), [".", "Hello world"]);
    assert!(l.runs.iter().all(|run| run.line_rtl));

    let (doc, l) = lay_dir("שלום עולם.\n", 600.0, DirectionMode::Ltr);
    let rows = rows_of(&l);
    assert_eq!(texts_of(&l, &doc, &rows[0]), ["שלום עולם", "."]);
    assert!(l.runs.iter().all(|run| !run.line_rtl));
}

#[test]
fn a_chunk_of_a_long_paragraph_has_the_direction_of_its_paragraph() {
    // A paragraph over 64 KB is shaped in chunks. Most rows of these
    // two start on a word of the other direction, a chunk's first row
    // too, and each row still reads as the paragraph does.
    let arabic = format!("نص {}", "abc def ghi jkl mno pqr نص ".repeat(2_600));
    assert!(arabic.len() > 70_000);
    let (_, l) = lay2(&arabic, 700.0);
    assert!(
        l.runs.iter().all(|run| run.line_rtl),
        "each row of a right-to-left paragraph reads right to left"
    );
    let edges = line_edges(&l);
    let right = edges.iter().map(|(_, edge)| *edge).fold(f32::MIN, f32::max);
    let off = edges
        .iter()
        .filter(|(_, edge)| (edge - right).abs() > 1.0)
        .count();
    assert_eq!(
        off,
        0,
        "of {} rows, each ends at the right margin",
        edges.len()
    );

    let latin = format!("abc {}", "نص عربي طويل هنا abc ".repeat(2_600));
    assert!(latin.len() > 70_000);
    let (_, l) = lay2(&latin, 700.0);
    assert!(
        l.runs.iter().all(|run| !run.line_rtl),
        "each row of a left-to-right paragraph reads left to right"
    );
    let rows = rows_of(&l);
    let left = rows.iter().map(|row| row[0].x).fold(f32::MAX, f32::min);
    let off = rows
        .iter()
        .filter(|row| (row[0].x - left).abs() > 1.0)
        .count();
    assert_eq!(
        off,
        0,
        "of {} rows, each starts at the left margin",
        rows.len()
    );
}

#[test]
fn a_word_wider_than_its_line_keeps_its_letters_when_its_paragraph_s_direction_is_given() {
    // The shaper drops the first row of a word wider than the line
    // when the word reads the other way than its paragraph and follows
    // a word of its own direction. A line shaped with its direction
    // given holds each letter.
    let cases = [
        (
            "see https://example.org/averyveryverylongpathwithnobreakinsideitatallforsure here.\n",
            DirectionMode::Rtl,
        ),
        (
            "שלום אבגדהוזחטיכלמנסעפצקרשתאבגדהוזחטיכלמנסעפצקרשתאבגדהוזחטיכלמנסעפצקרשת כאן.\n",
            DirectionMode::Ltr,
        ),
    ];
    for (source, direction) in cases {
        let (doc, l) = lay_dir(source, 300.0, direction);
        let letters = |text: &str| {
            let mut letters: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
            letters.sort_unstable();
            letters
        };
        let shown: String = l.runs.iter().map(|run| l.run_text(&doc, run)).collect();
        assert!(rows_of(&l).len() > 2, "the long word wraps: {source:?}");
        assert_eq!(
            letters(&shown).len(),
            letters(source).len(),
            "the letters on the rows of {source:?}: {shown:?}"
        );
        assert_eq!(letters(&shown), letters(source), "{source:?}");
    }
}

#[test]
fn a_page_under_a_forced_direction_is_the_page_of_its_text_after_a_direction_mark() {
    // The shaper reads a paragraph's direction in its first strong
    // character, and a direction mark is one: the page of a text after
    // a mark is the shaper's own layout in that direction. A forced
    // direction gives the same page, run for run.
    let texts = [
        "Hello world.",
        "Hello (world) and [more] here.",
        "iPhone هو هاتف ذكي من شركة Apple (أبل) صدر عام 2007، ويعمل بنظام iOS 17.4 منذ مارس 2024.",
        "abc (אבג) def, 12.5% שלום-עולם!",
        "x = 3 + 4 ואז y = x * 2.",
        "שלום (עולם) וגם [עוד] כאן.",
        "العربية is a Semitic language (لغة سامية) with 28 letters, written right to left: من اليمين إلى اليسار.",
        "אבג abc דהו def.",
        "٣ + ٤ = ٧ مع أرقام هندية، و 3 + 4 = 7 بأرقام عربية.",
    ];
    let mut compared = 0;
    for text in texts {
        let natural = lay2(text, 2000.0).1.runs[0].line_rtl;
        let (direction, mark) = if natural {
            (DirectionMode::Ltr, '\u{200e}')
        } else {
            (DirectionMode::Rtl, '\u{200f}')
        };
        let long = format!("{text} ").repeat(4);
        for source in [text, long.as_str()] {
            for (width, justify) in [
                (2000.0, false),
                (420.0, false),
                (260.0, false),
                (420.0, true),
            ] {
                let lay_with = |source: &str, direction: DirectionMode| {
                    let doc = markdown::parse(source);
                    let mut media = MediaCache::offline(PathBuf::from("."));
                    let c = ViewConfig {
                        direction,
                        justify,
                        ..cfg()
                    };
                    let l = layout(
                        &doc,
                        &Theme::default_dark(),
                        &mut fonts(),
                        &mut media,
                        &c,
                        width,
                    );
                    (doc, l)
                };
                let (doc, forced) = lay_with(source, direction);
                let marked = format!("{mark}{source}");
                let (marked_doc, reference) = lay_with(&marked, DirectionMode::Auto);
                let wanted: Vec<_> = reference
                    .runs
                    .iter()
                    .map(|run| (reference.run_text(&marked_doc, run).replace(mark, ""), run))
                    .filter(|(text, _)| !text.is_empty())
                    .collect();
                assert_eq!(
                    forced.runs.len(),
                    wanted.len(),
                    "{source:?} at {width}, justified {justify}"
                );
                for (run, (text, with_mark)) in forced.runs.iter().zip(&wanted) {
                    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
                    assert!(
                        forced.run_text(&doc, run) == text.as_str()
                            && near(run.x, with_mark.x)
                            && near(run.width, with_mark.width)
                            && (run.y - with_mark.y).abs() < 0.01
                            && (run.baseline - with_mark.baseline).abs() < 0.01
                            && run.reading == with_mark.reading
                            && run.line_rtl == with_mark.line_rtl,
                        "{source:?} at {width}, justified {justify}: {:?} at {} and {} wide, against {text:?} at {} and {} wide",
                        forced.run_text(&doc, run),
                        run.x,
                        run.width,
                        with_mark.x,
                        with_mark.width
                    );
                    compared += 1;
                }
            }
        }
    }
    assert!(compared > 500, "{compared} runs compared");
}

// Long lines: one source line at or above `highlight::LONG_LINE` skips
// the grammar and shapes in chunks, and the runs still read the model
// byte for byte.

/// A minified JSON object at least `min_len` bytes long; `spaced` puts
/// a space after each colon and comma, so a chunk can cut after one.
fn long_json_line(min_len: usize, spaced: bool) -> String {
    let mut s = String::from("{");
    let mut i = 0;
    while s.len() < min_len {
        if spaced {
            s.push_str(&format!("\"key{i}\": {i}, "));
        } else {
            s.push_str(&format!("\"key{i}\":{i},"));
        }
        i += 1;
    }
    s.push_str("\"end\":0}");
    s
}

fn code_runs(l: &LayoutDoc, block: usize, line: usize) -> Vec<&TextRun> {
    l.runs
        .iter()
        .filter(|r| r.block == block && r.span == line)
        .collect()
}

#[test]
fn a_line_at_the_long_line_threshold_colors_plain_without_the_grammar() {
    let short = "{\"k\": [1, 2, 3], \"s\": \"v\"}";
    let long = long_json_line(highlight::LONG_LINE, true);
    let doc = markdown::parse(format!("```json\n{short}\n{long}\n```").as_str());
    let BlockKind::CodeBlock {
        lines, language, ..
    } = &doc.blocks[0].kind
    else {
        panic!("a code block");
    };
    let spans = highlight::spans(&doc.source, lines, language.as_deref());
    assert!(
        spans[0].len() > 1,
        "the short line is colored by the grammar"
    );
    assert_eq!(
        spans[1],
        vec![(0..long.len(), highlight::SyntaxRole::Plain)],
        "the long line is one plain range"
    );
}

#[test]
fn a_chunked_code_line_tiles_its_bytes_once_in_order() {
    let line = long_json_line(3 * highlight::LONG_LINE, false);
    let (doc, l) = lay2(&format!("```json\n{line}\n```"), 600.0);
    let runs = code_runs(&l, 0, 0);
    assert!(runs.len() > 10, "a wrapped long line shapes many runs");
    let mut cursor = 0usize;
    let mut last_y = DocY::MIN;
    for r in &runs {
        let TextRef::Model { start, len } = r.text else {
            panic!("a code run reads the model");
        };
        assert_eq!(
            start as usize, cursor,
            "a gap or an overlap at byte {cursor}"
        );
        assert!(r.y >= last_y, "runs go down the panel in byte order");
        last_y = r.y;
        cursor = (start + len) as usize;
    }
    assert_eq!(cursor, line.len(), "the runs end where the line ends");
    assert_eq!(l.run_text(&doc, runs[0]).chars().next(), Some('{'));
    let rows: std::collections::BTreeSet<i64> = runs.iter().map(|r| r.y as i64).collect();
    assert!(rows.len() > 20, "the line wraps into rows: {}", rows.len());
}

#[test]
fn a_chunked_code_line_with_spaces_leaves_only_spaces_uncovered() {
    let line = long_json_line(2 * highlight::LONG_LINE + 100, true);
    let (_doc, l) = lay2(&format!("```json\n{line}\n```"), 600.0);
    let runs = code_runs(&l, 0, 0);
    let mut cursor = 0usize;
    for r in &runs {
        let TextRef::Model { start, len } = r.text else {
            panic!("a code run reads the model");
        };
        let start = start as usize;
        assert!(start >= cursor, "runs overlap at byte {start}");
        assert!(
            line[cursor..start].bytes().all(|b| b == b' '),
            "bytes {cursor}..{start} dropped: {:?}",
            &line[cursor..start]
        );
        cursor = start + len as usize;
    }
    assert!(
        line[cursor..].trim().is_empty(),
        "the tail {:?} dropped",
        &line[cursor..]
    );
}

#[test]
fn a_selection_across_the_chunk_seam_copies_the_line_between() {
    let line = long_json_line(2 * highlight::LONG_LINE + 100, true);
    let (doc, l) = lay2(&format!("```json\n{line}\n```"), 600.0);
    let mut fonts = fonts();
    let runs = code_runs(&l, 0, 0);
    // Every tenth run answers a hit on its first pixel with its own
    // first byte, whichever chunk shaped it.
    for r in runs.iter().step_by(10) {
        let TextRef::Model { start, .. } = r.text else {
            panic!("a code run reads the model");
        };
        let pos = oryx::ui::selection::pos_at(&l, &doc, &mut fonts, r.x + 0.5, r.y + 1.0)
            .expect("a hit on the run");
        assert_eq!(
            pos,
            oryx::ui::selection::ModelPos {
                block: 0,
                span: 0,
                byte: start as usize
            },
            "the run at y {} maps to the wrong byte",
            r.y
        );
    }
    let first = runs[0];
    let last = runs[runs.len() - 1];
    let a = oryx::ui::selection::pos_at(&l, &doc, &mut fonts, first.x + 0.5, first.y + 1.0)
        .expect("a hit on the first run");
    let b = oryx::ui::selection::pos_at(&l, &doc, &mut fonts, last.x + 0.5, last.y + 1.0)
        .expect("a hit on the last run");
    assert!(
        b.byte > 2 * highlight::LONG_LINE,
        "the last run sits past both seams, at byte {}",
        b.byte
    );
    let sel = oryx::ui::selection::Selection { start: a, end: b };
    assert_eq!(
        oryx::ui::selection::plain_text(&sel, &doc),
        line[..b.byte],
        "the copy between the first and the last run"
    );
}

#[test]
fn a_paragraph_with_thousands_of_inline_spans_keeps_every_span_in_order() {
    let src: String = (0..1500).map(|i| format!("w{i} *e{i}* ")).collect();
    let (doc, l) = lay2(&src, 800.0);
    let spans = match &doc.blocks[0].kind {
        BlockKind::Paragraph { spans } => spans.len(),
        other => panic!("a paragraph, not {other:?}"),
    };
    assert!(spans > 1000, "the paragraph holds {spans} spans");
    let runs: Vec<&TextRun> = l.runs.iter().filter(|r| r.block == 0).collect();
    let mut prev: Option<(usize, u32, DocY, f32)> = None;
    let mut text = String::new();
    for r in &runs {
        let TextRef::Model { start, .. } = r.text else {
            panic!("a prose run reads the model");
        };
        if let Some((span, s, y, x)) = prev {
            assert!(
                (r.span, start) > (span, s),
                "runs leave document order at span {} byte {start}",
                r.span
            );
            assert!(
                r.y > y || (r.y == y && r.x >= x),
                "runs leave reading order at span {}",
                r.span
            );
        }
        prev = Some((r.span, start, r.y, r.x));
        text.push_str(l.run_text(&doc, r));
    }
    let squeeze = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    assert_eq!(
        squeeze(&text),
        squeeze(&src.replace('*', "")),
        "every span's text reaches the runs once"
    );
}

/// An empty fenced block is a code block with no line: what stands at
/// the top of the page is asked of its line table, which has nothing.
#[test]
fn an_empty_fence_at_the_top_answers_the_page_start() {
    use oryx::paint::scroll;
    let (doc, l) = lay2("```\n```\n\nText after the empty fence.\n", 400.0);
    assert_eq!(scroll::top_offset(&l, &doc, 0.0), 0);
    assert_eq!(scroll::top_offset(&l, &doc, 1.0), 0);
}

/// A windowed layout of `doc` under `theme`, complete, slid to `scroll`.
fn windowed_in(doc: &Document, theme: &Theme, scroll: f32, viewport: f32) -> LayoutDoc {
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut out, mut pass) = layout_begin(doc, &cfg(), 900.0);
    pass.retain_around(DocY::from(scroll), viewport);
    layout_more(
        doc,
        theme,
        &mut fonts,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
        None,
    );
    window_to(
        doc,
        theme,
        &mut fonts,
        &mut media,
        &cfg(),
        &mut out,
        None,
        DocY::from(scroll),
        viewport,
        true,
    );
    out.index_more();
    out
}

/// A theme is colors only, so a theme change keeps the page's positions
/// and refills the window's colors, whatever line the view stands on:
/// the refill equals a fresh layout under the new theme, and its runs
/// and rects stand where the old theme's stood.
#[test]
fn a_theme_change_refills_the_colors_and_moves_nothing() {
    let mut page = String::new();
    for i in 0..30 {
        page.push_str(&format!(
            "## Part {i}\n\nSome **bold**, a [link](https://example.com) and `code` in part {i}.\n\n\
             | a | b |\n|---|---|\n| one {i} | two |\n| three | four |\n\n\
             ```rust\nfn part_{i}() -> u32 {{\n    {i}\n}}\n```\n\n\
             - [x] done {i}\n- [ ] open\n\n> A quote in part {i}.\n\n> [!NOTE]\n> A note.\n\n---\n\n"
        ));
    }
    let code: String = (0..3000)
        .map(|i| format!("    let value_{i} = compute({i}); // line {i}\n"))
        .collect();
    let path = std::env::temp_dir().join("oryx_theme_refill_test.rs");
    std::fs::write(&path, &code).unwrap();
    let code_doc = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let docs = [markdown::parse(page.as_str()), code_doc];
    let dark = Theme::default_dark();
    let light = oryx::style::theme::load_file(std::path::Path::new("themes/solarized-light.toml"))
        .expect("the shipped theme loads");
    let (scroll, vh) = (9000.0, 600.0);
    for doc in &docs {
        let mut lay = windowed_in(doc, &dark, scroll, vh);
        let fresh = windowed_in(doc, &light, scroll, vh);
        let (y0, y1) = (scroll - vh, scroll + 2.0 * vh);
        assert_ne!(
            run_keys_in(&lay, doc, DocY::from(y0), DocY::from(y1)),
            run_keys_in(&fresh, doc, DocY::from(y0), DocY::from(y1)),
            "the two themes color the page differently"
        );
        assert!(lay.rematerialize(), "the app's layout is windowed");
        let mut fonts = fonts();
        let mut media = MediaCache::offline(PathBuf::from("."));
        window_to(
            doc,
            &light,
            &mut fonts,
            &mut media,
            &cfg(),
            &mut lay,
            None,
            DocY::from(scroll),
            vh,
            true,
        );
        lay.index_more();
        assert_eq!(lay.height, fresh.height);
        assert_eq!(
            run_keys_in(&lay, doc, DocY::from(y0), DocY::from(y1)),
            run_keys_in(&fresh, doc, DocY::from(y0), DocY::from(y1))
        );
        assert_eq!(
            rect_keys_in(&lay, DocY::from(y0), DocY::from(y1)),
            rect_keys_in(&fresh, DocY::from(y0), DocY::from(y1))
        );
    }
}

/// The frames the app draws after a zoom step: a new pass that keeps
/// the scroll of the view and brings it back once the placed height
/// reaches it.
struct Restart<'a> {
    doc: &'a Document,
    out: LayoutDoc,
    pass: oryx::layout::LayoutPass,
    fonts: FontStore,
    media: MediaCache,
    scroll_y: DocY,
    kept_scroll: Option<DocY>,
    vh: f32,
}

impl<'a> Restart<'a> {
    fn new(doc: &'a Document, kept_scroll: DocY, vh: f32) -> Restart<'a> {
        let (out, pass) = layout_begin(doc, &cfg(), 900.0);
        Restart {
            doc,
            out,
            pass,
            fonts: fonts(),
            media: MediaCache::offline(PathBuf::from(".")),
            scroll_y: kept_scroll,
            kept_scroll: Some(kept_scroll),
            vh,
        }
    }

    /// A frame of the app: `steps` steps of the pass, the kept scroll,
    /// the clamp, the slide of the window. True when the pass has ended.
    fn frame(&mut self, steps: usize) -> bool {
        use oryx::paint::scroll;
        self.pass.retain_around(self.scroll_y, self.vh);
        let mut done = false;
        for _ in 0..steps {
            done = layout_step(
                self.doc,
                &theme(),
                &mut self.fonts,
                &mut self.media,
                &cfg(),
                &mut self.out,
                &mut self.pass,
            );
            if done {
                break;
            }
        }
        if let Some(target) = self.kept_scroll {
            if scroll::reached(target, self.out.height, self.vh) {
                self.kept_scroll = None;
                self.scroll_y = target;
            }
        }
        self.scroll_y = scroll::clamp(self.scroll_y, self.out.height, self.vh);
        window_to(
            self.doc,
            &theme(),
            &mut self.fonts,
            &mut self.media,
            &cfg(),
            &mut self.out,
            None,
            self.scroll_y,
            self.vh,
            true,
        );
        self.out.index_more();
        done
    }

    /// The band the app paints at this frame, with the line numbers.
    fn band(&mut self) -> oryx::paint::scroll::BandCache {
        oryx::paint::scroll::BandCache::repaint(
            &self.out,
            self.doc,
            &theme(),
            &mut self.fonts,
            &mut self.media,
            &[],
            Some(theme().syntax.comment),
            self.scroll_y,
            900,
            self.vh as u32,
            0.0,
        )
    }
}

/// A zoom step starts the pass again with the view far down the file. A
/// code file is one block, and while the pass is inside it the layout
/// gives the band no line of the view. Once the block closes the layout
/// has them, so a band painted before is painted again.
#[test]
fn a_band_painted_inside_an_open_code_block_is_painted_again_when_the_block_closes() {
    let code: String = (0..3000)
        .map(|i| format!("    let value_{i} = compute({i}); // line {i}\n"))
        .collect();
    let path = std::env::temp_dir().join("oryx_zoom_restart_test.rs");
    std::fs::write(&path, &code).unwrap();
    let doc = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let vh = 600.0;
    let kept_scroll = DocY::from((2700.0 * metrics::LINE_HEIGHT * cfg().code_size).floor());
    let mut frames = Restart::new(&doc, kept_scroll, vh);
    while frames.kept_scroll.is_some() {
        assert!(
            !frames.frame(100),
            "the kept scroll comes back while the pass is inside the block"
        );
    }
    assert_eq!(frames.scroll_y, kept_scroll);
    let early = frames.band();
    let paper = early.pixels[0];
    assert!(
        early.pixels.iter().all(|&pixel| pixel == paper),
        "the layout gives no line of the view while the block is open"
    );
    assert!(
        !early.outdated(&frames.out),
        "the layout has nothing more to give yet"
    );
    while !frames.frame(100) {}
    assert_eq!(frames.scroll_y, kept_scroll);
    assert!(
        early.outdated(&frames.out),
        "the block closed, and the band lacks the lines of the view"
    );
    let late = frames.band();
    assert!(
        late.view(frames.scroll_y, vh as u32)
            .iter()
            .any(|&pixel| pixel != paper),
        "the view is drawn"
    );
    assert!(!late.outdated(&frames.out));
}

/// A new layout can be much shorter than the one before it: the sidebar
/// closes, the window gets wider, the file was cut on disk. The pass
/// starts with the scroll of the old layout, more than five screens past
/// the end of the new one, and ends in its first frame. The view then
/// shows the end of the page.
#[test]
fn a_page_that_got_much_shorter_under_the_view_shows_its_end() {
    let page: String = (1..=120)
        .map(|i| format!("Paragraph {i}: a line of text for the page.\n\n"))
        .collect();
    // A code file is one block, as the source view of the editor is.
    let lines: String = (1..=400)
        .map(|i| format!("let line_{i} = {i};\n"))
        .collect();
    let path = std::env::temp_dir().join("oryx_shorter_page_test.rs");
    std::fs::write(&path, &lines).unwrap();
    let file = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let docs = [
        ("a page", markdown::parse(page.as_str())),
        ("a file of lines", file),
    ];
    let vh = 600.0_f32;
    for (what, doc) in &docs {
        let whole = lay_doc(doc, 900.0, &mut fonts());
        assert!(
            whole.height > DocY::from(6.0 * vh),
            "{what} is several screens long"
        );
        let old_scroll = whole.height + DocY::from(8.0 * vh);
        let mut frames = Restart::new(doc, old_scroll, vh);
        assert!(
            frames.frame(usize::MAX),
            "{what}: the pass ends in its first frame"
        );
        assert_eq!(frames.out.height, whole.height, "{what}");
        assert_eq!(
            frames.scroll_y,
            whole.height - DocY::from(vh),
            "{what}: the view stands at the end"
        );
        let band = frames.band();
        let paper = band.pixels[0];
        assert!(
            band.view(frames.scroll_y, vh as u32)
                .iter()
                .any(|&pixel| pixel != paper),
            "{what}: the end is drawn"
        );
    }
}

// Task 276: the window follows the retention bound when it jumps during
// the pass. A jump to the bottom while the file is still being placed
// moves the bound far past the window; the blocks between are placed
// outside it and dropped, and the first block inside it opens a new
// window in place of extending the old one, whose marks it would be
// read by otherwise.
#[test]
fn the_window_follows_a_jump_of_the_bound_during_the_pass() {
    let text: String = (0..800)
        .map(|i| format!("Paragraph {i} of a page long enough to jump in while it is placed.\n\n"))
        .collect();
    let doc = markdown::parse(text);
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let vh = 600.0;
    let (mut out, mut pass) = layout_begin(&doc, &cfg(), 800.0);
    pass.retain_around(0.0, vh);
    for _ in 0..40 {
        layout_step(
            &doc,
            &theme(),
            &mut fonts,
            &mut media,
            &cfg(),
            &mut out,
            &mut pass,
        );
    }
    let near_top = out.window_span().expect("a windowed layout");
    assert!(near_top.end > 0.0, "the first blocks are materialized");
    // The jump: the bound moves far below what is placed so far.
    let far = 15_000.0;
    pass.retain_around(far, vh);
    layout_more(
        &doc,
        &theme(),
        &mut fonts,
        &mut media,
        &cfg(),
        &mut out,
        &mut pass,
        None,
    );
    assert!(
        out.height > far + DocY::from(6.0 * vh),
        "the page reaches past the bound: {}",
        out.height
    );
    out.records_consistent()
        .expect("the marks and the vectors agree after the jump");
    let span = out.window_span().expect("a windowed layout");
    assert!(
        span.start > near_top.end,
        "the blocks of the old window are gone: {span:?}"
    );
    assert!(
        span.start < far && span.end > far,
        "the window holds the blocks around the jump: {span:?}"
    );
    // The vectors hold the new window's own blocks: the first run
    // belongs to the block at the window's start.
    let first = out
        .block_at(span.start + 1.0)
        .expect("a block at the window's start");
    assert_eq!(
        out.runs[0].block, first,
        "the runs are in step with the marks"
    );
}

#[test]
fn no_line_starts_with_a_space_after_an_inline_formula() {
    // The sentence of the picture of 05/10/2026 (Task 261), at each
    // width from 400 to 1200 pixels: the first run of a line never
    // starts with a space.
    let source = "A pendulum of length $L$ takes the same time for each swing. The period $T$ depends on the length and on gravity $g$:\n";
    let mut fonts = fonts();
    let doc = markdown::parse(source);
    let mut faults = Vec::new();
    for w in 400..=1200 {
        let l = lay_doc(&doc, w as f32, &mut fonts);
        let mut lines: Vec<(DocY, Vec<&TextRun>)> = Vec::new();
        for r in &l.runs {
            match lines.iter_mut().find(|(y, _)| (*y - r.y).abs() < 0.5) {
                Some((_, runs)) => runs.push(r),
                None => lines.push((r.y, vec![r])),
            }
        }
        for (y, runs) in &mut lines {
            runs.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
            let text = l.run_text(&doc, runs[0]);
            // A formula that opens the line is a math glyph, not a run,
            // and the words after it keep their space.
            let after_formula = l
                .math_glyphs
                .iter()
                .any(|g| g.y > *y && g.y < (*y + 40.0) && g.x < runs[0].x);
            if text.starts_with(' ') && !after_formula {
                faults.push((w, text.to_string()));
            }
        }
    }
    assert!(faults.is_empty(), "lines starting with a space: {faults:?}");
}

#[test]
fn the_words_that_fit_after_an_inline_formula_stay_on_its_line() {
    // At 400 wide the content runs from x 32 to 368. "The period T" ends
    // near x 170, so "depends on the" fits on that line and "length"
    // starts the next one, at the margin and without a leading space.
    let (doc, l) = lay2(
        "The period $T$ depends on the length and on gravity and on nothing else at all.\n",
        400.0,
    );
    let first_y = l.runs.iter().map(|r| r.y).fold(DocY::MAX, DocY::min);
    let first_line: Vec<&str> = l
        .runs
        .iter()
        .filter(|r| (r.y - first_y).abs() < 0.5)
        .map(|r| l.run_text(&doc, r))
        .collect();
    assert_eq!(first_line, vec!["The period ", " depends on the"]);
    let second = l
        .runs
        .iter()
        .filter(|r| r.y > (first_y + 0.5))
        .min_by(|a, b| a.y.partial_cmp(&b.y).unwrap())
        .expect("a second line");
    assert_eq!(second.x, l.runs[0].x, "at the margin");
    assert!(
        l.run_text(&doc, second).starts_with("length"),
        "second line starts with {:?}",
        l.run_text(&doc, second)
    );
}

/// The runs of one baseline, each pair checked for an overlap in x.
fn overlapping_runs<'a>(l: &'a LayoutDoc, doc: &'a Document) -> Vec<(&'a str, &'a str)> {
    let mut found = Vec::new();
    for (i, a) in l.runs.iter().enumerate() {
        for b in &l.runs[i + 1..] {
            let same_line = (a.baseline - b.baseline).abs() < 1.0;
            let overlap = a.x < b.x + b.width - 1.0 && b.x < a.x + a.width - 1.0;
            if same_line && overlap {
                found.push((l.run_text(doc, a), l.run_text(doc, b)));
            }
        }
    }
    found
}

#[test]
fn the_latin_words_of_a_justified_right_to_left_line_do_not_overlap() {
    // The chunk after the formula reads right to left and ends with a
    // Latin tail, whose final period the bidi rules place at the tail's
    // left end, next to its first word. No run of the line may hold
    // several words, and no two runs of a line may overlap.
    let src = "The period of the swing $T$ يعتمد على الطول والجاذبية and on gravity and on nothing else at all here today.\n";
    let (doc, l) = lay_justified(src, 600.0);
    let found = overlapping_runs(&l, &doc);
    assert!(found.is_empty(), "runs overlap: {found:?}");
    for r in &l.runs {
        let t = l.run_text(&doc, r);
        assert!(!t.trim().contains(' '), "a run holds several words: {t:?}");
    }
}

#[test]
fn arabic_words_after_an_inline_formula_overlap_nothing() {
    // The words after the formula read right to left, so they are not
    // split onto the formula's line: shaped alone they would be laid
    // out as a right-to-left line and placed over the text before it.
    let src = "The period of the swing $T$ يعتمد على الطول والجاذبية and on gravity and on nothing else at all here today.\n";
    for w in 540..=600 {
        let (doc, l) = lay2(src, w as f32);
        let found = overlapping_runs(&l, &doc);
        assert!(found.is_empty(), "at {w} wide: {found:?}");
    }
}

/// The boxes of the formulas of a layout, from the left: the left edge,
/// the right edge, the top and the bottom of each.
fn formula_boxes(l: &LayoutDoc) -> Vec<(f32, f32, DocY, DocY)> {
    let mut boxes: Vec<(f32, f32, DocY, DocY)> = Vec::new();
    for g in &l.math_glyphs {
        let of = (g.left, g.right, g.top, g.bottom);
        if !boxes.contains(&of) {
            boxes.push(of);
        }
    }
    boxes.sort_by(|a, b| a.0.total_cmp(&b.0));
    boxes
}

#[test]
fn a_formula_is_in_its_line_in_a_right_to_left_paragraph() {
    // The paragraph is one row, set from the right: each formula is at
    // the left of the words before it and at the right of the words
    // after it. A formula had a row of its own at the left edge, and
    // the words after it started another row.
    let (doc, l) = lay2("נניח ש $x>0$ אז $y=x^2$ חיובי.\n", 700.0);
    let first = run_with(&l, &doc, "נניח");
    let then = run_with(&l, &doc, "אז");
    let last = run_with(&l, &doc, "חיובי");
    for run in [then, last] {
        assert!(
            (run.baseline - first.baseline).abs() < 0.5,
            "the text is one row: {} and {}",
            run.baseline,
            first.baseline
        );
    }
    let boxes = formula_boxes(&l);
    assert_eq!(boxes.len(), 2, "two formulas");
    let (second, one) = (boxes[0], boxes[1]);
    assert!(
        then.x + then.width <= one.0 + 0.5 && one.1 <= first.x + 0.5,
        "the first formula, {} to {}, is between its words, which end at {} and start at {}",
        one.0,
        one.1,
        then.x + then.width,
        first.x
    );
    assert!(
        last.x + last.width <= second.0 + 0.5 && second.1 <= then.x + 0.5,
        "the second formula, {} to {}, is between its words, which end at {} and start at {}",
        second.0,
        second.1,
        last.x + last.width,
        then.x
    );
    for (_, _, top, bottom) in boxes {
        assert!(
            top < first.baseline && first.baseline < bottom + 0.5,
            "a formula is on the baseline of its row: {top} to {bottom} around {}",
            first.baseline
        );
    }
}

#[test]
fn a_right_to_left_phrase_is_one_stretch_around_a_formula() {
    // The Hebrew words and the formula between them read right to left
    // inside a left-to-right line. From the left: `abc`, the second
    // Hebrew word, the formula, the first Hebrew word, `def`.
    let (doc, l) = lay2("abc שלום $x$ עולם def\n", 700.0);
    let abc = run_with(&l, &doc, "abc");
    let first = run_with(&l, &doc, "שלום");
    let second = run_with(&l, &doc, "עולם");
    let def = run_with(&l, &doc, "def");
    for run in [first, second, def] {
        assert!((run.baseline - abc.baseline).abs() < 0.5, "one row");
    }
    let (left, right) = formula_box(&l, abc.block);
    assert!(
        abc.x < second.x
            && second.x + second.width <= left + 0.5
            && right <= first.x + 0.5
            && first.x < def.x,
        "from the left: abc at {}, the second word {} to {}, the formula {left} to {right}, the first word at {}, def at {}",
        abc.x,
        second.x,
        second.x + second.width,
        first.x,
        def.x
    );
}

#[test]
fn a_formula_is_in_its_line_under_a_forced_direction() {
    // A paragraph of Latin words under a forced right-to-left
    // direction is one row at the right, the formula between its
    // words. No words joined the formula's line there.
    let (doc, l) = lay_dir("The value $x^2$ is small.\n", 700.0, DirectionMode::Rtl);
    let value = run_with(&l, &doc, "value");
    let small = run_with(&l, &doc, "small");
    assert!(
        (value.baseline - small.baseline).abs() < 0.5,
        "one row: {} and {}",
        value.baseline,
        small.baseline
    );
    let (left, right) = formula_box(&l, value.block);
    assert!(
        value.x + value.width <= left + 0.5 && right <= small.x + 0.5,
        "the formula, {left} to {right}, is between its words, which end at {} and start at {}",
        value.x + value.width,
        small.x
    );
    assert!(
        small.x + small.width > 600.0,
        "the row is at the right: it ends at {}",
        small.x + small.width
    );
}

#[test]
fn a_formula_takes_its_own_width_in_its_line() {
    // The words before the formula end where its box starts, with
    // their space, and the words after it start where its box ends:
    // the mark of a box has no width of its own.
    let (doc, l) = lay2("The value $x^2$ is small.\n", 700.0);
    let before = run_with(&l, &doc, "value");
    let after = run_with(&l, &doc, "small");
    let (left, right) = formula_box(&l, before.block);
    assert!(
        (before.x + before.width - left).abs() < 0.01 && (after.x - right).abs() < 0.01,
        "the formula is {left} to {right}, the words end at {} and start at {}",
        before.x + before.width,
        after.x
    );
}

#[test]
fn the_spaces_of_a_justified_line_with_a_formula_are_even() {
    // The same word before and after the formula of a full row, each
    // with its stretched space, has one width. The spaces before a
    // formula stayed natural, and those after it took the stretch.
    let words = "aa bb ".repeat(2) + "$x^2$ " + &"aa bb ".repeat(30);
    let (doc, l) = lay_justified(&format!("{}\n", words.trim_end()), 432.0);
    let top = l.runs.iter().map(|r| r.baseline).fold(DocY::MAX, DocY::min);
    let (left, _) = formula_box(&l, l.runs[0].block);
    let row: Vec<&TextRun> = l
        .runs
        .iter()
        .filter(|r| (r.baseline - top).abs() < 0.5 && l.run_text(&doc, r) == "aa ")
        .collect();
    let before: Vec<f32> = row.iter().filter(|r| r.x < left).map(|r| r.width).collect();
    let after: Vec<f32> = row.iter().filter(|r| r.x > left).map(|r| r.width).collect();
    assert!(
        before.len() == 2 && !after.is_empty(),
        "the first row has the formula and words on its two sides: {before:?} and {after:?}"
    );
    let natural = l
        .runs
        .iter()
        .filter(|r| l.run_text(&doc, r) == "aa ")
        .map(|r| r.width)
        .fold(f32::MAX, f32::min);
    assert!(
        before[0] > natural + 0.5,
        "the first row is stretched: {} for {natural}",
        before[0]
    );
    for width in before.iter().chain(&after) {
        assert!(
            (width - before[0]).abs() < 0.05,
            "the words of the row have one width: {before:?} and {after:?}"
        );
    }
}

#[test]
fn the_rows_after_a_formula_that_opens_a_row_keep_the_pitch_of_the_paragraph() {
    // A formula with no room at the end of its row goes to the next
    // row with the words after it, as a word does, and the rows of
    // the paragraph stay one row height apart. The row under a
    // formula that opened a row was lower by a small gap.
    let src = "The number of the steps in the walk is $a+c+e+a+c+e$ and the text goes on for a while after the formula, long enough for a third row and for a fourth one too.\n";
    let mut opened = 0;
    for width in 300..=600 {
        let (doc, l) = lay2(src, width as f32);
        let margin = l.runs.iter().map(|r| r.x).fold(f32::MAX, f32::min);
        let (left, _) = formula_box(&l, l.runs[0].block);
        if (left - margin).abs() < 0.5 {
            opened += 1;
        }
        let top = l.runs.iter().map(|r| r.baseline).fold(DocY::MAX, DocY::min);
        let pitch = DocY::from(l.runs[0].line_height);
        for run in &l.runs {
            let rows = (run.baseline - top) / pitch;
            assert!(
                (rows - rows.round()).abs() < 0.001,
                "at {width} wide, {:?} is {rows} rows under the first one",
                l.run_text(&doc, run)
            );
        }
    }
    assert!(opened > 0, "the formula opens a row at some width");
}

#[test]
fn a_tall_formula_moves_its_own_row_alone() {
    // The row above the fraction's holds an underlined word, whose
    // line stays under it. It moved down with the fraction's row.
    let src = "The <u>underlined</u> word of the first row, and then the fraction $\\dfrac{\\dfrac{a}{b}}{c}$ on the second row of this paragraph.\n";
    let (doc, l) = lay2(src, 520.0);
    let word = run_with(&l, &doc, "underlined");
    let (_, _, top, _) = formula_boxes(&l)[0];
    assert!(
        top > word.baseline,
        "the fraction is under the first row: its top is {top}, the row's baseline {}",
        word.baseline
    );
    let line = l
        .rects
        .iter()
        .find(|r| (r.x - word.x).abs() < 0.5 && (r.width - word.width).abs() < 0.5)
        .expect("the line under the word");
    assert!(
        (line.y - word.baseline - DocY::from(0.1 * word.size)).abs() < 0.5,
        "the line is under its word: {} for a baseline of {}",
        line.y,
        word.baseline
    );
    let above = word.y + DocY::from(word.line_height);
    assert!(
        top >= above - 0.5,
        "the fraction starts under the first row: {top} for {above}"
    );
}

#[test]
fn a_paragraph_shaped_in_chunks_places_each_formula_once() {
    // Over a thousand pieces, a paragraph is shaped in chunks, and a
    // chunk leaves its last row to the next one.
    let count = 700;
    let src: String = (0..count).map(|k| format!("w{k} $x$ ")).collect();
    let (_, l) = lay2(&format!("{}\n", src.trim_end()), 700.0);
    assert_eq!(l.math_glyphs.len(), count, "one glyph for each formula");
    let mut places: Vec<(i64, i64)> = l
        .math_glyphs
        .iter()
        .map(|g| ((g.x * 10.0) as i64, (g.y * 10.0) as i64))
        .collect();
    places.sort_unstable();
    places.dedup();
    assert_eq!(places.len(), count, "each formula has a place of its own");
}

/// A formula wider than a column of 700 px: a sum of eighteen terms.
fn wide_sum() -> String {
    (1..=9)
        .flat_map(|k| [format!("a_{k}"), format!("b_{k}")])
        .collect::<Vec<_>>()
        .join("+")
}

#[test]
fn a_formula_wider_than_its_line_has_no_empty_row_above_it() {
    // The formula reads the other way than its paragraph, between two
    // words that do. Scaled to its column it was a rounding wider than
    // its line, and past the half-size floor it is wider by pixels: the
    // shaper left an empty row above the mark of such a formula.
    let sum = wide_sum();
    let mut fonts = fonts();
    let cases = [
        (format!("שלום abc ${sum}$ def עולם\n"), 1),
        (format!("Word שלום ${sum}$ עולם after\n"), 1),
        (
            format!("| a | b |\n|---|---|\n| שלום abc ${sum}$ def | x |\n"),
            4,
        ),
    ];
    for (src, pace) in &cases {
        let doc = markdown::parse(src.as_str());
        for step in (0..260).step_by(*pace) {
            let width = 420.0 + 1.3 * step as f32;
            let l = lay_doc(&doc, width, &mut fonts);
            let above = run_with(&l, &doc, "שלום");
            let (_, _, top, _) = formula_boxes(&l)[0];
            let rows = (top - above.y) / DocY::from(above.line_height);
            assert!(
                (0.99..2.0).contains(&rows),
                "at {width} wide, the formula of {src:?} starts {rows} rows under the first row"
            );
        }
    }
}

#[test]
fn a_formula_as_wide_as_its_column_is_on_the_row_under_a_tall_picture() {
    // The space between the picture and the formula is no line of
    // text: it was a row with nothing on it.
    let dir = picture_dir("wide-under");
    let src = format!(
        "<img src=\"small.png\" width=\"120\" height=\"60\"> ${}$\n",
        wide_sum()
    );
    let l = lay_with_images(&src, 420.0, dir.clone());
    let _ = std::fs::remove_dir_all(&dir);
    let picture = &l.images[0];
    let (_, _, top, _) = formula_boxes(&l)[0];
    let under = top - (picture.y + DocY::from(picture.height));
    assert!(
        (0.0..33.0).contains(&under),
        "the formula starts {under} px under the picture"
    );
}

#[test]
fn two_formulas_as_wide_as_their_column_have_a_row_each_between_two_directions() {
    // Under a forced direction the Hebrew word reads the other way
    // than its line, and the shaper added it, then the second formula,
    // to the row of the first one. Justified, the two formulas were at
    // one place.
    let sum = wide_sum();
    let src = format!("${sum}$ שלום ${sum}$ a\n");
    let doc = markdown::parse(src.as_str());
    let mut media = MediaCache::offline(PathBuf::from("."));
    let c = ViewConfig {
        direction: DirectionMode::Ltr,
        justify: true,
        ..cfg()
    };
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &c,
        655.0,
    );
    let boxes = formula_boxes(&l);
    assert_eq!(boxes.len(), 2, "each formula has a place: {boxes:?}");
    let word = run_with(&l, &doc, "שלום");
    let (first, second) = if boxes[0].2 < boxes[1].2 {
        (boxes[0], boxes[1])
    } else {
        (boxes[1], boxes[0])
    };
    assert!(
        first.3 <= word.y + 0.5 && word.y + DocY::from(word.line_height) <= second.2 + 0.5,
        "the word is between the two formulas: {first:?}, {} and {second:?}",
        word.y
    );
}

#[test]
fn a_formula_as_wide_as_its_column_is_under_the_word_stuck_to_it() {
    // The word and the formula read two ways under a forced direction.
    let (doc, l) = lay_dir(
        &format!("שלום${}$\n", wide_sum()),
        320.0,
        DirectionMode::Ltr,
    );
    let word = run_with(&l, &doc, "שלום");
    let (left, _, top, _) = formula_boxes(&l)[0];
    assert!(
        top >= word.y + DocY::from(word.line_height) - 0.5,
        "the formula is under the word's row: {top} for a row at {}",
        word.y
    );
    assert!(
        (left - word.x).abs() < 0.01,
        "the formula starts at the margin: {left} for {}",
        word.x
    );
}

#[test]
fn the_text_under_a_row_of_the_flow_starts_at_the_margin() {
    // The space typed after a formula as wide as its column, or after
    // a tall picture, opens the text under the row: it is not laid
    // out, and each run still reads the letters it shows.
    let (doc, l) = lay2(&format!("Before it ${}$ after it\n", wide_sum()), 330.0);
    let before = find_text(&l, &doc, "Before it");
    let after = find_text(&l, &doc, "after it");
    assert!(
        (after.x - before.x).abs() < 0.01,
        "the text under the formula starts at {} for a margin at {}",
        after.x,
        before.x
    );
    let dir = picture_dir("under-row");
    let src = "<img src=\"small.png\" width=\"120\" height=\"60\">  *more* words\n";
    let doc = markdown::parse(src);
    let mut media = MediaCache::offline(dir.clone());
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &cfg(),
        700.0,
    );
    let _ = std::fs::remove_dir_all(&dir);
    let picture = &l.images[0];
    let more = find_text(&l, &doc, "more");
    assert!(
        (more.x - picture.x).abs() < 0.01,
        "the text under the picture starts at {} for a margin at {}",
        more.x,
        picture.x
    );
    find_text(&l, &doc, " words");
}

#[test]
fn a_space_and_a_hard_break_after_a_tall_picture_leave_no_empty_line() {
    let dir = picture_dir("space-break");
    let src = "<img src=\"small.png\" width=\"120\" height=\"60\"> <br>words under it\n";
    let doc = markdown::parse(src);
    let mut media = MediaCache::offline(dir.clone());
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &cfg(),
        700.0,
    );
    let _ = std::fs::remove_dir_all(&dir);
    let picture = &l.images[0];
    let words = find_text(&l, &doc, "words under it");
    let under = words.y - (picture.y + DocY::from(picture.height));
    assert!(
        (0.0..33.0).contains(&under),
        "the words start {under} px under the picture"
    );
}

#[test]
fn a_picture_a_little_taller_than_its_row_stays_out_of_the_row_under_it() {
    // A picture up to 2 px taller than a row of text is in its line.
    // It reached into the row under it, and the centering then took the
    // two rows for one line: the first one was not centered.
    let dir = picture_dir("taller");
    let mut fonts = fonts();
    for height in [33, 34, 35] {
        let src = format!(
            "<p align=\"center\">See <img src=\"small.png\" width=\"60\" height=\"{height}\"> here<br>a second line of it that is longer than the first</p>\n"
        );
        let doc = markdown::parse(src.as_str());
        let mut media = MediaCache::offline(dir.clone());
        let l = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg(),
            700.0,
        );
        let picture = &l.images[0];
        let see = find_text(&l, &doc, "See ");
        let here = find_text(&l, &doc, " here");
        let second = run_with(&l, &doc, "a second line");
        let under = second.y - (picture.y + DocY::from(picture.height));
        assert!(
            under > -0.01,
            "at {height} px, the row under the picture starts {under} px under it"
        );
        let first_middle = (see.x + here.x + here.width) / 2.0;
        let second_middle = second.x + second.width / 2.0;
        assert!(
            (first_middle - second_middle).abs() < 1.0,
            "at {height} px, the first line is centered at {first_middle} and the second at {second_middle}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rows_with_a_picture_a_little_taller_than_a_row_go_over_the_pages() {
    // In a PDF each such row reached into the next one, so the
    // paragraph was one item, which no page break cuts, and its text
    // ran off the page.
    use oryx::export::paginate::paginate;
    use oryx::export::{Orientation, PageGeometry, PageSize};
    let dir = picture_dir("taller-pages");
    let row = "some words of text <img src=\"small.png\" width=\"36\" height=\"35\"> ";
    let src = format!("{}\n", row.repeat(500).trim_end());
    let doc = markdown::parse(src.as_str());
    let mut media = MediaCache::offline(dir.clone());
    let config = ViewConfig {
        body_size: 11.0,
        code_size: 9.0,
        zoom: 1.0,
        print: true,
        ..cfg()
    };
    let geometry = PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0);
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &config,
        geometry.width,
    );
    let _ = std::fs::remove_dir_all(&dir);
    let pages = paginate(&doc, &l, &geometry);
    assert!(pages.len() > 1, "the paragraph is on {} page", pages.len());
    let room = DocY::from(geometry.content_height());
    for page in &pages {
        for run in &l.runs[page.runs.clone()] {
            let bottom = run.y + DocY::from(run.line_height) - page.top;
            assert!(
                bottom <= room + 0.5,
                "a row ends {bottom} px under the top of a page of {room}"
            );
        }
    }
}

#[test]
fn a_marker_is_on_the_side_of_a_text_that_opens_with_a_box() {
    // A formula and a picture are boxes of their line: the code of the
    // one and the alt text of the other say nothing of the direction
    // of their paragraph. Their Latin letters set the bullet of a list
    // item and the bar of a quote at the left of a right-to-left text.
    let dir = picture_dir("marker-side");
    let mut fonts = fonts();
    let theme = Theme::default_dark();
    let mut lay = |src: &str| {
        let doc = markdown::parse(src);
        let mut media = MediaCache::offline(dir.clone());
        let l = layout(&doc, &theme, &mut fonts, &mut media, &cfg(), 700.0);
        (doc, l)
    };
    // The left and the right edge of what the block shows, its marker
    // left out.
    let edges = |l: &LayoutDoc| {
        let runs = l.runs.iter().filter(|run| run.span != usize::MAX);
        let mut sides: Vec<(f32, f32)> = runs.map(|run| (run.x, run.x + run.width)).collect();
        sides.extend(formula_boxes(l).iter().map(|of_box| (of_box.0, of_box.1)));
        sides.extend(
            l.images
                .iter()
                .map(|image| (image.x, image.x + image.width)),
        );
        let left = sides.iter().map(|side| side.0).fold(f32::MAX, f32::min);
        let right = sides.iter().map(|side| side.1).fold(0.0, f32::max);
        (left, right)
    };
    for src in [
        "- $x$ هو عدد حقيقي\n",
        "- <img alt=\"Logo\" src=\"small.png\" width=\"14\" height=\"14\"> نص عربي طويل\n",
    ] {
        let (doc, l) = lay(src);
        let marker = find_text(&l, &doc, "\u{2022}");
        let (_, right) = edges(&l);
        assert!(
            marker.x >= right - 0.5,
            "the bullet of {src:?} is at {}, its text ends at {right}",
            marker.x
        );
    }
    let (_, l) = lay("> $x$ هو عدد حقيقي\n");
    let bar = l
        .rects
        .iter()
        .filter(|rect| rect.color == theme.blocks.quote_bar)
        .map(|rect| rect.x)
        .fold(0.0, f32::max);
    let (_, right) = edges(&l);
    assert!(
        bar >= right - 0.5,
        "the bar of the quote is at {bar}, its text ends at {right}"
    );
    let (doc, l) = lay("- $x$ is a real number\n");
    let marker = find_text(&l, &doc, "\u{2022}");
    let (left, _) = edges(&l);
    assert!(
        marker.x + marker.width <= left + 0.5,
        "the bullet of a left-to-right item ends at {}, its text starts at {left}",
        marker.x + marker.width
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_list_item_in_syriac_has_its_bullet_at_the_right() {
    // The side of a marker follows the Unicode classes, as the lines
    // of its text do: it read the Arabic and the Hebrew letters alone.
    let (doc, l) = lay2("- ܫܠܡܐ ܥܠܡܐ\n", 600.0);
    let marker = find_text(&l, &doc, "\u{2022}");
    let right = l
        .runs
        .iter()
        .filter(|run| run.span != usize::MAX)
        .map(|run| run.x + run.width)
        .fold(0.0, f32::max);
    assert!(
        marker.x >= right - 0.5,
        "the bullet is at {}, the text ends at {right}",
        marker.x
    );
}

/// Pictures 60 px wide of the heights given, with a space between
/// them.
fn pictures_of(heights: &[u32]) -> String {
    heights
        .iter()
        .map(|height| format!("<img src=\"small.png\" width=\"60\" height=\"{height}\">"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn pictures_that_open_their_line_are_one_row_with_a_tall_one_among_them() {
    // A picture no taller than a row of text is a character of its
    // line. Before a taller one, with blanks alone between them, it
    // was alone on a row of text and the others were under it.
    let dir = picture_dir("one-row");
    let mut fonts = fonts();
    let mut lay = |src: &str, width: f32| {
        let doc = markdown::parse(src);
        let mut media = MediaCache::offline(dir.clone());
        let l = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg(),
            width,
        );
        (doc, l)
    };
    let cases = [
        pictures_of(&[30, 40, 30, 40]),
        pictures_of(&[30, 30, 40]),
        format!("Some words\\\n{}", pictures_of(&[30, 40])),
        format!("{} more words", pictures_of(&[30, 40])),
    ];
    for src in &cases {
        let (_, l) = lay(&format!("{src}\n"), 700.0);
        let top = l.images[0].y;
        assert!(
            l.images.iter().all(|image| (image.y - top).abs() < 0.01),
            "the pictures of {src:?} are on one row: {:?}",
            l.images.iter().map(|image| image.y).collect::<Vec<_>>()
        );
    }
    // Where the row is full, the next picture opens a row of pictures,
    // whatever its height: five fit at 400 px.
    let heights: Vec<u32> = (0..12).map(|k| if k % 2 == 0 { 30 } else { 40 }).collect();
    let (_, l) = lay(&format!("{}\n", pictures_of(&heights)), 400.0);
    let mut tops: Vec<i64> = l
        .images
        .iter()
        .map(|image| (image.y * 10.0) as i64)
        .collect();
    tops.dedup();
    assert_eq!(tops.len(), 3, "twelve pictures are on three rows: {tops:?}");
    // After words, a small picture stays in their line, and the row
    // of pictures starts at the tall one.
    for src in [
        format!("Some words {} more words\n", pictures_of(&[30, 40])),
        format!("{} more words {}\n", pictures_of(&[30]), pictures_of(&[40])),
    ] {
        let (doc, l) = lay(&src, 700.0);
        let words = run_with(&l, &doc, "words");
        let (small, tall) = (&l.images[0], &l.images[1]);
        assert!(
            small.y >= words.y - 0.01 && small.y < words.y + DocY::from(words.line_height),
            "the small picture of {src:?} is in the words' line: {} for a row at {}",
            small.y,
            words.y
        );
        assert!(
            tall.y >= words.y + DocY::from(words.line_height) - 0.01,
            "the tall picture of {src:?} is under the words' line: {}",
            tall.y
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Random paragraphs of words of one script, or of two, with formulas
/// and pictures in their lines, some glued to a word, some after a
/// no-break space and some after a hard break, at random widths,
/// justified or not, in each direction, as a paragraph, as a list item
/// or as a quote.
/// Two of the pictures are no taller than a row and one is, which the
/// flow sets on a row of pictures. One formula and one picture are
/// wider than a column, and the flow sets each on a row too. One
/// picture is as tall as a row within 3 px.
/// Each formula and each picture of the paragraph is placed once, the
/// runs hold each letter of its text once, no box is over a run of its
/// row or over another box, a box holds the baseline of no other row,
/// the rows of text a box reaches into are one row, in which a picture
/// starts, less than a row is empty between two rows, and the bullet
/// of an item and the bar of a quote are on the side the lines start
/// at. In a paragraph of one row, the runs hold the blanks too, except
/// those that end the text. The shaper squeezes a justified row that it
/// filled past the margin, where the direction changes: with no
/// justification a word of such a paragraph, or a box beside a word,
/// passes the margin. Its places are passed over, and counted.
#[test]
#[ignore]
fn fuzz_line_boxes() {
    use proptest::prelude::*;
    const LATIN: [&str; 8] = [
        "a",
        "be",
        "see",
        "delta,",
        "epsilon",
        "(zeta)",
        "eta-theta",
        "iota.",
    ];
    const RIGHT_TO_LEFT: [&str; 8] = [
        "שלום",
        "עולם",
        "אז",
        "נניח,",
        "חיובי",
        "نص",
        "عربي",
        "طويل.",
    ];
    const FORMULAS: [&str; 7] = [
        "$x$",
        "$a+b$",
        "$\\frac{a}{b}$",
        "$\\dfrac{\\dfrac{a}{b}}{c}$",
        "$\\sum_{i=0}^{n} i$",
        "$\\sqrt{x}$",
        "$a_1+b_1+a_2+b_2+a_3+b_3+a_4+b_4+a_5+b_5+a_6+b_6+a_7+b_7+a_8+b_8+a_9+b_9$",
    ];
    const PICTURES: [&str; 5] = [
        "<img src=\"small.png\" width=\"14\" height=\"14\">",
        "<img alt=\"Logo\" src=\"small.png\" width=\"14\" height=\"14\">",
        "<img src=\"small.png\" width=\"60\" height=\"20\">",
        "<img src=\"small.png\" width=\"120\" height=\"60\">",
        "<img src=\"small.png\" width=\"2000\" height=\"20\">",
    ];
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    let dir = picture_dir("boxes");
    let fonts = std::cell::RefCell::new(fonts());
    let theme = Theme::default_dark();
    let (cases, squeezed) = (std::cell::Cell::new(0u32), std::cell::Cell::new(0u32));
    let of_one_row = std::cell::Cell::new(0u32);
    proptest!(config, |(
        tokens in prop::collection::vec(
            (0usize..LATIN.len() + FORMULAS.len() + PICTURES.len() + 1, 0u8..10, 0u8..6),
            2..40,
        ),
        width in 320.0f32..900.0,
        justify in any::<bool>(),
        script in 0u8..3,
        direction in 0u8..3,
        shape in 0usize..3,
    )| {
        // The column of an item or of a quote is not the page's: a
        // squeezed row is told in a paragraph alone.
        let justify = justify && shape == 0;
        let mut src = String::from(["", "- ", "> "][shape]);
        let mut after_formula = false;
        for (at, (token, gap, pick)) in tokens.iter().enumerate() {
            // A paragraph of two scripts draws the script of each word.
            let words = match script {
                0 => &LATIN,
                1 => &RIGHT_TO_LEFT,
                _ if pick % 2 == 0 => &LATIN,
                _ => &RIGHT_TO_LEFT,
            };
            let picture = token.checked_sub(words.len() + FORMULAS.len());
            let formula = *token >= words.len() && picture.is_none();
            if at > 0 {
                // Two formulas with nothing between them are one span.
                match gap {
                    0 if !(formula && after_formula) => {}
                    1 => src.push_str("\\\n"),
                    2 | 3 => src.push_str("&nbsp;"),
                    _ => src.push(' '),
                }
            }
            // The last picture is 31 to 36 px tall, for a row of 33.
            let near_a_row = format!(
                "<img src=\"small.png\" width=\"40\" height=\"{}\">",
                31 + pick
            );
            src.push_str(match picture {
                Some(picture) => PICTURES.get(picture).copied().unwrap_or(&near_a_row),
                None if formula => FORMULAS[token - words.len()],
                None => words[*token],
            });
            after_formula = formula;
        }
        src.push('\n');
        let doc = markdown::parse(src.as_str());
        let spans = match doc.blocks.as_slice() {
            [block] => match &block.kind {
                BlockKind::Paragraph { spans } | BlockKind::ListItem { spans, .. } => spans,
                _ => return Ok(()),
            },
            _ => return Ok(()),
        };
        let formulas = spans.iter().filter(|span| span.math).count();
        let pictures = spans.iter().filter(|span| span.image.is_some()).count();
        let mut letters: Vec<char> = spans
            .iter()
            .filter(|span| !span.math && span.image.is_none())
            .flat_map(|span| span.text(&doc.source).chars())
            .filter(|c| !c.is_whitespace())
            .collect();
        letters.sort_unstable();
        let c = ViewConfig {
            direction: [DirectionMode::Auto, DirectionMode::Ltr, DirectionMode::Rtl]
                [usize::from(direction)],
            justify,
            ..cfg()
        };
        let mut media = MediaCache::offline(dir.clone());
        let l = layout(
            &doc,
            &theme,
            &mut fonts.borrow_mut(),
            &mut media,
            &c,
            width,
        );
        prop_assert_eq!(l.images.len(), pictures, "the pictures of {:?} at {}", src, width);
        let mut shown: Vec<char> = l
            .runs
            .iter()
            .filter(|run| run.span != usize::MAX)
            .flat_map(|run| l.run_text(&doc, run).chars())
            .filter(|c| !c.is_whitespace())
            .collect();
        shown.sort_unstable();
        prop_assert_eq!(shown, letters, "the letters of {:?} at {}", src, width);
        // Whether the shaper filled a row of words past the margin. A
        // formula wider than its column passes the margin too, alone on
        // its row.
        let too_full = |l: &LayoutDoc| {
            let margin = metrics::MARGIN_RATIO * width;
            let past = |from: f32, to: f32| from < margin - 0.5 || to > width - margin + 0.5;
            let words = || l.runs.iter().filter(|run| run.span != usize::MAX);
            let beside_a_word = |top: DocY, bottom: DocY| {
                words().any(|run| {
                    run.y < bottom - 0.5 && top < run.y + DocY::from(run.line_height) - 0.5
                })
            };
            words().any(|run| past(run.x, run.x + run.width))
                || formula_boxes(l).iter().any(|of| past(of.0, of.1) && beside_a_word(of.2, of.3))
                || l.images.iter().any(|image| {
                    past(image.x, image.x + image.width)
                        && beside_a_word(image.y, image.y + DocY::from(image.height))
                })
        };
        let mut runs: Vec<&TextRun> = l.runs.iter().filter(|run| run.span != usize::MAX).collect();
        // A paragraph has one row when its runs are at one height and
        // each box reaches into their row. The shaper leaves a space out
        // of a row that it filled too much.
        let one_row = !too_full(&l) && runs.first().is_some_and(|first| {
            let (top, bottom) = (first.y, first.y + DocY::from(first.line_height));
            let into = |from: DocY, to: DocY| from < bottom - 0.5 && top < to - 0.5;
            runs.iter().all(|run| (run.y - top).abs() < 0.5)
                && formula_boxes(&l).iter().all(|of| into(of.2, of.3))
                && l.images.iter().all(|image| into(image.y, image.y + DocY::from(image.height)))
        });
        if one_row {
            runs.sort_by_key(|run| match run.text {
                TextRef::Model { start, .. } => (run.span, start),
                TextRef::Side { start, .. } => (usize::MAX, start),
            });
            let shown: String = runs.iter().map(|run| l.run_text(&doc, run)).collect();
            let of_words = |at: &usize| !spans[*at].math && spans[*at].image.is_none();
            let mut written: String =
                (0..spans.len()).filter(of_words).map(|at| spans[at].text(&doc.source)).collect();
            // A box after the last words is of the row: the space before
            // it does not end the text.
            if of_words(&(spans.len() - 1)) {
                written.truncate(written.trim_end().len());
            }
            prop_assert_eq!(shown, written, "the text of the row of {:?} at {}", src, width);
            of_one_row.set(of_one_row.get() + 1);
        }
        let reads_rtl = l.runs.iter().find(|run| run.span != usize::MAX).map(|run| run.line_rtl);
        let marker = match shape {
            1 => l.runs.iter().find(|run| run.span == usize::MAX).map(|run| run.x),
            2 => l.rects.iter().find(|rect| rect.color == theme.blocks.quote_bar).map(|rect| rect.x),
            _ => None,
        };
        if let (Some(rtl), Some(x)) = (reads_rtl, marker) {
            prop_assert_eq!(
                x > width / 2.0, rtl,
                "in {:?} at {}, the marker is at {} and the text reads right to left: {}",
                src, width, x, rtl
            );
        }
        cases.set(cases.get() + 1);
        let places = || -> Result<(), String> {
            let mut boxes = formula_boxes(&l);
            if boxes.len() != formulas {
                return Err(format!(
                    "in {src:?} at {width}, {} formulas have a place of {formulas}",
                    boxes.len()
                ));
            }
            boxes.extend(l.images.iter().map(|image| {
                (image.x, image.x + image.width, image.y, image.y + DocY::from(image.height))
            }));
            for (at, &(left, right, top, bottom)) in boxes.iter().enumerate() {
                // A formula past the half-size floor passes its column
                // at the right, and covers the marker of a
                // right-to-left item.
                for run in l.runs.iter().filter(|run| run.span != usize::MAX) {
                    let baseline = run.baseline + DocY::from(run.rise);
                    let on_row = top - 0.01 < baseline && baseline < bottom + 0.5;
                    let over = run.x < right - 0.5 && left < run.x + run.width - 0.5;
                    if on_row && over {
                        return Err(format!(
                            "in {src:?} at {width}, the box {left} to {right} ({top} to {bottom}) is over {:?}, {} to {} on {baseline}",
                            l.run_text(&doc, run), run.x, run.x + run.width
                        ));
                    }
                }
                for &(other_left, other_right, other_top, other_bottom) in &boxes[at + 1..] {
                    let rows = top < other_bottom - 0.5 && other_top < bottom - 0.5;
                    let over = left < other_right - 0.5 && other_left < right - 0.5;
                    if rows && over {
                        return Err(format!(
                            "in {src:?} at {width}, two boxes overlap: {left} to {right} ({top} to {bottom}) and {other_left} to {other_right} ({other_top} to {other_bottom})"
                        ));
                    }
                }
            }
            // A box stays in its row. A picture taller than a row of
            // text is on a row of its own, and reaches into no row. A
            // marker is not of the rows: it stays at the top of an item
            // whose first row a tall formula moves down.
            for (at, &(_, _, top, bottom)) in boxes.iter().enumerate() {
                let mut row: Option<DocY> = None;
                for run in l.runs.iter().filter(|run| run.span != usize::MAX) {
                    let (run_top, run_bottom) = (run.y, run.y + DocY::from(run.line_height));
                    if top >= run_bottom - 0.5 || run_top >= bottom - 0.5 {
                        continue;
                    }
                    let picture_above = at >= formulas && top < run_top - 0.5;
                    if picture_above || row.is_some_and(|row| (row - run_top).abs() > 0.5) {
                        return Err(format!(
                            "in {src:?} at {width}, the box from {top} to {bottom} reaches into the row of {:?} at {run_top}",
                            l.run_text(&doc, run)
                        ));
                    }
                    row = Some(run_top);
                }
            }
            // A row of boxes alone leaves up to 0.86 of a row empty
            // above and under its boxes. A row with no glyph leaves a
            // whole row more.
            let row = DocY::from(c.measures.row(c.body_size * c.zoom));
            let mut bands: Vec<(DocY, DocY)> = boxes.iter().map(|b| (b.2, b.3)).collect();
            bands.extend(l.runs.iter().map(|run| (run.y, run.y + DocY::from(run.line_height))));
            bands.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut reach = bands.first().map_or(0.0, |band| band.1);
            for &(top, bottom) in &bands {
                if top - reach >= row {
                    return Err(format!(
                        "in {src:?} at {width}, nothing is between {reach} and {top}"
                    ));
                }
                reach = reach.max(bottom);
            }
            Ok(())
        };
        if let Err(fault) = places() {
            // With no justification, a row that the shaper squeezed
            // passes the margin.
            let squeezed_row = justify && {
                let plain = ViewConfig { justify: false, ..c.clone() };
                let mut media = MediaCache::offline(dir.clone());
                let l = layout(
                    &doc,
                    &Theme::default_dark(),
                    &mut fonts.borrow_mut(),
                    &mut media,
                    &plain,
                    width,
                );
                too_full(&l)
            };
            prop_assert!(squeezed_row, "{}", fault);
            squeezed.set(squeezed.get() + 1);
        }
    });
    assert!(
        squeezed.get() * 20 < cases.get(),
        "{} of {} paragraphs have a squeezed row",
        squeezed.get(),
        cases.get()
    );
    println!(
        "{} paragraphs, {} with a squeezed row, {} of one row",
        cases.get(),
        squeezed.get(),
        of_one_row.get()
    );
}

#[test]
fn a_footnote_reference_alone_after_a_formula_keeps_its_raise() {
    // The reference is the only run that fits on the formula's line,
    // and the line's baseline is the box's, not the raised run's.
    let src = "The period of the swing $T$[^1] depends strongly on the length and on gravity and on nothing else at all here.\n\n[^1]: A note.\n";
    let (doc, l) = lay2(src, 400.0);
    let text = find_word(&l, &doc, "The period of the swing");
    let reference = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r) == "1" && (r.y - text.y).abs() < 12.0)
        .expect("the reference on the formula's line");
    assert!(
        reference.baseline < text.baseline - 3.0,
        "reference baseline {} against the text's {}",
        reference.baseline,
        text.baseline
    );
}

#[test]
fn a_word_glued_to_a_formula_is_not_cut_inside() {
    // A word wider than the room left breaks between glyphs when
    // shaped alone; such a cut is refused and the word goes whole to
    // the next line.
    let src = "The number of the steps in the walk is $n$thousandfoldnesses keeps going on and on for quite a while.\n";
    for w in [380.0, 400.0] {
        let (doc, l) = lay2(src, w);
        assert!(
            l.runs
                .iter()
                .any(|r| l.run_text(&doc, r).contains("thousandfoldnesses")),
            "at {w} wide the word is cut: {:?}",
            l.runs
                .iter()
                .map(|r| l.run_text(&doc, r))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn the_words_up_to_a_hyphen_join_the_formula_line() {
    // At 500 wide the room after "The period of the swing T" ends inside
    // "well-known". The shaper breaks after the hyphen, a break the
    // Unicode rules allow, so the words up to "well-" stay on the line
    // and "known" starts the next one.
    let (doc, l) = lay2(
        "The period of the swing $T$ is a well-known quantity of the pendulum and gravity.\n",
        500.0,
    );
    let first_y = l.runs.iter().map(|r| r.y).fold(DocY::MAX, DocY::min);
    let first_line: Vec<&str> = l
        .runs
        .iter()
        .filter(|r| (r.y - first_y).abs() < 0.5)
        .map(|r| l.run_text(&doc, r))
        .collect();
    assert_eq!(first_line, vec!["The period of the swing ", " is a well-"]);
    let second = l
        .runs
        .iter()
        .filter(|r| r.y > (first_y + 0.5))
        .min_by(|a, b| a.y.partial_cmp(&b.y).unwrap())
        .expect("a second line");
    assert!(
        l.run_text(&doc, second).starts_with("known"),
        "second line starts with {:?}",
        l.run_text(&doc, second)
    );
}

#[test]
fn chinese_text_after_a_formula_joins_its_line() {
    // Chinese has no spaces: a line may break between any two characters,
    // so the characters that fit after the formula stay on its line and
    // the rest starts the next one at the margin.
    let (doc, l) = lay2(
        "摆的周期 $T$ 取决于摆的长度和重力加速度以及其他很多很多因素的影响程度大小和方向。\n",
        500.0,
    );
    let first_y = l.runs.iter().map(|r| r.y).fold(DocY::MAX, DocY::min);
    let first_line: Vec<&str> = l
        .runs
        .iter()
        .filter(|r| (r.y - first_y).abs() < 0.5)
        .map(|r| l.run_text(&doc, r))
        .collect();
    assert_eq!(first_line.len(), 2, "the first line holds {first_line:?}");
    assert_eq!(first_line[0], "摆的周期 ");
    assert!(
        first_line[1].starts_with(" 取决于"),
        "the first line holds {first_line:?}"
    );
    let second = l
        .runs
        .iter()
        .filter(|r| r.y > (first_y + 0.5))
        .min_by(|a, b| a.y.partial_cmp(&b.y).unwrap())
        .expect("a second line");
    assert_eq!(second.x, l.runs[0].x, "at the margin");
    assert!(!l.run_text(&doc, second).starts_with(' '));
}

#[test]
fn a_raised_pill_on_the_line_below_the_kept_one_is_not_kept() {
    // The shaping in the room left emits the first visual line only,
    // so no rectangle of the second line is carried onto the formula's
    // line.
    let src = "The number of the steps in the walk $x$ alphabetical numerically <sup><mark>beta</mark></sup> gamma delta epsilon zeta eta theta iota kappa lambda.\n";
    for w in [360.0, 400.0, 440.0] {
        let l = lay(src, w);
        assert_eq!(l.rects.len(), 1, "at {w} wide: {:?}", l.rects);
    }
}

/// The first run whose text holds `part`.
fn run_with<'a>(l: &'a LayoutDoc, doc: &'a Document, part: &str) -> &'a TextRun {
    l.runs
        .iter()
        .find(|r| l.run_text(doc, r).contains(part))
        .unwrap_or_else(|| panic!("no run holds {part:?}"))
}

/// The right edge of the runs of `block` on the line of `line`, the
/// runs listed in `skip` left out.
fn line_right(l: &LayoutDoc, doc: &Document, line: &TextRun, skip: &[&str]) -> f32 {
    l.runs
        .iter()
        .filter(|r| {
            r.block == line.block && (r.baseline - line.baseline).abs() < DocY::from(1.0 + r.size)
        })
        .filter(|r| !skip.contains(&l.run_text(doc, r)))
        .map(|r| r.x + r.width)
        .fold(f32::MIN, f32::max)
}

/// The left and right edges of the formula boxes of `block`.
fn formula_box(l: &LayoutDoc, block: usize) -> (f32, f32) {
    let glyphs: Vec<&MathGlyph> = l.math_glyphs.iter().filter(|g| g.block == block).collect();
    assert!(!glyphs.is_empty(), "no formula in block {block}");
    let left = glyphs.iter().map(|g| g.left).fold(f32::MAX, f32::min);
    let right = glyphs.iter().map(|g| g.right).fold(f32::MIN, f32::max);
    (left, right)
}

#[test]
fn a_formula_after_a_raised_or_lowered_run_sits_after_the_words_of_its_line() {
    // The open line's right end and baseline are the line's own, not
    // those of a subscript, a superscript or a footnote mark on it: the
    // formula goes after the last word, on the line's baseline, and the
    // words after it follow the formula. The plain line was right.
    let cases = [
        "Text a<sub>2</sub> then more words here $x^2+y^2$ and after.\n",
        "Text a<sup>2</sup> then more words here $x^2+y^2$ and after.\n",
        "Text a2 then more words here $x^2+y^2$ and after.\n",
        "Text then more words here a<sub>2</sub> $x^2+y^2$ and after.\n",
        "Text then more words here a<sup>2</sup> $x^2+y^2$ and after.\n",
        "Text then more words here a[^1] $x^2+y^2$ and after.\n\n[^1]: A note.\n",
        "- Text a<sub>2</sub> then more words here $x^2+y^2$ and after.\n",
        "| Head |\n|---|\n| Text a<sub>2</sub> then more words here $x^2+y^2$ and after. |\n",
        "Note.[^1]\n\n[^1]: Text a<sub>2</sub> then more words here $x^2+y^2$ and after.\n",
    ];
    let mut faults = Vec::new();
    for src in cases {
        let (doc, l) = lay2(src, 1000.0);
        let text = run_with(&l, &doc, "Text");
        let after = run_with(&l, &doc, "and after");
        let words = line_right(&l, &doc, text, &[" and after.", "and after."]);
        let (left, right) = formula_box(&l, text.block);
        let x = l
            .math_glyphs
            .iter()
            .find(|g| g.block == text.block && g.ch == Some('\u{1D465}'))
            .unwrap_or_else(|| panic!("{src:?}: no glyph for x"));
        if left < words - 0.5 {
            faults.push(format!(
                "{src:?}: the formula starts at {left}, over the words that end at {words}"
            ));
        }
        if after.x < right - 0.5 {
            faults.push(format!(
                "{src:?}: \"and after.\" starts at {}, inside the formula that ends at {right}",
                after.x
            ));
        }
        if (after.baseline - text.baseline).abs() >= 0.5 {
            faults.push(format!(
                "{src:?}: \"and after.\" sits at baseline {}, the line at {}",
                after.baseline, text.baseline
            ));
        }
        if (x.y - text.baseline).abs() >= 0.5 {
            faults.push(format!(
                "{src:?}: the formula sits at baseline {}, the line at {}",
                x.y, text.baseline
            ));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

#[test]
fn a_small_image_after_a_subscript_sits_after_the_words_of_its_line() {
    // An inline image joins the open line as a formula does, at the
    // line's right end: in a page and in a book.
    let img = "<img src=\"small.png\" width=\"14\" height=\"14\">";
    let (doc, page) = lay_lone(
        &format!("Text a<sub>2</sub> then more words here {img} and after.\n"),
        1000.0,
        DirectionMode::Auto,
    );
    let book = lay_book(
        "",
        &format!("<html><body><p>Text a<sub>2</sub> then more words here {img} and after.</p></body></html>"),
        1000.0,
    );
    let book_doc = Document::default();
    let mut faults = Vec::new();
    for (name, doc, l) in [("page", &doc, &page), ("book", &book_doc, &book)] {
        let text = &l.runs[0];
        let after = l.runs.last().expect("runs");
        let words = l.runs[..l.runs.len() - 1]
            .iter()
            .map(|r| r.x + r.width)
            .fold(f32::MIN, f32::max);
        let image = l.images.first().expect("the image");
        if image.x < words - 0.5 {
            faults.push(format!(
                "{name}: the image starts at {}, over the words that end at {words}",
                image.x
            ));
        }
        if after.x < image.x + image.width - 0.5 {
            faults.push(format!(
                "{name}: the last run starts at {}, inside the image",
                after.x
            ));
        }
        if (after.baseline - text.baseline).abs() >= 0.5 {
            faults.push(format!(
                "{name}: the last run sits at baseline {}, the line at {}",
                after.baseline, text.baseline
            ));
        }
        if name == "page" {
            assert_eq!(l.run_text(doc, after), " and after.");
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

#[test]
fn words_with_a_subscript_that_join_an_image_s_line_keep_its_baseline() {
    // The words after an image are shaped alone, then moved onto the
    // open line by their baseline: the line's, not the subscript's.
    let img = "<img src=\"small.png\" width=\"14\" height=\"14\">";
    let (doc, l) = lay_lone(
        &format!("Text words {img} a<sub>2</sub> bee $x^2$ and after.\n"),
        1000.0,
        DirectionMode::Auto,
    );
    let text = run_with(&l, &doc, "Text");
    let bee = find_word(&l, &doc, "bee");
    assert!(
        (bee.baseline - text.baseline).abs() < 0.5,
        "\"bee\" sits at baseline {}, the line at {}",
        bee.baseline,
        text.baseline
    );
    let (left, _) = formula_box(&l, text.block);
    assert!(
        left >= bee.x + bee.width - 0.5,
        "the formula starts at {left}, over \"bee\" that ends at {}",
        bee.x + bee.width
    );
}

#[test]
fn a_superscript_alone_after_an_inline_image_keeps_its_raise() {
    // The chunk between two images is the raised or lowered run alone:
    // it joins the open line by the line's baseline and keeps its
    // raise, and the next image follows it. Before Task 430 the
    // superscript fell onto the next line and the image covered it.
    let img = "<img src=\"small.png\" width=\"14\" height=\"14\">";
    let (doc, l) = lay_lone(
        &format!("Text {img}<sup>2</sup> {img} end, and low {img}<sub>3</sub> {img} end.\n"),
        1000.0,
        DirectionMode::Auto,
    );
    let text = run_with(&l, &doc, "Text");
    let mut faults = Vec::new();
    for (mark, raised, image) in [("2", true, 1), ("3", false, 3)] {
        let r = find_text(&l, &doc, mark);
        let before = &l.images[image - 1];
        let after = &l.images[image];
        if raised && r.baseline > text.baseline - DocY::from(3.0) {
            faults.push(format!(
                "\"2\" sits at baseline {}, the line at {}",
                r.baseline, text.baseline
            ));
        }
        if !raised && r.baseline < text.baseline + DocY::from(1.0) {
            faults.push(format!(
                "\"3\" sits at baseline {}, the line at {}",
                r.baseline, text.baseline
            ));
        }
        if r.x < before.x + before.width - 0.5 {
            faults.push(format!(
                "{mark:?} starts at {}, inside the image before it",
                r.x
            ));
        }
        if after.x < r.x + r.width - 0.5 {
            faults.push(format!(
                "the image after {mark:?} starts at {}, over it",
                after.x
            ));
        }
        if (after.y - before.y).abs() > DocY::from(0.5) {
            faults.push(format!(
                "the image after {mark:?} is at {}, the one before at {}",
                after.y, before.y
            ));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// A small picture sized by its tag: it has room on a line of text.
const SMALL: &str = "<img src=\"small.png\" width=\"14\" height=\"14\">";

/// A folder that holds `small.png`, for a page laid out at many widths
/// with one font store. Removed first: a failed run leaves it, and
/// process ids come back.
fn picture_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oryx-laytest-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    image::RgbaImage::from_pixel(100, 50, image::Rgba([10, 20, 30, 255]))
        .save(dir.join("small.png"))
        .unwrap();
    dir
}

/// The lines of text of a layout, top to bottom, by the baseline of
/// their line box, the runs of each from left to right.
fn text_lines(l: &LayoutDoc) -> Vec<(DocY, Vec<&TextRun>)> {
    let mut lines: Vec<(DocY, Vec<&TextRun>)> = Vec::new();
    for r in &l.runs {
        let base = r.baseline + DocY::from(r.rise);
        match lines.iter_mut().find(|(b, _)| (*b - base).abs() < 1.0) {
            Some((_, runs)) => runs.push(r),
            None => lines.push((base, vec![r])),
        }
    }
    lines.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, runs) in &mut lines {
        runs.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
    }
    lines
}

#[test]
fn the_words_that_fit_after_a_picture_stay_on_its_line() {
    // A row of the F1 page's legend at 380 wide: the words that fit
    // after the icon stay on its line, and the next line starts at the
    // margin with a word, as after a formula.
    let (doc, l) = lay_lone(
        &format!("- Keys: {SMALL} in the sidebar, `Right` to go to the document\n"),
        380.0,
        DirectionMode::Auto,
    );
    let keys = find_word(&l, &doc, "Keys:");
    let picture = &l.images[0];
    let lines = text_lines(&l);
    assert!(lines.len() >= 2, "the row wraps");
    let first: Vec<&str> = lines[0].1.iter().map(|r| l.run_text(&doc, r)).collect();
    let after = lines[0]
        .1
        .iter()
        .find(|r| r.x >= picture.x + picture.width - 0.5);
    assert!(
        after.is_some_and(|r| l
            .run_text(&doc, r)
            .trim_start()
            .starts_with("in the sidebar")),
        "the words after the picture are on its line: {first:?}"
    );
    let second = lines[1].1[0];
    assert!(
        (second.x - keys.x).abs() < 0.5,
        "the next line starts at the margin, not at {}",
        second.x
    );
    let text = l.run_text(&doc, second);
    assert!(
        !text.starts_with(char::is_whitespace),
        "the next line starts with a word: {text:?}"
    );
    // The meaning reads back in order through the model offsets, on
    // the picture's line and under it.
    let read: Vec<&str> = lines
        .iter()
        .flat_map(|(_, runs)| runs.iter())
        .filter(|r| r.x >= picture.x || r.baseline > keys.baseline + 2.0)
        .map(|r| l.run_text(&doc, r))
        .collect();
    let read = read.join(" ");
    let read: Vec<&str> = read.split_whitespace().collect();
    assert_eq!(
        read,
        ["in", "the", "sidebar,", "Right", "to", "go", "to", "the", "document"]
    );
}

#[test]
fn no_line_starts_with_a_space_under_a_picture_on_a_line_of_text() {
    // The sentence of the formula's sweep, a small picture in place of
    // each formula, from 400 to 1200 wide: the line under a line of
    // text that holds a picture starts with a word, or with a picture
    // and the space typed after it.
    let dir = picture_dir("sweep");
    let source = format!(
        "A pendulum of length {SMALL} takes the same time for each swing. The period {SMALL} depends on the length and on gravity {SMALL}:\n"
    );
    let doc = markdown::parse(source.as_str());
    let mut fonts = fonts();
    let mut faults = Vec::new();
    let mut hosted = 0;
    for w in (400..=1200).step_by(3) {
        let mut media = MediaCache::offline(dir.clone());
        let l = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg(),
            w as f32,
        );
        let lines = text_lines(&l);
        for picture in &l.images {
            // A picture on a line of text has its foot at the line's
            // baseline and words at its left.
            let foot = picture.y + DocY::from(picture.height);
            let Some(at) = lines.iter().position(|(base, runs)| {
                (*base - foot).abs() < 8.0 && runs.iter().any(|r| r.x < picture.x)
            }) else {
                continue;
            };
            hosted += 1;
            let Some((next, runs)) = lines.get(at + 1) else {
                continue;
            };
            let base = lines[at].0;
            let row_between = l
                .images
                .iter()
                .any(|other| other.y > base && other.y + DocY::from(other.height) < *next - 8.0);
            let text = l.run_text(&doc, runs[0]);
            let after_a_picture = l.images.iter().any(|other| {
                let foot = other.y + DocY::from(other.height);
                (*next - foot).abs() < 8.0 && other.x < runs[0].x
            });
            if !row_between && !after_a_picture && text.starts_with(' ') {
                faults.push((w, text.to_string()));
            }
        }
    }
    assert!(hosted > 400, "the pictures are on lines of text: {hosted}");
    assert!(faults.is_empty(), "lines starting with a space: {faults:?}");
}

#[test]
fn a_hard_break_after_the_words_that_follow_a_box_starts_a_line() {
    // "aa" joins the line of the picture or of the formula. One hard
    // break puts "bb" on the next line, and two leave a blank line, as
    // in a paragraph of text alone.
    let drop = |source: &str| {
        let (doc, l) = lay_lone(source, 800.0, DirectionMode::Auto);
        let text = run_with(&l, &doc, "Text").baseline;
        let aa = run_with(&l, &doc, "aa").baseline;
        let bb = find_word(&l, &doc, "bb").baseline;
        (aa - text, bb - text)
    };
    let (_, one) = drop("Text xx aa<br>bb\n");
    let (_, two) = drop("Text xx aa<br><br>bb\n");
    let mut faults = Vec::new();
    for boxed in [SMALL, "$x$"] {
        for (breaks, expected) in [("<br>", one), ("<br><br>", two)] {
            let source = format!("Text {boxed} aa{breaks}bb\n");
            let (aa, bb) = drop(&source);
            if aa.abs() > 1.0 {
                faults.push(format!("{source:?}: \"aa\" is {aa} under the line"));
            }
            if (bb - expected).abs() > 2.0 {
                faults.push(format!(
                    "{source:?}: \"bb\" is {bb} under the line, {expected} in a paragraph of text"
                ));
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

#[test]
fn a_blank_then_a_hard_break_after_a_picture_leaves_no_empty_line() {
    let drop = |source: &str| {
        let (doc, l) = lay_lone(source, 800.0, DirectionMode::Auto);
        find_word(&l, &doc, "bb").baseline - run_with(&l, &doc, "Text").baseline
    };
    let plain = drop("Text xx<br>bb\n");
    let pictured = drop(&format!("Text {SMALL} <br>bb\n"));
    assert!(
        (pictured - plain).abs() < 2.0,
        "\"bb\" is {pictured} under the line, {plain} in a paragraph of text"
    );
}

#[test]
fn a_justified_line_goes_on_to_the_margin_after_a_picture() {
    let dir = picture_dir("justified");
    let source = format!(
        "Keys: {SMALL} in the sidebar and in the document, with enough words after the picture to fill three lines of a narrow page and a few more.\n"
    );
    let doc = markdown::parse(source.as_str());
    let mut media = MediaCache::offline(dir);
    let config = ViewConfig {
        justify: true,
        ..cfg()
    };
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &config,
        380.0,
    );
    let lines = text_lines(&l);
    assert!(lines.len() >= 3, "three lines: {}", lines.len());
    let right = |runs: &[&TextRun]| runs.iter().map(|r| r.x + r.width).fold(f32::MIN, f32::max);
    let picture = &l.images[0];
    assert!(
        right(&lines[0].1) > picture.x + picture.width,
        "words follow the picture on its line"
    );
    assert!(
        (right(&lines[0].1) - right(&lines[1].1)).abs() < 1.0,
        "the picture's line ends at {}, the next at {}",
        right(&lines[0].1),
        right(&lines[1].1)
    );
}

#[test]
fn text_glued_to_a_picture_stays_with_it_and_is_not_cut_inside() {
    let (doc, l) = lay_lone(
        &format!(
            "Text words here {SMALL}, glued and thousandfoldnessofthings {SMALL}thousandfoldnessofthings again\n"
        ),
        380.0,
        DirectionMode::Auto,
    );
    let text = run_with(&l, &doc, "Text");
    let comma = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).starts_with(','))
        .expect("the comma opens a run");
    let picture = &l.images[0];
    assert!(
        (comma.baseline - text.baseline).abs() < 1.0,
        "the comma is at baseline {}, the picture's line at {}",
        comma.baseline,
        text.baseline
    );
    assert!(
        comma.x >= picture.x + picture.width - 0.5,
        "after the picture"
    );
    // The room after the second picture holds no part of the word
    // glued to it: the word goes to the next line whole.
    let whole = l
        .runs
        .iter()
        .filter(|r| l.run_text(&doc, r).contains("thousandfoldnessofthings"))
        .count();
    assert_eq!(whole, 2, "each long word is whole in one run");
}

#[test]
fn words_follow_the_second_of_two_pictures_on_their_line() {
    let (doc, l) = lay_lone(
        &format!(
            "Text {SMALL} {SMALL} two pictures then words that go on and on past the end of the line.\n"
        ),
        380.0,
        DirectionMode::Auto,
    );
    let text = run_with(&l, &doc, "Text");
    let words = run_with(&l, &doc, "two pictures");
    let second = &l.images[1];
    assert!(
        (words.baseline - text.baseline).abs() < 1.0,
        "the words are at baseline {}, the pictures' line at {}",
        words.baseline,
        text.baseline
    );
    assert!(
        words.x >= second.x + second.width - 0.5,
        "after the second picture"
    );
}

#[test]
fn right_to_left_words_after_a_picture_are_on_its_line() {
    // A small picture is a character of its paragraph: the words after
    // it go on in its line, whichever way they read.
    let (doc, l) = lay_lone(
        &format!("Text {SMALL} يعتمد على الطول والجاذبية\n"),
        800.0,
        DirectionMode::Auto,
    );
    let text = run_with(&l, &doc, "Text");
    let arabic = run_with(&l, &doc, "يعتمد");
    let picture = &l.images[0];
    assert!(
        (arabic.baseline - text.baseline).abs() < 1.0,
        "the words are at baseline {}, the picture's line at {}",
        arabic.baseline,
        text.baseline
    );
    assert!(
        arabic.x >= picture.x + picture.width - 0.5,
        "after the picture"
    );
}

#[test]
fn a_small_picture_that_opens_a_paragraph_is_in_its_line() {
    let margin = lay("text", 800.0).runs[0].x;
    let (doc, l) = lay_lone(
        &format!("{SMALL} A picture first, then words.\n"),
        800.0,
        DirectionMode::Auto,
    );
    let picture = &l.images[0];
    let words = run_with(&l, &doc, "picture first");
    let foot = picture.y + DocY::from(picture.height);
    assert!(
        (picture.x - margin).abs() < 0.5,
        "the picture is at the margin: {}",
        picture.x
    );
    assert!(
        (words.baseline - foot).abs() < 8.0,
        "the words are on the picture's row: a baseline at {} against a foot at {foot}",
        words.baseline
    );
    assert!(
        words.x >= picture.x + picture.width - 0.5,
        "after the picture"
    );
}

#[test]
fn a_small_picture_among_words_is_on_a_row_with_words() {
    // The sentence of the formula's sweep, a small picture in place of
    // each formula, from 400 to 1200 wide: a picture with no room at
    // the end of a row starts the next one with the words after it,
    // and none has a row of its own.
    let dir = picture_dir("rows");
    let source = format!(
        "A pendulum of length {SMALL} takes the same time for each swing. The period {SMALL} depends on the length and on gravity {SMALL}:\n"
    );
    let doc = markdown::parse(source.as_str());
    let mut fonts = fonts();
    let mut faults = Vec::new();
    for w in (400..=1200).step_by(3) {
        let mut media = MediaCache::offline(dir.clone());
        let l = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg(),
            w as f32,
        );
        assert_eq!(l.images.len(), 3, "the three pictures at {w}");
        let lines = text_lines(&l);
        for picture in &l.images {
            let foot = picture.y + DocY::from(picture.height);
            if !lines.iter().any(|(base, _)| (*base - foot).abs() < 8.0) {
                faults.push(w);
            }
        }
    }
    assert!(
        faults.is_empty(),
        "a picture alone on a row at the widths {faults:?}"
    );
}

#[test]
fn the_gap_beside_a_small_picture_is_the_space_typed() {
    let one = lay("Text", 800.0).runs[0].width;
    let two = lay("Text Text", 800.0).runs[0].width;
    let space = two - 2.0 * one;
    let (doc, l) = lay_lone(
        &format!("Text {SMALL} {SMALL} two pictures then words.\n"),
        800.0,
        DirectionMode::Auto,
    );
    let text = run_with(&l, &doc, "Text");
    let (first, second) = (&l.images[0], &l.images[1]);
    let before = first.x - text.x - one;
    let between = second.x - (first.x + first.width);
    assert!(
        (before - space).abs() < 0.1 && (between - space).abs() < 0.1,
        "a space of the text is {space}: {before} before the first picture, {between} between the two"
    );
}

#[test]
fn a_small_picture_before_a_tall_one_opens_their_row() {
    // The two pictures open their line with a space between them: they
    // are one row of pictures, from the margin, and the words are
    // under it.
    let margin = lay("text", 800.0).runs[0].x;
    let tall = "<img src=\"small.png\" width=\"200\" height=\"100\">";
    let (doc, l) = lay_lone(
        &format!("{SMALL} {tall} then words.\n"),
        800.0,
        DirectionMode::Auto,
    );
    let (small, tall) = (&l.images[0], &l.images[1]);
    assert!(
        (small.width - 14.0).abs() < 0.5 && (tall.width - 200.0).abs() < 0.5,
        "the small picture then the tall one: {} and {} wide",
        small.width,
        tall.width
    );
    assert!(
        (small.y - tall.y).abs() < 0.01,
        "the small picture starts at {}, the tall one at {}",
        small.y,
        tall.y
    );
    assert!(
        (small.x - margin).abs() < 0.5 && tall.x > small.x + small.width,
        "the small picture is at the margin and the tall one after it: {} and {}",
        small.x,
        tall.x
    );
    let words = run_with(&l, &doc, "then words");
    assert!(
        words.y >= tall.y + DocY::from(tall.height) - 0.5,
        "the words are under the row: {}",
        words.y
    );
}

#[test]
fn the_words_under_a_tall_picture_keep_the_direction_of_their_paragraph() {
    // The row of a tall picture cuts its paragraph in two stretches,
    // and the paragraph has one direction: under the picture of a
    // paragraph that opens with Latin text, Arabic words start at the
    // left, at the margin.
    let margin = lay("text", 800.0).runs[0].x;
    let tall = "<img src=\"small.png\" width=\"200\" height=\"100\">";
    let (doc, l) = lay_lone(
        &format!("Text {tall} يعتمد على الطول والجاذبية\n"),
        800.0,
        DirectionMode::Auto,
    );
    let arabic = run_with(&l, &doc, "يعتمد");
    assert!(
        arabic.y >= l.images[0].y + DocY::from(l.images[0].height) - 0.5,
        "the words are under the picture"
    );
    assert!(
        (arabic.x - margin).abs() < 0.5,
        "the words start at {}, the margin is at {margin}",
        arabic.x
    );
}

#[test]
fn a_small_picture_is_in_its_line_in_a_right_to_left_paragraph() {
    let (_, l) = lay_lone(
        &format!("נניח ש {SMALL} אז חיובי.\n"),
        700.0,
        DirectionMode::Auto,
    );
    let picture = &l.images[0];
    let lines = text_lines(&l);
    assert_eq!(lines.len(), 1, "one row of text");
    let (base, runs) = &lines[0];
    let foot = picture.y + DocY::from(picture.height);
    assert!(
        (*base - foot).abs() < 8.0,
        "the picture is on the row: a foot at {foot} against a baseline at {base}"
    );
    assert!(
        runs.iter().any(|r| r.x + r.width <= picture.x + 0.5)
            && runs.iter().any(|r| r.x >= picture.x + picture.width - 0.5),
        "words on the two sides of the picture"
    );
}

#[test]
fn the_spaces_of_a_justified_line_with_a_picture_are_even() {
    // The same word before and after the picture of a full row, each
    // with its stretched space, has one width.
    let dir = picture_dir("even");
    let words = "aa bb ".repeat(2) + SMALL + " " + &"aa bb ".repeat(30);
    let source = format!("{}\n", words.trim_end());
    let doc = markdown::parse(source.as_str());
    let mut media = MediaCache::offline(dir);
    let config = ViewConfig {
        justify: true,
        ..cfg()
    };
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &config,
        432.0,
    );
    let top = l.runs.iter().map(|r| r.baseline).fold(DocY::MAX, DocY::min);
    let left = l.images[0].x;
    let row: Vec<&TextRun> = l
        .runs
        .iter()
        .filter(|r| (r.baseline - top).abs() < 0.5 && l.run_text(&doc, r) == "aa ")
        .collect();
    let before: Vec<f32> = row.iter().filter(|r| r.x < left).map(|r| r.width).collect();
    let after: Vec<f32> = row.iter().filter(|r| r.x > left).map(|r| r.width).collect();
    assert!(
        before.len() == 2 && !after.is_empty(),
        "the first row has the picture and words on its two sides: {before:?} and {after:?}"
    );
    let natural = l
        .runs
        .iter()
        .filter(|r| l.run_text(&doc, r) == "aa ")
        .map(|r| r.width)
        .fold(f32::MAX, f32::min);
    assert!(
        before[0] > natural + 0.2,
        "the first row is stretched: {} for {natural}",
        before[0]
    );
    for width in before.iter().chain(&after) {
        assert!(
            (width - before[0]).abs() < 0.05,
            "the words of the row have one width: {before:?} and {after:?}"
        );
    }
}

#[test]
fn a_small_picture_has_one_place_in_its_row_with_words_or_alone() {
    // The foot of a picture shorter than its row is at one height of
    // the row, beside words and in a row of pictures alone. A picture
    // as tall as its row, the box of one that is not there, starts at
    // the top of its row.
    let badge = "<img src=\"small.png\" width=\"40\" height=\"20\">";
    let top = lay("x\n", 800.0).runs[0].y;
    let (doc, beside) = lay_lone(&format!("x {badge}\n"), 800.0, DirectionMode::Auto);
    let (_, alone) = lay_lone(&format!("{badge} {badge}\n"), 800.0, DirectionMode::Auto);
    let row = run_with(&beside, &doc, "x").y;
    assert!(
        (row - top).abs() < 0.5,
        "the two paragraphs start at one height"
    );
    assert!(
        (alone.images[0].y - beside.images[0].y).abs() < 0.5,
        "alone the picture is at {}, beside a word at {}",
        alone.images[0].y,
        beside.images[0].y
    );
    let (doc, l) = lay_lone(
        "Text ![alt](missing.png) after.\n",
        800.0,
        DirectionMode::Auto,
    );
    let text = run_with(&l, &doc, "Text");
    assert!(
        (l.images[0].y - text.y).abs() < 0.5,
        "the box starts at {}, its row at {}",
        l.images[0].y,
        text.y
    );
}

#[test]
fn a_raised_mark_that_opens_a_line_before_a_formula_keeps_its_raise() {
    // A superscript or a footnote mark alone before a formula, at the
    // start of a paragraph or after a hard break: the mark is raised on
    // the line and the formula follows it. Before Task 430 the mark was
    // drawn under the line, the formula at the margin over it; after a
    // break the line sat a third of a size high.
    let cases = [
        (
            "<sup>2</sup>$x^2$ starts a paragraph with a raised mark.\n",
            "2",
            " starts",
        ),
        (
            "[^1]$y^2$ starts with a footnote mark.\n\n[^1]: A note.\n",
            "1",
            " starts",
        ),
        (
            "A line then a break.<br><sup>3</sup>$z^2$ after the break.\n",
            "3",
            " after",
        ),
    ];
    let mut faults = Vec::new();
    for (src, mark, words) in cases {
        let (doc, l) = lay2(src, 1000.0);
        let after = run_with(&l, &doc, words);
        let r = l
            .runs
            .iter()
            .find(|r| r.block == after.block && l.run_text(&doc, r) == mark)
            .unwrap_or_else(|| panic!("{src:?}: no run of the mark"));
        let (left, right) = formula_box(&l, after.block);
        if r.baseline > after.baseline - DocY::from(3.0) {
            faults.push(format!(
                "{src:?}: the mark sits at baseline {}, the line at {}",
                r.baseline, after.baseline
            ));
        }
        if left < r.x + r.width - 0.5 {
            faults.push(format!(
                "{src:?}: the formula starts at {left}, over the mark that ends at {}",
                r.x + r.width
            ));
        }
        if after.x < right - 0.5 {
            faults.push(format!(
                "{src:?}: the words start at {}, inside the formula",
                after.x
            ));
        }
        let first = l
            .runs
            .iter()
            .find(|r| l.run_text(&doc, r).contains("A line then"))
            .map(|r| r.baseline);
        // A line that holds the small mark alone when it is shaped takes
        // its baseline from the mark's font, 2.3 px higher than a line of
        // body text at the default size, formula or not: the bound leaves
        // that out, and catches the 8.9 px of before.
        if let Some(first) = first {
            let gap = after.baseline - first;
            let size = cfg().body_size;
            if gap < DocY::from(metrics::LINE_HEIGHT * size - 0.15 * size) {
                faults.push(format!(
                    "{src:?}: the line after the break is {gap} under the first"
                ));
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// The junctions of a formula and the word after it that sit on one
/// line, and those of them with no space: the word's letter starts at
/// the formula's right edge. A justified line cuts the space into a run
/// of its own, so the gap is measured, not the run's text.
fn junctions_without_a_space(l: &LayoutDoc, doc: &Document) -> (usize, usize) {
    let margin = l.runs.iter().map(|r| r.x).fold(f32::MAX, f32::min);
    let mut on_one_line = 0;
    let mut glued = 0;
    for r in &l.runs {
        let t = l.run_text(doc, r);
        if r.x <= margin + 1.0 || !t.trim_start().starts_with('z') {
            continue;
        }
        on_one_line += 1;
        let formula = l
            .math_glyphs
            .iter()
            .filter(|g| (g.y - r.baseline).abs() < DocY::from(r.size) && g.right <= r.x + 0.5)
            .map(|g| g.right)
            .fold(f32::MIN, f32::max);
        if t.starts_with('z') && r.x - formula < 1.0 {
            glued += 1;
        }
    }
    (on_one_line, glued)
}

#[test]
fn a_word_after_an_inline_formula_keeps_its_space_at_each_width() {
    // The word after a formula that fits the line only without its
    // space goes to the next line, as any word that does not fit.
    // Before, the shaper dropped the space and the word stayed, glued
    // to the formula: 2% of the junctions over these widths.
    // The word in italics is a span of its own, the space before it in
    // the span of the text.
    let mut fonts = fonts();
    let mut faults = Vec::new();
    for word in ["z{k}", "*z{k}*"] {
        let words: Vec<String> = (0..50)
            .map(|k| format!("w{k} $a^2_i$ {}", word.replace("{k}", &k.to_string())))
            .collect();
        let src = format!("{}\n", words.join(" "));
        let doc = markdown::parse(src.as_str());
        let mut junctions = 0;
        for w in (300..=1000).step_by(10) {
            let l = lay_doc(&doc, w as f32, &mut fonts);
            let (on_one_line, glued) = junctions_without_a_space(&l, &doc);
            junctions += on_one_line;
            if glued > 0 {
                faults.push((word, w, glued));
            }
        }
        assert!(
            junctions > 1000,
            "{word}: {junctions} junctions on one line"
        );
    }
    assert!(
        faults.is_empty(),
        "words glued to a formula, by width: {faults:?}"
    );
}

#[test]
fn a_word_after_an_inline_formula_keeps_its_space_in_a_justified_paragraph() {
    let words: Vec<String> = (0..50).map(|k| format!("w{k} $a^2_i$ z{k}")).collect();
    let src = format!("{}\n", words.join(" "));
    let mut faults = Vec::new();
    let mut junctions = 0;
    for w in (300..=1000).step_by(20) {
        let (doc, l) = lay_justified(&src, w as f32);
        let (on_one_line, glued) = junctions_without_a_space(&l, &doc);
        junctions += on_one_line;
        if glued > 0 {
            faults.push((w, glued));
        }
    }
    assert!(junctions > 500, "{junctions} junctions on one line");
    assert!(
        faults.is_empty(),
        "words glued to a formula, by width: {faults:?}"
    );
}

#[test]
fn a_word_that_fits_only_without_its_space_after_a_formula_starts_the_next_line() {
    // At 340 wide, "z2" fits after the third formula of the line only
    // without its space: it starts the next line, at the margin.
    let words: Vec<String> = (0..4).map(|k| format!("w{k} $a^2_i$ z{k}")).collect();
    let src = format!("{}\n", words.join(" "));
    let (doc, l) = lay2(&src, 340.0);
    let margin = l.runs.iter().map(|r| r.x).fold(f32::MAX, f32::min);
    let z2 = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r).trim_start().starts_with("z2"))
        .expect("the run of z2");
    assert!(
        (z2.x - margin).abs() < 0.5,
        "\"z2\" starts at {}, not at the margin {margin}",
        z2.x
    );
    let w2 = run_with(&l, &doc, "w2");
    assert!(z2.y > w2.y + 1.0, "\"z2\" is on the line of \"w2\"");
}

#[test]
fn a_word_too_wide_for_the_room_after_a_formula_starts_the_next_line() {
    // The word does not fit after the formula even without its space:
    // it starts the next line whole, at the margin.
    // At 400 wide, "the walk is n" ends near x 169 and the word needs
    // more than the 199 pixels left.
    let (doc, l) = lay2(
        "The number of the steps in the walk is $n$ thousandfoldnesses keeps going on and on for quite a while.\n",
        400.0,
    );
    let margin = l.runs.iter().map(|r| r.x).fold(f32::MAX, f32::min);
    let word = run_with(&l, &doc, "thousandfoldnesses");
    let line = run_with(&l, &doc, "the walk is");
    assert!(word.y > line.y + 1.0, "the word is on the formula's line");
    assert!(
        (word.x - margin).abs() < 0.5,
        "the word starts at {}",
        word.x
    );
}

/// A document with a small picture beside it, laid out under a
/// direction: the picture is 100 by 50, in a folder of its own.
fn lay_lone(source: &str, width: f32, direction: DirectionMode) -> (Document, LayoutDoc) {
    let dir = std::env::temp_dir().join(format!(
        "oryx-laytest-lone-{}-{}",
        std::process::id(),
        source.len()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let img = image::RgbaImage::from_pixel(100, 50, image::Rgba([10, 20, 30, 255]));
    img.save(dir.join("small.png")).unwrap();
    let doc = markdown::parse(source);
    let mut media = MediaCache::offline(dir);
    let c = ViewConfig { direction, ..cfg() };
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        &c,
        width,
    );
    (doc, l)
}

/// The middle of the content column at `width`, read from a centered
/// paragraph of one letter.
fn content_center(width: f32) -> f32 {
    let run = &lay("<p align=\"center\">x</p>", width).runs[0];
    run.x + run.width / 2.0
}

fn image_center(l: &LayoutDoc) -> f32 {
    l.images[0].x + l.images[0].width / 2.0
}

#[test]
fn a_lone_image_in_markdown_is_centered() {
    // The user's ask of 09/11/2026: a picture alone in its paragraph is
    // centered, as a book's is; the standard says nothing of placement.
    let (_, l) = lay_lone("![small](small.png)", 800.0, DirectionMode::Auto);
    assert_eq!(l.images.len(), 1);
    assert!(
        (image_center(&l) - content_center(800.0)).abs() < 0.5,
        "the image's middle at {} against the column's {}",
        image_center(&l),
        content_center(800.0)
    );
    let (_, l) = lay_lone(
        "<img src=\"small.png\" width=\"60\">",
        800.0,
        DirectionMode::Auto,
    );
    assert!(
        (image_center(&l) - content_center(800.0)).abs() < 0.5,
        "a sized image alone is centered too: {}",
        image_center(&l)
    );
}

#[test]
fn a_lone_linked_image_is_centered_and_clickable_there() {
    let (doc, l) = lay_lone(
        "[![small](small.png)](https://z.tld)",
        800.0,
        DirectionMode::Auto,
    );
    assert!(
        (image_center(&l) - content_center(800.0)).abs() < 0.5,
        "the linked image's middle at {}",
        image_center(&l)
    );
    let img = &l.images[0];
    assert_eq!(
        l.link_at(&doc, img.x + 5.0, img.y + 5.0),
        Some("https://z.tld"),
        "the hit area moved with the image"
    );
}

#[test]
fn an_image_with_text_on_its_line_stays_inline() {
    let margin = lay("text", 800.0).runs[0].x;
    let (_, l) = lay_lone(
        "![small](small.png) and the words after it",
        800.0,
        DirectionMode::Auto,
    );
    assert!((l.images[0].x - margin).abs() < 0.5, "at {}", l.images[0].x);
    // A picture taller than the line takes a row of its own under the
    // word, at the left: the text is on its line, so nothing is centered.
    let (_, l) = lay_lone("Before ![small](small.png)", 800.0, DirectionMode::Auto);
    assert!(
        (l.images[0].x - margin).abs() < 0.5,
        "under the word, at {}",
        l.images[0].x
    );
    assert!(l.images[0].y > l.runs[0].y, "on its own row");
}

#[test]
fn a_line_of_badges_stays_at_the_left() {
    let margin = lay("text", 800.0).runs[0].x;
    let (_, l) = lay_lone(
        "![small](small.png) ![small](small.png)",
        800.0,
        DirectionMode::Auto,
    );
    assert_eq!(l.images.len(), 2);
    assert!((l.images[0].x - margin).abs() < 0.5, "at {}", l.images[0].x);
}

#[test]
fn an_image_placed_by_html_keeps_its_place() {
    let margin = lay("text", 800.0).runs[0].x;
    let (_, l) = lay_lone(
        "<p align=\"left\"><img src=\"small.png\"></p>",
        800.0,
        DirectionMode::Auto,
    );
    assert!(
        (l.images[0].x - margin).abs() < 0.5,
        "left by the paragraph: {}",
        l.images[0].x
    );
    let (_, l) = lay_lone(
        "<img src=\"small.png\" align=\"left\">",
        800.0,
        DirectionMode::Auto,
    );
    assert!(
        (l.images[0].x - margin).abs() < 0.5,
        "left by the tag: {}",
        l.images[0].x
    );
    let (_, l) = lay_lone(
        "<p align=\"right\"><img src=\"small.png\"></p>",
        800.0,
        DirectionMode::Auto,
    );
    let right = 2.0 * content_center(800.0) - margin;
    assert!(
        (l.images[0].x + l.images[0].width - right).abs() < 0.5,
        "right by the paragraph: {} wide at {}",
        l.images[0].width,
        l.images[0].x
    );
}

#[test]
fn a_lone_image_in_a_quote_is_centered_in_the_quote() {
    // The reference is a letter centered by its own word inside a quote:
    // the quote's content is narrower than the page's, so the middle
    // stands right of the page's.
    let run = &lay("> <p align=\"center\">x</p>", 800.0).runs[0];
    let quote_center = run.x + run.width / 2.0;
    assert!(
        quote_center > content_center(800.0) + 5.0,
        "the quote's middle at {quote_center}"
    );
    let (_, l) = lay_lone("> ![small](small.png)", 800.0, DirectionMode::Auto);
    assert!(
        (image_center(&l) - quote_center).abs() < 1.0,
        "the image's middle at {} against the quote's {quote_center}",
        image_center(&l)
    );
}

#[test]
fn a_lone_image_in_a_list_item_stays_at_the_item_s_text() {
    let item_text = lay("- text", 800.0)
        .runs
        .iter()
        .map(|r| r.x)
        .fold(f32::MIN, f32::max);
    let (_, l) = lay_lone("- ![small](small.png)", 800.0, DirectionMode::Auto);
    assert!(
        (l.images[0].x - item_text).abs() < 0.5,
        "at {} against the item's text at {item_text}",
        l.images[0].x
    );
}

#[test]
fn a_lone_image_in_a_right_to_left_paragraph_is_centered() {
    let (_, l) = lay_lone("![small](small.png)", 800.0, DirectionMode::Rtl);
    assert!(
        (image_center(&l) - content_center(800.0)).abs() < 0.5,
        "the image's middle at {}",
        image_center(&l)
    );
}

#[test]
fn an_unloadable_lone_image_keeps_its_full_width_box() {
    let margin = lay("text", 800.0).runs[0].x;
    let right = 2.0 * content_center(800.0) - margin;
    let (_, l) = lay_lone("![alt](missing.png)", 800.0, DirectionMode::Auto);
    let outer = l
        .rects
        .iter()
        .max_by(|a, b| a.width.total_cmp(&b.width))
        .expect("the placeholder box");
    assert!((outer.x - margin).abs() < 0.5 && (outer.x + outer.width - right).abs() < 1.0);
}

#[test]
fn a_formula_s_color_reaches_its_glyphs_and_rules() {
    let l = lay("$a {\\color{red} b \\frac{c}{d}}$", 600.0);
    let red = oryx::style::theme::Rgba {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    };
    assert!(l.math_glyphs.iter().any(|g| g.color == red), "a red glyph");
    assert!(
        l.math_glyphs.iter().any(|g| g.color != red),
        "the a in the theme's ink"
    );
    assert!(
        l.rects.iter().any(|r| r.color == red),
        "the fraction bar red"
    );
}

/// A book's chapter through the walker, laid out beside the 100 by 50
/// picture `small.png`.
fn lay_book(css: &str, xhtml: &str, width: f32) -> LayoutDoc {
    lay_book_with(css, xhtml, width, &cfg()).1
}

/// As `lay_book`, under the given settings, keeping the document.
fn lay_book_with(css: &str, xhtml: &str, width: f32, cfg: &ViewConfig) -> (Document, LayoutDoc) {
    let dir = std::env::temp_dir().join(format!(
        "oryx-laytest-book-{}-{}",
        std::process::id(),
        css.len() * 1000 + xhtml.len()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let img = image::RgbaImage::from_pixel(100, 50, image::Rgba([10, 20, 30, 255]));
    img.save(dir.join("small.png")).unwrap();
    let mut walker = oryx::doc::html::Walker::new();
    let mut table = oryx::doc::html::EmphasisTable::default();
    table.add_css(css);
    walker.set_emphasis(table);
    walker.walk_chapter(xhtml);
    let (blocks, source, details) = walker.finish();
    let doc = Document {
        blocks,
        source: source.into(),
        details,
        ..Document::default()
    };
    let mut media = MediaCache::offline(dir);
    let l = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts(),
        &mut media,
        cfg,
        width,
    );
    (doc, l)
}

/// The left and right edges of each visual line of a block, top down.
fn block_line_edges(l: &LayoutDoc, block: usize) -> Vec<(f32, f32)> {
    line_spans_by_baseline(l, block, cfg().body_size)
}

/// Task 452, claim E2 of the gate's hunt: under the justify setting, a
/// paragraph a book places at the center or at the right has the lines
/// the setting off gives it, each at its own width. Before, each line
/// but the last filled the width, and only the last was placed. A
/// paragraph with no place is justified as before.
#[test]
fn a_placed_paragraph_of_a_book_is_not_justified() {
    let words: Vec<String> = (0..120).map(|i| format!("w{i}")).collect();
    let words = words.join(" ");
    let justified = ViewConfig {
        justify: true,
        ..ViewConfig::default()
    };
    let cases = [
        ("p.r { text-align: right }", "<p class=\"r\">", "</p>"),
        ("", "<p align=\"right\">", "</p>"),
        ("p.c { text-align: center }", "<p class=\"c\">", "</p>"),
        ("", "<div align=\"center\"><p>", "</p></div>"),
        (
            "blockquote p { margin: 0 }",
            "<blockquote><p align=\"right\">",
            "</p></blockquote>",
        ),
    ];
    for (css, open, close) in cases {
        let body = format!("<html><body><p>{words}</p>{open}{words}{close}</body></html>");
        let (_, plain) = lay_book_with(css, &body, 1000.0, &cfg());
        let (_, set) = lay_book_with(css, &body, 1000.0, &justified);
        let (before, after) = (block_line_edges(&plain, 1), block_line_edges(&set, 1));
        assert!(before.len() > 3, "{open}: {} lines", before.len());
        assert_eq!(before.len(), after.len(), "{open}: the same lines");
        for (n, (a, b)) in before.iter().zip(&after).enumerate() {
            assert!(
                (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5,
                "{open}, line {n}: {b:?} under the setting, {a:?} without it"
            );
        }
        // The control: the paragraph with no place fills the width
        // under the setting, and not without it.
        let (free, filled) = (block_line_edges(&plain, 0), block_line_edges(&set, 0));
        let widest = filled.iter().map(|e| e.1).fold(0.0, f32::max);
        let full = filled[..filled.len() - 1]
            .iter()
            .filter(|e| (e.1 - widest).abs() < 0.5)
            .count();
        assert_eq!(
            full,
            filled.len() - 1,
            "{open}: the free paragraph is justified"
        );
        assert!(
            free[..free.len() - 1]
                .iter()
                .any(|e| (e.1 - widest).abs() > 2.0),
            "{open}: and ragged without the setting"
        );
    }
}

/// The same rule on a markdown page under its own justify setting.
#[test]
fn a_placed_paragraph_of_a_page_is_not_justified() {
    let words: Vec<String> = (0..120).map(|i| format!("w{i}")).collect();
    let words = words.join(" ");
    let justified = ViewConfig {
        justify: true,
        ..ViewConfig::default()
    };
    for align in ["center", "right"] {
        let doc = markdown::parse(
            format!("{words}\n\n<div align=\"{align}\">\n\n{words}\n\n</div>\n").as_str(),
        );
        let mut media = MediaCache::offline(PathBuf::from("."));
        let mut lay_under = |cfg: &ViewConfig| {
            layout(
                &doc,
                &Theme::default_dark(),
                &mut fonts(),
                &mut media,
                cfg,
                1000.0,
            )
        };
        let (plain, set) = (lay_under(&cfg()), lay_under(&justified));
        let (before, after) = (block_line_edges(&plain, 1), block_line_edges(&set, 1));
        assert!(before.len() > 3, "{align}: {} lines", before.len());
        assert_eq!(before.len(), after.len(), "{align}: the same lines");
        for (n, (a, b)) in before.iter().zip(&after).enumerate() {
            assert!(
                (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5,
                "{align}, line {n}: {b:?} under the setting, {a:?} without it"
            );
        }
        assert_ne!(
            block_line_edges(&plain, 0),
            block_line_edges(&set, 0),
            "{align}: the free paragraph is justified"
        );
    }
}

/// Task 452, claim E1 of the gate's hunt: a no-break space of a book
/// keeps its two words on one line. Before, the book reader made it a
/// plain space, and a line could end at "Mr.".
#[test]
fn a_no_break_space_of_a_book_keeps_its_two_words_on_one_line() {
    let sentence = "Then Mr.&#160;Holmes told Mrs.&#160;Etherege that Mr.&#160;Windibank \
                    had seen Dr.&#160;Watson and Mr.&#160;Hosmer Angel at no.&#160;31. ";
    let body = format!("<html><body><p>{}</p></body></html>", sentence.repeat(12));
    for width in [420.0, 500.0, 640.0, 900.0] {
        for justify in [false, true] {
            let cfg = ViewConfig {
                justify,
                ..ViewConfig::default()
            };
            let (doc, l) = lay_book_with("", &body, width, &cfg);
            let mut lines: Vec<(DocY, f32, String)> = Vec::new();
            let mut runs: Vec<&TextRun> = l.runs.iter().collect();
            runs.sort_by(|a, b| a.baseline.total_cmp(&b.baseline).then(a.x.total_cmp(&b.x)));
            for r in runs {
                let text = l.run_text(&doc, r);
                match lines.last_mut() {
                    Some(line) if (r.baseline - line.0).abs() < 1.0 => line.2.push_str(text),
                    _ => lines.push((r.baseline, r.x, text.to_string())),
                }
            }
            assert!(lines.len() > 6, "{width}: {} lines", lines.len());
            for (_, _, text) in &lines {
                let text = text.trim_matches(' ');
                let cut = ["Mr.", "Mrs.", "Dr.", "no."]
                    .iter()
                    .any(|title| text.ends_with(title));
                assert!(!cut, "{width}, justify {justify}: a line ends at {text:?}");
            }
        }
    }
}

/// The read of Task 452: in a justified line a run ends after each
/// space, of any kind. Paint shapes a run again at its natural width,
/// so a space that the line stretched must end its run for the next
/// word to be drawn where the line put it. Before, a thin, a hair, an
/// em or an ideographic space stayed inside a run, and its stretch was
/// drawn after the next plain space.
#[test]
fn a_justified_line_ends_a_run_after_each_kind_of_space() {
    use oryx::doc::model::space_separator;
    let space = |c: char| c == ' ' || space_separator(c);
    let sentence = "Flutter renders sixty frames a second\u{2009}/\u{2009}the process by which \
                    the screen changes\u{200a}/\u{200a}and each\u{2003}change\u{3000}counts, \
                    Mr.\u{a0}Holmes\u{202f}! ";
    let body = format!(
        "<html><body><p>\u{3000}\u{3000}{}</p></body></html>",
        sentence.repeat(8)
    );
    let justified = ViewConfig {
        justify: true,
        ..ViewConfig::default()
    };
    for width in [520.0, 700.0, 1000.0] {
        let (doc, l) = lay_book_with("", &body, width, &justified);
        assert!(l.runs.len() > 100, "{width}: {} runs", l.runs.len());
        for run in &l.runs {
            let text = l.run_text(&doc, run);
            let word = text.trim_end_matches(space);
            assert!(
                !word.contains(space),
                "{width}: the run {text:?} holds a space before its last word"
            );
        }
    }
}

#[test]
fn a_line_break_in_a_book_starts_a_new_line() {
    // Verse and addresses: each `<br>` starts a line at the margin,
    // whatever follows it. Before, plain text after a break stayed on
    // the line of the text before it.
    let l = lay_book(
        "",
        "<html><body><p>Roses are red,<br/>Violets are blue.<br/><i>Sugar is sweet,</i></p></body></html>",
        1000.0,
    );
    let margin = l.runs.iter().map(|r| r.x).fold(f32::MAX, f32::min);
    let mut starts: Vec<(DocY, f32)> = Vec::new();
    for r in &l.runs {
        match starts
            .iter_mut()
            .find(|(y, _)| (*y - r.baseline).abs() < DocY::from(0.5))
        {
            Some((_, x)) => *x = x.min(r.x),
            None => starts.push((r.baseline, r.x)),
        }
    }
    assert_eq!(starts.len(), 3, "three lines: {starts:?}");
    for (y, x) in &starts {
        assert!(
            (x - margin).abs() < 0.5,
            "the line at {y} starts at {x}, not at the margin {margin}"
        );
    }
}

#[test]
fn a_book_s_right_aligned_paragraph_ends_each_line_at_the_right() {
    // A dateline, a signature, the source under a quotation: each line
    // ends at the content's right edge, as under markdown's
    // `align="right"`. Before, the book read `right` as left.
    let reference = &lay("<p align=\"right\">x</p>", 1000.0).runs[0];
    let edge = reference.x + reference.width;
    let words: Vec<String> = (0..120).map(|i| format!("w{i}")).collect();
    let words = words.join(" ");
    let cases = [
        (
            "p.r { text-align: right }",
            format!("<p class=\"r\">{words}</p>"),
        ),
        ("", format!("<p align=\"right\">{words}</p>")),
        (
            "div.r { text-align: right }",
            format!("<div class=\"r\"><p>London, May 1889.</p><p>{words}</p></div>"),
        ),
    ];
    for (css, body) in cases {
        let l = lay_book(css, &format!("<html><body>{body}</body></html>"), 1000.0);
        let mut blocks: Vec<usize> = l.runs.iter().map(|r| r.block).collect();
        blocks.dedup();
        let mut checked = 0;
        for block in blocks {
            for (n, (_, right)) in line_spans_by_baseline(&l, block, cfg().body_size)
                .iter()
                .enumerate()
            {
                assert!(
                    (right - edge).abs() < 1.0,
                    "{css:?}, block {block}, line {n}: ends at {right}, not {edge}"
                );
                checked += 1;
            }
        }
        assert!(checked > 3, "{css:?}: {checked} lines");
    }
}

/// The read of Task 358: a book that places its lone image keeps the
/// image where the book put it; only a book that says nothing gets the
/// middle.
#[test]
fn a_lone_image_a_book_places_is_not_centered() {
    let middle = content_center(800.0);
    let l = lay_book(
        "",
        "<html><body><p><img src=\"small.png\"/></p></body></html>",
        800.0,
    );
    assert!(
        (image_center(&l) - middle).abs() < 0.5,
        "no word, the middle"
    );
    let placed = [
        (
            ".fig { text-align: left }",
            "<html><body><p class=\"fig\"><img src=\"small.png\"/></p></body></html>",
        ),
        (
            "p { text-align: left }",
            "<html><body><p><img src=\"small.png\"/></p></body></html>",
        ),
        (
            "",
            "<html><body><div align=\"left\"><p><img src=\"small.png\"/></p></div></body></html>",
        ),
    ];
    for (css, xhtml) in placed {
        let l = lay_book(css, xhtml, 800.0);
        assert!(
            image_center(&l) < middle - 100.0,
            "{css} {xhtml}: the image's middle at {} against the column's {middle}",
            image_center(&l)
        );
    }
}

/// The read of Task 358: the `align` of a tag in a heading or a table
/// cell is that picture's, and the next lone picture is centered.
#[test]
fn the_align_of_a_tag_elsewhere_does_not_place_the_next_lone_image() {
    let middle = content_center(800.0);
    for source in [
        "# Title <img src=\"small.png\" align=\"right\">\n\n![s](small.png)",
        "<h1><img src=\"small.png\" align=\"left\" width=\"20\"> Project</h1>\n\n![s](small.png)",
        "| <img src=\"small.png\" align=\"left\"> | b |\n|---|---|\n| c | d |\n\n![s](small.png)",
    ] {
        let (_, l) = lay_lone(source, 800.0, DirectionMode::Auto);
        let last = l.images.last().expect("the lone image");
        let center = last.x + last.width / 2.0;
        assert!(
            (center - middle).abs() < 0.5,
            "{source}: the lone image's middle at {center} against {middle}"
        );
    }
}

/// The read of Task 358: the title of an alert stays at the left when
/// the alert opens with a lone picture, or with a centered paragraph.
#[test]
fn an_alert_s_title_stays_at_the_left_above_a_centered_block() {
    let title_x = |l: &LayoutDoc| l.runs.first().expect("the title").x;
    let (_, text) = lay_lone("> [!NOTE]\n> words", 800.0, DirectionMode::Auto);
    let (_, image) = lay_lone("> [!NOTE]\n> ![s](small.png)", 800.0, DirectionMode::Auto);
    assert!(
        (title_x(&image) - title_x(&text)).abs() < 0.5,
        "the title above a lone image at {} against {}",
        title_x(&image),
        title_x(&text)
    );
    let (_, centered) = lay_lone(
        "> [!NOTE]\n> <p align=\"center\">words</p>",
        800.0,
        DirectionMode::Auto,
    );
    assert!(
        (title_x(&centered) - title_x(&text)).abs() < 0.5,
        "the title above a centered paragraph at {} against {}",
        title_x(&centered),
        title_x(&text)
    );
    let (_, l) = lay_lone("> [!NOTE]\n> ![s](small.png)", 800.0, DirectionMode::Auto);
    assert!(
        image_center(&l) > title_x(&text) + 150.0,
        "the image itself is still centered in the alert"
    );
}

/// The read of Task 358: a lone `<img>` tag with a word and no file
/// keeps the box the width of the column, as a markdown image does.
#[test]
fn an_unloadable_lone_image_tag_with_a_word_keeps_its_full_width_box() {
    let margin = lay("text", 800.0).runs[0].x;
    let right = 2.0 * content_center(800.0) - margin;
    let (_, l) = lay_lone(
        "<img src=\"missing.png\" align=\"center\">",
        800.0,
        DirectionMode::Auto,
    );
    let outer = l
        .rects
        .iter()
        .max_by(|a, b| a.width.total_cmp(&b.width))
        .expect("the placeholder box");
    assert!(
        (outer.x - margin).abs() < 0.5 && (outer.x + outer.width - right).abs() < 1.0,
        "the box from {} wide {}",
        outer.x,
        outer.width
    );
}

/// The read of Task 358: a picture alone in a definition stays with the
/// definition, as one in a list item stays with its marker.
#[test]
fn a_lone_image_in_a_definition_is_not_centered() {
    let middle = content_center(800.0);
    for source in [
        "Term\n: ![s](small.png)",
        "<dl><dt><img src=\"small.png\"></dt><dd>words</dd></dl>",
    ] {
        let (_, l) = lay_lone(source, 800.0, DirectionMode::Auto);
        assert!(
            image_center(&l) < middle - 100.0,
            "{source}: the image's middle at {}",
            image_center(&l)
        );
    }
}

/// The user's ask of 10/11/2026: two footnote references that touch are
/// drawn apart, a raised comma between them.
#[test]
fn footnote_references_that_touch_are_drawn_apart() {
    let (doc, l) = lay2("word[^a][^b]\n\n[^a]: one\n\n[^b]: two", 800.0);
    let run_of = |link: &str| {
        l.runs
            .iter()
            .find(|r| l.run_link(&doc, r) == Some(link))
            .unwrap_or_else(|| panic!("no run for {link}"))
    };
    let (first, second) = (run_of("footnote:a"), run_of("footnote:b"));
    let comma = l
        .runs
        .iter()
        .find(|r| l.run_text(&doc, r) == ",")
        .expect("the comma between them");
    assert!(
        second.x >= first.x + first.width + comma.width - 0.5 && comma.width > 1.0,
        "the second number at {} after the first's end {} and a comma {} wide",
        second.x,
        first.x + first.width,
        comma.width
    );
    assert!(
        (comma.size - first.size).abs() < 0.1 && (comma.baseline - first.baseline).abs() < 0.1,
        "the comma is raised and sized as the numbers"
    );
}

/// A line of megabytes in a code file: the window's pass shapes it a
/// chunk at a step, slices end inside it, and the layout is the one
/// made in one go, which shapes the line at once.
#[test]
fn a_very_long_line_is_placed_a_chunk_at_a_step() {
    let long: String = (0..90_000).map(|i| format!("\"key{i}\": {i}, ")).collect();
    let dir = std::env::temp_dir().join("oryx-long-line");
    std::fs::create_dir_all(&dir).unwrap();
    let mut fonts = fonts();
    for (name, text) in [
        (
            "among.json",
            format!("{{\n  \"a\": 1,\n{long}\n  \"z\": 2\n}}\n"),
        ),
        ("alone.json", long.clone()),
    ] {
        let path = dir.join(name);
        std::fs::write(&path, &text).unwrap();
        let doc = load::open(&path, None).unwrap().document;
        let full = lay_doc(&doc, 1000.0, &mut fonts);
        // A bound that keeps every line, then the window's own.
        for (retain, view_h) in [(false, 1.0e9), (true, 600.0)] {
            let mut media = MediaCache::offline(PathBuf::from("."));
            let (mut out, mut pass) = layout_begin(&doc, &cfg(), 1000.0);
            pass.retain_around(0.0, view_h);
            let mut slices = 0;
            let mut seen_before_the_end = false;
            loop {
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(16);
                let done = layout_more(
                    &doc,
                    &theme(),
                    &mut fonts,
                    &mut media,
                    &cfg(),
                    &mut out,
                    &mut pass,
                    Some(deadline),
                );
                slices += 1;
                if done {
                    break;
                }
                // The line is over a megabyte: its first rows are there
                // and the placed height grows while the rest is shaped.
                seen_before_the_end |= !out.runs.is_empty() && out.height > 600.0;
            }
            let what = format!("{name} retain {retain}");
            assert!(slices > 8, "{what}: {slices} slices");
            assert!(seen_before_the_end, "{what}: no row before the end");
            assert_eq!(out.height.to_bits(), full.height.to_bits(), "{what}");
            let lines = text.lines().count();
            for line in 0..=lines {
                assert_eq!(
                    out.approx_top(0, line).map(DocY::to_bits),
                    full.approx_top(0, line).map(DocY::to_bits),
                    "{what} line {line}"
                );
            }
            if !retain {
                assert_eq!(out.runs.len(), full.runs.len(), "{what}");
                assert!(out.runs == full.runs, "{what}: the runs differ");
            }
        }
    }
}

/// A long code file whose lines are measured past the kept ones: the
/// plain ASCII lines are counted without shaping, and each line stands
/// where a full shaping of the file puts it, to the bit. The file mixes
/// what the count takes with what it leaves to the shaper.
#[test]
fn a_long_code_file_counted_stands_where_the_shaped_one_does() {
    let mut text = String::new();
    for i in 0..4500 {
        match i % 11 {
            0 => text.push_str(&format!(
                "let value_{i} = \"{}\";\n",
                "word ".repeat(i % 40)
            )),
            1 => text.push_str(&format!("\tindented(with, a, tab, {i});\n")),
            2 => text.push_str(&format!(
                "// caf\u{e9} {i} {}\n",
                "\u{e9}t\u{e9} ".repeat(i % 30)
            )),
            3 => text.push('\n'),
            4 => text.push_str(&format!(
                "{}/{}-{}\n",
                "a".repeat(i % 200),
                "b".repeat(90),
                i
            )),
            5 => text.push_str(&format!("x{}   \n", " y".repeat(i % 60))),
            _ => text.push_str(&format!("fn f{i}() {{ call({i}, {}); }}\n", i * 7)),
        }
    }
    let dir = std::env::temp_dir().join("oryx-counted-file");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("counted.rs");
    std::fs::write(&path, &text).unwrap();
    let doc = load::open(&path, None).unwrap().document;
    let mut fonts = fonts();
    for width in [1000.0, 520.0] {
        let full = lay_doc(&doc, width, &mut fonts);
        let lines = text.lines().count();
        let far = full.approx_top(0, lines - 40).unwrap();
        for scroll in [0.0, far] {
            let counted = windowed_doc(&doc, width, &mut fonts, scroll, 600.0);
            assert_eq!(
                counted.height.to_bits(),
                full.height.to_bits(),
                "width {width}"
            );
            for line in 0..=lines {
                assert_eq!(
                    counted.approx_top(0, line).map(DocY::to_bits),
                    full.approx_top(0, line).map(DocY::to_bits),
                    "width {width} scroll {scroll} line {line}"
                );
            }
        }
    }
}

/// The same in a code font with programming ligatures, where this
/// machine has the static file of Lilex. The lines have the pairs of
/// marks the font joins, in rows narrow enough to wrap at them. That
/// such a face is counted is the engine's test
/// `a_long_block_in_a_face_with_ligatures_is_counted`.
#[test]
fn a_long_code_file_in_a_face_with_ligatures_stands_where_the_shaped_one_does() {
    let mut fonts = fonts();
    let lilex = {
        let db = fonts.font_system.db();
        db.faces()
            .find(|face| {
                face.families.iter().any(|(name, _)| name == "Lilex")
                    && face.weight == cosmic_text::Weight::NORMAL
                    && face.style == cosmic_text::Style::Normal
            })
            .is_some_and(|face| {
                db.with_face_data(face.id, |data, index| {
                    ttf_parser::Face::parse(data, index).is_ok_and(|face| !face.is_variable())
                })
                .unwrap_or(false)
            })
    };
    if !lilex {
        eprintln!("no static Lilex on this machine: the count of its lines is not tested");
        return;
    }
    let mut text = String::new();
    for i in 0..2600 {
        match i % 9 {
            0 => text.push_str(&format!(
                "if a{i} != b && c >= d || e <= f {{ g -> h; i => j; k ..= l; m :: n }}\n"
            )),
            1 => text.push_str(&format!(
                "#EXTINF:-1 tvg-id=\"\" tvg-name=\"FR - A long name ({i})\" tvg-logo=\"https://example.org/t/p/w600/{}.jpg\" group-title=\"SRS | FRENCH\",FR - A long name S01 E{i}\n",
                "abcdefghij".repeat(i % 5)
            )),
            2 => text.push_str(&format!(
                "http://example.org:80/series/F745914C9554/{i}/888852.mkv\n"
            )),
            3 => text.push('\n'),
            4 => text.push_str(&format!("{}\n", "!=|>->==::<>".repeat(i % 7 + 1))),
            5 => text.push_str(&format!("x{}   \n", " ->".repeat(i % 20))),
            6 => text.push_str(&format!("// caf\u{e9} {i} <!-- www 0xFF 10:30 -->\n")),
            _ => text.push_str(&format!("fn f{i}() {{ call({i}, {}); }}\n", i * 7)),
        }
    }
    let dir = std::env::temp_dir().join("oryx-counted-file");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("joined.rs");
    std::fs::write(&path, &text).unwrap();
    let doc = load::open(&path, None).unwrap().document;
    let cfg = ViewConfig {
        code_family: "Lilex".to_string(),
        ..ViewConfig::default()
    };
    let mut media = MediaCache::offline(PathBuf::from("."));
    let lines = text.lines().count();
    for width in [520.0, 300.0] {
        let full = layout(&doc, &theme(), &mut fonts, &mut media, &cfg, width);
        let far = full.approx_top(0, lines - 40).unwrap();
        for scroll in [0.0, far] {
            let (mut counted, mut pass) = layout_begin(&doc, &cfg, width);
            pass.retain_around(scroll, 600.0);
            layout_more(
                &doc,
                &theme(),
                &mut fonts,
                &mut media,
                &cfg,
                &mut counted,
                &mut pass,
                None,
            );
            assert_eq!(
                counted.height.to_bits(),
                full.height.to_bits(),
                "width {width}"
            );
            for line in 0..=lines {
                assert_eq!(
                    counted.approx_top(0, line).map(DocY::to_bits),
                    full.approx_top(0, line).map(DocY::to_bits),
                    "width {width} scroll {scroll} line {line}"
                );
            }
        }
    }
}

/// In a code file the lit occurrences are searched in the lines the
/// layout holds, the only ones a rectangle is built for: at any scroll
/// the rectangles are those the matches of the whole file give.
#[test]
fn the_occurrences_of_the_held_lines_draw_what_the_whole_file_draws() {
    use oryx::ui::occurrences::{self, Match};
    use oryx::ui::selection::{self, ModelPos, Selection};
    let mut text = String::new();
    for i in 0..3000 {
        match i % 7 {
            0 => text.push_str(&format!("let count = recount({i}) + count;\n")),
            3 => text.push_str(&format!(
                "// {} count\n",
                "a long comment that wraps ".repeat(8)
            )),
            5 => text.push('\n'),
            _ => text.push_str(&format!("value_{i} = count_all[{i}];\n")),
        }
    }
    let path = std::env::temp_dir().join(format!("oryx-held-lines-{}.rs", std::process::id()));
    std::fs::write(&path, &text).unwrap();
    let doc = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let viewport = 600.0;
    let clicked = Selection {
        start: ModelPos {
            block: 0,
            span: 1400,
            byte: 4,
        },
        end: ModelPos {
            block: 0,
            span: 1400,
            byte: 9,
        },
    };
    assert_eq!(selection::plain_text(&clicked, &doc), "count");
    let mut seen = 0;
    for matched in [Match::Word, Match::Text] {
        let mut found = occurrences::find(&doc, clicked, matched).expect("a set");
        let all = found.all_matches(&doc);
        for scroll in [0.0, 4_000.0, 31_000.0, 45_000.0, 1.0e7] {
            let lay = windowed(&doc, 500.0, scroll, viewport);
            let mut fonts = fonts();
            let (lo, hi) = (
                scroll - DocY::from(2.0 * viewport),
                scroll + DocY::from(3.0 * viewport),
            );
            let rects = |fonts: &mut FontStore, matches: &[Selection]| -> Vec<_> {
                selection::window_rects(&lay, &doc, fonts, matches, lo, hi)
                    .into_iter()
                    .map(|(_, rect)| rect)
                    .collect()
            };
            found.search_held(&doc, selection::held_parts(&lay, &doc));
            assert!(
                found.matches.len() < all.len() / 4,
                "{} of {} matches kept at {scroll}",
                found.matches.len(),
                all.len()
            );
            let held = rects(&mut fonts, &found.matches);
            assert_eq!(held, rects(&mut fonts, &all), "{matched:?} at {scroll}");
            seen += held.len();
        }
    }
    assert!(seen > 50, "{seen} rectangles compared");
}

/// A text file with a line of fifteen pieces between two ordinary
/// lines, the view in the middle of the long line. The layout holds
/// the pieces around the view, not the line. The top of the view is a
/// place inside the line, and the table answers for it by piece. The
/// occurrences searched in the held part draw what the whole file's
/// draw. A key typed there, a line break and its removal splice the
/// layout as a fresh pass lays out the same pieces.
#[test]
fn a_long_line_is_held_by_its_pieces_around_the_view() {
    use oryx::paint::scroll;
    use oryx::ui::occurrences::{self, Match};
    use oryx::ui::selection::{self, ModelPos, Selection};
    let long: String = (0..7_000).map(|i| format!("\"key{i}\": {i}, ")).collect();
    assert!(long.len() > 14 * highlight::LONG_LINE);
    let base = format!("first\n{long}\nlast line\n");
    let path = std::env::temp_dir().join(format!("oryx-pieces-{}.txt", std::process::id()));
    std::fs::write(&path, &base).unwrap();
    let mut doc = load::open(&path, None).unwrap().document;
    let mut reference = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let kind = load::FileKind::Text;
    let (width, viewport) = (500.0, 400.0);
    let height = windowed(&doc, width, 0.0, viewport).height;
    let scroll = (height / 2.0).round();
    let mut lay = windowed(&doc, width, scroll, viewport);
    lay.records_consistent().unwrap();

    let held = selection::held_parts(&lay, &doc);
    assert_eq!(held.len(), 1, "the long line alone is around the view");
    let (line, from, to) = held[0];
    assert_eq!(line, 1);
    assert!(
        from > highlight::LONG_LINE
            && to < long.len() - highlight::LONG_LINE
            && to - from < long.len() / 2,
        "the pieces around the view are held: {from}..{to} of {}",
        long.len()
    );

    // The top of the view is a place inside the line.
    let line_start = "first\n".len();
    let top = scroll::top_offset(&lay, &doc, scroll);
    assert!(top > line_start + from && top < line_start + to, "{top}");
    let piece_top = scroll::offset_top(&lay, &doc, top).unwrap();
    assert!(piece_top <= scroll + 1.0 && piece_top > scroll - DocY::from(20.0 * viewport));
    assert_eq!(scroll::top_offset(&lay, &doc, piece_top), top);
    let span = scroll::offset_span(&lay, &doc, top + 10).unwrap();
    assert_eq!(span.start, piece_top);
    assert!(span.end > scroll);
    assert_eq!(
        scroll::offset_top(&lay, &doc, line_start),
        lay.approx_top(0, 1)
    );
    // A run of that piece stands where the table says the piece does.
    let first_run = lay
        .runs
        .iter()
        .find(|run| matches!(run.text, oryx::layout::TextRef::Model { start, .. } if start as usize == top - line_start))
        .expect("the piece's first run is held");
    assert_eq!(first_run.y, piece_top);

    // The occurrences of the held part.
    let key = from + long[from..].find("key").unwrap();
    let at = |byte| ModelPos {
        block: 0,
        span: 1,
        byte,
    };
    for matched in [Match::Text, Match::Word] {
        let sel = match matched {
            Match::Text => Selection {
                start: at(key),
                end: at(key + 3),
            },
            // The number after the colon, a whole word.
            Match::Word => {
                let colon = key + long[key..].find(": ").unwrap() + 2;
                let comma = colon + long[colon..].find(',').unwrap();
                Selection {
                    start: at(colon),
                    end: at(comma),
                }
            }
        };
        let mut found = occurrences::find(&doc, sel, matched).expect("a set");
        let all = found.all_matches(&doc);
        found.search_held(&doc, held.clone());
        assert!(found.matches.len() < all.len().max(2) / 2 || all.len() < 4);
        let mut fonts = fonts();
        let (lo, hi) = (
            scroll - DocY::from(2.0 * viewport),
            scroll + DocY::from(3.0 * viewport),
        );
        let rects = |fonts: &mut FontStore, matches: &[Selection]| -> Vec<_> {
            selection::window_rects(&lay, &doc, fonts, matches, lo, hi)
                .into_iter()
                .map(|(_, rect)| rect)
                .collect()
        };
        let drawn = rects(&mut fonts, &found.matches);
        if matched == Match::Text {
            assert!(drawn.len() > 20, "{} rectangles", drawn.len());
        }
        assert_eq!(drawn, rects(&mut fonts, &all), "{matched:?}");
    }

    // A key in the held part, a line break there, and its removal.
    let place = line_start + key;
    let steps: &[(usize, usize, &str)] = &[
        (place, place, "x"),
        (place + 40, place + 40, "\n"),
        (place + 40, place + 41, ""),
        (place, place + 1, ""),
    ];
    for &(start, end, text) in steps {
        fast_keystroke(
            &mut doc,
            &mut reference,
            kind,
            &mut lay,
            start..end,
            text,
            scroll,
            viewport,
        );
        lay.records_consistent().unwrap();
        let fresh = windowed_as(&reference, Some(&lay), width, scroll, viewport);
        assert_same_layout(&lay, &doc, &fresh, &reference);
    }
    assert_eq!(&*doc.source, base.as_str());
}

/// A text file with a line of fifteen pieces between two ordinary
/// lines, and a layout whose window is at the top of the file: it holds
/// no row of a place far down the long line. The block table answers
/// for such a place with the top of its piece, which is rows above the
/// place's own row. With the distance `row_in_piece` reads on the piece
/// laid out alone, the answer is the row that a layout around the place
/// draws. A character of two bytes in each word puts some pieces' ends
/// beside one.
#[test]
fn a_landing_inside_a_long_line_is_on_its_row() {
    use oryx::edit::caret;
    use oryx::paint::{preview, scroll};
    let long: String = (0..7_000)
        .map(|i| format!("\"cl\u{e9}{i}\": {i}, "))
        .collect();
    assert!(long.len() > 14 * highlight::LONG_LINE);
    let base = format!("first\n{long}\nlast line\n");
    let path = std::env::temp_dir().join(format!("oryx-piece-row-{}.txt", std::process::id()));
    std::fs::write(&path, &base).unwrap();
    let doc = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let (width, viewport) = (500.0, 400.0);
    let far = windowed(&doc, width, 0.0, viewport);
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let row_h = metrics::LINE_HEIGHT * oryx::layout::line_face(&doc, &cfg()).1;
    let line = "first\n".len();
    let mut inside_of = |at: usize| {
        preview::row_in_piece(
            &doc,
            &far,
            &theme(),
            &mut fonts,
            &mut media,
            &cfg(),
            width,
            at,
        )
    };
    let places = [
        line,
        line + 300,
        line + 20_000,
        line + long.len() / 2,
        line + long.len() / 2 + 3_001,
        line + long.len() - 3,
        line + long.len(),
    ];
    let mut deep = 0;
    for at in places {
        let table = scroll::table_row_top(&far, &doc, 0, at).unwrap();
        let inside = inside_of(at).expect("a place in a long line");
        let near = windowed(&doc, width, table + inside, viewport);
        let drawn = caret::row_top(&near, &doc, at).expect("the row is held around its landing");
        assert!(
            (table + inside - drawn).abs() < 0.01,
            "at {at}: the piece at {table}, the row {inside} under it, drawn at {drawn}"
        );
        // The window at the top holds the first piece, and draws its
        // rows where the other layout does.
        match caret::row_top(&far, &doc, at) {
            Some(held) => assert_eq!(held, drawn, "at {at}"),
            None if drawn - table > DocY::from(5.0 * row_h) => deep += 1,
            None => {}
        }
    }
    assert!(deep >= 3, "the table alone is rows above {deep} places");
    // An ordinary line has no piece.
    assert_eq!(inside_of(2), None);
    assert_eq!(inside_of(base.len() - 4), None);
}

/// A view far down a long line, kept across a new width after a paste
/// near the line's start. The edit cut again the pieces it touched, so
/// the pieces of the layout before the new width are not those the new
/// pass cuts: the place is kept by its byte, not by its piece.
#[test]
fn a_view_in_a_long_line_is_kept_across_a_new_width_after_an_edit() {
    use oryx::paint::scroll::TopPlace;
    let long: String = (0..30_000).map(|i| format!("word{i} ")).collect();
    let base = format!("first\n{long}\nlast\n");
    let path = std::env::temp_dir().join(format!("oryx-kept-{}.txt", std::process::id()));
    std::fs::write(&path, &base).unwrap();
    let mut doc = load::open(&path, None).unwrap().document;
    let mut reference = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let (viewport, line_start) = (400.0, "first\n".len());
    let mut lay = windowed(&doc, 500.0, 0.0, viewport);
    let at = line_start + 3_000;
    fast_keystroke(
        &mut doc,
        &mut reference,
        load::FileKind::Text,
        &mut lay,
        at..at,
        &"paste ".repeat(700),
        0.0,
        viewport,
    );
    // The byte of the first row at or under the top edge.
    let top_byte = |lay: &LayoutDoc, scroll: DocY| -> usize {
        lay.runs
            .iter()
            .filter(|run| run.y >= scroll && run.span == 1)
            .find_map(|run| match run.text {
                oryx::layout::TextRef::Model { start, .. } => Some(start as usize),
                _ => None,
            })
            .expect("a row of the long line under the top edge")
    };
    for share in [0.25, 0.5, 0.75] {
        let scroll = (lay.height * share).round();
        let mut media = MediaCache::offline(PathBuf::from("."));
        window_to(
            &doc,
            &theme(),
            &mut fonts(),
            &mut media,
            &cfg(),
            &mut lay,
            None,
            scroll,
            viewport,
            true,
        );
        let place = TopPlace::of(&lay, &doc, scroll).expect("a place in the long line");
        let before = top_byte(&lay, scroll);
        let wider = windowed(&reference, 540.0, 0.0, viewport);
        let kept = place
            .scroll(&wider, &reference)
            .expect("the line is placed");
        let wider = windowed(&reference, 540.0, kept, viewport);
        let after = top_byte(&wider, kept);
        assert!(
            before.abs_diff(after) < 200,
            "at {share}: byte {before} at the top, then {after}"
        );
    }
}

/// A file of one very long line, stopped while the line is placed a
/// chunk at a step: the layout holds the start of the line, and the
/// occurrences searched in that start draw what the whole line's draw.
/// The same start is not searched twice.
#[test]
fn the_occurrences_of_a_long_line_in_chunks_are_those_of_its_held_start() {
    use oryx::ui::occurrences::{self, Match};
    use oryx::ui::selection::{self, ModelPos, Selection};
    let line: String = (0..40_000)
        .map(|i| format!("count recount{i} aa aaa "))
        .collect();
    let path = std::env::temp_dir().join(format!("oryx-held-start-{}.txt", std::process::id()));
    std::fs::write(&path, &line).unwrap();
    let doc = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let mut fonts = fonts();
    let mut media = MediaCache::offline(PathBuf::from("."));
    let (mut lay, mut pass) = layout_begin(&doc, &cfg(), 500.0);
    pass.retain_around(0.0, 600.0);
    for _ in 0..6 {
        assert!(!layout_step(
            &doc,
            &theme(),
            &mut fonts,
            &mut media,
            &cfg(),
            &mut lay,
            &mut pass
        ));
    }
    lay.index_more();
    let held = selection::held_parts(&lay, &doc);
    assert_eq!(held.len(), 1, "one line");
    assert!(
        held[0].1 == 0 && held[0].2 > 1000 && held[0].2 < line.len() / 4,
        "the start of the line is held: {} of {}",
        held[0].2,
        line.len()
    );
    let at = |byte| ModelPos {
        block: 0,
        span: 0,
        byte,
    };
    for (matched, sel) in [
        (Match::Word, 0..5),
        (Match::Text, 0..5),
        (Match::Text, 6..8),
        (
            Match::Text,
            line.find(" aa ").unwrap() + 1..line.find(" aa ").unwrap() + 3,
        ),
    ] {
        let sel = Selection {
            start: at(sel.start),
            end: at(sel.end),
        };
        let mut found = occurrences::find(&doc, sel, matched).expect("a set");
        let all = found.all_matches(&doc);
        found.search_held(&doc, held.clone());
        assert!(
            !found.matches.is_empty() && found.matches.len() < all.len() / 4,
            "{} of {} matches kept",
            found.matches.len(),
            all.len()
        );
        assert!(
            all.starts_with(&found.matches),
            "the matches of the start are the first of the line's"
        );
        let rects = |fonts: &mut FontStore, matches: &[Selection]| -> Vec<_> {
            selection::window_rects(&lay, &doc, fonts, matches, -1200.0, 1800.0)
                .into_iter()
                .map(|(_, rect)| rect)
                .collect()
        };
        let held_rects = rects(&mut fonts, &found.matches);
        assert!(!held_rects.is_empty());
        assert_eq!(held_rects, rects(&mut fonts, &all), "{matched:?} {sel:?}");
        let kept = found.matches.as_ptr();
        found.search_held(&doc, held.clone());
        assert_eq!(
            found.matches.as_ptr(),
            kept,
            "the same start is not searched again"
        );
    }
}

#[test]
fn a_dash_between_two_spaces_of_a_justified_right_to_left_line_is_drawn_in_place() {
    // The dash and the space after it are one run, read right to left
    // as its line reads it: the dash at the right end of the run's box,
    // the stretched space at its left. Read alone, the run has no
    // letter and the dash is drawn at the left end, against the next
    // word. The same with a thin space, which a justified line widens
    // too.
    let mut fonts = fonts();
    for space in [" ", "\u{2009}"] {
        let sentence = format!(
            "هذا نص عربي{space}—{space}طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور "
        );
        let src = format!("{}\n", sentence.repeat(3));
        let (doc, l) = lay_justified(&src, 700.0);
        let dashes: Vec<&TextRun> = l
            .runs
            .iter()
            .filter(|r| l.run_text(&doc, r).contains('—'))
            .collect();
        assert_eq!(dashes.len(), 3, "with the space {space:?}");
        for run in dashes {
            let text = l.run_text(&doc, run);
            assert_eq!(text, format!("—{space}"), "the dash with its space");
            let read = read_run(&l, &doc, &mut fonts, run);
            let dash = read
                .glyphs
                .iter()
                .find(|g| g.start == 0)
                .expect("the glyph of the dash");
            let right = read.anchor(run.width) + dash.x + dash.w;
            assert!(
                (right - run.width).abs() < 0.01,
                "with the space {space:?}: the dash ends at {right} in a box of {}",
                run.width
            );
        }
    }
}

#[test]
fn a_run_has_the_direction_its_line_gave_it() {
    // A digit alone among Arabic words is a run read left to right, in
    // a paragraph read right to left. A code span is drawn as written
    // and read alone.
    use oryx::style::fonts::Reading;
    let (doc, l) = lay2("هذا 5 نص `a(b)` هنا\n\nplain words\n", 700.0);
    let reading = |part: &str| {
        let run = find_containing(&l, &doc, part);
        (run.reading, run.line_rtl)
    };
    assert_eq!(reading("هذا"), (Reading::RightToLeft, true));
    assert_eq!(reading("5"), (Reading::LeftToRight, true));
    assert_eq!(reading("نص"), (Reading::RightToLeft, true));
    assert_eq!(reading("a(b)"), (Reading::Alone, true));
    assert_eq!(reading("plain"), (Reading::LeftToRight, false));
}

/// A run as a reader shapes it: its text in its face, by its reading,
/// with the letters of its word that are in the runs beside it.
fn read_run(
    l: &LayoutDoc,
    doc: &Document,
    fonts: &mut FontStore,
    run: &TextRun,
) -> oryx::style::fonts::Shaped {
    let (word, own) = l.run_word(doc, run);
    oryx::style::fonts::shape_part(
        fonts,
        &word,
        own,
        l.run_family(run),
        run.size,
        run.weight,
        run.italic,
        run.reading,
    )
}

/// A justified paragraph of three sentences, each with `mark` between
/// two spaces among its Arabic words, and the runs that hold the mark.
fn runs_of_a_mark(mark: &str) -> (Document, LayoutDoc, Vec<usize>) {
    let sentence =
        format!("هذا نص عربي {mark} طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور ");
    let (doc, l) = lay_justified(&format!("{}\n", sentence.repeat(3)), 700.0);
    let held: Vec<usize> = (0..l.runs.len())
        .filter(|&i| l.run_text(&doc, &l.runs[i]).contains(mark))
        .collect();
    assert_eq!(held.len(), 3, "a run for each {mark:?}");
    (doc, l, held)
}

#[test]
fn a_bracket_alone_in_a_right_to_left_line_is_the_glyph_of_its_line() {
    // A bracket or a guillemet between two spaces has no letter. Its
    // line reads it right to left and mirrors it, and a reader of its
    // run draws the same glyph.
    let mut fonts = fonts();
    for mark in ["(", ")", "«", "»"] {
        let (doc, l, held) = runs_of_a_mark(mark);
        for index in held {
            let run = &l.runs[index];
            let text = l.run_text(&doc, run);
            let glyph_of = |shaped: &oryx::style::fonts::Shaped, text: &str| {
                let at = text.find(mark).expect("the mark");
                shaped
                    .glyphs
                    .iter()
                    .find(|g| g.start == at)
                    .expect("the glyph of the mark")
                    .glyph_id
            };
            let read = read_run(&l, &doc, &mut fonts, run);
            // The line as its paragraph shapes it: the mark among the
            // words, in the run's face.
            let line = format!("نص {mark} طويل");
            let in_line = oryx::style::fonts::shape(
                &mut fonts,
                &line,
                l.run_family(run),
                run.size,
                run.weight,
                run.italic,
                oryx::style::fonts::Reading::Alone,
            );
            assert_eq!(
                glyph_of(&read, text),
                glyph_of(&in_line, &line),
                "the glyph of {mark:?} in the run {text:?}"
            );
        }
    }
}

#[test]
fn two_marks_alone_in_a_right_to_left_line_are_in_the_order_of_the_line() {
    // The first mark is at the right, as its line puts it.
    let mut fonts = fonts();
    let (doc, l, held) = runs_of_a_mark("?!");
    for index in held {
        let run = &l.runs[index];
        let text = l.run_text(&doc, run);
        let read = read_run(&l, &doc, &mut fonts, run);
        let x_of = |mark: char| {
            let at = text.find(mark).expect("the mark");
            read.glyphs
                .iter()
                .find(|g| g.start == at)
                .expect("the glyph of the mark")
                .x
        };
        assert!(
            x_of('?') > x_of('!'),
            "the run {text:?}: ? at {}, ! at {}",
            x_of('?'),
            x_of('!')
        );
    }
}

#[test]
fn a_mark_after_a_bold_right_to_left_word_is_at_its_left() {
    // The comma is written after the bold word, so a line read right to
    // left has it at the word's left. Each run of these lines reads
    // right to left: from the right, they are in the order of the text.
    for (src, text) in [
        ("זה **חשוב**, מאוד.\n", "זה חשוב, מאוד."),
        ("هذا **مهم**، جدا.\n", "هذا مهم، جدا."),
    ] {
        let (doc, l) = lay2(src, 700.0);
        let mut runs: Vec<&TextRun> = l.runs.iter().collect();
        runs.sort_by(|a, b| b.x.total_cmp(&a.x));
        let texts: Vec<&str> = runs.iter().map(|r| l.run_text(&doc, r)).collect();
        assert_eq!(texts.concat(), text, "from the right: {texts:?}");
        assert!(overlapping_runs(&l, &doc).is_empty(), "{texts:?}");
    }
}

#[test]
fn a_space_that_no_line_can_break_is_drawn_before_another_style() {
    // The shaper gives the styles of a right-to-left word in the wrong
    // order, and the last glyph of the line can be a space from inside
    // its text. It was dropped as a blank that ends the line, and the
    // two words touched. A blank that does end the text is dropped.
    let mut fonts = fonts();
    for (src, want) in [
        ("שלום&nbsp;**עולם**\n", "שלום\u{a0}עולם"),
        ("שלום&nbsp;&nbsp;**עולם**\n", "שלום\u{a0}\u{a0}עולם"),
        ("שלום **!**\n", "שלום !"),
        ("שלום&nbsp;`קוד`\n", "שלום\u{a0}קוד"),
        ("שלום&nbsp;مرحبا\n", "שלום\u{a0}مرحبا"),
        ("~~שלום&nbsp;**עולם**~~\n", "שלום\u{a0}עולם"),
        ("&nbsp;**עולם**\n", "\u{a0}עולם"),
        ("hello **שלום**&nbsp;עולם\n", "hello שלום\u{a0}עולם"),
        ("hello **שלום** !עולם\n", "hello שלום !עולם"),
        ("שלום&nbsp;**עולם**&nbsp;\n", "שלום\u{a0}עולם"),
        ("**שלום**&nbsp;\n", "שלום"),
        ("hello&nbsp;\n", "hello"),
    ] {
        let doc = markdown::parse(src);
        for justify in [false, true] {
            let c = ViewConfig { justify, ..cfg() };
            let mut media = MediaCache::offline(PathBuf::from("."));
            let l = layout(&doc, &theme(), &mut fonts, &mut media, &c, 700.0);
            let mut runs: Vec<&TextRun> = l.runs.iter().collect();
            runs.sort_by_key(|run| match run.text {
                TextRef::Model { start, .. } => (run.span, start),
                TextRef::Side { start, .. } => (usize::MAX, start),
            });
            let text: String = runs.iter().map(|run| l.run_text(&doc, run)).collect();
            assert_eq!(text, want, "the text of {src:?}, justified {justify}");
            // The runs tile their line: each starts where one ends.
            let mut boxes: Vec<(f32, f32)> = l.runs.iter().map(|run| (run.x, run.width)).collect();
            boxes.sort_by(|a, b| a.0.total_cmp(&b.0));
            for pair in boxes.windows(2) {
                let gap = pair[1].0 - (pair[0].0 + pair[0].1);
                assert!(gap.abs() < 0.01, "a gap of {gap} in {src:?}: {boxes:?}");
            }
        }
    }
    // A formula is a piece of its line, as a word of another style is.
    let (doc, l) = lay2("נניח&nbsp;$x$\n", 700.0);
    let word = run_with(&l, &doc, "נניח");
    assert_eq!(l.run_text(&doc, word), "נניח\u{a0}");
    let formula = formula_boxes(&l)[0];
    assert!(
        (word.x - formula.1).abs() < 0.5,
        "the space is between the formula, which ends at {}, and the word, from {}",
        formula.1,
        word.x
    );
}

#[test]
fn inline_code_beside_a_latin_word_on_a_right_to_left_line_is_one_run() {
    // The period of the code has no direction of its own and takes the
    // line's, where the word before the code shares the direction of
    // the code's letters. The code is one run all the same, drawn as
    // written after the word.
    let (doc, l) = lay2("הקלד npm `install .` כדי\n", 700.0);
    let code: Vec<&TextRun> = l
        .runs
        .iter()
        .filter(|r| l.run_family(r) == CODE_FAMILY)
        .collect();
    let texts: Vec<&str> = code.iter().map(|r| l.run_text(&doc, r)).collect();
    assert_eq!(texts, vec!["install ."]);
    let word = find_containing(&l, &doc, "npm");
    assert!(
        word.x + word.width <= code[0].x + 0.01,
        "the word ends at {}, the code starts at {}",
        word.x + word.width,
        code[0].x
    );
    assert!(overlapping_runs(&l, &doc).is_empty());
}

#[test]
fn a_text_after_a_tab_is_drawn_where_its_line_put_it() {
    // A reader shapes a run alone and counts the tab stops from the
    // run's start, where the line counted them from its own. A run ends
    // after each tab, so no text follows a tab in its run, and any
    // other run is as wide alone as in its line.
    let mut fonts = fonts();
    let code = "```c\nstruct s {\n\tint\t\tbar;\n\tchar\t*name;\n};\n#define FOO\t1\nint x;\t/* note */\nx = 1; /* a\tb */\ns = \"a\tb\";\nint\tfoo(void);\n```\n";
    let page = "one **two** three\tfour five\n\nsix seven\teight **nine**\n";
    for src in [code, page] {
        let mut doc = markdown::parse(src);
        highlight_all(&mut doc);
        let l = lay_doc(&doc, 800.0, &mut fonts);
        let mut tabs = 0;
        for run in &l.runs {
            let text = l.run_text(&doc, run);
            if let Some(at) = text.find('\t') {
                tabs += 1;
                assert_eq!(at + 1, text.len(), "a tab ends its run: {text:?}");
                continue;
            }
            let read = read_run(&l, &doc, &mut fonts, run);
            assert!(
                (read.width - run.width).abs() < 0.01,
                "{text:?} is {} wide alone and {} in its line",
                read.width,
                run.width
            );
        }
        assert!(tabs > 0, "the text has tabs");
    }
}

#[test]
fn a_glyph_of_two_spans_gives_each_run_the_letters_of_its_span() {
    // The shaper makes one glyph of letters of two spans: a ligature
    // where the face does not change (a link, an underline, a strike),
    // and a letter with its mark across any two spans. A run holds the
    // bytes of its own span alone, so a reader can take its text, and
    // the glyph's width is shared between the runs.
    let mut fonts = fonts();
    for (src, want) in [
        ("see if[first](u)\n", "see iffirst"),
        ("<u>f</u>irst\n", "first"),
        ("~~f~~irst\n", "first"),
        ("f[i](u)\n", "fi"),
        ("of[f](u)ice\n", "office"),
        ("caf**e**\u{301}\n", "cafe\u{301}"),
        ("**\u{5e9}**\u{5b8}\n", "\u{5e9}\u{5b8}"),
        ("x **a**\u{fe0f}\n", "x a\u{fe0f}"),
        (
            "\u{644}[\u{623}\u{62d}\u{645}\u{62f}](u)\n",
            "\u{644}\u{623}\u{62d}\u{645}\u{62f}",
        ),
    ] {
        let doc = markdown::parse(src);
        let l = lay_doc(&doc, 800.0, &mut fonts);
        let mut runs: Vec<&TextRun> = l.runs.iter().collect();
        runs.sort_by_key(|run| match run.text {
            TextRef::Model { start, .. } => (run.span, start),
            TextRef::Side { start, .. } => (usize::MAX, start),
        });
        let text: String = runs.iter().map(|run| l.run_text(&doc, run)).collect();
        assert_eq!(text, want, "the letters of {src:?}");
        let found = overlapping_runs(&l, &doc);
        assert!(found.is_empty(), "the runs of {src:?} overlap: {found:?}");
        // The runs tile their line: each starts where one ends. The box
        // of a mark alone has no width, and comes before the box that
        // starts at its place.
        let mut boxes: Vec<(f32, f32)> = l.runs.iter().map(|run| (run.x, run.width)).collect();
        boxes.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        for pair in boxes.windows(2) {
            let gap = pair[1].0 - (pair[0].0 + pair[0].1);
            assert!(gap.abs() < 0.01, "a gap of {gap} in {src:?}: {boxes:?}");
        }
        // A reader draws the letters of each run within a pixel of
        // their box: a ligature's width is near the sum of its letters.
        // Arabic letters are left out: alone they take other forms.
        if src.contains('\u{644}') {
            continue;
        }
        for run in &l.runs {
            let read = read_run(&l, &doc, &mut fonts, run);
            assert!(
                (read.width - run.width).abs() < 1.5,
                "{:?} is {} wide alone and {} in its line",
                l.run_text(&doc, run),
                read.width,
                run.width
            );
        }
    }
}

#[test]
fn a_word_in_two_spans_is_read_as_its_line_shaped_it() {
    // The shaper shapes the letters of a word together where the face
    // does not change: an Arabic prefix before a link joins the link's
    // first letter. A reader shapes a run with the letters of its word
    // that are in the runs beside it, so the run has the glyphs of its
    // line and the width of its box.
    let mut fonts = fonts();
    for src in [
        "\u{628}[\u{648}\u{64a}\u{643}\u{64a}](u)\n",
        "\u{643}<u>\u{62a}\u{627}\u{628}</u>\n",
        "\u{643}\u{62a}[\u{627}](u)\u{628}\n",
        "\u{628}[\u{62a}](u)\u{628}\n",
        "\u{644}[\u{623}\u{62d}\u{645}\u{62f}](u)\n",
        "\u{628}~~\u{62a}~~\u{628}\n",
        "\u{628}<sup>\u{62a}</sup>\u{628}\n",
        "see [link](u), and a word[^1].\n\n[^1]: note\n",
    ] {
        let doc = markdown::parse(src);
        let l = lay_doc(&doc, 800.0, &mut fonts);
        for run in &l.runs {
            let read = read_run(&l, &doc, &mut fonts, run);
            assert!(
                (read.width - run.width).abs() < 0.01,
                "{:?} of {src:?} is {} wide for a reader and {} in its line",
                l.run_text(&doc, run),
                read.width,
                run.width
            );
        }
    }
    // A run has the count of the bytes of its word in the runs beside
    // it, and a reader finds them in the spans before and after.
    let mut words = |src: &str| -> Vec<(String, std::ops::Range<usize>)> {
        let doc = markdown::parse(src);
        let l = lay_doc(&doc, 800.0, &mut fonts);
        let mut runs: Vec<&TextRun> = l.runs.iter().collect();
        runs.sort_by_key(|run| run.span);
        runs.iter()
            .map(|run| {
                let (word, own) = l.run_word(&doc, run);
                assert_eq!(&word[own.clone()], l.run_text(&doc, run));
                assert_eq!(
                    (run.before as usize, run.after as usize),
                    (own.start, word.len() - own.end)
                );
                (word.into_owned(), own)
            })
            .collect()
    };
    let three = "\u{628}\u{62a}\u{628}".to_string();
    assert_eq!(
        words("\u{628}[\u{62a}](u)\u{628}\n"),
        [(three.clone(), 0..2), (three.clone(), 2..4), (three, 4..6)]
    );
    // A word is not joined to the next one, and a glyph of two spans
    // is still cut: its two runs are read apart.
    assert_eq!(
        words("a[b](u) c\n"),
        [
            ("ab".to_string(), 0..1),
            ("ab".to_string(), 1..2),
            (" c".to_string(), 0..2)
        ]
    );
    assert_eq!(
        words("f[i](u)\n"),
        [("f".to_string(), 0..1), ("i".to_string(), 0..1)]
    );
}

#[test]
fn a_word_with_a_cut_glyph_is_read_run_by_run() {
    // The letters after a cut glyph were shaped with the letter before
    // it. Read with the next run and without that letter, the middle
    // `f` of `Schifffahrt` makes an `ff` that its line does not have,
    // and the next run loses its first letter. No run of a word with a
    // cut glyph is joined, on either side of the cut.
    let mut fonts = fonts();
    for src in [
        "Schif<u>f</u>fahrt end\n",
        "Schif[f](u)fahrt end\n",
        "a[b](u)f<u>i</u>\n",
    ] {
        let doc = markdown::parse(src);
        let l = lay_doc(&doc, 800.0, &mut fonts);
        for run in &l.runs {
            let text = l.run_text(&doc, run);
            let read = read_run(&l, &doc, &mut fonts, run);
            assert!(
                (read.width - run.width).abs() < 1.0,
                "{text:?} of {src:?} is {} wide for a reader and {} in its line",
                read.width,
                run.width
            );
            assert_eq!(
                read.glyphs.len(),
                text.chars().count(),
                "the glyphs of {text:?} in {src:?}"
            );
            assert_eq!(
                (run.before, run.after),
                (0, 0),
                "{text:?} of {src:?} is read alone"
            );
        }
    }
}

/// Random paragraphs where a style starts and ends inside a word, among
/// letters that the shaper joins in one glyph: ligatures, a mark and
/// its base (a letter, a dotted circle or a dash), an emoji sequence,
/// Arabic letters. The layout takes each, each run reads its text, and
/// the runs of a span hold each of its letters once, and each no-break
/// space between two letters of a row. A reader finds the letters of a
/// run's word in the runs beside it.
#[test]
#[ignore]
fn fuzz_glyphs_of_two_spans() {
    use proptest::prelude::*;
    const ATOMS: [&str; 32] = [
        "f",
        "i",
        "fi",
        "ff",
        "l",
        "of",
        "ice",
        "e",
        "\u{301}",
        "a",
        "\u{fe0f}",
        "\u{5e9}",
        "\u{5b8}",
        "\u{644}",
        "\u{627}",
        "\u{623}",
        "\u{628}",
        "\u{62a}",
        "\u{643}",
        "\u{1f468}",
        "\u{200d}",
        "\u{1f469}",
        " ",
        "\u{a0}",
        "\\\n",
        "x",
        "\u{25cc}",
        "\u{25cc}",
        "-",
        "\u{64e}",
        "\u{650}",
        "\u{1f3fd}",
    ];
    // The same places with no letter that the shaper joins to the next
    // one in one glyph: each joined run of such a paragraph has its
    // width checked.
    const PLAIN: [&str; 32] = [
        "m", "i", "n", "o", "l", "on", "ice", "e", ",", "a", ".", "\u{5e9}", "\u{5d0}", "\u{644}",
        "\u{627}", "\u{623}", "\u{628}", "\u{62a}", "\u{643}", "\u{64a}", "\u{648}", "\u{646}",
        " ", "\u{a0}", "\\\n", "x", "\u{25cc}", "-", "5", "\u{5d3}", "\u{631}", "(",
    ];
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    let fonts = std::cell::RefCell::new(fonts());
    let spaces = std::cell::Cell::new(0usize);
    proptest!(config, |(
        pieces in prop::collection::vec((prop::collection::vec(0usize..32, 1..4), 0u8..6), 2..14),
        width in 500.0f32..1600.0,
        justify in any::<bool>(),
        plain in any::<bool>(),
    )| {
        let atoms_of = if plain { &PLAIN } else { &ATOMS };
        // A word stays shorter than its line: the row of a word wider
        // than the line lacks letters, whatever its spans. No line can
        // break at a no-break space, which counts as a letter.
        let mut src = String::new();
        let mut word = 0;
        for (atoms, style) in &pieces {
            let text: String = atoms.iter().map(|at| atoms_of[*at]).collect();
            word = match text.rfind([' ', '\n']) {
                Some(at) => text[at..].chars().count(),
                None => word + text.chars().count(),
            };
            if word > 8 {
                src.push(' ');
                word = text.chars().count();
            }
            // A style around blanks alone is not one for markdown.
            let style = if text.trim().is_empty() || text != text.trim() { 0 } else { *style };
            match style {
                1 => src.push_str(&format!("[{text}](u)")),
                2 => src.push_str(&format!("<u>{text}</u>")),
                3 => src.push_str(&format!("~~{text}~~")),
                4 => src.push_str(&format!("**{text}**")),
                5 => src.push_str(&format!("*{text}*")),
                _ => src.push_str(&text),
            }
        }
        src.push('\n');
        let (doc, l) = if justify {
            lay_justified(&src, width)
        } else {
            let doc = markdown::parse(src.as_str());
            let l = lay_doc(&doc, width, &mut fonts.borrow_mut());
            (doc, l)
        };
        // A reader finds the letters of a run's word that the layout
        // counted, in the spans beside the run's own. Read with them, a
        // run is as wide as its box. A run is left out of the widths
        // when it is justified, since its box holds a stretched space,
        // and when its word has a letter that the shaper can join to
        // the next one in one glyph: a glyph of two spans is cut, and
        // the runs of its word are read apart.
        for run in &l.runs {
            let (word, own) = l.run_word(&doc, run);
            prop_assert_eq!(&word[own.clone()], l.run_text(&doc, run));
            prop_assert_eq!(
                (usize::from(run.before), usize::from(run.after)),
                (own.start, word.len() - own.end),
                "the letters around {:?} in {:?}", &word, &src
            );
            let (BlockKind::Paragraph { spans }, TextRef::Model { start, .. }) =
                (&doc.blocks[run.block].kind, run.text)
            else {
                continue;
            };
            // The first letter of a run has its glyph. Read with the
            // next run and without the letter before a cut glyph, a
            // run makes another glyph, and the next run loses a letter.
            let read = read_run(&l, &doc, &mut fonts.borrow_mut(), run);
            prop_assert!(
                own.is_empty() || read.glyphs.iter().any(|glyph| glyph.start == 0),
                "{:?} in {word:?} has no glyph at its first letter, in {src:?}",
                l.run_text(&doc, run)
            );
            if justify || (run.before == 0 && run.after == 0) {
                continue;
            }
            let text: String = spans.iter().map(|span| span.text(&doc.source)).collect();
            let before: usize = spans[..run.span].iter().map(|span| span.text(&doc.source).len()).sum();
            let at = before + start as usize;
            let letters = text[..at].chars().rev().take_while(|c| !c.is_whitespace());
            let from = at - letters.map(char::len_utf8).sum::<usize>();
            let to = text[at..].find(char::is_whitespace).map_or(text.len(), |blank| at + blank);
            let joins_in_a_glyph = |c: char| {
                matches!(
                    c,
                    'f' | '\u{301}' | '\u{fe0f}' | '\u{5b8}' | '\u{64e}' | '\u{650}'
                        | '\u{200d}' | '\u{1f468}' | '\u{1f469}' | '\u{1f3fd}'
                )
            };
            if text[from..to].contains(joins_in_a_glyph) || word.contains(joins_in_a_glyph) {
                continue;
            }
            prop_assert!(
                (read.width - run.width).abs() < 0.01,
                "{:?} in {word:?} is {} wide for a reader and {} in its line, in {src:?}",
                l.run_text(&doc, run),
                read.width,
                run.width
            );
        }
        for (block_at, block) in doc.blocks.iter().enumerate() {
            let BlockKind::Paragraph { spans } = &block.kind else {
                continue;
            };
            for (span_at, span) in spans.iter().enumerate() {
                let text = span.text(&doc.source);
                let mut held = vec![0u8; text.len()];
                for run in l.runs.iter().filter(|run| run.block == block_at && run.span == span_at) {
                    let TextRef::Model { start, len } = run.text else {
                        continue;
                    };
                    prop_assert!(
                        (start + len) as usize <= text.len(),
                        "a run reads past its span in {src:?}"
                    );
                    prop_assert!(!l.run_text(&doc, run).is_empty() || len == 0);
                    for byte in &mut held[start as usize..(start + len) as usize] {
                        *byte += 1;
                    }
                }
                for (at, c) in text.char_indices() {
                    if c.is_whitespace() {
                        continue;
                    }
                    prop_assert!(
                        held[at..at + c.len_utf8()].iter().all(|n| *n == 1),
                        "{c:?} at {at} of the span {text:?} is in {} runs, in {src:?}",
                        held[at]
                    );
                }
            }
            // The row of each byte of the paragraph. A row past the
            // margin is left out: the shaper drops a blank of it.
            let text: String = spans.iter().map(|span| span.text(&doc.source)).collect();
            let mut row_of: Vec<Option<DocY>> = vec![None; text.len()];
            let mut past: Vec<DocY> = Vec::new();
            let margin = metrics::MARGIN_RATIO * width;
            for run in l.runs.iter().filter(|run| run.block == block_at) {
                let TextRef::Model { start, len } = run.text else {
                    continue;
                };
                let before: usize = spans[..run.span].iter().map(|span| span.text(&doc.source).len()).sum();
                let from = before + start as usize;
                row_of[from..from + len as usize].fill(Some(run.y));
                if run.x < margin - 0.5 || run.x + run.width > width - margin + 0.5 {
                    past.push(run.y);
                }
            }
            for (at, _) in text.match_indices('\u{a0}') {
                let letter = |(_, c): &(usize, char)| !c.is_whitespace();
                let before = text[..at].char_indices().rfind(letter).and_then(|(of, _)| row_of[of]);
                let after = text[at..].char_indices().find(letter).and_then(|(of, _)| row_of[at + of]);
                let of_row = before.is_some_and(|row| after == Some(row) && !past.contains(&row));
                prop_assert!(
                    !of_row || row_of[at].is_some(),
                    "the no-break space at {at} is not drawn, in {src:?} at {width}, justified {justify}"
                );
                spaces.set(spaces.get() + usize::from(of_row));
            }
        }
    });
    assert!(spaces.get() > 0, "no space is between two letters of a row");
}

#[test]
fn a_justified_line_of_one_direction_keeps_each_space_in_its_word_s_run() {
    // Where a word and its space are drawn in place as one run, they
    // stay one run: no run of spaces alone, none that opens with a space.
    let latin = "The quick brown fox jumps over the lazy dog and runs 12 miles - or more - before it stops, then it sleeps for a day and starts again at once.\n";
    let arabic = "هذا نص عربي طويل يستخدم لاختبار محاذاة الفقرات في الكتاب عند ضبط السطور هذا نص عربي طويل يستخدم لاختبار محاذاة الفقرات في الكتاب\n";
    for src in [latin, arabic] {
        let (doc, l) = lay_justified(src, 600.0);
        let words = src.split_whitespace().count();
        assert_eq!(l.runs.len(), words, "a run for each word");
        for r in &l.runs {
            let text = l.run_text(&doc, r);
            assert!(!text.starts_with(' '), "the run {text:?}");
        }
    }
}

/// The frontier of a code file's colors.
fn frontier(doc: &Document) -> usize {
    match &doc.blocks[0].kind {
        BlockKind::CodeBlock { exact, .. } => *exact,
        _ => panic!("a code file is one code block"),
    }
}

/// The worker in miniature: the sweep resumed from the frontier, each
/// chunk folded into the model and its lines shaped again in the window,
/// as a flush of the owed recolors does.
fn sweep_and_recolor(
    doc: &mut Document,
    table: &mut oryx::style::seams::Table,
    lay: &mut LayoutDoc,
    cuts: &[usize],
) {
    let (lines, language) = match &doc.blocks[0].kind {
        BlockKind::CodeBlock {
            lines, language, ..
        } => (lines.clone(), language.clone()),
        _ => panic!("a code file is one code block"),
    };
    let resume = table.resume(frontier(doc), cuts);
    let source = std::sync::Arc::clone(&doc.source);
    let mut chunks = Vec::new();
    highlight::spans_chunked(
        &source,
        &lines,
        language.as_deref(),
        4,
        Duration::MAX,
        Some(&resume),
        || true,
        |c| {
            chunks.push(c);
            true
        },
    );
    let mut store = fonts();
    for c in chunks {
        let named = c.start_line..c.start_line + c.spans.len();
        table.fold(
            doc,
            &Arrival {
                block: 0,
                start_line: c.start_line,
                spans: c.spans,
                seam: Some(c.seam),
                converged: c.converged,
                reach: c.reach,
                speculative: false,
                slow: c.slow,
            },
        );
        recolor_code_lines(lay, doc, &theme(), &mut store, &cfg(), 0, named);
    }
    lay.index_more();
}

/// One key as the app applies it, its colors too: the model's splice,
/// the key's walk, the layout's splice, the lines that the walk
/// recolored above the key shaped again when the window was kept, then
/// the window of the next frame. Answers the key's lines and what the
/// layout did.
fn key_with_colors(
    doc: &mut Document,
    table: &mut oryx::style::seams::Table,
    lay: &mut LayoutDoc,
    range: std::ops::Range<usize>,
    text: &str,
    viewport: f32,
) -> (std::ops::Range<usize>, oryx::layout::KeySplice) {
    let removed = doc.source[range.clone()].matches('\n').count();
    let start_line = doc.source[..range.start].matches('\n').count();
    assert_eq!(removed, 0, "a key inside one line");
    let new_touched = start_line..start_line + text.matches('\n').count() + 1;
    let mut current = doc.source.to_string();
    current.replace_range(range.clone(), text);
    let edit = range.start..range.start + text.len();
    let exact0 = frontier(doc);
    let (old_lines, new_lines) =
        oryx::edit::splice_document(doc, &current, range, new_touched).expect("it splices");
    let source = std::sync::Arc::clone(&doc.source);
    let colors = {
        let BlockKind::CodeBlock {
            language,
            lines,
            highlights,
            exact,
        } = &mut doc.blocks[0].kind
        else {
            panic!("a code file is one code block")
        };
        table.on_key(
            &source,
            lines,
            language.as_deref(),
            highlights,
            exact,
            exact0,
            &old_lines,
            &new_lines,
            Duration::MAX,
            || true,
        )
    };
    let mut store = fonts();
    let spliced = oryx::layout::edit_code_lines(
        lay,
        doc,
        &theme(),
        &mut store,
        &cfg(),
        0,
        old_lines,
        new_lines.clone(),
        edit,
    );
    assert_ne!(spliced, oryx::layout::KeySplice::Declined);
    if spliced == oryx::layout::KeySplice::InPlace && !colors.above.is_empty() {
        recolor_code_lines(lay, doc, &theme(), &mut store, &cfg(), 0, colors.above);
    }
    let mut media = MediaCache::offline(PathBuf::from("."));
    window_to(
        doc,
        &theme(),
        &mut store,
        &mut media,
        &cfg(),
        lay,
        None,
        0.0,
        viewport,
        true,
    );
    lay.index_more();
    (new_lines, spliced)
}

/// Two keys before the worker comes: the first opens a comment, the
/// second is three lines lower. Its walk colors the lines between the
/// two as the comment, and the window shows them so. No arrival names
/// those lines: the worker resumes below the second key.
#[test]
fn the_window_after_two_keys_before_the_worker_is_a_fill() {
    use oryx::layout::KeySplice::InPlace;
    let source: String = (0..16)
        .map(|i| format!("let value_{i} = compute({i});\n"))
        .collect();
    let path = std::env::temp_dir().join("oryx_two_keys_before_the_worker.rs");
    std::fs::write(&path, &source).unwrap();
    let mut doc = load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let mut table = oryx::style::seams::Table::default();
    let (width, viewport) = (900.0, 600.0);
    let mut lay = windowed(&doc, width, 0.0, viewport);
    sweep_and_recolor(&mut doc, &mut table, &mut lay, &[0, 0]);
    let fresh = windowed(&doc, width, 0.0, viewport);
    assert_same_window(&lay, &doc, &fresh, &doc, "the file colored");
    let at = doc.source.find("let value_3").unwrap();
    let (_, spliced) = key_with_colors(&mut doc, &mut table, &mut lay, at..at, "/*", viewport);
    assert_eq!(spliced, InPlace);
    let fresh = windowed(&doc, width, 0.0, viewport);
    assert_same_window(&lay, &doc, &fresh, &doc, "the comment opened");
    let at = doc.source.find("let value_6").unwrap();
    let (lines, spliced) = key_with_colors(&mut doc, &mut table, &mut lay, at..at, "x", viewport);
    assert_eq!(spliced, InPlace);
    let fresh = windowed(&doc, width, 0.0, viewport);
    assert_same_window(&lay, &doc, &fresh, &doc, "a key three lines lower");
    sweep_and_recolor(&mut doc, &mut table, &mut lay, &[lines.start, lines.end]);
    let fresh = windowed(&doc, width, 0.0, viewport);
    assert_same_window(&lay, &doc, &fresh, &doc, "the worker came");
    assert_eq!(frontier(&doc), 16);
}

/// Random keys inside a line of a Rust file, some of which open or close
/// a string or a comment, with the worker coming after a key or not:
/// after each key and each sweep the window is what a fill makes of the
/// model, colors included.
#[test]
#[ignore]
fn fuzz_keys_and_their_colors_in_the_window() {
    use proptest::prelude::*;
    const LINES: [&str; 8] = [
        "fn main() {",
        "    let text = \"a string\";",
        "",
        "    // a note",
        "    let value = compute(1); /* a block */",
        "x",
        "    call(value, text.len());",
        "}",
    ];
    const TEXTS: [&str; 8] = ["x", " ", "\"", "/*", "*/", "//", "'a'", "r#\""];
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    let recolored_above = std::cell::Cell::new(0usize);
    proptest!(config, |(
        keys in prop::collection::vec((0usize..24, 0usize..60, 0usize..8, any::<bool>()), 1..10),
    )| {
        let source: String = (0..24).map(|i| format!("{}\n", LINES[i % 8])).collect();
        let path = std::env::temp_dir().join(format!("{}_oryx_fuzz_keys_colors.rs", std::process::id()));
        std::fs::write(&path, &source).unwrap();
        let mut doc = load::open(&path, None).unwrap().document;
        std::fs::remove_file(&path).ok();
        let mut table = oryx::style::seams::Table::default();
        let (width, viewport) = (900.0, 600.0);
        let mut lay = windowed(&doc, width, 0.0, viewport);
        sweep_and_recolor(&mut doc, &mut table, &mut lay, &[0, 0]);
        for (step, (line, column, text, worker)) in keys.into_iter().enumerate() {
            let start_of: Vec<usize> = std::iter::once(0)
                .chain(doc.source.match_indices('\n').map(|(i, _)| i + 1))
                .collect();
            let length = start_of[line + 1] - 1 - start_of[line];
            let at = start_of[line] + column % (length + 1);
            let before = frontier(&doc);
            let (lines, spliced) =
                key_with_colors(&mut doc, &mut table, &mut lay, at..at, TEXTS[text], viewport);
            if before < lines.start {
                recolored_above.set(recolored_above.get() + 1);
            }
            let name = format!("step {step}, line {line}, byte {at}, {:?}, {spliced:?}", TEXTS[text]);
            let fresh = windowed(&doc, width, 0.0, viewport);
            assert_same_window(&lay, &doc, &fresh, &doc, &name);
            if worker {
                sweep_and_recolor(&mut doc, &mut table, &mut lay, &[lines.start, lines.end]);
                let fresh = windowed(&doc, width, 0.0, viewport);
                assert_same_window(&lay, &doc, &fresh, &doc, &format!("{name}, then the worker"));
            }
        }
    });
    assert!(
        recolored_above.get() > 0,
        "no key was typed below the frontier"
    );
}

const PIE: &str = "```mermaid\npie title Pets\n\"Dogs\" : 386\n\"Cats\" : 85\n```";

/// The block of a diagram that is refused, with its reason.
const REFUSED: &str = "```mermaid\npie\n\"Dogs\" : -1\n```";
const REASON: &str = "Diagram not drawn, line 2: a value cannot be negative: '-1'";

/// The places of the page's diagrams, then of its notes.
fn diagrams_and_notes(lay: &LayoutDoc) -> (Vec<&ImagePlace>, Vec<&ImagePlace>) {
    lay.images
        .iter()
        .filter(|image| image.src().is_none())
        .partition(|image| image.diagram_block().is_some())
}

/// The text of a note, its rows joined by a space.
fn note_text(image: &ImagePlace) -> String {
    let Placed::Note { note, .. } = &image.what else {
        panic!("a note");
    };
    let none = Document::default();
    let rows = note.text.runs.iter();
    let rows: Vec<&str> = rows.map(|run| note.text.run_text(&none, run)).collect();
    rows.join(" ")
}

#[test]
fn a_mermaid_block_is_its_diagram_in_the_middle_of_the_column() {
    let mut fonts = fonts();
    for language in ["mermaid", "Mermaid", "mermaid title=\"Pets\""] {
        let source = format!("Before.\n\n{PIE}\n\nAfter.\n");
        let source = source.replacen("mermaid", language, 1);
        let doc = markdown::parse(source.as_str());
        let lay = lay_doc(&doc, 1_000.0, &mut fonts);
        let (diagrams, notes) = diagrams_and_notes(&lay);
        assert_eq!((diagrams.len(), notes.len()), (1, 0), "{language}");
        let place = diagrams[0];
        assert_eq!(place.diagram_block(), Some(1));
        assert!(lay.draws(1) && !lay.draws(0) && !lay.draws(2));
        // The block has no line and no panel.
        assert!(lay.runs.iter().all(|run| run.block != 1));
        assert!(lay.rects.is_empty() && lay.code_lines.is_empty());
        // The middle of the diagram is the middle of the page.
        let middle = place.x + place.width / 2.0;
        assert!((middle - 500.0).abs() < 0.01, "{middle}");
        // The block is as high as the diagram, and the text after it is
        // under it.
        let span = lay.block_span(1).expect("a placed block");
        assert_eq!(span.start, place.y);
        assert!((span.end - span.start - DocY::from(place.height)).abs() < 0.01);
        let after = lay.runs.iter().find(|run| run.block == 2).unwrap();
        assert!(after.y >= span.end);
    }
}

#[test]
fn a_diagram_wider_than_the_column_is_reduced_to_it() {
    let doc = markdown::parse(PIE);
    let mut fonts = fonts();
    let whole = lay_doc(&doc, 1_000.0, &mut fonts);
    let whole = diagrams_and_notes(&whole).0[0].clone();
    let lay = lay_doc(&doc, 300.0, &mut fonts);
    let small = diagrams_and_notes(&lay).0[0];
    assert!(small.width < whole.width);
    assert!(small.x >= 0.0 && small.x + small.width <= 300.0 + 0.01);
    let shape = |place: &ImagePlace| place.width / place.height;
    assert!((shape(small) - shape(&whole)).abs() < 0.001);
    // A wider column does not make the diagram larger.
    let wide = lay_doc(&doc, 2_000.0, &mut fonts);
    assert_eq!(diagrams_and_notes(&wide).0[0].width, whole.width);
}

#[test]
fn a_refused_diagram_is_its_code_with_the_reason_under_it() {
    let source = format!("Before.\n\n{REFUSED}\n\nAfter.\n");
    let doc = markdown::parse(source.as_str());
    let mut fonts = fonts();
    let lay = lay_doc(&doc, 1_000.0, &mut fonts);
    let (diagrams, notes) = diagrams_and_notes(&lay);
    assert_eq!((diagrams.len(), notes.len()), (0, 1));
    assert!(!lay.draws(1));
    assert_eq!(notes[0].block, 1);
    assert_eq!(note_text(notes[0]), REASON);
    // The code is where the same block in another language has it.
    let plain = markdown::parse(source.replace("mermaid", "text"));
    let other = lay_doc(&plain, 1_000.0, &mut fonts);
    assert_eq!(lay.rects, other.rects);
    let runs = |lay: &LayoutDoc, doc: &Document| -> Vec<(String, f32, DocY)> {
        let code = lay.runs.iter().filter(|run| run.block == 1);
        code.map(|run| (lay.run_text(doc, run).to_string(), run.x, run.y))
            .collect()
    };
    assert_eq!(runs(&lay, &doc), runs(&other, &plain));
    // The note is under the panel, and the next block under the note.
    let panel = lay.rects.iter().map(|rect| rect.y + rect.height);
    let panel = panel.fold(0.0, DocY::max);
    let end = notes[0].y + DocY::from(notes[0].height);
    assert!(notes[0].y > panel);
    assert!((lay.block_span(1).unwrap().end - end).abs() < 0.01);
    assert!(lay.height > other.height);
    let after = lay.runs.iter().find(|run| run.block == 2).unwrap();
    assert!(after.y >= end);
    // It is muted, and smaller than the text of the page.
    let Placed::Note { note, .. } = &notes[0].what else {
        panic!("a note");
    };
    assert_eq!(note.text.runs[0].color, theme().syntax.comment);
    assert!(note.text.runs[0].size < cfg().body_size);
}

#[test]
fn a_reason_wider_than_the_column_goes_on_to_a_second_row() {
    let doc = markdown::parse(REFUSED);
    let mut fonts = fonts();
    let lay = lay_doc(&doc, 260.0, &mut fonts);
    let notes = diagrams_and_notes(&lay).1;
    assert_eq!(note_text(notes[0]), REASON);
    let Placed::Note { note, .. } = &notes[0].what else {
        panic!("a note");
    };
    let rows: HashSet<u64> = note.text.runs.iter().map(|run| run.y.to_bits()).collect();
    assert!(rows.len() > 1);
    assert!(notes[0].x + notes[0].width <= 260.0);
}

#[test]
fn a_quote_has_its_diagram_and_its_reason_inside_its_panel() {
    let mut fonts = fonts();
    for block in [PIE, REFUSED] {
        let quoted: String = block.lines().map(|line| format!("> {line}\n")).collect();
        let doc = markdown::parse(format!("{quoted}\nAfter.\n"));
        let lay = lay_doc(&doc, 1_000.0, &mut fonts);
        let panel = lay.panel_end(0).expect("the panel ends with the block");
        let place = lay.images.iter().find(|image| image.src().is_none());
        let place = place.expect("a diagram or a note");
        assert!(panel > place.y + DocY::from(place.height));
        let reach = lay.rects.iter().map(|rect| rect.y + rect.height);
        assert!((reach.fold(0.0, DocY::max) - panel).abs() < 0.01);
    }
    // The colors of a diagram are made for the color behind it.
    use oryx::style::diagram::{quote_ground, Table};
    let theme = theme();
    let mut palettes = Vec::new();
    for (mark, ground) in [("", theme.surface.background), ("> ", quote_ground(&theme))] {
        let quoted: String = PIE.lines().map(|line| format!("{mark}{line}\n")).collect();
        let lay = lay_doc(&markdown::parse(quoted), 1_000.0, &mut fonts);
        let Placed::Diagram {
            palette, diagram, ..
        } = &lay.images[0].what
        else {
            panic!("a diagram");
        };
        let wanted = Table::shipped().palette(diagram.kind, &theme, ground);
        assert_eq!(**palette, wanted, "{mark:?}");
        palettes.push(wanted);
    }
    assert_ne!(palettes[0], palettes[1]);
    // A note in a quote that goes on does not end the panel.
    let quoted: String = REFUSED.lines().map(|line| format!("> {line}\n")).collect();
    let doc = markdown::parse(format!("{quoted}>\n> More.\n"));
    let lay = lay_doc(&doc, 1_000.0, &mut fonts);
    assert_eq!(lay.panel_end(0), None);
    assert!(lay.panel_end(1).is_some());
}

#[test]
fn a_code_file_is_its_lines_whatever_it_asks_for() {
    let mut doc = markdown::parse("```mermaid\npie\n\"Dogs\" : 386\n```\n");
    doc.code_file = true;
    let mut fonts = fonts();
    let lay = lay_doc(&doc, 1_000.0, &mut fonts);
    assert!(lay.images.is_empty());
    assert_eq!(lay.code_lines.len(), 2);
}

/// A page of diagrams and refusals in each place a block can be.
fn mermaid_page() -> Document {
    let quoted = |block: &str| -> String {
        let lines = block.lines().map(|line| format!("> {line}\n"));
        lines.collect()
    };
    let in_list = |block: &str| -> String {
        let lines = block.lines().map(|line| format!("  {line}\n"));
        lines.collect()
    };
    let wide = format!(
        "```mermaid\npie\n\"{}\" : 4\n\"B\" : 2\n```",
        "a long label ".repeat(12)
    );
    let mut source = String::new();
    for round in 0..4 {
        source.push_str(&format!(
            "# Round {round}\n\n{PIE}\n\nSome text.\n\n{REFUSED}\n\n"
        ));
        source.push_str(&format!("{wide}\n\n{}\n", quoted(PIE)));
        source.push_str(&format!("{}>\n> The end.\n\n", quoted(REFUSED)));
        source.push_str(&format!(
            "> [!NOTE]\n{}\n- An item\n\n{}\n",
            quoted(PIE),
            in_list(REFUSED)
        ));
        source.push_str(&format!(
            "<div align=\"right\">\n\n{PIE}\n\n{REFUSED}\n\n</div>\n\n"
        ));
    }
    markdown::parse(source)
}

#[test]
fn the_window_of_a_page_of_diagrams_is_the_page_laid_out_whole() {
    let doc = mermaid_page();
    let mut fonts = fonts();
    for width in [420.0, 900.0] {
        let full = lay_doc(&doc, width, &mut fonts);
        let (diagrams, notes) = diagrams_and_notes(&full);
        assert_eq!((diagrams.len(), notes.len()), (20, 16));
        let vh = 400.0;
        let mut slid = windowed_doc(&doc, width, &mut fonts, 0.0, vh);
        for step in 0..12 {
            let scroll = (full.height - DocY::from(vh)) * DocY::from(step) / 11.0;
            let at = format!("width {width}, step {step}");
            let windowed = windowed_doc(&doc, width, &mut fonts, scroll, vh);
            assert_eq!(windowed.height, full.height, "{at}");
            assert!(windowed.images.len() < full.images.len(), "{at}");
            assert_band_covered(&windowed, &full, &doc, scroll, vh, &at);
            slide_to(&doc, &mut fonts, &mut slid, scroll, vh);
            assert_eq!(slid.height, full.height, "{at}");
            assert_band_covered(&slid, &full, &doc, scroll, vh, &at);
        }
    }
}

/// A pass keeps the blocks around the view. Where that range starts
/// under the last row of a block of code, or ends above its first row,
/// the block is kept with no row, and a view that goes to the block
/// brings the rows back.
#[test]
fn the_rows_of_a_block_at_an_end_of_the_kept_range_come_back() {
    let mut fonts = fonts();
    let vh = 200.0;
    let plain = REFUSED.replace("mermaid", "text");
    let quoted = |block: &str| format!("> {}", block.replace('\n', "\n> "));
    for block in [
        REFUSED.to_string(),
        plain.clone(),
        quoted(REFUSED),
        quoted(&plain),
    ] {
        let words = "A paragraph.\n\n";
        let doc = markdown::parse(format!(
            "{}{block}\n\n{}",
            words.repeat(40),
            words.repeat(50)
        ));
        let full = lay_doc(&doc, 700.0, &mut fonts);
        let code = doc
            .blocks
            .iter()
            .position(|block| matches!(block.kind, BlockKind::CodeBlock { .. }))
            .expect("the block of code");
        let span = full.block_span(code).expect("a placed block");
        // The kept range goes from five views above the view to five
        // under it.
        let (above, under) = (DocY::from(5.0 * vh), DocY::from(6.0 * vh));
        for place in (0..(span.end - span.start) as usize + 8).step_by(3) {
            let edge = span.start + place as DocY;
            for (scroll, way) in [(edge + above, -1.0), (edge - under, 1.0)] {
                let mut lay = windowed_doc(&doc, 700.0, &mut fonts, scroll, vh);
                for step in [60.0, 300.0, 700.0, 1_000.0] {
                    let to = scroll + way * step;
                    let at = format!("{block}\nplace {place}, from {scroll} to {to}");
                    slide_to(&doc, &mut fonts, &mut lay, to, vh);
                    assert_band_covered(&lay, &full, &doc, to, vh, &at);
                }
            }
        }
    }
}

#[test]
fn a_diagram_is_the_same_with_each_line_end() {
    let mut fonts = fonts();
    let source = format!("Before.\n\n{PIE}\n\nAfter.\n");
    let dir = std::env::temp_dir().join(format!("oryx-line-ends-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a folder");
    let path = dir.join("page.md");
    let mut laid = Vec::new();
    for end in ["\n", "\r\n", "\r"] {
        std::fs::write(&path, source.replace('\n', end)).expect("the page is written");
        let doc = load::open(&path, None).expect("the page opens").document;
        let lay = lay_doc(&doc, 900.0, &mut fonts);
        let place = diagrams_and_notes(&lay)
            .0
            .first()
            .map(|place| (**place).clone());
        laid.push((place.expect(end), lay.height));
    }
    std::fs::remove_file(&path).ok();
    std::fs::remove_dir(&dir).ok();
    assert!(laid.iter().all(|one| *one == laid[0]));
}

/// Random pages with a diagram, a refusal or pictures in each place a
/// block can be: the window and the slides of the window show what the
/// page laid out whole shows, with the pool and without it, a selection
/// boxes the diagrams between its ends and no other. In the export, no
/// page cuts a drawing, goes over a page break or ends on the heading
/// of a drawing. Pages cut while the layout grows are the pages cut at
/// once.
#[test]
#[ignore]
fn fuzz_pages_of_diagrams() {
    use oryx::export::{
        paginate::{paginate, Page, Paginator},
        Orientation, PageGeometry, PageSize,
    };
    use proptest::prelude::*;
    let long = format!("pie\n\"{}\" : 4\n\"B\" : 2", "a long label ".repeat(9));
    let tall: String = (0..40)
        .map(|at| format!("\"Part {at}\" : {at}\n"))
        .collect();
    let bodies = [
        "pie\n\"A\" : 3\n\"B\" : 1".to_string(),
        "pie title Pets\n\n\n\"Dogs\" : 386\n\"Cats\" : 85".to_string(),
        long,
        format!("pie\n{tall}"),
        "pie\n\"A\" : -1".to_string(),
        "cake\none\ntwo\nthree\nfour\nfive".to_string(),
        "gantt\ntitle A".to_string(),
        String::new(),
    ];
    let picture = |width: u32, height: u32| {
        format!("<img src=\"tests/fixtures/oryx-test.png\" width=\"{width}\" height=\"{height}\">")
    };
    let others = [
        "A line of text.".to_string(),
        "# A heading".to_string(),
        "# A heading".to_string(),
        "```rust\nlet a = 1;\n\nlet b;\n```".to_string(),
        "- item".to_string(),
        picture(300, 200),
        picture(200, 700),
        format!("{} {}", picture(90, 500), picture(20, 20)),
        format!("{}<br>{}", picture(300, 250), picture(300, 250)),
        format!("# {}", picture(60, 40)),
        format!("{}<br>{}", picture(200, 90), "some words of it ".repeat(30)),
        "<div style=\"page-break-after: always\"></div>".to_string(),
    ];
    let config = ProptestConfig {
        failure_persistence: None,
        // Each case lays a page out several times.
        cases: ProptestConfig::default().cases.min(4_000) / 2,
        ..ProptestConfig::default()
    };
    let fonts = std::cell::RefCell::new(fonts());
    let pool = std::sync::Arc::new(ShapePool::new(3, &fonts.borrow().seed()));
    let (drawn, refused) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
    proptest!(config, |(
        parts in prop::collection::vec((0usize..bodies.len() + others.len(), 0usize..7), 1..14),
        width in 180.0f32..1_200.0,
        places in prop::collection::vec(0.0f64..1.0, 1..5),
        ends in (0.0f64..1.0, 0.0f64..1.0),
        steps in prop::collection::vec(1.0f64..900.0, 1..6),
        stride in 1usize..30,
        size in 11.0f32..26.0,
    )| {
        let mut source = String::new();
        for (what, place) in &parts {
            // A page break is written between two blocks of the page.
            let place = if *what + 1 == bodies.len() + others.len() { &0 } else { place };
            let block = match bodies.get(*what) {
                Some(body) => format!("```mermaid\n{body}\n```"),
                None => others[what - bodies.len()].clone(),
            };
            let (first, rest) = [("", ""), ("> ", "> "), ("- ", "  "), ("> [!TIP]\n> ", "> "), ("> > ", "> > "), ("", ""), ("", "")][*place];
            let lined = format!("{first}{}", block.replace('\n', &format!("\n{rest}")));
            match place {
                5 => source.push_str(&format!("<div align=\"right\">\n\n{lined}\n\n</div>\n\n")),
                // The same quote goes on to the next block.
                1 => source.push_str(&format!("{lined}\n>\n")),
                _ => source.push_str(&format!("{lined}\n\n")),
            }
        }
        let doc = markdown::parse(source.as_str());
        let fonts = &mut *fonts.borrow_mut();
        let full = lay_doc(&doc, width, fonts);
        let (diagrams, notes) = diagrams_and_notes(&full);
        drawn.set(drawn.get() + diagrams.len());
        refused.set(refused.get() + notes.len());
        // Each block that asks for a diagram has one, or its reason.
        let asked = doc.blocks.iter().filter(|block| oryx::layout::diagram::asked(block)).count();
        prop_assert_eq!(diagrams.len() + notes.len(), asked);
        for image in diagrams.iter().chain(&notes) {
            let span = full.block_span(image.block).unwrap();
            prop_assert!(image.y >= span.start && image.y + DocY::from(image.height) <= span.end + 0.01);
            prop_assert!(image.x >= 0.0);
        }

        let vh = 300.0;
        let mut slid = windowed_doc(&doc, width, fonts, 0.0, vh);
        let mut media = MediaCache::offline(PathBuf::from("."));
        let (mut pooled, mut pass) = layout_begin(&doc, &cfg(), width);
        pass.attach_pool(std::sync::Arc::clone(&pool));
        pass.retain_around(0.0, vh);
        layout_more(&doc, &theme(), fonts, &mut media, &cfg(), &mut pooled, &mut pass, None);
        for place in &places {
            let scroll = (full.height - DocY::from(vh)).max(0.0) * place;
            let mut fresh = windowed_doc(&doc, width, fonts, scroll, vh);
            prop_assert_eq!(fresh.height.to_bits(), full.height.to_bits());
            assert_band_covered(&fresh, &full, &doc, scroll, vh, "a fresh window");
            // The view goes up from there before a slide at that place.
            let mut up = windowed_doc(&doc, width, fonts, scroll, vh);
            let mut at = scroll;
            for step in &steps {
                at = (at - step).max(0.0);
                slide_to(&doc, fonts, &mut up, at, vh);
                assert_band_covered(&up, &full, &doc, at, vh, "a window that goes up");
            }
            slide_to(&doc, fonts, &mut fresh, scroll, vh);
            assert_band_covered(&fresh, &full, &doc, scroll, vh, "a slide that goes nowhere");
            slide_to(&doc, fonts, &mut slid, scroll, vh);
            assert_band_covered(&slid, &full, &doc, scroll, vh, "a slid window");
            window_to(&doc, &theme(), fonts, &mut media, &cfg(), &mut pooled, Some(&pool), scroll, vh, true);
            assert_band_covered(&pooled, &full, &doc, scroll, vh, "a pooled window");
        }

        let (from, to) = (full.height * ends.0, full.height * ends.1);
        let at = |y: DocY, fonts: &mut FontStore| selection::pos_at(&full, &doc, fonts, width / 2.0, y);
        if let (Some(start), Some(end)) = (at(from, fonts), at(to, fonts)) {
            let sel = selection::Selection { start, end };
            let boxes = selection::rects(&sel, &full, &doc, fonts);
            let (a, b) = sel.ordered();
            for image in &diagrams {
                let block = image.diagram_block().unwrap();
                let whole = selection::whole_block(&doc, block).unwrap();
                let boxed = boxes.contains(&(image.x, image.y, image.width, image.height));
                prop_assert_eq!(boxed, a <= whole.start && whole.end <= b && a < b);
            }
            let (low, high) = (from.min(to), from.max(to));
            selection::rects_between(&sel, &full, &doc, fonts, low, high, 60.0);
        }

        let geometry = PageGeometry::new(PageSize::A5, Orientation::Portrait, 20.0);
        // A diagram as high as a page starts under the pad of its quote,
        // and ends that much past the page, as a picture does.
        let pad = metrics::QUOTE_PAD * cfg().body_size;
        let content = DocY::from(geometry.content_height() + pad);
        let print = ViewConfig { print: true, ..cfg() };
        let printed = layout(&doc, &theme(), fonts, &mut media, &print, width);
        let pages = paginate(&doc, &printed, &geometry);
        let shown: usize = pages.iter().map(|page| page.images.len()).sum();
        prop_assert_eq!(shown, full.images.len());
        for page in &pages {
            for image in &page.images {
                let bottom = image.y + DocY::from(image.height);
                prop_assert!(image.y >= page.top - 0.5 && bottom <= page.top + content + 1.0);
            }
        }

        // The export's own layout, on a page as wide as it is high.
        let geometry = PageGeometry::new(PageSize::A5, Orientation::Landscape, size);
        let print = ViewConfig { body_size: size, code_size: size * 0.9, print: true, ..cfg() };
        let mut media = MediaCache::offline(PathBuf::from("."));
        let (mut lay, mut pass) = layout_begin(&doc, &print, geometry.width);
        let mut paginator = Paginator::new();
        let mut sliced: Vec<Page> = Vec::new();
        let mut done = false;
        while !done {
            for _ in 0..stride {
                done = done || layout_step(&doc, &theme(), fonts, &mut media, &print, &mut lay, &mut pass);
            }
            sliced.extend(paginator.advance(&doc, &lay, &geometry, done));
        }
        let pages = paginate(&doc, &lay, &geometry);
        prop_assert!(sliced == pages, "the pages of a growing layout");
        let content = DocY::from(geometry.content_height());
        let heading = |block: usize| matches!(doc.blocks[block].kind, BlockKind::Heading { .. });
        let breaks = |block: &usize| matches!(doc.blocks[*block].kind, BlockKind::PageBreak);
        // The pieces of a page, each with its top and its block.
        let pieces = |page: &Page| {
            let runs = lay.runs[page.runs.clone()].iter().map(|run| (run.y, run.block, false));
            let images = page.images.iter().map(|image| (image.y, image.block, image.src().is_some() || image.diagram_block().is_some()));
            let mut all: Vec<(DocY, usize, bool)> = runs.chain(images).collect();
            all.sort_by(|a, b| a.0.total_cmp(&b.0));
            all
        };
        // The page before: its top, the block it ends on, and whether it
        // is made of headings alone.
        let mut before: Option<(DocY, usize, bool)> = None;
        for page in &pages {
            let here = pieces(page);
            if let (Some(first), Some(last)) = (here.iter().map(|one| one.1).min(), here.iter().map(|one| one.1).max()) {
                prop_assert!(!(first..last).any(|block| breaks(&block)), "a page goes over a page break");
            }
            if let (Some((top, end, alone)), Some(first)) = (before, here.first()) {
                if heading(end) && first.2 && !(end..first.1).any(|block| breaks(&block)) {
                    prop_assert!(alone && first.0 - top > content / 2.0, "a page ends on the heading of a drawing");
                }
            }
            if let Some(last) = here.last() {
                before = Some((page.top, last.1, here.iter().all(|one| heading(one.1))));
            }
        }
    });
    assert!(drawn.get() > 0 && refused.get() > 0);
}
