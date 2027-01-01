//! Pages to PDF bytes. Rectangles become paths, runs become glyphs of a
//! subsetted CID font positioned where the layout put them, and every
//! sheet is filled with the theme background before anything else.

pub mod diagram;

use std::borrow::Cow;
use std::collections::HashMap;

use cosmic_text::fontdb::ID as FaceId;
use cosmic_text::{CacheKey, CacheKeyFlags, SwashContent, Weight};
use pdf_writer::types::{
    ActionType, AnnotationType, CidFontType, FontFlags, SystemInfo, UnicodeCmap,
};
use pdf_writer::{Chunk, Content, Filter, Finish, Name, Rect, Ref, Str, TextStr};
use subsetter::{GlyphRemapper, Tag};

use crate::doc::images::MediaCache;
use crate::doc::model::{BlockKind, Document};
use crate::export::paginate::Page;
use crate::export::{ExportSettings, PageGeometry};
use crate::layout::pool::{shape_text_data, SegmentData, TextJob};
use crate::layout::{length_f32, relative_y, DecoRect, DocY, LayoutDoc, Placed, TextRun};
use crate::style::fonts::{FontStore, Reading};
use crate::style::theme::{Rgba, Theme};

/// Glyph space is a thousandth of the text size, in PDF as in OpenType.
const GLYPH_UNITS: f32 = 1000.0;

/// Resolution ceiling for an embedded image. A source finer than this at
/// its placed size is downsampled, which keeps a photograph from carrying
/// detail no print can show and no screen will zoom to.
const MAX_DPI: f32 = 300.0;

/// Points per inch, which is what makes a point a point.
const POINTS_PER_INCH: f32 = 72.0;

/// Bézier circle constant: the handle length that turns a quarter turn
/// into a circular arc.
const KAPPA: f32 = 0.5523;

struct Alloc(i32);

impl Alloc {
    fn next(&mut self) -> Ref {
        self.0 += 1;
        Ref::new(self.0)
    }
}

/// Where finished objects go: the `.part` file of a streamed export, or
/// memory for a one-shot build. Objects flush the moment they complete,
/// each recording its byte offset for the cross-reference table, so no
/// whole-document buffer ever exists on the file path.
struct Sink {
    out: SinkOut,
    /// (object number, byte offset), in flush order.
    offsets: Vec<(i32, u64)>,
    position: u64,
    error: Option<String>,
}

enum SinkOut {
    Memory(Vec<u8>),
    File(std::io::BufWriter<std::fs::File>),
}

/// The header every PDF opens with: the version line and a binary
/// comment so transports treat the file as binary.
const HEADER: &[u8] = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n";

impl Sink {
    fn memory() -> Sink {
        let mut sink = Sink {
            out: SinkOut::Memory(Vec::new()),
            offsets: Vec::new(),
            position: 0,
            error: None,
        };
        sink.write(HEADER);
        sink
    }

    fn file(path: &std::path::Path) -> std::io::Result<Sink> {
        let file = std::fs::File::create(path)?;
        let mut sink = Sink {
            out: SinkOut::File(std::io::BufWriter::new(file)),
            offsets: Vec::new(),
            position: 0,
            error: None,
        };
        sink.write(HEADER);
        Ok(sink)
    }

    fn write(&mut self, bytes: &[u8]) {
        if self.error.is_some() {
            return;
        }
        match &mut self.out {
            SinkOut::Memory(buffer) => buffer.extend_from_slice(bytes),
            SinkOut::File(file) => {
                if let Err(error) = std::io::Write::write_all(file, bytes) {
                    self.error = Some(error.to_string());
                    return;
                }
            }
        }
        self.position += bytes.len() as u64;
    }

    /// Flushes a chunk holding exactly one object under `id`.
    fn object(&mut self, id: Ref, chunk: &Chunk) {
        self.offsets.push((id.get(), self.position));
        self.write(chunk.as_bytes());
    }

    /// The cross-reference table, the trailer and the end marker. The
    /// allocator hands out consecutive numbers and every one is flushed,
    /// so the table is one contiguous section.
    fn close(&mut self, size: i32, catalog: Ref, info: Ref) -> Result<(), String> {
        self.offsets.sort_unstable();
        debug_assert!(
            self.offsets.iter().map(|(id, _)| *id).eq(1..=size),
            "every allocated object flushed exactly once"
        );
        let start = self.position;
        let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", size + 1);
        for (_, offset) in &self.offsets {
            table.push_str(&format!("{offset:010} 00000 n \n"));
        }
        table.push_str(&format!(
            "trailer\n<< /Size {} /Root {} 0 R /Info {} 0 R >>\nstartxref\n{start}\n%%EOF",
            size + 1,
            catalog.get(),
            info.get()
        ));
        self.write(table.as_bytes());
        if let SinkOut::File(file) = &mut self.out {
            if let Err(error) = std::io::Write::flush(file) {
                self.error = Some(error.to_string());
            }
        }
        match self.error.take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn into_bytes(self) -> Option<Vec<u8>> {
        match self.out {
            SinkOut::Memory(buffer) => Some(buffer),
            SinkOut::File(_) => None,
        }
    }
}

/// The axis a variable font changes its weight along.
const WEIGHT: ttf_parser::Tag = ttf_parser::Tag::from_bytes(b"wght");

/// A font of the PDF: a face, and for a face with a weight axis the
/// weight its glyphs are drawn at, held inside the axis. The shaper
/// sets a variable face at the weight the text asks, so two weights of
/// one file are two fonts, each cut from the file at its weight. A
/// face with no weight axis is one font whatever the text asks.
///
/// `mirror` is the second font of a face, the font of its mirrored
/// characters. In right-to-left text the shaper draws a bracket with
/// the glyph of its mirror, and a code says one text. In this font the
/// code of that glyph says the bracket typed. In the first font it
/// says the bracket the glyph is drawn for in left-to-right text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Embedded {
    face: FaceId,
    weight: Option<u16>,
    mirror: bool,
}

/// A font the export needs, the glyphs it must carry, what they say and
/// how wide they are. The widths are the face's own advances, and
/// `show` steps the pen wherever the shaper put a glyph elsewhere.
/// `text` and `widths` are by code: `GlyphRemapper` numbers the codes
/// 0, 1, 2 in the order of their first use.
struct FaceUse {
    remapper: GlyphRemapper,
    /// What each code says. A later use can fill a None. An empty text
    /// is a code that says nothing, and stays so.
    text: Vec<Option<String>>,
    /// The width the font records for each code, None before its use.
    widths: Vec<Option<f32>>,
    id: Ref,
    index: usize,
}

impl FaceUse {
    /// The place of `cid` in `text` and `widths`, made at its first use.
    fn slot(&mut self, cid: u16) -> usize {
        let at = usize::from(cid);
        if self.text.len() <= at {
            self.text.resize(at + 1, None);
            self.widths.resize(at + 1, None);
        }
        at
    }

    /// What the code `cid` says, None if it says nothing yet.
    fn said(&self, cid: u16) -> Option<&str> {
        self.text.get(usize::from(cid))?.as_deref()
    }

    /// The width the font records for `cid`, None before its use.
    fn width(&self, cid: u16) -> Option<f32> {
        self.widths.get(usize::from(cid)).copied().flatten()
    }
}

/// One glyph to write: its code in the subset of its font, where it
/// sits, and how far the reader's pen moves after it, which is the
/// width the font records for the code, not the width of this use.
/// `mirror` is true for a glyph of the font of the face's mirrored
/// characters.
struct Shown {
    cid: u16,
    x: f32,
    width: f32,
    mirror: bool,
}

/// The glyphs of a segment to write, the fonts they are of, and the
/// groups among them that are written with their actual text: the
/// glyphs of the group and its characters. `fonts` has the first font
/// of the face, then the font of its mirrored characters, each with
/// its number among the fonts of the PDF. A font no glyph of the
/// segment is of is None.
struct Written {
    fonts: [Option<(Embedded, usize)>; 2],
    glyphs: Vec<Shown>,
    spans: Vec<(std::ops::Range<usize>, String)>,
}

impl Written {
    /// Adds the fonts of the glyphs to `used`, the fonts of a page.
    fn note(&self, used: &mut Vec<Embedded>) {
        for (font, _) in self.fonts.iter().flatten() {
            if !used.contains(font) {
                used.push(*font);
            }
        }
    }
}

/// One shaped glyph: what to draw, where it sits, how far it advances,
/// the byte range of its text inside the run's, and whether it is of a
/// right-to-left run.
struct Glyph {
    id: u16,
    x: f32,
    width: f32,
    start: usize,
    end: usize,
    rtl: bool,
}

/// One run of glyphs from a single face, ready to be shown. `weight`
/// is the weight the text asked of the shaper.
struct Segment {
    face: FaceId,
    weight: u16,
    glyphs: Vec<Glyph>,
    size: f32,
    color: Rgba,
    x: f32,
    baseline: DocY,
}

/// Everything an export needs that does not change from page to page.
pub struct Job<'a> {
    pub doc: &'a Document,
    pub layout: &'a LayoutDoc,
    pub theme: &'a Theme,
    pub geometry: &'a PageGeometry,
    pub settings: &'a ExportSettings,
    pub title: &'a str,
    /// A book's table of contents; when present it drives the PDF
    /// outline instead of the heading scan. Empty for files.
    pub toc: &'a [crate::doc::epub::TocEntry],
}

/// A clickable box and what it points at, before the target is resolved.
/// Internal targets cannot be written until every page has a reference.
struct Link {
    rect: [f32; 4],
    target: String,
}

/// One drawn page, waiting for the objects that reference it.
struct PageContent {
    id: Ref,
    top: DocY,
    faces: Vec<Embedded>,
    alphas: Vec<u8>,
    images: Vec<(String, Ref)>,
    links: Vec<Link>,
}

/// Assembles the file one page at a time, flushing each object as it
/// completes, so a long document is emitted across many slices while
/// only page-scale state stays in memory.
pub struct Builder {
    sink: Sink,
    alloc: Alloc,
    catalog_id: Ref,
    tree_id: Ref,
    info_id: Ref,
    faces: HashMap<Embedded, FaceUse>,
    /// The ends of the weight axis of a face, None for a face with
    /// none, read once per face (`weight_axis`).
    axes: HashMap<FaceId, Option<(u16, u16)>>,
    /// One XObject per source, so a logo repeated through a document is
    /// written once and drawn many times.
    images: HashMap<String, Ref>,
    /// Faces with no outline tables, the color bitmap fonts emoji
    /// resolve through; no subset can carry them, so their glyphs embed
    /// as images.
    bitmap: HashMap<FaceId, bool>,
    /// One image XObject per bitmap glyph and raster size, shared
    /// across pages; None records a glyph that produced no raster.
    glyph_images: HashMap<(FaceId, u16, u32), Option<GlyphImage>>,
    /// Math glyph advances in ems, read once per glyph from the math
    /// face's own metrics.
    math_widths: HashMap<u16, f32>,
    /// The glyph a face's character map gives a character, asked once
    /// per face and character (`nominal_glyph`).
    nominal: HashMap<(FaceId, char), Option<u16>>,
    contents: Vec<PageContent>,
    /// The sliced face writing: first-use order, and how many are out.
    face_queue: Option<Vec<Embedded>>,
    faces_written: usize,
}

/// An embedded bitmap glyph: its object, the raster's pixel geometry,
/// and the placement offsets around the baseline origin in raster
/// pixels, as the scaler reported them.
#[derive(Clone, Copy)]
struct GlyphImage {
    id: Ref,
    width: u32,
    height: u32,
    left: i32,
    top: i32,
}

/// Raster pixels per point for embedded bitmap glyphs, the same 300 dpi
/// ceiling placed images sample at.
const GLYPH_RASTER: f32 = MAX_DPI / POINTS_PER_INCH;

impl Default for Builder {
    fn default() -> Builder {
        Builder::new()
    }
}

impl Builder {
    /// A builder assembling in memory, the one-shot `build`'s shape.
    pub fn new() -> Builder {
        Builder::with_sink(Sink::memory())
    }

    /// A builder flushing straight to a file, the streamed export's
    /// shape; the caller renames the finished file into place.
    pub fn to_file(path: &std::path::Path) -> std::io::Result<Builder> {
        Ok(Builder::with_sink(Sink::file(path)?))
    }

    fn with_sink(sink: Sink) -> Builder {
        let mut alloc = Alloc(0);
        let catalog_id = alloc.next();
        let tree_id = alloc.next();
        let info_id = alloc.next();
        Builder {
            sink,
            alloc,
            catalog_id,
            tree_id,
            info_id,
            faces: HashMap::new(),
            axes: HashMap::new(),
            images: HashMap::new(),
            bitmap: HashMap::new(),
            glyph_images: HashMap::new(),
            math_widths: HashMap::new(),
            nominal: HashMap::new(),
            contents: Vec::new(),
            face_queue: None,
            faces_written: 0,
        }
    }

