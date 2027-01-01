//! Image loading and caching. Paths resolve against the document's
//! directory; failures yield None and render as placeholders. Layout
//! asks sizes, answered from headers without a decode; paint asks
//! pixels, decoded on demand and held under one memory budget for
//! every kind of image, the least recently used leaving first. A
//! remote image comes from the fetch cache when it is there, a day-old
//! copy included, and the fetch that fills or refreshes the cache runs
//! on its own thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use image::RgbaImage;

use crate::doc::fetch;
use crate::layout::diagram::Kept;

/// A local source's path: relative ones resolve against the document's
/// folder. None for a remote source, which the cache's fetch path owns.
fn local_path(doc_dir: &Path, src: &str) -> Option<PathBuf> {
    if src.starts_with("http://") || src.starts_with("https://") {
        return None;
    }
    Some(if Path::new(src).is_absolute() {
        PathBuf::from(src)
    } else {
        doc_dir.join(src)
    })
}

fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

/// Reads a local image into pixels. The result is held to the long-side
/// cap.
pub fn load(doc_dir: &Path, src: &str) -> Option<RgbaImage> {
    let path = local_path(doc_dir, src)?;
    if is_svg_path(&path) {
        let bytes = std::fs::read(path).ok()?;
        return load_svg(&bytes).map(capped);
    }
    image::open(path)
        .ok()
        .map(|dynamic| capped(dynamic.to_rgba8()))
}

/// A local image's stored size from its header alone, no pixel decoded:
/// the raster header, or the parsed tree for svg, held to the cap the
/// way the pixels will be. None when the file cannot be read.
fn local_dimensions(doc_dir: &Path, src: &str) -> Option<(u32, u32)> {
    let path = local_path(doc_dir, src)?;
    let (w, h) = if is_svg_path(&path) {
        svg_size(&std::fs::read(path).ok()?)?
    } else {
        image::ImageReader::open(path)
            .ok()?
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?
    };
    Some(capped_size(w, h))
}

/// The longest side a stored original may have. A camera photograph
/// decodes to hundreds of megabytes of pixels that no column is ever
/// wide enough to show; held to this, one never fills the budget alone.
const LONG_SIDE_CAP: u32 = 4096;

/// The size an image of `w` by `h` is stored at: shrunk so its long
/// side is at most the cap, aspect kept, or as it is within the cap.
fn capped_size(w: u32, h: u32) -> (u32, u32) {
    let long = w.max(h);
    if long <= LONG_SIDE_CAP {
        return (w, h);
    }
    let scale = |side: u32| {
        let scaled = u64::from(side) * u64::from(LONG_SIDE_CAP) + u64::from(long) / 2;
        ((scaled / u64::from(long)) as u32).max(1)
    };
    (scale(w), scale(h))
}

/// The image at its stored size. A box filter is enough for the shrink:
/// layout resizes the stored pixels again to the column.
fn capped(image: RgbaImage) -> RgbaImage {
    let (w, h) = capped_size(image.width(), image.height());
    if (w, h) == image.dimensions() {
        return image;
    }
    image::imageops::thumbnail(&image, w, h)
}

/// An SVG read with the fonts its text is drawn in, for its pixels in
/// the window and for its drawing in a PDF.
fn svg_tree(bytes: &[u8]) -> Option<resvg::usvg::Tree> {
    // Enumerating the system fonts costs a noticeable pause and SVGs
    // decode on the layout path, so the database is built exactly once.
    static FONTDB: std::sync::OnceLock<Arc<resvg::usvg::fontdb::Database>> =
        std::sync::OnceLock::new();
    let fontdb = Arc::clone(FONTDB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        // The embedded faces answer the generic CSS families, so an
        // SVG's text renders the same on every machine instead of
        // depending on which platform names happen to exist.
        for bytes in crate::style::fonts::EMBEDDED {
            db.load_font_data(bytes.to_vec());
        }
        db.set_serif_family(crate::style::fonts::BODY_FAMILY);
        db.set_sans_serif_family(crate::style::fonts::BODY_FAMILY);
        db.set_cursive_family(crate::style::fonts::BODY_FAMILY);
        db.set_fantasy_family(crate::style::fonts::BODY_FAMILY);
        db.set_monospace_family(crate::style::fonts::CODE_FAMILY);
        Arc::new(db)
    }));
    let options = resvg::usvg::Options {
        fontdb,
        ..Default::default()
    };
    resvg::usvg::Tree::from_data(bytes, &options).ok()
}

