//! Cutting one tall column into pages. Pure: layout and page geometry in,
//! a list of pages out, with no fonts and no PDF anywhere near it.

use std::collections::HashMap;
use std::ops::Range;

use crate::doc::model::{BlockKind, Document};
use crate::export::PageGeometry;
use crate::layout::{
    code_framed, metrics, DecoRect, DocY, ImagePlace, LayoutDoc, MathGlyph, Placed,
};

/// Float slack for comparing positions that arithmetic should have made
/// equal.
const SLACK: DocY = 0.01;

/// One page: where it starts in document coordinates, the runs, images
/// and math glyphs it carries, and its rectangles already split at the
/// break.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub top: DocY,
    /// Where this page's content ends. Not the next page's top: a code
    /// panel continued overleaf keeps its inner padding at both edges, so
    /// the two pages each carry a little of the same rectangle.
    pub bottom: DocY,
    pub runs: Range<usize>,
    pub images: Vec<ImagePlace>,
    pub rects: Vec<DecoRect>,
    pub math: Vec<MathGlyph>,
}

/// One thing a page can hold whole: a visual line, an image, an equation,
/// or a line with an image or equation sitting in it. Pieces that overlap
/// vertically belong to the same item, which keeps a raised footnote
/// reference with the words it follows, an inline badge or equation with
/// its sentence, and a table row's cells together. An item is atomic, so
/// nothing here is ever cut in half.
struct Item {
    runs: Range<usize>,
    images: Vec<usize>,
    math: Range<usize>,
    top: DocY,
    bottom: DocY,
}

impl Item {
    /// The block an item belongs to, read from its first piece: an item
    /// has one at least.
    fn block(&self, layout: &LayoutDoc) -> usize {
        if !self.runs.is_empty() {
            return layout.runs[self.runs.start].block;
        }
        if !self.math.is_empty() {
            return layout.math_glyphs[self.math.start].block;
        }
        layout.images[self.images[0]].block
    }

    /// Whether an item is a picture, a row of pictures or a diagram, with
    /// no text beside it. It is not a line, and a page can show it
    /// smaller.
    fn is_drawn(&self, layout: &LayoutDoc) -> bool {
        let drawn = |image: &usize| !matches!(layout.images[*image].what, Placed::Note { .. });
        self.runs.is_empty() && self.math.is_empty() && self.images.iter().all(drawn)
    }

    /// Whether an item is a line of a code block in its panel. A diagram
    /// and the line under a panel are of a code block and have no run.
    fn in_panel(&self, doc: &Document, layout: &LayoutDoc) -> bool {
        code_framed(doc)
            && !self.runs.is_empty()
            && matches!(
                doc.blocks[self.block(layout)].kind,
                BlockKind::CodeBlock { .. }
            )
    }
}

/// Every run, image and math glyph, in document order, grouped into items.
fn items(layout: &LayoutDoc) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    group_into(layout, &mut out, &mut 0, &mut 0, &mut 0);
    out
}

/// The grouping core, resumable: continues from where the cursors
/// stopped, growing the last item where new pieces overlap it. On equal
/// tops a run wins over an image, an image over a math glyph, so the
/// order is deterministic whatever the growth cadence.
fn group_into(
    layout: &LayoutDoc,
    out: &mut Vec<Item>,
    run_seen: &mut usize,
    image_seen: &mut usize,
    math_seen: &mut usize,
) {
    #[derive(Clone, Copy, PartialEq)]
    enum Take {
        Run,
        Image,
        Math,
    }
    let (mut run, mut image, mut math) = (*run_seen, *image_seen, *math_seen);
    loop {
        let mut take: Option<(DocY, Take)> = None;
        if let Some(r) = layout.runs.get(run) {
            take = Some((r.y, Take::Run));
        }
        if let Some(i) = layout.images.get(image) {
            if !take.is_some_and(|(top, _)| top <= i.y) {
                take = Some((i.y, Take::Image));
            }
        }
        if let Some(g) = layout.math_glyphs.get(math) {
            if !take.is_some_and(|(top, _)| top <= g.top) {
                take = Some((g.top, Take::Math));
            }
        }
        let Some((_, take)) = take else {
            break;
        };
        match take {
            Take::Run => {
                let piece = &layout.runs[run];
                let bottom = piece.y + DocY::from(layout.measures().row(piece.size));
                match out.last_mut() {
                    Some(item) if piece.y < item.bottom - SLACK => {
                        item.runs.end = run + 1;
                        item.top = item.top.min(piece.y);
                        item.bottom = item.bottom.max(bottom);
                    }
                    _ => out.push(Item {
                        runs: run..run + 1,
                        images: Vec::new(),
                        math: math..math,
                        top: piece.y,
                        bottom,
                    }),
                }
                run += 1;
            }
            Take::Image => {
                let piece = &layout.images[image];
                let bottom = piece.y + DocY::from(piece.height);
                match out.last_mut() {
                    Some(item) if piece.y < item.bottom - SLACK => {
                        item.images.push(image);
                        item.top = item.top.min(piece.y);
                        item.bottom = item.bottom.max(bottom);
                    }
                    _ => out.push(Item {
                        runs: run..run,
                        images: vec![image],
                        math: math..math,
                        top: piece.y,
                        bottom,
                    }),
                }
                image += 1;
            }
            Take::Math => {
                let piece = &layout.math_glyphs[math];
                match out.last_mut() {
                    Some(item) if piece.top < item.bottom - SLACK => {
                        item.math.end = math + 1;
                        item.top = item.top.min(piece.top);
                        item.bottom = item.bottom.max(piece.bottom);
                    }
                    _ => out.push(Item {
                        runs: run..run,
                        images: Vec::new(),
                        math: math..math + 1,
                        top: piece.top,
                        bottom: piece.bottom,
                    }),
                }
                math += 1;
            }
        }
    }
    *run_seen = run;
    *image_seen = image;
    *math_seen = math;
}

/// Grows each item to cover the decoration that belongs to it and hangs
/// below its text: a table row's stripe carries padding under its cells,
/// and a code block's panel closes one padding below its last line. The
/// fit is measured against these, so nothing reaches into the margin the
/// page number sits in. A row band taller than the content box is left
/// alone: it can never travel whole, so its lines flow like a
/// paragraph's instead of dripping one to a page.
fn extend_items(doc: &Document, layout: &LayoutDoc, content: f32, items: &mut [Item]) {
    for index in 0..items.len() {
        let bottom = extended_bottom(doc, layout, content, &items[index], items.get(index + 1));
        items[index].bottom = bottom;
    }
}

/// One item's extended bottom over its raw shaped one, the value the
/// fit is measured against. `next` is the item after it, none for the
/// document's last item.
fn extended_bottom(
    doc: &Document,
    layout: &LayoutDoc,
    content: f32,
    item: &Item,
    next: Option<&Item>,
) -> DocY {
    let block = item.block(layout);
    let mut bottom = item.bottom;
    let row = layout
        .table_rows
        .partition_point(|band| band.top <= item.top + SLACK)
        .saturating_sub(1);
    if let Some(band) = layout.table_rows.get(row) {
        let fits = band.bottom - band.top <= DocY::from(content) + SLACK;
        if fits && item.top >= band.top - SLACK && item.top < band.bottom {
            bottom = bottom.max(band.bottom);
        }
    }
    // Every code line reserves the panel's closing padding, not just
    // the block's last: a panel that carries on overleaf closes on
    // this page too, one padding below whichever line ends it. A code
    // or text file draws no panel, so it reserves nothing.
    if item.in_panel(doc, layout) {
        bottom += DocY::from(metrics::CODE_PAD);
    }
    // A run with an Image block is a placeholder's alt text; the box
    // closes one padding below it and the fit carries the border too.
    if !item.runs.is_empty() && matches!(doc.blocks[block].kind, BlockKind::Image { .. }) {
        bottom += DocY::from(metrics::PLACEHOLDER_PAD);
    }
    // The last item of a quote's panel reaches the panel's end, a pad
    // under it: the pad travels with the line it closes, and stays out
    // of the margin. The item after it starts under that end.
    if let Some(end) = layout.panel_end(block) {
        let last = next.is_none_or(|next| next.top >= end - SLACK);
        if last && end > bottom {
            bottom = end;
        }
    }
    bottom
}

/// Where the lines of each block begin and end, so the widow rule costs
/// a lookup rather than a scan.
fn block_spans(layout: &LayoutDoc, items: &[Item]) -> HashMap<usize, (usize, usize)> {
    let mut spans: HashMap<usize, (usize, usize)> = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        if item.is_drawn(layout) {
            continue;
        }
        spans
            .entry(item.block(layout))
            .and_modify(|span| span.1 = index)
            .or_insert((index, index));
    }
    spans
}

/// Block indices of the forced breaks, in order: a book's chapter seams
/// and the page breaks a writer asked for. Empty for most documents.
fn marker_blocks(doc: &Document) -> Vec<usize> {
    doc.blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| {
            matches!(
                block.kind,
                BlockKind::ChapterBreak { .. } | BlockKind::PageBreak
            )
            .then_some(index)
        })
        .collect()
}

/// The forced page break: the first item in `(i, j)` whose block lies in
/// a later chapter than item `i`'s cuts the page there, so every chapter
/// starts fresh. Adjacent markers hold no item between them and collapse
/// to one break; a trailing marker has no item after it and emits
/// nothing. `j` when no chapter seam falls inside the page.
fn forced_break(
    markers: &[usize],
    layout: &LayoutDoc,
    items: &[Item],
    i: usize,
    j: usize,
) -> usize {
    if markers.is_empty() {
        return j;
    }
    let chapter_of = |item: &Item| {
        let block = item.block(layout);
        markers.partition_point(|&m| m <= block)
    };
    let chapter = chapter_of(&items[i]);
    (i + 1..j)
        .find(|&k| chapter_of(&items[k]) > chapter)
        .unwrap_or(j)
}

/// The row band an item is in, when the band fits the content box:
/// such a row travels whole. None for an item outside a table, and in
/// a row taller than the box, whose lines flow. The band is read as
/// `extended_bottom` reads it.
fn whole_row(layout: &LayoutDoc, item: &Item, content: f32) -> Option<usize> {
    let row = layout
        .table_rows
        .partition_point(|band| band.top <= item.top + SLACK)
        .checked_sub(1)?;
    let band = &layout.table_rows[row];
    let fits = band.bottom - band.top <= DocY::from(content) + SLACK;
    (fits && item.top >= band.top - SLACK && item.top < band.bottom).then_some(row)
}

/// Whether a break before item `k` is one of the ones that read badly.
/// The page currently starts at item `i`.
fn rejected(
    doc: &Document,
    layout: &LayoutDoc,
    items: &[Item],
    spans: &HashMap<usize, (usize, usize)>,
    content: f32,
    i: usize,
    k: usize,
) -> bool {
    // A row that fits a page is not cut. The fit never ends a page
    // inside one, since each line of the row reaches the band's bottom
    // (`extended_bottom`). A break that the rule of the lone line moves
    // back, a line at a time, can fall there.
    let row = whole_row(layout, &items[k], content);
    if row.is_some() && row == whole_row(layout, &items[k - 1], content) {
        return true;
    }
    let (previous, next) = (items[k - 1].block(layout), items[k].block(layout));
    // A heading belongs with what it introduces.
    if matches!(doc.blocks[previous].kind, BlockKind::Heading { .. }) {
        return true;
    }
    // A block that splits leaves at least two lines on each side, which
    // means a block of three or fewer lines never splits at all. A
    // picture is not a line: a break is free on each side of it.
    let lines = !items[k - 1].is_drawn(layout) && !items[k].is_drawn(layout);
    if previous == next && lines {
        if let Some((first, last)) = spans.get(&previous) {
            let here = k - (*first).max(i);
            let there = last + 1 - k;
            if here < 2 || there < 2 {
                return true;
            }
        }
    }
    false
}

