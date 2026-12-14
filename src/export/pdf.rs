//! Pages to PDF bytes. Rectangles become paths, runs become glyphs of a
//! subsetted CID font positioned where the layout put them, and every
//! sheet is filled with the theme background before anything else.

use std::collections::HashMap;

use cosmic_text::fontdb::ID as FaceId;
use cosmic_text::{CacheKey, CacheKeyFlags, SwashContent, Weight};
use pdf_writer::types::{
    ActionType, AnnotationType, CidFontType, FontFlags, SystemInfo, UnicodeCmap,
};
use pdf_writer::{Chunk, Content, Filter, Finish, Name, Rect, Ref, Str, TextStr};
use subsetter::GlyphRemapper;

use crate::doc::images::MediaCache;
use crate::doc::model::{BlockKind, Document};
use crate::export::paginate::Page;
use crate::export::{ExportSettings, PageGeometry};
use crate::layout::pool::{shape_text_data, SegmentData, TextJob};
use crate::layout::{length_f32, relative_y, DecoRect, DocY, LayoutDoc, TextRun};
use crate::style::fonts::FontStore;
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

/// A face the export needs, the glyphs it must carry, what they say and
/// how wide they are. The widths are the face's own advances, and
/// `show` steps the pen wherever the shaper put a glyph elsewhere.
struct FaceUse {
    remapper: GlyphRemapper,
    text: HashMap<u16, String>,
    widths: HashMap<u16, f32>,
    id: Ref,
    index: usize,
}

/// One glyph to write: its code in the subset of its face, where it
/// sits, and how far the reader's pen moves after it, which is the
/// width the font records for the code, not the width of this use.
struct Shown {
    cid: u16,
    x: f32,
    width: f32,
}