/// Rasterizes an SVG at its intrinsic size. Uses resvg's own tiny-skia
/// pixmap and demultiplies into straight-alpha RGBA for the blit path.
fn load_svg(bytes: &[u8]) -> Option<RgbaImage> {
    let tree = svg_tree(bytes)?;
    let size = tree.size().to_int_size();
    let (width, height) = (size.width().max(1), size.height().max(1));
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    let mut img = RgbaImage::new(width, height);
    for (target, px) in img.as_chunks_mut::<4>().0.iter_mut().zip(pixmap.pixels()) {
        let c = px.demultiply();
        target.copy_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Some(img)
}

/// Wakes the event loop when a background fetch lands.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Where background decodes land: a key and its pixels, None for a
/// failure that should pin a placeholder.
pub type ImageSink = Arc<dyn Fn(String, Option<RgbaImage>) + Send + Sync>;

/// A book image's stored source: bytes still encoded, markup still
/// text, enough to decode on demand.
#[derive(Clone, Debug)]
pub enum BookSource {
    Raster(Vec<u8>),
    Svg(String),
    /// A raw deflate stream around the encoded image, as a zip entry
    /// stores it; it stays compressed until a decode asks, so opening a
    /// deflated comic never inflates the whole book.
    Deflated(Vec<u8>),
}

/// The most a single deflated image may inflate to.
const INFLATE_CEILING: usize = 1 << 28;

/// How much of a deflated image inflates for a header probe; every
/// raster header sits well inside it.
const PROBE_WINDOW: usize = 1 << 18;

/// The head of a raw deflate stream, up to `limit` bytes: whatever
/// inflated cleanly when the stream is short, the filled window when it
/// is not.
fn inflate_head(raw: &[u8], limit: usize) -> Vec<u8> {
    match miniz_oxide::inflate::decompress_to_vec_with_limit(raw, limit) {
        Ok(bytes) => bytes,
        Err(err) => err.output,
    }
}

/// Decodes a stored source into pixels.
pub fn decode_source(source: &BookSource) -> Option<RgbaImage> {
    match source {
        BookSource::Raster(bytes) => decode(bytes),
        BookSource::Svg(markup) => decode(markup.as_bytes()),
        BookSource::Deflated(raw) => {
            let bytes =
                miniz_oxide::inflate::decompress_to_vec_with_limit(raw, INFLATE_CEILING).ok()?;
            decode(&bytes)
        }
    }
}

/// Pixel dimensions from a source's header alone, no pixel decoded:
/// the raster header for image files, the parsed tree for svg. The svg
/// parse takes no font database; the canvas size never depends on text.
/// An svg's canvas size from its parsed tree, no font database: the
/// canvas never depends on text.
fn svg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let options = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(bytes, &options).ok()?;
    let size = tree.size().to_int_size();
    Some((size.width().max(1), size.height().max(1)))
}

pub fn probe_source(source: &BookSource) -> Option<(u32, u32)> {
    fn raster_size(bytes: &[u8]) -> Option<(u32, u32)> {
        image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()
    }
    match source {
        BookSource::Svg(markup) => svg_size(markup.as_bytes()),
        BookSource::Raster(bytes) if looks_svg(bytes) => svg_size(bytes),
        BookSource::Raster(bytes) => raster_size(bytes),
        // A few KB cover almost every header; the wide window only pays
        // for the rare image whose metadata pushes the header deep.
        BookSource::Deflated(raw) => raster_size(&inflate_head(raw, 1 << 13))
            .or_else(|| raster_size(&inflate_head(raw, PROBE_WINDOW))),
    }
}

/// What a drained batch of arrivals asks of the caller; a batch takes
/// the strongest answer among its arrivals.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub enum Folded {
    Nothing,
    /// Pixels for sizes already known: the band repaints.
    Repaint,
    /// A size that was unknown until now: layout runs again.
    Relayout,
}

/// One stored book image: its encoded source and header dimensions.
struct BookImage {
    source: BookSource,
    dims: (u32, u32),
}

/// The budget for decoded originals of every kind, about twenty
/// screenshots: enough that the visible region and zoom stay warm,
/// small enough that a book or a page of photographs never holds every
/// original at once.
const BUDGET: usize = 64 << 20;

fn rgba_bytes(image: &RgbaImage) -> usize {
    image.width() as usize * image.height() as usize * 4
}

/// A handful of decode threads behind one queue. Dropping the pool
/// closes the queue; workers drain what remains and exit on their own.
struct DecodePool {
    sender: std::sync::mpsc::Sender<(String, BookSource)>,
}

impl DecodePool {
    fn spawn(sink: ImageSink) -> DecodePool {
        let (sender, receiver) = std::sync::mpsc::channel::<(String, BookSource)>();
        let receiver = Arc::new(Mutex::new(receiver));
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8);
        for _ in 0..workers {
            let receiver = Arc::clone(&receiver);
            let sink = Arc::clone(&sink);
            std::thread::spawn(move || loop {
                let job = receiver.lock().expect("decode queue").recv();
                match job {
                    Ok((key, source)) => {
                        let image = decode_source(&source);
                        sink(key, image);
                    }
                    Err(_) => break,
                }
            });
        }
        DecodePool { sender }
    }

    fn send(&self, jobs: Vec<(String, BookSource)>) {
        for job in jobs {
            let _ = self.sender.send(job);
        }
    }
}

/// Whether bytes read as markup rather than a raster header.
fn looks_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(512)];
    std::str::from_utf8(head).is_ok_and(|t| {
        t.trim_start_matches('\u{feff}')
            .trim_start()
            .starts_with('<')
    })
}

/// Decodes fetched bytes: SVG when the head looks like XML, raster
/// otherwise. The result is held to the long-side cap.
pub fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    if looks_svg(bytes) {
        load_svg(bytes)
    } else {
        image::load_from_memory(bytes)
            .ok()
            .map(|dynamic| dynamic.to_rgba8())
    }
    .map(capped)
}

/// A remote source with a fetch in flight, or one that gave up. A
/// pending source may already have pixels on screen: the day-old copy
/// the fetch is refreshing.
enum RemoteState {
    Pending,
    Failed,
}

/// A book image source with its key and header dimensions, as the
/// walker hands them over.
pub type SourceEntry = (String, BookSource, Option<(u32, u32)>);

/// Where the walker's image sources land, ahead of any pixel.
pub type SourceSink = Arc<dyn Fn(Vec<SourceEntry>) + Send + Sync>;

/// One queued arrival from a background thread, folded in by the main
/// thread in queue order, so a source always lands before its pixels.
enum Arrival {
    Pixels(String, Option<RgbaImage>),
    Sources(Vec<SourceEntry>),
}

/// Results queued by background threads until the main thread folds
/// them in.
type Arrivals = Arc<Mutex<Vec<Arrival>>>;

