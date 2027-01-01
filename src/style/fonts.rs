//! Embedded fonts and the cosmic-text font system.
//!
//! DejaVu Sans, Courier Prime and the designated script faces (Amiri
//! for Arabic, David Libre for Hebrew) ship inside the binary; system
//! fonts are loaded only as glyph fallback and as choices in the
//! settings dialog. A face built at start draws, as a box, each
//! character that no face holds (`missing`).

use std::collections::HashMap;

use cosmic_text::{
    Attrs, AttrsList, Color, Family, FontSystem, Hinting, LayoutGlyph, ShapeLine, ShapeSpan,
    ShapeWord, Shaping, Style, SwashCache, Weight, Wrap,
};
use unicode_bidi::Level;
use unicode_segmentation::GraphemeCursor;

use super::missing;

pub const BODY_FAMILY: &str = "DejaVu Sans";
pub const CODE_FAMILY: &str = "Courier Prime";
/// The equation face. Metrics-bound to the math engine, so no picker
/// offers it; `MATH_FONT` also feeds noad's OpenType MATH reader directly.
pub const MATH_FAMILY: &str = "STIX Two Math";
/// The designated script faces. Arabic and Hebrew runs route to them
/// regardless of the body family, because DejaVu covers both scripts
/// itself and fallback would never fire; see `script_segments`.
pub const ARABIC_FAMILY: &str = "Amiri";
pub const HEBREW_FAMILY: &str = "David Libre";
/// The face that draws, as a box, each character no other face holds.
pub const MISSING_FAMILY: &str = "Oryx Missing";

pub struct FontStore {
    pub font_system: FontSystem,
    /// Glyph raster cache shared by every paint pass.
    pub swash: SwashCache,
    /// The registered math face, the raster key for math glyph runs.
    pub math_face: cosmic_text::fontdb::ID,
    /// The weights each family has a face for, read once per family.
    family_weights: HashMap<String, Vec<u16>>,
}

/// The regular code face bytes; math literal fallbacks measure against
/// its fixed advance without a shaping pass.
pub(crate) static CODE_REGULAR: &[u8] =
    include_bytes!("../../assets/fonts/CourierPrime_Regular.ttf");

pub(crate) static EMBEDDED: &[&[u8]] = &[
    include_bytes!("../../assets/fonts/DejaVuSans.ttf"),
    include_bytes!("../../assets/fonts/DejaVuSans-Bold.ttf"),
    include_bytes!("../../assets/fonts/DejaVuSans-Oblique.ttf"),
    include_bytes!("../../assets/fonts/DejaVuSans-BoldOblique.ttf"),
    CODE_REGULAR,
    include_bytes!("../../assets/fonts/CourierPrime_Bold.ttf"),
    include_bytes!("../../assets/fonts/CourierPrime_Italic.ttf"),
    include_bytes!("../../assets/fonts/CourierPrime_BoldItalic.ttf"),
    include_bytes!("../../assets/fonts/Amiri-Regular.ttf"),
    include_bytes!("../../assets/fonts/Amiri-Bold.ttf"),
    include_bytes!("../../assets/fonts/DavidLibre-Regular.ttf"),
    include_bytes!("../../assets/fonts/DavidLibre-Bold.ttf"),
];

/// The nearest of `available` (sorted) to `requested`, the requested
/// weight itself when present. A bold request (600 and up) prefers the
/// nearest heavier face, then the nearest lighter; any other request
/// prefers the nearest lighter, then the nearest heavier. None for an
/// empty list.
fn closest_weight(available: &[u16], requested: u16) -> Option<u16> {
    if available.binary_search(&requested).is_ok() {
        return Some(requested);
    }
    let heavier = available.iter().copied().find(|&w| w > requested);
    let lighter = available.iter().copied().rev().find(|&w| w < requested);
    if requested >= 600 {
        heavier.or(lighter)
    } else {
        lighter.or(heavier)
    }
}

/// Strong-script class of one character for face routing. Anything
/// non-alphabetic is neutral and follows its neighboring strong run.
#[derive(Clone, Copy, PartialEq)]
enum ScriptClass {
    Arabic,
    Hebrew,
    Other,
    Neutral,
}

fn script_class(c: char) -> ScriptClass {
    match c as u32 {
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => ScriptClass::Hebrew,
        0x0600..=0x06FF
        | 0x0750..=0x077F
        | 0x0870..=0x089F
        | 0x08A0..=0x08FF
        | 0xFB50..=0xFDFF
        | 0xFE70..=0xFEFF => ScriptClass::Arabic,
        _ if c.is_alphabetic() => ScriptClass::Other,
        _ => ScriptClass::Neutral,
    }
}

/// The width of a shaped line: the farthest right edge of its glyphs.
/// The glyphs of a right-to-left line come in reading order and are
/// placed from the right, so the last one is the leftmost, and its edge
/// is the width of one letter.
pub(crate) fn line_width(glyphs: &[LayoutGlyph]) -> f32 {
    glyphs.iter().map(|g| g.x + g.w).fold(0.0, f32::max)
}

/// The bidi strength of one character: `Some(true)` for Arabic and
/// Hebrew, `Some(false)` for any other alphabetic, `None` for neutrals.
/// The first non-`None` answer over a text decides its base direction.
pub(crate) fn strong_rtl(c: char) -> Option<bool> {
    match script_class(c) {
        ScriptClass::Arabic | ScriptClass::Hebrew => Some(true),
        ScriptClass::Other => Some(false),
        ScriptClass::Neutral => None,
    }
}

fn family_for(class: ScriptClass) -> Option<&'static str> {
    match class {
        ScriptClass::Arabic => Some(ARABIC_FAMILY),
        ScriptClass::Hebrew => Some(HEBREW_FAMILY),
        _ => None,
    }
}