    /// Writes one deferred face, the sliced tail of a streamed finish:
    /// true when one was written, false once none remain. Only callable
    /// after the last page, since glyph use accumulates until then.
    pub fn write_face_step(&mut self, fonts: &FontStore) -> Result<bool, String> {
        if self.face_queue.is_none() {
            let mut ids: Vec<Embedded> = self.faces.keys().copied().collect();
            ids.sort_by_key(|font| self.faces[font].index);
            self.face_queue = Some(ids);
        }
        let queue = self.face_queue.as_ref().expect("just built");
        let Some(font) = queue.get(self.faces_written).copied() else {
            return Ok(false);
        };
        write_face(
            &mut self.sink,
            &mut self.alloc,
            fonts,
            &self.faces[&font],
            font,
        )?;
        self.faces_written += 1;
        Ok(true)
    }

    /// Draws one page and keeps its content stream. Glyph use accumulates
    /// across pages, so the faces can only be written once every page has
    /// been through here.
    pub fn add_page(
        &mut self,
        job: &Job,
        page: &Page,
        fonts: &mut FontStore,
        media: &mut MediaCache,
    ) {
        self.add_page_shaped(job, page, fonts, media, None);
    }

    /// As `add_page`, consuming pooled shaping for the page's runs when
    /// a worker got there first; glyph registration stays sequential
    /// here, which is what keeps subset ids deterministic.
    pub(crate) fn add_page_shaped(
        &mut self,
        job: &Job,
        page: &Page,
        fonts: &mut FontStore,
        media: &mut MediaCache,
        shaped: Option<Vec<Vec<SegmentData>>>,
    ) {
        let geometry = job.geometry;
        let mut content = Content::new();
        content.save_state();
        set_fill(&mut content, job.theme.surface.background);
        content.rect(0.0, 0.0, geometry.width, geometry.height);
        content.fill_nonzero();
        content.restore_state();

        let mut alphas: Vec<u8> = Vec::new();
        for rect in &page.rects {
            draw_rect(&mut content, rect, page.top, geometry, &mut alphas);
        }

        let mut images: Vec<(String, Ref)> = Vec::new();
        let mut used: Vec<Embedded> = Vec::new();
        for image in &page.images {
            let src = match &image.what {
                Placed::File(src) => src,
                Placed::Diagram {
                    diagram, palette, ..
                } => {
                    // A diagram taller than a page is reduced to it
                    // (`paginate::scaled`), its labels too.
                    let share = image.width / diagram.width;
                    let reduced = (share < 1.0).then(|| diagram.reduced(share));
                    self.draw_diagram(
                        &mut content,
                        reduced.as_ref().unwrap_or(diagram),
                        palette,
                        &job.layout.measures(),
                        (image.x, image.y),
                        page.top,
                        geometry,
                        fonts,
                        &mut used,
                        &mut images,
                        &mut alphas,
                    );
                    continue;
                }
                Placed::Note { note, .. } => {
                    for run in &note.text.runs {
                        let run = TextRun {
                            x: image.x + run.x,
                            ..run.clone()
                        };
                        self.draw_run(
                            &mut content,
                            job.doc,
                            &note.text,
                            &run,
                            None,
                            page.top - image.y,
                            geometry,
                            fonts,
                            &mut used,
                            &mut images,
                        );
                    }
                    continue;
                }
            };
            let Some(id) = self.image_object(src, image.width, media) else {
                continue;
            };
            let name = image_name(images.len());
            content.save_state();
            content.transform([
                image.width,
                0.0,
                0.0,
                image.height,
                image.x,
                device_y(image.y + DocY::from(image.height), page.top, geometry),
            ]);
            content.x_object(Name(name.as_bytes()));
            content.restore_state();
            images.push((name, id));
        }

        let mut shaped = shaped.map(Vec::into_iter);
        for run in &job.layout.runs[page.runs.clone()] {
            let pre = shaped.as_mut().and_then(|it| it.next());
            self.draw_run(
                &mut content,
                job.doc,
                job.layout,
                run,
                pre,
                page.top,
                geometry,
                fonts,
                &mut used,
                &mut images,
            );
        }
        self.draw_math(&mut content, page, geometry, fonts, &mut used);
        if job.settings.page_numbers {
            self.draw_page_number(
                &mut content,
                job,
                self.contents.len() + 1,
                fonts,
                &mut used,
                &mut images,
            );
        }

        let links = collect_links(job.doc, job.layout, page, geometry);
        let content_id = self.alloc.next();
        let mut chunk = Chunk::new();
        chunk
            .stream(content_id, &deflate(&content.finish()))
            .filter(Filter::FlateDecode);
        self.sink.object(content_id, &chunk);
        self.contents.push(PageContent {
            id: content_id,
            top: page.top,
            faces: used,
            alphas,
            images,
            links,
        });
    }

    /// One run's glyphs, split by the face the shaper resolved.
    #[allow(clippy::too_many_arguments)]
    fn draw_run(
        &mut self,
        content: &mut Content,
        doc: &Document,
        lay: &LayoutDoc,
        run: &TextRun,
        shaped: Option<Vec<SegmentData>>,
        top: DocY,
        geometry: &PageGeometry,
        fonts: &mut FontStore,
        used: &mut Vec<Embedded>,
        images: &mut Vec<(String, Ref)>,
    ) {
        let segments = match shaped {
            Some(data) => segments_from(data, run.size, run.color, run.baseline, run.weight),
            None => shape(fonts, doc, lay, run),
        };
        let text = lay.run_text(doc, run).to_string();
        for segment in segments {
            if self.is_bitmap_face(fonts, segment.face) {
                self.draw_bitmap_segment(content, &segment, top, geometry, fonts, images);
                continue;
            }
            let ids = self.register(fonts, &segment, &text);
            if ids.glyphs.is_empty() {
                continue;
            }
            ids.note(used);
            let baseline = device_y(segment.baseline, top, geometry);
            show(content, &segment, &ids, baseline);
        }
    }

    /// The page's math glyphs through the same CID machinery as text:
    /// consecutive glyphs sharing a baseline, size and color group into
    /// one segment, the registered text is the character a glyph renders
    /// so extraction reads the equation, and widths come from the math
    /// face's own metrics.
    fn draw_math(
        &mut self,
        content: &mut Content,
        page: &Page,
        geometry: &PageGeometry,
        fonts: &FontStore,
        used: &mut Vec<Embedded>,
    ) {
        let face = fonts.math_face;
        let mut i = 0;
        while i < page.math.len() {
            let first = &page.math[i];
            let mut glyphs: Vec<Glyph> = Vec::new();
            let mut text = String::new();
            let mut j = i;
            while j < page.math.len() {
                let g = &page.math[j];
                if g.y != first.y || g.size != first.size || g.color != first.color {
                    break;
                }
                let start = text.len();
                if let Some(ch) = g.ch {
                    text.push(ch);
                }
                glyphs.push(Glyph {
                    id: g.glyph,
                    x: g.x,
                    width: self.math_advance(fonts, g.glyph) * g.size,
                    start,
                    end: text.len(),
                    rtl: false,
                });
                j += 1;
            }
            let segment = Segment {
                face,
                weight: 400,
                glyphs,
                size: first.size,
                color: first.color,
                x: first.x,
                baseline: first.y,
            };
            let ids = self.register(fonts, &segment, &text);
            i = j;
            if ids.glyphs.is_empty() {
                continue;
            }
            ids.note(used);
            let baseline = device_y(segment.baseline, page.top, geometry);
            show(content, &segment, &ids, baseline);
        }
    }

    /// A math glyph's advance in ems, read from the face once and cached
    /// across the export.
    fn math_advance(&mut self, fonts: &FontStore, glyph: u16) -> f32 {
        if let Some(cached) = self.math_widths.get(&glyph) {
            return *cached;
        }
        let advance = fonts
            .font_system
            .db()
            .with_face_data(fonts.math_face, |data, index| {
                ttf_parser::Face::parse(data, index).ok().and_then(|face| {
                    let upem = face.units_per_em() as f32;
                    face.glyph_hor_advance(ttf_parser::GlyphId(glyph))
                        .map(|advance| f32::from(advance) / upem)
                })
            })
            .flatten()
            .unwrap_or(0.0);
        self.math_widths.insert(glyph, advance);
        advance
    }

    /// Whether a face carries no outline tables, which is what emoji
    /// fonts like Noto Color Emoji look like: bitmap strikes only, so
    /// the subsetter cannot embed them.
    fn is_bitmap_face(&mut self, fonts: &mut FontStore, face: FaceId) -> bool {
        if let Some(known) = self.bitmap.get(&face) {
            return *known;
        }
        let bitmap = fonts
            .font_system
            .db()
            .with_face_data(face, lacks_outlines)
            .unwrap_or(false);
        self.bitmap.insert(face, bitmap);
        bitmap
    }

    /// Bitmap glyphs draw as images at their shaped positions, sampled
    /// at the 300 dpi ceiling placed images use, so an emoji never fails
    /// the export. Text extraction loses these glyphs; the surrounding
    /// text is untouched.
    fn draw_bitmap_segment(
        &mut self,
        content: &mut Content,
        segment: &Segment,
        top: DocY,
        geometry: &PageGeometry,
        fonts: &mut FontStore,
        images: &mut Vec<(String, Ref)>,
    ) {
        let baseline = device_y(segment.baseline, top, geometry);
        for glyph in &segment.glyphs {
            let Some(image) = self.glyph_image(fonts, segment.face, glyph.id, segment.size) else {
                continue;
            };
            let name = image_name(images.len());
            content.save_state();
            content.transform([
                image.width as f32 / GLYPH_RASTER,
                0.0,
                0.0,
                image.height as f32 / GLYPH_RASTER,
                glyph.x + image.left as f32 / GLYPH_RASTER,
                baseline + (image.top - image.height as i32) as f32 / GLYPH_RASTER,
            ]);
            content.x_object(Name(name.as_bytes()));
            content.restore_state();
            images.push((name, image.id));
        }
    }

    /// One rasterized glyph as an image XObject, written once per glyph
    /// and raster size and reused across pages.
    fn glyph_image(
        &mut self,
        fonts: &mut FontStore,
        face: FaceId,
        glyph: u16,
        size: f32,
    ) -> Option<GlyphImage> {
        let raster_size = size * GLYPH_RASTER;
        let key = (face, glyph, raster_size.to_bits());
        if let Some(cached) = self.glyph_images.get(&key) {
            return *cached;
        }
        // Weight only drives synthetic bolding, which bitmap strikes
        // ignore; the shaper already resolved the face.
        let (cache_key, _, _) = CacheKey::new(
            face,
            glyph,
            raster_size,
            (0.0, 0.0),
            Weight::NORMAL,
            CacheKeyFlags::empty(),
        );
        let raster = fonts
            .swash
            .get_image_uncached(&mut fonts.font_system, cache_key)
            .filter(|img| {
                img.placement.width > 0
                    && img.placement.height > 0
                    && img.content == SwashContent::Color
            });
        let built = raster.map(|img| {
            let (width, height) = (img.placement.width, img.placement.height);
            let mut rgb = Vec::with_capacity(img.data.len() / 4 * 3);
            let mut alpha = Vec::with_capacity(img.data.len() / 4);
            for pixel in img.data.as_chunks::<4>().0 {
                rgb.extend_from_slice(&pixel[..3]);
                alpha.push(pixel[3]);
            }
            let id = self.alloc.next();
            let mask_id = self.alloc.next();
            let deflated = deflate(&rgb);
            let mut chunk = Chunk::new();
            let mut xobject = chunk.image_xobject(id, &deflated);
            xobject.width(width as i32);
            xobject.height(height as i32);
            xobject.color_space().device_rgb();
            xobject.bits_per_component(8);
            xobject.filter(Filter::FlateDecode);
            xobject.s_mask(mask_id);
            xobject.finish();
            self.sink.object(id, &chunk);
            let deflated = deflate(&alpha);
            let mut chunk = Chunk::new();
            let mut gray = chunk.image_xobject(mask_id, &deflated);
            gray.width(width as i32);
            gray.height(height as i32);
            gray.color_space().device_gray();
            gray.bits_per_component(8);
            gray.filter(Filter::FlateDecode);
            gray.finish();
            self.sink.object(mask_id, &chunk);
            GlyphImage {
                id,
                width,
                height,
                left: img.placement.left,
                top: img.placement.top,
            }
        });
        self.glyph_images.insert(key, built);
        built
    }

