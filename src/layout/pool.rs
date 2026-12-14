//! The shaping pool: workers shape steps ahead of the assembler, one
//! font system each, cloned from a seed so no worker pays a system font
//! scan. The assembler stays the only writer of the layout; workers only
//! fill per-step scratches, and a generation bump orphans everything in
//! flight.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use crate::doc::model::Block;
use crate::layout::{DocY, LayoutDoc, ViewConfig};
use crate::style::fonts::FontSeed;
use crate::style::highlight::SyntaxRole;
use crate::style::theme::Theme;

/// One unit's identity inside a pass: the order position and the line
/// inside an open code block for layout work, the page index for
/// emission work. The lanes consume independently, each in ascending
/// order, so one lane's take never purges the other's results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StepKey {
    pub position: usize,
    pub line: usize,
    pub lane: u8,
}

impl StepKey {
    /// A layout step: a block's order position, and its line for code.
    pub fn step(position: usize, line: usize) -> StepKey {
        StepKey {
            position,
            line,
            lane: 0,
        }
    }

    /// An emission batch: one page's runs, keyed by emission order.
    pub fn text(page: usize) -> StepKey {
        StepKey {
            position: page,
            line: 0,
            lane: 1,
        }
    }
}

/// What a worker shapes against for one pass generation. The source
/// rides along so a cloned block's verbatim spans resolve their text.
pub struct ShapeCtx {
    pub theme: Theme,
    pub cfg: ViewConfig,
    pub source: Arc<str>,
}

/// One claimed unit of shaping: a whole block's kind emission, one
/// code line, or one page's worth of export text.
pub(crate) enum Work {
    Block {
        block: Block,
        block_index: usize,
        heading: Option<u8>,
        base_size: f32,
        x_base: f32,
        avail: f32,
    },
    CodeLine {
        line: String,
        segments: Vec<(Range<usize>, SyntaxRole)>,
        block_index: usize,
        line_index: usize,
        /// The unit of the block's position this text is, and the
        /// first byte of a piece in its line.
        unit: usize,
        piece: Option<usize>,
        x0: f32,
        size: f32,
        line_height: f32,
        wrap_width: f32,
        /// A plain text file's line: body face and body color.
        prose: bool,
    },
    Text {
        runs: Vec<TextJob>,
    },
}

/// One run of free text to shape for emission, self-contained so a
/// worker touches no layout.
pub(crate) struct TextJob {
    pub text: String,
    pub family: String,
    pub weight: u16,
    pub italic: bool,
    pub size: f32,
    pub x: f32,
    /// The run's recorded width. An RTL fragment anchors at its right
    /// edge, so a justified group's stretched space falls on its left.
    pub width: f32,
}

/// One shaped run for emission, split by the face the shaper resolved.
pub(crate) struct SegmentData {
    pub face: cosmic_text::fontdb::ID,
    pub x: f32,
    pub glyphs: Vec<GlyphData>,
}

/// One shaped glyph: what to draw, where it sits, how far it advances,
/// and the byte range of the text it stands for.
pub(crate) struct GlyphData {
    pub id: u16,
    pub x: f32,
    pub width: f32,
    pub start: usize,
    pub end: usize,
    /// The glyph is of a right-to-left run.
    pub rtl: bool,
}

/// Shapes one text job the way layout shaped its run, splitting the
/// glyphs by resolved face: the emission core the pool workers and the
/// serial fallback share. The buffer is read for its glyphs and their
/// advances alone, which the height of a row does not change: it is
/// shaped in the standard row, whatever the measures of the layout.
pub(crate) fn shape_text_data(
    fonts: &mut crate::style::fonts::FontStore,
    job: &TextJob,
) -> Vec<SegmentData> {
    use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Style, Weight};
    let line_height = crate::layout::metrics::Measures::STANDARD.row(job.size);
    let mut buffer = Buffer::new(&mut fonts.font_system, Metrics::new(job.size, line_height));
    buffer.set_size(&mut fonts.font_system, None, None);
    let mut attrs = Attrs::new()
        .family(Family::Name(&job.family))
        .weight(Weight(job.weight));
    if job.italic {
        attrs = attrs.style(Style::Italic);
    }
    buffer.set_text(
        &mut fonts.font_system,
        &crate::style::fonts::shapable(&job.text),
        &attrs,
        Shaping::Advanced,
        None,
    );
    buffer.shape_until_scroll(&mut fonts.font_system, false);

    // An RTL fragment shapes at its natural width from x zero; anchoring
    // its right edge to the run's recorded right edge leaves a justified
    // group's stretched space on its left, where the line put it. An LTR
    // fragment anchors left as always, and an unstretched fragment moves
    // by nothing either way.
    let anchor = buffer
        .layout_runs()
        .next()
        .filter(|lr| lr.rtl)
        .map(|lr| job.width - lr.line_w)
        .unwrap_or(0.0);
    let mut segments: Vec<SegmentData> = Vec::new();
    for line in buffer.layout_runs() {
        for glyph in line.glyphs {
            let open = matches!(segments.last(), Some(s) if s.face == glyph.font_id);
            if !open {
                segments.push(SegmentData {
                    face: glyph.font_id,
                    x: job.x + anchor + glyph.x,
                    glyphs: Vec::new(),
                });
            }
            let segment = segments.last_mut().expect("just opened");
            segment.glyphs.push(GlyphData {
                id: glyph.glyph_id,
                x: job.x + anchor + glyph.x,
                width: glyph.w,
                start: glyph.start,
                end: glyph.end,
                rtl: glyph.level.is_rtl(),
            });
        }
    }
    segments
}

