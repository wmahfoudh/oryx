//! XHTML to blocks: the DOM walker book chapters parse through. The
//! walker owns the growing book, blocks and the synthetic source the
//! spans index; it knows nothing of EPUB packaging.
//!
//! The element mapping is the Embedded HTML table applied from a tree:
//! the same tags with the same meanings as the markdown scanner, whose
//! `slug` and `trim_cell` it shares so books and READMEs agree. Anything
//! unmapped strips to its inner text.

use std::cell::Cell;

use html5ever::buffer_queue::BufferQueue;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};
use html5ever::tree_builder::{TreeBuilder, TreeSink};
use html5ever::TokenizerResult;
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use crate::doc::markdown::{slug, trim_cell};
use crate::doc::model::{
    seal_blocks, space_separator, Block, BlockKind, CodeBody, DetailsGroup, Marker, Span,
    SpanImage, SpanScript, TableRows,
};

/// Structural containers with no mapping of their own: a paragraph ends
/// on both sides, their children walk as usual.
const BOUNDARY_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "figcaption",
    "figure",
    "footer",
    "header",
    "main",
    "nav",
    "section",
];

/// Subtrees with no rendered text. `<head>` walks normally: its `<style>`
/// feeds the emphasis table and `<title>` is skipped on its own.
const SKIP_TAGS: &[&str] = &["script", "template", "title"];

/// Font families whose presence first in a `font-family` list marks
/// typewriter text; the generic `monospace` anywhere does the same.
const MONO_FACES: &[&str] = &[
    "andale mono",
    "consolas",
    "courier",
    "courier new",
    "courier prime",
    "dejavu sans mono",
    "fira code",
    "fira mono",
    "liberation mono",
    "lucida console",
    "menlo",
    "monaco",
    "roboto mono",
    "source code pro",
    "ubuntu mono",
];

/// The emphasis traits a stylesheet may speak about; everything else in
/// a book's CSS is discarded unread.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EmphasisFlags {
    pub italic: bool,
    pub bold: bool,
    pub strike: bool,
    pub underline: bool,
    pub sub: bool,
    pub sup: bool,
    pub mono: bool,
    pub centered: bool,
    /// Text placed at the right: each line ends at the right edge.
    pub right: bool,
    /// Justified text: not centered, and no word on where a single
    /// line goes, so a lone image under it is not placed.
    pub justified: bool,
}

/// What one selector says: traits it turns on and traits it explicitly
/// turns off (`normal`, `none`); an unmentioned trait inherits.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Emphasis {
    pub set: EmphasisFlags,
    pub clear: EmphasisFlags,
}

/// Where a block's lines go, by the word of a paragraph or a division.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Center,
    Right,
    /// Left, start or end: where the lines' direction puts them.
    Natural,
}

macro_rules! each_trait {
    ($macro:ident) => {
        $macro!(italic);
        $macro!(bold);
        $macro!(strike);
        $macro!(underline);
        $macro!(sub);
        $macro!(sup);
        $macro!(mono);
        $macro!(centered);
        $macro!(right);
        $macro!(justified);
    };
}

impl Emphasis {
    /// Later rules win per trait, CSS order semantics without a cascade.
    fn overwrite(&mut self, from: Emphasis) {
        macro_rules! merge {
            ($f:ident) => {
                if from.set.$f || from.clear.$f {
                    self.set.$f = from.set.$f;
                    self.clear.$f = from.clear.$f;
                }
            };
        }
        each_trait!(merge);
    }

    /// Whether any span trait is mentioned; the place of the lines is a
    /// block trait and goes its own path.
    fn mentions_inline(&self) -> bool {
        let (s, c) = (&self.set, &self.clear);
        s.italic
            || s.bold
            || s.strike
            || s.underline
            || s.sub
            || s.sup
            || s.mono
            || c.italic
            || c.bold
            || c.strike
            || c.underline
            || c.sub
            || c.sup
            || c.mono
    }

    /// The block trait: where the lines go, None unmentioned.
    fn place(&self) -> Option<Place> {
        if self.set.centered {
            Some(Place::Center)
        } else if self.set.right {
            Some(Place::Right)
        } else if self.clear.centered {
            Some(Place::Natural)
        } else {
            None
        }
    }

    /// Whether the text is justified, which clears a centering but
    /// places nothing: a justified single line stays where it starts.
    fn justified(&self) -> bool {
        self.set.justified
    }
}

/// The inherited CSS emphasis at a point in the tree: per trait, forced
/// on, forced off, or inherited from the tags.
#[derive(Debug, Default, Clone, Copy)]
struct CssState {
    italic: Option<bool>,
    bold: Option<bool>,
    strike: Option<bool>,
    underline: Option<bool>,
    sub: Option<bool>,
    sup: Option<bool>,
    mono: Option<bool>,
}

impl CssState {
    fn apply(mut self, e: &Emphasis) -> CssState {
        macro_rules! apply {
            ($f:ident) => {
                if e.set.$f {
                    self.$f = Some(true);
                } else if e.clear.$f {
                    self.$f = Some(false);
                }
            };
        }
        apply!(italic);
        apply!(bold);
        apply!(strike);
        apply!(underline);
        apply!(sub);
        apply!(sup);
        apply!(mono);
        self
    }
}

/// The six-property reading of a book's stylesheets: class and element
/// selectors mapped to emphasis, everything else discarded unread. Not
/// a CSS engine; there is no cascade and no specificity beyond element,
/// class, element.class in that order.
#[derive(Default)]
pub struct EmphasisTable {
    rules: std::collections::HashMap<(String, String), Emphasis>,
}

impl EmphasisTable {
    /// Folds one stylesheet in. Rules under combinators, pseudo-classes,
    /// ids, or attribute selectors are skipped whole; at-rules skip with
    /// their blocks.
    pub fn add_css(&mut self, css: &str) {
        let css = strip_comments(css);
        let mut rest = css.as_str();
        loop {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            if rest.starts_with('@') {
                rest = skip_at_rule(rest);
                continue;
            }
            let Some(open) = rest.find('{') else {
                break;
            };
            let Some(close) = rest[open..].find('}') else {
                break;
            };
            let selectors = &rest[..open];
            let emphasis = Self::declarations(&rest[open + 1..open + close]);
            if emphasis != Emphasis::default() {
                for selector in selectors.split(',') {
                    if let Some(key) = selector_key(selector) {
                        self.rules.entry(key).or_default().overwrite(emphasis);
                    }
                }
            }
            rest = &rest[open + close + 1..];
        }
    }

