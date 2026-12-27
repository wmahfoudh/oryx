//! The rows of a code line counted without shaping it.
//!
//! The measure of a big code block shapes each line to learn its height
//! and drops the result for all but the lines near the view. For a line
//! of plain ASCII in a face that gives each character one glyph of its
//! own advance, whatever its neighbours, the height follows from the
//! widths of the characters and the wrap width, by the rule the shaper
//! applies (cosmic-text's `ShapeLine::layout_to_buffer` with
//! `Wrap::WordOrGlyph`): words end at the break opportunities of UAX 14,
//! each trailing space is a word of its own that the end of a row may
//! swallow, and a word wider than the row is cut character by character.
//! The sums are added in the shaper's order, so the height is the
//! shaper's to the bit.
//!
//! A face with programming ligatures replaces the glyphs of `->` and
//! keeps their advances. The shaper allows no break inside such a pair
//! of punctuation marks, so the count reads the pairs of the face
//! (`face_joins`) and passes these breaks too.

use crate::style::fonts::FontStore;
use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};
use ttf_parser::gpos::PositioningSubtable;
use ttf_parser::gsub::{SingleSubstitution, SubstitutionSubtable};
use ttf_parser::opentype_layout::{ChainedContextLookup, ContextLookup, LayoutTable};
use ttf_parser::{GlyphId, Tag};

/// The first and the last byte a counted line may hold: printable
/// ASCII. A tab moves to a stop and a control byte is replaced before
/// the shaper sees it, so such a line is shaped.
const FIRST: u8 = 0x20;
const LAST: u8 = 0x7e;

/// The advances of the printable ASCII characters of one face at one
/// size, as the shaper gives them for a character alone.
pub(crate) struct Widths {
    size_bits: u32,
    advance: [f32; 128],
    /// The widest of the advances.
    widest: f32,
    /// The pairs of marks the face joins.
    joins: Joins,
}

/// The pairs of punctuation marks between which the shaper allows no
/// break: bit `second` of the entry `first`.
type Joins = [u128; 128];

impl Widths {
    /// The table for `face` at `size`, or None when the face cannot be
    /// counted: a pair of characters that does not keep the advances of
    /// its two characters alone (kerning, a ligature of one glyph) would
    /// make the sums wrong.
    pub(crate) fn of(fonts: &mut FontStore, face: &str, size: f32) -> Option<Widths> {
        let joins = face_joins(fonts, face)?;
        let mut advance = [0.0_f32; 128];
        let mut text = [0u8; 1];
        for byte in FIRST..=LAST {
            text[0] = byte;
            let glyphs = shaped_glyphs(fonts, face, size, std::str::from_utf8(&text).ok()?);
            let [glyph] = glyphs[..] else {
                return None;
            };
            advance[byte as usize] = glyph.width;
        }
        Some(Widths {
            size_bits: size.to_bits(),
            advance,
            widest: advance.iter().copied().fold(0.0, f32::max),
            joins,
        })
    }

    pub(crate) fn is_for(&self, size: f32) -> bool {
        self.size_bits == size.to_bits()
    }

    /// The height the shaper gives `line` wrapped at `wrap`: a row's
    /// top is the line height added once per row above, as the shaper's
    /// run iterator adds it.
    pub(crate) fn height(&self, line: &str, wrap: f32, line_height: f32) -> f32 {
        let mut height = 0.0_f32;
        for _ in 0..self.rows(line, wrap) {
            height += line_height;
        }
        height.max(line_height)
    }