pub struct MediaCache {
    doc_dir: PathBuf,
    cache_dir: Option<PathBuf>,
    originals: HashMap<String, Option<RgbaImage>>,
    scaled: HashMap<(String, u32, u32), Vec<u8>>,
    remote: HashMap<String, RemoteState>,
    /// Book image sources by key: sizes answer from here, pixels decode
    /// on demand.
    book: HashMap<String, BookImage>,
    /// Book keys with a decode in flight, so a repaint asks only once.
    decoding: std::collections::HashSet<String>,
    /// Local images' header sizes, so layout never decodes one; None
    /// for a file whose header does not read.
    sizes: HashMap<String, Option<(u32, u32)>>,
    /// Decoded originals by recency, oldest first, and their byte total
    /// against the budget. Every kind is listed: a book image decodes
    /// again from its stored source, a local one reads its file again,
    /// a remote one comes back from the fetch cache.
    lru: Vec<String>,
    lru_bytes: usize,
    budget: usize,
    /// The on-demand decode pool, spawned on first use and living with
    /// the cache; dropping the cache closes its queue.
    pool: Option<DecodePool>,
    arrivals: Arrivals,
    waker: Option<Waker>,
    /// Set by `offline`: no fetch is started.
    offline: bool,
    /// The diagrams of the document's `mermaid` blocks.
    diagrams: Kept,
}

impl MediaCache {
    pub fn new(doc_dir: PathBuf) -> MediaCache {
        Self::with_cache_dir(doc_dir, fetch::cache_dir())
    }

    /// The disk cache location is injectable so tests never touch the
    /// user's real cache.
    pub fn with_cache_dir(doc_dir: PathBuf, cache_dir: Option<PathBuf>) -> MediaCache {
        MediaCache {
            doc_dir,
            cache_dir,
            originals: HashMap::new(),
            scaled: HashMap::new(),
            remote: HashMap::new(),
            book: HashMap::new(),
            decoding: std::collections::HashSet::new(),
            sizes: HashMap::new(),
            lru: Vec::new(),
            lru_bytes: 0,
            budget: BUDGET,
            pool: None,
            arrivals: Arc::new(Mutex::new(Vec::new())),
            waker: None,
            offline: false,
            diagrams: Kept::default(),
        }
    }

    /// A cache for tests: no cache folder and no fetch, so an online
    /// picture stays a placeholder and a test gives the same result
    /// with or without the network, whatever the user's cache holds.
    pub fn offline(doc_dir: PathBuf) -> MediaCache {
        MediaCache {
            offline: true,
            ..Self::with_cache_dir(doc_dir, None)
        }
    }

    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Adopts book image sources: bytes and header dimensions per key.
    /// A source whose header did not read pins the placeholder.
    pub fn adopt(&mut self, sources: Vec<SourceEntry>) {
        for (key, source, dims) in sources {
            match dims {
                Some(dims) => {
                    self.book.insert(key, BookImage { source, dims });
                }
                None => {
                    self.originals.insert(key, None);
                }
            }
        }
    }

    /// Pins pixels that have no file and no source to decode again: an
    /// icon of the help page. They stay out of the budget's list, since
    /// pixels that left could not come back. A key pinned again takes
    /// the new pixels.
    pub fn pin(&mut self, key: String, image: RgbaImage) {
        self.drop_original(&key);
        self.scaled.retain(|(src, _, _), _| src != &key);
        self.originals.insert(key, Some(image));
    }

    /// Lands decoded pixels under the budget: the newest original joins
    /// the recency list and the oldest leave until the total fits. A
    /// None pins the placeholder and costs nothing.
    fn adopt_pixels(&mut self, key: String, image: Option<RgbaImage>) {
        self.drop_original(&key);
        if let Some(image) = &image {
            self.lru_bytes += rgba_bytes(image);
            self.lru.push(key.clone());
        }
        self.originals.insert(key, image);
        while self.lru_bytes > self.budget && self.lru.len() > 1 {
            let oldest = self.lru[0].clone();
            self.drop_original(&oldest);
        }
    }

    fn drop_original(&mut self, key: &str) {
        let Some(position) = self.lru.iter().position(|k| k == key) else {
            return;
        };
        self.lru.remove(position);
        if let Some(Some(image)) = self.originals.remove(key) {
            self.lru_bytes -= rgba_bytes(&image);
        }
    }

    /// Marks a decoded original as just used.
    fn touch(&mut self, key: &str) {
        if let Some(position) = self.lru.iter().position(|k| k == key) {
            let key = self.lru.remove(position);
            self.lru.push(key);
        }
    }

    /// Decodes a book image now, for the export pass that reads pixels
    /// synchronously; a warm or non-book key is untouched.
    pub fn warm(&mut self, src: &str) {
        if self.originals.contains_key(src) || !self.book.contains_key(src) {
            return;
        }
        let image = decode_source(&self.book[src].source);
        self.adopt_pixels(src.to_string(), image);
    }

    /// Queues a book image's decode ahead of paint, for the pages
    /// around a comic viewport; a warm or non-book key is untouched.
    pub fn prefetch(&mut self, src: &str) {
        if self.originals.contains_key(src) || !self.book.contains_key(src) {
            return;
        }
        self.queue_decode(src);
    }

    /// Queues a stored source on the pool once; the arrival folds in
    /// through the queue like any decoded image.
    fn queue_decode(&mut self, src: &str) {
        if self.decoding.contains(src) {
            return;
        }
        let Some(entry) = self.book.get(src) else {
            return;
        };
        let job = (src.to_string(), entry.source.clone());
        self.decoding.insert(src.to_string());
        let sink = self.feeder();
        self.pool
            .get_or_insert_with(|| DecodePool::spawn(sink))
            .send(vec![job]);
    }