    /// Reads one declaration block for the six properties.
    pub fn declarations(text: &str) -> Emphasis {
        let mut out = Emphasis::default();
        for declaration in text.split(';') {
            let Some((property, value)) = declaration.split_once(':') else {
                continue;
            };
            let property = property.trim().to_ascii_lowercase();
            let value = value.trim().to_ascii_lowercase();
            let value = without_important(&value).to_string();
            match property.as_str() {
                "font-style" => {
                    if value.contains("italic") || value.contains("oblique") {
                        out.set.italic = true;
                        out.clear.italic = false;
                    } else if value == "normal" {
                        out.set.italic = false;
                        out.clear.italic = true;
                    }
                }
                "font-weight" => {
                    let heavy = value == "bold"
                        || value == "bolder"
                        || value
                            .split_whitespace()
                            .next()
                            .and_then(|v| v.parse::<u32>().ok())
                            .is_some_and(|w| w >= 600);
                    if heavy {
                        out.set.bold = true;
                        out.clear.bold = false;
                    } else if value == "normal"
                        || value == "lighter"
                        || value.parse::<u32>().is_ok()
                    {
                        out.set.bold = false;
                        out.clear.bold = true;
                    }
                }
                "text-decoration" | "text-decoration-line" => {
                    if value.split_whitespace().any(|w| w == "none") {
                        out.set.strike = false;
                        out.clear.strike = true;
                        out.set.underline = false;
                        out.clear.underline = true;
                    } else {
                        if value.split_whitespace().any(|w| w == "line-through") {
                            out.set.strike = true;
                            out.clear.strike = false;
                        }
                        if value.split_whitespace().any(|w| w == "underline") {
                            out.set.underline = true;
                            out.clear.underline = false;
                        }
                    }
                }
                "vertical-align" => match value.as_str() {
                    "sub" => {
                        out.set.sub = true;
                        out.clear.sub = false;
                        out.set.sup = false;
                        out.clear.sup = true;
                    }
                    "super" => {
                        out.set.sup = true;
                        out.clear.sup = false;
                        out.set.sub = false;
                        out.clear.sub = true;
                    }
                    "baseline" => {
                        out.set.sub = false;
                        out.clear.sub = true;
                        out.set.sup = false;
                        out.clear.sup = true;
                    }
                    _ => {}
                },
                // `left`, `start` and `end` leave the lines where their
                // direction puts them: the walker does not know the
                // direction, which `start` and `end` follow.
                "text-align" => {
                    let (centered, right, justified) = match value.as_str() {
                        "center" => (true, false, false),
                        "right" => (false, true, false),
                        "left" | "start" | "end" => (false, false, false),
                        "justify" => (false, false, true),
                        _ => continue,
                    };
                    out.set.centered = centered;
                    out.clear.centered = !centered;
                    out.set.right = right;
                    out.clear.right = !right;
                    out.set.justified = justified;
                    out.clear.justified = !justified;
                }
                "font-family" => {
                    let mut families = value
                        .split(',')
                        .map(|f| f.trim().trim_matches(['"', '\'']).trim());
                    let generic = families.clone().any(|f| f == "monospace");
                    let first_known = families.next().is_some_and(|f| MONO_FACES.contains(&f));
                    if generic || first_known {
                        out.set.mono = true;
                        out.clear.mono = false;
                    } else {
                        out.set.mono = false;
                        out.clear.mono = true;
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The emphasis for one element: element rule, then class rules,
    /// then element.class rules, later lookups winning per trait.
    pub fn resolve(&self, element: &str, class_attr: &str) -> Emphasis {
        let mut out = Emphasis::default();
        if self.rules.is_empty() {
            return out;
        }
        let element = element.to_ascii_lowercase();
        if let Some(e) = self.rules.get(&(element.clone(), String::new())) {
            out.overwrite(*e);
        }
        for class in class_attr.split_whitespace() {
            if let Some(e) = self.rules.get(&(String::new(), class.to_string())) {
                out.overwrite(*e);
            }
        }
        for class in class_attr.split_whitespace() {
            if let Some(e) = self.rules.get(&(element.clone(), class.to_string())) {
                out.overwrite(*e);
            }
        }
        out
    }
}

/// Raw text of a subtree, tags dropped; the `<style>` body reader.
fn collect_text(node: &Handle, out: &mut String) {
    if let NodeData::Text { contents } = &node.data {
        out.push_str(&contents.borrow());
    }
    for child in node.children.borrow().iter() {
        collect_text(child, out);
    }
}

/// A declaration's value without its `!important`, which CSS allows
/// with blanks between the two words. The value is in lower case.
fn without_important(value: &str) -> &str {
    let value = value.trim();
    match value.strip_suffix("important") {
        Some(rest) => match rest.trim_end().strip_suffix('!') {
            Some(rest) => rest.trim_end(),
            None => value,
        },
        None => value,
    }
}

/// The tokens of a chapter on their way to the tree builder. A chapter
/// is XHTML, where `<br></br>` is one break, and HTML reads the end tag
/// `</br>` as a second `<br>`. The end tag that closes an open `<br>` is
/// dropped here. Any other `</br>` is a break, as HTML reads it.
struct ChapterTokens {
    tree: TreeBuilder<Handle, RcDom>,
    /// The `<br>` start tags not self-closed and not closed yet. Text
    /// sets it back to zero: hand-written HTML writes `<br>` with no end
    /// tag, and a later `</br>` there is a break.
    open_breaks: Cell<usize>,
}

impl TokenSink for ChapterTokens {
    type Handle = Handle;

    fn process_token(&self, token: Token, line_number: u64) -> TokenSinkResult<Handle> {
        match &token {
            Token::TagToken(tag) if tag.name == html5ever::local_name!("br") => {
                let open = self.open_breaks.get();
                match tag.kind {
                    TagKind::StartTag if !tag.self_closing => self.open_breaks.set(open + 1),
                    TagKind::EndTag if open > 0 => {
                        self.open_breaks.set(open - 1);
                        return TokenSinkResult::Continue;
                    }
                    _ => {}
                }
            }
            Token::CharacterTokens(text) if !text.bytes().all(|b| b.is_ascii_whitespace()) => {
                self.open_breaks.set(0)
            }
            Token::NullCharacterToken => self.open_breaks.set(0),
            _ => {}
        }
        self.tree.process_token(token, line_number)
    }

    fn end(&self) {
        self.tree.end();
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.tree
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

/// `html5ever::parse_document` with `ChapterTokens` between the
/// tokenizer and the tree builder; the loop is the driver's.
fn parse_chapter(xhtml: &str) -> RcDom {
    let tokens = ChapterTokens {
        tree: TreeBuilder::new(RcDom::default(), Default::default()),
        open_breaks: Cell::new(0),
    };
    let tokenizer = Tokenizer::new(tokens, Default::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(xhtml));
    while !matches!(tokenizer.feed(&input), TokenizerResult::Done) {}
    tokenizer.end();
    tokenizer.sink.tree.sink.finish()
}

/// `element`, `.class`, or `element.class`; anything else is None.
fn selector_key(selector: &str) -> Option<(String, String)> {
    let selector = selector.trim();
    if selector.is_empty()
        || selector
            .chars()
            .any(|c| c.is_whitespace() || ">+~:[#*\"'&()".contains(c))
    {
        return None;
    }
    let mut parts = selector.split('.');
    let element = parts.next().unwrap_or("").to_ascii_lowercase();
    let class = parts.next().unwrap_or("").to_string();
    if parts.next().is_some() || (element.is_empty() && class.is_empty()) {
        return None;
    }
    Some((element, class))
}

/// Joins an href onto a base directory: `../` collapses, `./` drops, a
/// leading `/` starts from the archive root, and percent escapes decode,
/// since hrefs are URLs and archive names are not.
pub(crate) fn join_href(base: &str, href: &str) -> String {
    let href = percent_decode(href);
    let mut parts: Vec<&str> = if href.starts_with('/') {
        Vec::new()
    } else {
        base.split('/').filter(|p| !p.is_empty()).collect()
    };
    for segment in href.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// Decodes `%XX` escapes, leaving a `%` that no two hex digits follow as
/// it is. The digits are read as bytes, so a multibyte character after
/// the `%` is simply not an escape.
pub(crate) fn percent_decode(href: &str) -> std::borrow::Cow<'_, str> {
    if !href.contains('%') {
        return std::borrow::Cow::Borrowed(href);
    }
    let bytes = href.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| hex_pair(bytes.get(i + 1..i + 3)?))
            .flatten();
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    std::borrow::Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

/// The byte two ASCII hex digits spell, None for anything else.
fn hex_pair(digits: &[u8]) -> Option<u8> {
    let digit = |byte: u8| (byte as char).to_digit(16);
    Some((digit(*digits.first()?)? * 16 + digit(*digits.get(1)?)?) as u8)
}

/// An inline `<svg>` subtree awaiting rasterization: its serialized
/// markup and the raw hrefs its `<image>` elements reference, for the
/// caller to inline before decoding.
pub struct PendingSvg {
    pub key: String,
    pub markup: String,
    pub refs: Vec<String>,
}

fn serialize_subtree(node: &Handle) -> String {
    let mut out = Vec::new();
    let handle: markup5ever_rcdom::SerializableHandle = node.clone().into();
    let opts = html5ever::serialize::SerializeOpts {
        traversal_scope: html5ever::serialize::TraversalScope::IncludeNode,
        ..Default::default()
    };
    let _ = html5ever::serialize::serialize(&mut out, &handle, opts);
    String::from_utf8_lossy(&out).into_owned()
}

/// Archive hrefs referenced by `<image>` elements in an svg subtree;
/// data URIs and remote URLs stay as they are.
fn svg_refs(node: &Handle, out: &mut Vec<String>) {
    if let NodeData::Element { name, attrs, .. } = &node.data {
        if name.local.as_ref().eq_ignore_ascii_case("image") {
            for a in attrs.borrow().iter() {
                if a.name.local.as_ref() == "href" {
                    let value = a.value.to_string();
                    if !value.starts_with("data:") && !value.starts_with("http") {
                        out.push(value);
                    }
                }
            }
        }
    }
    for child in node.children.borrow().iter() {
        svg_refs(child, out);
    }
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        match rest[start..].find("*/") {
            Some(end) => rest = &rest[start + end + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Skips an at-rule: to its semicolon, or over its balanced block.
fn skip_at_rule(rest: &str) -> &str {
    let stop = rest.find(['{', ';']);
    match stop {
        Some(i) if rest.as_bytes()[i] == b';' => &rest[i + 1..],
        Some(mut i) => {
            let bytes = rest.as_bytes();
            let mut depth = 0usize;
            while i < bytes.len() {
                match bytes[i] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            return &rest[i + 1..];
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            ""
        }
        None => "",
    }
}

struct ListLevel {
    ordered: bool,
    next: u64,
    item_open: bool,
}

#[derive(Default)]
struct Pre {
    language: Option<String>,
    text: String,
}

#[derive(Default)]
struct TableAcc {
    header: Vec<Vec<Span>>,
    rows: Vec<Vec<Vec<Span>>>,
    caption: Option<Vec<Span>>,
    row: Vec<Vec<Span>>,
    row_all_th: bool,
    in_thead: bool,
    in_caption: bool,
    cell_open: bool,
}

pub struct Walker {
    source: String,
    blocks: Vec<Block>,
    details: Vec<DetailsGroup>,
    details_summarized: Vec<bool>,
    details_start: Vec<usize>,
    details_stack: Vec<u16>,
    /// Spans of the paragraph being gathered; text owned until `emit`
    /// appends it to the source and stamps the ranges.
    spans: Vec<Span>,
    /// A whitespace run is pending; the next visible character spends it.
    space: bool,
    quote_depth: u8,
    /// The word of each open paragraph or division on where its lines
    /// go, None when it says nothing.
    place: Vec<Option<Place>>,
    bold: u16,
    italic: u16,
    strike: u16,
    underline: u16,
    marked: u16,
    coded: u16,
    sub: u16,
    sup: u16,
    small: u16,
    link: Option<String>,
    dt: bool,
    lists: Vec<ListLevel>,
    pre: Option<Pre>,
    table: Option<TableAcc>,
    emphasis: EmphasisTable,
    /// Inherited CSS emphasis down the tree; the root is all-inherit.
    css: Vec<CssState>,
    /// The current chapter's directory inside the archive; relative
    /// image sources resolve against it.
    base: String,
    /// The current chapter's own archive path, the anchor keys' prefix.
    chapter_path: String,
    /// `path` and `path#id` to source offsets, recorded as the walk
    /// passes chapters and ids.
    anchors: Vec<(String, usize)>,
    /// Archive paths of every spine item; a relative href landing
    /// outside this set renders as plain text.
    book_files: std::collections::HashSet<String>,
    /// Image sources the current chapter referenced, for extraction.
    images: Vec<String>,
    /// Inline `<svg>` subtrees the current chapter held.
    svgs: Vec<PendingSvg>,
    svg_serial: u32,
}

impl Default for Walker {
    fn default() -> Self {
        Walker::new()
    }
}

impl Walker {
    pub fn new() -> Walker {
        Walker {
            source: String::new(),
            blocks: Vec::new(),
            details: Vec::new(),
            details_summarized: Vec::new(),
            details_start: Vec::new(),
            details_stack: Vec::new(),
            spans: Vec::new(),
            space: false,
            quote_depth: 0,
            place: Vec::new(),
            bold: 0,
            italic: 0,
            strike: 0,
            underline: 0,
            marked: 0,
            coded: 0,
            sub: 0,
            sup: 0,
            small: 0,
            link: None,
            dt: false,
            lists: Vec::new(),
            pre: None,
            table: None,
            emphasis: EmphasisTable::default(),
            css: vec![CssState::default()],
            base: String::new(),
            chapter_path: String::new(),
            anchors: Vec::new(),
            book_files: std::collections::HashSet::new(),
            images: Vec::new(),
            svgs: Vec::new(),
            svg_serial: 0,
        }
    }

    /// The book's stylesheet reading; chapters' own `<style>` elements
    /// fold in as they walk.
    pub fn set_emphasis(&mut self, table: EmphasisTable) {
        self.emphasis = table;
    }

    /// The chapter about to walk, by its archive path: relative sources
    /// resolve against its directory, and its start is recorded as the
    /// bare-path anchor.
    pub fn set_chapter(&mut self, path: &str) {
        self.base = match path.rfind('/') {
            Some(slash) => path[..slash].to_string(),
            None => String::new(),
        };
        self.chapter_path = path.to_string();
        self.anchors.push((path.to_string(), self.pending_pos()));
    }

    /// The spine's archive paths, for deciding which hrefs are links.
    pub fn set_book_files(&mut self, files: std::collections::HashSet<String>) {
        self.book_files = files;
    }

    /// Anchors recorded so far; the whole map, not a delta.
    pub fn anchors(&self) -> &[(String, usize)] {
        &self.anchors
    }

    /// Where the next visible character will land in the source.
    fn pending_pos(&self) -> usize {
        self.source.len()
            + self.spans.iter().map(|s| s.raw_text().len()).sum::<usize>()
            + usize::from(self.space)
    }

    /// Image sources referenced since the last take, resolved.
    pub fn take_images(&mut self) -> Vec<String> {
        std::mem::take(&mut self.images)
    }

    /// Inline svgs gathered since the last take.
    pub fn take_svgs(&mut self) -> Vec<PendingSvg> {
        std::mem::take(&mut self.svgs)
    }

    /// Parses one chapter and walks it. html5ever never fails; malformed
    /// markup yields whatever text it holds.
    pub fn walk_chapter(&mut self, xhtml: &str) {
        let dom = parse_chapter(xhtml);
        self.walk(&dom.document);
        self.flush();
    }

    /// The seam before spine item `spine`; extra space in layout, a
    /// forced page break in export. Emission stamps the marker's empty
    /// range at the seam, keeping blocks ordered by source offset for
    /// the offset-to-block search.
    pub fn chapter_break(&mut self, spine: usize) {
        self.flush();
        self.emit(BlockKind::ChapterBreak { spine });
    }

    /// Seals every span against the finished source and hands the book
    /// over: blocks, source, details groups.
    pub fn finish(mut self) -> (Vec<Block>, String, Vec<DetailsGroup>) {
        self.flush();
        seal_blocks(&mut self.blocks, &self.source);
        (self.blocks, self.source, self.details)
    }

    /// A sealed copy of the book so far, the walker left to continue;
    /// the prefix document at open. Sealing decides by text and offset,
    /// so the copy equals the same blocks inside a later `finish`.
    pub fn snapshot(&self) -> (Vec<Block>, String, Vec<DetailsGroup>) {
        let mut blocks = self.blocks.clone();
        seal_blocks(&mut blocks, &self.source);
        (blocks, self.source.clone(), self.details.clone())
    }

    /// Bytes of book text walked so far; the prefix cut reads it.
    pub fn source_len(&self) -> usize {
        self.source.len()
    }

    /// Walks a DOM subtree into the model.
    pub fn walk(&mut self, node: &Handle) {
        match &node.data {
            NodeData::Text { contents } => self.text(&contents.borrow()),
            NodeData::Element { name, attrs, .. } => {
                let tag = name.local.as_ref().to_ascii_lowercase();
                let attr = |key: &str| -> Option<String> {
                    attrs
                        .borrow()
                        .iter()
                        .find(|a| a.name.local.as_ref().eq_ignore_ascii_case(key))
                        .map(|a| a.value.to_string())
                };
                self.element(&tag, &attr, node);
            }
            NodeData::Document => self.children(node),
            _ => {}
        }
    }

    fn children(&mut self, node: &Handle) {
        for child in node.children.borrow().iter() {
            self.walk(child);
        }
    }

    fn element(&mut self, tag: &str, attr: &dyn Fn(&str) -> Option<String>, node: &Handle) {
        if SKIP_TAGS.contains(&tag) {
            return;
        }
        if let Some(id) = attr("id") {
            self.anchors
                .push((format!("{}#{id}", self.chapter_path), self.pending_pos()));
        }
        let class_attr = attr("class").unwrap_or_default();
        let mut emphasis = self.emphasis.resolve(tag, &class_attr);
        if let Some(style) = attr("style") {
            emphasis.overwrite(EmphasisTable::declarations(&style));
        }
        let pushed = emphasis.mentions_inline();
        if pushed {
            let top = *self.css.last().expect("the root css state");
            self.css.push(top.apply(&emphasis));
        }
        self.dispatch(tag, attr, node, &emphasis);
        if pushed {
            self.css.pop();
        }
    }

    fn dispatch(
        &mut self,
        tag: &str,
        attr: &dyn Fn(&str) -> Option<String>,
        node: &Handle,
        emphasis: &Emphasis,
    ) {
        // Inside a table, block structure flattens into the open cell;
        // only the table family and inline styling keep their meaning.
        let in_table = self.table.is_some();
        match tag {
            "br" => self.linebreak(),
            "style" => {
                let mut css = String::new();
                collect_text(node, &mut css);
                self.emphasis.add_css(&css);
            }
            "img" => {
                let alt = attr("alt").unwrap_or_default();
                let src = attr("src")
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                match src {
                    Some(src) => {
                        let src = if src.starts_with("http://") || src.starts_with("https://") {
                            src
                        } else {
                            join_href(&self.base, &src)
                        };
                        let mut span = self.style();
                        span.set_text(alt);
                        span.image = Some(Box::new(SpanImage {
                            src: src.clone(),
                            width: attr("width").and_then(|v| v.parse().ok()),
                            height: attr("height").and_then(|v| v.parse().ok()),
                        }));
                        self.spans.push(span);
                        self.images.push(src);
                    }
                    None => self.push_str(&alt),
                }
            }
            "svg" => {
                let key = format!("svg:{}:{}", self.base, self.svg_serial);
                self.svg_serial += 1;
                let markup = serialize_subtree(node);
                let mut refs = Vec::new();
                svg_refs(node, &mut refs);
                let mut span = self.style();
                span.set_text("");
                span.image = Some(Box::new(SpanImage {
                    src: key.clone(),
                    width: attr("width").and_then(|v| v.parse().ok()),
                    height: attr("height").and_then(|v| v.parse().ok()),
                }));
                self.spans.push(span);
                self.svgs.push(PendingSvg { key, markup, refs });
            }
            "a" => {
                let target = attr("href").and_then(|href| {
                    if href.starts_with("http://") || href.starts_with("https://") {
                        return Some(href);
                    }
                    // A book-internal href: resolved now, followed at
                    // click time through the anchor map. A target
                    // outside the spine stays plain text.
                    let (path, fragment) = match href.split_once('#') {
                        Some((p, f)) => (p, Some(f)),
                        None => (href.as_str(), None),
                    };
                    let resolved = if path.is_empty() {
                        self.chapter_path.clone()
                    } else {
                        join_href(&self.base, path)
                    };
                    if !self.book_files.contains(&resolved) {
                        return None;
                    }
                    match fragment {
                        Some(f) => Some(format!("book:{resolved}#{f}")),
                        None => Some(format!("book:{resolved}")),
                    }
                });
                let prior = self.link.take();
                self.link = target.or_else(|| prior.clone());
                self.children(node);
                self.link = prior;
            }
            "b" | "strong" => self.styled(&mut |w| &mut w.bold, node),
            "i" | "em" | "cite" | "dfn" | "var" => self.styled(&mut |w| &mut w.italic, node),
            "s" | "del" | "strike" => self.styled(&mut |w| &mut w.strike, node),
            "u" | "ins" => self.styled(&mut |w| &mut w.underline, node),
            "mark" => self.styled(&mut |w| &mut w.marked, node),
            "sub" => self.styled(&mut |w| &mut w.sub, node),
            "sup" => self.styled(&mut |w| &mut w.sup, node),
            "small" => self.styled(&mut |w| &mut w.small, node),
            "code" if self.pre.is_some() => {
                let pre = self.pre.as_mut().expect("pre is open");
                pre.language =
                    attr("class").and_then(|c| c.strip_prefix("language-").map(str::to_string));
                self.children(node);
            }
            "code" | "kbd" | "samp" | "tt" => self.styled(&mut |w| &mut w.coded, node),
            "q" => {
                self.push_glyph("\u{201C}");
                self.children(node);
                self.push_glyph("\u{201D}");
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if !in_table => {
                let level = tag.as_bytes()[1] - b'0';
                self.flush();
                self.children(node);
                let mut spans = std::mem::take(&mut self.spans);
                trim_cell(&mut spans);
                let anchor = slug(&spans);
                self.emit(BlockKind::Heading {
                    level,
                    spans,
                    anchor,
                });
            }
            "p" | "div" if !in_table => {
                // The stylesheet's word first, the attribute's when the
                // stylesheet says nothing: the attribute is a presentational
                // hint, which any stylesheet rule overrides. Justify places
                // nothing: a justified single line stays where it starts.
                let word = match emphasis.place() {
                    Some(Place::Natural) => (!emphasis.justified()).then_some(Place::Natural),
                    Some(place) => Some(place),
                    None => match attr("align").map(|a| a.to_ascii_lowercase()).as_deref() {
                        Some("center") => Some(Place::Center),
                        Some("right") => Some(Place::Right),
                        Some("left") => Some(Place::Natural),
                        _ => None,
                    },
                };
                // The content pending before this block belongs to the
                // enclosing blocks and takes their words, not this one's.
                self.flush();
                self.place.push(word);
                self.children(node);
                self.flush();
                self.place.pop();
            }
            "blockquote" if !in_table => {
                self.flush();
                self.quote_depth = self.quote_depth.saturating_add(1);
                self.children(node);
                self.flush();
                self.quote_depth = self.quote_depth.saturating_sub(1);
            }
            "pre" if !in_table => {
                self.flush();
                self.pre = Some(Pre::default());
                self.children(node);
                self.pre_close();
            }
            "hr" if !in_table => {
                self.flush();
                self.emit(BlockKind::Rule);
            }
            "ul" | "ol" if !in_table => {
                if self.lists.is_empty() {
                    self.flush();
                } else {
                    // A nested list opens inside an item: the item's own
                    // text emits first, GitHub's rendering order.
                    self.li_close();
                }
                let next = (tag == "ol")
                    .then(|| attr("start").and_then(|s| s.parse().ok()))
                    .flatten()
                    .unwrap_or(1);
                self.lists.push(ListLevel {
                    ordered: tag == "ol",
                    next,
                    item_open: false,
                });
                self.children(node);
                self.li_close();
                self.lists.pop();
            }
            "li" if !in_table => {
                if self.lists.is_empty() {
                    self.children(node);
                    return;
                }
                self.li_close();
                self.spans.clear();
                let top = self.lists.last_mut().expect("a list is open");
                top.item_open = true;
                self.children(node);
                self.li_close();
            }
            "dl" if !in_table => {
                self.flush();
                self.children(node);
                self.flush();
            }
            "dt" if !in_table => {
                self.flush();
                self.spans.clear();
                self.dt = true;
                self.children(node);
                self.dt_close();
            }
            "dd" if !in_table => {
                self.flush();
                self.spans.clear();
                self.children(node);
                let mut spans = std::mem::take(&mut self.spans);
                trim_cell(&mut spans);
                if !spans.is_empty() {
                    self.emit(BlockKind::ListItem {
                        marker: Marker::None,
                        depth: 0,
                        spans,
                    });
                }
            }
            "details" if !in_table => {
                self.flush();
                let id = self.details.len() as u16;
                self.details.push(DetailsGroup {
                    parent: self.details_stack.last().copied(),
                    open: attr("open").is_some(),
                });
                self.details_summarized.push(false);
                self.details_start.push(self.blocks.len());
                self.details_stack.push(id);
                self.children(node);
                self.flush();
                self.details_stack.pop();
                self.summarize(id);
            }
            "summary" if !in_table => {
                let Some(&id) = self.details_stack.last() else {
                    self.children(node);
                    return;
                };
                self.flush();
                self.spans.clear();
                self.children(node);
                let mut spans = std::mem::take(&mut self.spans);
                trim_cell(&mut spans);
                self.emit(BlockKind::Summary { spans, group: id });
                self.details_summarized[id as usize] = true;
            }
            "table" if !in_table => {
                self.flush();
                self.table = Some(TableAcc::default());
                self.children(node);
                self.table_close();
            }
            "caption" if in_table => {
                let t = self.table.as_mut().expect("a table is open");
                t.in_caption = true;
                self.spans.clear();
                self.children(node);
                let mut spans = std::mem::take(&mut self.spans);
                trim_cell(&mut spans);
                let t = self.table.as_mut().expect("a table is open");
                t.in_caption = false;
                if !spans.is_empty() {
                    t.caption = Some(spans);
                }
            }
            "thead" if in_table => {
                self.table.as_mut().expect("a table is open").in_thead = true;
                self.children(node);
                self.table.as_mut().expect("a table is open").in_thead = false;
            }
            "tr" if in_table => {
                {
                    let t = self.table.as_mut().expect("a table is open");
                    t.row.clear();
                    t.row_all_th = true;
                }
                self.children(node);
                self.row_close();
            }
            "th" | "td" if in_table => {
                {
                    let t = self.table.as_mut().expect("a table is open");
                    t.cell_open = true;
                    t.row_all_th &= tag == "th";
                }
                self.spans.clear();
                self.children(node);
                let mut spans = std::mem::take(&mut self.spans);
                trim_cell(&mut spans);
                let t = self.table.as_mut().expect("a table is open");
                t.cell_open = false;
                t.row.push(spans);
            }
            "picture" => self.children(node),
            _ if BOUNDARY_TAGS.contains(&tag) && !in_table => {
                self.flush();
                self.children(node);
                self.flush();
            }
            // Everything unmapped strips to its inner text.
            _ => self.children(node),
        }
    }

    /// Bumps one style counter around the subtree.
    fn styled(&mut self, field: &mut dyn Fn(&mut Walker) -> &mut u16, node: &Handle) {
        *field(self) += 1;
        self.children(node);
        let counter = field(self);
        *counter = counter.saturating_sub(1);
    }

    /// A span carrying the current inline style and no text yet. The
    /// CSS state decides a mentioned trait either way; the tag counters
    /// decide the rest.
    fn style(&self) -> Span {
        let css = self.css.last().copied().unwrap_or_default();
        let mut span = Span::plain("");
        span.bold = css.bold.unwrap_or(self.bold > 0 || self.dt);
        span.italic = css.italic.unwrap_or(self.italic > 0);
        span.strike = css.strike.unwrap_or(self.strike > 0);
        span.underline = css.underline.unwrap_or(self.underline > 0);
        span.mark = self.marked > 0;
        span.code = css.mono.unwrap_or(self.coded > 0);
        span.script = if css.sub.unwrap_or(self.sub > 0) {
            SpanScript::Sub
        } else if css.sup.unwrap_or(self.sup > 0) {
            SpanScript::Sup
        } else if self.small > 0 {
            SpanScript::Small
        } else {
            SpanScript::None
        };
        span.link = self.link.clone();
        span
    }

    fn same_style(a: &Span, b: &Span) -> bool {
        a.bold == b.bold
            && a.italic == b.italic
            && a.strike == b.strike
            && a.underline == b.underline
            && a.mark == b.mark
            && a.code == b.code
            && a.script == b.script
            && a.link == b.link
            && a.image.is_none()
            && b.image.is_none()
    }

    /// Appends text in the current style, merging into the last span
    /// when the styles match. A `<br>` stays a span of its own: the
    /// layout breaks a line only at a span that is `"\n"` alone.
    fn push_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let style = self.style();
        match self.spans.last_mut() {
            Some(last) if last.raw_text() != "\n" && Self::same_style(last, &style) => {
                last.raw_text_mut().push_str(text)
            }
            _ => {
                let mut span = style;
                span.set_text(text);
                self.spans.push(span);
            }
        }
    }

    /// A styled quotation glyph for `<q>`.
    fn push_glyph(&mut self, glyph: &str) {
        self.push_str(glyph);
    }

    /// `<br>`: its own newline span, the plain-text path's shape, so
    /// layout starts a fresh line.
    fn linebreak(&mut self) {
        if let Some(pre) = self.pre.as_mut() {
            pre.text.push('\n');
            return;
        }
        self.space = false;
        let mut span = Span::plain("\n");
        span.range = 0..0;
        self.spans.push(span);
    }

    fn text(&mut self, text: &str) {
        if let Some(pre) = self.pre.as_mut() {
            pre.text.push_str(text);
            return;
        }
        if let Some(t) = &self.table {
            // Text outside any cell or caption is discarded, the browser
            // hoisting rule reduced to a drop.
            if !t.cell_open && !t.in_caption {
                return;
            }
        }
        let mut pending = String::new();
        for ch in text.chars() {
            if Self::folds(ch) {
                self.space = !self.spans.is_empty() || !pending.is_empty();
            } else {
                if std::mem::take(&mut self.space) && !self.ends_with_newline(&pending) {
                    pending.push(' ');
                }
                pending.push(ch);
            }
        }
        let keep_space = self.space;
        self.push_str(&pending);
        self.space = keep_space;
    }

    /// Whether `ch` joins the run of blanks between two words. HTML
    /// folds its own blanks, the ASCII ones. A no-break space, a thin
    /// space and the other space separators are text, as on a markdown
    /// page. A vertical tab, a next line and the separators of lines and
    /// paragraphs fold too: the layout breaks a line only at a span that
    /// is a line break alone.
    fn folds(ch: char) -> bool {
        ch.is_whitespace() && !space_separator(ch)
    }

    fn ends_with_newline(&self, pending: &str) -> bool {
        if !pending.is_empty() {
            return pending.ends_with('\n');
        }
        self.spans
            .last()
            .is_some_and(|s| s.raw_text().ends_with('\n'))
    }

    /// Emits the gathered spans as a paragraph.
    fn flush(&mut self) {
        self.space = false;
        let mut spans = std::mem::take(&mut self.spans);
        trim_cell(&mut spans);
        if spans.is_empty() {
            return;
        }
        self.emit(BlockKind::Paragraph { spans });
    }

    /// Emits the open item's accumulated spans. An item that ends empty
    /// emits nothing and takes no number.
    fn li_close(&mut self) {
        let depth = self.lists.len().saturating_sub(1) as u8;
        let Some(top) = self.lists.last_mut() else {
            return;
        };
        if !top.item_open {
            return;
        }
        top.item_open = false;
        let mut spans = std::mem::take(&mut self.spans);
        trim_cell(&mut spans);
        if spans.is_empty() {
            return;
        }
        let top = self.lists.last_mut().expect("a list is open");
        let marker = if top.ordered {
            let n = top.next;
            top.next += 1;
            Marker::Number(n)
        } else {
            Marker::Bullet
        };
        self.emit(BlockKind::ListItem {
            marker,
            depth,
            spans,
        });
    }

    /// Emits the accumulated `<dt>` term as a bold paragraph.
    fn dt_close(&mut self) {
        if !self.dt {
            return;
        }
        self.dt = false;
        let mut spans = std::mem::take(&mut self.spans);
        trim_cell(&mut spans);
        for span in &mut spans {
            span.bold = true;
        }
        if !spans.is_empty() {
            self.emit(BlockKind::Paragraph { spans });
        }
    }

    /// Emits the accumulated `<pre>` body as a code block, its lines
    /// verbatim ranges into the synthetic source.
    fn pre_close(&mut self) {
        let Some(pre) = self.pre.take() else {
            return;
        };
        let body = pre.text.strip_prefix('\n').unwrap_or(&pre.text);
        if body.trim().is_empty() {
            return;
        }
        let block_start = self.source.len();
        let mut lines: Vec<std::ops::Range<u32>> = Vec::new();
        for line in body.split('\n') {
            let start = self.source.len() as u32;
            self.source.push_str(line);
            lines.push(start..self.source.len() as u32);
            self.source.push('\n');
        }
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        let block_end = lines.last().map(|l| l.end as usize).unwrap_or(block_start);
        // A block with no grammar carries no colors: its frontier is its
        // line count from the start.
        let exact = if pre.language.is_none() {
            lines.len()
        } else {
            0
        };
        let kind = BlockKind::CodeBlock {
            language: pre.language,
            lines: CodeBody::verbatim(lines),
            highlights: Vec::new(),
            exact,
        };
        self.emit_placed(kind, block_start..block_end);
    }

    /// Emits the accumulated table, its caption first as a centered
    /// paragraph. An empty accumulator emits nothing.
    fn table_close(&mut self) {
        self.row_close();
        self.spans.clear();
        let Some(mut t) = self.table.take() else {
            return;
        };
        if let Some(caption) = t.caption.take() {
            self.place.push(Some(Place::Center));
            self.emit(BlockKind::Paragraph { spans: caption });
            self.place.pop();
        }
        if t.header.is_empty() && t.rows.is_empty() {
            return;
        }
        for cell in t.header.iter_mut().chain(t.rows.iter_mut().flatten()) {
            self.place_spans(cell);
        }
        let start = self.source.len();
        self.emit_placed(
            BlockKind::Table {
                header: t.header,
                rows: TableRows::new(t.rows),
                aligns: Vec::new(),
            },
            start..start,
        );
    }

    /// Closes the current row: the first `<thead>` or all-`<th>` row
    /// becomes the header, everything after lands in the body.
    fn row_close(&mut self) {
        let Some(t) = self.table.as_mut() else {
            return;
        };
        if t.row.is_empty() {
            return;
        }
        let row = std::mem::take(&mut t.row);
        let leading = t.header.is_empty() && t.rows.is_empty();
        if leading && (t.in_thead || t.row_all_th) {
            t.header = row;
        } else {
            t.rows.push(row);
        }
    }

    /// A group whose close arrives without a summary row gets one
    /// reading "Details", the markdown scanner's fallback. The row takes
    /// its neighbor's offset as an empty range, keeping blocks ordered
    /// by source offset for the offset-to-block search.
    fn summarize(&mut self, id: u16) {
        if self.details_summarized[id as usize] {
            return;
        }
        self.details_summarized[id as usize] = true;
        let at = self.details_start[id as usize].min(self.blocks.len());
        let start = match self.blocks.get(at) {
            Some(next) => next.range.start,
            None => self.blocks.last().map(|b| b.range.end).unwrap_or(0),
        };
        self.blocks.insert(
            at,
            Block {
                quote_depth: 0,
                alert: None,
                range: start..start,
                centered: false,
                right: false,
                left: false,
                details: self.details[id as usize].parent,
                kind: BlockKind::Summary {
                    spans: vec![Span::plain("Details")],
                    group: id,
                },
            },
        );
    }

    /// Appends each span's text to the source and stamps its range; the
    /// synthetic source is exactly the book's text in reading order.
    fn place_spans(&mut self, spans: &mut [Span]) -> std::ops::Range<usize> {
        let start = self.source.len();
        for span in spans.iter_mut() {
            let text = span.raw_text();
            if text.is_empty() {
                continue;
            }
            let at = self.source.len() as u32;
            self.source.push_str(text);
            span.range = at..self.source.len() as u32;
        }
        let end = self.source.len();
        if end > start {
            self.source.push('\n');
        }
        start..end
    }

    /// Places the kind's spans into the source, then emits the block
    /// with the walker's block context stamped on.
    fn emit(&mut self, mut kind: BlockKind) {
        let range = match &mut kind {
            BlockKind::Heading { spans, .. }
            | BlockKind::Paragraph { spans }
            | BlockKind::ListItem { spans, .. }
            | BlockKind::Summary { spans, .. } => self.place_spans(spans),
            _ => {
                let at = self.source.len();
                at..at
            }
        };
        self.emit_placed(kind, range);
    }

    /// A paragraph that holds an image and nothing else: a figure or a
    /// cover. It is centered when the book says nothing about its place.
    fn lone_image(&self, kind: &BlockKind) -> bool {
        let BlockKind::Paragraph { spans } = kind else {
            return false;
        };
        spans.iter().any(|s| s.image.is_some())
            && spans
                .iter()
                .all(|s| s.image.is_some() || s.text(&self.source).trim().is_empty())
    }

    fn emit_placed(&mut self, kind: BlockKind, range: std::ops::Range<usize>) {
        // A summary row belongs to the group enclosing its own; it is
        // the toggle, visible while its group is closed.
        let details = match &kind {
            BlockKind::Summary { group, .. } => self.details[*group as usize].parent,
            _ => self.details_stack.last().copied(),
        };
        // The word of the innermost block that carries one places the
        // block, as the model says; with no word said, a lone image is
        // centered.
        let word = self.place.iter().rev().find_map(|word| *word);
        let centered = match word {
            Some(place) => place == Place::Center,
            None => self.lone_image(&kind),
        };
        self.blocks.push(Block {
            quote_depth: self.quote_depth,
            alert: None,
            range,
            centered,
            right: word == Some(Place::Right),
            left: false,
            details,
            kind,
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::model::{DetailsGroup, Marker, SpanScript};

    /// The two characters after a `%` are read as bytes: a multibyte
    /// character there is no escape, and the `%` stays literal.
    #[test]
    fn percent_escapes_beside_multibyte_text_decode_or_stay_literal() {
        assert_eq!(percent_decode("50%aé"), "50%aé");
        assert_eq!(percent_decode("%é"), "%é");
        assert_eq!(percent_decode("%"), "%");
        assert_eq!(percent_decode("%4"), "%4");
        assert_eq!(percent_decode("caf%C3%A9.xhtml"), "café.xhtml");
        assert_eq!(percent_decode("a%20b"), "a b");
    }

    fn walk(xhtml: &str) -> (Vec<Block>, String, Vec<DetailsGroup>) {
        walk_styled("", xhtml)
    }

    fn walk_styled(css: &str, xhtml: &str) -> (Vec<Block>, String, Vec<DetailsGroup>) {
        let mut walker = Walker::new();
        let mut table = EmphasisTable::default();
        table.add_css(css);
        walker.set_emphasis(table);
        walker.walk_chapter(xhtml);
        walker.finish()
    }

    fn spans_of(block: &Block) -> &[Span] {
        match &block.kind {
            BlockKind::Paragraph { spans } => spans,
            other => panic!("expected a paragraph, got {other:?}"),
        }
    }

    #[test]
    fn a_class_italicizes_its_span() {
        let (blocks, source, _) = walk_styled(
            ".i { font-style: italic }",
            "<html><body><p><span class=\"i\">soft</span> hard</p></body></html>",
        );
        let spans = spans_of(&blocks[0]);
        assert!(
            spans
                .iter()
                .find(|s| s.text(&source) == "soft")
                .unwrap()
                .italic
        );
        assert!(
            !spans
                .iter()
                .find(|s| s.text(&source) == " hard")
                .unwrap()
                .italic
        );
    }

    #[test]
    fn an_element_scoped_class_applies_only_there() {
        let (blocks, _, _) = walk_styled(
            "p.si { font-style: italic }",
            "<html><body><p class=\"si\">a</p><div class=\"si\">b</div></body></html>",
        );
        assert!(spans_of(&blocks[0])[0].italic);
        assert!(!spans_of(&blocks[1])[0].italic);
    }

    #[test]
    fn normal_clears_inherited_italic_from_class_and_tag() {
        let (blocks, source, _) = walk_styled(
            ".it { font-style: italic } .up { font-style: normal }",
            "<html><body><p class=\"it\">one <span class=\"up\">two</span> three</p>\
             <p><i>a <span class=\"up\">b</span></i></p></body></html>",
        );
        let first = spans_of(&blocks[0]);
        assert!(
            first
                .iter()
                .find(|s| s.text(&source) == "one")
                .unwrap()
                .italic
        );
        assert!(
            !first
                .iter()
                .find(|s| s.text(&source) == " two")
                .unwrap()
                .italic
        );
        assert!(
            first
                .iter()
                .find(|s| s.text(&source) == " three")
                .unwrap()
                .italic
        );
        let second = spans_of(&blocks[1]);
        assert!(
            second
                .iter()
                .find(|s| s.text(&source) == "a")
                .unwrap()
                .italic
        );
        assert!(
            !second
                .iter()
                .find(|s| s.text(&source) == " b")
                .unwrap()
                .italic
        );
    }

    #[test]
    fn numeric_weight_bolds() {
        let (blocks, _, _) = walk_styled(
            ".b { font-weight: 700 }",
            "<html><body><p class=\"b\">heavy</p></body></html>",
        );
        assert!(spans_of(&blocks[0])[0].bold);
    }

    #[test]
    fn decorations_strike_underline_and_clear() {
        let (blocks, source, _) = walk_styled(
            ".s { text-decoration: line-through } .u { text-decoration: underline } .n { text-decoration: none }",
            "<html><body><p><span class=\"s\">gone</span><span class=\"u\">under</span></p>\
             <p><u>x <span class=\"n\">y</span></u></p></body></html>",
        );
        let first = spans_of(&blocks[0]);
        assert!(
            first
                .iter()
                .find(|s| s.text(&source) == "gone")
                .unwrap()
                .strike
        );
        assert!(
            first
                .iter()
                .find(|s| s.text(&source) == "under")
                .unwrap()
                .underline
        );
        let second = spans_of(&blocks[1]);
        assert!(
            second
                .iter()
                .find(|s| s.text(&source) == "x")
                .unwrap()
                .underline
        );
        assert!(
            !second
                .iter()
                .find(|s| s.text(&source) == " y")
                .unwrap()
                .underline
        );
    }

    #[test]
    fn vertical_align_reaches_the_script_mechanism() {
        let (blocks, source, _) = walk_styled(
            ".sb { vertical-align: sub } .sp { vertical-align: super }",
            "<html><body><p>a<span class=\"sb\">1</span><span class=\"sp\">2</span></p></body></html>",
        );
        let spans = spans_of(&blocks[0]);
        assert_eq!(
            spans
                .iter()
                .find(|s| s.text(&source) == "1")
                .unwrap()
                .script,
            SpanScript::Sub
        );
        assert_eq!(
            spans
                .iter()
                .find(|s| s.text(&source) == "2")
                .unwrap()
                .script,
            SpanScript::Sup
        );
    }

    #[test]
    fn text_align_center_centers_the_block() {
        let (blocks, _, _) = walk_styled(
            ".tb { text-align: center }",
            "<html><body><p class=\"tb\">* * *</p></body></html>",
        );
        assert!(blocks[0].centered);
    }

    #[test]
    fn a_lone_image_is_centered_when_the_book_says_nothing() {
        let (blocks, _, _) =
            walk("<html><body><p><img src=\"cover.jpg\" alt=\"The cover\"/></p></body></html>");
        assert!(blocks[0].centered, "a paragraph holding only an image");
        let (blocks, _, _) = walk("<html><body><div><img src=\"a.png\"/></div></body></html>");
        assert!(blocks[0].centered, "a division holding only an image");
    }

    #[test]
    fn a_lone_image_the_book_places_keeps_its_word() {
        let (blocks, _, _) = walk_styled(
            ".fig { text-align: left }",
            "<html><body><p class=\"fig\"><img src=\"a.png\"/></p></body></html>",
        );
        assert!(!blocks[0].centered, "the stylesheet says left");
        let (blocks, _, _) =
            walk("<html><body><p align=\"right\"><img src=\"a.png\"/></p></body></html>");
        assert!(!blocks[0].centered, "the attribute says right");
        let (blocks, _, _) =
            walk("<html><body><div align=\"left\"><p><img src=\"a.png\"/></p></div></body></html>");
        assert!(!blocks[0].centered, "an enclosing block says left");
    }

    /// The word of the innermost block that carries one places a block,
    /// as the model says: a paragraph placed left by its own class or
    /// attribute inside a centered division stays at the left.
    #[test]
    fn a_blocks_own_word_wins_inside_a_centered_division() {
        let (blocks, _, _) = walk_styled(
            ".c { text-align: center } .l { text-align: left }",
            "<html><body><div class=\"c\"><p class=\"l\">Title</p><p>Second</p></div></body></html>",
        );
        assert!(!blocks[0].centered, "the paragraph's class says left");
        assert!(
            blocks[1].centered,
            "a paragraph with no word of its own takes the division's"
        );
        let (blocks, _, _) = walk(
            "<html><body><div align=\"center\"><p align=\"right\">Title</p></div></body></html>",
        );
        assert!(!blocks[0].centered, "the paragraph's attribute says right");
        let (blocks, _, _) = walk(
            "<html><body><div align=\"left\"><p align=\"center\">Title</p></div></body></html>",
        );
        assert!(
            blocks[0].centered,
            "a centered paragraph inside a left division"
        );
    }

    /// A dateline, a signature: `text-align: right` and `align="right"`
    /// place the block at the right, as markdown's `align="right"` does.
    #[test]
    fn text_align_right_places_the_block_at_the_right() {
        let (blocks, _, _) = walk_styled(
            ".r { text-align: right }",
            "<html><body><p class=\"r\">London, May 1889.</p></body></html>",
        );
        let b = &blocks[0];
        assert!(
            b.right && !b.centered && !b.left,
            "the stylesheet says right"
        );
        let (blocks, _, _) = walk("<html><body><p align=\"RIGHT\">Yours, S. H.</p></body></html>");
        let b = &blocks[0];
        assert!(
            b.right && !b.centered && !b.left,
            "the attribute says right"
        );
        let (blocks, _, _) = walk_styled(
            "div { text-align: right }",
            "<html><body><div><p>One.</p><p>Two.</p></div></body></html>",
        );
        assert!(
            blocks.iter().all(|b| b.right && !b.centered),
            "the paragraphs take the division's word"
        );
        let (blocks, _, _) = walk_styled(
            ".r { text-align: right }",
            "<html><body><p class=\"r\"><img src=\"a.png\"/></p></body></html>",
        );
        let b = &blocks[0];
        assert!(b.right && !b.centered, "a lone image the book puts right");
    }

    /// The innermost word places the block: right inside a centered
    /// division, centered inside a right one, and left inside a right
    /// one; justify says nothing, so the division's word holds.
    #[test]
    fn the_innermost_word_places_a_block_between_center_and_right() {
        let css = ".c { text-align: center } .r { text-align: right } \
                   .l { text-align: left } .j { text-align: justify }";
        let (blocks, _, _) = walk_styled(
            css,
            "<html><body><div class=\"c\"><p class=\"r\">A</p><p>B</p></div></body></html>",
        );
        assert!(blocks[0].right && !blocks[0].centered, "A says right");
        assert!(blocks[1].centered && !blocks[1].right, "B takes center");
        let (blocks, _, _) = walk_styled(
            css,
            "<html><body><div class=\"r\"><p class=\"c\">A</p><p>B</p><p class=\"l\">C</p><p class=\"j\">D</p></div></body></html>",
        );
        assert!(blocks[0].centered && !blocks[0].right, "A says center");
        assert!(blocks[1].right && !blocks[1].centered, "B takes right");
        assert!(!blocks[2].right && !blocks[2].centered, "C says left");
        assert!(blocks[3].right && !blocks[3].centered, "D takes right");
    }

    /// `left`, `start`, `end` and `justify` place nothing at the right:
    /// the lines start where their direction puts them, as before.
    #[test]
    fn left_start_end_and_justify_place_no_block_at_the_right() {
        for value in ["left", "start", "end", "justify"] {
            let (blocks, _, _) = walk_styled(
                &format!("p {{ text-align: {value} }}"),
                "<html><body><p>Words.</p></body></html>",
            );
            let b = &blocks[0];
            assert!(!b.right && !b.centered && !b.left, "{value}");
        }
        let (blocks, _, _) = walk("<html><body><p align=\"left\">Words.</p></body></html>");
        let b = &blocks[0];
        assert!(
            !b.right && !b.centered && !b.left,
            "the attribute says left"
        );
    }

    /// `<br>` is a span of its own, `"\n"` alone, whatever follows it, so
    /// the layout breaks the line there. Text in the same style after it
    /// was merged into it, and the lines ran together.
    #[test]
    fn a_line_break_stays_a_span_of_its_own() {
        let cases = [
            (
                "<p>Roses are red,<br/>Violets are blue.</p>",
                "Violets are blue.",
            ),
            (
                "<p>Roses are red,<br/>\nViolets are blue.</p>",
                "Violets are blue.",
            ),
            ("<p>One<br/><i>Two</i></p>", "Two"),
            ("<p>She said<br/><q>yes</q></p>", "\u{201C}yes\u{201D}"),
            ("<p>A<br/>B<br/>C</p>", "B\nC"),
        ];
        for (xhtml, after) in cases {
            let (blocks, source, _) = walk(&format!("<html><body>{xhtml}</body></html>"));
            let texts: Vec<&str> = spans_of(&blocks[0])
                .iter()
                .map(|s| s.text(&source))
                .collect();
            let at = texts
                .iter()
                .position(|t| *t == "\n")
                .unwrap_or_else(|| panic!("{xhtml}: no break alone in {texts:?}"));
            assert_eq!(texts[at + 1..].concat(), after, "{xhtml}: {texts:?}");
            assert!(
                texts.iter().all(|t| *t == "\n" || !t.contains('\n')),
                "{xhtml}: a break inside a span of text: {texts:?}"
            );
        }
        let (blocks, source, _) = walk("<html><body><p>A<br/><br/>B</p></body></html>");
        let texts: Vec<&str> = spans_of(&blocks[0])
            .iter()
            .map(|s| s.text(&source))
            .collect();
        assert_eq!(
            texts,
            ["A", "\n", "\n", "B"],
            "two breaks leave a blank line"
        );
    }

    /// A chapter is XHTML, where `<br></br>` is one break: the end tag is
    /// no second break, in text and in a `<pre>`.
    #[test]
    fn an_end_tag_of_br_is_no_second_break() {
        for (xhtml, expected) in [
            (
                "<p>verse one,<br></br>verse two</p>",
                vec!["verse one,", "\n", "verse two"],
            ),
            ("<p>a<BR></BR>b</p>", vec!["a", "\n", "b"]),
            ("<p>a<br></br ><br></br>b</p>", vec!["a", "\n", "\n", "b"]),
            (
                "<p>a<code>x<br></br>y</code></p>",
                vec!["a", "x", "\n", "y"],
            ),
        ] {
            let (blocks, source, _) = walk(&format!("<html><body>{xhtml}</body></html>"));
            let texts: Vec<&str> = spans_of(&blocks[0])
                .iter()
                .map(|s| s.text(&source))
                .collect();
            assert_eq!(texts, expected, "{xhtml}");
        }
        let (blocks, source, _) = walk("<html><body><pre>a<br></br>b</pre></body></html>");
        let BlockKind::CodeBlock { lines, .. } = &blocks[0].kind else {
            panic!("expected a code block, got {:?}", blocks[0].kind);
        };
        assert_eq!(lines.len(), 2, "one break in the pre");
        assert_eq!(lines.line(&source, 1), "b");
    }

    /// The text of a chapter's first paragraph, the blanks around each
    /// break taken off: a break is a `\n`.
    fn lines_of(body: &str) -> String {
        let (blocks, source, _) = walk(&format!("<html><body>{body}</body></html>"));
        let text: String = spans_of(&blocks[0])
            .iter()
            .map(|s| s.text(&source))
            .collect();
        text.split('\n')
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A lone `</br>` is a break, as HTML reads it. Other end tags, a
    /// comment, an escaped tag and a tag cut by the chapter's end are
    /// read as html5ever reads them.
    #[test]
    fn a_lone_end_tag_of_br_is_a_break() {
        for (body, expected) in [
            ("<p>one</br>two</p>", "one\ntwo"),
            ("<p>one</BR >two</p>", "one\ntwo"),
            ("<p>one</br\n>two</p>", "one\ntwo"),
            ("<p>one</br>two</br>three</p>", "one\ntwo\nthree"),
            ("<p>one</b>two</p>", "onetwo"),
            ("<p>one</brx>two</p>", "onetwo"),
            ("<p>one</ br>two</p>", "onetwo"),
            ("<p>one&lt;/br&gt;two</p>", "one</br>two"),
        ] {
            assert_eq!(lines_of(body), expected, "{body}");
        }
        let (blocks, source, _) = walk("<p>one</br");
        assert_eq!(spans_of(&blocks[0])[0].text(&source), "one");
        let (blocks, source, _) =
            walk("<html><body><pre>pre three</br>pre four</pre></body></html>");
        let BlockKind::CodeBlock { lines, .. } = &blocks[0].kind else {
            panic!("expected a code block, got {:?}", blocks[0].kind);
        };
        assert_eq!(lines.len(), 2, "a break in the pre");
        assert_eq!(lines.line(&source, 1), "pre four");
    }

    /// `</br>` and `<br>` inside an alt text or the text of a `<textarea>`
    /// are text, not tags.
    #[test]
    fn an_end_tag_of_br_in_an_alt_text_or_raw_text_is_text() {
        for (body, expected) in [
            ("<p><img alt=\"first</br>second\"/></p>", "first</br>second"),
            ("<p><textarea>ta</br>tb</textarea></p>", "ta</br>tb"),
            ("<p><img alt=\"<br>\"/>one</br>two</p>", "<br>one\ntwo"),
        ] {
            assert_eq!(lines_of(body), expected, "{body}");
        }
    }

    /// html5ever reads `</br class="x">` and `</br/>` as end tags `br`:
    /// after a `<br>` they close it.
    #[test]
    fn an_end_tag_of_br_with_attributes_or_a_slash_closes_its_br() {
        for body in [
            "<p>one<br></br class=\"x\">two</p>",
            "<p>one<br></br/>two</p>",
            "<p>one<br></br title=\">\">two</p>",
        ] {
            assert_eq!(lines_of(body), "one\ntwo", "{body}");
        }
    }

    /// Blanks, a comment and a tag between a `<br>` and its end tag leave
    /// it open; text closes it, as HTML reads a `<br>`. A self-closed
    /// `<br/>` opens nothing.
    #[test]
    fn what_stands_between_a_br_and_its_end_tag() {
        for (body, expected) in [
            ("<p>one<br> </br>two</p>", "one\ntwo"),
            ("<p>one<br>\n</br>two</p>", "one\ntwo"),
            ("<p>one<br>\r\n</br>two</p>", "one\ntwo"),
            ("<p>one<br>\r</br>two</p>", "one\ntwo"),
            ("<p>one<br><!-- c --></br>two</p>", "one\ntwo"),
            ("<p>one<br><a id=\"fp12\"></a></br>two</p>", "one\ntwo"),
            ("<p>é<br></br>漢</p>", "é\n漢"),
            ("<p>one<br><br></br></br>two</p>", "one\n\ntwo"),
            ("<p>a<br>b</br>c</p>", "a\nb\nc"),
            ("<p>a<br>&nbsp;</br>b</p>", "a\n\nb"),
            ("<p>one<br/></br>two</p>", "one\n\ntwo"),
            ("<p>one<br />\n</br>two</p>", "one\n\ntwo"),
        ] {
            assert_eq!(lines_of(body), expected, "{body}");
        }
    }

    /// The breaks of a paragraph against a plain model of the rule, on
    /// random runs of the tags of `br`, blanks, comments, anchors and
    /// words between two words. HTML reads each tag of `br` as a break.
    /// The end tag that closes an open `<br>` is no break, and a word
    /// closes the open ones. The words come out whole.
    #[test]
    #[ignore]
    fn fuzz_chapter_breaks() {
        use proptest::prelude::*;
        #[derive(Clone, Copy)]
        enum Kind {
            Open,
            SelfClosed,
            End,
            Blank,
            Tag,
            Word(&'static str),
        }
        const PIECES: &[(&str, Kind)] = &[
            ("<br>", Kind::Open),
            ("<BR clear=\"all\">", Kind::Open),
            ("<br/>", Kind::SelfClosed),
            ("<br />", Kind::SelfClosed),
            ("</br>", Kind::End),
            ("</BR >", Kind::End),
            ("</br class=\"x\">", Kind::End),
            ("</br/>", Kind::End),
            (" ", Kind::Blank),
            ("\r\n", Kind::Blank),
            ("<!-- c -->", Kind::Tag),
            ("<a id=\"fp1\"></a>", Kind::Tag),
            ("w", Kind::Word("w")),
            ("é", Kind::Word("é")),
            ("&nbsp;", Kind::Word("")),
        ];
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        proptest!(config, |(picks in prop::collection::vec(0..PIECES.len(), 0..40))| {
            let mut body = String::from("<html><body><p>x");
            let mut words = String::from("x");
            let (mut open, mut breaks) = (0usize, 0usize);
            for &i in &picks {
                let (markup, kind) = PIECES[i];
                body.push_str(markup);
                match kind {
                    Kind::Open => {
                        open += 1;
                        breaks += 1;
                    }
                    Kind::SelfClosed => breaks += 1,
                    Kind::End if open > 0 => open -= 1,
                    Kind::End => breaks += 1,
                    Kind::Word(shown) => {
                        open = 0;
                        words.push_str(shown);
                    }
                    Kind::Blank | Kind::Tag => {}
                }
            }
            body.push_str("y</p></body></html>");
            words.push('y');
            let (blocks, source, _) = walk(&body);
            let text: String = spans_of(&blocks[0])
                .iter()
                .map(|s| s.text(&source))
                .collect();
            prop_assert_eq!(text.matches('\n').count(), breaks, "{:?}", body);
            let shown: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            prop_assert_eq!(shown, words, "{:?}", body);
        });
    }

    /// The spaces a book writes on purpose: Unicode's space separators
    /// other than the plain space.
    const SPACES: [char; 16] = [
        '\u{a0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}', '\u{202f}',
        '\u{205f}', '\u{3000}',
    ];

    fn paragraphs(body: &str) -> Vec<String> {
        let (blocks, source, _) = walk(&format!("<html><body>{body}</body></html>"));
        blocks
            .iter()
            .map(|b| text_of(spans_of(b), &source))
            .collect()
    }

    /// HTML folds its own blanks, the ASCII ones. A no-break space, a
    /// thin space or an ideographic space is text: it stays between two
    /// words, at the start of a paragraph and beside a folded blank.
    #[test]
    fn a_book_keeps_its_no_break_spaces() {
        assert_eq!(
            paragraphs("<p>Mr.&#160;Holmes</p>"),
            ["Mr.\u{a0}Holmes"],
            "the entity"
        );
        assert_eq!(
            paragraphs("<p>Quoi&nbsp;? dit\u{202f}: « oui\u{a0}»</p>"),
            ["Quoi\u{a0}? dit\u{202f}: « oui\u{a0}»"]
        );
        for space in SPACES {
            assert_eq!(
                paragraphs(&format!("<p>a{space}b</p>")),
                [format!("a{space}b")],
                "U+{:04X} between two words",
                space as u32
            );
            assert_eq!(
                paragraphs(&format!("<p>\n  {space}{space}a \n {space} b{space}\n</p>")),
                [format!("{space}{space}a {space} b{space}")],
                "U+{:04X} at the edges and beside blanks",
                space as u32
            );
        }
        assert_eq!(
            paragraphs("<p>a&nbsp;<i>b</i>&nbsp;c</p>"),
            ["a\u{a0}b\u{a0}c"],
            "across a change of style"
        );
    }

    /// A paragraph, a list item or a cell that holds a no-break space
    /// alone is there: the blank line a book writes as `<p>&nbsp;</p>`.
    /// A block of ASCII blanks alone is still nothing.
    #[test]
    fn a_paragraph_of_a_no_break_space_is_a_blank_line() {
        assert_eq!(
            paragraphs("<p>a</p><p>&#160;</p><p>b</p>"),
            ["a", "\u{a0}", "b"]
        );
        assert_eq!(
            paragraphs("<p>a</p><p> \n\t</p><div>\r\n</div><p>b</p>"),
            ["a", "b"]
        );
        let (blocks, source, _) =
            walk("<html><body><ul><li>&nbsp;</li><li> </li><li>x</li></ul></body></html>");
        let items: Vec<String> = blocks
            .iter()
            .map(|b| match &b.kind {
                BlockKind::ListItem { spans, .. } => text_of(spans, &source),
                other => panic!("expected an item, got {other:?}"),
            })
            .collect();
        assert_eq!(items, ["\u{a0}", "x"]);
        let (blocks, source, _) = walk(
            "<html><body><table><tr><td>&nbsp;</td><td> a&nbsp;&nbsp;b </td></tr></table>\
             </body></html>",
        );
        let BlockKind::Table { rows, header, .. } = &blocks[0].kind else {
            panic!("expected a table, got {:?}", blocks[0].kind);
        };
        let row = rows.first().or(Some(header)).expect("a row");
        let cells: Vec<String> = row.iter().map(|c| text_of(c, &source)).collect();
        assert_eq!(cells, ["\u{a0}", "a\u{a0}\u{a0}b"], "as on a markdown page");
    }

    /// A vertical tab, a next line and the two separators of lines fold
    /// as the ASCII blanks do: the layout breaks a line only at a span
    /// that is a line break alone.
    #[test]
    fn the_separators_of_lines_fold_as_blanks() {
        for blank in [
            '\u{b}', '\u{85}', '\u{2028}', '\u{2029}', '\t', '\n', '\u{c}', '\r',
        ] {
            assert_eq!(
                paragraphs(&format!("<p>{blank}a{blank}{blank}b{blank}</p>")),
                ["a b"],
                "U+{:04X}",
                blank as u32
            );
        }
        let folded = (0..=0x3000u32)
            .filter_map(char::from_u32)
            .filter(|c| c.is_whitespace() && !SPACES.contains(c))
            .count();
        assert_eq!(folded, 9, "each blank is of one kind or of the other");
    }

    /// A lone image stays a lone image beside a no-break space, and is
    /// centered when the book says nothing of its place.
    #[test]
    fn an_image_beside_a_no_break_space_is_still_a_lone_image() {
        let (blocks, _, _) =
            walk("<html><body><p><img src=\"a.png\"/>&nbsp;</p><p>&nbsp;</p></body></html>");
        assert!(blocks[0].centered, "the image and a no-break space");
        assert!(!blocks[1].centered, "a blank line is not an image");
    }

    /// A value that ends in "important" with no `!` is read whole.
    #[test]
    fn important_with_no_bang_is_part_of_the_value() {
        assert_eq!(without_important("right important"), "right important");
        assert_eq!(without_important("unimportant"), "unimportant");
        assert_eq!(without_important("right ! important"), "right");
        let e = EmphasisTable::declarations("text-align: right important");
        assert_eq!(e.place(), None);
        let e = EmphasisTable::declarations("font-family: monospace important");
        assert!(!e.set.mono && e.clear.mono);
    }

    /// The gaps the read of `030b3de` named: a break before alt text, in
    /// a heading and in a table cell.
    #[test]
    fn a_line_break_before_alt_text_in_a_heading_and_in_a_cell() {
        let (blocks, source, _) =
            walk("<html><body><p>See<br/><img alt=\"Fig. 1\"/></p></body></html>");
        let texts: Vec<&str> = spans_of(&blocks[0])
            .iter()
            .map(|s| s.text(&source))
            .collect();
        assert_eq!(texts, ["See", "\n", "Fig. 1"]);
        let (blocks, source, _) = walk("<html><body><h2>One<br/>Two</h2></body></html>");
        let BlockKind::Heading { spans, .. } = &blocks[0].kind else {
            panic!("expected a heading, got {:?}", blocks[0].kind);
        };
        let texts: Vec<&str> = spans.iter().map(|s| s.text(&source)).collect();
        assert_eq!(texts, ["One", "\n", "Two"]);
        let (blocks, source, _) =
            walk("<html><body><table><tr><td>One<br/>Two</td></tr></table></body></html>");
        let BlockKind::Table { header, rows, .. } = &blocks[0].kind else {
            panic!("expected a table, got {:?}", blocks[0].kind);
        };
        let cell = rows
            .first()
            .and_then(|r| r.first())
            .or(header.first())
            .expect("a cell");
        let texts: Vec<&str> = cell.iter().map(|s| s.text(&source)).collect();
        assert_eq!(texts, ["One", "\n", "Two"]);
    }

    /// `! important` with blanks after the `!`, which CSS allows, and a
    /// clear with `!IMPORTANT`: a rule that turns off the italic of `<i>`.
    #[test]
    fn important_with_blanks_and_a_clear_are_read() {
        let e = EmphasisTable::declarations("text-align: right ! important");
        assert_eq!(e.place(), Some(Place::Right));
        let e = EmphasisTable::declarations("text-align: center !\timportant");
        assert_eq!(e.place(), Some(Place::Center));
        let e = EmphasisTable::declarations("font-style: normal !IMPORTANT");
        assert!(e.clear.italic && !e.set.italic);
        let (blocks, source, _) = walk_styled(
            ".n { font-style: normal !IMPORTANT }",
            "<html><body><p><i class=\"n\">upright</i></p></body></html>",
        );
        let span = spans_of(&blocks[0])
            .iter()
            .find(|s| s.text(&source) == "upright")
            .expect("the span");
        assert!(!span.italic, "the rule turns the italic off");
    }

    /// `!important` is read in any case, as CSS reads its keywords.
    #[test]
    fn important_in_any_case_leaves_the_value_read() {
        for (declaration, place) in [
            ("text-align: right !IMPORTANT", Place::Right),
            ("text-align: center !Important", Place::Center),
            ("text-align: right!important", Place::Right),
        ] {
            let e = EmphasisTable::declarations(declaration);
            assert_eq!(e.place(), Some(place), "{declaration}");
        }
        assert!(
            EmphasisTable::declarations("font-weight: bold !IMPORTANT")
                .set
                .bold
        );
    }

    /// A `style` attribute places the block, and wins over the class.
    #[test]
    fn a_style_attribute_places_the_block_at_the_right() {
        let (blocks, _, _) =
            walk("<html><body><p style=\"text-align: right\">Yours.</p></body></html>");
        assert!(blocks[0].right && !blocks[0].centered);
        let (blocks, _, _) = walk_styled(
            ".c { text-align: center }",
            "<html><body><p class=\"c\" style=\"text-align:right\">Yours.</p></body></html>",
        );
        assert!(blocks[0].right && !blocks[0].centered, "the style wins");
    }

    /// A value the walker does not read, `inherit` among them, leaves
    /// the place unsaid and the rest of the rule read.
    #[test]
    fn an_unknown_text_align_value_leaves_the_rest_of_the_rule_read() {
        let e = EmphasisTable::declarations("text-align: inherit; font-style: italic");
        assert!(e.set.italic);
        assert_eq!(e.place(), None);
    }

    #[test]
    fn an_image_inside_text_is_not_centered() {
        let (blocks, _, _) =
            walk("<html><body><p>See <img src=\"a.png\"/> here.</p></body></html>");
        assert!(!blocks[0].centered);
    }

    #[test]
    fn a_bare_image_before_a_paragraph_is_centered_by_the_lone_image_rule() {
        // The image stands outside any paragraph. The paragraph after it
        // has a word of its own, which is not the image's.
        let (blocks, _, _) = walk_styled(
            "p { text-align: justify }",
            "<html><body><h2>One</h2><img src=\"a.png\"/><p>First paragraph.</p></body></html>",
        );
        assert!(
            blocks[1].centered,
            "the bare image before a justified paragraph"
        );
        assert!(!blocks[2].centered, "the paragraph itself");
    }

    #[test]
    fn a_lone_image_under_a_justify_rule_is_centered() {
        // Justify says nothing about where a single line goes, so it
        // does not place the image; left and right do.
        let (blocks, _, _) = walk_styled(
            "p { text-align: justify }",
            "<html><body><p><img src=\"a.png\"/></p><p>Text under the rule.</p></body></html>",
        );
        assert!(blocks[0].centered, "the stylesheet says justify");
        assert!(!blocks[1].centered, "the text paragraph");
        let (blocks, _, _) =
            walk("<html><body><p align=\"justify\"><img src=\"a.png\"/></p></body></html>");
        assert!(blocks[0].centered, "the attribute says justify");
    }

    #[test]
    fn the_stylesheet_wins_over_the_align_attribute() {
        let (blocks, _, _) = walk_styled(
            ".c { text-align: center }",
            "<html><body><p align=\"left\" class=\"c\">Title</p></body></html>",
        );
        assert!(
            blocks[0].centered,
            "the stylesheet says center, the attribute left"
        );
        let (blocks, _, _) = walk_styled(
            ".l { text-align: left }",
            "<html><body><p align=\"center\" class=\"l\">Title</p></body></html>",
        );
        assert!(
            !blocks[0].centered,
            "the stylesheet says left, the attribute center"
        );
    }

    #[test]
    fn a_monospace_family_renders_as_inline_code() {
        let (blocks, _, _) = walk_styled(
            ".mono { font-family: \"Courier New\", monospace }",
            "<html><body><p class=\"mono\">STOP</p></body></html>",
        );
        assert!(spans_of(&blocks[0])[0].code);
    }

    #[test]
    fn other_properties_and_combinators_are_ignored() {
        let (blocks, _, _) = walk_styled(
            ".c { color: red; font-size: 30px } div > p { font-style: italic }",
            "<html><body><div><p class=\"c\">plain</p></div></body></html>",
        );
        let span = &spans_of(&blocks[0])[0];
        assert!(!span.italic && !span.bold && !span.code);
    }

    #[test]
    fn a_chapter_style_element_styles_that_chapter() {
        let (blocks, _, _) = walk(
            "<html><head><style>.i { font-style: italic }</style></head>\
             <body><p class=\"i\">styled</p></body></html>",
        );
        assert!(spans_of(&blocks[0])[0].italic);
    }

    #[test]
    fn a_style_attribute_styles_its_element() {
        let (blocks, source, _) = walk(
            "<html><body><p style=\"font-style: italic\">a <span style=\"font-style: normal\">b</span></p></body></html>",
        );
        let spans = spans_of(&blocks[0]);
        assert!(
            spans
                .iter()
                .find(|s| s.text(&source) == "a")
                .unwrap()
                .italic
        );
        assert!(
            !spans
                .iter()
                .find(|s| s.text(&source) == " b")
                .unwrap()
                .italic
        );
    }

    fn text_of(spans: &[Span], source: &str) -> String {
        spans.iter().map(|s| s.text(source)).collect()
    }

    #[test]
    fn h2_yields_a_level_two_heading_with_anchor() {
        let (blocks, source, _) = walk("<html><body><h2>Down the Rabbit-Hole</h2></body></html>");
        let BlockKind::Heading {
            level,
            spans,
            anchor,
        } = &blocks[0].kind
        else {
            panic!("expected a heading, got {:?}", blocks[0].kind);
        };
        assert_eq!(*level, 2);
        assert_eq!(text_of(spans, &source), "Down the Rabbit-Hole");
        assert_eq!(anchor, "down-the-rabbit-hole");
    }

    #[test]
    fn nested_lists_carry_kinds_and_depths() {
        let (blocks, source, _) = walk(
            "<html><body><ol start=\"3\"><li>alpha</li><li>beta<ul><li>inner</li></ul></li></ol></body></html>",
        );
        let items: Vec<(Marker, u8, String)> = blocks
            .iter()
            .filter_map(|b| match &b.kind {
                BlockKind::ListItem {
                    marker,
                    depth,
                    spans,
                } => Some((*marker, *depth, text_of(spans, &source))),
                _ => None,
            })
            .collect();
        assert_eq!(
            items,
            [
                (Marker::Number(3), 0, "alpha".to_string()),
                (Marker::Number(4), 0, "beta".to_string()),
                (Marker::Bullet, 1, "inner".to_string()),
            ]
        );
    }

    #[test]
    fn double_blockquote_carries_depth_two() {
        let (blocks, _, _) =
            walk("<html><body><blockquote><blockquote><p>deep</p></blockquote></blockquote></body></html>");
        assert_eq!(blocks[0].quote_depth, 2);
    }

    #[test]
    fn pre_code_yields_a_language_tagged_code_block() {
        let (blocks, source, _) = walk(
            "<html><body><pre><code class=\"language-rust\">fn main() {}\nlet x = 1;\n</code></pre></body></html>",
        );
        let BlockKind::CodeBlock {
            language, lines, ..
        } = &blocks[0].kind
        else {
            panic!("expected a code block, got {:?}", blocks[0].kind);
        };
        assert_eq!(language.as_deref(), Some("rust"));
        assert_eq!(lines.len(), 2);
        assert_eq!(lines.line(&source, 0), "fn main() {}");
        assert_eq!(lines.line(&source, 1), "let x = 1;");
        assert!(lines.is_verbatim(), "code lines should slice the source");
    }

    #[test]
    fn thead_table_maps_header_and_rows() {
        let (blocks, source, _) = walk(
            "<html><body><table><thead><tr><th>K</th><th>V</th></tr></thead><tbody><tr><td>a</td><td>1</td></tr></tbody></table></body></html>",
        );
        let BlockKind::Table { header, rows, .. } = &blocks[0].kind else {
            panic!("expected a table, got {:?}", blocks[0].kind);
        };
        assert_eq!(header.len(), 2);
        assert_eq!(text_of(&header[0], &source), "K");
        assert_eq!(rows.len(), 1);
        assert_eq!(text_of(&rows[0][1], &source), "1");
    }

    #[test]
    fn headerless_table_keeps_an_empty_header() {
        let (blocks, source, _) =
            walk("<html><body><table><tr><td>a</td><td>b</td></tr></table></body></html>");
        let BlockKind::Table { header, rows, .. } = &blocks[0].kind else {
            panic!("expected a table, got {:?}", blocks[0].kind);
        };
        assert!(header.is_empty());
        assert_eq!(text_of(&rows[0][0], &source), "a");
    }

    #[test]
    fn dl_maps_bold_terms_and_indented_definitions() {
        let (blocks, source, _) =
            walk("<html><body><dl><dt>term</dt><dd>meaning</dd></dl></body></html>");
        let BlockKind::Paragraph { spans } = &blocks[0].kind else {
            panic!("expected the term paragraph, got {:?}", blocks[0].kind);
        };
        assert!(spans.iter().all(|s| s.bold));
        assert_eq!(text_of(spans, &source), "term");
        let BlockKind::ListItem {
            marker,
            depth,
            spans,
        } = &blocks[1].kind
        else {
            panic!("expected the definition item, got {:?}", blocks[1].kind);
        };
        assert_eq!(*marker, Marker::None);
        assert_eq!(*depth, 0);
        assert_eq!(text_of(spans, &source), "meaning");
    }

    #[test]
    fn details_fold_state_follows_the_open_attribute() {
        let (blocks, _, details) = walk(
            "<html><body>\
             <details open><summary>Shown</summary><p>a</p></details>\
             <details><summary>Hidden</summary><p>b</p></details>\
             </body></html>",
        );
        assert_eq!(details.len(), 2);
        assert!(details[0].open);
        assert!(!details[1].open);
        let summaries = blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::Summary { .. }))
            .count();
        assert_eq!(summaries, 2);
        let inner = blocks
            .iter()
            .find(|b| matches!(&b.kind, BlockKind::Paragraph { .. }))
            .unwrap();
        assert_eq!(inner.details, Some(0));
    }

    #[test]
    fn inline_tags_carry_their_styles() {
        let (blocks, source, _) = walk(
            "<html><body><p><b>b</b><em>i</em><code>c</code><sub>s</sub><sup>S</sup><small>m</small><u>u</u><del>d</del><mark>k</mark><q>q</q></p></body></html>",
        );
        let BlockKind::Paragraph { spans } = &blocks[0].kind else {
            panic!("expected a paragraph, got {:?}", blocks[0].kind);
        };
        let find = |t: &str| {
            spans
                .iter()
                .find(|s| s.text(&source) == t)
                .unwrap_or_else(|| panic!("no span with text {t:?}"))
                .clone()
        };
        assert!(find("b").bold);
        assert!(find("i").italic);
        assert!(find("c").code);
        assert_eq!(find("s").script, SpanScript::Sub);
        assert_eq!(find("S").script, SpanScript::Sup);
        assert_eq!(find("m").script, SpanScript::Small);
        assert!(find("u").underline);
        assert!(find("d").strike);
        assert!(find("k").mark);
        let joined = text_of(spans, &source);
        assert!(
            joined.contains("\u{201C}q\u{201D}"),
            "q should gain quotation marks: {joined:?}"
        );
    }

    #[test]
    fn img_maps_to_an_inline_image_span_with_size() {
        let mut walker = Walker::new();
        walker.set_chapter("OEBPS/text/page.xhtml");
        walker.walk_chapter(
            "<html><body><p><img src=\"pic.png\" width=\"64\" height=\"32\" alt=\"B\"/></p></body></html>",
        );
        let (blocks, source, _) = walker.finish();
        let spans = spans_of(&blocks[0]);
        let image = spans[0].image.as_ref().expect("an image span");
        assert_eq!(image.src, "OEBPS/text/pic.png");
        assert_eq!(image.width, Some(64));
        assert_eq!(image.height, Some(32));
        assert_eq!(spans[0].text(&source), "B");
    }

    #[test]
    fn join_href_resolves_dots_root_and_escapes() {
        assert_eq!(
            join_href("OEBPS/text", "../images/a%20b.png"),
            "OEBPS/images/a b.png"
        );
        assert_eq!(join_href("OEBPS/text", "/images/x.png"), "images/x.png");
        assert_eq!(join_href("", "x.png"), "x.png");
        assert_eq!(join_href("OEBPS/text", "pic.png"), "OEBPS/text/pic.png");
    }

    #[test]
    fn picture_reduces_to_its_alt_text() {
        let (blocks, source, _) = walk(
            "<html><body><p><picture><source srcset=\"x.webp\"><img src=\"x.png\" alt=\"a duchess\"></picture></p></body></html>",
        );
        let BlockKind::Paragraph { spans } = &blocks[0].kind else {
            panic!("expected a paragraph, got {:?}", blocks[0].kind);
        };
        assert_eq!(text_of(spans, &source), "a duchess");
    }

    #[test]
    fn http_links_span_where_relative_hrefs_stay_plain() {
        let (blocks, source, _) = walk(
            "<html><body><p><a href=\"https://x.tld\">out</a> and <a href=\"chapter-2.xhtml#f1\">in</a></p></body></html>",
        );
        let BlockKind::Paragraph { spans } = &blocks[0].kind else {
            panic!("expected a paragraph, got {:?}", blocks[0].kind);
        };
        let out = spans.iter().find(|s| s.text(&source) == "out").unwrap();
        assert_eq!(out.link.as_deref(), Some("https://x.tld"));
        assert!(
            spans
                .iter()
                .all(|s| s.link.is_none() || s.text(&source) == "out"),
            "the relative href must stay plain text"
        );
        assert_eq!(text_of(spans, &source), "out and in");
    }

    #[test]
    fn mathml_leaves_only_its_text() {
        let (blocks, source, _) =
            walk("<html><body><p><math><mi>x</mi><mo>=</mo><mn>1</mn></math></p></body></html>");
        let BlockKind::Paragraph { spans } = &blocks[0].kind else {
            panic!("expected a paragraph, got {:?}", blocks[0].kind);
        };
        assert_eq!(text_of(spans, &source), "x=1");
    }

    #[test]
    fn hr_is_a_rule() {
        let (blocks, _, _) = walk("<html><body><p>a</p><hr/><p>b</p></body></html>");
        assert!(matches!(blocks[1].kind, BlockKind::Rule));
    }

    #[test]
    fn centered_paragraph_carries_the_flag() {
        let (blocks, _, _) = walk("<html><body><p align=\"center\">centered</p></body></html>");
        assert!(blocks[0].centered);
    }

    #[test]
    fn malformed_markup_still_yields_its_text() {
        let (blocks, source, _) = walk("<p>Un<closed <b>and</p> stray > brackets");
        assert!(!blocks.is_empty());
        let all: String = blocks
            .iter()
            .filter_map(|b| match &b.kind {
                BlockKind::Paragraph { spans } => Some(text_of(spans, &source)),
                _ => None,
            })
            .collect();
        assert!(all.contains("Un"), "text should survive: {all:?}");
    }
}