    /// The rows `line` takes at `wrap`. The line is `countable`.
    ///
    /// A row is counted when the shaper closes it with something on it.
    /// The shaper closes a row from where it began to where the next one
    /// begins, and leaves out a row whose two ends are the same place: a
    /// character wider than the row closes the empty row before it, and
    /// a word that does not fit closes the row without the space before
    /// it, which may be all the row held.
    pub(crate) fn rows(&self, line: &str, wrap: f32) -> usize {
        let bytes = line.as_bytes();
        // A line that fits with a pixel to spare is one row whatever its
        // words: each sum below stays under the row's width. The pixel
        // is far more than the rounding of the sums of a line this short.
        if bytes.len() as f32 * self.widest <= wrap - 1.0 {
            return 1;
        }
        let mut rows = 0usize;
        // The width of the words the open row holds, and where it starts.
        let mut range = 0.0_f32;
        let mut start = 0usize;
        // Whether the word placed last was a space.
        let mut after_blank = false;
        let mut place = |from: usize, to: usize, blank: bool| {
            let mut close = |start: &mut usize, end: usize, next: usize| {
                if end != *start {
                    rows += 1;
                }
                *start = next;
            };
            let mut width = 0.0_f32;
            for &b in &bytes[from..to] {
                width += self.advance[b as usize];
            }
            if range + width <= wrap || (blank && range <= wrap) {
                range += width;
            } else if width > wrap {
                if range > 0.0 {
                    close(&mut start, from, from);
                    range = 0.0;
                }
                for (i, &b) in bytes[from..to].iter().enumerate() {
                    let glyph = self.advance[b as usize];
                    if range + glyph <= wrap {
                        range += glyph;
                    } else {
                        close(&mut start, from + i, from + i);
                        range = glyph;
                    }
                }
            } else {
                // A space is one byte, so the space before this word
                // starts at `from - 1`.
                let end = if after_blank { from - 1 } else { from };
                let next = if blank { to } else { from };
                if range > 0.0 {
                    close(&mut start, end, next);
                } else {
                    start = next;
                }
                range = if blank { 0.0 } else { width };
            }
            after_blank = blank;
        };
        let mut word = 0usize;
        for (end, _) in unicode_linebreak::linebreaks(line) {
            // The shaper drops a break inside a pair of marks the face
            // joins: the word goes on to the next break.
            if end > 0
                && end < bytes.len()
                && (self.joins[bytes[end - 1] as usize] >> bytes[end]) & 1 == 1
            {
                continue;
            }
            let mut spaces = end;
            while spaces > word && bytes[spaces - 1] == b' ' {
                spaces -= 1;
            }
            if word < spaces {
                place(word, spaces, false);
            }
            for at in spaces..end {
                place(at, at + 1, true);
            }
            word = end;
        }
        // The last row, unless a swallowed space was all that was left.
        if start < bytes.len() || rows == 0 {
            rows += 1;
        }
        rows
    }
}

/// Whether `line` can be counted: printable ASCII within the length the
/// shaper takes in one piece.
pub(crate) fn countable(line: &str) -> bool {
    line.len() <= crate::style::highlight::LONG_LINE
        && line.bytes().all(|b| (FIRST..=LAST).contains(&b))
}

/// A glyph of a shaped text: its advance, and its number in its font.
#[derive(Clone, Copy)]
struct Glyph {
    width: f32,
    id: u16,
    font: cosmic_text::fontdb::ID,
    weight: cosmic_text::fontdb::Weight,
}

/// The glyphs of `text` shaped alone, as a code line is.
fn shaped_glyphs(fonts: &mut FontStore, face: &str, size: f32, text: &str) -> Vec<Glyph> {
    let mut buffer = Buffer::new(&mut fonts.font_system, Metrics::new(size, size));
    buffer.set_size(&mut fonts.font_system, None, None);
    let attrs = Attrs::new().family(Family::Name(face));
    buffer.set_rich_text(
        &mut fonts.font_system,
        [(text, attrs.clone())],
        &attrs,
        Shaping::Advanced,
        None,
    );
    buffer.shape_until_scroll(&mut fonts.font_system, false);
    let mut glyphs = Vec::new();
    for run in buffer.layout_runs() {
        glyphs.extend(run.glyphs.iter().map(|g| Glyph {
            width: g.w,
            id: g.glyph_id,
            font: g.font_id,
            weight: g.font_weight,
        }));
    }
    glyphs
}

/// The pairs of marks `face` joins, or None for a face that cannot be
/// counted. Read once per face: an advance scales with the size, so the
/// answer holds at each size.
fn face_joins(fonts: &mut FontStore, face: &str) -> Option<Joins> {
    static FACES: OnceLock<Mutex<HashMap<String, Option<Joins>>>> = OnceLock::new();
    let faces = FACES.get_or_init(Default::default);
    if let Some(known) = faces.lock().ok().and_then(|f| f.get(face).copied()) {
        return known;
    }
    let joins = read_joins(fonts, face);
    if let Ok(mut faces) = faces.lock() {
        faces.insert(face.to_string(), joins);
    }
    joins
}