    /// The page number, centred in the bottom margin where nothing else
    /// goes. It is not part of the document, so it is positioned in
    /// device space rather than through a page top.
    #[allow(clippy::too_many_arguments)]
    fn draw_page_number(
        &mut self,
        content: &mut Content,
        job: &Job,
        number: usize,
        fonts: &mut FontStore,
        used: &mut Vec<Embedded>,
        images: &mut Vec<(String, Ref)>,
    ) {
        let mut segments = shape_text(
            fonts,
            &number.to_string(),
            &job.settings.body_family,
            400,
            false,
            job.settings.code_size,
            0.0,
            0.0,
            0.0,
            job.theme.text.body,
        );
        let width = segments
            .iter()
            .flat_map(|segment| segment.glyphs.iter())
            .map(|glyph| glyph.x + glyph.width)
            .fold(0.0, f32::max);
        let offset = (job.geometry.width - width) / 2.0;
        let baseline = job.geometry.margin_y * 0.45;
        for segment in &mut segments {
            segment.x += offset;
            for glyph in &mut segment.glyphs {
                glyph.x += offset;
            }
            if self.is_bitmap_face(fonts, segment.face) {
                // The number's baseline is already in device space;
                // this top makes the segment's device_y answer it.
                let top = baseline - (job.geometry.height - job.geometry.margin_y);
                self.draw_bitmap_segment(
                    content,
                    segment,
                    DocY::from(top),
                    job.geometry,
                    fonts,
                    images,
                );
                continue;
            }
            let ids = self.register(fonts, segment, &number.to_string());
            if ids.glyphs.is_empty() {
                continue;
            }
            ids.note(used);
            show(content, segment, &ids, baseline);
        }
    }

    /// Records a segment's glyphs against its face and returns the
    /// glyphs to write with their subset ids, so the content stream and
    /// the embedded font agree on what a code means. `text` is the
    /// run's source, which the glyph byte ranges slice. A control
    /// character is read as the shaper read it (`fonts::shapable`), and
    /// a tab as the space it is drawn with. A cid seen before allocates
    /// nothing, and a segment with no glyph to write records no face.
    ///
    /// What a code says to a reader that copies or searches:
    /// - a glyph alone for its characters says them;
    /// - in a group of several glyphs each glyph says its own
    ///   characters (`split`), or a letter and its mark would each say
    ///   the pair;
    /// - the glyph of the space says a space and the glyph of the
    ///   hyphen-minus a hyphen-minus, whatever used them first: the
    ///   shaper draws a space the face lacks with the space's glyph,
    ///   and a face can give another space or hyphen the same glyph;
    /// - a glyph of a right-to-left run that says one character and is
    ///   the glyph of that character's mirror, a bracket as the shaper
    ///   draws it there, is of the font of the face's mirrored
    ///   characters (`Embedded::mirror`), where its code says the
    ///   character typed;
    /// - any other code keeps what its first use says, nothing
    ///   included; a glyph drawn for no character, a piece of a
    ///   formula, leaves its code as it is.
    ///
    /// A glyph drawn as a space of no width, for a soft hyphen, a
    /// zero-width joiner or non-joiner, a direction mark or the
    /// variation selector after a symbol, is not written, alone or in
    /// a group: its code is the space's.
    ///
    /// Where the codes of a group cannot say its characters, the group
    /// is a span written with its actual text: a glyph whose code says
    /// another text already (the box of each character no font has, a
    /// thin space drawn with the glyph of the space), glyphs drawn in
    /// another order than their characters, characters left with no
    /// glyph. Not in a right-to-left run: readers put the characters
    /// of such a span in reverse, and a space between two spans.
    fn register(&mut self, fonts: &FontStore, segment: &Segment, text: &str) -> Written {
        let mut text = crate::style::fonts::shapable(text);
        if text.contains('\t') {
            text = text.replace('\t', " ").into();
        }
        let face = segment.face;
        let font = self.embedded(fonts, face, segment.weight);
        let cache = &mut self.nominal;
        let mut nominal = |c: char| {
            *cache
                .entry((face, c))
                .or_insert_with(|| nominal_glyph(fonts, face, c))
        };
        let glyphs = &segment.glyphs;
        let (space, hyphen) = (nominal(' '), nominal('-'));
        // A glyph drawn as a space of no width.
        let hidden = |glyph: &Glyph| glyph.width == 0.0 && Some(glyph.id) == space;
        // The glyphs to write, each with the characters it says, None
        // for a glyph drawn for no character (a piece of a formula),
        // and the groups they are of: the first of its glyphs in
        // `said`, their count, the characters its codes are to say,
        // its direction.
        let mut said: Vec<(usize, Option<Cow<str>>)> = Vec::with_capacity(glyphs.len());
        let mut groups: Vec<(usize, usize, Cow<str>, bool)> = Vec::with_capacity(glyphs.len());
        let mut at = 0;
        while at < glyphs.len() {
            let (start, end) = (glyphs[at].start, glyphs[at].end);
            let mut to = at + 1;
            while to < glyphs.len() && glyphs[to].start == start && glyphs[to].end == end {
                to += 1;
            }
            let group = &text[start..end];
            let first = said.len();
            let wanted = if to - at > 1 {
                let marked: Vec<(u16, bool)> = glyphs[at..to]
                    .iter()
                    .map(|glyph| (glyph.id, hidden(glyph)))
                    .collect();
                let (says, wanted) = split(group, &marked, &mut nominal);
                for (offset, own) in says.into_iter().enumerate() {
                    if !marked[offset].1 {
                        // The pieces of a stretched arrow of a formula
                        // are several glyphs for no character.
                        said.push((at + offset, (!group.is_empty()).then_some(Cow::Owned(own))));
                    }
                }
                Cow::Owned(wanted)
            } else if hidden(&glyphs[at])
                && !group.is_empty()
                && !group.chars().all(char::is_whitespace)
            {
                // A character alone drawn as a space of no width.
                Cow::Borrowed("")
            } else {
                said.push((at, (!group.is_empty()).then_some(Cow::Borrowed(group))));
                Cow::Borrowed(group)
            };
            let rtl = glyphs[at..to].iter().any(|glyph| glyph.rtl);
            groups.push((first, said.len() - first, wanted, rtl));
            at = to;
        }
        if said.is_empty() {
            return Written {
                fonts: [None, None],
                glyphs: Vec::new(),
                spans: Vec::new(),
            };
        }
        // Which glyphs are of the font of the mirrored characters:
        // none in a segment that reads left to right, and the list is
        // then empty.
        let mirrored: Vec<bool> = if glyphs.iter().any(|glyph| glyph.rtl) {
            said.iter()
                .map(|(index, own)| {
                    let glyph = &glyphs[*index];
                    glyph.rtl
                        && own
                            .as_deref()
                            .and_then(mirror_of)
                            .is_some_and(|other| nominal(other) == Some(glyph.id))
                })
                .collect()
        } else {
            Vec::new()
        };
        let second = Embedded {
            mirror: true,
            ..font
        };
        // A font no glyph of the segment is of is not recorded.
        let needed = [
            mirrored.is_empty() || mirrored.contains(&false),
            mirrored.contains(&true),
        ];
        for (font, needed) in [font, second].into_iter().zip(needed) {
            if needed {
                let count = self.faces.len();
                let alloc = &mut self.alloc;
                self.faces.entry(font).or_insert_with(|| FaceUse {
                    remapper: GlyphRemapper::new(),
                    text: Vec::new(),
                    widths: Vec::new(),
                    id: alloc.next(),
                    index: count,
                });
            }
        }
        let mut uses = self.faces.get_disjoint_mut([&font, &second]);
        let shown: Vec<Shown> = said
            .into_iter()
            .enumerate()
            .map(|(place, (index, own))| {
                let glyph = &glyphs[index];
                let mirror = mirrored.get(place).copied().unwrap_or(false);
                let entry = uses[usize::from(mirror)]
                    .as_deref_mut()
                    .expect("recorded above");
                let cid = entry.remapper.remap(glyph.id);
                let at = entry.slot(cid);
                let says = if Some(glyph.id) == space {
                    Some(Cow::Borrowed(" "))
                } else if Some(glyph.id) == hyphen {
                    Some(Cow::Borrowed("-"))
                } else {
                    own
                };
                // The first use decides, for a glyph of a group that
                // has nothing to say too: a span is cut against what
                // the codes say, and a reader that matches the codes
                // of a span with its actual text reads a code filled
                // later as a part of it. A glyph drawn for no
                // character is of no group, and leaves its code to a
                // use that has one: the bar of a formula drawn as a
                // delimiter, then typed.
                if let Some(says) = says {
                    entry.text[at].get_or_insert_with(|| says.into_owned());
                }
                // The font records one width for a code, and the
                // reader's pen moves by it at each use. It is the
                // face's own advance, so a kerned pair is a small step
                // back from it: a width taken from a use could be a
                // kerned one, and the step forward at the next use
                // reads as a space between two letters.
                let recorded = *entry.widths[at].get_or_insert_with(|| {
                    face_advance(fonts, font, glyph.id)
                        .unwrap_or(glyph.width * GLYPH_UNITS / segment.size)
                });
                Shown {
                    cid,
                    x: glyph.x,
                    width: recorded * segment.size / GLYPH_UNITS,
                    mirror,
                }
            })
            .collect();
        let spans = groups
            .into_iter()
            .filter_map(|(first, count, wanted, rtl)| {
                if rtl || count == 0 || wanted.is_empty() {
                    return None;
                }
                // A group that reads left to right is of the first font.
                let entry = uses[0].as_deref()?;
                let codes = shown[first..first + count]
                    .iter()
                    .map(|glyph| entry.said(glyph.cid).unwrap_or(""));
                // Most groups have codes that spell their text. They
                // need no span, and this check makes no string.
                if spells(codes.clone(), &wanted) {
                    return None;
                }
                let says: Vec<&str> = codes.collect();
                let (range, text) = span_of(&says, &wanted)?;
                Some((first + range.start..first + range.end, text))
            })
            .collect();
        let number = |at: usize| {
            uses[at]
                .as_deref()
                .filter(|_| needed[at])
                .map(|entry| entry.index)
        };
        Written {
            fonts: [
                number(0).map(|number| (font, number)),
                number(1).map(|number| (second, number)),
            ],
            glyphs: shown,
            spans,
        }
    }

    /// The font of the PDF a segment of `face` is drawn with, for a
    /// text that asks `weight` (`Embedded`).
    fn embedded(&mut self, fonts: &FontStore, face: FaceId, weight: u16) -> Embedded {
        let axis = *self
            .axes
            .entry(face)
            .or_insert_with(|| weight_axis(fonts, face));
        Embedded {
            face,
            weight: axis.map(|(lightest, boldest)| weight.clamp(lightest, boldest)),
            mirror: false,
        }
    }

    /// The XObject for a source, written the first time it is asked for.
    /// RGBA splits into colour and an alpha mask, which is what lets a
    /// badge keep its transparent corners.
    fn image_object(&mut self, src: &str, placed: f32, media: &mut MediaCache) -> Option<Ref> {
        if let Some(id) = self.images.get(src) {
            return Some(*id);
        }
        // A book image may hold only its stored source; the export
        // reads pixels now, so it decodes now instead of racing the
        // pool and embedding a placeholder.
        media.warm(src);
        // The samples are the source's own, not the box it is drawn in:
        // a page places an image in points, and a point holds several
        // pixels, so sampling at the placed size prints it soft.
        let (natural_w, natural_h) = media.dimensions(src)?;
        let ceiling = ((placed * MAX_DPI / POINTS_PER_INCH).round() as u32).max(1);
        let width = natural_w.min(ceiling).max(1);
        let height = ((natural_h as f32) * (width as f32) / (natural_w as f32))
            .round()
            .max(1.0) as u32;
        let pixels = media.scaled(src, width, height)?.to_vec();
        let mut rgb = Vec::with_capacity(pixels.len() / 4 * 3);
        let mut alpha = Vec::with_capacity(pixels.len() / 4);
        for pixel in pixels.as_chunks::<4>().0 {
            rgb.extend_from_slice(&pixel[..3]);
            alpha.push(pixel[3]);
        }
        let id = self.alloc.next();
        let mask_id = alpha.iter().any(|a| *a != 255).then(|| self.alloc.next());
        let deflated = deflate(&rgb);
        let mut chunk = Chunk::new();
        let mut image = chunk.image_xobject(id, &deflated);
        image.width(width as i32);
        image.height(height as i32);
        image.color_space().device_rgb();
        image.bits_per_component(8);
        image.filter(Filter::FlateDecode);
        if let Some(mask) = mask_id {
            image.s_mask(mask);
        }
        image.finish();
        self.sink.object(id, &chunk);
        if let Some(mask) = mask_id {
            let deflated = deflate(&alpha);
            let mut chunk = Chunk::new();
            let mut gray = chunk.image_xobject(mask, &deflated);
            gray.width(width as i32);
            gray.height(height as i32);
            gray.color_space().device_gray();
            gray.bits_per_component(8);
            gray.filter(Filter::FlateDecode);
            gray.finish();
            self.sink.object(mask, &chunk);
        }
        self.images.insert(src.to_string(), id);
        Some(id)
    }

    /// Writes the faces, the page objects, the tree and the
    /// cross-reference table. A memory builder answers the file's bytes;
    /// a file builder has already flushed them and answers None. A face
    /// that cannot be subset fails the export by name, because embedding
    /// the whole font under subset numbering would render every glyph
    /// wrong and still report success.
    pub fn finish(self, job: &Job, fonts: &FontStore) -> Result<Option<Vec<u8>>, String> {
        finish(self, job, fonts)
    }
}