pub(crate) struct Job {
    pub generation: u64,
    pub key: StepKey,
    pub ctx: Arc<ShapeCtx>,
    pub work: Work,
}

/// A shaped unit parked for the assembler: a layout step's scratch, or
/// an emission batch's shaped runs.
pub(crate) struct Shaped {
    pub scratch: LayoutDoc,
    pub height: DocY,
    pub text: Vec<Vec<SegmentData>>,
}

struct Shared {
    jobs: Mutex<VecDeque<Job>>,
    ready: Mutex<HashMap<(u64, StepKey), Shaped>>,
    wake: Condvar,
    generation: AtomicU64,
    shutdown: AtomicBool,
    completed: AtomicUsize,
}

pub struct ShapePool {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

impl ShapePool {
    /// Spawns `count` workers, each with its own store cloned from the
    /// seed and a media cache nothing ever fills, since image-bearing
    /// blocks never enter the pool.
    pub fn new(count: usize, seed: &FontSeed) -> ShapePool {
        let shared = Arc::new(Shared {
            jobs: Mutex::new(VecDeque::new()),
            ready: Mutex::new(HashMap::new()),
            wake: Condvar::new(),
            generation: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            completed: AtomicUsize::new(0),
        });
        let workers = (0..count.max(1))
            .map(|_| {
                let shared = Arc::clone(&shared);
                let store = crate::style::fonts::FontStore::pooled(seed);
                std::thread::spawn(move || worker(shared, store))
            })
            .collect();
        ShapePool { shared, workers }
    }

    /// How many workers shape, for sizing the seeding window.
    pub fn width(&self) -> usize {
        self.workers.len()
    }

    /// Claims the pool for a new pass: everything in flight goes stale.
    /// Returns the new generation.
    pub fn begin(&self) -> u64 {
        let generation = self.shared.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.shared.jobs.lock().expect("pool jobs").clear();
        self.shared.ready.lock().expect("pool ready").clear();
        generation
    }

    /// The live generation, for a pass to notice it was superseded.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::SeqCst)
    }

    /// Steps shaped by workers over the pool's lifetime, for tests to
    /// prove the pool did real work.
    pub fn completed(&self) -> usize {
        self.shared.completed.load(Ordering::SeqCst)
    }

    /// Queues work for the workers.
    pub(crate) fn submit(&self, job: Job) {
        self.shared.jobs.lock().expect("pool jobs").push_back(job);
        self.shared.wake.notify_one();
    }

    /// Jobs claimed but not yet consumed, for the seeding window.
    pub(crate) fn backlog(&self) -> usize {
        self.shared.jobs.lock().expect("pool jobs").len()
            + self.shared.ready.lock().expect("pool ready").len()
    }

    /// The shaped unit for `key`, if a worker got there first. Entries
    /// behind `key` in its own lane are orphans the assembler shaped
    /// itself; they drop here so the window never silts up.
    pub(crate) fn take(&self, generation: u64, key: StepKey) -> Option<Shaped> {
        let mut ready = self.shared.ready.lock().expect("pool ready");
        ready.retain(|(g, k), _| *g == generation && (k.lane != key.lane || *k >= key));
        ready.remove(&(generation, key))
    }
}

impl Drop for ShapePool {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.shared.wake.notify_all();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn worker(shared: Arc<Shared>, mut fonts: crate::style::fonts::FontStore) {
    // Image-bearing blocks never enter the pool, so this cache is never
    // filled; it only satisfies the shaper's signature.
    let mut media = crate::doc::images::MediaCache::new(std::env::temp_dir());
    loop {
        let job = {
            let mut jobs = shared.jobs.lock().expect("pool jobs");
            loop {
                if shared.shutdown.load(Ordering::SeqCst) {
                    return;
                }
                match jobs.pop_front() {
                    Some(job) => break job,
                    None => jobs = shared.wake.wait(jobs).expect("pool wait"),
                }
            }
        };
        if job.generation != shared.generation.load(Ordering::SeqCst) {
            continue;
        }
        let mut scratch = LayoutDoc::default();
        let mut text: Vec<Vec<SegmentData>> = Vec::new();
        let height = match &job.work {
            Work::Block {
                block,
                block_index,
                heading,
                base_size,
                x_base,
                avail,
            } => super::engine::shape_kind(
                &mut fonts,
                &job.ctx.theme,
                &job.ctx.cfg,
                &job.ctx.source,
                &mut media,
                block,
                *block_index,
                *heading,
                *base_size,
                *x_base,
                *avail,
                // Summary rows never pool; the flag is inert here.
                false,
                &mut scratch,
            ),
            Work::CodeLine {
                line,
                segments,
                block_index,
                line_index,
                unit,
                piece,
                x0,
                size,
                line_height,
                wrap_width,
                prose,
            } => DocY::from(super::engine::shape_code_line_step(
                &mut fonts,
                &job.ctx.theme,
                &job.ctx.cfg,
                line,
                segments,
                *block_index,
                *line_index,
                *unit,
                *piece,
                *x0,
                *size,
                *line_height,
                *wrap_width,
                *prose,
                &mut scratch,
            )),
            Work::Text { runs } => {
                text = runs
                    .iter()
                    .map(|run| shape_text_data(&mut fonts, run))
                    .collect();
                0.0
            }
        };
        if job.generation == shared.generation.load(Ordering::SeqCst) {
            shared.ready.lock().expect("pool ready").insert(
                (job.generation, job.key),
                Shaped {
                    scratch,
                    height,
                    text,
                },
            );
            shared.completed.fetch_add(1, Ordering::SeqCst);
        }
    }
}