/// The height left on a page for the pictures or the diagram of item
/// `j`, when the page starts at item `i` and holds headings alone before
/// it. A heading belongs with what it introduces, and a picture can be
/// reduced: one that does not fit under its headings joins their page
/// at this height. None when the headings leave less than half of the
/// page, where the picture would be too small.
fn room_under_headings(
    doc: &Document,
    layout: &LayoutDoc,
    items: &[Item],
    content: f32,
    top: DocY,
    i: usize,
    j: usize,
) -> Option<f32> {
    let drawn = items.get(j).filter(|item| item.is_drawn(layout))?;
    let heading = |item: &Item| {
        matches!(
            doc.blocks[item.block(layout)].kind,
            BlockKind::Heading { .. }
        )
    };
    if i == j || !items[i..j].iter().all(heading) {
        return None;
    }
    let room = content - (drawn.top - top) as f32;
    (room >= content / 2.0).then_some(room)
}

/// Where a page starts, given the first item it carries. Decoration that
/// sits above that item and belongs to it comes too: a continued code
/// panel keeps its inner padding, a table row starts at its band so
/// the stripe is not left behind on the page before, and the first
/// item of a quote's panel starts at the panel's top. `first` marks the
/// document's own first page, whose top backs up over everything drawn
/// above its first item. `before` is the top of the item before this
/// one, none for the document's first item.
fn page_top(
    doc: &Document,
    layout: &LayoutDoc,
    items: &[Item],
    content: f32,
    i: usize,
    first: bool,
    before: Option<DocY>,
) -> DocY {
    let item = &items[i];
    let (mut top, boxed) = item_top(doc, layout, item, content);
    // The first item of a quote's panel is a pad under the panel's top,
    // where the panel's rectangle begins: the page starts there, or the
    // pad is left as a strip of the panel on the page before. The item
    // before this one is above that top.
    if let Some(panel) = layout.panel_top(item.block(layout)) {
        let opens = before.is_none_or(|before| before < panel - SLACK);
        if opens && panel < top {
            top = panel;
        }
    }
    if first && !boxed {
        // Everything above the first item belongs to the first page: a
        // document can open on a panel whose padding sits above its text,
        // and trimming to the item would push it off the sheet.
        top = layout
            .rects
            .iter()
            .map(|rect| rect.y)
            .filter(|y| *y < top)
            .fold(top, DocY::min);
    }
    top
}

/// Where an item's own decoration begins, and whether the item is in a
/// box that opens there, a code panel or the box of a missing picture.
fn item_top(doc: &Document, layout: &LayoutDoc, item: &Item, content: f32) -> (DocY, bool) {
    // A code line starts its page one padding up whether the panel
    // continues or opens fresh here: the rect begins there either way,
    // and a top left past the boundary strands an empty strip of it on
    // the page before. A frameless file has no rect to open, so its
    // page starts at the line.
    if item.in_panel(doc, layout) {
        return (item.top - DocY::from(metrics::CODE_PAD), true);
    }
    // A placeholder's alt text brings its whole box: the border opens
    // one padding above the text.
    let image = matches!(doc.blocks[item.block(layout)].kind, BlockKind::Image { .. });
    if image && !item.runs.is_empty() {
        return (item.top - DocY::from(metrics::PLACEHOLDER_PAD), true);
    }
    let row = layout
        .table_rows
        .partition_point(|band| band.top <= item.top + SLACK)
        .saturating_sub(1);
    let mut top = item.top;
    if let Some(band) = layout.table_rows.get(row) {
        // An over-tall band flows across pages, so a page opening inside
        // it starts at its own first line, not back at the band.
        let fits = band.bottom - band.top <= DocY::from(content) + SLACK;
        if fits && item.top > band.top && item.top < band.bottom {
            top = band.top;
        }
    }
    (top, false)
}

/// Cuts the column into pages. A page holds as many whole items as its
/// content box takes, and starts flush on the first of them, so the
/// layout's own vertical margin never doubles with the page's.
pub fn paginate(doc: &Document, layout: &LayoutDoc, geometry: &PageGeometry) -> Vec<Page> {
    let content = geometry.content_height();
    let mut items = items(layout);
    extend_items(doc, layout, content, &mut items);
    let spans = block_spans(layout, &items);
    let markers = marker_blocks(doc);
    let mut pages: Vec<Page> = Vec::new();
    let mut i = 0;
    let mut cursor = 0;
    let mut math_cursor = 0;
    while i < items.len() {
        let before = i.checked_sub(1).map(|k| items[k].top);
        let top = page_top(doc, layout, &items, content, i, i == 0, before);
        let mut j = i;
        while j < items.len() && items[j].bottom - top <= DocY::from(content) + SLACK {
            j += 1;
        }
        let reduced = room_under_headings(doc, layout, &items, content, top, i, j);
        let reduced = reduced.map(|room| (j, room));
        if reduced.is_some() {
            j += 1;
        }
        // An item taller than the whole content box is placed anyway. It
        // overflows, and the pass moves on instead of stalling here.
        if j == i {
            j = i + 1;
        }
        let forced = forced_break(&markers, layout, &items, i, j);
        if forced < j {
            // A chapter seam is always an acceptable break; the taste
            // rules never move it.
            j = forced;
        } else if j < items.len() {
            let mut candidate = j;
            loop {
                if !rejected(doc, layout, &items, &spans, content, i, candidate) {
                    j = candidate;
                    break;
                }
                // Nothing on this page is an acceptable break, so the
                // natural one stands rather than the page emptying.
                if candidate <= i + 1 {
                    break;
                }
                candidate -= 1;
            }
        }
        let end = items[j - 1].runs.end.max(cursor);
        let math_end = items[j - 1].math.end.max(math_cursor);
        pages.push(Page {
            top,
            bottom: DocY::INFINITY,
            runs: cursor..end,
            images: page_images(doc, layout, &items, i..j, content, reduced),
            rects: Vec::new(),
            math: layout.math_glyphs[math_cursor..math_end].to_vec(),
        });
        cursor = end;
        math_cursor = math_end;
        i = j;
    }
    if pages.is_empty() {
        pages.push(Page {
            top: 0.0,
            bottom: DocY::INFINITY,
            runs: 0..0,
            images: Vec::new(),
            rects: Vec::new(),
            math: Vec::new(),
        });
    }
    close_pages(&items, &mut pages);
    place_rects(layout, &mut pages);
    pages
}

/// Cuts pages incrementally while the layout streams. `advance` reads
/// the grown layout, closes every page whose break is already decidable
/// behind the cursor, and answers the pages that became final, in
/// order; `complete` closes the tail. The pages equal the one-shot
/// `paginate`'s, whatever the growth cadence: the same grouping, fit,
/// break and rectangle rules run over the same items, only paced by
/// what is placed.
#[derive(Default)]
pub struct Paginator {
    /// Items grouped so far; entries before `settled` carry extended
    /// bottoms and final grouping, the tail past it may still grow.
    items: Vec<Item>,
    runs_seen: usize,
    images_seen: usize,
    math_seen: usize,
    settled: usize,
    spans: HashMap<usize, (usize, usize)>,
    /// First item of the open page and the run and math cursors behind it.
    next_item: usize,
    cursor: usize,
    math_cursor: usize,
    /// Where the close walk for page bottoms has reached.
    close_at: usize,
    /// The rectangle sweep: unswept indices sorted by (y, index), and
    /// the ones still open across the last page boundary.
    pending_rects: Vec<usize>,
    rects_seen: usize,
    open_rects: Vec<usize>,
    /// Chapter-marker block indices, computed once: blocks never drain,
    /// so the list holds for the whole export. Rebuilding it per page
    /// attempt walked every block of the document each time.
    markers: Option<Vec<usize>>,
    /// Images carried onto emitted pages, ready to drop.
    images_done: usize,
    /// Whether the document's first page has closed, whose top alone
    /// backs up over everything drawn above its first item.
    started: bool,
    /// The top of the last item of the page that closed last, which a
    /// drain may drop: the top of the open page is read against it.
    before: Option<DocY>,
    emitted: usize,
}

/// What emitted pages no longer need: the front of each element vector
/// a fused export may drop once it has drained the paginator.
pub struct Consumed {
    pub runs: usize,
    pub rects: usize,
    pub images: usize,
    pub math: usize,
}

impl Paginator {
    pub fn new() -> Paginator {
        Paginator::default()
    }

    pub fn advance(
        &mut self,
        doc: &Document,
        layout: &LayoutDoc,
        geometry: &PageGeometry,
        complete: bool,
    ) -> Vec<Page> {
        let content = geometry.content_height();
        group_into(
            layout,
            &mut self.items,
            &mut self.runs_seen,
            &mut self.images_seen,
            &mut self.math_seen,
        );
        self.settle(doc, layout, content, complete);
        let mut out = Vec::new();
        while let Some(page) = self.try_close(doc, layout, content, complete) {
            out.push(page);
        }
        if complete && !self.started && self.emitted == 0 && out.is_empty() {
            let rects = self.assign_rects(layout, 0.0, DocY::INFINITY, DocY::INFINITY);
            out.push(Page {
                top: 0.0,
                bottom: DocY::INFINITY,
                runs: 0..0,
                images: Vec::new(),
                rects,
                math: Vec::new(),
            });
        }
        self.emitted += out.len();
        out
    }

    /// Finalizes items the grouping can no longer touch: extended
    /// bottoms and the block spans the break rules read.
    fn settle(&mut self, doc: &Document, layout: &LayoutDoc, content: f32, complete: bool) {
        let done = if complete {
            self.items.len()
        } else {
            self.items.len().saturating_sub(1)
        };
        for index in self.settled..done {
            let bottom = extended_bottom(
                doc,
                layout,
                content,
                &self.items[index],
                self.items.get(index + 1),
            );
            self.items[index].bottom = bottom;
            let item = &self.items[index];
            if !item.is_drawn(layout) {
                self.spans
                    .entry(item.block(layout))
                    .and_modify(|span| span.1 = index)
                    .or_insert((index, index));
            }
        }
        self.settled = done.max(self.settled);
    }