/// Every link on a page, as a box in device space and the target it
/// carries. Runs and images both qualify.
fn collect_links(
    doc: &Document,
    layout: &LayoutDoc,
    page: &Page,
    geometry: &PageGeometry,
) -> Vec<Link> {
    let mut links: Vec<Link> = Vec::new();
    for run in &layout.runs[page.runs.clone()] {
        let Some(target) = layout.run_link(doc, run) else {
            continue;
        };
        let height = layout.measures().row(run.size);
        links.push(Link {
            rect: [
                run.x,
                device_y(run.y + DocY::from(height), page.top, geometry),
                run.x + run.width,
                device_y(run.y, page.top, geometry),
            ],
            target: target.to_string(),
        });
    }
    for image in &page.images {
        let Some(target) = image.link.as_deref() else {
            continue;
        };
        links.push(Link {
            rect: [
                image.x,
                device_y(image.y + DocY::from(image.height), page.top, geometry),
                image.x + image.width,
                device_y(image.y, page.top, geometry),
            ],
            target: target.to_string(),
        });
    }
    links
}

/// Builds a whole file in one call. The pass uses the builder directly;
/// this is the shape the tests and any one-shot caller want.
pub fn build(
    job: &Job,
    pages: &[Page],
    fonts: &mut FontStore,
    media: &mut MediaCache,
) -> Result<Vec<u8>, String> {
    let mut builder = Builder::new();
    for page in pages {
        builder.add_page(job, page, fonts, media);
    }
    let bytes = builder.finish(job, fonts)?;
    Ok(bytes.expect("a memory builder answers bytes"))
}

fn finish(builder: Builder, job: &Job, fonts: &FontStore) -> Result<Option<Vec<u8>>, String> {
    let Builder {
        mut sink,
        mut alloc,
        bitmap: _,
        glyph_images: _,
        math_widths: _,
        nominal: _,
        axes: _,
        catalog_id,
        tree_id,
        info_id,
        faces,
        images: _,
        contents,
        face_queue,
        faces_written,
    } = builder;
    let geometry = job.geometry;

    // Faces in first-use order, so the file's bytes come out the same
    // whatever the map's hashing did; a sliced finish already wrote a
    // prefix of them.
    let face_ids = face_queue.unwrap_or_else(|| {
        let mut ids: Vec<Embedded> = faces.keys().copied().collect();
        ids.sort_by_key(|font| faces[font].index);
        ids
    });
    for font in face_ids.iter().skip(faces_written) {
        write_face(&mut sink, &mut alloc, fonts, &faces[font], *font)?;
    }

    let page_ids: Vec<Ref> = contents.iter().map(|_| alloc.next()).collect();
    let tops: Vec<DocY> = contents.iter().map(|content| content.top).collect();

    // Annotations are objects of their own, and an internal target needs
    // the page reference, so they can only be written now.
    let mut annotations: Vec<Vec<Ref>> = Vec::with_capacity(contents.len());
    for content in &contents {
        let mut ids = Vec::with_capacity(content.links.len());
        for link in &content.links {
            let id = alloc.next();
            let mut chunk = Chunk::new();
            let mut annotation = chunk.annotation(id);
            annotation.subtype(AnnotationType::Link);
            annotation.rect(Rect::new(
                link.rect[0],
                link.rect[1],
                link.rect[2],
                link.rect[3],
            ));
            annotation.border(0.0, 0.0, 0.0, None);
            match place(job, &tops, &link.target) {
                Some((page, y)) => {
                    annotation
                        .action()
                        .action_type(ActionType::GoTo)
                        .destination()
                        .page(page_ids[page])
                        .xyz(0.0, y, None);
                }
                None if link.target.starts_with("http") => {
                    annotation
                        .action()
                        .action_type(ActionType::Uri)
                        .uri(Str(link.target.as_bytes()));
                }
                None => {}
            }
            annotation.finish();
            sink.object(id, &chunk);
            ids.push(id);
        }
        annotations.push(ids);
    }

    for (index, content) in contents.iter().enumerate() {
        let mut chunk = Chunk::new();
        let mut page = chunk.page(page_ids[index]);
        page.parent(tree_id);
        page.media_box(Rect::new(0.0, 0.0, geometry.width, geometry.height));
        page.contents(content.id);
        if !annotations[index].is_empty() {
            page.annotations(annotations[index].iter().copied());
        }
        {
            let mut resources = page.resources();
            let mut written = resources.fonts();
            for face in &content.faces {
                let entry = &faces[face];
                written.pair(Name(font_name(entry.index).as_bytes()), entry.id);
            }
            written.finish();
            let mut states = resources.ext_g_states();
            for alpha in &content.alphas {
                states
                    .insert(Name(alpha_name(*alpha).as_bytes()))
                    .start::<pdf_writer::writers::ExtGraphicsState>()
                    .non_stroking_alpha(*alpha as f32 / 255.0);
            }
            states.finish();
            let mut objects = resources.x_objects();
            for (name, id) in &content.images {
                objects.pair(Name(name.as_bytes()), *id);
            }
            objects.finish();
            resources.finish();
        }
        page.finish();
        sink.object(page_ids[index], &chunk);
    }

    let outline_id = write_outline(&mut sink, &mut alloc, job, &tops, &page_ids);

    let mut chunk = Chunk::new();
    chunk
        .pages(tree_id)
        .kids(page_ids.iter().copied())
        .count(page_ids.len() as i32);
    sink.object(tree_id, &chunk);
    let mut chunk = Chunk::new();
    let mut catalog = chunk
        .indirect(catalog_id)
        .start::<pdf_writer::writers::Catalog>();
    catalog.pages(tree_id);
    if let Some(outline_id) = outline_id {
        catalog.outlines(outline_id);
    }
    catalog.finish();
    sink.object(catalog_id, &chunk);
    let mut chunk = Chunk::new();
    chunk
        .indirect(info_id)
        .start::<pdf_writer::writers::DocumentInfo>()
        .title(TextStr(job.title))
        .producer(TextStr(concat!("oryx ", env!("CARGO_PKG_VERSION"))));
    sink.object(info_id, &chunk);

    let size = alloc.0;
    sink.close(size, catalog_id, info_id)?;
    Ok(sink.into_bytes())
}

/// Resolves an internal target to a page and a position on it. External
/// targets and anchors the document does not carry answer None.
fn place(job: &Job, tops: &[DocY], target: &str) -> Option<(usize, f32)> {
    let anchor = target.strip_prefix('#').unwrap_or(target);
    let y = job
        .layout
        .anchors
        .iter()
        .find_map(|(name, y)| (name == anchor || name == target).then_some(*y))?;
    let page = tops.partition_point(|top| *top <= y).saturating_sub(1);
    Some((page, device_y(y, tops[page], job.geometry)))
}

/// One heading of the outline, with where it points and how it nests.
struct Item {
    title: String,
    level: u8,
    page: usize,
    y: f32,
    id: Ref,
    parent: Option<usize>,
    children: Vec<usize>,
}

/// The heading outline, nested by level. Returns None for a document
/// with no headings, which then carries no outline at all.
fn write_outline(
    sink: &mut Sink,
    alloc: &mut Alloc,
    job: &Job,
    tops: &[DocY],
    page_ids: &[Ref],
) -> Option<Ref> {
    let mut items: Vec<Item> = Vec::new();
    // A book's outline is its authored table of contents, each entry at
    // the page holding its resolved target; every other document scans
    // its headings.
    for entry in job.toc {
        let offset =
            crate::doc::epub::resolve_target(job.doc, &entry.path, entry.fragment.as_deref());
        let Some(block) = offset.and_then(|o| job.doc.block_at_offset(o)) else {
            continue;
        };
        let Some(y) = job.layout.approx_top(block, 0) else {
            continue;
        };
        let page = tops.partition_point(|top| *top <= y).saturating_sub(1);
        items.push(Item {
            title: entry.label.clone(),
            level: entry.depth + 1,
            page,
            y: device_y(y, tops[page], job.geometry),
            id: alloc.next(),
            parent: None,
            children: Vec::new(),
        });
    }
    if job.toc.is_empty() {
        for block in &job.doc.blocks {
            let BlockKind::Heading {
                level,
                spans,
                anchor,
            } = &block.kind
            else {
                continue;
            };
            let Some((page, y)) = place(job, tops, anchor) else {
                continue;
            };
            // A book heading may break its title over lines with <br>;
            // a bookmark is one line.
            let title: String = spans
                .iter()
                .map(|span| span.text(&job.doc.source))
                .collect();
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            if title.is_empty() {
                continue;
            }
            items.push(Item {
                title,
                level: *level,
                page,
                y,
                id: alloc.next(),
                parent: None,
                children: Vec::new(),
            });
        }
    }
    if items.is_empty() {
        return None;
    }

    // Nest by level: a heading hangs off the nearest shallower one before
    // it, so a jump from h2 to h4 costs one level rather than failing.
    let mut stack: Vec<usize> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    for index in 0..items.len() {
        while let Some(&top) = stack.last() {
            if items[top].level >= items[index].level {
                stack.pop();
            } else {
                break;
            }
        }
        match stack.last() {
            Some(&parent) => {
                items[index].parent = Some(parent);
                items[parent].children.push(index);
            }
            None => roots.push(index),
        }
        stack.push(index);
    }

    let outline_id = alloc.next();
    let mut chunk = Chunk::new();
    let mut outline = chunk.outline(outline_id);
    outline.first(items[roots[0]].id);
    outline.last(items[*roots.last().expect("a root")].id);
    outline.count(roots.len() as i32);
    outline.finish();
    sink.object(outline_id, &chunk);

    for index in 0..items.len() {
        let siblings: &[usize] = match items[index].parent {
            Some(parent) => &items[parent].children,
            None => &roots,
        };
        let at = siblings
            .iter()
            .position(|sibling| *sibling == index)
            .expect("a child of its parent");
        let previous = at.checked_sub(1).map(|before| items[siblings[before]].id);
        let following = siblings.get(at + 1).map(|after| items[*after].id);
        let item = &items[index];
        let mut chunk = Chunk::new();
        let mut written = chunk.outline_item(item.id);
        written.title(TextStr(&item.title));
        match item.parent {
            Some(parent) => written.parent(items[parent].id),
            None => written.parent(outline_id),
        };
        if let Some(previous) = previous {
            written.prev(previous);
        }
        if let Some(following) = following {
            written.next(following);
        }
        if let Some(first) = item.children.first() {
            written.first(items[*first].id);
            written.last(items[*item.children.last().expect("a last child")].id);
            written.count(item.children.len() as i32);
        }
        written
            .dest()
            .page(page_ids[item.page])
            .xyz(0.0, item.y, None);
        written.finish();
        sink.object(item.id, &chunk);
    }
    Some(outline_id)
}

/// Shapes a run exactly as the band painter shapes it, then splits the
/// glyphs by the face the shaper resolved, so a fallback for an emoji
/// becomes its own segment with no special case.
fn shape(fonts: &mut FontStore, doc: &Document, lay: &LayoutDoc, run: &TextRun) -> Vec<Segment> {
    let (word, own) = lay.run_word(doc, run);
    let job = TextJob {
        text: word.into_owned(),
        own,
        family: lay.run_family(run).to_string(),
        weight: run.weight,
        italic: run.italic,
        size: run.size,
        x: run.x,
        width: run.width,
        reading: run.reading,
    };
    segments_from(
        shape_text_data(fonts, &job),
        run.size,
        run.color,
        run.baseline,
        run.weight,
    )
}

/// Wraps pooled segment data into segments with the run's paint state.
fn segments_from(
    data: Vec<SegmentData>,
    size: f32,
    color: Rgba,
    baseline: DocY,
    weight: u16,
) -> Vec<Segment> {
    data.into_iter()
        .map(|segment| Segment {
            face: segment.face,
            weight,
            x: segment.x,
            baseline,
            size,
            color,
            glyphs: segment
                .glyphs
                .into_iter()
                .map(|glyph| Glyph {
                    id: glyph.id,
                    x: glyph.x,
                    width: glyph.width,
                    start: glyph.start,
                    end: glyph.end,
                    rtl: glyph.rtl,
                })
                .collect(),
        })
        .collect()
}

/// Shapes a free text, which no run stands for and which is read
/// alone: the page number.
#[allow(clippy::too_many_arguments)]
fn shape_text(
    fonts: &mut FontStore,
    text: &str,
    family: &str,
    weight: u16,
    italic: bool,
    size: f32,
    x: f32,
    width: f32,
    baseline: DocY,
    color: Rgba,
) -> Vec<Segment> {
    let job = TextJob {
        text: text.to_string(),
        own: 0..text.len(),
        family: family.to_string(),
        weight,
        italic,
        size,
        x,
        width,
        reading: Reading::Alone,
    };
    segments_from(shape_text_data(fonts, &job), size, color, baseline, weight)
}