/// `text` as the shaper gets it: a control character (the C0 set but
/// the tab, and DEL) becomes a space of the same byte length, so every
/// offset still maps. No font draws one: shaped as it is, it would
/// show as a box. A line or paragraph separator (U+2028, U+2029)
/// becomes an em space, three bytes like itself: the shaper splits a
/// line at one into bidi paragraphs and asserts that they share a
/// direction, which a pasted query mixing scripts fails. A C1 control
/// (U+0080 to U+009F) becomes a no-break space, two bytes like itself:
/// none has a glyph, and U+0085 is a paragraph separator too, one the
/// shaper drops between two of its lines, which would put every offset
/// after it one byte off.
pub fn shapable(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.bytes().any(is_control_byte)
        && !text.contains(['\u{2028}', '\u{2029}'])
        && !text.chars().any(is_c1_control)
    {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(text.chars().map(shapable_char).collect())
}

/// The character the shaper gets for `c` (`shapable`).
fn shapable_char(c: char) -> char {
    if c.is_ascii() && is_control_byte(c as u8) {
        ' '
    } else if matches!(c, '\u{2028}' | '\u{2029}') {
        '\u{2003}'
    } else if is_c1_control(c) {
        '\u{a0}'
    } else {
        c
    }
}

/// Whether a paragraph reads right to left, by the rule of the Unicode
/// bidirectional algorithm (P2 and P3): the direction of its first
/// strong character outside an isolate, left to right when it has
/// none. `texts` are the paragraph's pieces in order, read as the
/// shaper gets them. It is what the shaper reads for a line it shapes
/// (`ShapeLine::new`).
pub(crate) fn paragraph_rtl<'a>(texts: impl IntoIterator<Item = &'a str>) -> bool {
    use unicode_bidi::BidiClass::{AL, B, FSI, L, LRI, PDI, R, RLI};
    let mut isolates = 0_usize;
    for text in texts {
        for c in text.chars() {
            match unicode_bidi::bidi_class(shapable_char(c)) {
                LRI | RLI | FSI => isolates += 1,
                PDI if isolates > 0 => isolates -= 1,
                L if isolates == 0 => return false,
                R | AL if isolates == 0 => return true,
                B => isolates = 0,
                _ => {}
            }
        }
    }
    false
}

/// A control of the C1 set, U+0080 to U+009F: two bytes, no glyph.
fn is_c1_control(c: char) -> bool {
    ('\u{80}'..='\u{9f}').contains(&c)
}

/// A byte no text shows: the C0 controls but the tab, and DEL.
fn is_control_byte(byte: u8) -> bool {
    (byte < 0x20 && byte != b'\t') || byte == 0x7f
}

/// How a text is read when it is shaped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reading {
    /// A part of a line, which its line reads left to right.
    LeftToRight,
    /// A part of a line, which its line reads right to left.
    RightToLeft,
    /// A text read by its own letters, under the bidi rules: a text
    /// that is no part of a line, or a part drawn as it is written.
    Alone,
}

impl Reading {
    /// The reading of a part of a line, by the direction its line gave
    /// it.
    pub fn of_line(rtl: bool) -> Reading {
        if rtl {
            Reading::RightToLeft
        } else {
            Reading::LeftToRight
        }
    }

    /// Whether the text reads right to left, for a part of a line.
    /// None for a text read alone: its letters decide, once shaped.
    pub fn rtl(self) -> Option<bool> {
        match self {
            Reading::LeftToRight => Some(false),
            Reading::RightToLeft => Some(true),
            Reading::Alone => None,
        }
    }
}

/// A text shaped as one line.
#[derive(Debug, Clone)]
pub struct Shaped {
    /// The glyphs. Those of a line read right to left come in reading
    /// order and are placed from the right.
    pub glyphs: Vec<LayoutGlyph>,
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    /// The line reads right to left.
    pub rtl: bool,
}

impl Shaped {
    /// Where the line starts in a box `width` wide. A line read right
    /// to left ends at the box's right edge: the box of a justified
    /// group holds a stretched space, which its line put at the left.
    pub fn anchor(&self, width: f32) -> f32 {
        if self.rtl {
            width - self.width
        } else {
            0.0
        }
    }

    /// How far the baseline is under the top of a row `row` high. The
    /// ascent and the descent are centered in the row, as the shaper
    /// centers them in a line of a buffer.
    pub fn baseline(&self, row: f32) -> f32 {
        (row - (self.ascent + self.descent)) / 2.0 + self.ascent
    }

    /// Draws the glyphs with the baseline `baseline` under the origin.
    /// `put` gets each pixel a glyph covers: its place and its color,
    /// whose opacity is the coverage.
    pub fn draw(
        &self,
        fonts: &mut FontStore,
        baseline: f32,
        color: Color,
        mut put: impl FnMut(i32, i32, Color),
    ) {
        let FontStore {
            font_system, swash, ..
        } = fonts;
        for glyph in &self.glyphs {
            let physical = glyph.physical((0.0, baseline), 1.0);
            let ink = glyph.color_opt.unwrap_or(color);
            swash.with_pixels(font_system, physical.cache_key, ink, |x, y, c| {
                put(physical.x + x, physical.y + y, c);
            });
        }
    }
}

/// The width of a tab, in widths of a space: the shaper's default.
const TAB_WIDTH: u16 = 8;

/// Shapes `text` as one line in a face, by a reading. The one shaping
/// behind the readers of a run: paint, the selection, the caret, the
/// export and a diagram. No buffer is made: a text read alone is a
/// line of the shaper, and a part of a line is one span at the level
/// of its direction, since a buffer reads a direction from the text's
/// letters and takes none.
pub fn shape(
    fonts: &mut FontStore,
    text: &str,
    family: &str,
    size: f32,
    weight: u16,
    italic: bool,
    reading: Reading,
) -> Shaped {
    let text = &*shapable(text);
    let mut attrs = Attrs::new()
        .family(Family::Name(family))
        .weight(Weight(weight));
    if italic {
        attrs = attrs.style(Style::Italic);
    }
    let list = AttrsList::new(&attrs);
    let line = match reading {
        Reading::Alone => ShapeLine::new(
            &mut fonts.font_system,
            text,
            &list,
            Shaping::Advanced,
            TAB_WIDTH,
        ),
        Reading::LeftToRight | Reading::RightToLeft => {
            let rtl = reading == Reading::RightToLeft;
            let level = if rtl { Level::rtl() } else { Level::ltr() };
            let mut span = ShapeSpan::new(
                &mut fonts.font_system,
                text,
                &list,
                0..text.len(),
                rtl,
                level,
                Shaping::Advanced,
            );
            tab_stops(std::slice::from_mut(&mut span), text);
            ShapeLine {
                rtl,
                spans: vec![span],
                metrics_opt: None,
            }
        }
    };
    let rtl = line.rtl;
    let lines = line.layout(size, None, Wrap::WordOrGlyph, None, None, Hinting::Disabled);
    match lines.into_iter().next() {
        Some(line) => Shaped {
            glyphs: line.glyphs,
            width: line.w,
            ascent: line.max_ascent,
            descent: line.max_descent,
            rtl,
        },
        None => Shaped {
            glyphs: Vec::new(),
            width: 0.0,
            ascent: 0.0,
            descent: 0.0,
            rtl,
        },
    }
}