    /// Folds arrived results into the cache, answering what changed. A
    /// book image's size was known from its header, so its pixels only
    /// repaint; a remote fetch's size lands with it, so layout reruns,
    /// unless the fetch refreshed a placed copy at the same size. A
    /// sources batch registers sizes for blocks not yet laid out and
    /// asks nothing by itself.
    pub fn drain_remote(&mut self) -> Folded {
        let arrived: Vec<_> = {
            let mut arrivals = self.arrivals.lock().expect("arrivals lock");
            arrivals.drain(..).collect()
        };
        let mut folded = Folded::Nothing;
        for arrival in arrived {
            let (url, image) = match arrival {
                Arrival::Sources(sources) => {
                    self.adopt(sources);
                    continue;
                }
                Arrival::Pixels(url, image) => (url, image),
            };
            self.decoding.remove(&url);
            if self.book.contains_key(&url) {
                folded = folded.max(Folded::Repaint);
                self.adopt_pixels(url, image);
                continue;
            }
            // A refresh arrives over a copy already placed: the same
            // size repaints, a new size moves the layout, and a failed
            // fetch leaves the copy where it is.
            let placed = self
                .originals
                .get(&url)
                .and_then(|o| o.as_ref().map(RgbaImage::dimensions));
            match image {
                Some(image) => {
                    folded = folded.max(if placed == Some(image.dimensions()) {
                        Folded::Repaint
                    } else {
                        Folded::Relayout
                    });
                    self.scaled.retain(|(src, _, _), _| src != &url);
                    self.remote.remove(&url);
                    self.adopt_pixels(url, Some(image));
                }
                None if placed.is_some() => {
                    folded = folded.max(Folded::Repaint);
                    self.remote.remove(&url);
                }
                None => {
                    folded = folded.max(Folded::Relayout);
                    self.remote.insert(url, RemoteState::Failed);
                }
            }
        }
        folded
    }

    fn is_remote(src: &str) -> bool {
        src.starts_with("http://") || src.starts_with("https://")
    }

    /// Remote lookup: memory, then the disk cache, then a background
    /// fetch. Always returns at once; missing pixels mean a placeholder.
    /// A day-old entry is served like a fresh one, with the fetch that
    /// refreshes it started behind.
    fn remote_original(&mut self, src: &str) -> Option<&RgbaImage> {
        if !self.originals.contains_key(src) && !self.remote.contains_key(src) {
            match self.cached_entry(src) {
                Some((bytes, stale)) => match decode(&bytes) {
                    Some(image) => {
                        self.adopt_pixels(src.to_string(), Some(image));
                        if stale {
                            self.spawn_fetch(src);
                        }
                    }
                    // A truncated write leaves undecodable bytes on disk;
                    // pinning them would blank the URL for every session.
                    None => {
                        self.remove_cached(src);
                        self.spawn_fetch(src);
                    }
                },
                None => self.spawn_fetch(src),
            }
        }
        self.touch(src);
        self.originals.get(src).and_then(|o| o.as_ref())
    }

    /// Drops a remote source's cache file and everything held for it in
    /// memory, so the next lookup fetches it again.
    pub fn forget_remote(&mut self, src: &str) {
        self.remove_cached(src);
        self.drop_original(src);
        self.originals.remove(src);
        self.remote.remove(src);
        self.scaled.retain(|(key, _, _), _| key != src);
    }

    fn remove_cached(&self, src: &str) {
        if let Some(dir) = &self.cache_dir {
            let _ = std::fs::remove_file(dir.join(fetch::key(src)));
        }
    }