/// The advance the face records for a glyph, at the weight of the
/// font, in thousandths of the size. None for a face that cannot be
/// read or has no advance for it.
fn face_advance(fonts: &FontStore, font: Embedded, glyph: u16) -> Option<f32> {
    fonts
        .font_system
        .db()
        .with_face_data(font.face, |data, index| {
            let mut face = ttf_parser::Face::parse(data, index).ok()?;
            if let Some(weight) = font.weight {
                face.set_variation(WEIGHT, f32::from(weight))?;
            }
            let advance = face.glyph_hor_advance(ttf_parser::GlyphId(glyph))?;
            Some(f32::from(advance) * GLYPH_UNITS / f32::from(face.units_per_em()))
        })
        .flatten()
}

/// Whether the font of index `index` in the file `data` has no table
/// of outlines: no `glyf`, `CFF ` or `CFF2` in the file's table of
/// tables. What ttf-parser could read of such a table is not asked:
/// it reads no `glyf` of a font of 65,535 glyphs, whose `loca` has one
/// entry more than the library counts. False for a file that cannot
/// be read.
fn lacks_outlines(data: &[u8], index: u32) -> bool {
    ttf_parser::Face::parse(data, index).is_ok_and(|face| {
        [b"glyf", b"CFF ", b"CFF2"].into_iter().all(|tag| {
            face.raw_face()
                .table(ttf_parser::Tag::from_bytes(tag))
                .is_none()
        })
    })
}

/// The lightest and the boldest weight of a face with a weight axis,
/// whole numbers inside the axis. None for a face with none, the fonts
/// that are not variable among them.
fn weight_axis(fonts: &FontStore, face: FaceId) -> Option<(u16, u16)> {
    fonts
        .font_system
        .db()
        .with_face_data(face, |data, index| {
            let face = ttf_parser::Face::parse(data, index).ok()?;
            let axis = face
                .variation_axes()
                .into_iter()
                .find(|axis| axis.tag == WEIGHT)?;
            let (lightest, boldest) = (axis.min_value.ceil(), axis.max_value.floor());
            (1.0 <= lightest && lightest <= boldest && boldest <= 1000.0)
                .then_some((lightest as u16, boldest as u16))
        })
        .flatten()
}

/// The glyph a face's character map gives `c`, the one the shaper
/// starts from before any substitution.
fn nominal_glyph(fonts: &FontStore, face: FaceId, c: char) -> Option<u16> {
    fonts
        .font_system
        .db()
        .with_face_data(face, |data, index| {
            ttf_parser::Face::parse(data, index)
                .ok()
                .and_then(|face| face.glyph_index(c))
                .map(|glyph| glyph.0)
        })
        .flatten()
}

/// The characters that are drawn as nothing (Default_Ignorable_Code_Point
/// of Unicode 16): a soft hyphen, the joiners, the direction marks,
/// the variation selectors. The shaper draws each as a space of no
/// width.
const INVISIBLE: [(u32, u32); 17] = [
    (0xAD, 0xAD),
    (0x34F, 0x34F),
    (0x61C, 0x61C),
    (0x115F, 0x1160),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x206F),
    (0x3164, 0x3164),
    (0xFE00, 0xFE0F),
    (0xFEFF, 0xFEFF),
    (0xFFA0, 0xFFA0),
    (0xFFF0, 0xFFF8),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0000, 0xE0FFF),
];

fn invisible(c: char) -> bool {
    let c = u32::from(c);
    INVISIBLE
        .iter()
        .any(|(first, last)| (*first..=*last).contains(&c))
}

/// The characters each glyph of a group says, for the glyphs drawn
/// together for the characters of `group`, each with its id and
/// whether it is hidden: a space of no width, drawn for an invisible
/// character. Beside them, the characters the codes of the group are
/// to say. The rule follows what the shaper did:
///
/// 1. A hidden glyph says nothing, and the invisible character it was
///    drawn for is out of what the group is to say.
/// 2. A glyph that the face's character map gives to a character of
///    the group says that character: a letter and its mark, each with
///    its glyph.
/// 3. A character the shaper drew in parts gives each part its glyph
///    (`drawn_in_parts`): a vowel sign of two pieces, a letter the face
///    has without its accent. A part with no glyph of its own is left.
/// 4. The first glyph left says the characters and the parts left, in
///    their order: a letter in a form the shaper chose, with what
///    joined it. Any other glyph says nothing, and characters left with
///    no glyph are in no code.
fn split(
    group: &str,
    glyphs: &[(u16, bool)],
    mut nominal: impl FnMut(char) -> Option<u16>,
) -> (Vec<String>, String) {
    let mut hidden = glyphs.iter().filter(|(_, hidden)| *hidden).count();
    let chars: Vec<char> = group
        .chars()
        .filter(|c| {
            let out = hidden > 0 && invisible(*c);
            hidden -= usize::from(out);
            !out
        })
        .collect();
    let mut taken = vec![false; chars.len()];
    let mut says = vec![String::new(); glyphs.len()];
    let mut left: Vec<usize> = Vec::new();
    for (index, (id, hidden)) in glyphs.iter().enumerate() {
        if *hidden {
            continue;
        }
        let own = (0..chars.len()).find(|&at| !taken[at] && nominal(chars[at]) == Some(*id));
        match own {
            Some(at) => {
                taken[at] = true;
                says[index].push(chars[at]);
            }
            None => left.push(index),
        }
    }
    // The characters left, in their order, a character the shaper drew
    // in parts as the parts that found no glyph.
    let mut rest: Vec<char> = Vec::new();
    for at in (0..chars.len()).filter(|at| !taken[*at]) {
        let ids: Vec<u16> = left.iter().map(|index| glyphs[*index].0).collect();
        match drawn_in_parts(chars[at], &ids, &mut nominal) {
            Some((mut found, lost)) => {
                // From the last, so that a place in `left` stays true.
                found.sort_unstable_by_key(|part| std::cmp::Reverse(part.0));
                for (place, part) in found {
                    says[left.remove(place)].push(part);
                }
                rest.extend(lost);
            }
            None => rest.push(chars[at]),
        }
    }
    if let Some(&index) = left.first() {
        says[index] = rest.into_iter().collect();
    }
    (says, chars.into_iter().collect())
}

/// How the shaper drew `c` in parts with the glyphs `ids`: the glyphs
/// that the face's character map gives to a part, each with its part
/// and as a place in `ids`, and the parts that have no such glyph. The
/// shaper draws a character its face lacks, or that its script asks to
/// split, as the glyphs of its decomposition, with the parts the face
/// has whole kept whole: a Bengali vowel sign o as the signs e and aa,
/// a Thai sara am as nikhahit and sara aa, a `u` with a diaeresis and
/// a macron as the glyph of `u` with a diaeresis and a macron. A part
/// can be drawn in a form of its own, as the sign e that opens a
/// Bengali word: it is left for the glyph that has no character yet.
/// None for a character with no parts, or when no part has its glyph.
#[allow(clippy::type_complexity)]
fn drawn_in_parts(
    c: char,
    ids: &[u16],
    nominal: &mut impl FnMut(char) -> Option<u16>,
) -> Option<(Vec<(usize, char)>, Vec<char>)> {
    let mut parts: Vec<char> = Vec::new();
    unicode_normalization::char::decompose_compatible(c, |part| parts.push(part));
    if parts.len() < 2 {
        return None;
    }
    let mut found: Vec<(usize, char)> = Vec::new();
    let mut lost: Vec<char> = Vec::new();
    let mut at = 0;
    while at < parts.len() {
        // The longest run of parts from here that the face has whole.
        let mut whole = parts[at];
        let mut best = None;
        let mut end = at + 1;
        loop {
            let free = nominal(whole).and_then(|glyph| {
                (0..ids.len()).find(|place| {
                    ids[*place] == glyph && found.iter().all(|(used, _)| used != place)
                })
            });
            if let Some(place) = free {
                best = Some((place, whole, end));
            }
            let Some(joined) = parts
                .get(end)
                .and_then(|next| unicode_normalization::char::compose(whole, *next))
            else {
                break;
            };
            whole = joined;
            end += 1;
        }
        match best {
            Some((place, part, next)) => {
                found.push((place, part));
                at = next;
            }
            None => {
                lost.push(parts[at]);
                at += 1;
            }
        }
    }
    (!found.is_empty()).then_some((found, lost))
}

/// The mirror of the one character of `text`: None for a text of
/// several characters, and for a character that has no mirror. The
/// shaper draws a character of right-to-left text with the glyph of its
/// mirror, where the face has that glyph.
fn mirror_of(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let (c, None) = (chars.next()?, chars.next()) else {
        return None;
    };
    unicode_bidi_mirroring::get_mirrored(c)
}

/// How far the pen moves back before each glyph of a segment that
/// starts at `start`, in thousandths of the size, as the array of `TJ`
/// takes it. None where the pen is at the glyph's place already.
fn adjustments(ids: &[Shown], start: f32, size: f32) -> Vec<Option<f32>> {
    let mut pen = start;
    ids.iter()
        .map(|glyph| {
            let back = ((glyph.x - pen).abs() > 0.001).then(|| {
                let back = -(glyph.x - pen) * GLYPH_UNITS / size;
                pen = glyph.x;
                back
            });
            pen += glyph.width;
            back
        })
        .collect()
}

/// Whether the codes of a group spell its text as it stands: each says
/// something, and together they are `wanted`, byte for byte. Such a
/// group needs no span: `span_of` gives None for it, as equal texts
/// have equal decomposed forms.
fn spells<'a>(codes: impl Iterator<Item = &'a str>, wanted: &str) -> bool {
    let mut rest = wanted;
    for code in codes {
        match rest.strip_prefix(code) {
            Some(after) if !code.is_empty() => rest = after,
            _ => return false,
        }
    }
    rest.is_empty()
}

/// The glyphs of a group to write with an actual text, and that text:
/// None when the codes spell what the group is to say. `says` is what
/// the code of each glyph says, empty for a code that says nothing.
///
/// The glyphs at each end whose codes say their part are left out. A
/// reader that matches the codes of a span with its actual text gives
/// the last character twice when the last code says it too (MuPDF
/// 1.27, for a text that is not ASCII). A glyph whose code says
/// nothing is never left out: a reader gives such a code as a
/// character, the code read as one, and its actual text can be empty.
///
/// Codes that spell the group in its decomposed form need no span: a
/// letter typed composed and drawn in parts is then copied decomposed,
/// an equivalent text.
fn span_of(says: &[&str], wanted: &str) -> Option<(std::ops::Range<usize>, String)> {
    use unicode_normalization::UnicodeNormalization;
    if says.iter().all(|says| !says.is_empty()) && says.concat().nfd().eq(wanted.nfd()) {
        return None;
    }
    let (mut from, mut to, mut rest) = (0, says.len(), wanted);
    while to > from && !says[to - 1].is_empty() && rest.ends_with(says[to - 1]) {
        rest = &rest[..rest.len() - says[to - 1].len()];
        to -= 1;
    }
    while from < to && !says[from].is_empty() && rest.starts_with(says[from]) {
        rest = &rest[says[from].len()..];
        from += 1;
    }
    if from < to {
        return Some((from..to, rest.to_string()));
    }
    if rest.is_empty() {
        return None;
    }
    // Characters no glyph is left for go with the glyph before them,
    // or with the one after at the head of the group.
    if from > 0 {
        Some((from - 1..from, format!("{}{rest}", says[from - 1])))
    } else if to < says.len() {
        Some((to..to + 1, format!("{rest}{}", says[to])))
    } else {
        None
    }
}

/// Shows one segment. The glyphs are positioned by their shaped offsets
/// rather than by the reader's idea of the advances, so a line lands
/// where the layout put it whatever the font does with kerning.
///
/// A group written with its actual text is an array of its own between
/// `/Span <</ActualText ...>> BDC` and `EMC`: the pen goes on from one
/// array to the next, so the places are those of one array. The font
/// changes inside the text object where a glyph is of the other font
/// of its face, and the pen goes on there too.
fn show(content: &mut Content, segment: &Segment, ids: &Written, baseline: f32) {
    let (glyphs, mut spans) = (&ids.glyphs, ids.spans.iter().peekable());
    if glyphs.is_empty() {
        return;
    }
    let name = |mirror: bool| {
        let font = ids.fonts[usize::from(mirror)].map_or(0, |(_, number)| number);
        font_name(font)
    };
    let mut mirror = glyphs[0].mirror;
    content.begin_text();
    set_fill(content, segment.color);
    content.set_font(Name(name(mirror).as_bytes()), segment.size);
    content.set_text_matrix([1.0, 0.0, 0.0, 1.0, segment.x, baseline]);
    // The pen walks by the advances the reader will use, so a number
    // appears only where shaping put a glyph elsewhere.
    let backs = adjustments(glyphs, segment.x, segment.size);
    let mut at = 0;
    while at < glyphs.len() {
        let (to, actual) = match spans.peek() {
            Some((range, text)) if range.start == at => (range.end, Some(text.as_str())),
            Some((range, _)) => (range.start, None),
            None => (glyphs.len(), None),
        };
        if let Some(text) = actual {
            spans.next();
            content
                .begin_marked_content_with_properties(Name(b"Span"))
                .properties()
                .actual_text(TextStr(text));
        }
        // The glyphs of one font are one array.
        let mut from = at;
        while from < to {
            if glyphs[from].mirror != mirror {
                mirror = !mirror;
                content.set_font(Name(name(mirror).as_bytes()), segment.size);
            }
            let same = glyphs[from..to]
                .iter()
                .take_while(|glyph| glyph.mirror == mirror)
                .count();
            let mut positioned = content.show_positioned();
            let mut items = positioned.items();
            let end = from + same;
            for (glyph, back) in glyphs[from..end].iter().zip(&backs[from..end]) {
                if let Some(back) = back {
                    items.adjust(*back);
                }
                items.show(Str(&glyph.cid.to_be_bytes()));
            }
            items.finish();
            positioned.finish();
            from = end;
        }
        if actual.is_some() {
            content.end_marked_content();
        }
        at = to;
    }
    content.end_text();
}

