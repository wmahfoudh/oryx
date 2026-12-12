//! The face of the missing characters: a font built at start that draws,
//! as one box, each character that no face holds.
//!
//! In this module, a face is a face of the database that the shaper can
//! fall back to. The faces of the platform's forbidden families are left
//! out (`held`): macOS forbids LastResort, which maps each character.
//!
//! For a character its run's font lacks, the shaper tries the fonts of
//! the run's scripts, then a common list, then each face of the system,
//! loading each one it tries and keeping it. A character that no face
//! holds goes through all of them at each shaping: 11 ms a word and 819
//! font files mapped on a machine with 852 faces. This face is at the end
//! of the common list and holds those characters, so the search ends
//! there. A character some face holds is not in it, so the shaper finds
//! what it would find without it.
//!
//! A cluster that joins such a character to characters some face holds
//! (old Korean letters written as a sequence) is not in it whole, and the
//! search still goes through each face.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use cosmic_text::fontdb::{self, Database, FaceInfo, Language, Source, Stretch, Style, Weight};
use cosmic_text::skrifa::raw::tables::cmap::{CmapSubtable, PlatformId};
use cosmic_text::skrifa::raw::{FontRef, TableProvider};
use cosmic_text::{Fallback, PlatformFallback};
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use super::fonts::MISSING_FAMILY;

const POST_SCRIPT_NAME: &str = "OryxMissing";

const LAST: u32 = char::MAX as u32;

/// From here on, no character is drawn from other glyphs and none is a
/// part of another (two tests read each one), so the set is the
/// characters no face holds.
const PLAIN_FROM: u32 = 0x3_0000;

/// harfrust's Thai shaper asks a face with no Thai tables for one of
/// these private-use characters in place of a mark it moves, a mark
/// that follows no consonant among them, or of a consonant whose tail a
/// vowel under it would meet. It asks for the Windows ones first, then
/// the Mac ones (`pua_shape` in `ot_shaper_thai.rs`, in 0.5.2).
const THAI_PUA: [(u32, u32); 2] = [(0xF700, 0xF71A), (0xF884, 0xF89E)];

/// harfrust's table for a Macintosh Roman subtable (`hb/charmap.rs` in
/// 0.5.2): the character that each code from 0x80 up stands for.
#[rustfmt::skip]
const MAC_ROMAN: [u16; 128] = [
    0x00C4, 0x00C5, 0x00C7, 0x00C9, 0x00D1, 0x00D6, 0x00DC, 0x00E1,
    0x00E0, 0x00E2, 0x00E4, 0x00E3, 0x00E5, 0x00E7, 0x00E9, 0x00E8,
    0x00EA, 0x00EB, 0x00ED, 0x00EC, 0x00EE, 0x00EF, 0x00F1, 0x00F3,
    0x00F2, 0x00F4, 0x00F6, 0x00F5, 0x00FA, 0x00F9, 0x00FB, 0x00FC,
    0x2020, 0x00B0, 0x00A2, 0x00A3, 0x00A7, 0x2022, 0x00B6, 0x00DF,
    0x00AE, 0x00A9, 0x2122, 0x00B4, 0x00A8, 0x2260, 0x00C6, 0x00D8,
    0x221E, 0x00B1, 0x2264, 0x2265, 0x00A5, 0x00B5, 0x2202, 0x2211,
    0x220F, 0x03C0, 0x222B, 0x00AA, 0x00BA, 0x03A9, 0x00E6, 0x00F8,
    0x00BF, 0x00A1, 0x00AC, 0x221A, 0x0192, 0x2248, 0x2206, 0x00AB,
    0x00BB, 0x2026, 0x00A0, 0x00C0, 0x00C3, 0x00D5, 0x0152, 0x0153,
    0x2013, 0x2014, 0x201C, 0x201D, 0x2018, 0x2019, 0x00F7, 0x25CA,
    0x00FF, 0x0178, 0x2044, 0x20AC, 0x2039, 0x203A, 0xFB01, 0xFB02,
    0x2021, 0x00B7, 0x201A, 0x201E, 0x2030, 0x00C2, 0x00CA, 0x00C1,
    0x00CB, 0x00C8, 0x00CD, 0x00CE, 0x00CF, 0x00CC, 0x00D3, 0x00D4,
    0xF8FF, 0x00D2, 0x00DA, 0x00DB, 0x00D9, 0x0131, 0x02C6, 0x02DC,
    0x00AF, 0x02D8, 0x02D9, 0x02DA, 0x00B8, 0x02DD, 0x02DB, 0x02C7,
];

fn mark(held: &mut [bool], cp: u32) {
    if let Some(slot) = held.get_mut(cp as usize) {
        *slot = true;
    }
}