/// Shapes the bytes `own` of `text` as a part of it: `text` holds the
/// letters of the part's word that are around it, and the shaper joins
/// an Arabic letter to its neighbors, in the part or not. The answer is
/// the part alone, as a text shaped by itself: the glyphs that start in
/// `own`, their bytes counted from its start and their places from the
/// left edge of the part, which is as wide as these glyphs reach.
///
/// A glyph that starts in the part and ends past it is of the part, and
/// its bytes end with the part's. The layout gives a reader no text
/// with such a glyph (`join_runs`).
#[allow(clippy::too_many_arguments)]
pub fn shape_part(
    fonts: &mut FontStore,
    text: &str,
    own: std::ops::Range<usize>,
    family: &str,
    size: f32,
    weight: u16,
    italic: bool,
    reading: Reading,
) -> Shaped {
    let mut shaped = shape(fonts, text, family, size, weight, italic, reading);
    if own == (0..text.len()) {
        return shaped;
    }
    shaped
        .glyphs
        .retain(|glyph| own.start <= glyph.start && glyph.start < own.end);
    let left = shaped.glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
    let right = shaped
        .glyphs
        .iter()
        .map(|g| g.x + g.w)
        .fold(f32::MIN, f32::max);
    for glyph in &mut shaped.glyphs {
        glyph.x -= left;
        glyph.start -= own.start;
        glyph.end = glyph.end.min(own.end) - own.start;
    }
    shaped.width = if shaped.glyphs.is_empty() {
        0.0
    } else {
        right - left
    };
    shaped
}

/// Ends each tab of a line's spans at the next tab stop, counted from
/// the start of the text. The shaper does it for a line it builds
/// (`ShapeLine::build`), which spans built here do not go through.
fn tab_stops(spans: &mut [ShapeSpan], text: &str) {
    let mut x = 0.0;
    for span in spans {
        for word in &mut span.words {
            for glyph in &mut word.glyphs {
                if text.get(glyph.start..glyph.end) == Some("\t") {
                    let tab = f32::from(TAB_WIDTH) * glyph.x_advance;
                    let stop = ((x / tab).floor() + 1.0) * tab;
                    glyph.x_advance = stop - x;
                }
                x += glyph.x_advance;
            }
        }
    }
}

/// Shapes a line of a paragraph whose direction is given. The shaper
/// reads a paragraph's direction in the line's own first strong
/// character and has no setting for it, so a line after a hard break,
/// a chunk of a long paragraph and a line under a forced direction can
/// read another way than their paragraph. The Unicode rules let the
/// host give the direction (HL1).
///
/// The line is built as the shaper builds one (`ShapeLine::build`): a
/// span for each stretch of one level, each shaped at its level, then
/// the tab stops. The levels are those of the bidirectional algorithm
/// with the direction given. For the direction the shaper reads, the
/// line is the shaper's own, glyph for glyph, and the test
/// `a_line_shaped_in_the_direction_it_reads_is_the_shaper_s` holds it
/// there. The shaper's own layout then wraps, aligns and orders it.
pub fn shape_line(fonts: &mut FontStore, text: &str, attrs: &AttrsList, rtl: bool) -> ShapeLine {
    let base = if rtl { Level::rtl() } else { Level::ltr() };
    let bidi = unicode_bidi::BidiInfo::new(text, Some(base));
    let mut spans = Vec::new();
    for paragraph in &bidi.paragraphs {
        let range = paragraph.range.clone();
        let levels = row_end_levels(&bidi, paragraph.level);
        let mut start = range.start;
        let mut level = levels[start];
        for (at, &next) in levels.iter().enumerate().take(range.end).skip(start + 1) {
            if next != level {
                spans.push(ShapeSpan::new(
                    &mut fonts.font_system,
                    text,
                    attrs,
                    start..at,
                    rtl,
                    level,
                    Shaping::Advanced,
                ));
                start = at;
                level = next;
            }
        }
        spans.push(ShapeSpan::new(
            &mut fonts.font_system,
            text,
            attrs,
            start..range.end,
            rtl,
            level,
            Shaping::Advanced,
        ));
    }
    tab_stops(&mut spans, text);
    ShapeLine {
        rtl,
        spans,
        metrics_opt: attrs.defaults().metrics_opt.map(Into::into),
    }
}

/// Ends a span of `line` before each of its words wider than `width`,
/// in a span that reads the other way than its paragraph, so that such
/// a word opens its span. The shaper's layout wraps a word wider than
/// the line glyph by glyph, and in such a span it drops the word's
/// first row when a word of the span is before it on the row
/// (`ShapeLine::layout_to_buffer` of cosmic-text 0.17.2, the wrap of a
/// span of "incongruent directions"): the letters of that row are on
/// no line. It wraps a word that opens its span whole. Two spans of
/// one level side by side are one stretch for the order of a line,
/// which the page decides itself (`line_runs`). `size` is the font
/// size the line is laid out at.
pub fn open_spans_at_wide_words(line: &mut ShapeLine, size: f32, width: f32) {
    let wide = |word: &ShapeWord| word.width(size) > width;
    if !line
        .spans
        .iter()
        .any(|span| span.level.is_rtl() != line.rtl && span.words.iter().any(wide))
    {
        return;
    }
    let mut spans = Vec::with_capacity(line.spans.len() + 1);
    for span in std::mem::take(&mut line.spans) {
        if span.level.is_rtl() == line.rtl {
            spans.push(span);
            continue;
        }
        // The words of such a span are kept from the last to the first:
        // a part ends with the word that opens it.
        let level = span.level;
        let mut parts: Vec<Vec<ShapeWord>> = Vec::new();
        let mut part = Vec::new();
        for word in span.words {
            let opens = wide(&word);
            part.push(word);
            if opens {
                parts.push(std::mem::take(&mut part));
            }
        }
        if !part.is_empty() {
            parts.push(part);
        }
        spans.extend(
            parts
                .into_iter()
                .rev()
                .map(|words| ShapeSpan { level, words }),
        );
    }
    line.spans = spans;
}

/// The level of each byte of a text, the blanks that end it and its
/// separators put back at the level of the paragraph (rule L1), as the
/// shaper does for a line it builds (`ShapeLine::adjust_levels`). A
/// joiner that ends the text keeps the level of the letter before it,
/// whose form depends on it: `BidiInfo::reordered_levels` gives such a
/// joiner the level of the paragraph.
pub(crate) fn row_end_levels(bidi: &unicode_bidi::BidiInfo, paragraph: Level) -> Vec<Level> {
    use unicode_bidi::BidiClass::{B, BN, FSI, LRE, LRI, LRO, PDF, PDI, RLE, RLI, RLO, S, WS};
    let mut levels = bidi.levels.clone();
    let mut reset_from = Some(0);
    let mut reset_to = None;
    for (at, c) in bidi.text.char_indices() {
        match bidi.original_classes[at] {
            RLE | LRE | RLO | LRO | PDF | BN => {}
            B | S => {
                reset_to = Some(at + c.len_utf8());
                reset_from.get_or_insert(at);
            }
            WS | FSI | LRI | RLI | PDI => {
                reset_from.get_or_insert(at);
            }
            _ => reset_from = None,
        }
        if let (Some(from), Some(to)) = (reset_from, reset_to) {
            levels[from..to].fill(paragraph);
            reset_from = None;
            reset_to = None;
        }
    }
    if let Some(from) = reset_from {
        levels[from..].fill(paragraph);
    }
    levels
}