/// A rectangle, rounded where the layout asked for it, stroked when it
/// carries an outline width and filled otherwise.
fn draw_rect(
    content: &mut Content,
    rect: &DecoRect,
    top: DocY,
    geometry: &PageGeometry,
    alphas: &mut Vec<u8>,
) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    content.save_state();
    if rect.color.a < 255 {
        if !alphas.contains(&rect.color.a) {
            alphas.push(rect.color.a);
        }
        content.set_parameters(Name(alpha_name(rect.color.a).as_bytes()));
    }
    let x0 = rect.x;
    let x1 = rect.x + rect.width;
    let y1 = device_y(rect.y, top, geometry);
    let y0 = device_y(rect.y + rect.height, top, geometry);
    let rt = rect
        .radius_top
        .min(rect.width / 2.0)
        .min(length_f32(rect.height / 2.0));
    let rb = rect
        .radius_bottom
        .min(rect.width / 2.0)
        .min(length_f32(rect.height / 2.0));
    content.move_to(x0, y1 - rt);
    if rt > 0.0 {
        content.cubic_to(
            x0,
            y1 - rt + rt * KAPPA,
            x0 + rt - rt * KAPPA,
            y1,
            x0 + rt,
            y1,
        );
    }
    content.line_to(x1 - rt, y1);
    if rt > 0.0 {
        content.cubic_to(
            x1 - rt + rt * KAPPA,
            y1,
            x1,
            y1 - rt + rt * KAPPA,
            x1,
            y1 - rt,
        );
    }
    content.line_to(x1, y0 + rb);
    if rb > 0.0 {
        content.cubic_to(
            x1,
            y0 + rb - rb * KAPPA,
            x1 - rb + rb * KAPPA,
            y0,
            x1 - rb,
            y0,
        );
    }
    content.line_to(x0 + rb, y0);
    if rb > 0.0 {
        content.cubic_to(
            x0 + rb - rb * KAPPA,
            y0,
            x0,
            y0 + rb - rb * KAPPA,
            x0,
            y0 + rb,
        );
    }
    content.close_path();
    if rect.stroke > 0.0 {
        set_stroke(content, rect.color);
        content.set_line_width(rect.stroke);
        content.stroke();
    } else {
        set_fill(content, rect.color);
        content.fill_nonzero();
    }
    content.restore_state();
}

/// The font program a PDF embeds for a face, with the glyphs of
/// `remapper`. A PDF holds no variable font and no CFF2 outlines. A
/// face that has axes is cut at `weight` on its weight axis, its other
/// axes where the file opens, as the shaper set it, and CFF2 outlines
/// come out as TrueType outlines. Any other face is subset as its file
/// is.
fn program(
    data: &[u8],
    index: u32,
    weight: Option<u16>,
    remapper: &GlyphRemapper,
) -> Result<Vec<u8>, subsetter::Error> {
    let cut = ttf_parser::Face::parse(data, index)
        .is_ok_and(|face| face.is_variable() || face.tables().cff2.is_some());
    if !cut {
        return subsetter::subset(data, index, remapper);
    }
    let at: Vec<(Tag, f32)> = weight
        .map(|weight| (Tag::new(b"wght"), f32::from(weight)))
        .into_iter()
        .collect();
    subsetter::subset_with_variations(data, index, &at, remapper)
}

/// Subsets one font and writes the four objects a CID font needs. The
/// embedded flavour follows the subset's own magic: TrueType outlines
/// ride a CIDFontType2 with FontFile2, CFF outlines a CIDFontType0 with
/// FontFile3, since a reader may reject the wrong pairing.
fn write_face(
    sink: &mut Sink,
    alloc: &mut Alloc,
    fonts: &FontStore,
    use_: &FaceUse,
    font: Embedded,
) -> Result<(), String> {
    let face = font.face;
    let system = SystemInfo {
        registry: Str(b"Adobe"),
        ordering: Str(b"Identity"),
        supplement: 0,
    };
    let name = font_name(use_.index);
    let gids: Vec<u16> = use_.remapper.remapped_gids().collect();

    let source = fonts
        .font_system
        .db()
        .with_face_data(face, |data, index| (data.to_vec(), index));
    let (data, index) = match source {
        Some(pair) => pair,
        None => {
            // The face's reference was handed out at registration; a
            // placeholder keeps the cross-reference table whole.
            let mut chunk = Chunk::new();
            chunk.indirect(use_.id).dict();
            sink.object(use_.id, &chunk);
            return Ok(());
        }
    };
    let cid_id = alloc.next();
    let descriptor_id = alloc.next();
    let data_id = alloc.next();
    let cmap_id = alloc.next();
    let subset = program(&data, index, font.weight, &use_.remapper).map_err(|err| {
        let family = fonts
            .font_system
            .db()
            .face(face)
            .and_then(|info| info.families.first().map(|(name, _)| name.clone()))
            .unwrap_or_else(|| name.clone());
        format!("cannot embed the font {family}: {err}")
    })?;
    let cff = subset.starts_with(b"OTTO");
    let parsed = ttf_parser::Face::parse(&data, index).ok();
    let scale = parsed
        .as_ref()
        .map(|f| GLYPH_UNITS / f.units_per_em() as f32)
        .unwrap_or(1.0);
    // The width `register` recorded for each code, the face's own
    // advance: `show` walked its pen by the same widths.
    let widths: Vec<f32> = (0..gids.len() as u16)
        .map(|cid| use_.width(cid).unwrap_or(0.0))
        .collect();

    let mut chunk = Chunk::new();
    chunk
        .type0_font(use_.id)
        .base_font(Name(name.as_bytes()))
        .encoding_predefined(Name(b"Identity-H"))
        .descendant_font(cid_id)
        .to_unicode(cmap_id);
    sink.object(use_.id, &chunk);

    let mut chunk = Chunk::new();
    let mut cid = chunk.cid_font(cid_id);
    cid.subtype(if cff {
        CidFontType::Type0
    } else {
        CidFontType::Type2
    })
    .base_font(Name(name.as_bytes()))
    .system_info(system)
    .font_descriptor(descriptor_id);
    // CIDToGIDMap belongs to Type2 alone; a CFF font maps through its
    // own charset, identity here since subset ids are dense from zero.
    if !cff {
        cid.cid_to_gid_map_predefined(Name(b"Identity"));
    }
    cid.widths().consecutive(0, widths.iter().copied());
    cid.finish();
    sink.object(cid_id, &chunk);

    let bbox = parsed.as_ref().map(|f| f.global_bounding_box());
    let mut chunk = Chunk::new();
    let mut descriptor = chunk.font_descriptor(descriptor_id);
    descriptor
        .name(Name(name.as_bytes()))
        .flags(FontFlags::SYMBOLIC)
        .italic_angle(parsed.as_ref().map(|f| f.italic_angle()).unwrap_or(0.0))
        .ascent(
            parsed
                .as_ref()
                .map(|f| f.ascender() as f32 * scale)
                .unwrap_or(800.0),
        )
        .descent(
            parsed
                .as_ref()
                .map(|f| f.descender() as f32 * scale)
                .unwrap_or(-200.0),
        )
        .stem_v(80.0);
    if cff {
        descriptor.font_file3(data_id);
    } else {
        descriptor.font_file2(data_id);
    }
    if let Some(bbox) = bbox {
        descriptor.bbox(Rect::new(
            bbox.x_min as f32 * scale,
            bbox.y_min as f32 * scale,
            bbox.x_max as f32 * scale,
            bbox.y_max as f32 * scale,
        ));
    }
    descriptor.finish();
    sink.object(descriptor_id, &chunk);

    let deflated = deflate(&subset);
    let mut chunk = Chunk::new();
    let mut stream = chunk.stream(data_id, &deflated);
    stream.filter(Filter::FlateDecode);
    if cff {
        // FontFile3 carrying a whole OpenType file declares itself.
        stream.pair(Name(b"Subtype"), Name(b"OpenType"));
    }
    stream.finish();
    sink.object(data_id, &chunk);

    // The pairs in the order of the codes, the order of `text`.
    let mut cmap = UnicodeCmap::new(Name(b"Custom"), system);
    for (cid, text) in use_.text.iter().enumerate() {
        let Some(text) = text else { continue };
        let cid = cid as u16;
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(one), None) => cmap.pair(cid, one),
            (Some(_), Some(_)) => cmap.pair_with_multiple(cid, text.chars()),
            _ => {}
        }
    }
    let mut chunk = Chunk::new();
    chunk
        .stream(cmap_id, &deflate(&cmap.finish()))
        .filter(Filter::FlateDecode);
    sink.object(cmap_id, &chunk);
    Ok(())
}

fn device_y(y: DocY, top: DocY, geometry: &PageGeometry) -> f32 {
    geometry.height - geometry.margin_y - relative_y(y, top)
}

fn set_fill(content: &mut Content, color: Rgba) {
    content.set_fill_rgb(
        color.r as f32 / 255.0,
        color.g as f32 / 255.0,
        color.b as f32 / 255.0,
    );
}

fn set_stroke(content: &mut Content, color: Rgba) {
    content.set_stroke_rgb(
        color.r as f32 / 255.0,
        color.g as f32 / 255.0,
        color.b as f32 / 255.0,
    );
}

fn font_name(index: usize) -> String {
    format!("F{index}")
}

fn alpha_name(alpha: u8) -> String {
    format!("GS{alpha}")
}

fn image_name(index: usize) -> String {
    format!("Im{index}")
}