/// A face is counted when each printable ASCII character alone has the
/// glyph of the font's character map, and each pair has two glyphs of
/// the font with the advances of the two alone.
///
/// Where each pair also has the glyphs of the two alone, nothing is
/// joined. Where a pair has other glyphs (`->` in a face with
/// programming ligatures), the font's tables must show that no text of
/// printable ASCII changes the count of glyphs or an advance
/// (`keeps_the_cell`): a ligature of three characters can be made of
/// pairs that change nothing. The shaper then allows no break inside a
/// pair of punctuation marks whose glyphs are not the two alone
/// (cosmic-text 0.17.2, `ShapeSpan::build`), so the breaks of such a
/// face are not all those of UAX 14.
fn read_joins(fonts: &mut FontStore, face: &str) -> Option<Joins> {
    const SIZE: f32 = 20.0;
    let mut alone: [Option<Glyph>; 128] = [None; 128];
    let mut text = [0u8; 2];
    for byte in FIRST..=LAST {
        text[0] = byte;
        let glyphs = shaped_glyphs(fonts, face, SIZE, std::str::from_utf8(&text[..1]).ok()?);
        let [glyph] = glyphs[..] else {
            return None;
        };
        let mapped = fonts
            .font_system
            .get_font(glyph.font, glyph.weight)
            .is_some_and(|font| font.as_swash().charmap().map(char::from(byte)) == glyph.id);
        if !mapped {
            return None;
        }
        alone[byte as usize] = Some(glyph);
    }
    let mut joins: Joins = [0; 128];
    let mut replaced = false;
    for first in FIRST..=LAST {
        for second in FIRST..=LAST {
            // A space is a word of its own for the shaper: it meets no
            // neighbour.
            if first == b' ' || second == b' ' {
                continue;
            }
            text = [first, second];
            let glyphs = shaped_glyphs(fonts, face, SIZE, std::str::from_utf8(&text).ok()?);
            let [a, b] = glyphs[..] else {
                return None;
            };
            let (one, two) = (alone[first as usize]?, alone[second as usize]?);
            let cell = |glyph: Glyph, alone: Glyph| {
                glyph.width.to_bits() == alone.width.to_bits() && glyph.font == alone.font
            };
            if !cell(a, one) || !cell(b, two) {
                return None;
            }
            if a.id != one.id || b.id != two.id {
                // The tables are read at the first such pair: a face
                // they refuse is not shaped pair by pair to its end.
                if !replaced && !tables_keep_the_cell(fonts, &alone) {
                    return None;
                }
                replaced = true;
                if first.is_ascii_punctuation() && second.is_ascii_punctuation() {
                    joins[first as usize] |= 1 << second;
                }
            }
        }
    }
    Some(joins)
}

/// Whether the tables of the font of the glyphs `alone` keep the cell.
/// One font must give the 95 glyphs.
fn tables_keep_the_cell(fonts: &mut FontStore, alone: &[Option<Glyph>; 128]) -> bool {
    let start: Vec<Glyph> = alone.iter().flatten().copied().collect();
    let Some(first) = start.first() else {
        return false;
    };
    if start.iter().any(|glyph| glyph.font != first.font) {
        return false;
    }
    let glyphs: Vec<u16> = start.iter().map(|glyph| glyph.id).collect();
    fonts
        .font_system
        .db()
        .with_face_data(first.font, |data, index| {
            ttf_parser::Face::parse(data, index).is_ok_and(|face| keeps_the_cell(&face, &glyphs))
        })
        .unwrap_or(false)
}

/// Whether a text made of the glyphs `start` keeps one glyph per
/// character and one advance for all, whatever the shaper applies:
///
/// - The face is static: the advances of a variable face follow the
///   weight asked.
/// - It has none of the tables that replace or move glyphs outside
///   GSUB and GPOS.
/// - The glyphs a substitution can put in place of the first ones
///   (`reachable`) replace them one for one, have the advance of the
///   first ones and are not marks, whose advance the shaper sets to
///   zero.
/// - No positioning lookup that can change an advance covers one.
fn keeps_the_cell(face: &ttf_parser::Face, start: &[u16]) -> bool {
    if face.is_variable() {
        return false;
    }
    let other_tables: [&[u8; 4]; 5] = [b"morx", b"mort", b"kerx", b"kern", b"trak"];
    if other_tables
        .iter()
        .any(|tag| face.raw_face().table(Tag::from_bytes(tag)).is_some())
    {
        return false;
    }
    let Some(reach) = reachable(face, start) else {
        return false;
    };
    let Some(advance) = start
        .first()
        .and_then(|&g| face.glyph_hor_advance(GlyphId(g)))
    else {
        return false;
    };
    if reach
        .iter()
        .any(|&g| face.glyph_hor_advance(GlyphId(g)) != Some(advance))
    {
        return false;
    }
    if let Some(gdef) = face.tables().gdef {
        let mark = Some(ttf_parser::gdef::GlyphClass::Mark);
        if reach.iter().any(|&g| gdef.glyph_class(GlyphId(g)) == mark) {
            return false;
        }
    }
    if let Some(gpos) = face.tables().gpos {
        for index in 0..gpos.lookups.len() {
            let Some(lookup) = gpos.lookups.get(index) else {
                continue;
            };
            for i in 0..lookup.subtables.len() {
                let Some(sub) = lookup.subtables.get::<PositioningSubtable>(i) else {
                    return false;
                };
                let moves = matches!(
                    sub,
                    PositioningSubtable::Single(_)
                        | PositioningSubtable::Pair(_)
                        | PositioningSubtable::Cursive(_)
                );
                if moves && reach.iter().any(|&g| sub.coverage().contains(GlyphId(g))) {
                    return false;
                }
            }
        }
    }
    true
}

