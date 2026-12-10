//! The view while a big file is measured.
//!
//! A code or text file is one block, and its layout answers for a place
//! only once the measure has reached it: until then a jump to the end,
//! to a far line, or a zoom step far down the file shows an empty page.
//! The place the view is going to is known all the while, as a line and
//! where it stands in the window. A preview is the lines around that
//! line, laid out as a small document of their own by the ordinary
//! layout and painted in the page's place, without line numbers, as
//! the page has none while its block is measured. Its positions are read
//! by its own paint and, for the rows inside one piece of a very long
//! line, by a landing (`row_in_piece`): the file's layout and its
//! measure are as they are without it.

use std::ops::Range;
use std::sync::Arc;

use crate::doc::images::MediaCache;
use crate::doc::model::{Block, BlockKind, Document};
use crate::edit::caret;
use crate::layout::{layout, DocY, LayoutDoc, ViewConfig};
use crate::paint::scroll;
use crate::style::fonts::FontStore;
use crate::style::theme::Theme;

/// Some lines of a file of one block, as a document and its layout.
/// Source offsets mean in it what they mean in the file, so a landing
/// is computed on it by the functions that compute it on the file.
pub struct Preview {
    pub doc: Document,
    pub lay: LayoutDoc,
    /// The rows of the file the preview holds.
    pub rows: Range<usize>,
    /// The source bytes it holds of its one row, when that row is a
    /// line longer than `LONG_LINE` shown by some of its pieces.
    pub piece: Option<Range<usize>>,
}

/// The rows a preview holds to show `row` anywhere in a window `view_h`
/// tall, each row `row_h` or more: two windows of rows above and three
/// below a start that moves a window at a time, so that the view can
/// scroll a little without a new preview.
pub fn rows_around(total: usize, row: usize, view_h: f32, row_h: f32) -> Range<usize> {
    let screen = (view_h / row_h.max(1.0)).ceil() as usize + 2;
    let row = row.min(total.saturating_sub(1));
    let from = row - row % screen;
    from.saturating_sub(2 * screen)..(from + 3 * screen).min(total)
}

/// How many pieces of a line longer than `LONG_LINE` a preview holds
/// before the piece of its place and after it, for a window `view_h`
/// tall and `width` wide whose rows are `row_h` tall: enough to fill
/// the window above the place and below it. A piece is taken as 4 KB,
/// the least an edit leaves, and a character as a quarter of a row's
/// height wide, less than any face draws, so the count errs on more
/// pieces. Fifteen pieces at most, the preview's `MOST_BYTES`.
pub fn pieces_for(view_h: f32, row_h: f32, width: f32) -> (usize, usize) {
    let row_h = row_h.max(1.0);
    let rows_a_piece = (4096.0 * 0.25 * row_h / width.max(1.0)).max(1.0);
    let screens = (view_h / row_h / rows_a_piece).ceil().max(1.0) as usize;
    (screens.min(5), (screens + 1).min(9))
}

/// The most text a preview lays out. Five windows of ordinary lines
/// are a few tens of kilobytes.
const MOST_BYTES: usize = 128 * 1024;

/// The preview of `rows` of `doc`, a code or text file whose one block
/// reads its lines in the source. None for any other document, and for
/// rows of more than `MOST_BYTES` of text.
pub fn build(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    width: f32,
    rows: Range<usize>,
) -> Option<Preview> {
    if !(doc.code_file || doc.plain_file) {
        return None;
    }
    let [block] = &doc.blocks[..] else {
        return None;
    };
    let BlockKind::CodeBlock {
        language,
        lines,
        highlights,
        ..
    } = &block.kind
    else {
        return None;
    };
    if !lines.is_verbatim() || rows.is_empty() || rows.end > lines.len() {
        return None;
    }
    // Each row is shaped here, on the window's thread, in one go: rows
    // of very long lines would hold the window longer than the empty
    // page they replace is worth.
    let bytes = lines.line_range(rows.end - 1)?.end - lines.line_range(rows.start)?.start;
    if bytes > MOST_BYTES {
        return None;
    }
    let colored = rows.start..rows.end.min(highlights.len());
    let part = Document {
        blocks: vec![Block {
            quote_depth: block.quote_depth,
            alert: block.alert,
            // The block's own range: an offset of the file finds the
            // block here as it does there.
            range: block.range.clone(),
            centered: block.centered,
            right: block.right,
            left: block.left,
            details: block.details,
            kind: BlockKind::CodeBlock {
                language: language.clone(),
                lines: lines.window(rows.clone()),
                highlights: highlights
                    .get(colored)
                    .map(<[_]>::to_vec)
                    .unwrap_or_default(),
                exact: 0,
            },
        }],
        source: Arc::clone(&doc.source),
        code_file: doc.code_file,
        plain_file: doc.plain_file,
        ..Document::default()
    };
    let lay = layout(&part, theme, fonts, media, cfg, width);
    Some(Preview {
        doc: part,
        lay,
        rows,
        piece: None,
    })
}