    /// Whether a page ending before item `j` can be emitted now: its
    /// break rules and its rectangles need the blocks it touches to be
    /// behind the pass, or, inside an unquoted code block, one more
    /// line of lookahead past the break.
    fn closable(&self, doc: &Document, layout: &LayoutDoc, j: usize, complete: bool) -> bool {
        if complete {
            return true;
        }
        let block = self.items[j].block(layout);
        // The block after it can draw nothing, a page break for one: the
        // last line of this block is then the last item, not settled yet
        // and not in the block's span.
        let ended = self
            .items
            .last()
            .is_some_and(|last| last.block(layout) != block);
        let behind = ended
            && layout
                .block_position(block)
                .is_some_and(|position| position + 1 < layout.placed_positions());
        if behind {
            return true;
        }
        let open_code = doc.blocks[block].quote_depth == 0
            && matches!(doc.blocks[block].kind, BlockKind::CodeBlock { .. });
        open_code && self.spans.get(&block).is_some_and(|(_, last)| *last > j)
    }

    /// Closes one page if its break is decidable, mirroring the
    /// one-shot loop body exactly.
    fn try_close(
        &mut self,
        doc: &Document,
        layout: &LayoutDoc,
        content: f32,
        complete: bool,
    ) -> Option<Page> {
        let i = self.next_item;
        if i >= self.items.len() {
            return None;
        }
        if !complete && i >= self.settled {
            return None;
        }
        let top = page_top(
            doc,
            layout,
            &self.items,
            content,
            i,
            !self.started,
            self.before,
        );
        let mut j = i;
        while j < self.settled && self.items[j].bottom - top <= DocY::from(content) + SLACK {
            j += 1;
        }
        let settled = &self.items[..self.settled.max(i)];
        let reduced = room_under_headings(doc, layout, settled, content, top, i, j);
        let reduced = reduced.map(|room| (j, room));
        if reduced.is_some() {
            j += 1;
        }
        if self.markers.is_none() {
            self.markers = Some(marker_blocks(doc));
        }
        let markers = self.markers.as_deref().expect("just filled");
        let forced = forced_break(markers, layout, &self.items[..self.settled.max(i)], i, j);
        if forced >= j && j >= self.settled && !complete {
            // Everything settled still fits; more may join the page.
            return None;
        }
        // An item taller than the whole content box is placed anyway.
        // The forced break was read over an empty page, where its "none"
        // is `i`: it follows the item, or the page would close empty and
        // the pass would never leave it.
        let forced = if j == i {
            j = i + 1;
            forced.max(j)
        } else {
            forced
        };
        if forced < j {
            // A chapter seam is always an acceptable break; the taste
            // rules never move it, but the page still waits until its
            // blocks are behind the pass.
            if !self.closable(doc, layout, forced, complete) {
                return None;
            }
            j = forced;
        } else if j < self.items.len() {
            if !self.closable(doc, layout, j, complete) {
                return None;
            }
            let mut candidate = j;
            loop {
                if !rejected(doc, layout, &self.items, &self.spans, content, i, candidate) {
                    j = candidate;
                    break;
                }
                // Nothing on this page is an acceptable break, so the
                // natural one stands rather than the page emptying.
                if candidate <= i + 1 {
                    break;
                }
                candidate -= 1;
            }
        }
        let end = self.items[j - 1].runs.end.max(self.cursor);
        let images = page_images(doc, layout, &self.items, i..j, content, reduced);
        for item in &self.items[i..j] {
            for &image in &item.images {
                self.images_done = self.images_done.max(image + 1);
            }
        }
        let before = Some(self.items[j - 1].top);
        let (bottom, next_top) = if j < self.items.len() {
            let next_top = page_top(doc, layout, &self.items, content, j, false, before);
            let mut last = self.close_at;
            while last + 1 < self.items.len() && self.items[last + 1].top < next_top - SLACK {
                last += 1;
            }
            self.close_at = last + 1;
            (next_top.max(self.items[last].bottom), next_top)
        } else {
            self.close_at = self.items.len();
            (DocY::INFINITY, DocY::INFINITY)
        };
        let rects = self.assign_rects(layout, top, bottom, next_top);
        let math_end = self.items[j - 1].math.end.max(self.math_cursor);
        let math = layout.math_glyphs[self.math_cursor..math_end].to_vec();
        self.math_cursor = math_end;
        self.started = true;
        self.before = before;
        let start = self.cursor;
        self.cursor = end;
        self.next_item = j;
        Some(Page {
            top,
            bottom,
            runs: start..end,
            images,
            rects,
            math,
        })
    }

    /// Hands over what the emitted pages no longer need and rebases the
    /// paginator's indices onto the drained layout: the caller drops
    /// exactly the answered counts from the front of the element
    /// vectors before the next advance.
    pub fn consume(&mut self) -> Consumed {
        let runs = self.cursor;
        let images = self.images_done;
        let math = self.math_cursor;
        let rects = self
            .open_rects
            .iter()
            .chain(self.pending_rects.iter())
            .copied()
            .min()
            .unwrap_or(self.rects_seen);
        let items_done = self.next_item.min(self.close_at);
        self.items.drain(..items_done);
        // An item already on a page can stay, for its place alone: its
        // ranges are behind the cursor, and they stop at zero. An item
        // still to place starts at the cursor or after it.
        let placed = self.next_item - items_done;
        for (index, item) in self.items.iter_mut().enumerate() {
            debug_assert!(
                index < placed || (item.runs.start >= runs && item.math.start >= math),
                "an item still to place starts behind the cursor"
            );
            item.runs = item.runs.start.saturating_sub(runs)..item.runs.end.saturating_sub(runs);
            item.math = item.math.start.saturating_sub(math)..item.math.end.saturating_sub(math);
            for image in &mut item.images {
                *image = image.saturating_sub(images);
            }
        }
        self.next_item -= items_done;
        self.close_at -= items_done;
        self.settled -= items_done;
        for span in self.spans.values_mut() {
            span.0 = span.0.saturating_sub(items_done);
            span.1 = span.1.saturating_sub(items_done);
        }
        self.cursor = 0;
        self.math_cursor = 0;
        self.runs_seen -= runs;
        self.images_seen -= images;
        self.images_done = 0;
        self.math_seen -= math;
        self.rects_seen -= rects;
        for index in self.open_rects.iter_mut().chain(&mut self.pending_rects) {
            *index -= rects;
        }
        Consumed {
            runs,
            rects,
            images,
            math,
        }
    }

    /// The rectangle sweep for one closed page, the one-shot
    /// `place_rects` paced by page: rectangles opening before the next
    /// page's top join, pieces cut to this page's extent, and whatever
    /// reaches past the boundary stays open for the next one.
    fn assign_rects(
        &mut self,
        layout: &LayoutDoc,
        top: DocY,
        bottom: DocY,
        next_top: DocY,
    ) -> Vec<DecoRect> {
        // The pending list stays sorted by (y, index) as an invariant:
        // new arrivals sort alone and merge in, so a page that brings
        // none pays nothing. Re-sorting the whole list per page was
        // quadratic once the pooled layout ran ahead of the writer and
        // the list held most of the document's rects.
        if self.rects_seen < layout.rects.len() {
            let order = |&a: &usize, &b: &usize| {
                layout.rects[a]
                    .y
                    .total_cmp(&layout.rects[b].y)
                    .then(a.cmp(&b))
            };
            let mut arrived: Vec<usize> = (self.rects_seen..layout.rects.len()).collect();
            self.rects_seen = layout.rects.len();
            arrived.sort_by(order);
            let mut merged = Vec::with_capacity(self.pending_rects.len() + arrived.len());
            let mut old = std::mem::take(&mut self.pending_rects)
                .into_iter()
                .peekable();
            let mut new = arrived.into_iter().peekable();
            loop {
                match (old.peek(), new.peek()) {
                    (Some(a), Some(b)) => {
                        if order(a, b).is_le() {
                            merged.push(old.next().expect("peeked"));
                        } else {
                            merged.push(new.next().expect("peeked"));
                        }
                    }
                    (Some(_), None) => merged.push(old.next().expect("peeked")),
                    (None, Some(_)) => merged.push(new.next().expect("peeked")),
                    (None, None) => break,
                }
            }
            self.pending_rects = merged;
        }
        let opening = self
            .pending_rects
            .partition_point(|&index| layout.rects[index].y < next_top);
        self.open_rects.extend(self.pending_rects.drain(..opening));
        let mut pieces: Vec<(usize, DecoRect)> = Vec::new();
        self.open_rects.retain(|&index| {
            let rect = &layout.rects[index];
            let rect_bottom = rect.y + rect.height;
            let y0 = rect.y.max(top);
            let y1 = rect_bottom.min(bottom);
            if y1 > y0 {
                let mut piece = *rect;
                piece.y = y0;
                piece.height = y1 - y0;
                // A cut edge is square, so the panel reads as continuing.
                if y0 > rect.y {
                    piece.radius_top = 0.0;
                }
                if y1 < rect_bottom {
                    piece.radius_bottom = 0.0;
                }
                pieces.push((index, piece));
            }
            rect_bottom > next_top
        });
        // Back into layout order: paint order is what stacks a table
        // stripe under its grid lines.
        pieces.sort_by_key(|(index, _)| *index);
        pieces.into_iter().map(|(_, piece)| piece).collect()
    }
}

/// The images of the items `on` as their page shows them. One taller
/// than the content box cannot be moved anywhere useful, so it is scaled
/// to it. `reduced` is an item and the height it has under the headings
/// of its page (`room_under_headings`), less than the content box.
/// Pictures side by side are scaled as one piece, and a picture beside a
/// text on its own.
fn page_images(
    doc: &Document,
    layout: &LayoutDoc,
    items: &[Item],
    on: Range<usize>,
    content: f32,
    reduced: Option<(usize, f32)>,
) -> Vec<ImagePlace> {
    let mut out = Vec::new();
    for index in on {
        let item = &items[index];
        let most = match reduced {
            Some((at, room)) if at == index => room,
            _ => content,
        };
        let together = if item.is_drawn(layout) {
            item.images.len()
        } else {
            1
        };
        for piece in item.images.chunks(together) {
            scale_into(doc, layout, piece, most, &mut out);
        }
    }
    out
}

/// Scales the images of a piece to the height `most` when the piece is
/// taller, and keeps its aspect. The width it loses goes where its
/// block's alignment puts the room: half on each side of a centered
/// image, all at the left of one placed right, so the image stays where
/// the page shows it. A diagram is in the middle of its column unless
/// its block says otherwise.
fn scale_into(
    doc: &Document,
    layout: &LayoutDoc,
    piece: &[usize],
    most: f32,
    out: &mut Vec<ImagePlace>,
) {
    let images = || piece.iter().map(|&index| &layout.images[index]);
    let top = images()
        .map(|image| image.y)
        .fold(DocY::INFINITY, DocY::min);
    let bottom = images()
        .map(|image| image.y + DocY::from(image.height))
        .fold(DocY::NEG_INFINITY, DocY::max);
    let height = (bottom - top) as f32;
    if height <= most {
        out.extend(images().cloned());
        return;
    }
    let scale = most / height;
    let left = images().map(|image| image.x).fold(f32::INFINITY, f32::min);
    let right = images()
        .map(|image| image.x + image.width)
        .fold(f32::NEG_INFINITY, f32::max);
    let lost = (right - left) * (1.0 - scale);
    for image in images() {
        let middle = if image.diagram_block().is_some() {
            0.5
        } else {
            0.0
        };
        let factor = doc.blocks[image.block].align_factor().unwrap_or(middle);
        let mut placed = image.clone();
        placed.x = left + (image.x - left) * scale + factor * lost;
        placed.y = top + (image.y - top) * DocY::from(scale);
        placed.width *= scale;
        placed.height *= scale;
        out.push(placed);
    }
}