/// The features the shaper applies to printable ASCII set from left to
/// right (harfrust 0.5.2, `ot_shape.rs`), `trak` among them: the shaper
/// turns it on for the table of that name, and a lookup under it
/// applies as any other. It also adds `frac`, `numr` and `dnom`, around
/// U+2044 only.
const APPLIED: [&[u8; 4]; 23] = [
    b"rvrn", b"ltra", b"ltrm", b"rand", b"trak", b"Harf", b"HARF", b"Buzz", b"BUZZ", b"abvm",
    b"blwm", b"ccmp", b"locl", b"mark", b"mkmk", b"rlig", b"calt", b"clig", b"curs", b"dist",
    b"kern", b"liga", b"rclt",
];

/// The glyphs that the substitutions of `face` can put in place of the
/// glyphs `start`, these included. None when one of the substitutions
/// is not one glyph for one, or cannot be read.
fn reachable(face: &ttf_parser::Face, start: &[u16]) -> Option<BTreeSet<u16>> {
    let mut reach: BTreeSet<u16> = start.iter().copied().collect();
    let Some(gsub) = face.tables().gsub else {
        return Some(reach);
    };
    let lookups = applied_lookups(&gsub);
    loop {
        let before = reach.len();
        for &index in &lookups {
            let Some(lookup) = gsub.lookups.get(index) else {
                continue;
            };
            for i in 0..lookup.subtables.len() {
                let sub = lookup.subtables.get::<SubstitutionSubtable>(i)?;
                let glyphs: Vec<u16> = reach.iter().copied().collect();
                for glyph in glyphs {
                    let Some(at) = sub.coverage().get(GlyphId(glyph)) else {
                        continue;
                    };
                    match sub {
                        SubstitutionSubtable::Single(SingleSubstitution::Format1 {
                            delta, ..
                        }) => {
                            reach.insert(glyph.wrapping_add(delta as u16));
                        }
                        SubstitutionSubtable::Single(SingleSubstitution::Format2 {
                            substitutes,
                            ..
                        }) => {
                            reach.insert(substitutes.get(at)?.0);
                        }
                        SubstitutionSubtable::Multiple(multiple) => {
                            let sequence = multiple.sequences.get(at)?;
                            if sequence.substitutes.len() != 1 {
                                return None;
                            }
                            reach.insert(sequence.substitutes.get(0)?.0);
                        }
                        SubstitutionSubtable::Alternate(alternate) => {
                            let set = alternate.alternate_sets.get(at)?;
                            reach.extend(set.alternates.into_iter().map(|g| g.0));
                        }
                        SubstitutionSubtable::Ligature(ligature) => {
                            let set = ligature.ligature_sets.get(at)?;
                            for k in 0..set.len() {
                                let made = set.get(k)?;
                                if made.components.is_empty() {
                                    reach.insert(made.glyph.0);
                                } else if made
                                    .components
                                    .into_iter()
                                    .all(|part| reach.contains(&part.0))
                                {
                                    return None;
                                }
                            }
                        }
                        SubstitutionSubtable::ReverseChainSingle(reverse) => {
                            reach.insert(reverse.substitutes.get(at)?.0);
                        }
                        // The lookups a context calls are among `lookups`.
                        SubstitutionSubtable::Context(_)
                        | SubstitutionSubtable::ChainContext(_) => {}
                    }
                }
            }
        }
        // A ligature is read against the whole set: the last round adds
        // nothing and reads each of them again.
        if reach.len() == before {
            return Some(reach);
        }
    }
}