/// The preview of some pieces of row `row` of `doc`, a line longer than
/// `LONG_LINE`: the source bytes `bytes`, which start and end where
/// pieces of the line do (`scroll::pieces_around`). The layout cuts a
/// line from its start by its text, so the pieces of the preview are
/// those of the file. A file of one very long line has no rows around
/// a place to show, and its one row is far more than `MOST_BYTES`.
/// None for a document `build` refuses.
#[allow(clippy::too_many_arguments)]
pub fn build_pieces(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    width: f32,
    row: usize,
    bytes: Range<usize>,
) -> Option<Preview> {
    if !(doc.code_file || doc.plain_file) {
        return None;
    }
    let [block] = &doc.blocks[..] else {
        return None;
    };
    let BlockKind::CodeBlock {
        language, lines, ..
    } = &block.kind
    else {
        return None;
    };
    let line = lines.line_range(row)?;
    if !lines.is_verbatim()
        || bytes.is_empty()
        || bytes.len() > MOST_BYTES
        || bytes.start < line.start
        || bytes.end > line.end
    {
        return None;
    }
    let part = Document {
        blocks: vec![Block {
            quote_depth: block.quote_depth,
            alert: block.alert,
            range: block.range.clone(),
            centered: block.centered,
            right: block.right,
            left: block.left,
            details: block.details,
            kind: BlockKind::CodeBlock {
                language: language.clone(),
                // A long line has no colors.
                lines: lines.part(bytes.clone()),
                highlights: Vec::new(),
                exact: 0,
            },
        }],
        source: Arc::clone(&doc.source),
        code_file: doc.code_file,
        plain_file: doc.plain_file,
        ..Document::default()
    };
    let lay = layout(&part, theme, fonts, media, cfg, width);
    Some(Preview {
        doc: part,
        lay,
        rows: row..row + 1,
        piece: Some(bytes),
    })
}

/// Some blocks of a page as a document and its layout: what the view
/// shows of a place while the pass has not reached it. A block keeps
/// its range of the source, so a place of the page (`TopPlace`) is
/// read in the part as it is read in the page.
pub struct PagePart {
    pub doc: Document,
    pub lay: LayoutDoc,
    /// The blocks of the page it holds, as the page's model numbers
    /// them, in the order of the source.
    pub blocks: Vec<usize>,
}

impl PagePart {
    /// The top of block `block` of the page in the part's layout.
    fn top_of(&self, block: usize) -> Option<DocY> {
        let index = self.blocks.binary_search(&block).ok()?;
        self.lay.block_span(index).map(|span| span.start)
    }
}