/// Marks each character the face maps to a glyph other than 0, in any
/// subtable of its character map. The shaper reads one subtable, so the
/// marks can only hold more than it finds: a character marked by mistake
/// keeps the search of before, and none is turned into a box.
fn mark_face(data: &[u8], index: u32, held: &mut [bool]) {
    let Ok(font) = FontRef::from_index(data, index) else {
        return;
    };
    let Ok(cmap) = font.cmap() else {
        return;
    };
    let offset = cmap.offset_data();
    for record in cmap.encoding_records() {
        let Ok(sub) = record.subtable(offset) else {
            continue;
        };
        // The shaper reads a symbol subtable for U+0000 to U+00FF as
        // U+F000 to U+F0FF, and a Macintosh one through its table.
        let symbol = record.platform_id() == PlatformId::Windows && record.encoding_id() == 0;
        let mac = record.platform_id() == PlatformId::Macintosh && record.encoding_id() == 0;
        let mut put = |cp: u32| {
            if mac && (0x80..0x100).contains(&cp) {
                mark(held, u32::from(MAC_ROMAN[(cp - 0x80) as usize]));
                return;
            }
            mark(held, cp);
            if symbol && (0xF000..=0xF0FF).contains(&cp) {
                mark(held, cp - 0xF000);
            }
        };
        match &sub {
            CmapSubtable::Format0(table) => {
                for (cp, glyph) in table.glyph_id_array().iter().enumerate() {
                    if *glyph != 0 {
                        put(cp as u32);
                    }
                }
            }
            CmapSubtable::Format12(table) => {
                for group in table.groups() {
                    let first = group.start_glyph_id();
                    let start = group.start_char_code();
                    for cp in start..=group.end_char_code().min(LAST) {
                        if first != 0 || cp != start {
                            put(cp);
                        }
                    }
                }
            }
            CmapSubtable::Format13(table) => {
                for group in table.groups() {
                    if group.glyph_id() != 0 {
                        for cp in group.start_char_code()..=group.end_char_code().min(LAST) {
                            put(cp);
                        }
                    }
                }
            }
            other => {
                for (cp, glyph) in other.iter() {
                    if glyph.to_u32() != 0 {
                        put(cp);
                    }
                }
            }
        }
    }
}

/// For each character, whether a face of `db` that the shaper can fall
/// back to holds it. The shaper's walk over each face skips a face whose
/// families hold a `forbidden` name, compared whole
/// (`face_contains_family` in cosmic-text 0.17.2). macOS forbids
/// LastResort, which maps each character. Counted, it would leave the
/// face empty there.
fn held(db: &Database, forbidden: &[&str]) -> Vec<bool> {
    let mut held = vec![false; LAST as usize + 1];
    let ids: Vec<fontdb::ID> = db
        .faces()
        .filter(|face| {
            !face
                .families
                .iter()
                .any(|(name, _)| forbidden.contains(&name.as_str()))
        })
        .map(|face| face.id)
        .collect();
    for id in ids {
        db.with_face_data(id, |data, index| mark_face(data, index, &mut held));
    }
    held
}

/// A character the shaper can draw from glyphs that are not its own: a
/// canonical decomposition, a space (drawn as the font's space), U+2011
/// (drawn as the hyphen), a mirrored character in a right-to-left run
/// (the categories of the mirrored characters, and U+2BFE). Such a
/// character stays out of the face, so the search finds what it would
/// find without it.
fn drawn_otherwise(c: char) -> bool {
    if c == '\u{2011}' || c == '\u{2BFE}' {
        return true;
    }
    if matches!(
        c.general_category(),
        GeneralCategory::SpaceSeparator
            | GeneralCategory::OpenPunctuation
            | GeneralCategory::ClosePunctuation
            | GeneralCategory::InitialPunctuation
            | GeneralCategory::FinalPunctuation
            | GeneralCategory::MathSymbol
    ) {
        return true;
    }
    let mut parts = 0;
    let mut itself = true;
    unicode_normalization::char::decompose_canonical(c, |part| {
        parts += 1;
        itself &= part == c;
    });
    !(parts == 1 && itself)
}