/// The substitution lookups the shaper can apply: those of the features
/// of `APPLIED` and of the required features, in each script and
/// language, and the lookups their contexts call.
fn applied_lookups(gsub: &LayoutTable) -> BTreeSet<u16> {
    let mut lookups = BTreeSet::new();
    for feature in gsub.features {
        if APPLIED
            .iter()
            .any(|tag| Tag::from_bytes(tag) == feature.tag)
        {
            lookups.extend(feature.lookup_indices);
        }
    }
    for script in gsub.scripts {
        for system in script.default_language.into_iter().chain(script.languages) {
            let required = system.required_feature.and_then(|i| gsub.features.get(i));
            if let Some(feature) = required {
                lookups.extend(feature.lookup_indices);
            }
        }
    }
    let mut todo: Vec<u16> = lookups.iter().copied().collect();
    while let Some(index) = todo.pop() {
        let Some(lookup) = gsub.lookups.get(index) else {
            continue;
        };
        for i in 0..lookup.subtables.len() {
            let Some(sub) = lookup.subtables.get::<SubstitutionSubtable>(i) else {
                continue;
            };
            for called in called_lookups(&sub) {
                if lookups.insert(called) {
                    todo.push(called);
                }
            }
        }
    }
    lookups
}

/// The lookups the rules of a context subtable call.
fn called_lookups(sub: &SubstitutionSubtable) -> Vec<u16> {
    let mut called = Vec::new();
    match sub {
        SubstitutionSubtable::Context(
            ContextLookup::Format1 { sets, .. } | ContextLookup::Format2 { sets, .. },
        ) => {
            for set in (0..sets.len()).filter_map(|i| sets.get(i)) {
                for rule in (0..set.len()).filter_map(|k| set.get(k)) {
                    called.extend(rule.lookups.into_iter().map(|r| r.lookup_list_index));
                }
            }
        }
        SubstitutionSubtable::ChainContext(
            ChainedContextLookup::Format1 { sets, .. } | ChainedContextLookup::Format2 { sets, .. },
        ) => {
            for set in (0..sets.len()).filter_map(|i| sets.get(i)) {
                for rule in (0..set.len()).filter_map(|k| set.get(k)) {
                    called.extend(rule.lookups.into_iter().map(|r| r.lookup_list_index));
                }
            }
        }
        SubstitutionSubtable::Context(ContextLookup::Format3 { lookups, .. })
        | SubstitutionSubtable::ChainContext(ChainedContextLookup::Format3 { lookups, .. }) => {
            called.extend(lookups.into_iter().map(|r| r.lookup_list_index));
        }
        _ => {}
    }
    called
}

/// The text a character's width is averaged over: plain English, with
/// the shares of letters, spaces and marks of an ordinary text.
const SAMPLE: &str = "The morning was cold and the road was empty. \
    She walked to the station with a book under her arm, and waited for the first train. \
    Nobody spoke on the platform. \
    When the doors opened, a man with two dogs got out and asked her the way to the river.";

/// Added to a column of whole characters, in pixels. The shaper adds
/// the widths of a row one by one, and the sum of N widths can pass N
/// times the width by a rounding. Half a pixel is far more than that
/// rounding and far less than a character.
pub const COLUMN_SLACK: f32 = 0.5;

/// The width of one character of `face` at `size`, for a column counted
/// in characters: the width of `SAMPLE`, shaped as a line of a file is,
/// divided by its count of characters. In a face whose characters share
/// one width it is that width. In another face it is the average
/// character of an English text: a column of 70 then holds about 70
/// letters and spaces of such a text. Zero for a face that shapes
/// nothing.
pub fn average_char(fonts: &mut FontStore, face: &str, size: f32) -> f32 {
    let width: f32 = shaped_glyphs(fonts, face, size, SAMPLE)
        .iter()
        .map(|glyph| glyph.width)
        .sum();
    width / SAMPLE.chars().count() as f32
}

/// The code font with programming ligatures the tests of the joined
/// pairs run in.
#[cfg(test)]
pub(crate) const LILEX: &str = "Lilex";