fn deflate(data: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec_zlib(data, 6)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{Orientation, PageSize};

    /// The first font of the face a segment was written with.
    fn first_font(fonts: &[Option<(Embedded, usize)>; 2]) -> Embedded {
        fonts[0].expect("a glyph of the first font").0
    }

    /// `split` with a face whose character map gives `x` glyph 10, a
    /// combining macron glyph 11, the Arabic fatha glyph 12, the
    /// Devanagari letter ka glyph 13 and its vowel sign i glyph 14.
    fn says(group: &str, ids: &[u16]) -> Vec<String> {
        let shown: Vec<(u16, bool)> = ids.iter().map(|id| (*id, false)).collect();
        says_with(group, &shown).0
    }

    /// As `says`, each glyph with whether it is hidden, and with what
    /// the group is to say. The face also gives glyph 30 to the Bengali
    /// letter ra, 31 to its sign aa, 32 to its sign e and 33 to the
    /// Latin `u` with a diaeresis.
    fn says_with(group: &str, glyphs: &[(u16, bool)]) -> (Vec<String>, String) {
        split(group, glyphs, |c| match c {
            'x' => Some(10),
            '\u{304}' => Some(11),
            '\u{64e}' => Some(12),
            '\u{915}' => Some(13),
            '\u{93f}' => Some(14),
            '\u{e19}' => Some(20),
            '\u{e4d}' => Some(21),
            '\u{e49}' => Some(22),
            '\u{e32}' => Some(23),
            '\u{9b0}' => Some(30),
            '\u{9be}' => Some(31),
            '\u{9c7}' => Some(32),
            '\u{fc}' => Some(33),
            '\u{995}' => Some(34),
            _ => None,
        })
    }

    #[test]
    fn a_letter_and_its_mark_each_say_their_character() {
        assert_eq!(says("x\u{304}", &[10, 11]), ["x", "\u{304}"]);
    }

    /// The Arabic letter is drawn in a form the character map does not
    /// name, glyph 90: it says what its mark leaves.
    #[test]
    fn a_letter_in_a_form_of_its_own_says_what_its_mark_leaves() {
        assert_eq!(says("\u{643}\u{64e}", &[90, 12]), ["\u{643}", "\u{64e}"]);
        assert_eq!(says("\u{643}\u{64e}", &[12, 90]), ["\u{64e}", "\u{643}"]);
    }

    /// The vowel sign is drawn before its letter: each glyph still says
    /// its own character.
    #[test]
    fn glyphs_drawn_in_another_order_say_their_own_characters() {
        assert_eq!(says("\u{915}\u{93f}", &[14, 13]), ["\u{93f}", "\u{915}"]);
    }

    #[test]
    fn the_first_glyph_left_says_the_characters_left_and_the_others_nothing() {
        assert_eq!(says("ab\u{304}", &[90, 91, 11]), ["ab", "", "\u{304}"]);
    }

    #[test]
    fn a_character_with_no_glyph_left_is_in_no_code() {
        assert_eq!(says("x\u{200d}\u{304}", &[10, 11]), ["x", "\u{304}"]);
    }

    /// The Thai shaper draws sara am as nikhahit and sara aa, with the
    /// tone mark between them: each glyph says the character it is the
    /// glyph of, as its code does in any other word.
    #[test]
    fn sara_am_drawn_as_two_glyphs_gives_each_its_character() {
        assert_eq!(
            says("\u{e19}\u{e49}\u{e33}", &[20, 21, 22, 23]),
            ["\u{e19}", "\u{e4d}", "\u{e49}", "\u{e32}"]
        );
        // With the glyph of one part alone, it says that part, as its
        // code does elsewhere, and the other part is in no code.
        assert_eq!(says("\u{e19}\u{e33}", &[20, 23]), ["\u{e19}", "\u{e32}"]);
    }

    /// A Bengali vowel sign o is drawn as the signs e and aa, around
    /// its letter: each sign says its own character, as its code does
    /// after any other letter. The sign e that opens a word is drawn in
    /// a form of its own (glyph 93): it says the part that is left.
    #[test]
    fn a_vowel_sign_drawn_in_two_parts_gives_each_its_character() {
        let wanted = ["\u{9c7}", "\u{995}", "\u{9be}"];
        assert_eq!(says("\u{995}\u{9cb}", &[32, 34, 31]), wanted);
        assert_eq!(says("\u{995}\u{9cb}", &[93, 34, 31]), wanted);
        // No part has its glyph: the character stays whole.
        assert_eq!(
            says("\u{995}\u{9cb}", &[93, 34, 94]),
            ["\u{9cb}", "\u{995}", ""]
        );
    }

    /// A letter with two accents that the face lacks, drawn as the
    /// letter with its first accent, which the face has, and the second.
    #[test]
    fn a_letter_drawn_as_a_part_the_face_has_whole_and_a_mark() {
        assert_eq!(says("\u{1d6}", &[33, 11]), ["\u{fc}", "\u{304}"]);
    }

    /// A joiner inside a Bengali group is drawn as a hidden glyph: it
    /// says nothing and takes nothing, wherever it is among the glyphs,
    /// and the glyph of the form the joiner asked for (glyph 91) says
    /// its two characters.
    #[test]
    fn a_hidden_glyph_takes_no_character_of_a_visible_one() {
        let group = "\u{9b0}\u{200d}\u{9cd}\u{9af}\u{9be}";
        let (says, wanted) = says_with(group, &[(30, false), (5, true), (91, false), (31, false)]);
        assert_eq!(says, ["\u{9b0}", "", "\u{9cd}\u{9af}", "\u{9be}"]);
        assert_eq!(wanted, "\u{9b0}\u{9cd}\u{9af}\u{9be}");
        // The hidden glyph first, as in a right-to-left group of a
        // left-to-right line.
        let (says, wanted) = says_with("\u{644}\u{200d}", &[(5, true), (92, false)]);
        assert_eq!(says, ["", "\u{644}"]);
        assert_eq!(wanted, "\u{644}");
    }

    #[test]
    fn a_glyph_drawn_twice_says_one_character_each_time() {
        assert_eq!(
            says("x\u{304}\u{304}", &[10, 11, 11]),
            ["x", "\u{304}", "\u{304}"]
        );
    }

    /// `text` shaped in `family` and recorded as a run of a page, then
    /// drawn as a reader of the PDF draws it: the pen starts at the
    /// segment's place, moves back by each number `show` writes
    /// (`adjustments`), and moves on by the width the font records for
    /// each glyph. For each glyph written: where the reader puts it,
    /// where the layout put it, its code and the step back before it.
    /// Beside them, whether the shaper gave one glyph two widths,
    /// without which the places prove nothing.
    #[allow(clippy::type_complexity)]
    fn replayed(text: &str, family: &str) -> (Vec<(f32, f32, u16, Option<f32>)>, bool) {
        let mut fonts = FontStore::new();
        let mut builder = Builder::new();
        let color = Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let segments = shape_text(
            &mut fonts, text, family, 400, false, 11.0, 40.0, 0.0, 100.0, color,
        );
        let mut places = Vec::new();
        let mut first: HashMap<(FaceId, u16), f32> = HashMap::new();
        let mut varied = false;
        for segment in &segments {
            for glyph in &segment.glyphs {
                let seen = *first.entry((segment.face, glyph.id)).or_insert(glyph.width);
                varied |= (seen - glyph.width).abs() > 0.01;
            }
            let written = builder.register(&fonts, segment, text);
            let ids = written.glyphs;
            let use_ = &builder.faces[&first_font(&written.fonts)];
            let mut pen = segment.x;
            for (glyph, back) in ids.iter().zip(adjustments(&ids, segment.x, segment.size)) {
                if let Some(back) = back {
                    pen -= back * segment.size / GLYPH_UNITS;
                }
                places.push((pen, glyph.x, glyph.cid, back));
                pen += use_.width(glyph.cid).unwrap() * segment.size / GLYPH_UNITS;
            }
        }
        (places, varied)
    }

    /// Two glyphs drawn for one character that is neither's: the first
    /// says it and the second has nothing to say, so the second is
    /// written with an actual text, an empty one. What a code says is
    /// decided at its first use, nothing included: used alone later
    /// for its own character, the second is written with that
    /// character as its actual text.
    #[test]
    fn a_glyph_that_says_nothing_has_an_empty_actual_text() {
        let mut fonts = FontStore::new();
        let mut builder = Builder::new();
        let color = Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let family = crate::style::fonts::BODY_FAMILY;
        let shaped = shape_text(
            &mut fonts, "wz", family, 400, false, 11.0, 0.0, 0.0, 100.0, color,
        );
        let (face, w, z) = (
            shaped[0].face,
            shaped[0].glyphs[0].id,
            shaped[0].glyphs[1].id,
        );
        let segment = |ids: &[u16]| Segment {
            face,
            weight: 400,
            glyphs: ids
                .iter()
                .map(|id| Glyph {
                    id: *id,
                    x: 0.0,
                    width: 5.0,
                    start: 0,
                    end: 1,
                    rtl: false,
                })
                .collect(),
            size: 11.0,
            color,
            x: 0.0,
            baseline: 100.0,
        };
        let first = builder.register(&fonts, &segment(&[w, z]), "q");
        assert_eq!(first.spans, [(1..2, String::new())]);
        let second = builder.register(&fonts, &segment(&[z]), "z");
        assert_eq!(second.spans, [(0..1, "z".to_string())]);
        let use_ = &builder.faces[&Embedded {
            face,
            weight: None,
            mirror: false,
        }];
        assert_eq!(use_.said(first.glyphs[0].cid), Some("q"));
        assert_eq!(use_.said(first.glyphs[1].cid), Some(""));
    }

    /// A span holds the glyphs whose codes do not say their part, not
    /// the group: a reader that matches the codes of a span with its
    /// actual text gives the last character twice when the last code
    /// says it too. Here the code of the middle glyph says "k" since
    /// an earlier use, and the group is "wxz".
    #[test]
    fn a_span_leaves_out_the_glyphs_that_say_their_part() {
        let mut fonts = FontStore::new();
        let mut builder = Builder::new();
        let color = Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let family = crate::style::fonts::BODY_FAMILY;
        let shaped = shape_text(
            &mut fonts, "wkz", family, 400, false, 11.0, 0.0, 0.0, 100.0, color,
        );
        let face = shaped[0].face;
        let ids: Vec<u16> = shaped[0].glyphs.iter().map(|glyph| glyph.id).collect();
        let (w, k, z) = (ids[0], ids[1], ids[2]);
        let segment = |ids: &[u16], end: usize| Segment {
            face,
            weight: 400,
            glyphs: ids
                .iter()
                .map(|id| Glyph {
                    id: *id,
                    x: 0.0,
                    width: 5.0,
                    start: 0,
                    end,
                    rtl: false,
                })
                .collect(),
            size: 11.0,
            color,
            x: 0.0,
            baseline: 100.0,
        };
        builder.register(&fonts, &segment(&[k], 1), "k");
        let middle = builder.register(&fonts, &segment(&[w, k, z], 3), "wxz");
        assert_eq!(middle.spans, [(1..2, "x".to_string())]);
        // A character no glyph is left for goes with the glyph before.
        let lost = builder.register(&fonts, &segment(&[w, z], 3), "wxz");
        assert_eq!(lost.spans, [(0..1, "wx".to_string())]);
        // The same at the head of a group: with the glyph after.
        let head = builder.register(&fonts, &segment(&[w, z], 3), "xwz");
        assert_eq!(head.spans, [(0..1, "xw".to_string())]);
    }

    /// A letter typed composed and drawn in parts: its codes spell the
    /// decomposed form, an equivalent text, and no span is written. A
    /// span for the composed form would hold a last code that says the
    /// last character, which MuPDF then gives twice.
    #[test]
    fn codes_that_spell_the_decomposed_form_need_no_span() {
        // A Devanagari nnna and a sign below: the na, then the nukta
        // and the sign drawn as one glyph.
        assert_eq!(
            span_of(&["\u{928}", "\u{93c}\u{956}"], "\u{929}\u{956}"),
            None
        );
        // A glyph that says nothing still needs its span.
        assert!(span_of(&["\u{928}", "\u{93c}", ""], "\u{929}").is_some());
        // Another letter is not an equivalent text.
        assert!(span_of(&["\u{928}", "\u{93c}"], "\u{92a}").is_some());
    }

    /// Codes that say a group's text as it stands need no span, which is
    /// what `span_of` answers. A code that says nothing, another text,
    /// or the text in another form is left to `span_of`.
    #[test]
    fn codes_that_spell_the_text_as_it_stands_need_no_span() {
        let cases: [(&[&str], &str, bool); 8] = [
            (&["a"], "a", true),
            (&["fi"], "fi", true),
            (&["x", "\u{304}"], "x\u{304}", true),
            (&[" "], "\u{a0}", false),
            (&["a", ""], "a", false),
            (&["a"], "ab", false),
            (&["ab"], "a", false),
            (&["\u{928}", "\u{93c}\u{956}"], "\u{929}\u{956}", false),
        ];
        for (codes, wanted, spelled) in cases {
            assert_eq!(
                spells(codes.iter().copied(), wanted),
                spelled,
                "{codes:?} {wanted:?}"
            );
            if spelled {
                assert_eq!(span_of(codes, wanted), None, "{codes:?} {wanted:?}");
            }
        }
    }

    /// The pieces of a stretched arrow of a formula stand side by side
    /// with no character: they are glyphs drawn for no character, as
    /// one alone is, and record nothing. The last piece of a stretched
    /// double arrow is the glyph of the arrow itself, which says its
    /// character when it is typed later.
    #[test]
    fn the_pieces_of_a_formula_leave_their_codes_free() {
        let mut fonts = FontStore::new();
        let mut builder = Builder::new();
        let color = Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let family = crate::style::fonts::BODY_FAMILY;
        let shaped = shape_text(
            &mut fonts, "wz", family, 400, false, 11.0, 0.0, 0.0, 100.0, color,
        );
        let (face, w, z) = (
            shaped[0].face,
            shaped[0].glyphs[0].id,
            shaped[0].glyphs[1].id,
        );
        let segment = |ids: &[u16], end: usize| Segment {
            face,
            weight: 400,
            glyphs: ids
                .iter()
                .map(|id| Glyph {
                    id: *id,
                    x: 0.0,
                    width: 5.0,
                    start: 0,
                    end,
                    rtl: false,
                })
                .collect(),
            size: 11.0,
            color,
            x: 0.0,
            baseline: 100.0,
        };
        let pieces = builder.register(&fonts, &segment(&[w, z], 0), "");
        assert_eq!(pieces.glyphs.len(), 2);
        assert!(pieces.spans.is_empty(), "{:?}", pieces.spans);
        let typed = builder.register(&fonts, &segment(&[z], 1), "z");
        assert!(typed.spans.is_empty(), "{:?}", typed.spans);
        let use_ = &builder.faces[&Embedded {
            face,
            weight: None,
            mirror: false,
        }];
        assert_eq!(use_.said(typed.glyphs[0].cid), Some("z"));
        assert_eq!(use_.said(pieces.glyphs[0].cid), None);
    }

    /// A font file with `glyphs` glyphs and no more than the tables a
    /// reader needs to open it: `head`, with the long form of `loca`,
    /// `hhea` and `maxp`, and with `outlines` a `loca` table of one
    /// entry more than the glyphs and a `glyf` table. The table of
    /// tables is in the order of the tags.
    fn bare_font(glyphs: u16, outlines: bool) -> Vec<u8> {
        let mut head = vec![0; 54];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        head[50..52].copy_from_slice(&1u16.to_be_bytes());
        let mut maxp = vec![0, 0, 0x50, 0];
        maxp.extend(glyphs.to_be_bytes());
        let mut tables: Vec<(&[u8; 4], Vec<u8>)> = Vec::new();
        if outlines {
            tables.push((b"glyf", vec![0; 4]));
        }
        tables.push((b"head", head));
        tables.push((b"hhea", vec![0; 36]));
        if outlines {
            tables.push((b"loca", vec![0; (usize::from(glyphs) + 1) * 4]));
        }
        tables.push((b"maxp", maxp));
        let mut file = vec![0, 1, 0, 0];
        file.extend((tables.len() as u16).to_be_bytes());
        file.extend([0; 6]);
        let mut at = file.len() + 16 * tables.len();
        for (tag, data) in &tables {
            file.extend(*tag);
            file.extend([0; 4]);
            file.extend((at as u32).to_be_bytes());
            file.extend((data.len() as u32).to_be_bytes());
            at += data.len();
        }
        for (_, data) in &tables {
            file.extend(data);
        }
        file
    }

    /// A font of 65,535 glyphs, the most a font holds, has outlines.
    /// Its `loca` table has 65,536 entries, one more than ttf-parser
    /// counts, so the library reads no `glyf` of it: the export took
    /// such a font for one of pictures and left its text out of the
    /// file (Task 549). The font with one glyph fewer is the control,
    /// and a font with no table of outlines is still one of pictures.
    #[test]
    fn a_font_of_65535_glyphs_has_outlines() {
        for glyphs in [65_534, 65_535] {
            let data = bare_font(glyphs, true);
            let read = ttf_parser::Face::parse(&data, 0).expect("the font parses");
            assert_eq!(read.number_of_glyphs(), glyphs);
            assert!(
                !lacks_outlines(&data, 0),
                "{glyphs} glyphs: the file has a glyf table"
            );
        }
        assert!(
            lacks_outlines(&bare_font(65_535, false), 0),
            "no table of outlines"
        );
        assert!(!lacks_outlines(&[0; 64], 0), "a file that cannot be read");
    }

    /// The upright face of `family` that has a weight axis, where
    /// this machine has one: the face and the weight its file
    /// declares. A machine can also hold the family in files that are
    /// not variable, alone or beside the variable one.
    fn variable_face(fonts: &FontStore, family: &str) -> Option<(FaceId, u16)> {
        fonts
            .font_system
            .db()
            .faces()
            .filter(|face| {
                face.style == cosmic_text::fontdb::Style::Normal
                    && face.families.iter().any(|(name, _)| name == family)
            })
            .find_map(|face| weight_axis(fonts, face.id).map(|_| (face.id, face.weight.0)))
    }

    /// A face with no weight axis is one font of the PDF whatever
    /// weight the text asks. The second segment has the weight of a
    /// bold text that another family could not draw.
    #[test]
    fn a_face_with_no_weight_axis_is_one_font_at_each_weight() {
        let mut fonts = FontStore::new();
        let mut builder = Builder::new();
        let color = Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let family = crate::style::fonts::BODY_FAMILY;
        for weight in [400, 700] {
            let mut segments = shape_text(
                &mut fonts, "plain", family, 400, false, 11.0, 0.0, 0.0, 100.0, color,
            );
            assert_eq!(segments.len(), 1, "one face draws the word");
            segments[0].weight = weight;
            let written = builder.register(&fonts, &segments[0], "plain");
            assert_eq!(first_font(&written.fonts).weight, None);
        }
        assert_eq!(builder.faces.len(), 1);
    }

    /// A variable face is one font of the PDF per weight the shaper set
    /// it at, a weight past the axis held at its end, and each font
    /// records the advances of its weight. At the weight the file
    /// declares, the one a text in the family asks, plain letters need
    /// no step of the pen. The two other segments have the weight of a
    /// bolder text that another family could not draw. Checked on
    /// Montserrat where this machine has it: its axis ends at 900.
    #[test]
    fn a_variable_face_is_a_font_per_weight_with_the_advances_of_that_weight() {
        let mut fonts = FontStore::new();
        let family = "Montserrat";
        let Some((face, declared)) = variable_face(&fonts, family) else {
            eprintln!("no variable face of {family} on this machine: nothing checked");
            return;
        };
        let mut builder = Builder::new();
        let color = Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let advance_at = |fonts: &FontStore, weight: u16, glyph: u16| {
            let db = fonts.font_system.db();
            db.with_face_data(face, |data, index| {
                let mut read = ttf_parser::Face::parse(data, index).expect("the face parses");
                read.set_variation(WEIGHT, f32::from(weight))
                    .expect("a weight axis");
                let advance = read.glyph_hor_advance(ttf_parser::GlyphId(glyph));
                f32::from(advance.expect("an advance")) * GLYPH_UNITS
                    / f32::from(read.units_per_em())
            })
            .expect("the data of the face")
        };
        let mut widths = Vec::new();
        for (asked, kept) in [(declared, declared), (700, 700), (950, 900)] {
            let mut segments = shape_text(
                &mut fonts, "HHHHHH", family, declared, false, 11.0, 0.0, 0.0, 100.0, color,
            );
            assert_eq!(segments.len(), 1, "one face draws the word");
            if segments[0].face != face {
                eprintln!("the shaper draws {family} in another face: nothing checked");
                return;
            }
            segments[0].weight = asked;
            let segment = &segments[0];
            let written = builder.register(&fonts, segment, "HHHHHH");
            assert_eq!(
                first_font(&written.fonts).weight,
                Some(kept),
                "weight {asked}"
            );
            let recorded = builder.faces[&first_font(&written.fonts)]
                .width(written.glyphs[0].cid)
                .unwrap();
            let wanted = advance_at(&fonts, kept, segment.glyphs[0].id);
            assert!(
                (recorded - wanted).abs() < 0.001,
                "weight {asked}: the width recorded is {recorded}, the face says {wanted}"
            );
            widths.push(recorded);
            if asked == declared {
                let backs = adjustments(&written.glyphs, segment.x, segment.size);
                assert!(
                    backs.iter().all(Option::is_none),
                    "weight {asked}: the pen steps by {backs:?}"
                );
            }
        }
        assert_eq!(builder.faces.len(), 3, "a font per weight");
        assert!(
            widths[0] != widths[1] && widths[1] != widths[2],
            "the H has one advance at each weight: {widths:?}"
        );
    }

    /// The program embedded for a face with axes is a TrueType font
    /// that is no longer variable, with the letter as the face draws
    /// it at the weight: its advance and the box of its outline,
    /// within a unit of the font. Cantarell has CFF2 outlines, which
    /// the plain subset refuses. Checked where this machine has the
    /// families.
    #[test]
    fn the_program_of_a_variable_face_is_cut_at_its_weight() {
        struct NoPen;
        impl ttf_parser::OutlineBuilder for NoPen {
            fn move_to(&mut self, _: f32, _: f32) {}
            fn line_to(&mut self, _: f32, _: f32) {}
            fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
            fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
            fn close(&mut self) {}
        }
        let read = |face: &ttf_parser::Face, glyph: u16| {
            let glyph = ttf_parser::GlyphId(glyph);
            let edges = face.outline_glyph(glyph, &mut NoPen).expect("an outline");
            let advance = face.glyph_hor_advance(glyph).expect("an advance");
            [
                advance as i32,
                edges.x_min.into(),
                edges.y_min.into(),
                edges.x_max.into(),
                edges.y_max.into(),
            ]
        };
        let fonts = FontStore::new();
        for family in ["Montserrat", "Cantarell"] {
            let Some((face, _)) = variable_face(&fonts, family) else {
                eprintln!("no variable face of {family} on this machine: nothing checked");
                continue;
            };
            let db = fonts.font_system.db();
            let (data, index) = db
                .with_face_data(face, |data, index| (data.to_vec(), index))
                .expect("the data of the face");
            let mut source = ttf_parser::Face::parse(&data, index).expect("the face parses");
            let h = source.glyph_index('H').expect("an H").0;
            let mut remapper = GlyphRemapper::new();
            remapper.remap(0);
            let code = remapper.remap(h);
            let mut rights = Vec::new();
            for weight in [400, 700] {
                let made = program(&data, index, Some(weight), &remapper)
                    .unwrap_or_else(|err| panic!("{family} at {weight}: {err}"));
                assert!(
                    made.starts_with(&[0, 1, 0, 0]),
                    "{family}: TrueType outlines"
                );
                let cut = ttf_parser::Face::parse(&made, 0).expect("the program parses");
                assert!(
                    !cut.is_variable(),
                    "{family} at {weight}: no longer variable"
                );
                source
                    .set_variation(WEIGHT, f32::from(weight))
                    .expect("a weight axis");
                let (found, wanted) = (read(&cut, code), read(&source, h));
                assert!(
                    found.iter().zip(&wanted).all(|(a, b)| (a - b).abs() <= 1),
                    "{family} at {weight}: the H is {found:?}, the face draws {wanted:?}"
                );
                rights.push(found[3]);
            }
            assert!(
                rights[1] > rights[0],
                "{family}: the bold H is wider, {rights:?}"
            );
        }
    }

    /// Kerning gives one glyph several widths, and the font of the PDF
    /// records one: each glyph is still drawn where the layout put it.
    #[test]
    fn kerned_letters_are_drawn_where_the_layout_put_them() {
        let (places, varied) = replayed(
            "AVAVA WAWA To Tour rare Type AVAVA",
            crate::style::fonts::BODY_FAMILY,
        );
        assert!(varied, "no glyph of the text has two widths");
        assert!(places.len() > 20, "{} glyphs", places.len());
        for (reader, layout, cid, _) in &places {
            assert!(
                (reader - layout).abs() < 0.01,
                "code {cid}: the reader draws it at {reader}, the layout put it at {layout}"
            );
        }
    }

    /// Inside a word no step goes forward by more than a tenth of the
    /// size, which a reader takes for a space between two letters: the
    /// width of a code is the face's advance, not a kerned one that a
    /// first use left, and a kerned pair is a step back.
    #[test]
    fn a_kerned_pair_is_a_step_back_from_the_face_s_advance() {
        let (places, varied) = replayed("ToTheTypeAVAWATrTh", crate::style::fonts::BODY_FAMILY);
        assert!(varied, "no glyph of the text has two widths");
        let steps: Vec<f32> = places.iter().filter_map(|place| place.3).collect();
        assert!(!steps.is_empty(), "no kerned pair in the text");
        for back in steps {
            assert!(back > -100.0, "a step forward of {} thousandths", -back);
        }
    }

    /// A thin space the face lacks is drawn with the glyph of the
    /// space, at another width: whichever comes first, each is drawn
    /// where the layout put it, with the glyphs after it.
    #[test]
    fn a_space_at_another_width_is_drawn_where_the_layout_put_it() {
        for text in ["aa\u{2009}bb cc dd", "aa bb\u{2009}cc dd"] {
            let (places, varied) = replayed(text, crate::style::fonts::CODE_FAMILY);
            assert!(varied, "{text:?}: no glyph has two widths");
            assert_eq!(places.len(), 11, "{text:?}");
            for (reader, layout, cid, _) in &places {
                assert!(
                    (reader - layout).abs() < 0.01,
                    "{text:?}, code {cid}: the reader draws it at {reader}, the layout put it at {layout}"
                );
            }
        }
    }

    /// A height far down a huge file lands at its place on its page
    /// (Task 418).
    #[test]
    fn a_height_far_down_lands_at_its_place_on_the_page() {
        let g = PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0);
        let top: DocY = 33_554_432.0;
        assert_eq!(
            device_y(top + 100.25, top, &g),
            g.height - g.margin_y - 100.25
        );
    }

    /// The rectangle of a link is as high as the row its layout gave
    /// the run, under measures other than the standard ones too.
    #[test]
    fn the_rectangle_of_a_link_covers_its_row() {
        use crate::doc::markdown;
        use crate::export::paginate::paginate;
        use crate::layout::{layout, metrics, ViewConfig};

        let doc = markdown::parse("A [link](https://example.com) here.\n");
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(std::path::PathBuf::from("tests/fixtures"));
        let cfg = ViewConfig {
            body_size: 11.0,
            code_size: 9.0,
            print: true,
            measures: metrics::Measures {
                line: 2.0,
                gap: 2.0,
            },
            ..ViewConfig::default()
        };
        let g = PageGeometry::new(PageSize::A4, Orientation::Portrait, 11.0);
        let l = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            g.width,
        );
        let pages = paginate(&doc, &l, &g);
        let links = collect_links(&doc, &l, &pages[0], &g);
        assert_eq!(links.len(), 1);
        let [_, bottom, _, top] = links[0].rect;
        assert!(
            (top - bottom - 2.0 * 11.0).abs() < 0.01,
            "the rectangle is {} high, the row 22",
            top - bottom
        );
    }
}