/// For each character under `PLAIN_FROM`, whether it stays out of the
/// face: the shaper draws it from other glyphs, it is a part of a
/// character some face holds, or the shaper asks for it in place of a
/// Thai character. Held by the face, such a character would end the search
/// before a font that draws what the text holds: the shaper asks a face
/// that lacks a character for its parts, so a face that held the jamo
/// would draw a Korean syllable as two or three boxes, before the Korean
/// font. A part of a character no face holds stays in.
fn kept_out(held: &[bool]) -> Vec<bool> {
    let mut out = vec![false; PLAIN_FROM as usize];
    for cp in 0..PLAIN_FROM {
        let Some(c) = char::from_u32(cp) else {
            continue;
        };
        if drawn_otherwise(c) {
            out[cp as usize] = true;
        }
        if !held[cp as usize] {
            continue;
        }
        // The parts between a character and its last parts are
        // decompositions themselves, so these are the parts that remain.
        unicode_normalization::char::decompose_canonical(c, |part| {
            if part != c {
                if let Some(slot) = out.get_mut(part as usize) {
                    *slot = true;
                }
            }
        });
    }
    // Held by no font, they would be held by the face, which would draw
    // the mark as a box before the search reaches the Thai font.
    for (first, last) in THAI_PUA {
        out[first as usize..=last as usize].fill(true);
    }
    out
}

/// The ranges of the characters that no face holds, that the shaper
/// draws from no other glyph, and that are no part of a character some
/// face holds.
fn ranges(held: &[bool]) -> Vec<(u32, u32)> {
    let kept_out = kept_out(held);
    let mut out: Vec<(u32, u32)> = Vec::new();
    for cp in 0..=LAST {
        if held[cp as usize] {
            continue;
        }
        if char::from_u32(cp).is_none() {
            continue;
        }
        if kept_out.get(cp as usize) == Some(&true) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.1 + 1 == cp => last.1 = cp,
            _ => out.push((cp, cp)),
        }
    }
    out
}

struct Bytes(Vec<u8>);