/// The part of a page around `place`, for a view `view_h` tall: the
/// block of the place, the block before it and the blocks after it
/// until they fill the view. The blocks are taken in `order`, the
/// order the pass places the page in (`LayoutPass::order`): a run of
/// the source's blocks would show a footnote where the file declares
/// it.
///
/// The first block of a part stands under the margin of a page's top,
/// and the last one above the margin of its end, where the page has
/// their neighbors. So the part holds a block above the view and one
/// that starts under it, unless the page starts or ends there. Where
/// the page ends inside the view, the view shows the end of the page,
/// and the part grows upward until it fills the view.
///
/// None for a file of lines or a comic, for a place the page does not
/// show, and for more than `MOST_BYTES` of text.
#[allow(clippy::too_many_arguments)]
pub fn build_page(
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    width: f32,
    order: &[usize],
    place: &scroll::TopPlace,
    view_h: f32,
) -> Option<PagePart> {
    if doc.code_file || doc.plain_file || doc.comic_file {
        return None;
    }
    let top = doc.block_at_offset(place.offset)?;
    let seat = order.iter().position(|&block| block == top)?;
    // A block is a row or more: a view of blocks fills the view where
    // each is one row, and the count doubles where they do not.
    let row_h = cfg.measures.row(cfg.body_size * cfg.zoom);
    let screen = (view_h / row_h.max(1.0)).ceil() as usize + 2;
    let (mut above, mut below) = (1, screen);
    loop {
        let from = seat.saturating_sub(above);
        let to = (seat + 1 + below).min(order.len());
        let bytes: usize = order[from..to]
            .iter()
            .map(|&block| doc.blocks[block].range.len())
            .sum();
        if bytes > MOST_BYTES {
            return None;
        }
        // The layout orders the blocks of the part as it orders those
        // of the page, and a place finds its block by the ranges, which
        // go up with the model's numbers.
        let mut blocks = order[from..to].to_vec();
        blocks.sort_unstable();
        let part = Document {
            blocks: blocks
                .iter()
                .map(|&block| doc.blocks[block].clone())
                .collect(),
            source: Arc::clone(&doc.source),
            details: doc.details.clone(),
            abbreviations: doc.abbreviations.clone(),
            ..Document::default()
        };
        let lay = layout(&part, theme, fonts, media, cfg, width);
        let part = PagePart {
            doc: part,
            lay,
            blocks,
        };
        let at = place.scroll(&part.lay, &part.doc)?;
        let shown = scroll::clamp(at, part.lay.height, view_h);
        let over = from == 0 || part.top_of(order[from + 1])? <= shown;
        let under = to == order.len() || part.top_of(order[to - 1])? >= shown + DocY::from(view_h);
        match (over, under) {
            (true, true) => return Some(part),
            (_, false) => below *= 2,
            (false, true) => above = 2 * above + screen,
        }
    }
}