/// Splits text into byte ranges by strong script, each with the
/// designated family that renders it, `None` where the span family
/// keeps the run. Neutral characters (spaces, digits, punctuation)
/// follow the preceding strong run and leading neutrals join the
/// first, so a routed run carries its own spaces and mirrored
/// punctuation. A grapheme cluster, such as a base and its marks, is
/// never split: the shaper gives it one face. It has the first script
/// that one of its characters has (UAX #24, 5.2), so the dotted circle
/// that shows a vowel mark is in the face of the mark. Text without a
/// character at U+0590 or above returns whole on the fast path.
pub fn script_segments(text: &str) -> Vec<(std::ops::Range<usize>, Option<&'static str>)> {
    if !text.chars().any(|c| c >= '\u{0590}') {
        return vec![(0..text.len(), None)];
    }
    let mut out: Vec<(std::ops::Range<usize>, Option<&'static str>)> = Vec::new();
    let mut open: Option<ScriptClass> = None;
    let mut start = 0usize;
    for (i, c) in text.char_indices() {
        let class = script_class(c);
        if class == ScriptClass::Neutral || open == Some(class) {
            continue;
        }
        if let Some(current) = open {
            let Some(cut) = script_start(text, i) else {
                continue;
            };
            out.push((start..cut, family_for(current)));
            start = cut;
        }
        open = Some(class);
    }
    let last = open.map(family_for).unwrap_or(None);
    out.push((start..text.len(), last));
    out
}

/// Where the script of the character at `at` starts, when the text
/// before it has another one: at the start of its grapheme cluster.
/// None when a character before it in the cluster has a script, which
/// is then the one of the cluster. The walk stops at that character, so
/// a long cluster is not walked again for each of its marks.
fn script_start(text: &str, mut at: usize) -> Option<usize> {
    let starts_cluster = |at| {
        let mut cursor = GraphemeCursor::new(at, text.len(), true);
        cursor.is_boundary(text, 0) != Ok(false)
    };
    while !starts_cluster(at) {
        let before = text[..at].chars().next_back()?;
        if script_class(before) != ScriptClass::Neutral {
            return None;
        }
        at -= before.len_utf8();
    }
    Some(at)
}

/// The designated family of a text that one face draws whole: that of
/// the first segment of `script_segments` that has one, `None` when no
/// segment has.
pub(crate) fn script_family(text: &str) -> Option<&'static str> {
    script_segments(text)
        .into_iter()
        .find_map(|(_, family)| family)
}

pub(crate) static MATH_FONT: &[u8] = include_bytes!("../../assets/fonts/STIXTwoMath-Regular.otf");

fn find_math_face(db: &cosmic_text::fontdb::Database) -> cosmic_text::fontdb::ID {
    db.faces()
        .find(|face| face.families.iter().any(|(name, _)| name == MATH_FAMILY))
        .map(|face| face.id)
        .expect("the embedded math face registers")
}

/// Template for pooled stores: the locale and the seeded database built
/// once, cloned per worker, so no worker pays its own system scan. The
/// face data rides shared handles; the clone copies metadata only.
pub struct FontSeed {
    locale: String,
    db: cosmic_text::fontdb::Database,
}

impl FontStore {
    pub fn new() -> FontStore {
        let (locale, mut db) = FontSystem::new().into_locale_and_db();
        for bytes in EMBEDDED {
            db.load_font_data(bytes.to_vec());
        }
        db.load_font_data(MATH_FONT.to_vec());
        let math_face = find_math_face(&db);
        // Last, so that the faces above keep the ids they had.
        missing::add_faces(&mut db);
        let font_system = FontSystem::new_with_locale_and_db_and_fallback(
            locale,
            db,
            missing::FallbackLists::new(),
        );
        FontStore {
            font_system,
            swash: SwashCache::new(),
            math_face,
            family_weights: HashMap::new(),
        }
    }

    /// The template a pool clones its workers' stores from.
    pub fn seed(&self) -> FontSeed {
        FontSeed {
            locale: self.font_system.locale().to_string(),
            db: self.font_system.db().clone(),
        }
    }

    /// A worker's store: the template's faces, its own shaping caches. The
    /// database clone keeps face ids, so the math face carries over.
    pub fn pooled(seed: &FontSeed) -> FontStore {
        let math_face = find_math_face(&seed.db);
        FontStore {
            font_system: FontSystem::new_with_locale_and_db_and_fallback(
                seed.locale.clone(),
                seed.db.clone(),
                missing::FallbackLists::new(),
            ),
            swash: SwashCache::new(),
            math_face,
            family_weights: HashMap::new(),
        }
    }

    /// Makes the shaper again from the faces already loaded, which keep
    /// their ids. A panic that was caught inside the shaper can leave
    /// it with no list of fallback fonts: it takes the list out while it
    /// looks for a font.
    pub fn renew(&mut self) {
        *self = FontStore::pooled(&self.seed());
    }

    /// The weight to ask `family` for when `requested` is wanted: the
    /// requested weight when the family has a face at it, else the
    /// family's nearest (heavier first for a bold request, lighter first
    /// otherwise, as a browser does). The shaper's fallback keeps a family
    /// only for a face at the exact weight asked, so a bold heading in a
    /// family with one Regular face would otherwise leave the family for
    /// another font's Bold. A family with no face at all is answered as
    /// asked and the fallback chooses.
    pub fn weight_for(&mut self, family: &str, requested: Weight) -> Weight {
        if !self.family_weights.contains_key(family) {
            let mut weights: Vec<u16> = self
                .font_system
                .db()
                .faces()
                .filter(|face| face.families.iter().any(|(name, _)| name == family))
                .map(|face| face.weight.0)
                .collect();
            weights.sort_unstable();
            weights.dedup();
            self.family_weights.insert(family.to_string(), weights);
        }
        closest_weight(&self.family_weights[family], requested.0)
            .map(Weight)
            .unwrap_or(requested)
    }

    /// Every selectable family: the bundled faces first, defaults then
    /// the script faces, then system families sorted by name. A family
    /// whose name starts with a dot is a hidden system font of macOS,
    /// such as LastResort, which draws each character as a placeholder,
    /// and is not offered.
    pub fn families(&self) -> Vec<String> {
        let bundled = [
            CODE_FAMILY.to_string(),
            BODY_FAMILY.to_string(),
            ARABIC_FAMILY.to_string(),
            HEBREW_FAMILY.to_string(),
        ];
        let mut system: Vec<String> = self
            .font_system
            .db()
            .faces()
            .filter_map(|face| face.families.first().map(|(name, _)| name.clone()))
            .filter(|name| {
                !bundled.contains(name)
                    && name != MATH_FAMILY
                    && name != MISSING_FAMILY
                    && !name.starts_with('.')
            })
            .collect();
        system.sort();
        system.dedup();
        let mut all = bundled.to_vec();
        all.extend(system);
        all
    }
}