impl Bytes {
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    fn i16(&mut self, v: i16) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    fn raw(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
}

// The box and the metrics of DejaVu Sans's .notdef, so that a box in a
// DejaVu Sans run has the width and the height of the one it replaces.
const UNITS: u16 = 2048;
const ADVANCE: u16 = 1229;
const BOX: [[(i16, i16); 4]; 2] = [
    [(102, -362), (102, 1444), (1126, 1444), (1126, -362)],
    [(217, -248), (1012, -248), (1012, 1329), (217, 1329)],
];
const X_MIN: i16 = 102;
const Y_MIN: i16 = -362;
const X_MAX: i16 = 1126;
const Y_MAX: i16 = 1444;
const ASCENT: i16 = 1901;
const DESCENT: i16 = -483;

/// The box as a TrueType glyph: two contours of four points on the
/// curve, no instructions.
fn glyph() -> Vec<u8> {
    let mut out = Bytes(Vec::new());
    out.i16(2).i16(X_MIN).i16(Y_MIN).i16(X_MAX).i16(Y_MAX);
    out.u16(3).u16(7).u16(0);
    out.raw(&[1; 8]);
    let points: Vec<(i16, i16)> = BOX.iter().flatten().copied().collect();
    let mut last = 0i16;
    for point in &points {
        out.i16(point.0 - last);
        last = point.0;
    }
    last = 0;
    for point in &points {
        out.i16(point.1 - last);
        last = point.1;
    }
    while !out.0.len().is_multiple_of(4) {
        out.0.push(0);
    }
    out.0
}

fn name_table() -> Vec<u8> {
    let names: [(u16, &str); 4] = [
        (1, MISSING_FAMILY),
        (2, "Regular"),
        (4, MISSING_FAMILY),
        (6, POST_SCRIPT_NAME),
    ];
    let mut strings = Vec::new();
    let mut out = Bytes(Vec::new());
    out.u16(0)
        .u16(names.len() as u16)
        .u16(6 + 12 * names.len() as u16);
    for (id, text) in names {
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        out.u16(3).u16(1).u16(0x409).u16(id);
        out.u16(utf16.len() as u16).u16(strings.len() as u16);
        strings.extend_from_slice(&utf16);
    }
    out.raw(&strings);
    out.0
}

/// One subtable for full Unicode (3, 10), of format 13: each range of
/// characters goes to one glyph, the box.
fn cmap_table(ranges: &[(u32, u32)]) -> Vec<u8> {
    let mut out = Bytes(Vec::new());
    out.u16(0).u16(1).u16(3).u16(10).u32(12);
    out.u16(13).u16(0).u32(16 + 12 * ranges.len() as u32).u32(0);
    out.u32(ranges.len() as u32);
    for (first, last) in ranges {
        out.u32(*first).u32(*last).u32(1);
    }
    out.0
}

fn checksum(table: &[u8]) -> u32 {
    table.chunks(4).fold(0u32, |sum, chunk| {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

/// A TrueType font of two glyphs, the box twice (glyph 0 and glyph 1),
/// whose character map sends each of `ranges` to glyph 1.
fn font(ranges: &[(u32, u32)]) -> Vec<u8> {
    let glyph = glyph();
    let mut head = Bytes(Vec::new());
    head.u32(0x0001_0000)
        .u32(0x0001_0000)
        .u32(0)
        .u32(0x5F0F_3CF5);
    head.u16(0x0009).u16(UNITS).u32(0).u32(0).u32(0).u32(0);
    head.i16(X_MIN).i16(Y_MIN).i16(X_MAX).i16(Y_MAX);
    head.u16(0).u16(8).i16(2).i16(0).i16(0);
    let mut hhea = Bytes(Vec::new());
    hhea.u32(0x0001_0000)
        .i16(ASCENT)
        .i16(DESCENT)
        .i16(0)
        .u16(ADVANCE);
    hhea.i16(X_MIN).i16(ADVANCE as i16 - X_MAX).i16(X_MAX);
    hhea.i16(1)
        .i16(0)
        .i16(0)
        .i16(0)
        .i16(0)
        .i16(0)
        .i16(0)
        .i16(0)
        .u16(2);
    let mut maxp = Bytes(Vec::new());
    maxp.u32(0x0001_0000)
        .u16(2)
        .u16(8)
        .u16(2)
        .u16(0)
        .u16(0)
        .u16(2);
    for _ in 0..8 {
        maxp.u16(0);
    }
    let mut hmtx = Bytes(Vec::new());
    hmtx.u16(ADVANCE).i16(X_MIN).u16(ADVANCE).i16(X_MIN);
    let half = (glyph.len() / 2) as u16;
    let mut loca = Bytes(Vec::new());
    loca.u16(0).u16(half).u16(2 * half);
    let mut glyf = Bytes(Vec::new());
    glyf.raw(&glyph).raw(&glyph);
    let mut os2 = Bytes(Vec::new());
    os2.u16(4).i16(ADVANCE as i16).u16(400).u16(5).u16(0);
    for value in [1331i16, 1433, 0, 286, 1331, 1433, 0, 983, 102, 530, 0] {
        os2.i16(value);
    }
    os2.raw(&[0; 10])
        .u32(0)
        .u32(0)
        .u32(0)
        .u32(0)
        .raw(b"ORYX")
        .u16(0x0040);
    let first = ranges.first().map_or(0xFFFF, |r| r.0.min(0xFFFF)) as u16;
    let last = ranges.last().map_or(0xFFFF, |r| r.1.min(0xFFFF)) as u16;
    os2.u16(first).u16(last).i16(1556).i16(-492).i16(410);
    os2.u16(ASCENT as u16).u16(-DESCENT as u16);
    os2.u32(0).u32(0).i16(1120).i16(1493).u16(0).u16(0).u16(0);
    let mut post = Bytes(Vec::new());
    post.u32(0x0003_0000).u32(0).i16(-130).i16(90);
    post.u32(0).u32(0).u32(0).u32(0).u32(0);

    // Sorted by tag, as the table directory must be.
    let tables: [([u8; 4], Vec<u8>); 10] = [
        (*b"OS/2", os2.0),
        (*b"cmap", cmap_table(ranges)),
        (*b"glyf", glyf.0),
        (*b"head", head.0),
        (*b"hhea", hhea.0),
        (*b"hmtx", hmtx.0),
        (*b"loca", loca.0),
        (*b"maxp", maxp.0),
        (*b"name", name_table()),
        (*b"post", post.0),
    ];
    let count = tables.len() as u16;
    let selector = 15 - count.leading_zeros() as u16;
    let range = 16 << selector;
    let mut out = Bytes(Vec::new());
    out.u32(0x0001_0000)
        .u16(count)
        .u16(range)
        .u16(selector)
        .u16(count * 16 - range);
    let start = 12 + 16 * tables.len();
    let mut body: Vec<u8> = Vec::new();
    let mut head_at = 0;
    for (tag, data) in &tables {
        let at = start + body.len();
        if tag == b"head" {
            head_at = at;
        }
        out.raw(tag)
            .u32(checksum(data))
            .u32(at as u32)
            .u32(data.len() as u32);
        body.extend_from_slice(data);
        while !body.len().is_multiple_of(4) {
            body.push(0);
        }
    }
    out.raw(&body);
    let adjust = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out.0));
    out.0[head_at + 8..head_at + 12].copy_from_slice(&adjust.to_be_bytes());
    out.0
}

/// The font for the faces of `db`, leaving out the `forbidden`
/// families.
fn build(db: &Database, forbidden: &[&str]) -> Vec<u8> {
    guarded(|| font(&ranges(&held(db, forbidden))))
}

/// A panic while the maps are read gives a font that holds nothing,
/// which leaves the search as it was.
fn guarded(make: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(make)).unwrap_or_else(|_| font(&[]))
}

/// The bytes of the font, set once by the thread that builds them. The
/// shaper reads a face's bytes when it first loads the face, and waits
/// here until they are set: a line shaped before the thread ends gets
/// the glyphs of a line shaped after it, in each store.
struct Late(OnceLock<Vec<u8>>);

impl AsRef<[u8]> for Late {
    fn as_ref(&self) -> &[u8] {
        self.0.wait()
    }
}

static LATE: OnceLock<Arc<Late>> = OnceLock::new();

/// The process's font of the missing characters. The first call starts
/// its build on a thread of its own, from `db`: each store of a process
/// loads the same faces of the system.
fn late(db: &Database) -> Arc<Late> {
    Arc::clone(LATE.get_or_init(|| {
        let late = Arc::new(Late(OnceLock::new()));
        let target = Arc::clone(&late);
        let copy = db.clone();
        let started = std::thread::Builder::new()
            .name("oryx-missing-font".to_string())
            .spawn(move || {
                let lists = FallbackLists::new();
                let _ = target.0.set(build(&copy, lists.forbidden_fallback()));
            });
        if started.is_err() {
            let lists = FallbackLists::new();
            let _ = late.0.set(build(db, lists.forbidden_fallback()));
        }
        late
    }))
}

/// Adds the face of the missing characters to `db`, once for each weight
/// a run can ask: the shaper's lists take a face of the exact weight
/// asked only, and a run asks a weight some face has, or 400 or 700.
pub(crate) fn add_faces(db: &mut Database) {
    let data: Arc<dyn AsRef<[u8]> + Send + Sync> = late(db);
    let mut weights: BTreeSet<u16> = db.faces().map(|face| face.weight.0).collect();
    weights.extend((1..=9).map(|step| step * 100));
    for weight in weights {
        db.push_face_info(FaceInfo {
            id: fontdb::ID::dummy(),
            source: Source::Binary(Arc::clone(&data)),
            index: 0,
            families: vec![(MISSING_FAMILY.to_string(), Language::English_UnitedStates)],
            post_script_name: POST_SCRIPT_NAME.to_string(),
            style: Style::Normal,
            weight: Weight(weight),
            stretch: Stretch::Normal,
            monospaced: false,
        });
    }
}

/// The platform's fallback lists, with the face of the missing
/// characters at the end of the common list: the shaper reaches it where
/// it would start on each face of the system.
pub(crate) struct FallbackLists {
    platform: PlatformFallback,
    common: Vec<&'static str>,
}

impl FallbackLists {
    pub(crate) fn new() -> FallbackLists {
        let platform = PlatformFallback;
        let mut common = platform.common_fallback().to_vec();
        common.push(MISSING_FAMILY);
        FallbackLists { platform, common }
    }
}

impl Fallback for FallbackLists {
    fn common_fallback(&self) -> &[&'static str] {
        &self.common
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        self.platform.forbidden_fallback()
    }