/// The glyphs of a segment to write, and the groups among them that
/// are written with their actual text: the glyphs of the group and
/// its characters.
struct Written {
    glyphs: Vec<Shown>,
    spans: Vec<(std::ops::Range<usize>, String)>,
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

/// One run of glyphs from a single face, ready to be shown.
struct Segment {
    face: FaceId,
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
    faces: Vec<FaceId>,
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
    faces: HashMap<FaceId, FaceUse>,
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
    face_queue: Option<Vec<FaceId>>,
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
            let mut ids: Vec<FaceId> = self.faces.keys().copied().collect();
            ids.sort_by_key(|face| self.faces[face].index);
            self.face_queue = Some(ids);
        }
        let queue = self.face_queue.as_ref().expect("just built");
        let Some(face) = queue.get(self.faces_written).copied() else {
            return Ok(false);
        };
        write_face(
            &mut self.sink,
            &mut self.alloc,
            fonts,
            &self.faces[&face],
            face,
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
        for image in &page.images {
            let Some(id) = self.image_object(&image.src, image.width, media) else {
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

        let mut used: Vec<FaceId> = Vec::new();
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
        used: &mut Vec<FaceId>,
        images: &mut Vec<(String, Ref)>,
    ) {
        let segments = match shaped {
            Some(data) => segments_from(data, run.size, run.color, run.baseline),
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
            if !used.contains(&segment.face) {
                used.push(segment.face);
            }
            let index = self.faces[&segment.face].index;
            let baseline = device_y(segment.baseline, top, geometry);
            show(content, &segment, &ids, index, baseline);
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
        used: &mut Vec<FaceId>,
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
            if !used.contains(&face) {
                used.push(face);
            }
            let index = self.faces[&face].index;
            let baseline = device_y(segment.baseline, page.top, geometry);
            show(content, &segment, &ids, index, baseline);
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
            .with_face_data(face, |data, index| {
                ttf_parser::Face::parse(data, index)
                    .map(|face| {
                        let tables = face.tables();
                        tables.glyf.is_none() && tables.cff.is_none() && tables.cff2.is_none()
                    })
                    .unwrap_or(false)
            })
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
        used: &mut Vec<FaceId>,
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
            if !used.contains(&segment.face) {
                used.push(segment.face);
            }
            let index = self.faces[&segment.face].index;
            show(content, segment, &ids, index, baseline);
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
    ///   shaper draws a space or a hyphen the face lacks with them;
    /// - any other code keeps the first text it is used with, and a
    ///   glyph that says nothing leaves its code free for a later use.
    ///
    /// A character the shaper drew as a space of no width (a soft
    /// hyphen, a zero-width joiner or non-joiner, a direction mark, the
    /// variation selector after a symbol) is not written: its code is
    /// the space's.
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
        let cache = &mut self.nominal;
        let mut nominal = |c: char| {
            *cache
                .entry((face, c))
                .or_insert_with(|| nominal_glyph(fonts, face, c))
        };
        let glyphs = &segment.glyphs;
        let (space, hyphen) = (nominal(' '), nominal('-'));
        // A character the shaper drew as a space of no width.
        let unseen = |glyph: &Glyph, own: &str| {
            glyph.width == 0.0
                && Some(glyph.id) == space
                && !own.is_empty()
                && !own.chars().all(char::is_whitespace)
        };
        // The glyphs to write, each with the characters it says, and
        // the groups they are of: the first of its glyphs in `said`,
        // their count, the characters its codes are to say, its
        // direction.
        let mut said: Vec<(usize, String)> = Vec::with_capacity(glyphs.len());
        let mut groups: Vec<(usize, usize, String, bool)> = Vec::new();
        let mut at = 0;
        while at < glyphs.len() {
            let (start, end) = (glyphs[at].start, glyphs[at].end);
            let mut to = at + 1;
            while to < glyphs.len() && glyphs[to].start == start && glyphs[to].end == end {
                to += 1;
            }
            let group = &text[start..end];
            let first = said.len();
            let parts = if to - at == 1 {
                vec![group.to_string()]
            } else {
                let ids: Vec<u16> = glyphs[at..to].iter().map(|glyph| glyph.id).collect();
                split(group, &ids, &mut nominal)
            };
            // The codes of the group are to say its characters, but
            // those of a glyph that is not written.
            let mut wanted = group.to_string();
            for (offset, own) in parts.into_iter().enumerate() {
                if unseen(&glyphs[at + offset], &own) {
                    for c in own.chars() {
                        if let Some(index) = wanted.find(c) {
                            wanted.remove(index);
                        }
                    }
                } else {
                    said.push((at + offset, own));
                }
            }
            let rtl = glyphs[at..to].iter().any(|glyph| glyph.rtl);
            groups.push((first, said.len() - first, wanted, rtl));
            at = to;
        }
        if said.is_empty() {
            return Written {
                glyphs: Vec::new(),
                spans: Vec::new(),
            };
        }
        let count = self.faces.len();
        let alloc = &mut self.alloc;
        let entry = self.faces.entry(face).or_insert_with(|| FaceUse {
            remapper: GlyphRemapper::new(),
            text: HashMap::new(),
            widths: HashMap::new(),
            id: alloc.next(),
            index: count,
        });
        let shown: Vec<Shown> = said
            .into_iter()
            .map(|(index, own)| {
                let glyph = &glyphs[index];
                let cid = entry.remapper.remap(glyph.id);
                let says = if Some(glyph.id) == space {
                    " ".to_string()
                } else if Some(glyph.id) == hyphen {
                    "-".to_string()
                } else {
                    own
                };
                if !says.is_empty() {
                    entry.text.entry(cid).or_insert(says);
                }
                // The font records one width for a code, and the
                // reader's pen moves by it at each use. It is the
                // face's own advance, so a kerned pair is a small step
                // back from it: a width taken from a use could be a
                // kerned one, and the step forward at the next use
                // reads as a space between two letters.
                let recorded = *entry.widths.entry(cid).or_insert_with(|| {
                    face_advance(fonts, face, glyph.id)
                        .unwrap_or(glyph.width * GLYPH_UNITS / segment.size)
                });
                Shown {
                    cid,
                    x: glyph.x,
                    width: recorded * segment.size / GLYPH_UNITS,
                }
            })
            .collect();
        let spans = groups
            .into_iter()
            .filter_map(|(first, count, wanted, rtl)| {
                if rtl || count == 0 || wanted.is_empty() {
                    return None;
                }
                let range = first..first + count;
                let read: String = shown[range.clone()]
                    .iter()
                    .filter_map(|glyph| entry.text.get(&glyph.cid))
                    .map(String::as_str)
                    .collect();
                (read != wanted).then_some((range, wanted))
            })
            .collect();
        Written {
            glyphs: shown,
            spans,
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
        let mut ids: Vec<FaceId> = faces.keys().copied().collect();
        ids.sort_by_key(|face| faces[face].index);
        ids
    });
    for face in face_ids.iter().skip(faces_written) {
        write_face(&mut sink, &mut alloc, fonts, &faces[face], *face)?;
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
    let text = lay.run_text(doc, run).to_string();
    let family = lay.run_family(run).to_string();
    shape_text(
        fonts,
        &text,
        &family,
        run.weight,
        run.italic,
        run.size,
        run.x,
        run.width,
        run.baseline,
        run.color,
    )
}

/// Wraps pooled segment data into segments with the run's paint state.
fn segments_from(data: Vec<SegmentData>, size: f32, color: Rgba, baseline: DocY) -> Vec<Segment> {
    data.into_iter()
        .map(|segment| Segment {
            face: segment.face,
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

/// Shapes free text the way layout shaped it, for runs and for the page
/// number, which has no run at all.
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
        family: family.to_string(),
        weight,
        italic,
        size,
        x,
        width,
    };
    segments_from(shape_text_data(fonts, &job), size, color, baseline)
}

/// The advance the face records for a glyph, in thousandths of the
/// size. None for a face that cannot be read or has no advance for it.
fn face_advance(fonts: &FontStore, face: FaceId, glyph: u16) -> Option<f32> {
    fonts
        .font_system
        .db()
        .with_face_data(face, |data, index| {
            let face = ttf_parser::Face::parse(data, index).ok()?;
            let advance = face.glyph_hor_advance(ttf_parser::GlyphId(glyph))?;
            Some(f32::from(advance) * GLYPH_UNITS / f32::from(face.units_per_em()))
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

/// A character the Thai and the Lao shapers draw as the glyphs of two
/// other characters: sara am, as nikhahit and sara aa.
const DRAWN_AS_TWO: [(char, [char; 2]); 2] = [
    ('\u{e33}', ['\u{e4d}', '\u{e32}']),
    ('\u{eb3}', ['\u{ecd}', '\u{eb2}']),
];

/// The characters each glyph of a group says, for the glyphs `ids`
/// drawn together for the characters of `group`. A glyph that the
/// face's character map gives to a character of the group not yet
/// taken says that character: a letter and its mark, each with its
/// glyph. A character drawn as the glyphs of two others gives each of
/// them its own (`DRAWN_AS_TWO`): the code of such a glyph says that
/// character wherever else it is used. The first glyph left says the
/// characters left, in their order: a letter in a form the shaper
/// chose, with what joined it. Any other glyph says nothing, and
/// characters left with no glyph are in no code.
fn split(group: &str, ids: &[u16], mut nominal: impl FnMut(char) -> Option<u16>) -> Vec<String> {
    let chars: Vec<char> = group.chars().collect();
    let mut taken = vec![false; chars.len()];
    let mut says = vec![String::new(); ids.len()];
    let mut left: Vec<usize> = Vec::new();
    for (index, id) in ids.iter().enumerate() {
        let own = (0..chars.len()).find(|&at| !taken[at] && nominal(chars[at]) == Some(*id));
        match own {
            Some(at) => {
                taken[at] = true;
                says[index].push(chars[at]);
            }
            None => left.push(index),
        }
    }
    for at in 0..chars.len() {
        let parts = DRAWN_AS_TWO.iter().find(|(whole, _)| *whole == chars[at]);
        let Some((_, [one, other])) = parts.filter(|_| !taken[at]) else {
            continue;
        };
        let find = |part: char, left: &[usize], nominal: &mut dyn FnMut(char) -> Option<u16>| {
            let glyph = nominal(part)?;
            left.iter().position(|index| ids[*index] == glyph)
        };
        let Some(first) = find(*one, &left, &mut nominal) else {
            continue;
        };
        let glyph = left.remove(first);
        match find(*other, &left, &mut nominal) {
            Some(second) => {
                says[glyph].push(*one);
                says[left.remove(second)].push(*other);
                taken[at] = true;
            }
            None => left.insert(first, glyph),
        }
    }
    if let Some(&index) = left.first() {
        says[index] = chars
            .iter()
            .zip(&taken)
            .filter(|(_, taken)| !**taken)
            .map(|(c, _)| *c)
            .collect();
    }
    says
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

/// Shows one segment. The glyphs are positioned by their shaped offsets
/// rather than by the reader's idea of the advances, so a line lands
/// where the layout put it whatever the font does with kerning.
///
/// A group written with its actual text is an array of its own between
/// `/Span <</ActualText ...>> BDC` and `EMC`: the pen goes on from one
/// array to the next, so the places are those of one array.
fn show(content: &mut Content, segment: &Segment, ids: &Written, index: usize, baseline: f32) {
    let (glyphs, mut spans) = (&ids.glyphs, ids.spans.iter().peekable());
    if glyphs.is_empty() {
        return;
    }
    let name = font_name(index);
    content.begin_text();
    set_fill(content, segment.color);
    content.set_font(Name(name.as_bytes()), segment.size);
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
        let mut positioned = content.show_positioned();
        let mut items = positioned.items();
        for (glyph, back) in glyphs[at..to].iter().zip(&backs[at..to]) {
            if let Some(back) = back {
                items.adjust(*back);
            }
            items.show(Str(&glyph.cid.to_be_bytes()));
        }
        items.finish();
        positioned.finish();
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

/// Subsets one face and writes the four objects a CID font needs. The
/// embedded flavour follows the subset's own magic: TrueType outlines
/// ride a CIDFontType2 with FontFile2, CFF outlines a CIDFontType0 with
/// FontFile3, since a reader may reject the wrong pairing.
fn write_face(
    sink: &mut Sink,
    alloc: &mut Alloc,
    fonts: &FontStore,
    use_: &FaceUse,
    face: FaceId,
) -> Result<(), String> {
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
    let subset = subsetter::subset(&data, index, &use_.remapper).map_err(|err| {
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
    // Widths as the shaper measured them, so the pen the content stream
    // walks and the pen the reader walks are the same pen.
    let widths: Vec<f32> = (0..gids.len() as u16)
        .map(|cid| use_.widths.get(&cid).copied().unwrap_or(0.0))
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

    // Pairs in cid order, so the cmap's bytes never depend on the map's
    // hashing.
    let mut cmap = UnicodeCmap::new(Name(b"Custom"), system);
    let mut pairs: Vec<(&u16, &String)> = use_.text.iter().collect();
    pairs.sort_unstable();
    for (cid, text) in pairs {
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(one), None) => cmap.pair(*cid, one),
            (Some(_), Some(_)) => cmap.pair_with_multiple(*cid, text.chars()),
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

    /// `split` with a face whose character map gives `x` glyph 10, a
    /// combining macron glyph 11, the Arabic fatha glyph 12, the
    /// Devanagari letter ka glyph 13 and its vowel sign i glyph 14.
    fn says(group: &str, ids: &[u16]) -> Vec<String> {
        split(group, ids, |c| match c {
            'x' => Some(10),
            '\u{304}' => Some(11),
            '\u{64e}' => Some(12),
            '\u{915}' => Some(13),
            '\u{93f}' => Some(14),
            '\u{e19}' => Some(20),
            '\u{e4d}' => Some(21),
            '\u{e49}' => Some(22),
            '\u{e32}' => Some(23),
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
        // With one of the two glyphs alone, the rule of the glyph left.
        assert_eq!(says("\u{e19}\u{e33}", &[20, 23]), ["\u{e19}", "\u{e33}"]);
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
            let ids = builder.register(&fonts, segment, text).glyphs;
            let widths = &builder.faces[&segment.face].widths;
            let mut pen = segment.x;
            for (glyph, back) in ids.iter().zip(adjustments(&ids, segment.x, segment.size)) {
                if let Some(back) = back {
                    pen -= back * segment.size / GLYPH_UNITS;
                }
                places.push((pen, glyph.x, glyph.cid, back));
                pen += widths[&glyph.cid] * segment.size / GLYPH_UNITS;
            }
        }
        (places, varied)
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