impl Default for FontStore {
    fn default() -> FontStore {
        FontStore::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_shape_as_spaces_of_the_same_length() {
        assert!(matches!(
            shapable("plain text\tand tab"),
            std::borrow::Cow::Borrowed(_)
        ));
        let shaped = shapable("a\x1b[31mb\x01c\x7fd\u{e9}");
        assert_eq!(&*shaped, "a [31mb c d\u{e9}");
        assert_eq!(
            shaped.len(),
            "a\x1b[31mb\x01c\x7fd\u{e9}".len(),
            "every offset still maps"
        );
    }

    #[test]
    fn line_and_paragraph_separators_shape_as_an_em_space_of_the_same_length() {
        let text = "a\u{2028}b\u{2029}مق";
        let shaped = shapable(text);
        assert_eq!(&*shaped, "a\u{2003}b\u{2003}مق");
        assert_eq!(shaped.len(), text.len(), "every offset still maps");
    }

    #[test]
    fn the_c1_controls_shape_as_a_no_break_space_of_the_same_length() {
        let text = "a\u{85}b\u{80}c\u{9f}مق";
        let shaped = shapable(text);
        assert_eq!(&*shaped, "a\u{a0}b\u{a0}c\u{a0}مق");
        assert_eq!(shaped.len(), text.len(), "every offset still maps");
    }

    #[test]
    fn the_family_of_a_whole_text_is_its_first_routed_segment_s() {
        let texts = [
            ("", None),
            ("plain text, 12", None),
            ("测试 内容", None),
            ("مقدمة", Some(ARABIC_FAMILY)),
            ("שלום, עולם", Some(HEBREW_FAMILY)),
            ("x = ٣", Some(ARABIC_FAMILY)),
            ("if שלום then مرحبا", Some(HEBREW_FAMILY)),
            ("808 سنة then שלום", Some(ARABIC_FAMILY)),
            ("\u{FB1D}", Some(HEBREW_FAMILY)),
            ("\u{FE70}", Some(ARABIC_FAMILY)),
            ("a\u{5b8}", None),
            ("\u{25cc}\u{5b8}", Some(HEBREW_FAMILY)),
        ];
        for (text, family) in texts {
            assert_eq!(script_family(text), family, "{text:?}");
        }
    }

    #[test]
    fn bundled_families_present() {
        let store = FontStore::new();
        let families = store.families();
        assert!(families.contains(&BODY_FAMILY.to_string()));
        assert!(families.contains(&CODE_FAMILY.to_string()));
        assert!(families.contains(&ARABIC_FAMILY.to_string()));
        assert!(families.contains(&HEBREW_FAMILY.to_string()));
    }

    #[test]
    fn bundled_families_sort_before_system() {
        let families = FontStore::new().families();
        assert_eq!(families[0], CODE_FAMILY);
        assert_eq!(families[1], BODY_FAMILY);
        assert_eq!(families[2], ARABIC_FAMILY);
        assert_eq!(families[3], HEBREW_FAMILY);
    }

    #[test]
    fn the_list_leaves_out_a_family_whose_name_starts_with_a_dot() {
        use cosmic_text::fontdb::{FaceInfo, Language, Source, Stretch, Style, ID};
        let mut store = FontStore::new();
        let data =
            std::sync::Arc::new(include_bytes!("../../assets/fonts/DejaVuSans.ttf").to_vec());
        for name in [".Hidden Test", "Shown Test"] {
            store.font_system.db_mut().push_face_info(FaceInfo {
                id: ID::dummy(),
                source: Source::Binary(data.clone()),
                index: 0,
                families: vec![(name.to_string(), Language::English_UnitedStates)],
                post_script_name: name.replace([' ', '.'], ""),
                style: Style::Normal,
                weight: Weight::NORMAL,
                stretch: Stretch::Normal,
                monospaced: false,
            });
        }
        let families = store.families();
        assert!(!families.contains(&".Hidden Test".to_string()));
        assert!(families.contains(&"Shown Test".to_string()));
    }

    /// Segments mapped back onto the text they cover, for readable
    /// assertions.
    fn segs(text: &str) -> Vec<(&str, Option<&'static str>)> {
        script_segments(text)
            .into_iter()
            .map(|(range, family)| (&text[range], family))
            .collect()
    }

    #[test]
    fn latin_text_routes_nowhere() {
        assert_eq!(segs("plain body text"), vec![("plain body text", None)]);
    }

    #[test]
    fn all_neutral_text_keeps_the_span_family() {
        assert_eq!(segs("12 + 34"), vec![("12 + 34", None)]);
    }

    #[test]
    fn arabic_words_and_their_spaces_stay_one_segment() {
        assert_eq!(
            segs("اعلم أن فن التاريخ"),
            vec![("اعلم أن فن التاريخ", Some(ARABIC_FAMILY))]
        );
    }

    #[test]
    fn hebrew_routes_to_its_face() {
        assert_eq!(segs("שלום עולם"), vec![("שלום עולם", Some(HEBREW_FAMILY))]);
    }

    #[test]
    fn scripts_split_and_neutrals_follow_the_preceding_run() {
        assert_eq!(
            segs("abc سلام def"),
            vec![("abc ", None), ("سلام ", Some(ARABIC_FAMILY)), ("def", None),]
        );
    }

    #[test]
    fn leading_neutrals_join_the_first_strong_run() {
        assert_eq!(segs("(سلام)"), vec![("(سلام)", Some(ARABIC_FAMILY))]);
        assert_eq!(segs("«שלום»"), vec![("«שלום»", Some(HEBREW_FAMILY))]);
    }

    #[test]
    fn digits_and_marks_follow_their_run() {
        assert_eq!(
            segs("سنة 808 هـ"),
            vec![("سنة 808 هـ", Some(ARABIC_FAMILY))]
        );
        assert_eq!(segs("וְאָהַבְתָּ"), vec![("וְאָהַבְתָּ", Some(HEBREW_FAMILY))]);
    }

    #[test]
    fn a_mark_is_in_the_segment_of_its_base() {
        // A dotted circle and a dash have no script of their own: the
        // mark after one gives it its own.
        let (arabic, hebrew) = (Some(ARABIC_FAMILY), Some(HEBREW_FAMILY));
        assert_eq!(
            segs("qamats \u{25cc}\u{5b8} patah \u{25cc}\u{5b7} x"),
            vec![
                ("qamats ", None),
                ("\u{25cc}\u{5b8} ", hebrew),
                ("patah ", None),
                ("\u{25cc}\u{5b7} ", hebrew),
                ("x", None),
            ]
        );
        assert_eq!(
            segs("kasra -\u{650}, shadda \u{25cc}\u{651}\u{64e}"),
            vec![
                ("kasra ", None),
                ("-\u{650}, ", arabic),
                ("shadda ", None),
                ("\u{25cc}\u{651}\u{64e}", arabic),
            ]
        );
        // An accent or a joiner between the two changes nothing.
        assert_eq!(
            segs("x \u{25cc}\u{301}\u{200d}\u{5b8}"),
            vec![("x ", None), ("\u{25cc}\u{301}\u{200d}\u{5b8}", hebrew)]
        );
        // An emoji of several parts is one base: a hand and its skin
        // tone, two people and the joiner between them.
        for emoji in ["\u{1f44d}\u{1f3fd}", "\u{1f468}\u{200d}\u{1f469}"] {
            let marked = format!("{emoji}\u{5b8}");
            assert_eq!(
                segs(&format!("x {marked}")),
                vec![("x ", None), (marked.as_str(), hebrew)]
            );
        }
        // A letter has its script, whatever its marks, and the first
        // mark with a script gives it to the base.
        assert_eq!(segs("xa\u{5b8} x"), vec![("xa\u{5b8} x", None)]);
        assert_eq!(
            segs("\u{25cc}\u{64e}\u{5b8}"),
            vec![("\u{25cc}\u{64e}\u{5b8}", arabic)]
        );
    }

    /// The segments of a text by its grapheme clusters. A cluster has
    /// one script, the first that one of its characters has. One with
    /// no script is in the segment before it, or in the first one.
    fn segments_of_clusters(text: &str) -> Vec<(std::ops::Range<usize>, Option<&'static str>)> {
        use unicode_segmentation::UnicodeSegmentation;
        let mut segments: Vec<(std::ops::Range<usize>, Option<ScriptClass>)> = Vec::new();
        for (at, cluster) in text.grapheme_indices(true) {
            let end = at + cluster.len();
            let script = cluster
                .chars()
                .map(script_class)
                .find(|class| *class != ScriptClass::Neutral);
            match segments.last_mut() {
                Some((open, of)) if script.is_none() || of.is_none() || *of == script => {
                    open.end = end;
                    *of = of.or(script);
                }
                _ => segments.push((at..end, script)),
            }
        }
        segments
            .into_iter()
            .map(|(bytes, script)| (bytes, script.and_then(family_for)))
            .collect()
    }

    /// Every text of one to five characters out of nine: a letter of
    /// each kind, a dotted circle, an emoji, a mark of each script, an
    /// accent and a joiner.
    #[test]
    fn the_segments_of_each_short_text_are_those_of_its_clusters() {
        let letters = [
            'a',
            '\u{5e9}',
            '\u{628}',
            '\u{25cc}',
            '\u{1f469}',
            '\u{5b8}',
            '\u{64e}',
            '\u{301}',
            '\u{200d}',
        ];
        for length in 1..=5 {
            for mut n in 0..letters.len().pow(length) {
                let text: String = (0..length)
                    .map(|_| {
                        let c = letters[n % letters.len()];
                        n /= letters.len();
                        c
                    })
                    .collect();
                assert_eq!(
                    script_segments(&text),
                    segments_of_clusters(&text),
                    "{text:?}"
                );
            }
        }
    }

    #[test]
    fn presentation_forms_route_with_their_scripts() {
        assert_eq!(segs("\u{FB50}"), vec![("\u{FB50}", Some(ARABIC_FAMILY))]);
        assert_eq!(segs("\u{FEFB}"), vec![("\u{FEFB}", Some(ARABIC_FAMILY))]);
        assert_eq!(segs("\u{FB1D}"), vec![("\u{FB1D}", Some(HEBREW_FAMILY))]);
    }

    #[test]
    fn a_pooled_store_sees_the_template_faces() {
        let template = FontStore::new();
        let pooled = FontStore::pooled(&template.seed());
        assert_eq!(pooled.families(), template.families());
        assert_eq!(pooled.font_system.locale(), template.font_system.locale());
    }

    #[test]
    fn math_face_registers_but_no_picker_offers_it() {
        let store = FontStore::new();
        let face = store
            .font_system
            .db()
            .face(store.math_face)
            .expect("math face id resolves");
        assert!(face.families.iter().any(|(name, _)| name == MATH_FAMILY));
        assert!(!store.families().contains(&MATH_FAMILY.to_string()));
        let pooled = FontStore::pooled(&store.seed());
        assert_eq!(pooled.math_face, store.math_face);
    }

    #[test]
    fn weight_for_keeps_a_weight_the_family_has() {
        let mut store = FontStore::new();
        assert_eq!(store.weight_for(BODY_FAMILY, Weight::BOLD), Weight::BOLD);
        assert_eq!(
            store.weight_for(BODY_FAMILY, Weight::NORMAL),
            Weight::NORMAL
        );
    }

    #[test]
    fn weight_for_answers_the_closest_weight_of_a_one_face_family() {
        let mut store = FontStore::new();
        assert_eq!(store.weight_for(MATH_FAMILY, Weight::BOLD), Weight::NORMAL);
        assert_eq!(
            store.weight_for(MATH_FAMILY, Weight::NORMAL),
            Weight::NORMAL
        );
    }

    #[test]
    fn weight_for_leaves_an_unknown_family_to_the_fallback() {
        let mut store = FontStore::new();
        assert_eq!(
            store.weight_for("No Such Family", Weight::BOLD),
            Weight::BOLD
        );
    }

    /// The family of the face the shaper picked for a word asked in
    /// `family` at `weight`.
    fn shaped_family(store: &mut FontStore, family: &str, weight: Weight) -> String {
        use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping};
        let mut buffer = Buffer::new(&mut store.font_system, Metrics::new(16.0, 20.0));
        buffer.set_size(&mut store.font_system, None, None);
        let attrs = Attrs::new().family(Family::Name(family)).weight(weight);
        buffer.set_text(
            &mut store.font_system,
            "bold",
            &attrs,
            Shaping::Advanced,
            None,
        );
        let glyph = buffer.layout_runs().next().unwrap().glyphs[0].clone();
        let face = store.font_system.db().face(glyph.font_id).unwrap();
        face.families[0].0.clone()
    }