/// Sets where each page's content ends. A page normally ends where the
/// next begins, and past that only where an item reaches further, which
/// is how a code panel keeps its padding below the last line it carries.
fn close_pages(items: &[Item], pages: &mut [Page]) {
    let mut at = 0;
    for index in 0..pages.len().saturating_sub(1) {
        let next_top = pages[index + 1].top;
        // The last item of this page is the one before the first item of
        // the next, which starts at the next page's own top.
        let mut last = at;
        while last + 1 < items.len() && items[last + 1].top < next_top - SLACK {
            last += 1;
        }
        // An item already covers the decoration that hangs below it, so
        // its own bottom is where a code panel closes; everything else
        // ends where the next page begins.
        pages[index].bottom = match items.get(last) {
            Some(previous) => next_top.max(previous.bottom),
            None => next_top,
        };
        at = last + 1;
    }
}

/// Assigns every rectangle to the pages it covers, splitting the ones
/// that cross a break. A sweep in top order, carrying the rectangles
/// still open across the boundary, so a code panel spanning twenty pages
/// costs one pass rather than twenty scans.
fn place_rects(layout: &LayoutDoc, pages: &mut [Page]) {
    let mut order: Vec<usize> = (0..layout.rects.len()).collect();
    order.sort_by(|&a, &b| layout.rects[a].y.total_cmp(&layout.rects[b].y));
    let mut next = 0;
    let mut open: Vec<usize> = Vec::new();
    for p in 0..pages.len() {
        let top = pages[p].top;
        let bottom = pages[p].bottom;
        // A rectangle belongs to the page its top falls in, and is drawn
        // as far as that page's content reaches. The two differ only for
        // a panel that carries its padding past the break.
        let next_top = pages.get(p + 1).map_or(DocY::INFINITY, |q| q.top);
        while next < order.len() && layout.rects[order[next]].y < next_top {
            open.push(order[next]);
            next += 1;
        }
        let mut pieces: Vec<(usize, DecoRect)> = Vec::new();
        open.retain(|&index| {
            let rect = &layout.rects[index];
            let rect_bottom = rect.y + rect.height;
            let y0 = rect.y.max(top);
            let y1 = rect_bottom.min(bottom);
            if y1 > y0 {
                let mut piece = *rect;
                piece.y = y0;
                piece.height = y1 - y0;
                // A cut edge is square, so the panel reads as continuing.
                if y0 > rect.y {
                    piece.radius_top = 0.0;
                }
                if y1 < rect_bottom {
                    piece.radius_bottom = 0.0;
                }
                pieces.push((index, piece));
            }
            rect_bottom > next_top
        });
        // Back into layout order: paint order is what stacks a table
        // stripe under its grid lines.
        pieces.sort_by_key(|(index, _)| *index);
        pages[p].rects = pieces.into_iter().map(|(_, piece)| piece).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::images::MediaCache;
    use crate::doc::markdown;
    use crate::doc::model::Document;
    use crate::export::{Orientation, PageSize};
    use crate::layout::{layout, ViewConfig};
    use crate::style::fonts::FontStore;
    use crate::style::theme::Theme;
    use std::path::PathBuf;

    pub(super) fn laid_out(doc: &Document) -> LayoutDoc {
        laid_out_with_body_size(doc, 11.0)
    }

    pub(super) fn laid_out_with_body_size(doc: &Document, body_size: f32) -> LayoutDoc {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let cfg = ViewConfig {
            body_size,
            code_size: 9.0,
            zoom: 1.0,
            ..ViewConfig::default()
        };
        layout(
            doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            PageSize::A4.points().0,
        )
    }

    fn many_paragraphs() -> Document {
        markdown::parse("A paragraph that says something.\n\n".repeat(120).as_str())
    }

    /// Far down a huge file the pages cut where they cut near its top,
    /// each page's top at the same distance from the first line (Task
    /// 418): the lines of 120 paragraphs, then the same lines 2^25 px down.
    #[test]
    fn pages_far_down_cut_as_near_the_top() {
        let doc = many_paragraphs();
        let l = laid_out(&doc);
        let g = PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0);
        let moved = |by: DocY| {
            let mut out = LayoutDoc::default();
            for run in &l.runs {
                let mut run = run.clone();
                run.y += by;
                run.baseline += by;
                out.runs.push(run);
            }
            out.height = l.height + by;
            out
        };
        let far: DocY = 33_554_432.0;
        let near = paginate(&doc, &moved(0.0), &g);
        let down = paginate(&doc, &moved(far), &g);
        assert!(near.len() > 1);
        assert_eq!(near.len(), down.len());
        for (p, q) in near.iter().zip(&down) {
            assert_eq!(p.runs, q.runs);
            assert_eq!((q.top - far).to_bits(), p.top.to_bits());
        }
    }

    #[test]
    fn no_page_cuts_a_line() {
        let doc = many_paragraphs();
        let l = laid_out(&doc);
        let g = PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0);
        let pages = paginate(&doc, &l, &g);
        assert!(pages.len() > 1, "120 paragraphs need more than one page");
        for page in &pages {
            for run in &l.runs[page.runs.clone()] {
                assert!(run.y >= page.top - 0.01, "nothing sits above the page top");
                let bottom = run.y + DocY::from(metrics::LINE_HEIGHT * run.size);
                assert!(
                    bottom - page.top <= DocY::from(g.content_height() + 0.01),
                    "no line is cut"
                );
            }
        }
    }

    #[test]
    fn a_page_break_forces_a_page_and_adjacent_ones_collapse() {
        let doc = markdown::parse(
            "start\n\n<div style=\"page-break-after: always\"></div>\n\nmiddle\n\n\\newpage\n\n\\newpage\n\nend\n\n\\newpage\n",
        );
        let l = laid_out(&doc);
        let g = PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0);
        let pages = paginate(&doc, &l, &g);
        let blocks: Vec<Vec<usize>> = pages
            .iter()
            .map(|p| {
                let mut b: Vec<usize> = l.runs[p.runs.clone()].iter().map(|r| r.block).collect();
                b.dedup();
                b
            })
            .collect();
        assert_eq!(
            blocks,
            vec![vec![0], vec![2], vec![5]],
            "one page per stretch, two adjacent breaks make one, a trailing one none"
        );
    }

    #[test]
    fn every_page_starts_flush_on_its_first_line() {
        let doc = many_paragraphs();
        let l = laid_out(&doc);
        let pages = paginate(
            &doc,
            &l,
            &PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0),
        );
        for page in &pages {
            assert_eq!(page.top, l.runs[page.runs.start].y, "no stray leading gap");
        }
    }

    #[test]
    fn the_pages_cover_every_run_exactly_once() {
        let doc = many_paragraphs();
        let l = laid_out(&doc);
        let pages = paginate(
            &doc,
            &l,
            &PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0),
        );
        assert_eq!(pages[0].runs.start, 0);
        for pair in pages.windows(2) {
            assert_eq!(pair[0].runs.end, pair[1].runs.start, "no gap, no overlap");
        }
        assert_eq!(pages.last().unwrap().runs.end, l.runs.len());
    }

    #[test]
    fn an_item_taller_than_a_page_is_placed_anyway() {
        let doc = markdown::parse("# X");
        let l = laid_out_with_body_size(&doc, 400.0);
        let g = PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0);
        let tall = metrics::LINE_HEIGHT * l.runs[0].size;
        assert!(tall > g.content_height(), "the fixture really is oversized");
        let pages = paginate(&doc, &l, &g);
        assert_eq!(pages.len(), 1, "it overflows rather than looping forever");
        assert!(!pages[0].runs.is_empty());
    }

    #[test]
    fn an_empty_document_still_makes_one_page() {
        let doc = markdown::parse("");
        let l = laid_out(&doc);
        let pages = paginate(
            &doc,
            &l,
            &PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0),
        );
        assert_eq!(pages.len(), 1, "a PDF cannot have zero pages");
        assert!(pages[0].runs.is_empty());
    }

    #[test]
    fn a_panel_crossing_a_break_splits_and_squares_its_cut_corners() {
        let mut fence = String::from("```rust\n");
        for i in 0..90 {
            fence.push_str(&format!("let value_{i} = {i};\n"));
        }
        fence.push_str("```\n");
        let doc = markdown::parse(fence.as_str());
        let l = laid_out(&doc);
        let pages = paginate(
            &doc,
            &l,
            &PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0),
        );
        assert!(pages.len() > 1, "90 code lines need more than one page");
        let upper = &pages[0].rects[0];
        let lower = &pages[1].rects[0];
        assert!(upper.radius_top > 0.0, "the panel keeps its true top");
        assert_eq!(upper.radius_bottom, 0.0, "square at the cut");
        assert_eq!(lower.radius_top, 0.0, "square at the cut");
        assert!(lower.radius_bottom > 0.0, "and round at its true end");
    }
}