/// Whether this machine has the static Regular file of Lilex. The
/// tests of the joined pairs say so and stop where it has not.
#[cfg(test)]
pub(crate) fn has_lilex(fonts: &FontStore) -> bool {
    let db = fonts.font_system.db();
    let regular = db.faces().find(|face| {
        face.families.iter().any(|(name, _)| name == LILEX)
            && face.weight == cosmic_text::Weight::NORMAL
            && face.style == cosmic_text::Style::Normal
    });
    let found = regular.is_some_and(|face| {
        db.with_face_data(face.id, |data, index| {
            ttf_parser::Face::parse(data, index).is_ok_and(|face| !face.is_variable())
        })
        .unwrap_or(false)
    });
    if !found {
        eprintln!("no static Lilex on this machine: the joined pairs are not tested");
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::engine::shaped_code_line_height;
    use crate::style::fonts::{BODY_FAMILY, CODE_FAMILY};

    #[test]
    fn a_character_of_the_code_face_is_its_one_width() {
        let mut fonts = FontStore::new();
        for size in [8.0, 17.0, 20.0, 21.25, 32.0, 60.0] {
            let widths = Widths::of(&mut fonts, CODE_FAMILY, size).unwrap();
            let one = widths.advance[usize::from(b'0')];
            let average = average_char(&mut fonts, CODE_FAMILY, size);
            assert!(
                (average - one).abs() < 1e-3,
                "size {size}: {average} for a width of {one}"
            );
        }
    }

    #[test]
    fn a_character_of_the_body_face_is_the_average_of_an_english_text() {
        let mut fonts = FontStore::new();
        let average = average_char(&mut fonts, BODY_FAMILY, 100.0) / 100.0;
        assert!(
            (0.45..0.55).contains(&average),
            "{average} em, where an English text in DejaVu Sans is near 0.49"
        );
        let digit = shaped_glyphs(&mut fonts, BODY_FAMILY, 100.0, "0")[0].width / 100.0;
        assert!(average < digit, "narrower than a digit, {digit} em");
    }

    #[test]
    fn a_character_scales_with_the_size() {
        let mut fonts = FontStore::new();
        for face in [BODY_FAMILY, CODE_FAMILY] {
            let at_20 = average_char(&mut fonts, face, 20.0);
            let at_40 = average_char(&mut fonts, face, 40.0);
            assert!(at_20 > 0.0);
            assert!(
                (at_40 - 2.0 * at_20).abs() < 1e-2,
                "{face}: {at_20} {at_40}"
            );
        }
    }

    fn check(fonts: &mut FontStore, widths: &Widths, face: &str, line: &str, size: f32, wrap: f32) {
        let line_height = crate::layout::metrics::LINE_HEIGHT * size;
        let shaped = shaped_code_line_height(fonts, face, line, size, line_height, wrap);
        let counted = widths.height(line, wrap, line_height);
        assert_eq!(
            counted.to_bits(),
            shaped.to_bits(),
            "{face} size {size} wrap {wrap}: counted {counted}, shaped {shaped}, line {line:?}"
        );
    }

    /// The code face has a ligature of three glyphs under `frac`, which
    /// the shaper applies around U+2044 only: its tables keep the cell.
    /// The same font with the feature named `trak`, one the shaper
    /// applies to each character (harfrust 0.5.2, `ot_shape.rs`, the
    /// line of "Tracking"), does not.
    #[test]
    fn a_ligature_under_a_feature_the_shaper_applies_refuses_the_face() {
        let font: &[u8] = include_bytes!("../../assets/fonts/CourierPrime_Regular.ttf");
        let mut renamed = font.to_vec();
        let mut features = 0;
        for at in 0..renamed.len() - 3 {
            if &renamed[at..at + 4] == b"frac" {
                renamed[at..at + 4].copy_from_slice(b"trak");
                features += 1;
            }
        }
        assert!(features > 0, "the font has no feature named frac");
        for (data, keeps) in [(font, true), (&renamed[..], false)] {
            let face = ttf_parser::Face::parse(data, 0).unwrap();
            let start: Vec<u16> = (FIRST..=LAST)
                .map(|byte| face.glyph_index(char::from(byte)).unwrap().0)
                .collect();
            assert_eq!(reachable(&face, &start).is_some(), keeps);
            assert_eq!(keeps_the_cell(&face, &start), keeps);
        }
    }

    /// The tables of the fonts as the shaper gives their glyphs: the
    /// code face keeps the cell, and the body face, whose characters
    /// have each their advance, does not.
    #[test]
    fn the_tables_say_which_face_keeps_the_cell() {
        fn reads(fonts: &mut FontStore, face: &str) -> bool {
            let mut alone: [Option<Glyph>; 128] = [None; 128];
            for byte in FIRST..=LAST {
                let text = char::from(byte).to_string();
                alone[byte as usize] = shaped_glyphs(fonts, face, 20.0, &text).first().copied();
            }
            tables_keep_the_cell(fonts, &alone)
        }
        let mut fonts = FontStore::new();
        assert!(reads(&mut fonts, CODE_FAMILY));
        assert!(!reads(&mut fonts, BODY_FAMILY));
        if has_lilex(&fonts) {
            assert!(reads(&mut fonts, LILEX));
        }
    }

    #[test]
    fn a_face_that_joins_marks_is_counted() {
        let mut fonts = FontStore::new();
        assert_eq!(
            Widths::of(&mut fonts, CODE_FAMILY, 20.0).unwrap().joins,
            [0; 128],
            "the code face joins nothing"
        );
        if !has_lilex(&fonts) {
            return;
        }
        let joins = Widths::of(&mut fonts, LILEX, 20.0)
            .expect("Lilex is counted")
            .joins;
        let joined = |pair: &[u8; 2]| (joins[pair[0] as usize] >> pair[1]) & 1 == 1;
        assert!(joined(b"->") && joined(b"!=") && joined(b"//"));
        assert!(!joined(b"-a") && !joined(b"ab") && !joined(b"-)"));
        let lines = [
            "x".to_string(),
            "a -> b".to_string(),
            "!=|>->==::<>".repeat(60),
            "a->b a=>b a!=b a<=b a>=b a===b ://x <!-- www 0xFF 10:30 --> ".repeat(9),
            "if a != b && c >= d || e <= f { g -> h; i => j; k ..= l; m :: n }".repeat(6),
            "#EXTINF:-1 tvg-id=\"\" tvg-name=\"FR - A long name (2020)\" tvg-logo=\"https://example.org/t/p/w600_and_h900_bestv2/abcdefghijklmnopqrstuvwxyz.jpg\" group-title=\"SRS | FRENCH\",FR - A long name S01 E06".to_string(),
            "http://example.org:80/series/F745914C9554/F9A32618522D/888852.mkv".to_string(),
            "-".repeat(300),
            "=>".repeat(150),
            format!("{}->{}", "y".repeat(68), "z".repeat(3)),
        ];
        for (size, wraps) in [
            (20.0_f32, [829.0_f32, 333.5, 61.3]),
            (14.4, [700.0, 250.0, 40.0]),
        ] {
            let widths = Widths::of(&mut fonts, LILEX, size).expect("Lilex is counted");
            for wrap in wraps {
                for line in &lines {
                    assert!(countable(line), "{line:?}");
                    check(&mut fonts, &widths, LILEX, line, size, wrap);
                }
            }
        }
    }

    #[test]
    fn the_code_face_counts_and_the_body_face_does_not() {
        let mut fonts = FontStore::new();
        assert!(Widths::of(&mut fonts, CODE_FAMILY, 20.0).is_some());
        assert!(Widths::of(&mut fonts, BODY_FAMILY, 22.0).is_none());
    }

    #[test]
    fn a_counted_height_is_the_shaped_height_to_the_bit() {
        let mut fonts = FontStore::new();
        let mut lines: Vec<String> = vec![
            "x".into(),
            " ".into(),
            "        ".into(),
            "a b".into(),
            "trailing spaces      ".into(),
            "   leading and  double  spaces  inside   ".into(),
            "#EXTINF:-1 tvg-id=\"\" tvg-name=\"FR - A long name (2020)\" tvg-logo=\"https://example.org/t/p/w600_and_h900_bestv2/abcdefghijklmnopqrstuvwxyz.jpg\" group-title=\"SRS | FRENCH\",FR - A long name S01 E06".into(),
            "http://example.org:80/series/F745914C9554/F9A32618522D/888852.mkv".into(),
            "a".repeat(700),
            "word ".repeat(300),
            "a-b/c".repeat(200),
            "!=|>->==::<>".repeat(60),
            format!("{}{}", " ".repeat(90), "x".repeat(90)),
            format!("{} {}", "y".repeat(69), "z".repeat(3)),
            format!("{}  {}", "y".repeat(68), "z".repeat(3)),
            "fn main() { let value = some_function(argument_one, argument_two).unwrap_or_default(); }".into(),
        ];
        let source = std::fs::read_to_string("tests/fixtures/huge.rs").unwrap();
        lines.extend(source.lines().take(4000).step_by(3).map(str::to_string));
        for (size, wraps) in [
            (20.0_f32, [829.0_f32, 333.5, 40.0]),
            (22.0, [829.0, 500.0, 61.3]),
        ] {
            let widths = Widths::of(&mut fonts, CODE_FAMILY, size).unwrap();
            assert!(widths.is_for(size));
            for wrap in wraps {
                for line in lines.iter().filter(|l| !l.is_empty()) {
                    assert!(countable(line), "{line:?}");
                    check(&mut fonts, &widths, CODE_FAMILY, line, size, wrap);
                }
            }
        }
    }

    #[test]
    fn a_row_the_shaper_leaves_empty_is_not_counted() {
        let mut fonts = FontStore::new();
        // A character wider than the row: the shaper opens no row before it.
        for (size, wrap) in [(96.0_f32, 50.0_f32), (69.0, 40.0), (120.0, 58.0)] {
            let widths = Widths::of(&mut fonts, CODE_FAMILY, size).unwrap();
            for line in ["a", "ab", "abc def", "x y", "fn main() {}", "   ", "a  b"] {
                check(&mut fonts, &widths, CODE_FAMILY, line, size, wrap);
            }
        }
        // One space, then a word that fills the row: the shaper drops the
        // space and the row it was alone on.
        let (size, wrap) = (20.0_f32, 829.0_f32);
        let widths = Widths::of(&mut fonts, CODE_FAMILY, size).unwrap();
        let fill = (wrap / widths.advance[b'a' as usize]).floor() as usize;
        for line in [
            format!(" {}", "a".repeat(fill)),
            format!(" {}", "a".repeat(fill - 1)),
            format!("  {}", "a".repeat(fill)),
            format!("x {}", "a".repeat(fill)),
            format!("{} {}", "b".repeat(fill), "a".repeat(fill)),
            format!("{}   {}", "b".repeat(fill - 1), "a".repeat(fill)),
        ] {
            check(&mut fonts, &widths, CODE_FAMILY, &line, size, wrap);
        }
        for (size, wrap, line) in [
            (32.5_f32, 50.0_f32, " r;"),
            (22.0, 50.0, " = /"),
            (14.4, 50.0, "i<&X y  |#   iMf'y"),
        ] {
            let widths = Widths::of(&mut fonts, CODE_FAMILY, size).unwrap();
            check(&mut fonts, &widths, CODE_FAMILY, line, size, wrap);
        }
    }

    /// The count against the shaper: random lines of printable ASCII,
    /// one character in three a space, at sizes up to a character wider
    /// than the row. In the code face, then in Lilex, where one
    /// character in two is a mark the font may join to the next.
    #[test]
    #[ignore]
    fn fuzz_rows() {
        let fonts = std::cell::RefCell::new(FontStore::new());
        fuzz_face(&fonts, CODE_FAMILY, 0);
        if has_lilex(&fonts.borrow()) {
            fuzz_face(&fonts, LILEX, 3);
        }
    }

    fn fuzz_face(fonts: &std::cell::RefCell<FontStore>, face: &'static str, marks: u32) {
        use proptest::prelude::*;
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        let character = prop_oneof![
            1 => Just(' '),
            2 => (0x21u8..=0x7e).prop_map(char::from),
            marks => prop::sample::select(b"-=<>!|:/.+*&#_~?;".to_vec()).prop_map(char::from),
        ];
        proptest!(config, |(
            line in prop::collection::vec(character, 1..120),
            size in prop::sample::select(vec![14.4_f32, 16.94, 20.0, 22.0, 26.4, 32.5, 69.0, 96.0]),
            wrap in 40.0_f32..900.0,
        )| {
            let line: String = line.into_iter().collect();
            let fonts = &mut *fonts.borrow_mut();
            let widths = Widths::of(fonts, face, size).unwrap();
            let line_height = crate::layout::metrics::LINE_HEIGHT * size;
            let shaped = shaped_code_line_height(fonts, face, &line, size, line_height, wrap);
            let counted = widths.height(&line, wrap, line_height);
            prop_assert_eq!(
                counted.to_bits(),
                shaped.to_bits(),
                "{} size {} wrap {}: counted {}, shaped {}, line {:?}",
                face, size, wrap, counted, shaped, line
            );
        });
    }

    #[test]
    fn a_tab_a_control_byte_and_a_letter_outside_ascii_are_not_counted() {
        assert!(!countable("a\tb"));
        assert!(!countable("a\u{1}b"));
        assert!(!countable("caf\u{e9}"));
        assert!(!countable(
            &"x".repeat(crate::style::highlight::LONG_LINE + 1)
        ));
        assert!(countable(&"x".repeat(crate::style::highlight::LONG_LINE)));
    }
}