    /// The cache file's bytes and whether they are due for a refresh.
    /// A file whose modification time cannot be read counts as fresh.
    fn cached_entry(&self, src: &str) -> Option<(Vec<u8>, bool)> {
        let path = self.cache_dir.as_ref()?.join(fetch::key(src));
        let bytes = std::fs::read(&path).ok()?;
        let stale = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| fetch::stale(modified, std::time::SystemTime::now()));
        Some((bytes, stale))
    }

    fn spawn_fetch(&mut self, src: &str) {
        self.remote.insert(src.to_string(), RemoteState::Pending);
        if self.offline {
            return;
        }
        let url = src.to_string();
        let cache_dir = self.cache_dir.clone();
        let arrivals = Arc::clone(&self.arrivals);
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let bytes = fetch::fetch(&url);
            if let (Some(dir), Some(bytes)) = (&cache_dir, &bytes) {
                let _ = std::fs::create_dir_all(dir);
                let _ = std::fs::write(dir.join(fetch::key(&url)), bytes);
            }
            let image = bytes.as_deref().and_then(decode);
            arrivals
                .lock()
                .expect("arrivals lock")
                .push(Arrival::Pixels(url, image));
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    fn original(&mut self, src: &str) -> Option<&RgbaImage> {
        if Self::is_remote(src) {
            return self.remote_original(src);
        }
        if !self.originals.contains_key(src) {
            // A book image decodes on demand: queue it and answer the
            // placeholder until the pixels fold in.
            if self.book.contains_key(src) {
                self.queue_decode(src);
                return None;
            }
            let loaded = load(&self.doc_dir, src);
            self.adopt_pixels(src.to_string(), loaded);
        }
        self.touch(src);
        self.originals.get(src).and_then(|o| o.as_ref())
    }

    /// A sink feeding this cache's arrivals queue and waking the loop,
    /// for the book decode pool. Arrivals fold in through
    /// `drain_remote` like any fetched image; a sink outliving the
    /// cache feeds a dead queue harmlessly.
    pub fn feeder(&self) -> ImageSink {
        let arrivals = Arc::clone(&self.arrivals);
        let waker = self.waker.clone();
        Arc::new(move |key, image| {
            arrivals
                .lock()
                .expect("arrivals lock")
                .push(Arrival::Pixels(key, image));
            if let Some(wake) = &waker {
                wake();
            }
        })
    }

    /// The sources counterpart of `feeder`: the walker hands each
    /// chapter's image sources over ahead of any decode of them.
    pub fn source_sink(&self) -> SourceSink {
        let arrivals = Arc::clone(&self.arrivals);
        let waker = self.waker.clone();
        Arc::new(move |sources| {
            if sources.is_empty() {
                return;
            }
            arrivals
                .lock()
                .expect("arrivals lock")
                .push(Arrival::Sources(sources));
            if let Some(wake) = &waker {
                wake();
            }
        })
    }

    /// Stored pixel dimensions, or None when the image cannot load. A
    /// book image answers from its stored header and a local file from
    /// its own, neither decoding a pixel; a remote image has no header
    /// to read ahead of its bytes, so its pixels answer.
    pub fn dimensions(&mut self, src: &str) -> Option<(u32, u32)> {
        if let Some(entry) = self.book.get(src) {
            return Some(entry.dims);
        }
        if Self::is_remote(src) {
            return self.original(src).map(|img| img.dimensions());
        }
        if let Some(Some(image)) = self.originals.get(src) {
            return Some(image.dimensions());
        }
        if !self.sizes.contains_key(src) {
            let size = local_dimensions(&self.doc_dir, src);
            self.sizes.insert(src.to_string(), size);
        }
        self.sizes[src]
    }

    /// The encoded bytes of an image as they are stored, for a copy
    /// that carries the picture along unchanged: a local file's, a
    /// book's raster entry inflated, a fetched image's cached file.
    /// None for svg, which only its pixels represent, and for anything
    /// not on hand.
    pub fn stored_bytes(&self, src: &str) -> Option<Vec<u8>> {
        if let Some(entry) = self.book.get(src) {
            return match &entry.source {
                BookSource::Raster(bytes) => Some(bytes.clone()),
                BookSource::Deflated(raw) => {
                    miniz_oxide::inflate::decompress_to_vec_with_limit(raw, INFLATE_CEILING).ok()
                }
                BookSource::Svg(_) => None,
            };
        }
        if Self::is_remote(src) {
            return self.cached_entry(src).map(|(bytes, _)| bytes);
        }
        let path = local_path(&self.doc_dir, src)?;
        if is_svg_path(&path) {
            return None;
        }
        std::fs::read(path).ok()
    }

    /// The drawing of an SVG, read again from its source: a local file,
    /// a picture of a book, the cached file of an online picture. None
    /// for any other picture, and for an SVG that does not read.
    pub fn svg(&self, src: &str) -> Option<resvg::usvg::Tree> {
        if let Some(entry) = self.book.get(src) {
            return match &entry.source {
                BookSource::Svg(markup) => svg_tree(markup.as_bytes()),
                BookSource::Raster(bytes) if looks_svg(bytes) => svg_tree(bytes),
                _ => None,
            };
        }
        if Self::is_remote(src) {
            let (bytes, _) = self.cached_entry(src)?;
            return looks_svg(&bytes).then(|| svg_tree(&bytes)).flatten();
        }
        let path = local_path(&self.doc_dir, src).filter(|path| is_svg_path(path))?;
        svg_tree(&std::fs::read(path).ok()?)
    }

    /// The diagrams laid out so far, which a layout asks for and fills.
    pub fn diagrams(&mut self) -> &mut Kept {
        &mut self.diagrams
    }

    /// Drops the resized buffers. A new layout pass changes the placed
    /// sizes, so every entry is dead weight the moment one begins.
    pub fn clear_scaled(&mut self) {
        self.scaled.clear();
    }

    /// RGBA bytes resized to exactly `width x height`, memoized per size.
    pub fn scaled(&mut self, src: &str, width: u32, height: u32) -> Option<&[u8]> {
        let key = (src.to_string(), width, height);
        if !self.scaled.contains_key(&key) {
            let resized = self.original(src).map(|img| {
                image::imageops::resize(img, width, height, image::imageops::FilterType::Triangle)
                    .into_raw()
            })?;
            self.scaled.insert(key.clone(), resized);
        }
        self.scaled.get(&key).map(|v| v.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oryx-img-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_png(dir: &Path, name: &str, w: u32, h: u32) {
        let img = RgbaImage::from_pixel(w, h, image::Rgba([200, 100, 50, 255]));
        img.save(dir.join(name)).unwrap();
    }

    /// Generic CSS families resolve to the faces Oryx embeds, so an SVG
    /// badge's label renders the same on every machine instead of
    /// vanishing when the platform lacks the database's default names.
    #[test]
    fn svg_text_renders_through_the_embedded_faces() {
        let dir = temp_dir();
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40">
            <rect width="120" height="40" fill="#000"/>
            <text x="10" y="28" font-family="sans-serif" font-size="20" fill="#fff">Ab</text>
        </svg>"##;
        std::fs::write(dir.join("text.svg"), svg).unwrap();
        let img = load(&dir, "text.svg").expect("svg loads");
        let lit = img.pixels().filter(|p| p[0] > 128 && p[3] > 128).count();
        assert!(lit > 20, "the glyphs left {lit} lit pixels");
    }

    #[test]
    fn a_new_pass_drops_the_scaled_buffers() {
        let dir = temp_dir();
        write_png(&dir, "evict.png", 40, 20);
        let mut media = MediaCache::offline(dir);
        assert!(media.scaled("evict.png", 20, 10).is_some());
        assert!(!media.scaled.is_empty());
        media.clear_scaled();
        assert!(media.scaled.is_empty(), "a new pass starts clean");
    }

    /// A truncated cache write must not pin its URL to a placeholder
    /// forever: the bad entry goes and a fetch replaces it. The address
    /// is TEST-NET, so the background attempt goes nowhere.
    #[test]
    fn a_corrupt_cache_entry_heals_by_refetching() {
        let dir = temp_dir();
        let cache = dir.join("corrupt-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let url = "https://192.0.2.1/badge.png";
        std::fs::write(cache.join(fetch::key(url)), b"not an image").unwrap();
        let mut media = MediaCache::with_cache_dir(dir.clone(), Some(cache.clone()));
        assert!(media.dimensions(url).is_none());
        assert!(
            !cache.join(fetch::key(url)).exists(),
            "the bad entry is removed"
        );
        assert!(media.remote.contains_key(url), "a refetch is under way");
        assert!(
            !media.originals.contains_key(url),
            "no placeholder is pinned"
        );
    }

    #[test]
    fn svg_rasterizes_at_intrinsic_size() {
        let dir = temp_dir();
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="30">
            <rect width="60" height="30" fill="#c87137"/></svg>"##;
        std::fs::write(dir.join("mark.svg"), svg).unwrap();
        let img = load(&dir, "mark.svg").expect("svg should load");
        assert_eq!(img.dimensions(), (60, 30));
        let px = img.get_pixel(30, 15);
        assert_eq!((px[0], px[1], px[2]), (0xC8, 0x71, 0x37));
    }

    #[test]
    fn loads_relative_to_doc_dir() {
        let dir = temp_dir();
        write_png(&dir, "a.png", 8, 4);
        let img = load(&dir, "a.png").unwrap();
        assert_eq!(img.dimensions(), (8, 4));
    }

    #[test]
    fn missing_and_remote_are_none() {
        let dir = temp_dir();
        assert!(load(&dir, "nope.png").is_none());
        assert!(load(&dir, "https://example.com/x.png").is_none());
    }

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn decode_sniffs_svg_and_raster() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
            <rect width="40" height="20" fill="#112233"/></svg>"##;
        assert_eq!(decode(svg.as_bytes()).unwrap().dimensions(), (40, 20));
        assert_eq!(decode(&png_bytes(8, 4)).unwrap().dimensions(), (8, 4));
        assert!(decode(b"not an image at all").is_none());
    }

    /// The cache the tests build: an online picture stays a
    /// placeholder, with no cache folder read and no fetch started, so
    /// a test gives the same result on any machine.
    #[test]
    fn an_offline_cache_reads_no_cache_folder_and_starts_no_fetch() {
        let url = "https://192.0.2.1/offline.png";
        let mut media = MediaCache::offline(temp_dir());
        assert!(media.cache_dir.is_none());
        assert_eq!(media.dimensions(url), None);
        assert!(matches!(media.remote.get(url), Some(RemoteState::Pending)));
        assert_eq!(
            Arc::strong_count(&media.arrivals),
            1,
            "a fetch thread would hold the queue of arrivals"
        );
    }

    #[test]
    fn cached_remote_loads_without_network() {
        let cache = temp_dir().join("cache-hit");
        std::fs::create_dir_all(&cache).unwrap();
        let url = "https://img.example/badge.png";
        std::fs::write(cache.join(crate::doc::fetch::key(url)), png_bytes(8, 4)).unwrap();
        let mut media = MediaCache::with_cache_dir(temp_dir(), Some(cache.clone()));
        assert_eq!(media.dimensions(url), Some((8, 4)));
        std::fs::remove_dir_all(&cache).unwrap();
    }

    /// The offline promise holds for a day-old entry too: it is served
    /// at once, and the fetch that refreshes it runs behind. TEST-NET
    /// again, so the attempt goes nowhere.
    #[test]
    fn a_stale_cache_entry_is_served_and_refetched() {
        let cache = temp_dir().join("cache-stale");
        std::fs::create_dir_all(&cache).unwrap();
        let url = "https://192.0.2.1/stale.png";
        let path = cache.join(fetch::key(url));
        std::fs::write(&path, png_bytes(8, 4)).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86_400);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let mut media = MediaCache::with_cache_dir(temp_dir(), Some(cache.clone()));
        assert_eq!(media.dimensions(url), Some((8, 4)), "the old copy shows");
        assert!(media.remote.contains_key(url), "a refetch is under way");
        assert!(path.exists(), "the old copy stays until the new one lands");
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// What a refetch's arrival asks: the same size repaints, a new size
    /// relayouts, a failure keeps the copy on screen.
    #[test]
    fn a_refreshed_image_repaints_relayouts_or_keeps_the_old_copy() {
        let cache = temp_dir().join("cache-refresh");
        std::fs::create_dir_all(&cache).unwrap();
        let url = "https://img.example/live.png";
        std::fs::write(cache.join(fetch::key(url)), png_bytes(8, 4)).unwrap();
        let mut media = MediaCache::with_cache_dir(temp_dir(), Some(cache.clone()));
        assert_eq!(media.dimensions(url), Some((8, 4)));
        let _ = media.scaled(url, 4, 2);
        let arrive = |media: &MediaCache, image: Option<RgbaImage>| {
            media
                .arrivals
                .lock()
                .unwrap()
                .push(Arrival::Pixels(url.to_string(), image));
        };
        media.remote.insert(url.to_string(), RemoteState::Pending);
        arrive(&media, Some(RgbaImage::new(8, 4)));
        assert_eq!(media.drain_remote(), Folded::Repaint);
        assert!(
            !media.scaled.keys().any(|(src, _, _)| src == url),
            "the scaled copies of the old pixels go"
        );
        media.remote.insert(url.to_string(), RemoteState::Pending);
        arrive(&media, Some(RgbaImage::new(16, 4)));
        assert_eq!(media.drain_remote(), Folded::Relayout);
        assert_eq!(media.dimensions(url), Some((16, 4)));
        media.remote.insert(url.to_string(), RemoteState::Pending);
        arrive(&media, None);
        assert_eq!(media.drain_remote(), Folded::Repaint);
        assert_eq!(media.dimensions(url), Some((16, 4)), "the copy stays");
        assert!(
            !media.remote.contains_key(url),
            "the failed refresh is over"
        );
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn forgetting_a_remote_source_drops_its_file_and_its_pixels() {
        let cache = temp_dir().join("cache-forget");
        std::fs::create_dir_all(&cache).unwrap();
        let url = "https://img.example/forget.png";
        let path = cache.join(fetch::key(url));
        std::fs::write(&path, png_bytes(8, 4)).unwrap();
        let mut media = MediaCache::with_cache_dir(temp_dir(), Some(cache.clone()));
        assert_eq!(media.dimensions(url), Some((8, 4)));
        let _ = media.scaled(url, 4, 2);
        media.forget_remote(url);
        assert!(!path.exists());
        assert!(!media.originals.contains_key(url));
        assert!(!media.scaled.keys().any(|(src, _, _)| src == url));
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn pending_remote_yields_placeholder_without_blocking() {
        let cache = temp_dir().join("cache-miss");
        let mut media = MediaCache::with_cache_dir(temp_dir(), Some(cache.clone()));
        // Nothing listens on this port; the fetch fails in the background
        // while the placeholder answer returns at once.
        let url = "https://127.0.0.1:1/x.png";
        assert_eq!(media.dimensions(url), None);
        assert_eq!(media.dimensions(url), None);
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn a_stored_book_source_answers_dimensions_without_pixels() {
        let mut media = MediaCache::offline(temp_dir());
        let source = BookSource::Raster(png_bytes(8, 4));
        let dims = probe_source(&source);
        assert_eq!(dims, Some((8, 4)), "the header answers the size");
        media.adopt(vec![("book/pic.png".to_string(), source, dims)]);
        assert_eq!(media.dimensions("book/pic.png"), Some((8, 4)));
        assert!(media.originals.is_empty(), "no pixel decoded");
    }

    /// An svg answers from its parsed attributes, both as inline markup
    /// and as raster bytes that turn out to be svg, the `<img
    /// src="x.svg">` case.
    #[test]
    fn an_svg_source_answers_its_intrinsic_size() {
        let markup = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="30">
            <rect width="60" height="30" fill="#c87137"/></svg>"##;
        assert_eq!(
            probe_source(&BookSource::Svg(markup.to_string())),
            Some((60, 30))
        );
        assert_eq!(
            probe_source(&BookSource::Raster(markup.as_bytes().to_vec())),
            Some((60, 30))
        );
    }

    /// A source whose header does not read pins the placeholder the way
    /// a failed load always has.
    #[test]
    fn an_unreadable_source_pins_the_placeholder() {
        let mut media = MediaCache::offline(temp_dir());
        let source = BookSource::Raster(b"not an image".to_vec());
        media.adopt(vec![("book/bad.bin".to_string(), source, None)]);
        assert_eq!(media.dimensions("book/bad.bin"), None);
        assert!(
            matches!(media.originals.get("book/bad.bin"), Some(None)),
            "the placeholder is pinned"
        );
    }

    /// Paint's ask for a cold book image draws the placeholder, queues
    /// exactly one decode, and finds the pixels after the arrival folds.
    #[test]
    fn a_cold_book_image_decodes_on_demand_once() {
        let mut media = MediaCache::offline(temp_dir());
        let source = BookSource::Raster(png_bytes(8, 4));
        media.adopt(vec![("book/pic.png".to_string(), source, Some((8, 4)))]);
        assert!(
            media.scaled("book/pic.png", 4, 2).is_none(),
            "a cold ask answers the placeholder"
        );
        assert!(media.scaled("book/pic.png", 4, 2).is_none());
        assert_eq!(media.decoding.len(), 1, "one decode in flight, not two");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if media.drain_remote() == Folded::Repaint {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the decode never landed"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(media.scaled("book/pic.png", 4, 2).is_some());
        assert!(media.decoding.is_empty());
    }

    /// Decoded book originals hold a byte budget: past it the least
    /// recently touched leave, and a return decodes again.
    #[test]
    fn book_originals_evict_past_the_budget_oldest_first() {
        let mut media = MediaCache::offline(temp_dir());
        // Two 8x4 rgba originals fit, a third does not.
        media.budget = 300;
        for name in ["a", "b", "c"] {
            media.adopt(vec![(
                format!("book/{name}.png"),
                BookSource::Raster(png_bytes(8, 4)),
                Some((8, 4)),
            )]);
        }
        media.warm("book/a.png");
        media.warm("book/b.png");
        media.warm("book/c.png");
        assert!(
            !media.originals.contains_key("book/a.png"),
            "the oldest left"
        );
        assert!(media.originals.contains_key("book/b.png"));
        assert!(media.originals.contains_key("book/c.png"));
        media.warm("book/a.png");
        assert!(
            media.originals.contains_key("book/a.png"),
            "a return decodes again"
        );
        assert!(
            !media.originals.contains_key("book/b.png"),
            "now the oldest leaves"
        );
    }

    /// Pinned pixels answer their size and their pixels with no file
    /// behind them, stay when the budget sends the others away, and
    /// change when their key is pinned again.
    #[test]
    fn pinned_pixels_stay_past_the_budget_and_change_when_pinned_again() {
        let mut media = MediaCache::offline(temp_dir());
        media.budget = 300;
        let plain = |shade: u8| RgbaImage::from_pixel(8, 8, image::Rgba([shade, 0, 0, 255]));
        media.pin("help:icon/eye".to_string(), plain(10));
        assert_eq!(media.dimensions("help:icon/eye"), Some((8, 8)));
        assert_eq!(media.scaled("help:icon/eye", 4, 4).map(|p| p[0]), Some(10));
        for name in ["a", "b", "c"] {
            media.adopt(vec![(
                format!("book/{name}.png"),
                BookSource::Raster(png_bytes(8, 4)),
                Some((8, 4)),
            )]);
            media.warm(&format!("book/{name}.png"));
        }
        assert!(
            !media.originals.contains_key("book/a.png"),
            "the oldest left"
        );
        assert_eq!(media.dimensions("help:icon/eye"), Some((8, 8)));
        assert_eq!(media.scaled("help:icon/eye", 2, 2).map(|p| p[0]), Some(10));
        media.pin("help:icon/eye".to_string(), plain(90));
        assert_eq!(
            media.scaled("help:icon/eye", 4, 4).map(|p| p[0]),
            Some(90),
            "the pixels at a size already asked change too"
        );
        assert_eq!(media.lru_bytes, 2 * 8 * 4 * 4, "the two book images alone");
    }

    /// Local images live under the same budget as book images: past it
    /// the least recently used leave, and a return reads the file again.
    #[test]
    fn local_originals_evict_past_the_budget_oldest_first_and_come_back() {
        let dir = temp_dir().join("local-budget");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.png", "b.png", "c.png"] {
            write_png(&dir, name, 8, 4);
        }
        let mut media = MediaCache::with_cache_dir(dir.clone(), None);
        // Two 8x4 rgba originals fit, a third does not.
        media.budget = 300;
        for name in ["a.png", "b.png", "c.png"] {
            assert_eq!(media.dimensions(name), Some((8, 4)));
            assert!(
                !media.originals.contains_key(name),
                "layout's question decodes nothing"
            );
            assert!(media.scaled(name, 4, 2).is_some());
        }
        assert!(!media.originals.contains_key("a.png"), "the oldest left");
        assert!(media.originals.contains_key("b.png"));
        assert!(media.originals.contains_key("c.png"));
        assert!(
            media.scaled("a.png", 2, 1).is_some(),
            "a return loads again"
        );
        assert!(media.originals.contains_key("a.png"));
        assert!(
            !media.originals.contains_key("b.png"),
            "now the oldest leaves"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A photograph past the cap is stored shrunk to it, aspect kept;
    /// one at or under the cap is stored as it is.
    #[test]
    fn an_oversized_image_is_stored_at_the_cap() {
        let big = capped(RgbaImage::new(6000, 3000));
        assert_eq!(big.dimensions(), (4096, 2048));
        let tall = capped(RgbaImage::new(1000, 8192));
        assert_eq!(tall.dimensions(), (500, 4096));
        let small = RgbaImage::from_pixel(40, 20, image::Rgba([1, 2, 3, 4]));
        assert_eq!(capped(small.clone()), small, "under the cap, untouched");
        let exact = capped(RgbaImage::new(4096, 2000));
        assert_eq!(exact.dimensions(), (4096, 2000), "at the cap, untouched");
        let dir = temp_dir().join("capped");
        std::fs::create_dir_all(&dir).unwrap();
        write_png(&dir, "wide.png", 5000, 100);
        let mut media = MediaCache::with_cache_dir(dir.clone(), None);
        assert_eq!(
            media.dimensions("wide.png"),
            Some((4096, 82)),
            "the header answers the stored size"
        );
        assert_eq!(
            media.original("wide.png").map(RgbaImage::dimensions),
            Some((4096, 82)),
            "the pixels are stored at that size"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_remote_arrival_joins_the_recency_list() {
        let media = MediaCache::with_cache_dir(temp_dir(), None);
        let url = "https://img.example/listed.png";
        media
            .arrivals
            .lock()
            .unwrap()
            .push(Arrival::Pixels(url.to_string(), Some(RgbaImage::new(8, 4))));
        let mut media = media;
        assert_eq!(media.drain_remote(), Folded::Relayout);
        assert_eq!(media.lru, [url.to_string()]);
        assert_eq!(media.lru_bytes, 8 * 4 * 4);
    }

    /// A book image's size is known from its header, so its pixels only
    /// repaint; a remote fetch's size is unknown until it lands, so it
    /// still relayouts.
    #[test]
    fn a_book_arrival_repaints_a_remote_one_relayouts() {
        let mut media = MediaCache::offline(temp_dir());
        let source = BookSource::Raster(png_bytes(8, 4));
        media.adopt(vec![("book/pic.png".to_string(), source, Some((8, 4)))]);
        let sink = media.feeder();
        sink("book/pic.png".to_string(), Some(RgbaImage::new(8, 4)));
        assert_eq!(media.drain_remote(), Folded::Repaint);
        sink("https://x/y.png".to_string(), Some(RgbaImage::new(2, 2)));
        assert_eq!(media.drain_remote(), Folded::Relayout);
        assert_eq!(media.drain_remote(), Folded::Nothing);
    }

    #[test]
    fn cache_dimensions_and_scaling() {
        let dir = temp_dir();
        write_png(&dir, "b.png", 100, 50);
        let mut cache = MediaCache::offline(dir);
        assert_eq!(cache.dimensions("b.png"), Some((100, 50)));
        let scaled = cache.scaled("b.png", 40, 20).unwrap();
        assert_eq!(scaled.len(), 40 * 20 * 4);
        assert_eq!(cache.dimensions("missing.png"), None);
        assert!(cache.scaled("missing.png", 10, 10).is_none());
    }
}