#[cfg(test)]
mod rules {
    use super::tests::{laid_out, laid_out_with_body_size};
    use super::*;
    use crate::doc::images::MediaCache;
    use crate::doc::model::{BlockKind, Document};
    use crate::doc::{load, markdown};
    use crate::export::{Orientation, PageGeometry, PageSize};
    use crate::layout::{layout, ViewConfig};
    use crate::style::fonts::FontStore;
    use crate::style::theme::Theme;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn geometry() -> PageGeometry {
        PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0)
    }

    /// Headings every few paragraphs, each paragraph long enough to wrap,
    /// so page boundaries land in every awkward place there is.
    fn mixed() -> Document {
        let mut src = String::new();
        for section in 0..12 {
            src.push_str(&format!("## Section {section}\n\n"));
            for p in 0..4 {
                src.push_str(&format!(
                    "Paragraph {p} of section {section}, written long enough that it wraps over \
                     several lines of an A4 page and can therefore strand one of them at a \
                     boundary between two pages.\n\n"
                ));
            }
        }
        markdown::parse(src.as_str())
    }

    fn block_of(layout: &LayoutDoc, run: usize) -> usize {
        layout.runs[run].block
    }

    #[test]
    fn a_heading_never_ends_a_page() {
        let doc = mixed();
        let l = laid_out(&doc);
        let pages = paginate(&doc, &l, &geometry());
        assert!(pages.len() > 3, "the fixture spans several pages");
        for page in &pages[..pages.len() - 1] {
            let last = page.runs.end - 1;
            let kind = &doc.blocks[block_of(&l, last)].kind;
            assert!(
                !matches!(kind, BlockKind::Heading { .. }),
                "a page ends on a heading"
            );
        }
    }

    #[test]
    fn no_block_strands_a_single_line() {
        let doc = mixed();
        let l = laid_out(&doc);
        let pages = paginate(&doc, &l, &geometry());
        let all = items(&l);
        let mut totals: HashMap<usize, usize> = HashMap::new();
        for item in &all {
            *totals.entry(item.block(&l)).or_default() += 1;
        }
        for page in &pages {
            let mut here: HashMap<usize, usize> = HashMap::new();
            for item in &all {
                let inside = !item.runs.is_empty()
                    && item.runs.start >= page.runs.start
                    && item.runs.end <= page.runs.end;
                if inside {
                    *here.entry(item.block(&l)).or_default() += 1;
                }
            }
            for (block, count) in here {
                let total = totals[&block];
                assert!(
                    count >= 2 || count == total,
                    "block {block} left {count} of its {total} lines alone"
                );
            }
        }
    }

    #[test]
    fn a_table_row_never_splits() {
        let mut src = String::from("Filler paragraph.\n\n".repeat(30).as_str());
        src.push_str("| left | right |\n|---|---|\n");
        for row in 0..40 {
            src.push_str(&format!("| cell {row} | value {row} |\n"));
        }
        let doc = markdown::parse(src.as_str());
        let l = laid_out(&doc);
        let pages = paginate(&doc, &l, &geometry());
        assert!(!l.table_rows.is_empty(), "the fixture has a table");
        for page in &pages {
            for row in &l.table_rows {
                assert!(
                    page.top <= row.top + SLACK || page.top >= row.bottom - SLACK,
                    "a page starts inside a row band"
                );
            }
        }
    }

    #[test]
    fn an_image_is_never_cut_by_a_break() {
        let mut src = String::from("Filler paragraph.\n\n".repeat(28).as_str());
        src.push_str("![logo](oryx-test.png)\n\n");
        src.push_str(&"Filler paragraph.\n\n".repeat(28));
        let doc = markdown::parse(src.as_str());
        let l = laid_out(&doc);
        let pages = paginate(&doc, &l, &geometry());
        assert!(!l.images.is_empty(), "the fixture has an image");
        for page in &pages {
            for image in &l.images {
                assert!(
                    page.top <= image.y + SLACK
                        || page.top >= image.y + DocY::from(image.height) - SLACK,
                    "a page starts inside an image"
                );
            }
        }
    }

    /// The defect a screenshot showed in the app: an image near the foot
    /// of a page ran off the sheet, because the fit was measured over
    /// text lines and an image is not one. The sweep brackets a page
    /// boundary so the image lands at the bottom in some of its runs.
    #[test]
    fn an_image_never_runs_past_the_bottom_of_its_page() {
        let g = geometry();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let cfg = ViewConfig {
            body_size: 11.0,
            code_size: 9.0,
            zoom: 1.0,
            ..ViewConfig::default()
        };
        let mut after_text = false;
        for filler in 14..40 {
            let mut src = "Filler paragraph here.\n\n".repeat(filler);
            src.push_str("![logo](oryx-test.png)\n\n");
            src.push_str(&"Filler paragraph here.\n\n".repeat(6));
            let doc = markdown::parse(src.as_str());
            let l = layout(
                &doc,
                &Theme::default_dark(),
                &mut fonts,
                &mut media,
                &cfg,
                PageSize::A4.points().0,
            );
            let pages = paginate(&doc, &l, &g);
            for (index, page) in pages.iter().enumerate() {
                for image in &page.images {
                    assert!(
                        image.y + DocY::from(image.height) - page.top
                            <= DocY::from(g.content_height()) + SLACK,
                        "an image runs past the foot of page {index} with {filler} fillers"
                    );
                    // The telling case is the image sitting below text
                    // rather than opening a page of its own.
                    after_text |= image.y > page.top + SLACK;
                }
            }
        }
        assert!(after_text, "the sweep put an image below text on a page");
    }

    /// The defect a page number showed in the app: a table row's stripe
    /// carries padding below its cells and a code panel closes one
    /// padding below its last line, so either could put a border into the
    /// margin the number sits in. The sweep slides the boundary through
    /// the table and the fence a line at a time.
    #[test]
    fn nothing_drawn_reaches_into_the_bottom_margin() {
        let g = geometry();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let cfg = ViewConfig {
            body_size: 11.0,
            code_size: 9.0,
            zoom: 1.0,
            ..ViewConfig::default()
        };
        for filler in 0..30 {
            let mut src = "Filler paragraph here.\n\n".repeat(filler);
            src.push_str("| Shortcut | Action |\n|---|---|\n");
            for row in 0..12 {
                src.push_str(&format!("| Ctrl+{row} | Does thing {row} |\n"));
            }
            src.push_str("\n```rust\n");
            for line in 0..12 {
                src.push_str(&format!("let value_{line} = {line};\n"));
            }
            src.push_str("```\n");
            let doc = markdown::parse(src.as_str());
            let l = layout(
                &doc,
                &Theme::default_dark(),
                &mut fonts,
                &mut media,
                &cfg,
                PageSize::A4.points().0,
            );
            let pages = paginate(&doc, &l, &g);
            for (index, page) in pages.iter().enumerate() {
                for rect in &page.rects {
                    assert!(
                        rect.y + rect.height - page.top <= DocY::from(g.content_height()) + SLACK,
                        "page {index} draws into the bottom margin with {filler} fillers"
                    );
                }
            }
        }
    }

    #[test]
    fn an_image_taller_than_a_page_is_scaled_to_fit() {
        let doc = markdown::parse("![logo](oryx-test.png)\n");
        // A tiny page makes any image oversized without a fixture file.
        let g = PageGeometry::new(PageSize::A4, Orientation::Portrait, 200.0);
        let l = laid_out_with_body_size(&doc, 11.0);
        let source = l.images[0].clone();
        assert!(
            source.height > g.content_height(),
            "the fixture is oversized"
        );
        let pages = paginate(&doc, &l, &g);
        let placed = pages.iter().flat_map(|p| p.images.iter()).next().unwrap();
        assert!(
            DocY::from(placed.height) <= DocY::from(g.content_height()) + SLACK,
            "scaled to fit"
        );
        let before = source.width / source.height;
        let after = placed.width / placed.height;
        assert!((before - after).abs() < 0.01, "aspect kept");
    }

    const PIE: &str = "```mermaid\npie\n\"Dogs\" : 386\n\"Cats\" : 85\n```\n\n";

    /// A diagram goes whole to a page, with the heading above it, and
    /// the line under a diagram that is refused goes with the code. The
    /// filler takes the diagram past each place of a page.
    #[test]
    fn a_diagram_is_not_cut_and_its_heading_stays_with_it() {
        let refused = "```mermaid\npie\none\ntwo\nthree\nfour\n```\n\n";
        let (mut moved, mut split) = (0, 0);
        for filler in 0..30 {
            let mut src = "A filler.\n\n".repeat(filler);
            src.push_str(&format!("## Pets\n\n{PIE}"));
            src.push_str(&"A filler.\n\n".repeat(30 - filler));
            src.push_str(&format!("{refused}The end.\n"));
            let doc = markdown::parse(src.as_str());
            let l = laid_out(&doc);
            let pages = paginate(&doc, &l, &geometry());
            let at = |y: DocY| pages.iter().rposition(|page| page.top <= y + SLACK);
            let diagram = l.images.iter().find(|i| i.diagram_block().is_some());
            let diagram = diagram.expect("the diagram is placed");
            let bottom = diagram.y + DocY::from(diagram.height);
            let content = DocY::from(geometry().content_height());
            let page = at(diagram.y).unwrap();
            assert!(bottom - pages[page].top <= content + SLACK, "{filler}");
            assert_eq!(at(diagram.y), at(bottom - 1.0), "{filler}: it is cut");
            let heading = l
                .runs
                .iter()
                .find(|run| matches!(doc.blocks[run.block].kind, BlockKind::Heading { .. }));
            assert_eq!(at(heading.unwrap().y), at(diagram.y), "{filler}");
            moved +=
                usize::from(pages[page].top > 0.0 && heading.unwrap().y < pages[page].top + 1.0);
            // The line that says why is on the page of the last line of
            // its code.
            let note = l
                .images
                .iter()
                .find(|i| i.src().is_none() && i.diagram_block().is_none());
            let note = note.expect("the note is placed");
            let code: Vec<_> = l.runs.iter().filter(|r| r.block == note.block).collect();
            assert_eq!(
                at(note.y),
                at(code[code.len() - 1].y),
                "{filler}: the note is alone"
            );
            split += usize::from(at(code[0].y) != at(note.y));
        }
        assert!(moved > 0, "no filler takes the heading to the next page");
        assert!(split > 0, "no filler cuts the code");
    }

    #[test]
    fn a_diagram_taller_than_a_page_is_reduced_in_the_middle() {
        let g = PageGeometry::new(PageSize::A4, Orientation::Landscape, 120.0);
        for (source, side) in [
            (PIE.to_string(), 0.5),
            (format!("<div align=\"right\">\n\n{PIE}</div>\n"), 1.0),
        ] {
            let doc = markdown::parse(source.as_str());
            let l = laid_out(&doc);
            let whole = l.images[0].clone();
            assert!(g.content_height() > 100.0 && whole.height > g.content_height());
            let pages = paginate(&doc, &l, &g);
            let placed = pages.iter().flat_map(|page| &page.images).next().unwrap();
            assert!((placed.height - g.content_height()).abs() < 0.01);
            let share = placed.height / whole.height;
            assert!((placed.width - whole.width * share).abs() < 0.01);
            let lost = whole.width - placed.width;
            assert!((placed.x - whole.x - side * lost).abs() < 0.01, "{side}");
        }
    }

    /// The pages of a document in landscape at a text size.
    fn landscape(
        fonts: &mut FontStore,
        doc: &Document,
        size: f32,
    ) -> (Vec<Page>, LayoutDoc, PageGeometry) {
        cut(fonts, doc, Orientation::Landscape, size)
    }

    /// The pages of a document at a text size, cut at once and while
    /// the layout grows, with the layout and the geometry.
    fn cut(
        fonts: &mut FontStore,
        doc: &Document,
        orientation: Orientation,
        size: f32,
    ) -> (Vec<Page>, LayoutDoc, PageGeometry) {
        use crate::layout::{layout_begin, layout_step};
        let g = PageGeometry::new(PageSize::A4, orientation, size);
        let cfg = ViewConfig {
            body_size: size,
            code_size: size * 0.9,
            print: true,
            ..ViewConfig::default()
        };
        let theme = Theme::default_dark();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let mut laid = None;
        for stride in [1, 5, 1000] {
            let (mut l, mut pass) = layout_begin(doc, &cfg, g.width);
            let (mut paginator, mut sliced, mut done) = (Paginator::new(), Vec::new(), false);
            while !done {
                for _ in 0..stride {
                    done = done
                        || layout_step(doc, &theme, fonts, &mut media, &cfg, &mut l, &mut pass);
                }
                sliced.extend(paginator.advance(doc, &l, &g, done));
            }
            let pages = paginate(doc, &l, &g);
            assert!(sliced == pages, "cut in slices of {stride}");
            laid = Some((pages, l));
        }
        let (pages, l) = laid.unwrap();
        (pages, l, g)
    }

    /// A diagram that does not fit under its heading on a new page is
    /// reduced to the room the heading leaves, at each text size and
    /// wherever the heading falls.
    #[test]
    fn a_heading_is_on_the_page_of_a_diagram_that_is_reduced() {
        let mut fonts = FontStore::new();
        let mut reduced = 0;
        for size in [14.0, 18.0, 22.0] {
            for (heading, filler) in ["## Pets\n\n", "# Animals\n\n## Pets\n\n", "> ## Pets\n\n"]
                .into_iter()
                .flat_map(|heading| [0, 1, 4, 7].map(|filler| (heading, filler)))
            {
                let source = format!("{}{heading}{PIE}After.\n", "A filler.\n\n".repeat(filler));
                let doc = markdown::parse(source.as_str());
                let (pages, l, g) = landscape(&mut fonts, &doc, size);
                let what = format!("{heading:?} under {filler} fillers at {size}");
                let whole = &l.images[0];
                let page = pages.iter().find(|page| !page.images.is_empty()).unwrap();
                let placed = &page.images[0];
                for run in &l.runs {
                    if matches!(doc.blocks[run.block].kind, BlockKind::Heading { .. }) {
                        assert!(run.y >= page.top - SLACK && run.y < placed.y, "{what}");
                    }
                }
                let content = DocY::from(g.content_height());
                let room = (page.top + content - placed.y) as f32;
                assert!(
                    (placed.height - whole.height.min(room)).abs() < 0.01,
                    "{what}"
                );
                let share = placed.height / whole.height;
                assert!((placed.width - whole.width * share).abs() < 0.01, "{what}");
                let lost = whole.width - placed.width;
                assert!((placed.x - whole.x - lost / 2.0).abs() < 0.01, "{what}");
                reduced += usize::from(share < 1.0);
            }
        }
        assert!(reduced > 0, "no diagram is reduced");
    }

    /// Headings that take more than half of a page leave too little room:
    /// the diagram is on the next page, as high as the page.
    #[test]
    fn a_diagram_is_not_reduced_under_half_a_page_of_headings() {
        let mut fonts = FontStore::new();
        let heading = format!("# {}\n\n", "A long heading ".repeat(9));
        let doc = markdown::parse(format!("{heading}{PIE}").as_str());
        let (pages, l, g) = landscape(&mut fonts, &doc, 22.0);
        let above = (l.images[0].y - l.runs[0].y) as f32;
        assert!(above > g.content_height() / 2.0 && above < g.content_height());
        assert_eq!(pages.len(), 2);
        assert!((pages[1].images[0].height - g.content_height()).abs() < 0.01);
    }

    fn picture(width: u32, height: u32) -> String {
        format!("<img src=\"oryx-test.png\" width=\"{width}\" height=\"{height}\">")
    }

    /// A heading is on the page of the picture under it, wherever the
    /// two fall. A picture that does not fit under its heading on a new
    /// page is reduced to the room left.
    #[test]
    fn a_heading_is_on_the_page_of_the_picture_under_it() {
        let mut fonts = FontStore::new();
        let blocks = [
            format!("## Pets\n\n{}", picture(200, 100)),
            format!("## Pets\n\n{}", picture(400, 690)),
            format!("## Pets\n\n{}", picture(300, 1200)),
            format!("## Pets\n\n{} {}", picture(200, 400), picture(100, 300)),
            format!("# Animals\n\n## Pets\n\n{}", picture(200, 400)),
            format!("> ## Pets\n>\n> {}", picture(200, 300)),
            format!("## {}\n\nSome text.", picture(80, 60)),
            "## Pets\n\n![logo](oryx-test.png)".to_string(),
        ];
        let (mut moved, mut reduced) = (0, 0);
        for (orientation, size) in [
            (Orientation::Portrait, 11.0),
            (Orientation::Landscape, 22.0),
        ] {
            for (block, filler) in blocks
                .iter()
                .flat_map(|block| (0..34).step_by(3).map(move |filler| (block, filler)))
            {
                let source = format!("{}{block}\n\nAfter.\n", "A filler.\n\n".repeat(filler));
                let doc = markdown::parse(source.as_str());
                let (pages, l, g) = cut(&mut fonts, &doc, orientation, size);
                let what = format!("{block:?} under {filler} fillers at {size}");
                let at = |y: DocY| pages.iter().rposition(|page| page.top <= y + SLACK);
                let heading = |block: &crate::doc::model::Block| {
                    matches!(block.kind, BlockKind::Heading { .. })
                };
                let last = doc.blocks.iter().rposition(heading).unwrap();
                let top = |block: usize| l.block_span(block).unwrap().start + 1.0;
                for index in (filler..=last).filter(|index| heading(&doc.blocks[*index])) {
                    assert_eq!(at(top(index)), at(top(last + 1)), "{what}");
                    moved += usize::from(at(top(index)) > Some(0));
                }
                let content = DocY::from(g.content_height() + metrics::QUOTE_PAD * size);
                for page in &pages {
                    for image in &page.images {
                        let bottom = image.y + DocY::from(image.height);
                        assert!(
                            bottom - page.top <= content + SLACK,
                            "{what}: past the page"
                        );
                        let whole = l.images.iter().any(|i| i.height == image.height);
                        reduced += usize::from(!whole);
                    }
                }
            }
        }
        assert!(moved > 0 && reduced > 0);
    }

    /// A row of pictures taller than its page is reduced as one piece:
    /// a small picture beside a tall one stays at its place.
    #[test]
    fn a_row_of_pictures_is_reduced_as_one_piece() {
        let mut fonts = FontStore::new();
        for heading in ["", "## Pets\n\n"] {
            let source = format!("{heading}{} {}\n", picture(300, 1600), picture(40, 40));
            let doc = markdown::parse(source.as_str());
            let (pages, l, g) = cut(&mut fonts, &doc, Orientation::Portrait, 11.0);
            assert_eq!(pages.len(), 1);
            let (whole, placed) = (&l.images, &pages[0].images);
            assert_eq!((whole.len(), placed.len()), (2, 2));
            let share = placed[0].height / whole[0].height;
            assert!(share < 1.0);
            assert!((placed[1].height - whole[1].height * share).abs() < 0.01);
            let apart = |row: &[ImagePlace]| (row[1].x - row[0].x, (row[1].y - row[0].y) as f32);
            let (was, now) = (apart(whole), apart(placed));
            assert!((now.0 - was.0 * share).abs() < 0.01);
            assert!((now.1 - was.1 * share).abs() < 0.01);
            for image in placed {
                let bottom = image.y + DocY::from(image.height) - pages[0].top;
                assert!(bottom <= DocY::from(g.content_height()) + SLACK);
            }
        }
    }

    /// A page break is obeyed beside a picture as between two lines.
    #[test]
    fn a_page_break_is_obeyed_beside_a_picture() {
        let mut fonts = FontStore::new();
        let mut shown = |source: String| -> Vec<String> {
            let doc = markdown::parse(source.as_str());
            let (pages, l, _) = cut(&mut fonts, &doc, Orientation::Portrait, 11.0);
            let of = |page: &Page| {
                let texts = l.runs[page.runs.clone()].iter();
                let texts: String = texts.map(|run| l.run_text(&doc, run)).collect();
                "#".repeat(page.images.len()) + &texts
            };
            pages.iter().map(of).collect()
        };
        let (cut, image) = (
            "<div style=\"page-break-after: always\"></div>",
            picture(200, 100),
        );
        for (source, pages) in [
            (format!("One\n\n{cut}\n\n{image}\n"), vec!["One", "#"]),
            (
                format!("One\n\n{cut}\n\n{image}\n\nTwo\n"),
                vec!["One", "#Two"],
            ),
            (format!("{image}\n\n{cut}\n\nTwo\n"), vec!["#", "Two"]),
            (
                format!("{image}\n\nOne\n\n{cut}\n\nTwo\n"),
                vec!["#One", "Two"],
            ),
            (
                format!("{image}\n\n{cut}\n\n{cut}\n\n{image}\n"),
                vec!["#", "#"],
            ),
            (format!("## One\n\n{cut}\n\n{image}\n"), vec!["One", "#"]),
        ] {
            assert_eq!(shown(source.clone()), pages, "{source}");
        }
    }

    /// A picture stays on a page as long as it fits there, and opens the
    /// next page at its own top. The lines under a picture of their
    /// paragraph are cut as other lines are, two at least on each side,
    /// and a page can end between the two. One layout is cut on pages of
    /// many heights.
    #[test]
    fn a_picture_fills_its_page_to_the_end() {
        let words = "Some words of a paragraph. ".repeat(40);
        let source = format!(
            "{}![logo](oryx-test.png)\n\n{}<br>\n{words}\n\n{}",
            "A filler.\n\n".repeat(6),
            picture(200, 150),
            "A filler.\n\n".repeat(6)
        );
        let doc = markdown::parse(source.as_str());
        let l = laid_out(&doc);
        let all = items(&l);
        let (logo, lines) = (&l.images[0], l.images[1].block);
        assert!(matches!(
            doc.blocks[logo.block].kind,
            BlockKind::Image { .. }
        ));
        let (mut tight, mut opens, mut split, mut apart) = (0, 0, 0, 0);
        for height in (130..800).step_by(3) {
            let mut g = geometry();
            g.margin_y = (g.height - height as f32) / 2.0;
            let content = DocY::from(g.content_height());
            let pages = paginate(&doc, &l, &g);
            let streamed = Paginator::new().advance(&doc, &l, &g, true);
            assert!(streamed == pages, "{height}");
            let at = |y: DocY| pages.iter().rposition(|page| page.top <= y + SLACK);
            let on = at(logo.y).unwrap();
            let bottom = logo.y + DocY::from(logo.height);
            if on > 0 && pages[on].top >= logo.y - 1.0 {
                assert!((pages[on].top - logo.y).abs() < SLACK, "{height}");
                assert!(
                    bottom - pages[on - 1].top > content,
                    "{height}: it fits above"
                );
                opens += 1;
            }
            let free = content - (bottom - pages[on].top);
            tight += usize::from((0.0..8.0).contains(&free));
            let mut rows = vec![0; pages.len()];
            for item in &all {
                if !item.runs.is_empty() && item.block(&l) == lines {
                    rows[at(item.top).unwrap()] += 1;
                }
            }
            let total: i32 = rows.iter().sum();
            assert!(total > 4);
            assert!(rows.iter().all(|&rows| rows != 1), "{height}: a lone line");
            split += usize::from(rows.iter().all(|&rows| rows < total));
            apart += usize::from(rows[at(l.images[1].y).unwrap()] == 0);
        }
        assert!(tight > 0 && opens > 0 && split > 0 && apart > 0);
    }

    /// A paragraph before a page break is cut at the same line while the
    /// layout grows as at once. The break draws nothing: the paragraph is
    /// behind the pass before its last line is settled.
    #[test]
    fn a_paragraph_before_a_page_break_is_cut_at_the_same_line() {
        let mut fonts = FontStore::new();
        let mut pages = 0;
        for lines in 2..40 {
            let text = "Some words.<br>".repeat(lines);
            let source = format!(
                "{text}The end.\n\n<div style=\"page-break-after: always\"></div>\n\n{PIE}"
            );
            let doc = markdown::parse(source.as_str());
            // `cut` compares the two.
            pages = cut(&mut fonts, &doc, Orientation::Landscape, 22.0).0.len();
        }
        assert!(pages > 3);
    }

    /// A paragraph of pictures is cut between two of them: the rule of
    /// the lone line does not count a picture as a line.
    #[test]
    fn a_paragraph_of_pictures_is_cut_between_two_pictures() {
        let mut fonts = FontStore::new();
        let rows = [
            picture(300, 600),
            picture(300, 600),
            picture(300, 600),
            picture(300, 600),
        ];
        let doc = markdown::parse(rows.join("<br>\n"));
        let (pages, l, g) = cut(&mut fonts, &doc, Orientation::Portrait, 11.0);
        assert_eq!((doc.blocks.len(), l.images.len()), (1, 4));
        let fits = (g.content_height() / l.images[0].height) as usize;
        assert!((2..4).contains(&fits));
        assert_eq!(pages[0].images.len(), fits);
    }

    /// The defect a split panel showed in the app: the page's clipping
    /// edge sat one padding above its last line, so the panel stopped in
    /// the middle of the text it was meant to hold.
    #[test]
    fn a_split_panel_covers_every_line_it_carries() {
        let mut fence = String::from("```rust\n");
        for i in 0..120 {
            fence.push_str(&format!("let value_{i} = {i};\n"));
        }
        fence.push_str("```\n");
        let doc = markdown::parse(fence.as_str());
        let l = laid_out(&doc);
        let pages = paginate(&doc, &l, &geometry());
        assert!(pages.len() > 1, "the fence spans pages");
        for page in &pages {
            let panel = page
                .rects
                .iter()
                .find(|rect| rect.stroke == 0.0)
                .expect("the panel is on every page the block reaches");
            for run in &l.runs[page.runs.clone()] {
                let bottom = run.y + DocY::from(metrics::LINE_HEIGHT * run.size);
                assert!(
                    run.y >= panel.y - SLACK,
                    "a line sits above the panel that holds it"
                );
                assert!(
                    bottom <= panel.y + panel.height + SLACK,
                    "a line falls past the bottom of the panel that holds it"
                );
            }
        }
    }

    /// The defect a badge row showed in the app: a document that opens
    /// on images has no run above them, so trimming the page to its first
    /// line pushed them off the top of the sheet.
    #[test]
    fn a_document_opening_on_an_image_keeps_it_on_the_page() {
        let doc = markdown::parse("![logo](oryx-test.png)\n\nText below the image.\n");
        let l = laid_out(&doc);
        assert!(!l.images.is_empty(), "the fixture has an image");
        let pages = paginate(&doc, &l, &geometry());
        let image = &l.images[0];
        assert!(image.y < l.runs[0].y, "the image is above the first line");
        assert!(
            (pages[0].top - image.y).abs() < SLACK,
            "the page starts at the image, not at the first line below it"
        );
    }

    #[test]
    fn a_continued_code_panel_keeps_its_padding() {
        let mut fence = String::from("```rust\n");
        for i in 0..120 {
            fence.push_str(&format!("let value_{i} = {i};\n"));
        }
        fence.push_str("```\n");
        let doc = markdown::parse(fence.as_str());
        let l = laid_out(&doc);
        let pages = paginate(&doc, &l, &geometry());
        assert!(pages.len() > 1, "the fence spans pages");
        for page in &pages[1..] {
            let first = l.runs[page.runs.start].y;
            assert!(
                (first - page.top - DocY::from(metrics::CODE_PAD)).abs() < SLACK,
                "a continued panel starts one padding above its first line"
            );
        }
    }

    /// A code or text file draws edge to edge with no panel around it,
    /// so pagination must not reserve the panel's padding: reserving it
    /// breaks the page early and leaves a strip of nothing where the
    /// border would have been.
    #[test]
    fn a_frameless_file_paginates_without_panel_padding() {
        let mut source = String::new();
        for i in 0..300 {
            source.push_str(&format!("let value_{i} = {i};\n"));
        }
        for (name, doc) in [
            ("code", load::code_document(Some("rust"), &source)),
            ("text", load::text_document(&source)),
        ] {
            let l = laid_out(&doc);
            let pages = paginate(&doc, &l, &geometry());
            assert!(pages.len() > 1, "{name}: the file spans pages");
            for page in &pages[1..] {
                let first = l.runs[page.runs.start].y;
                assert!(
                    (first - page.top).abs() < SLACK,
                    "{name}: a frameless page starts at its first line, \
                     not one padding above it"
                );
            }
        }
    }

    /// The defect an exported README showed: a missing image's
    /// placeholder box split at a page break, an empty strip of it
    /// overlapping the page number while the alt text opened the next
    /// page. The sweep slides the box toward the boundary a paragraph
    /// at a time.
    #[test]
    fn a_placeholder_box_paginates_as_one_atom() {
        let g = geometry();
        let mut split_seen = false;
        for filler in 8..40 {
            let mut src = "Filler paragraph here.\n\n".repeat(filler);
            src.push_str("![Oryx rendering tables](missing/tables.png)\n\n");
            src.push_str(&"Filler paragraph here.\n\n".repeat(6));
            let doc = markdown::parse(src.as_str());
            let l = laid_out(&doc);
            assert!(!l.rects.is_empty(), "the missing image draws a placeholder");
            let pages = paginate(&doc, &l, &g);
            split_seen |= pages.len() > 1;
            for page in &pages {
                for rect in &l.rects {
                    assert!(
                        page.top <= rect.y + SLACK || page.top >= rect.y + rect.height - SLACK,
                        "a page starts inside the placeholder with {filler} fillers"
                    );
                }
                for rect in &page.rects {
                    assert!(
                        rect.y + rect.height - page.top <= DocY::from(g.content_height()) + SLACK,
                        "the placeholder reaches into the bottom margin with {filler} fillers"
                    );
                }
            }
        }
        assert!(split_seen, "the sweep drove the box across a boundary");
    }

    /// The defect an exported page showed: a code panel that opens a
    /// fresh page left an empty strip of itself on the page before,
    /// carrying none of its lines.
    #[test]
    fn every_panel_fragment_carries_a_line() {
        let g = geometry();
        for filler in 0..30 {
            let mut src = "Filler paragraph here.\n\n".repeat(filler);
            src.push_str("```rust\n");
            for line in 0..12 {
                src.push_str(&format!("let value_{line} = {line};\n"));
            }
            src.push_str("```\n");
            let doc = markdown::parse(src.as_str());
            let l = laid_out(&doc);
            let pages = paginate(&doc, &l, &g);
            for (index, page) in pages.iter().enumerate() {
                for rect in &page.rects {
                    let holds_a_line = l.runs[page.runs.clone()].iter().any(|run| {
                        let bottom = run.y + DocY::from(metrics::LINE_HEIGHT * run.size);
                        run.y < rect.y + rect.height + SLACK && bottom > rect.y - SLACK
                    });
                    assert!(
                        holds_a_line,
                        "page {index} draws an empty panel fragment with {filler} fillers"
                    );
                }
            }
        }
    }

    /// Rows whose cells wrap over several lines stay whole wherever the
    /// boundary falls; only a row taller than the page itself may split.
    #[test]
    fn a_row_that_fits_a_page_never_splits_wherever_the_break_falls() {
        let g = geometry();
        for filler in 0..30 {
            let mut src = "Filler paragraph here.\n\n".repeat(filler);
            src.push_str("| Setting | What it does |\n|---|---|\n");
            for row in 0..8 {
                src.push_str(&format!(
                    "| option-{row} | A cell written long enough that it wraps over \
                     several lines inside its column and makes the row band tall {row}. |\n"
                ));
            }
            let doc = markdown::parse(src.as_str());
            let l = laid_out(&doc);
            let pages = paginate(&doc, &l, &g);
            for page in &pages {
                for row in &l.table_rows {
                    if row.bottom - row.top > DocY::from(g.content_height()) {
                        continue;
                    }
                    assert!(
                        page.top <= row.top + SLACK || page.top >= row.bottom - SLACK,
                        "a page starts inside a fitting row with {filler} fillers"
                    );
                }
            }
        }
    }

    /// A row of several lines stays whole where the rule of the lone
    /// line moves a break back. Above a last row of one line the break
    /// went back one line, into the row, and the next page started at
    /// the row's band with the row's last lines (Task 512). A front
    /// matter's rows are rows of this kind. The sweep puts a break at
    /// each place of the table: paragraphs above it, keys above the
    /// long value in the front matter.
    #[test]
    fn a_row_above_a_last_row_of_one_line_stays_whole() {
        let g = geometry();
        let long = "A cell written long enough that it wraps over several lines inside its \
                    column and makes the row band tall, with a few words more so that it \
                    takes three lines of the page at this size.";
        let mut cut = Vec::new();
        let mut pages_seen = 0;
        for above in 0..80 {
            let mut table = "Filler paragraph here.\n\n".repeat(above);
            table.push_str("| Setting | What it does |\n|---|---|\n| first | short |\n");
            table.push_str(&format!("| second | {long} |\n| last | x |\n"));
            let mut front = String::from("---\n");
            for key in 0..above {
                front.push_str(&format!("key{key}: value {key}\n"));
            }
            front.push_str(&format!("second: {long}\nlast: x\n---\n\nA paragraph.\n"));
            for (name, src) in [("table", table), ("front matter", front)] {
                let doc = markdown::parse(src.as_str());
                let l = laid_out(&doc);
                let pages = paginate(&doc, &l, &g);
                pages_seen = pages_seen.max(pages.len());
                for (n, row) in l.table_rows.iter().enumerate() {
                    if row.bottom - row.top > DocY::from(g.content_height()) {
                        continue;
                    }
                    let on = pages
                        .iter()
                        .filter(|page| {
                            l.runs[page.runs.clone()]
                                .iter()
                                .any(|run| run.baseline > row.top && run.baseline < row.bottom)
                        })
                        .count();
                    if on > 1 {
                        cut.push((name, above, n));
                    }
                }
            }
        }
        assert!(pages_seen > 1, "the sweep crosses a page");
        assert!(
            cut.is_empty(),
            "rows on two pages (document, lines above, row): {cut:?}"
        );
    }

    /// A row taller than the page cannot stay atomic, so it flows like
    /// a paragraph: pages fill with its lines, the grid clips at the
    /// content box with a closing edge, and the number's margin stays
    /// clear. The field showed the alternative: one line per page for a
    /// hundred pages, columns drawn through the page number.
    #[test]
    fn a_row_taller_than_a_page_flows_and_loses_nothing() {
        let g = geometry();
        let cell = "A very long cell indeed. ".repeat(400);
        let src = format!("| Setting | What it does |\n|---|---|\n| tall | {cell} |\n");
        let doc = markdown::parse(src.as_str());
        let l = laid_out(&doc);
        let band = &l.table_rows[l.table_rows.len() - 1];
        assert!(
            band.bottom - band.top > DocY::from(g.content_height()),
            "the fixture row really is taller than a page"
        );
        let pages = paginate(&doc, &l, &g);
        assert!(pages.len() > 1, "the row spans pages");
        assert_eq!(pages[0].runs.start, 0);
        for pair in pages.windows(2) {
            assert_eq!(pair[0].runs.end, pair[1].runs.start, "no gap, no overlap");
        }
        assert_eq!(pages.last().unwrap().runs.end, l.runs.len());
        let lines = l.runs.len();
        assert!(
            pages.len() < lines / 8,
            "{lines} lines drip across {} pages",
            pages.len()
        );
        for (index, page) in pages.iter().enumerate() {
            for rect in &page.rects {
                assert!(
                    rect.y + rect.height - page.top <= DocY::from(g.content_height()) + SLACK,
                    "page {index} draws grid into the bottom margin"
                );
            }
            for run in &l.runs[page.runs.clone()] {
                let bottom = run.y + DocY::from(metrics::LINE_HEIGHT * run.size);
                assert!(
                    bottom - page.top <= DocY::from(g.content_height()) + SLACK,
                    "page {index} puts a line into the bottom margin"
                );
            }
        }
    }

    #[test]
    fn consume_hands_over_emitted_math_and_the_drain_drops_it() {
        let mut source = String::new();
        for i in 0..40 {
            source.push_str(&format!("Filler paragraph number {i} with body.\n\n"));
            source.push_str("```math\n\\frac{a}{b}\n```\n\n");
        }
        let doc = markdown::parse(source.as_str());
        let mut l = laid_out(&doc);
        let total = l.math_glyphs.len();
        assert!(total > 0, "the fixture lays out math");
        let g = PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0);
        let mut paginator = Paginator::new();
        let pages = paginator.advance(&doc, &l, &g, true);
        assert!(pages.len() > 1, "the fixture spans pages");
        let carried: usize = pages.iter().map(|page| page.math.len()).sum();
        assert_eq!(carried, total, "every glyph lands on a page");
        let consumed = paginator.consume();
        assert_eq!(consumed.math, total, "emitted pages hand their math over");
        l.drain_front(
            consumed.runs,
            consumed.rects,
            consumed.images,
            consumed.math,
        );
        assert!(l.math_glyphs.is_empty(), "the drain drops what pages carry");
    }

    /// The paginator takes the height of a row from the layout it cuts:
    /// under measures other than the standard ones, no row of text
    /// reaches past the end of its page.
    #[test]
    fn no_page_ends_inside_a_row_under_other_measures() {
        let measures = metrics::Measures {
            line: 2.0,
            gap: 2.0,
        };
        // Paragraphs of one to four rows and a heading now and then, so
        // that the pages do not all end at the same place.
        let text: String = (0..400)
            .map(|i| {
                let rows = 1 + (i * 7) % 4;
                let mut block = vec![format!("Paragraph {i}"); rows].join("\\\n");
                block.push_str("\n\n");
                if i % 9 == 4 {
                    block.push_str("## A heading\n\n");
                }
                block
            })
            .collect();
        let doc = markdown::parse(text.as_str());
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let cfg = ViewConfig {
            body_size: 11.0,
            code_size: 9.0,
            measures,
            ..ViewConfig::default()
        };
        let l = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            PageSize::A4.points().0,
        );
        let g = PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0);
        let pages = paginate(&doc, &l, &g);
        assert!(pages.len() > 10, "{} pages", pages.len());
        let content = DocY::from(g.content_height());
        for (number, page) in pages.iter().enumerate() {
            for run in &l.runs[page.runs.clone()] {
                let bottom = run.y + DocY::from(measures.row(run.size));
                assert!(
                    bottom <= page.top + content + SLACK,
                    "page {number}: a row ends at {bottom}, its page at {}",
                    page.top + content
                );
            }
        }
    }

    /// Panels of each shape under some paragraphs, so that a sweep of
    /// the paragraphs puts a page break at each place of each panel: an
    /// alert of two paragraphs, a quote that holds a quote, a quote
    /// that opens on a line of code alone, a quote that is a code
    /// block, a quote that opens on a formula.
    fn panels(filler: usize, rows: usize) -> Document {
        let mut src = "Filler paragraph here.\n\n".repeat(filler);
        if rows > 0 {
            src.push_str(&vec!["A row"; rows].join("\\\n"));
            src.push_str("\n\n");
        }
        src.push_str(
            "> [!NOTE]\n> The first paragraph of the note, written long enough that it wraps \
             over several lines of an A4 page and can be cut between two of them, which \
             takes a few more words than one would think at this width.\n>\n\
             > The second paragraph of the note.\n\n\
             Between.\n\n\
             > A quote.\n>\n> > A quote inside the quote.\n>\n> Back in the quote.\n\n\
             Between.\n\n\
             > `code alone`\n>\n> Then text.\n\n\
             Between.\n\n\
             > ```\n> one\n> two\n> three\n> four\n> five\n> ```\n\n\
             Between.\n\n\
             > ```math\n> \\sum_{i=1}^{n} \\frac{1}{i^2}\n> ```\n>\n> Under the formula.\n\n\
             The end.\n",
        );
        markdown::parse(src.as_str())
    }

    /// The rectangles of a quote's panel among `rects`, top and bottom:
    /// those that touch are one piece.
    fn quote_pieces(rects: &[DecoRect]) -> Vec<(DocY, DocY)> {
        let background = Theme::default_dark().blocks.quote_bg;
        let mut spans: Vec<(DocY, DocY)> = rects
            .iter()
            .filter(|rect| rect.color == background)
            .map(|rect| (rect.y, rect.y + rect.height))
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut pieces: Vec<(DocY, DocY)> = Vec::new();
        for (top, bottom) in spans {
            match pieces.last_mut() {
                Some(last) if top <= last.1 + SLACK => last.1 = last.1.max(bottom),
                _ => pieces.push((top, bottom)),
            }
        }
        pieces
    }

    /// What a page carries, each with its top, its bottom and whether
    /// it is in a quote: its rows of text and the glyphs of its
    /// formulas.
    fn carried(doc: &Document, l: &LayoutDoc, page: &Page) -> Vec<(DocY, DocY, bool)> {
        let quoted = |block: usize| doc.blocks[block].quote_depth > 0;
        let mut things: Vec<(DocY, DocY, bool)> = l.runs[page.runs.clone()]
            .iter()
            .map(|run| {
                let bottom = run.y + DocY::from(l.measures().row(run.size));
                (run.y, bottom, quoted(run.block))
            })
            .collect();
        things.extend(
            page.math
                .iter()
                .map(|glyph| (glyph.top, glyph.bottom, quoted(glyph.block))),
        );
        things.sort_by(|a, b| a.0.total_cmp(&b.0));
        things
    }

    /// A panel keeps the pad of its two ends in the PDF wherever a page
    /// break falls. A page that opens on a panel starts at the panel's
    /// top, so no strip of it is left at the foot of the page before.
    /// A panel that ends a page ends inside the page's content box. A
    /// panel cut by the break is cut at a line, on both pages.
    #[test]
    fn a_panel_keeps_its_pad_wherever_the_break_falls() {
        let g = geometry();
        let content = DocY::from(g.content_height());
        // The body size of `laid_out`.
        let pad = DocY::from(metrics::QUOTE_PAD * 11.0);
        assert!(pad > 0.0, "the pad is some room");
        // How often the sweep met each case, so that none passes
        // without being seen.
        let (mut opened, mut ended, mut cut, mut on_a_formula) = (0, 0, 0, 0);
        for filler in 0..60 {
            for rows in 0..3 {
                let doc = panels(filler, rows);
                let l = laid_out(&doc);
                let whole = quote_pieces(&l.rects);
                assert_eq!(whole.len(), 5, "five panels");
                let pages = paginate(&doc, &l, &g);
                let what = format!("{filler} fillers and {rows} rows");
                // The pages that show the top of each panel, and its end.
                let mut tops = vec![0; whole.len()];
                let mut ends_of = vec![0; whole.len()];
                for (index, page) in pages.iter().enumerate() {
                    let things = carried(&doc, &l, page);
                    for (top, bottom, quoted) in &things {
                        assert!(
                            !quoted
                                || quote_pieces(&page.rects).iter().any(|piece| {
                                    piece.0 <= *top + SLACK && *bottom <= piece.1 + SLACK
                                }),
                            "page {index}: a line of a quote outside its panel, {what}"
                        );
                    }
                    for piece in quote_pieces(&page.rects) {
                        let inside: Vec<&(DocY, DocY, bool)> = things
                            .iter()
                            .filter(|(top, bottom, _)| *top < piece.1 && *bottom > piece.0)
                            .collect();
                        assert!(
                            !inside.is_empty(),
                            "page {index} has a piece of a panel with no line, {what}"
                        );
                        let which = whole
                            .iter()
                            .position(|panel| {
                                panel.0 <= piece.0 + SLACK && piece.1 <= panel.1 + SLACK
                            })
                            .expect("a piece is a part of a panel");
                        let panel = whole[which];
                        let opens = (piece.0 - panel.0).abs() <= SLACK;
                        let ends = (piece.1 - panel.1).abs() <= SLACK;
                        tops[which] += usize::from(opens);
                        ends_of[which] += usize::from(ends);
                        let above = inside
                            .iter()
                            .map(|thing| thing.0)
                            .fold(DocY::MAX, DocY::min);
                        let under = inside
                            .iter()
                            .map(|thing| thing.1)
                            .fold(DocY::MIN, DocY::max);
                        if opens {
                            assert!(
                                above - piece.0 >= pad - SLACK,
                                "page {index}: a first line {} under the top of its panel, {what}",
                                above - piece.0
                            );
                        }
                        if ends {
                            assert!(
                                piece.1 - under >= pad - SLACK,
                                "page {index}: a last line {} above the end of its panel, {what}",
                                piece.1 - under
                            );
                            assert!(
                                piece.1 - page.top <= content + SLACK,
                                "page {index}: the end of a panel is in the bottom margin, {what}"
                            );
                        }
                        if index > 0 && opens && (page.top - piece.0).abs() <= SLACK {
                            opened += 1;
                            if page.math.iter().any(|glyph| glyph.top == above) {
                                on_a_formula += 1;
                            }
                        }
                        let last_of_page = things.last().is_some_and(|last| last.1 == under);
                        if ends && index + 1 < pages.len() && last_of_page {
                            ended += 1;
                        }
                        if !ends {
                            cut += 1;
                        }
                    }
                }
                assert_eq!(tops, vec![1; whole.len()], "the top of a panel, {what}");
                assert_eq!(ends_of, vec![1; whole.len()], "the end of a panel, {what}");
            }
        }
        assert!(opened > 0, "no page opened on a panel");
        assert!(ended > 0, "no page ended on a panel");
        assert!(cut > 0, "no break cut a panel");
        assert!(on_a_formula > 0, "no page opened on a panel's formula");
    }

    /// A panel longer than a page is cut at its lines, as a paragraph
    /// of the page is: the pad under its last line is reserved by that
    /// line alone, not by each line of its last block.
    #[test]
    fn a_panel_longer_than_a_page_is_cut_at_its_lines() {
        let lines = vec!["A line of a long quote, one of many."; 160];
        let plain = markdown::parse(lines.join("\\\n").as_str());
        let quoted = markdown::parse(format!("> {}", lines.join("\\\n> ")).as_str());
        let g = geometry();
        let plain_pages = paginate(&plain, &laid_out(&plain), &g);
        let l = laid_out(&quoted);
        let pages = paginate(&quoted, &l, &g);
        assert!(plain_pages.len() > 2, "{} pages", plain_pages.len());
        assert!(
            pages.len() <= plain_pages.len() + 1,
            "{} pages for the quote, {} for the same lines on the page",
            pages.len(),
            plain_pages.len()
        );
        for page in &pages {
            for run in &l.runs[page.runs.clone()] {
                let bottom = run.y + DocY::from(l.measures().row(run.size));
                assert!(bottom - page.top <= DocY::from(g.content_height()) + SLACK);
            }
        }
    }
}