    fn script_fallback(&self, script: unicode_script::Script, locale: &str) -> &[&'static str] {
        self.platform.script_fallback(script, locale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::fonts::{EMBEDDED, MATH_FONT};

    fn contains(ranges: &[(u32, u32)], c: char) -> bool {
        ranges.iter().any(|r| (r.0..=r.1).contains(&(c as u32)))
    }

    #[test]
    fn the_font_reads_as_a_font() {
        let bytes = font(&[(0x378, 0x379), (0x2_0000, 0x2_A6DF)]);
        let face = ttf_parser::Face::parse(&bytes, 0).expect("ttf-parser reads it");
        assert_eq!(face.number_of_glyphs(), 2);
        assert_eq!(face.units_per_em(), 2048);
        assert_eq!(face.glyph_index('\u{378}'), Some(ttf_parser::GlyphId(1)));
        assert_eq!(face.glyph_index('\u{2_0001}'), Some(ttf_parser::GlyphId(1)));
        assert_eq!(face.glyph_index('A'), None);
        let read = FontRef::new(&bytes).expect("read-fonts reads it");
        let cmap = read.cmap().expect("a character map");
        assert_eq!(cmap.map_codepoint(0x2_A6DFu32).map(|g| g.to_u32()), Some(1));
        assert_eq!(cmap.map_codepoint(0x2_A6E0u32), None);
        let mut db = Database::new();
        db.load_font_data(bytes);
        let info = db.faces().next().expect("fontdb reads it");
        assert_eq!(info.families[0].0, MISSING_FAMILY);
        assert_eq!(info.post_script_name, POST_SCRIPT_NAME);
        assert_eq!(info.weight, Weight::NORMAL);
    }

    #[test]
    fn a_font_of_no_character_maps_nothing() {
        let bytes = font(&[]);
        let face = ttf_parser::Face::parse(&bytes, 0).expect("ttf-parser reads it");
        assert_eq!(face.glyph_index('\u{378}'), None);
        assert_eq!(face.glyph_index('A'), None);
    }

    /// The box has the width, the place and the vertical metrics of the
    /// one DejaVu Sans draws, so the text of a DejaVu Sans run stays where
    /// it was.
    #[test]
    fn the_box_is_the_one_of_dejavu_sans() {
        let ours = font(&[(0x378, 0x378)]);
        let ours = ttf_parser::Face::parse(&ours, 0).unwrap();
        let dejavu = include_bytes!("../../assets/fonts/DejaVuSans.ttf");
        let dejavu = ttf_parser::Face::parse(dejavu, 0).unwrap();
        let (box_, notdef) = (ttf_parser::GlyphId(1), ttf_parser::GlyphId(0));
        assert_eq!(ours.units_per_em(), dejavu.units_per_em());
        assert_eq!(
            ours.glyph_hor_advance(box_),
            dejavu.glyph_hor_advance(notdef)
        );
        assert_eq!(
            ours.glyph_bounding_box(box_),
            dejavu.glyph_bounding_box(notdef)
        );
        assert_eq!(ours.ascender(), dejavu.ascender());
        assert_eq!(ours.descender(), dejavu.descender());
        assert_eq!(ours.line_gap(), dejavu.line_gap());
    }

    /// Each character the shaper reads in an embedded face is held: the
    /// marks read every subtable, the shaper the best one.
    #[test]
    fn held_holds_what_the_shaper_reads_in_the_embedded_faces() {
        use cosmic_text::skrifa::MetadataProvider;
        for bytes in EMBEDDED.iter().copied().chain([MATH_FONT]) {
            let mut held = vec![false; LAST as usize + 1];
            mark_face(bytes, 0, &mut held);
            let font = cosmic_text::skrifa::FontRef::new(bytes).unwrap();
            let mut read = 0;
            for (cp, glyph) in font.charmap().mappings() {
                if glyph.to_u32() != 0 {
                    read += 1;
                    assert!(held[cp as usize], "U+{cp:04X}");
                }
            }
            assert!(read > 200, "the face maps characters");
            assert!(!held[0x378], "no face maps an unassigned character");
        }
    }

    #[test]
    fn what_the_shaper_draws_from_other_glyphs_stays_out() {
        for c in [
            '\u{e9}',
            '\u{AC00}',
            '\u{F900}',
            '\u{2F800}',
            ' ',
            '\u{3000}',
            '\u{2011}',
            '(',
            '\u{2211}',
            '\u{2BFE}',
            '\u{AB}',
        ] {
            assert!(drawn_otherwise(c), "U+{:04X}", c as u32);
        }
        for c in [
            'a',
            '\u{378}',
            '\u{1161}',
            '\u{1119}',
            '\u{20000}',
            '\u{E000}',
            '\u{302E}',
        ] {
            assert!(!drawn_otherwise(c), "U+{:04X}", c as u32);
        }
    }

    /// The set reads no character from U+30000 on: none of them is drawn
    /// from other glyphs.
    #[test]
    fn no_character_from_the_plain_range_is_drawn_otherwise() {
        for cp in PLAIN_FROM..=LAST {
            if let Some(c) = char::from_u32(cp) {
                assert!(!drawn_otherwise(c), "U+{cp:04X}");
            }
        }
    }

    /// `kept_out` reads the characters under U+30000: no part of a
    /// decomposition is at or past it.
    #[test]
    fn no_part_of_a_decomposition_is_in_the_plain_range() {
        for cp in 0..=LAST {
            if let Some(c) = char::from_u32(cp) {
                unicode_normalization::char::decompose_canonical(c, |part| {
                    if part != c {
                        assert!(
                            (part as u32) < PLAIN_FROM,
                            "U+{cp:04X} has U+{:04X}",
                            part as u32
                        );
                    }
                });
            }
        }
    }

    #[test]
    fn the_ranges_leave_out_what_a_face_holds_what_is_drawn_otherwise_and_the_parts() {
        let mut held = vec![false; LAST as usize + 1];
        for slot in &mut held[0x41..=0x5A] {
            *slot = true;
        }
        // A syllable, a split Khmer vowel and a compatibility ideograph
        // that some face holds.
        for cp in [0xAC01, 0x17BE, 0x2F803] {
            held[cp] = true;
        }
        let out = ranges(&held);
        for c in ['A', 'Z', ' ', '(', '\u{e9}', '\u{AC00}'] {
            assert!(!contains(&out, c), "U+{:04X}", c as u32);
        }
        // U+17C1 is in, although a face holds a Khmer vowel that harfrust
        // can split into U+17C1 and the vowel. harfrust splits the vowel
        // only in a face that holds it, and this face never holds a
        // character some face holds.
        for c in [
            'a',
            '[',
            '\u{378}',
            '\u{1113}',
            '\u{1162}',
            '\u{17C1}',
            '\u{F6FF}',
            '\u{F71B}',
            '\u{20000}',
            '\u{10FFFF}',
        ] {
            let expected = c != '[';
            assert_eq!(contains(&out, c), expected, "U+{:04X}", c as u32);
        }
        // The parts of what the faces hold: the jamo of the syllable and
        // the Han character of the compatibility ideograph.
        for c in ['\u{1100}', '\u{1161}', '\u{11A8}', '\u{20122}'] {
            assert!(!contains(&out, c), "U+{:04X}", c as u32);
        }
        // The private-use characters of harfrust's Thai tables.
        for c in ['\u{F700}', '\u{F718}', '\u{F71A}', '\u{F884}', '\u{F89E}'] {
            assert!(!contains(&out, c), "U+{:04X}", c as u32);
        }
        assert!(!out
            .iter()
            .any(|r| (0xD800..=0xDFFF).contains(&r.0) || (0xD800..=0xDFFF).contains(&r.1)));
        for pair in out.windows(2) {
            assert!(pair[0].1 + 1 < pair[1].0, "sorted, apart and merged");
        }
    }

    fn face_info(data: Vec<u8>, family: &str, post_script_name: &str) -> FaceInfo {
        FaceInfo {
            id: fontdb::ID::dummy(),
            source: Source::Binary(Arc::new(data)),
            index: 0,
            families: vec![(family.to_string(), Language::English_UnitedStates)],
            post_script_name: post_script_name.to_string(),
            style: Style::Normal,
            weight: Weight::NORMAL,
            stretch: Stretch::Normal,
            monospaced: false,
        }
    }

    /// The family cosmic-text's lists of macOS forbid (`fallback/macos.rs`
    /// in 0.17.2).
    const LAST_RESORT: &str = ".LastResort";

    /// A stand-in for macOS's LastResort: a face that maps each character
    /// but the surrogates.
    fn last_resort() -> FaceInfo {
        face_info(
            font(&[(0, 0xD7FF), (0xE000, LAST)]),
            LAST_RESORT,
            "LastResort",
        )
    }

    /// Oryx's lists with the forbidden list of macOS.
    struct MacLists(FallbackLists);

    impl Fallback for MacLists {
        fn common_fallback(&self) -> &[&'static str] {
            self.0.common_fallback()
        }

        fn forbidden_fallback(&self) -> &[&'static str] {
            &[LAST_RESORT]
        }

        fn script_fallback(&self, script: unicode_script::Script, locale: &str) -> &[&'static str] {
            self.0.script_fallback(script, locale)
        }
    }

    fn dejavu_and_outside(ranges: &[(u32, u32)]) -> (Database, fontdb::ID) {
        let mut db = Database::new();
        db.load_font_data(include_bytes!("../../assets/fonts/DejaVuSans.ttf").to_vec());
        let outside = db.push_face_info(face_info(font(ranges), "Test Outside", "TestOutside"));
        (db, outside)
    }

    /// Adds the face of the missing characters built from `db` and the
    /// forbidden list of `lists`, and returns the shaper with its id.
    fn system_of(
        mut db: Database,
        lists: impl Fallback + 'static,
    ) -> (cosmic_text::FontSystem, fontdb::ID) {
        let missing = build(&db, lists.forbidden_fallback());
        let id = db.push_face_info(face_info(missing, MISSING_FAMILY, POST_SCRIPT_NAME));
        let system = cosmic_text::FontSystem::new_with_locale_and_db_and_fallback(
            "en-US".to_string(),
            db,
            lists,
        );
        (system, id)
    }

    /// The font and the glyph of each glyph of each text, shaped in a run
    /// of DejaVu Sans.
    fn shape_each(
        system: &mut cosmic_text::FontSystem,
        texts: &[&str],
    ) -> Vec<Vec<(fontdb::ID, u16)>> {
        use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping};
        texts
            .iter()
            .map(|text| {
                let mut buffer = Buffer::new(system, Metrics::new(16.0, 20.0));
                buffer.set_size(system, None, None);
                let attrs = Attrs::new().family(Family::Name("DejaVu Sans"));
                buffer.set_text(system, text, &attrs, Shaping::Advanced, None);
                buffer
                    .layout_runs()
                    .flat_map(|run| {
                        run.glyphs
                            .iter()
                            .map(|g| (g.font_id, g.glyph_id))
                            .collect::<Vec<_>>()
                    })
                    .collect()
            })
            .collect()
    }

    /// Shapes each text in a run of DejaVu Sans, in a database of DejaVu
    /// Sans, a face outside the shaper's lists that holds `ranges`, and the
    /// face of the missing characters built from both. Returns the outside
    /// face's id and the glyphs of each text.
    fn shaped_beside(
        ranges: &[(u32, u32)],
        texts: &[&str],
    ) -> (fontdb::ID, Vec<Vec<(fontdb::ID, u16)>>) {
        let (db, outside) = dejavu_and_outside(ranges);
        let (mut system, _) = system_of(db, FallbackLists::new());
        (outside, shape_each(&mut system, texts))
    }

    #[test]
    fn held_reads_no_face_of_a_forbidden_family() {
        let mut db = Database::new();
        db.load_font_data(include_bytes!("../../assets/fonts/DejaVuSans.ttf").to_vec());
        db.push_face_info(last_resort());
        let read = held(&db, &[LAST_RESORT]);
        assert!(read['A' as usize]);
        assert!(!read[0x378]);
        assert!(!read[LAST as usize]);
        assert!(held(&db, &[])[0x378]);
        // The name is compared whole and with its case, as the shaper
        // compares it.
        assert!(held(&db, &["LastResort"])[0x378]);
        assert!(held(&db, &[".lastresort"])[0x378]);
        // Each family of a face is compared, not the first alone.
        let mut second = Database::new();
        let mut face = last_resort();
        face.families.insert(
            0,
            ("Last Resort".to_string(), Language::English_UnitedStates),
        );
        second.push_face_info(face);
        assert!(!held(&second, &[LAST_RESORT])[0x378]);
    }

    /// macOS forbids its LastResort, which maps each character, so the
    /// shaper never falls back to it. The face of the missing characters
    /// holds what no other face holds: if it counted LastResort, it would
    /// hold nothing, and a character no face holds would make the shaper
    /// try each face.
    #[test]
    fn a_face_the_shaper_never_falls_back_to_leaves_the_face_its_characters() {
        let texts = ["\u{378}", "\u{AC00}", "A"];
        let (mut db, outside) = dejavu_and_outside(&[(0xAC00, 0xAC00)]);
        let stand_in = db.push_face_info(last_resort());
        let (mut system, missing) = system_of(db, MacLists(FallbackLists::new()));
        let glyphs = shape_each(&mut system, &texts);
        assert_eq!(glyphs[0], vec![(missing, 1)]);
        assert_eq!(glyphs[1], vec![(outside, 1)]);
        assert_eq!(glyphs[2].len(), 1);
        assert!(![missing, outside, stand_in].contains(&glyphs[2][0].0));
        assert_ne!(glyphs[2][0].1, 0);
    }

    /// A Korean font outside the shaper's lists that holds a syllable and
    /// not its jamo draws the syllable, written whole or as jamo. If the
    /// face of the missing characters held the jamo, the shaper would
    /// break the syllable into them and draw two boxes.
    #[test]
    fn a_syllable_is_drawn_by_the_face_that_holds_it_and_not_as_jamo() {
        let texts = ["\u{AC00}", "\u{1100}\u{1161}"];
        let (korean, glyphs) = shaped_beside(&[(0xAC00, 0xAC00)], &texts);
        for (text, glyphs) in texts.iter().zip(glyphs) {
            assert_eq!(glyphs, vec![(korean, 1)], "{text:?}");
        }
    }

    /// A Thai font outside the shaper's lists draws a below vowel written
    /// alone. If the face of the missing characters held the private-use
    /// characters of harfrust's Thai tables, the shaper would put one in
    /// place of the vowel and draw it as a box.
    #[test]
    fn a_thai_vowel_alone_is_drawn_by_the_face_that_holds_it() {
        let texts = ["\u{E38}", "\u{E39}"];
        let (thai, glyphs) = shaped_beside(&[(0xE38, 0xE39)], &texts);
        for (text, glyphs) in texts.iter().zip(glyphs) {
            assert_eq!(glyphs, vec![(thai, 1)], "{text:?}");
        }
    }

    #[test]
    fn a_panic_while_the_maps_are_read_gives_a_font_of_nothing() {
        let bytes = guarded(|| panic!("a face that cannot be read"));
        assert_eq!(bytes, font(&[]));
    }

    /// A reader of the bytes waits for the thread that sets them.
    #[test]
    fn a_reader_waits_for_the_bytes() {
        let late = Arc::new(Late(OnceLock::new()));
        let target = Arc::clone(&late);
        let writer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let _ = target.0.set(vec![7, 8, 9]);
        });
        assert_eq!(late.as_ref().as_ref(), &[7, 8, 9]);
        writer.join().unwrap();
    }

    #[test]
    fn the_face_is_the_last_of_the_common_list() {
        let lists = FallbackLists::new();
        let common = lists.common_fallback();
        assert_eq!(common.last(), Some(&MISSING_FAMILY));
        assert_eq!(
            &common[..common.len() - 1],
            PlatformFallback.common_fallback()
        );
    }
}