/// How far under the top of its piece the row of `offset` stands, in a
/// line longer than `LONG_LINE` of a code or text file. The block table
/// knows where a piece stands and not the rows inside it, over a
/// hundred of them in a window 1000 wide: a landing on a row the layout
/// does not hold adds this distance to the table's answer. The piece is
/// laid out alone, as the file's layout shapes it. None for a place in
/// any other line, and for a document `build_pieces` refuses.
#[allow(clippy::too_many_arguments)]
pub fn row_in_piece(
    doc: &Document,
    lay: &LayoutDoc,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    cfg: &ViewConfig,
    width: f32,
    offset: usize,
) -> Option<DocY> {
    let (from, to) = scroll::offset_piece(lay, doc, offset)?;
    let row = scroll::source_row(doc, 0, offset);
    let piece = build_pieces(doc, theme, fonts, media, cfg, width, row, from..to)?;
    let top = scroll::offset_top(&piece.lay, &piece.doc, offset)?;
    let inside = caret::row_top(&piece.lay, &piece.doc, offset)? - top;
    debug_assert!(
        (0.0..piece.lay.height).contains(&inside),
        "a row {inside} under the top of a piece {} tall",
        piece.lay.height
    );
    Some(inside)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::load;
    use crate::paint::band_numbered;
    use std::path::PathBuf;

    fn text() -> String {
        let mut text = String::new();
        for i in 0..3000 {
            match i % 9 {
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
                _ => text.push_str(&format!("fn f{i}() {{ call({i}, {}); }}\n", i * 7)),
            }
        }
        text
    }

    /// The page painted at the place of `row`, `below` under the top of
    /// a window of 1000 by 600, from a layout and its document.
    fn painted(
        lay: &LayoutDoc,
        doc: &Document,
        fonts: &mut FontStore,
        row: usize,
        below: f32,
    ) -> Vec<u32> {
        let theme = Theme::default_dark();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let top = lay.approx_top(0, row).unwrap();
        let y = scroll::clamp(top - DocY::from(below), lay.height, 600.0);
        band_numbered(
            lay,
            doc,
            &theme,
            fonts,
            &mut media,
            &[],
            None,
            scroll::frame_offset(y),
            1000,
            600,
        )
    }

    #[test]
    fn a_preview_paints_what_the_settled_page_paints_at_the_same_place() {
        let dir = std::env::temp_dir().join("oryx-preview");
        std::fs::create_dir_all(&dir).unwrap();
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        for name in ["preview.rs", "preview.txt"] {
            let path = dir.join(name);
            std::fs::write(&path, text()).unwrap();
            let doc = load::open(&path, None).unwrap().document;
            let cfg = ViewConfig::default();
            let full = layout(&doc, &theme, &mut fonts, &mut media, &cfg, 1000.0);
            let row_h =
                crate::layout::metrics::LINE_HEIGHT * crate::layout::line_face(&doc, &cfg).1;
            for row in [0, 37, 1500, 1503, 2990, 2999] {
                let rows = rows_around(3000, row, 600.0, row_h);
                assert!(rows.contains(&row), "{rows:?} holds {row}");
                let preview = build(
                    &doc,
                    &theme,
                    &mut fonts,
                    &mut media,
                    &cfg,
                    1000.0,
                    rows.clone(),
                )
                .unwrap();
                assert_eq!(preview.rows, rows);
                for below in [0.0, 137.0, 570.0] {
                    let page = painted(&full, &doc, &mut fonts, row, below);
                    let part = painted(
                        &preview.lay,
                        &preview.doc,
                        &mut fonts,
                        row - rows.start,
                        below,
                    );
                    let differ = page.iter().zip(&part).filter(|(a, b)| a != b).count();
                    assert_eq!(differ, 0, "{name} row {row} below {below}");
                }
            }
        }
    }

    /// A file of one line of 400 KB: the preview of four pieces of it
    /// paints what the file's own layout paints at the same place, at
    /// the top of a piece and inside one.
    #[test]
    fn a_preview_of_pieces_paints_what_the_settled_page_paints_there() {
        let dir = std::env::temp_dir().join("oryx-preview-pieces");
        std::fs::create_dir_all(&dir).unwrap();
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig::default();
        let line: String = (0..60_000).map(|i| format!("word{i} ")).collect();
        for name in ["pieces.json", "pieces.txt"] {
            let path = dir.join(name);
            std::fs::write(&path, format!("{line}\n")).unwrap();
            let doc = load::open(&path, None).unwrap().document;
            let full = layout(&doc, &theme, &mut fonts, &mut media, &cfg, 1000.0);
            assert!(build(&doc, &theme, &mut fonts, &mut media, &cfg, 1000.0, 0..1).is_none());
            for at in [0, 9_000, line.len() / 2, line.len() - 5] {
                let bytes = scroll::pieces_around(&full, &doc, at, 1, 2).expect("a long line");
                assert!(bytes.contains(&at) && bytes.len() <= 4 * 8192, "{bytes:?}");
                let preview = build_pieces(
                    &doc,
                    &theme,
                    &mut fonts,
                    &mut media,
                    &cfg,
                    1000.0,
                    0,
                    bytes.clone(),
                )
                .unwrap();
                assert_eq!(preview.piece, Some(bytes.clone()));
                for below in [0.0_f32, -300.0, -1500.0] {
                    // The same place on both: so far under the top of
                    // the piece holding `at`.
                    let place = |lay: &LayoutDoc, doc: &Document| {
                        let top = scroll::offset_top(lay, doc, at).unwrap();
                        scroll::frame_offset(scroll::clamp(
                            top - DocY::from(below),
                            lay.height,
                            600.0,
                        ))
                    };
                    let mut paint = |lay: &LayoutDoc, doc: &Document| {
                        let y = place(lay, doc);
                        band_numbered(
                            lay,
                            doc,
                            &theme,
                            &mut fonts,
                            &mut media,
                            &[],
                            None,
                            y,
                            1000,
                            600,
                        )
                    };
                    let page = paint(&full, &doc);
                    let part = paint(&preview.lay, &preview.doc);
                    // The pages differ where the view passes the pieces
                    // the preview holds; these places do not.
                    let top = scroll::offset_top(&preview.lay, &preview.doc, at).unwrap()
                        - DocY::from(below);
                    if top + 600.0 <= preview.lay.height && top >= 0.0 {
                        let differ = page.iter().zip(&part).filter(|(a, b)| a != b).count();
                        assert_eq!(differ, 0, "{name} at {at} below {below}");
                    }
                }
            }
        }
    }

    /// The pieces of a preview fill a window above and below their
    /// place: one and two in a window of 1000 by 600, more in a tall
    /// and wide one, where four would leave a third of it blank.
    #[test]
    fn the_pieces_of_a_preview_fill_a_tall_window() {
        assert_eq!(pieces_for(600.0, 30.0, 1000.0), (1, 2));
        let (before, after) = pieces_for(2100.0, 25.5, 3840.0);
        assert!(
            before >= 4 && after >= 5 && before + after < 15,
            "{before} {after}"
        );
        let dir = std::env::temp_dir().join("oryx-preview-tall");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tall.txt");
        let line: String = (0..80_000).map(|i| format!("word{i} ")).collect();
        std::fs::write(&path, format!("{line}\n")).unwrap();
        let doc = load::open(&path, None).unwrap().document;
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig {
            body_size: 17.0,
            ..ViewConfig::default()
        };
        let (width, view_h) = (3840.0, 2100.0);
        let full = layout(&doc, &theme, &mut fonts, &mut media, &cfg, width);
        let row_h = crate::layout::metrics::LINE_HEIGHT * crate::layout::line_face(&doc, &cfg).1;
        let (before, after) = pieces_for(view_h, row_h, width);
        for at in [line.len() / 2, line.len() - 5] {
            let bytes = scroll::pieces_around(&full, &doc, at, before, after).unwrap();
            assert!(bytes.len() <= 128 * 1024, "{}", bytes.len());
            let preview =
                build_pieces(&doc, &theme, &mut fonts, &mut media, &cfg, width, 0, bytes).unwrap();
            let top = scroll::offset_top(&preview.lay, &preview.doc, at).unwrap();
            // A window of text above the place, and one below it
            // unless the line ends there.
            assert!(top >= DocY::from(view_h), "{top} above the place at {at}");
            if at < line.len() - 5 {
                assert!(
                    preview.lay.height - top >= DocY::from(view_h),
                    "below the place at {at}"
                );
            }
        }
    }

    #[test]
    fn rows_of_very_long_lines_have_no_preview() {
        let dir = std::env::temp_dir().join("oryx-preview-long");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("long.rs");
        let line = format!("{}\n", "x".repeat(40_000));
        std::fs::write(&path, line.repeat(8)).unwrap();
        let doc = load::open(&path, None).unwrap().document;
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig::default();
        assert!(build(&doc, &theme, &mut fonts, &mut media, &cfg, 1000.0, 0..8).is_none());
        assert!(build(&doc, &theme, &mut fonts, &mut media, &cfg, 1000.0, 0..3).is_some());
    }

    #[test]
    fn a_page_of_several_blocks_has_no_preview() {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let doc = crate::doc::markdown::parse("# Title\n\ntext\n\n```\ncode\n```\n");
        let cfg = ViewConfig::default();
        assert!(build(&doc, &theme, &mut fonts, &mut media, &cfg, 1000.0, 0..1).is_none());
    }

    /// The pixels of `part` that are neither the page's pixel there
    /// nor the page's pixel one row above or under, in frames of 1000
    /// by 600.
    fn beyond_a_row(page: &[u32], part: &[u32]) -> usize {
        let (w, h) = (1000, 600);
        let mut count = 0;
        for row in 0..h {
            for x in 0..w {
                let mine = part[row * w + x];
                let near = mine == page[row * w + x]
                    || (row > 0 && mine == page[(row - 1) * w + x])
                    || (row + 1 < h && mine == page[(row + 1) * w + x]);
                if !near {
                    count += 1;
                }
            }
        }
        count
    }

    /// A page laid out whole at a width of 1000, and the order its
    /// pass placed it in.
    fn whole(
        doc: &Document,
        theme: &Theme,
        fonts: &mut FontStore,
        media: &mut MediaCache,
        cfg: &ViewConfig,
    ) -> (LayoutDoc, Vec<usize>) {
        let (mut full, mut pass) = crate::layout::layout_begin(doc, cfg, 1000.0);
        crate::layout::layout_more(doc, theme, fonts, media, cfg, &mut full, &mut pass, None);
        (full, pass.order().to_vec())
    }

    /// Asserts that the part of `doc` around `place` shows what the
    /// page laid out whole (`full`, placed in `order`) shows where the
    /// place lands: each block that crosses the view stands as far
    /// under its top edge and is as tall, and the frame is the page's.
    /// The part and the page are a part of a pixel apart, so the part
    /// is painted with the page's part of a pixel, and a row that
    /// stands on a whole pixel can still fall a pixel higher or lower.
    #[allow(clippy::too_many_arguments)]
    fn assert_same_view(
        doc: &Document,
        theme: &Theme,
        fonts: &mut FontStore,
        media: &mut MediaCache,
        cfg: &ViewConfig,
        full: &LayoutDoc,
        order: &[usize],
        place: &scroll::TopPlace,
        what: &str,
    ) {
        let (width, view_h) = (1000.0_f32, 600.0_f32);
        // Where the place lands on the page: at the end of the page
        // when the page ends inside the view.
        let y = place.scroll(full, doc).expect("the page answers");
        let y = scroll::clamp(y, full.height, view_h);
        let part = build_page(doc, theme, fonts, media, cfg, width, order, place, view_h)
            .unwrap_or_else(|| panic!("{what}: no part"));
        let at = place
            .scroll(&part.lay, &part.doc)
            .expect("the part answers");
        let at = scroll::clamp(at, part.lay.height, view_h);
        assert!(
            at + DocY::from(view_h) <= part.lay.height,
            "{what}: the part fills the view"
        );
        let mut crossing = 0;
        for (index, &block) in part.blocks.iter().enumerate() {
            let mine = part.lay.block_span(index).expect("a placed block");
            if mine.end <= at || mine.start >= at + DocY::from(view_h) {
                continue;
            }
            crossing += 1;
            let theirs = full.block_span(block).expect("a placed block");
            let (below, height) = (mine.start - at, mine.end - mine.start);
            let (page_below, page_height) = (theirs.start - y, theirs.end - theirs.start);
            assert!(
                (below - page_below).abs() < 0.01 && (height - page_height).abs() < 0.01,
                "{what}: block {block} is {below} under the edge and {height} tall, \
                 {page_below} and {page_height} on the page"
            );
        }
        assert!(crossing > 0, "{what}: a block crosses the view");
        let phase = y - scroll::frame_offset(y);
        let mut paint = |lay: &LayoutDoc, doc: &Document, top: DocY| {
            band_numbered(
                lay,
                doc,
                theme,
                fonts,
                media,
                &[],
                None,
                top,
                width as u32,
                view_h as u32,
            )
        };
        let page = paint(full, doc, scroll::frame_offset(y));
        let picture = paint(&part.lay, &part.doc, at - phase);
        assert_eq!(beyond_a_row(&page, &picture), 0, "{what}");
    }

    /// The part of a page around a place shows what the page shows
    /// there, at places down two pages of the tests, at three
    /// settings. The last place is the end of the page.
    #[test]
    fn the_part_of_a_page_shows_what_the_page_shows_at_the_same_place() {
        use crate::layout::metrics;
        use crate::paint::scroll::TopPlace;
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(root.clone());
        let configs = [
            ViewConfig::default(),
            ViewConfig {
                zoom: 1.3125,
                body_size: 15.0,
                code_size: 15.0,
                justify: true,
                measures: metrics::Measures::spaced(80),
                ..ViewConfig::default()
            },
            ViewConfig {
                zoom: 1.1,
                measures: metrics::Measures::spaced(200),
                ..ViewConfig::default()
            },
            // The front matter that opens `tour.md`, out of the page
            // and as its lines: the part has the page's look.
            ViewConfig {
                front_matter: crate::layout::FrontMatterLook::Hidden,
                ..ViewConfig::default()
            },
            ViewConfig {
                front_matter: crate::layout::FrontMatterLook::Text,
                ..ViewConfig::default()
            },
        ];
        for file in ["tests/fixtures/tour.md", "tests/fixtures/sample-github.md"] {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let doc = crate::doc::markdown::parse(text.as_str());
            for (setting, cfg) in configs.iter().enumerate() {
                let (full, order) = whole(&doc, &theme, &mut fonts, &mut media, cfg);
                let span = (full.height - 600.0).max(0.0);
                let places = 26;
                let mut read = 0;
                for i in 0..=places {
                    let y = (span * DocY::from(i + 1) / DocY::from(places + 1)
                        + 0.37 * DocY::from(i))
                    .min(span);
                    let Some(place) = TopPlace::of(&full, &doc, y) else {
                        continue;
                    };
                    let what = format!("{file}, setting {setting}, place {i} at {y}");
                    assert_same_view(
                        &doc, &theme, &mut fonts, &mut media, cfg, &full, &order, &place, &what,
                    );
                    read += 1;
                }
                assert!(
                    read >= places,
                    "{file}, setting {setting}: {read} places read"
                );
            }
        }
    }

    /// A place near the end of a page that a step makes shorter: the
    /// page ends inside the view, which then shows the end of the
    /// page, and so does the part, grown upward.
    #[test]
    fn the_part_of_a_page_that_got_shorter_shows_the_end_of_the_page() {
        use crate::layout::metrics;
        use crate::paint::scroll::TopPlace;
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(root.clone());
        let tall = ViewConfig {
            zoom: 1.25,
            measures: metrics::Measures::spaced(200),
            ..ViewConfig::default()
        };
        let short = ViewConfig {
            measures: metrics::Measures::spaced(40),
            ..ViewConfig::default()
        };
        for file in ["tests/fixtures/tour.md", "tests/fixtures/sample-github.md"] {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let doc = crate::doc::markdown::parse(text.as_str());
            let (before, _) = whole(&doc, &theme, &mut fonts, &mut media, &tall);
            let (full, order) = whole(&doc, &theme, &mut fonts, &mut media, &short);
            let span = (before.height - 600.0).max(0.0);
            let mut at_the_end = 0;
            for back in [0.0, 40.0, 150.0, 290.0, 480.0] {
                let place = TopPlace::of(&before, &doc, span - back).expect("a place");
                let lands = place.scroll(&full, &doc).expect("the page answers");
                if !scroll::reached(lands, full.height, 600.0) {
                    at_the_end += 1;
                }
                let what = format!("{file}, {back} above the end");
                assert_same_view(
                    &doc, &theme, &mut fonts, &mut media, &short, &full, &order, &place, &what,
                );
            }
            assert!(at_the_end >= 3, "{file}: {at_the_end} places past the end");
        }
    }

    /// A part is not built for a file of lines, which has the preview
    /// of its rows, nor for a place inside more text than a preview
    /// lays out.
    #[test]
    fn a_file_of_lines_and_a_block_too_long_have_no_part() {
        use crate::paint::scroll::TopPlace;
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let cfg = ViewConfig::default();
        let paragraphs: String = (0..200).map(|n| format!("Paragraph {n}.\n\n")).collect();
        let long = format!("{paragraphs}{}\n\n{paragraphs}", "word ".repeat(30_000));
        let page = crate::doc::markdown::parse(long.as_str());
        let (full, order) = whole(&page, &theme, &mut fonts, &mut media, &cfg);
        let inside = full.block_span(200).expect("the long block").start + 5000.0;
        for (y, built) in [(1000.0, true), (inside, false)] {
            let place = TopPlace::of(&full, &page, y).expect("a place");
            let part = build_page(
                &page, &theme, &mut fonts, &mut media, &cfg, 1000.0, &order, &place, 600.0,
            );
            assert_eq!(part.is_some(), built, "the page at {y}");
        }

        let dir = std::env::temp_dir().join("oryx-preview-page");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lines.txt");
        std::fs::write(&path, text()).unwrap();
        let lines = load::open(&path, None).unwrap().document;
        let (full, order) = whole(&lines, &theme, &mut fonts, &mut media, &cfg);
        let place = TopPlace::of(&full, &lines, 5000.0).expect("a place");
        let part = build_page(
            &lines, &theme, &mut fonts, &mut media, &cfg, 1000.0, &order, &place, 600.0,
        );
        assert!(part.is_none(), "a file of lines");
    }

    #[test]
    fn the_rows_of_a_preview_stay_the_same_while_the_row_moves_a_little() {
        let a = rows_around(100_000, 5000, 600.0, 30.0);
        let b = rows_around(100_000, 5003, 600.0, 30.0);
        assert_eq!(a, b);
        assert!(a.start <= 5000 - 22 && a.end >= 5003 + 22);
        assert_eq!(rows_around(10, 9, 600.0, 30.0), 0..10);
        assert_eq!(rows_around(0, 0, 600.0, 30.0), 0..0);
    }
}