    /// Each glyph of `text` shaped as one line in `family` at `weight`:
    /// its start, its face, its glyph, its place and its width.
    fn glyphs_of(
        store: &mut FontStore,
        text: &str,
        family: &str,
        weight: Weight,
    ) -> Vec<(usize, cosmic_text::fontdb::ID, u16, f32, f32)> {
        use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping};
        let mut buffer = Buffer::new(&mut store.font_system, Metrics::new(16.0, 20.0));
        buffer.set_size(&mut store.font_system, None, None);
        let attrs = Attrs::new().family(Family::Name(family)).weight(weight);
        buffer.set_text(
            &mut store.font_system,
            text,
            &attrs,
            Shaping::Advanced,
            None,
        );
        buffer
            .layout_runs()
            .flat_map(|run| {
                run.glyphs
                    .iter()
                    .map(|g| (g.start, g.font_id, g.glyph_id, g.x, g.w))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn family_of(store: &FontStore, id: cosmic_text::fontdb::ID) -> String {
        store.font_system.db().face(id).unwrap().families[0]
            .0
            .clone()
    }

    /// U+0378 is unassigned, so no font maps it. Before the face of the
    /// missing characters, the shaper tried each face of the system for
    /// it, then drew the run's own font's glyph 0.
    #[test]
    fn a_character_no_font_has_is_drawn_by_the_face_of_the_missing_characters() {
        let mut store = FontStore::new();
        for family in [BODY_FAMILY, CODE_FAMILY] {
            for asked in [Weight::NORMAL, Weight::BOLD] {
                let weight = store.weight_for(family, asked);
                let glyphs = glyphs_of(&mut store, "a\u{378}b", family, weight);
                let boxed = glyphs
                    .iter()
                    .find(|g| g.0 == 1)
                    .expect("a glyph for U+0378");
                assert_eq!(
                    family_of(&store, boxed.1),
                    MISSING_FAMILY,
                    "{family} {weight:?}"
                );
                assert_eq!(boxed.2, 1, "the box, {family} {weight:?}");
                assert_eq!(
                    family_of(&store, glyphs[0].1),
                    family,
                    "the a, {family} {weight:?}"
                );
            }
        }
    }

    /// A run asks a weight some face has, or the weight asked when its
    /// family has no face. The face of the missing characters answers
    /// each.
    #[test]
    fn the_box_answers_each_weight() {
        let mut store = FontStore::new();
        for weight in (1..=9).map(|step| Weight(step * 100)) {
            let glyphs = glyphs_of(&mut store, "\u{378}", "No Such Family", weight);
            assert_eq!(family_of(&store, glyphs[0].1), MISSING_FAMILY, "{weight:?}");
        }
    }

    /// The workers measure a line and the window paints it: both shape a
    /// box the same, whichever comes first.
    #[test]
    fn a_worker_shapes_a_box_as_the_window_does() {
        let mut window = FontStore::new();
        let mut worker = FontStore::pooled(&window.seed());
        let text = "a\u{378}b \u{20000} \u{2605} \u{6F22} \u{1F600} \u{112B}\u{1161}\u{11AF}";
        for family in [BODY_FAMILY, CODE_FAMILY] {
            let first = glyphs_of(&mut worker, text, family, Weight::NORMAL);
            let second = glyphs_of(&mut window, text, family, Weight::NORMAL);
            assert_eq!(first, second, "{family}");
        }
        assert!(!window.families().contains(&MISSING_FAMILY.to_string()));
    }

    /// The shaper keeps a family only when a face has the exact weight
    /// asked, so a bold request on a one-face family leaves it; the
    /// weight `weight_for` answers keeps it. A shaper upgrade that
    /// changes this makes `weight_for` unnecessary.
    #[test]
    fn a_bold_request_on_a_one_face_family_leaves_it_unless_the_weight_is_resolved() {
        let mut store = FontStore::new();
        assert_ne!(
            shaped_family(&mut store, MATH_FAMILY, Weight::BOLD),
            MATH_FAMILY
        );
        let weight = store.weight_for(MATH_FAMILY, Weight::BOLD);
        assert_eq!(shaped_family(&mut store, MATH_FAMILY, weight), MATH_FAMILY);
    }
    /// The first line of `text` in a buffer, as a reader of a run made
    /// one before `shape`: its glyphs, its width, its baseline in a row
    /// and whether it reads right to left.
    fn in_a_buffer(
        store: &mut FontStore,
        text: &str,
        (family, weight, italic): (&str, u16, bool),
        size: f32,
        row: f32,
    ) -> (String, f32, f32, bool) {
        use cosmic_text::{Buffer, Metrics};
        let mut buffer = Buffer::new(&mut store.font_system, Metrics::new(size, row));
        buffer.set_size(&mut store.font_system, None, None);
        let mut attrs = Attrs::new()
            .family(Family::Name(family))
            .weight(Weight(weight));
        if italic {
            attrs = attrs.style(Style::Italic);
        }
        buffer.set_text(
            &mut store.font_system,
            &shapable(text),
            &attrs,
            Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(&mut store.font_system, false);
        let line = buffer.layout_runs().next().expect("a line");
        (
            format!("{:?}", line.glyphs),
            line.line_w,
            line.line_y,
            line.rtl,
        )
    }

    /// The same figures from `shape`.
    fn as_shaped(
        store: &mut FontStore,
        text: &str,
        (family, weight, italic): (&str, u16, bool),
        size: f32,
        row: f32,
        reading: Reading,
    ) -> (String, f32, f32, bool) {
        let line = shape(store, text, family, size, weight, italic, reading);
        (
            format!("{:?}", line.glyphs),
            line.width,
            line.baseline(row),
            line.rtl,
        )
    }

    /// `shape` gives what a buffer gives a reader of a run: the glyphs,
    /// the width, the baseline and the direction. A text of one
    /// direction is the same read alone and with its direction given,
    /// so the direction a line gives a run changes nothing on a page of
    /// one direction. The tab stops of `tab_stops` are the shaper's.
    #[test]
    fn a_text_is_shaped_as_in_a_buffer() {
        let mut store = FontStore::new();
        let body = (BODY_FAMILY, 400, false);
        let bold = (BODY_FAMILY, 700, false);
        let italic = (BODY_FAMILY, 400, true);
        let code = (CODE_FAMILY, 400, false);
        let arabic = (ARABIC_FAMILY, 400, false);
        let arabic_bold = (ARABIC_FAMILY, 700, false);
        let hebrew = (HEBREW_FAMILY, 400, false);
        let one_direction = [
            ("", body, false),
            (" ", body, false),
            ("   ", body, false),
            ("hello", body, false),
            ("hello world, office fi fl AV Wa", body, false),
            ("hello world  ", body, false),
            ("  leading", body, false),
            ("bold words here", bold, false),
            ("italic words here", italic, false),
            ("a\tb", body, false),
            ("\tfoo", code, false),
            ("foo\tbar\t\tbaz  ", code, false),
            ("let x = a != b && c -> d;", code, false),
            ("123 456.78 (9)", body, false),
            ("( ) ?! - \u{2014} \u{2026}", body, false),
            ("no\u{a0}break\u{2009}thin\u{2003}em\u{3000}wide", body, false),
            ("e\u{301}te\u{301} a\u{308}", body, false),
            ("a\u{1}b\u{85}c\u{2028}d", body, false),
            ("\u{4e2d}\u{6587} text \u{1f600} \u{378}", body, false),
            ("\u{645}\u{631}\u{62d}\u{628}\u{627}", arabic, true),
            (
                "\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645} ",
                arabic,
                true,
            ),
            (
                "\u{645}\u{631}\u{62d}\u{628}\u{627}\u{60c} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}\u{61f}",
                arabic,
                true,
            ),
            ("\u{643}\u{62a}\u{627}\u{628} \u{637}\u{648}\u{64a}\u{644}", arabic_bold, true),
            ("\u{645}\u{64f}\u{62d}\u{64e}\u{645}\u{651}\u{62f}", arabic, true),
            ("\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd}", hebrew, true),
            (
                "\u{5e9}\u{5dc}\u{5d5}\u{5dd} (\u{5e2}\u{5d5}\u{5dc}\u{5dd}) \u{2014} \u{5d1}",
                hebrew,
                true,
            ),
            ("\u{5e9}\u{5dc}\u{5d5}\u{5dd}\t\u{5e2}\u{5d5}\u{5dc}\u{5dd}", hebrew, true),
        ];
        for (text, face, rtl) in one_direction {
            for (size, row) in [(16.0, 24.0), (11.37, 14.2)] {
                let buffer = in_a_buffer(&mut store, text, face, size, row);
                let alone = as_shaped(&mut store, text, face, size, row, Reading::Alone);
                assert_eq!(alone, buffer, "{text:?} at {size}, read alone");
                let reading = if rtl {
                    Reading::RightToLeft
                } else {
                    Reading::LeftToRight
                };
                let given = as_shaped(&mut store, text, face, size, row, reading);
                assert_eq!(given, buffer, "{text:?} at {size}, with its direction");
            }
        }
        let two_directions = [
            ("abc \u{5e9}\u{5dc}\u{5d5}\u{5dd} def", body),
            ("\u{5e9}\u{5dc}\u{5d5}\u{5dd} abc 123 \u{5e2}\u{5d5}\u{5dc}\u{5dd}.", hebrew),
            (
                "\u{645}\u{631}\u{62d}\u{628}\u{627} (x) 25 \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}",
                arabic,
            ),
            ("x = \"\u{645}\u{631}\u{62d}\u{628}\u{627}\"; // \u{5e9}\u{5dc}\u{5d5}\u{5dd}", code),
            ("25 \u{635}\u{641}\u{62d}\u{629}", arabic),
            // A break between two directions: the shaper refuses two
            // paragraphs of two directions in one line.
            ("abc\n\u{5e9}\u{5dc}\u{5d5}\u{5dd}\r\u{1c}x\u{2029}y", body),
        ];
        for (text, face) in two_directions {
            let buffer = in_a_buffer(&mut store, text, face, 16.0, 24.0);
            let alone = as_shaped(&mut store, text, face, 16.0, 24.0, Reading::Alone);
            assert_eq!(alone, buffer, "{text:?}, read alone");
        }
    }

    /// A direction given to a text turns it: a bracket alone is
    /// mirrored when it is read right to left, which no letter of its
    /// own asks for.
    #[test]
    fn a_direction_given_decides_how_a_text_with_no_letter_is_shaped() {
        let mut store = FontStore::new();
        let glyph = |store: &mut FontStore, reading: Reading| {
            let line = shape(store, "(", HEBREW_FAMILY, 16.0, 400, false, reading);
            (line.glyphs[0].glyph_id, line.rtl)
        };
        let (alone, alone_rtl) = glyph(&mut store, Reading::Alone);
        let (left, left_rtl) = glyph(&mut store, Reading::LeftToRight);
        let (right, right_rtl) = glyph(&mut store, Reading::RightToLeft);
        assert_eq!((alone, alone_rtl), (left, left_rtl));
        assert!(!left_rtl && right_rtl);
        assert_ne!(left, right, "the bracket read right to left is mirrored");
    }

    /// Lines of each kind for a direction: one script and two, digits
    /// first, marks and brackets, tabs, blanks at both ends, isolates,
    /// and a right-to-left script with no face of its own.
    const DIRECTION_LINES: &[&str] = &[
        "",
        "   ",
        "123",
        "Hello (world) and [more] here.",
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd} (\u{5e2}\u{5d5}\u{5dc}\u{5dd}) \u{5d5}\u{5d2}\u{5dd} [abc] 12.5%.",
        "iPhone \u{647}\u{648} \u{647}\u{627}\u{62a}\u{641} (\u{623}\u{628}\u{644}) 2007\u{60c} iOS 17.4.",
        "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629} is a language (\u{644}\u{63a}\u{629}) with 28 letters.",
        "\u{663} + \u{664} = \u{667} in digits, and 3 + 4 = 7.",
        "  abc\t\u{5e9}\u{5dc}\u{5d5}\u{5dd}\tdef  ",
        "\u{5d0}\t\u{5d1} abc\tdef \u{5d2}  ",
        "\u{2067}abc\u{2069} \u{5e9}\u{5dc}\u{5d5}\u{5dd} def",
        "\u{2066}\u{5e9}\u{5dc}\u{5d5}\u{5dd}\u{2069} abc \u{5d0}\u{5d1}",
        "\u{2066}abc \u{5e9}\u{5dc}\u{5d5}\u{5dd}",
        "\u{72b}\u{720}\u{721}\u{710} abc.",
        "abc \u{72b}\u{720}\u{721}\u{710}.",
    ];

    /// A line shaped with the direction the shaper reads for it is the
    /// shaper's own line, glyph for glyph: `shape_line` builds a line
    /// as the shaper does, and gives nothing else than a direction.
    /// `paragraph_rtl` answers the direction the shaper reads.
    #[test]
    fn a_line_shaped_in_the_direction_it_reads_is_the_shaper_s() {
        let mut store = FontStore::new();
        for text in DIRECTION_LINES {
            let mut attrs = AttrsList::new(&Attrs::new().family(Family::Name(BODY_FAMILY)));
            for (range, family) in script_segments(text) {
                if let Some(family) = family {
                    attrs.add_span(range, &Attrs::new().family(Family::Name(family)));
                }
            }
            let own = ShapeLine::new(
                &mut store.font_system,
                text,
                &attrs,
                Shaping::Advanced,
                TAB_WIDTH,
            );
            assert_eq!(paragraph_rtl([*text]), own.rtl, "{text:?}");
            let given = shape_line(&mut store, text, &attrs, own.rtl);
            assert_eq!(format!("{given:?}"), format!("{own:?}"), "{text:?}");
            let turned = shape_line(&mut store, text, &attrs, !own.rtl);
            assert_eq!(turned.rtl, !own.rtl, "{text:?}");
        }
    }
}
