//! An SVG picture as a drawing of the PDF, sharp at any zoom.
//!
//! A picture is a form XObject in the square of an image, one unit wide
//! and high, so a page places it as it places any picture. Inside, the
//! units are those of the SVG, whose heights grow down the page.
//!
//! What a PDF can say is written as it is: paths, colors, gradients,
//! patterns, clips, masks, opacities, and text in the fonts of the
//! document. A filter has no form in a PDF: the group under it is
//! written as pixels, and a photograph inside the SVG too.
//!
//! An object takes its number when it is written, as each number of the
//! file is written once.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use cosmic_text::fontdb::{Database, Source, ID as FaceId};
use pdf_writer::types::{
    BlendMode, ColorSpaceOperand, FunctionShadingType, LineCapStyle, LineJoinStyle, MaskType,
    PaintType, TilingType,
};
use pdf_writer::{Chunk, Content, Filter, Finish, Name, Rect, Ref};
use resvg::tiny_skia::{self, FillRule, IntRect, Path, PathSegment, Pixmap, Point, Transform};
use resvg::usvg::{self, Group, ImageKind, Node, NonZeroRect, Paint};
use subsetter::GlyphRemapper;

use super::{
    deflate, font_name, lacks_outlines, mirror_of, nominal_glyph, program, set_fill, show, split,
    Builder, Embedded, Glyph, Segment, MAX_DPI, POINTS_PER_INCH, WEIGHT,
};
use crate::style::fonts::FontStore;
use crate::style::theme::Rgba;

/// The groups inside one another that are written as groups. The states
/// of a PDF go 28 deep in some readers. The page opens one, each group
/// one, and a text or a path in it two.
const DEEPEST: usize = 24;

/// The longest side of a part written as pixels.
const LONGEST_SIDE: f32 = 4096.0;

/// The most work a morphology filter is given, in pixels read: about a
/// fifth of a second.
const MOST_WORK: f32 = 5e7;

/// The times a gradient that repeats is written.
const REPEATS: usize = 1000;

/// A face of the SVG library's list as the PDF has it: the same face in
/// the list of the document, the weight its glyphs are drawn at, and
/// its units per em.
#[derive(Clone, Copy)]
pub(super) struct Lettering {
    face: FaceId,
    weight: u16,
    units: f32,
}

/// A content being written and what it names.
struct Sheet {
    content: Content,
    fonts: Vec<Embedded>,
    states: Vec<Ref>,
    objects: Vec<Ref>,
    patterns: Vec<Ref>,
    shadings: Vec<Ref>,
}

impl Sheet {
    fn new() -> Sheet {
        Sheet {
            content: Content::new(),
            fonts: Vec::new(),
            states: Vec::new(),
            objects: Vec::new(),
            patterns: Vec::new(),
            shadings: Vec::new(),
        }
    }

    fn set(&mut self, state: Ref) {
        let name = name("G", place_of(&mut self.states, state));
        self.content.set_parameters(Name(name.as_bytes()));
    }

    fn draw(&mut self, object: Ref) {
        let name = name("X", place_of(&mut self.objects, object));
        self.content.x_object(Name(name.as_bytes()));
    }

    fn fill_with(&mut self, pattern: Ref) {
        let name = name("P", place_of(&mut self.patterns, pattern));
        self.content
            .set_fill_color_space(ColorSpaceOperand::Pattern)
            .set_fill_pattern(None, Name(name.as_bytes()));
    }

    fn shade(&mut self, shading: Ref) {
        let name = name("S", place_of(&mut self.shadings, shading));
        self.content.shading(Name(name.as_bytes()));
    }
}

fn name(kind: &str, index: usize) -> String {
    format!("{kind}{index}")
}

/// The place of `id` in `list`, added at its first use.
fn place_of(list: &mut Vec<Ref>, id: Ref) -> usize {
    list.iter()
        .position(|known| *known == id)
        .unwrap_or_else(|| {
            list.push(id);
            list.len() - 1
        })
}

/// Where a group is drawn: the transform from its units to those of the
/// content being written, which the patterns of a PDF count from, and
/// the transform to the units of the picture.
#[derive(Clone, Copy)]
struct Spot {
    sheet: Transform,
    picture: Transform,
}

impl Spot {
    fn inside(self, transform: Transform) -> Spot {
        Spot {
            sheet: self.sheet.pre_concat(transform),
            picture: self.picture.pre_concat(transform),
        }
    }

    /// The same place, for a new content in the units of the group.
    fn fresh(self) -> Spot {
        Spot {
            sheet: Transform::identity(),
            ..self
        }
    }
}

/// A shape to fill: its path, its rule, and its box for a gradient that
/// ends with it.
struct Shape<'a> {
    path: &'a Path,
    rule: FillRule,
    bounds: tiny_skia::Rect,
}

struct Writer<'a> {
    builder: &'a mut Builder,
    fonts: &'a FontStore,
    faces: Arc<Database>,
    /// Pixels per unit of the picture, for what is written as pixels.
    fine: f32,
    /// The size of the picture, where its pixels end. None in the tile
    /// of a pattern, which is drawn in several places.
    edge: Option<(f32, f32)>,
    /// Whether the picture has a blend mode, which mixes a group with
    /// what is under it, so that the groups must be told apart.
    blends: bool,
    /// Text is drawn as shapes: in a mask, in a clip and in a tile,
    /// where it is not text to read.
    shapes: bool,
    depth: usize,
    /// The states of an opacity and a blend mode written so far.
    states: HashMap<(u32, u8), Ref>,
}

impl Builder {
    /// Writes an SVG as a form in the square of an image. `placed` is
    /// the width of the picture on the page, in points.
    pub(super) fn draw_svg(&mut self, tree: &usvg::Tree, placed: f32, fonts: &FontStore) -> Ref {
        // The size of the window's picture, a whole number of pixels.
        let size = tree.size().to_int_size();
        let (width, height) = (size.width() as f32, size.height() as f32);
        let mut writer = Writer {
            builder: self,
            fonts,
            faces: Arc::clone(tree.fontdb()),
            fine: placed / width * MAX_DPI / POINTS_PER_INCH,
            edge: Some((width, height)),
            blends: blends(tree.root()),
            shapes: false,
            depth: 0,
            states: HashMap::new(),
        };
        let mut sheet = Sheet::new();
        let spot = Spot {
            sheet: Transform::identity(),
            picture: Transform::identity(),
        };
        writer.nodes(&mut sheet, tree.root(), spot);
        let square = Transform::from_row(1.0 / width, 0.0, 0.0, -1.0 / height, 0.0, 1.0);
        let bounds = Rect::new(0.0, 0.0, width, height);
        let blends = writer.blends;
        writer.form(sheet, bounds, blends, Some(square))
    }

    /// The face `id` of the SVG library's list, None for a face whose
    /// glyphs the PDF cannot have as the window draws them: one the
    /// document's list lacks, a face of color glyphs or of pixels, one
    /// that cannot be cut.
    fn lettering(&mut self, fonts: &FontStore, faces: &Database, id: FaceId) -> Option<Lettering> {
        *self
            .letterings
            .entry(id)
            .or_insert_with(|| lettering(fonts, faces, id))
    }
}

fn lettering(fonts: &FontStore, faces: &Database, id: FaceId) -> Option<Lettering> {
    let wanted = faces.face(id)?;
    // The two lists give a face other numbers: it is found by its file.
    let face = fonts
        .font_system
        .db()
        .faces()
        .find(|face| face.index == wanted.index && same_file(&face.source, &wanted.source))?
        .id;
    let (weight, units) = faces.with_face_data(id, |data, index| {
        let parsed = ttf_parser::Face::parse(data, index).ok()?;
        let tables = parsed.tables();
        let pictured = tables.colr.is_some()
            || tables.svg.is_some()
            || tables.sbix.is_some()
            || tables.cbdt.is_some()
            || tables.ebdt.is_some()
            || tables.bdat.is_some();
        if pictured || lacks_outlines(data, index) {
            return None;
        }
        // The SVG library draws a variable face where its file opens.
        let weight = parsed
            .variation_axes()
            .into_iter()
            .find(|axis| axis.tag == WEIGHT)
            .map(|axis| axis.def_value.round() as u16);
        // A font that cannot be cut fails the export.
        program(data, index, weight, &GlyphRemapper::new()).ok()?;
        Some((weight.unwrap_or(400), f32::from(parsed.units_per_em())))
    })??;
    Some(Lettering {
        face,
        weight,
        units,
    })
}

fn same_file(one: &Source, other: &Source) -> bool {
    let path = |source: &Source| match source {
        Source::File(path) | Source::SharedFile(path, _) => Some(path.clone()),
        Source::Binary(_) => None,
    };
    match (one, other) {
        (Source::Binary(one), Source::Binary(other)) => {
            one.as_ref().as_ref() == other.as_ref().as_ref()
        }
        _ => path(one).is_some() && path(one) == path(other),
    }
}

/// Whether a group or what it uses has a blend mode.
fn blends(group: &Group) -> bool {
    group.children().iter().any(|node| {
        let mut found = match node {
            Node::Group(group) => group.blend_mode() != usvg::BlendMode::Normal || blends(group),
            Node::Image(image) => match image.kind() {
                ImageKind::SVG(tree) => blends(tree.root()),
                _ => false,
            },
            _ => false,
        };
        node.subroots(|root| found |= blends(root));
        found
    })
}

/// Whether a shape of a group is painted with a pattern.
fn has_pattern(group: &Group) -> bool {
    let tiled = |paint: Option<&Paint>| matches!(paint, Some(Paint::Pattern(_)));
    group.children().iter().any(|node| {
        let mut found = match node {
            Node::Group(group) => has_pattern(group),
            Node::Path(path) => {
                tiled(path.fill().map(|fill| fill.paint()))
                    || tiled(path.stroke().map(|stroke| stroke.paint()))
            }
            _ => false,
        };
        if !found {
            node.subroots(|root| found |= has_pattern(root));
        }
        found
    })
}

impl Writer<'_> {
    fn nodes(&mut self, sheet: &mut Sheet, group: &Group, spot: Spot) {
        for node in group.children() {
            match node {
                Node::Group(group) => self.group(sheet, node, group, spot),
                Node::Path(path) => self.path(sheet, path, spot),
                Node::Text(text) => self.text(sheet, text, spot),
                Node::Image(image) if image.is_visible() => match image.kind() {
                    ImageKind::SVG(tree) => self.nodes(sheet, tree.root(), spot),
                    _ => {
                        let bounds = image.bounding_box().to_non_zero_rect();
                        self.pixels(sheet, node, bounds, usvg::BlendMode::Normal, spot);
                    }
                },
                Node::Image(_) => {}
            }
        }
    }

    fn group(&mut self, sheet: &mut Sheet, node: &Node, group: &Group, spot: Spot) {
        if !group.filters().is_empty() || self.depth >= DEEPEST {
            let bounds = group.layer_bounding_box().transform(group.transform());
            self.pixels(sheet, node, bounds, group.blend_mode(), spot);
            return;
        }
        self.depth += 1;
        let spot = spot.inside(group.transform());
        let bounds = around(group.layer_bounding_box().to_rect());
        sheet.content.save_state();
        sheet.content.transform(numbers(group.transform()));
        // Each clip of the chain and the mask apply together. A clip of
        // one shape is a clip of the PDF, any other one a mask.
        let mut masks = Vec::new();
        let mut next = group.clip_path();
        while let Some(clip) = next {
            match one_shape(clip) {
                Some((path, rule)) => {
                    clip_to(&mut sheet.content, &path, rule);
                }
                None => masks.push((MaskType::Alpha, self.clip(clip, bounds, spot))),
            }
            next = clip.clip_path();
        }
        if let Some(mask) = group.mask() {
            masks.push((kind(mask), self.mask(mask, spot)));
        }
        let opacity = group.opacity().get();
        let apart = !masks.is_empty() || opacity < 1.0 || (self.blends && group.should_isolate());
        if apart {
            let mut inner = Sheet::new();
            self.nodes(&mut inner, group, spot.fresh());
            let mut form = self.form(inner, bounds, true, None);
            // A state has one mask: the others are of groups around.
            let last = masks.pop();
            for mask in masks {
                form = self.masked(form, mask, bounds);
            }
            self.opacity(sheet, opacity, group.blend_mode());
            if let Some((kind, mask)) = last {
                let state = self.mask_state(kind, mask);
                sheet.set(state);
            }
            sheet.draw(form);
        } else {
            self.nodes(sheet, group, spot);
        }
        sheet.content.restore_state();
        self.depth -= 1;
    }

    /// Draws `group` as shapes alone in a content of its own.
    fn silhouette(&mut self, sheet: &mut Sheet, group: &Group, spot: Spot) {
        let text = std::mem::replace(&mut self.shapes, true);
        self.nodes(sheet, group, spot);
        self.shapes = text;
    }

    /// The form of a clip of several shapes: the PDF shows what is under
    /// its opaque part.
    fn clip(&mut self, clip: &usvg::ClipPath, bounds: Rect, spot: Spot) -> Ref {
        let mut sheet = Sheet::new();
        sheet.content.transform(numbers(clip.transform()));
        let spot = spot.fresh().inside(clip.transform());
        self.silhouette(&mut sheet, clip.root(), spot);
        self.form(sheet, bounds, true, None)
    }

    fn mask(&mut self, mask: &usvg::Mask, spot: Spot) -> Ref {
        let rect = mask.rect();
        let mut sheet = Sheet::new();
        sheet
            .content
            .rect(rect.x(), rect.y(), rect.width(), rect.height())
            .clip_nonzero()
            .end_path();
        self.silhouette(&mut sheet, mask.root(), spot.fresh());
        let bounds = around(rect.to_rect());
        let form = self.form(sheet, bounds, true, None);
        match mask.mask() {
            Some(other) => {
                let other = (kind(other), self.mask(other, spot));
                self.masked(form, other, bounds)
            }
            None => form,
        }
    }

    /// A form that draws `form` under a mask.
    fn masked(&mut self, form: Ref, (kind, mask): (MaskType, Ref), bounds: Rect) -> Ref {
        let mut sheet = Sheet::new();
        let state = self.mask_state(kind, mask);
        sheet.set(state);
        sheet.draw(form);
        self.form(sheet, bounds, true, None)
    }

    fn mask_state(&mut self, kind: MaskType, mask: Ref) -> Ref {
        self.object(|chunk, id| {
            let mut state = chunk.ext_graphics(id);
            state.soft_mask().subtype(kind).group(mask);
        })
    }

    /// Sets an opacity and a blend mode for what follows.
    fn opacity(&mut self, sheet: &mut Sheet, opacity: f32, blend: usvg::BlendMode) {
        if opacity >= 1.0 && blend == usvg::BlendMode::Normal {
            return;
        }
        let key = (opacity.to_bits(), blend as u8);
        let state = match self.states.get(&key) {
            Some(state) => *state,
            None => {
                let state = self.object(|chunk, id| {
                    let mut state = chunk.ext_graphics(id);
                    state.non_stroking_alpha(opacity).stroking_alpha(opacity);
                    if blend != usvg::BlendMode::Normal {
                        state.blend_mode(blend_mode(blend));
                    }
                });
                self.states.insert(key, state);
                state
            }
        };
        sheet.set(state);
    }

    fn path(&mut self, sheet: &mut Sheet, path: &usvg::Path, spot: Spot) {
        if !path.is_visible() {
            return;
        }
        match path.paint_order() {
            usvg::PaintOrder::FillAndStroke => {
                self.inside(sheet, path, spot);
                self.line(sheet, path, spot);
            }
            usvg::PaintOrder::StrokeAndFill => {
                self.line(sheet, path, spot);
                self.inside(sheet, path, spot);
            }
        }
    }

    fn inside(&mut self, sheet: &mut Sheet, path: &usvg::Path, spot: Spot) {
        let Some(fill) = path.fill() else { return };
        // A reader draws a flat shape as a thin line.
        let bounds = path.data().bounds();
        if bounds.width() == 0.0 || bounds.height() == 0.0 {
            return;
        }
        let shape = Shape {
            path: path.data(),
            rule: match fill.rule() {
                usvg::FillRule::NonZero => FillRule::Winding,
                usvg::FillRule::EvenOdd => FillRule::EvenOdd,
            },
            bounds,
        };
        self.fill(sheet, &shape, fill.paint(), fill.opacity().get(), spot);
    }

    fn line(&mut self, sheet: &mut Sheet, path: &usvg::Path, spot: Spot) {
        let Some(stroke) = path.stroke() else { return };
        let opacity = stroke.opacity().get();
        let Paint::Color(color) = stroke.paint() else {
            // A reader can lose the joins of a line whose color is a
            // pattern (Poppler 26): its outline is filled.
            let line = stroke.to_tiny_skia();
            let (across, down) = spot.picture.get_scale();
            let fine = self.fine * across.max(down);
            let dashed = line
                .dash
                .as_ref()
                .and_then(|dash| path.data().dash(dash, fine));
            let along = dashed.as_ref().unwrap_or(path.data());
            if let Some(outline) = along.stroke(&line, fine) {
                let shape = Shape {
                    path: &outline,
                    rule: FillRule::Winding,
                    bounds: outline.bounds(),
                };
                self.fill(sheet, &shape, stroke.paint(), opacity, spot);
            }
            return;
        };
        sheet.content.save_state();
        self.opacity(sheet, opacity, usvg::BlendMode::Normal);
        let [r, g, b] = unit(*color);
        let content = &mut sheet.content;
        content.set_stroke_rgb(r, g, b);
        content.set_line_width(stroke.width().get());
        content.set_miter_limit(stroke.miterlimit().get());
        content.set_line_cap(match stroke.linecap() {
            usvg::LineCap::Butt => LineCapStyle::ButtCap,
            usvg::LineCap::Round => LineCapStyle::RoundCap,
            usvg::LineCap::Square => LineCapStyle::ProjectingSquareCap,
        });
        content.set_line_join(match stroke.linejoin() {
            usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => LineJoinStyle::MiterJoin,
            usvg::LineJoin::Round => LineJoinStyle::RoundJoin,
            usvg::LineJoin::Bevel => LineJoinStyle::BevelJoin,
        });
        if let Some(dash) = stroke.dasharray() {
            content.set_dash_pattern(dash.iter().copied(), stroke.dashoffset());
        }
        trace(content, path.data());
        content.stroke();
        content.restore_state();
    }

    fn fill(&mut self, sheet: &mut Sheet, shape: &Shape, paint: &Paint, opacity: f32, spot: Spot) {
        if matches!(paint, Paint::Pattern(_)) && opacity < 1.0 {
            // Readers apply an opacity to each shape of a tile.
            let mut inner = Sheet::new();
            self.fill(&mut inner, shape, paint, 1.0, spot.fresh());
            let form = self.form(inner, around(shape.bounds), true, None);
            sheet.content.save_state();
            self.opacity(sheet, opacity, usvg::BlendMode::Normal);
            sheet.draw(form);
            sheet.content.restore_state();
            return;
        }
        sheet.content.save_state();
        match paint {
            Paint::Color(color) => {
                self.opacity(sheet, opacity, usvg::BlendMode::Normal);
                let [r, g, b] = unit(*color);
                sheet.content.set_fill_rgb(r, g, b);
                fill_shape(&mut sheet.content, shape);
            }
            Paint::Pattern(pattern) => {
                let tile = self.tile(pattern, spot);
                sheet.fill_with(tile);
                fill_shape(&mut sheet.content, shape);
            }
            Paint::LinearGradient(gradient) => {
                let axis =
                    Axis::Linear([gradient.x1(), gradient.y1(), gradient.x2(), gradient.y2()]);
                self.gradient(sheet, gradient, axis, opacity, shape, spot);
            }
            Paint::RadialGradient(gradient) => {
                let axis = Axis::Radial {
                    from: (gradient.fx(), gradient.fy()),
                    to: (gradient.cx(), gradient.cy()),
                    radius: gradient.r().get(),
                };
                self.gradient(sheet, gradient, axis, opacity, shape, spot);
            }
        }
        sheet.content.restore_state();
    }

    fn tile(&mut self, pattern: &usvg::Pattern, spot: Spot) -> Ref {
        let rect = pattern.rect();
        let turn = pattern.transform().pre_translate(rect.x(), rect.y());
        let inside = spot.inside(turn);
        // Poppler (26) reads the numbers of a tile as points: it places
        // a pattern in the tile by them, and cuts a gradient to the box
        // they give. So a unit is a point, and a tile with no pattern in
        // it is written in a square that holds it at any angle.
        let point = self.fine * POINTS_PER_INCH / MAX_DPI;
        let (across, down) = inside.picture.get_scale();
        let mut width = rect.width() * across * point;
        let mut height = rect.height() * down * point;
        if !has_pattern(pattern.root()) {
            width += height;
            height = width;
        }
        let (across, down) = (width / rect.width(), height / rect.height());
        let grown = Transform::from_scale(across, down);
        let edge = self.edge.take();
        let mut sheet = Sheet::new();
        // MuPDF (1.27) starts a tile with the opacity of what it fills,
        // and would apply it twice. It also draws what goes past the
        // edge of a turned tile.
        let opaque = self.object(|chunk, id| {
            let mut state = chunk.ext_graphics(id);
            state.non_stroking_alpha(1.0).stroking_alpha(1.0);
        });
        sheet.set(opaque);
        sheet
            .content
            .rect(0.0, 0.0, width, height)
            .clip_nonzero()
            .end_path();
        sheet.content.transform(numbers(grown));
        let place = Spot {
            sheet: grown,
            ..inside
        };
        self.silhouette(&mut sheet, pattern.root(), place);
        self.edge = edge;
        let data = deflate(&std::mem::replace(&mut sheet.content, Content::new()).finish());
        let fonts = self.named(&sheet);
        self.object(|chunk, id| {
            let mut tile = chunk.tiling_pattern(id, &data);
            tile.filter(Filter::FlateDecode);
            tile.paint_type(PaintType::Colored)
                .tiling_type(TilingType::ConstantSpacing)
                .bbox(Rect::new(0.0, 0.0, width, height))
                .x_step(width)
                .y_step(height)
                .matrix(numbers(inside.sheet.pre_scale(1.0 / across, 1.0 / down)));
            list(tile.resources(), &sheet, &fonts);
        })
    }

    fn gradient(
        &mut self,
        sheet: &mut Sheet,
        gradient: &usvg::BaseGradient,
        axis: Axis,
        opacity: f32,
        shape: &Shape,
        spot: Spot,
    ) {
        let turn = gradient.transform();
        let (axis, pieces) = axis.over(gradient.spread_method(), turn, shape.bounds);
        let first = gradient.stops()[0].opacity().get();
        let fades = gradient
            .stops()
            .iter()
            .any(|stop| stop.opacity().get() != first);
        let opacity = if fades { opacity } else { opacity * first };
        self.opacity(sheet, opacity, usvg::BlendMode::Normal);
        if fades {
            // The opacities of the stops are the same gradient in grays,
            // as a mask.
            let grays = self.shading(gradient.stops(), axis, &pieces, true);
            let mut content = Content::new();
            content.transform(numbers(turn)).shading(Name(b"S"));
            let data = deflate(&content.finish());
            let mask = self.object(|chunk, id| {
                let mut form = chunk.form_xobject(id, &data);
                form.filter(Filter::FlateDecode);
                form.bbox(around(shape.bounds));
                form.group()
                    .transparency()
                    .isolated(true)
                    .color_space()
                    .device_gray();
                form.resources().shadings().pair(Name(b"S"), grays);
            });
            let state = self.mask_state(MaskType::Luminosity, mask);
            sheet.set(state);
        }
        let colors = self.shading(gradient.stops(), axis, &pieces, false);
        if self.edge.is_none() {
            // Poppler (26) places a pattern inside a tile as if the tile
            // had a pixel per unit: the gradient is drawn in a clip.
            clip_to(&mut sheet.content, shape.path, shape.rule);
            sheet.content.transform(numbers(turn));
            sheet.shade(colors);
            return;
        }
        let pattern = self.object(|chunk, id| {
            let mut pattern = chunk.shading_pattern(id);
            pattern.matrix(numbers(spot.sheet.pre_concat(turn)));
            pattern.shading_ref(colors);
        });
        sheet.fill_with(pattern);
        fill_shape(&mut sheet.content, shape);
    }

    /// A gradient along `axis`. `pieces` tells for each length of the
    /// gradient whether it is reversed.
    fn shading(&mut self, stops: &[usvg::Stop], axis: Axis, pieces: &[bool], grays: bool) -> Ref {
        let mut function = self.ramp(stops, grays);
        if pieces.len() > 1 {
            let count = pieces.len() as f32;
            let one = function;
            function = self.object(|chunk, id| {
                let mut all = chunk.stitching_function(id);
                all.domain([0.0, 1.0]);
                all.functions(pieces.iter().map(|_| one));
                all.bounds((1..pieces.len()).map(|at| at as f32 / count));
                all.encode(pieces.iter().flat_map(|reversed| match reversed {
                    true => [1.0, 0.0],
                    false => [0.0, 1.0],
                }));
            });
        }
        self.object(|chunk, id| {
            let mut shading = chunk.function_shading(id);
            match axis {
                Axis::Linear(ends) => {
                    shading.shading_type(FunctionShadingType::Axial);
                    shading.coords(ends);
                }
                Axis::Radial { from, to, radius } => {
                    shading.shading_type(FunctionShadingType::Radial);
                    shading.coords([from.0, from.1, 0.0, to.0, to.1, radius]);
                }
            }
            if grays {
                shading.color_space().device_gray();
            } else {
                shading.color_space().device_rgb();
            }
            shading.function(function).extend([true, true]);
        })
    }

    /// The function of the stops of a gradient, from 0 to 1: their
    /// colors, or their opacities as grays.
    fn ramp(&mut self, stops: &[usvg::Stop], grays: bool) -> Ref {
        let value = |stop: &usvg::Stop| match grays {
            true => vec![stop.opacity().get()],
            false => unit(stop.color()).to_vec(),
        };
        let mut points: Vec<(f32, Vec<f32>)> = stops
            .iter()
            .map(|stop| (stop.offset().get(), value(stop)))
            .collect();
        points.insert(0, (0.0, value(&stops[0])));
        points.push((1.0, value(&stops[stops.len() - 1])));
        // Two stops at one offset are a sudden change: no part between.
        let parts: Vec<(Ref, f32)> = points
            .windows(2)
            .filter(|pair| pair[1].0 - pair[0].0 > 1e-5)
            .map(|pair| {
                let part = self.object(|chunk, id| {
                    chunk
                        .exponential_function(id)
                        .domain([0.0, 1.0])
                        .c0(pair[0].1.iter().copied())
                        .c1(pair[1].1.iter().copied())
                        .n(1.0);
                });
                (part, pair[1].0)
            })
            .collect();
        if let [(only, _)] = parts[..] {
            return only;
        }
        self.object(|chunk, id| {
            let mut all = chunk.stitching_function(id);
            all.domain([0.0, 1.0]);
            all.functions(parts.iter().map(|(part, _)| *part));
            all.bounds(parts[..parts.len() - 1].iter().map(|(_, end)| *end));
            all.encode(parts.iter().flat_map(|_| [0.0, 1.0]));
        })
    }

    fn text(&mut self, sheet: &mut Sheet, text: &usvg::Text, spot: Spot) {
        let faces = Arc::clone(&self.faces);
        let written = !self.shapes
            && text
                .layouted()
                .iter()
                .filter(|span| span.visible)
                .all(|span| {
                    span.stroke.is_none()
                        && span
                            .fill
                            .as_ref()
                            .is_none_or(|fill| matches!(fill.paint(), Paint::Color(_)))
                        && span.positioned_glyphs.iter().all(|glyph| {
                            self.builder
                                .lettering(self.fonts, &faces, glyph.font)
                                .is_some()
                        })
                });
        if !written {
            self.nodes(sheet, text.flattened(), spot);
            return;
        }
        for span in text.layouted().iter().filter(|span| span.visible) {
            for line in [&span.overline, &span.underline].into_iter().flatten() {
                self.path(sheet, line, spot);
            }
            if let Some(fill) = &span.fill {
                if let Paint::Color(color) = fill.paint() {
                    sheet.content.save_state();
                    self.opacity(sheet, fill.opacity().get(), usvg::BlendMode::Normal);
                    self.letters(sheet, span, *color);
                    sheet.content.restore_state();
                }
            }
            if let Some(line) = &span.line_through {
                self.path(sheet, line, spot);
            }
        }
    }

    /// Writes the glyphs of a span as text. The glyphs of one face on
    /// one line are one piece of text, so that a reader finds its words.
    fn letters(&mut self, sheet: &mut Sheet, span: &usvg::layout::Span, color: usvg::Color) {
        let given: Vec<&str> = (span.positioned_glyphs.iter())
            .map(|glyph| glyph.text.as_str())
            .collect();
        let order = reading_order(&given);
        let texts: Vec<&str> = order.iter().map(|at| given[*at]).collect();
        let glyphs: Vec<_> = (order.iter())
            .map(|at| &span.positioned_glyphs[*at])
            .collect();
        let size = span.font_size.get();
        let color = Rgba {
            r: color.red,
            g: color.green,
            b: color.blue,
            a: 255,
        };
        let faces = Arc::clone(&self.faces);
        let fonts = self.fonts;
        let mut line: Option<Line> = None;
        let mut raised = Vec::new();
        for group in letter_groups(&texts) {
            let face = glyphs[group.start].font;
            let Some(face) = self.builder.lettering(fonts, &faces, face) else {
                continue;
            };
            // From the units of a text of `size`, whose heights grow up.
            let scale = face.units / size;
            let turn = |at: usize| glyphs[at].outline_transform().pre_scale(scale, scale);
            let text = texts[group.clone()].concat();
            let rtl = reads_right_to_left(&text) || mirror_of(&text).is_some();
            let goes_on = line.as_ref().is_some_and(|line| {
                line.face.face == face.face && line.place(turn(group.start), size).is_some()
            });
            if !goes_on {
                if let Some(line) = line.take() {
                    self.write(sheet, line, size, color);
                }
                line = Line::new(face, turn(group.start));
            }
            let Some(open) = &mut line else { continue };
            let places: Vec<Option<f32>> =
                group.clone().map(|at| open.place(turn(at), size)).collect();
            if places.iter().all(Option::is_some) {
                let start = open.text.len();
                open.text.push_str(&text);
                for at in group {
                    // A glyph of no width for an invisible character is
                    // told by where the glyph on its right is.
                    let here = open.place(turn(at), size).unwrap_or(0.0);
                    let right = span.positioned_glyphs.get(order[at] + 1);
                    let next = right.and_then(|glyph| {
                        open.place(glyph.outline_transform().pre_scale(scale, scale), size)
                    });
                    let width = next.map_or(size, |next| next - here);
                    let hidden = width.abs() < size * 1e-3;
                    open.glyphs.push(Glyph {
                        id: glyphs[at].id.0,
                        x: here,
                        width: if hidden { 0.0 } else { width },
                        start,
                        end: open.text.len(),
                        rtl,
                    });
                }
                continue;
            }
            // A mark above or below the line is a piece of text, after
            // the line, so that the letters of a word stay together.
            let drawn: Vec<(u16, bool)> =
                group.clone().map(|at| (glyphs[at].id.0, false)).collect();
            let (says, _) = split(&text, &drawn, |c| nominal_glyph(fonts, face.face, c));
            for ((at, text), place) in group.zip(says).zip(places) {
                let mut glyph = Glyph {
                    id: glyphs[at].id.0,
                    x: 0.0,
                    width: size,
                    start: 0,
                    end: text.len(),
                    rtl,
                };
                if let Some(x) = place {
                    glyph.x = x;
                    glyph.start = open.text.len();
                    open.text.push_str(&text);
                    glyph.end = open.text.len();
                    open.glyphs.push(glyph);
                } else if let Some(mut alone) = Line::new(face, turn(at)) {
                    alone.text = text;
                    alone.glyphs.push(glyph);
                    raised.push(alone);
                }
            }
        }
        for line in line.into_iter().chain(raised) {
            self.write(sheet, line, size, color);
        }
    }

    fn write(&mut self, sheet: &mut Sheet, line: Line, size: f32, color: Rgba) {
        if line.glyphs.is_empty() {
            return;
        }
        let segment = Segment {
            face: line.face.face,
            weight: line.face.weight,
            glyphs: line.glyphs,
            size,
            color,
            x: 0.0,
            baseline: 0.0,
        };
        let written = self.builder.register(self.fonts, &segment, &line.text);
        if written.glyphs.is_empty() {
            return;
        }
        written.note(&mut sheet.fonts);
        sheet.content.save_state();
        sheet.content.transform(numbers(line.turn));
        set_fill(&mut sheet.content, color);
        show(&mut sheet.content, &segment, &written, 0.0);
        sheet.content.restore_state();
    }

    /// Writes a node as pixels. `bounds` is its box in the units of its
    /// parent, None for a node that shows nothing.
    fn pixels(
        &mut self,
        sheet: &mut Sheet,
        node: &Node,
        bounds: Option<NonZeroRect>,
        blend: usvg::BlendMode,
        spot: Spot,
    ) {
        let Some((object, placed)) = bounds.and_then(|bounds| self.picture(node, bounds, spot))
        else {
            return;
        };
        sheet.content.save_state();
        self.opacity(sheet, 1.0, blend);
        sheet.content.transform(numbers(placed));
        sheet.draw(object);
        sheet.content.restore_state();
    }

    /// The pixels of a node and the transform that places them.
    fn picture(
        &mut self,
        node: &Node,
        bounds: NonZeroRect,
        spot: Spot,
    ) -> Option<(Ref, Transform)> {
        // The library draws a node from the corner of this box.
        let corner = node.abs_layer_bounding_box()?;
        let back = spot.picture.invert()?;
        let whole = bounds.transform(spot.picture)?.to_rect();
        let margin = 2.0 / self.fine;
        let mut area = whole.outset(margin, margin)?;
        let mut shown = area;
        if let Some((width, height)) = self.edge {
            let edge = tiny_skia::Rect::from_xywh(0.0, 0.0, width, height)?;
            shown = area.intersect(&edge)?;
            // A filter reads what is around the part shown. The library
            // draws it from twice the size of the pixels asked for, so
            // the whole picture is asked for.
            if shown != area {
                area = edge;
            }
        }
        let fine = self
            .fine
            .min(LONGEST_SIDE / area.width().max(area.height()));
        let fine = match node {
            Node::Group(group) => {
                let inside = spot.picture.pre_concat(group.transform());
                affordable(group, inside, area, fine)
            }
            Node::Image(image) => fine.min(worth(image, spot.picture)),
            _ => fine,
        };
        let side = |length: f32| (length * fine).ceil().max(1.0) as u32;
        let mut pixmap = Pixmap::new(side(area.width()), side(area.height()))?;
        let turn = Transform::from_scale(fine, fine)
            .pre_translate(-area.left(), -area.top())
            .pre_concat(spot.picture)
            .pre_translate(corner.x(), corner.y());
        resvg::render_node(node, turn, &mut pixmap.as_mut())?;
        let (mut left, mut top) = (area.left(), area.top());
        if shown != area {
            let x = ((shown.left() - left) * fine).floor();
            let y = ((shown.top() - top) * fine).floor();
            let width = side(shown.width()).min(pixmap.width() - x as u32);
            let height = side(shown.height()).min(pixmap.height() - y as u32);
            pixmap = pixmap.clone_rect(IntRect::from_xywh(x as i32, y as i32, width, height)?)?;
            left += x / fine;
            top += y / fine;
        }
        let (width, height) = (pixmap.width(), pixmap.height());
        let mut rgb = Vec::with_capacity(pixmap.pixels().len() * 3);
        let mut alpha = Vec::with_capacity(pixmap.pixels().len());
        for pixel in pixmap.pixels() {
            let color = pixel.demultiply();
            rgb.extend_from_slice(&[color.red(), color.green(), color.blue()]);
            alpha.push(color.alpha());
        }
        let object = self.builder.pixels(width, height, &rgb, &alpha);
        let (width, height) = (width as f32 / fine, height as f32 / fine);
        let square = Transform::from_row(width, 0.0, 0.0, -height, left, top + height);
        Some((object, back.pre_concat(square)))
    }

    /// Writes a content as a form in the units it was written in, a
    /// group of transparency when what it draws is one thing.
    fn form(&mut self, sheet: Sheet, bounds: Rect, group: bool, matrix: Option<Transform>) -> Ref {
        let mut sheet = sheet;
        let data = deflate(&std::mem::replace(&mut sheet.content, Content::new()).finish());
        let fonts = self.named(&sheet);
        self.object(|chunk, id| {
            let mut form = chunk.form_xobject(id, &data);
            form.filter(Filter::FlateDecode);
            form.bbox(bounds);
            if let Some(matrix) = matrix {
                form.matrix(numbers(matrix));
            }
            if group {
                form.group()
                    .transparency()
                    .isolated(true)
                    .color_space()
                    .device_rgb();
            }
            list(form.resources(), &sheet, &fonts);
        })
    }

    fn named(&self, sheet: &Sheet) -> Vec<(String, Ref)> {
        sheet
            .fonts
            .iter()
            .map(|font| {
                let font = &self.builder.faces[font];
                (font_name(font.index), font.id)
            })
            .collect()
    }

    /// Writes one object under the next number of the file.
    fn object(&mut self, write: impl FnOnce(&mut Chunk, Ref)) -> Ref {
        let id = self.builder.alloc.next();
        let mut chunk = Chunk::new();
        write(&mut chunk, id);
        self.builder.sink.object(id, &chunk);
        id
    }
}

/// The pixels per unit `group` is drawn at, `fine` unless a morphology
/// filter is in it. That filter reads a square of its radius around
/// each pixel of `area`, a work that grows with the fourth power of the
/// resolution: the resolution is then lower, down to the window's, one
/// pixel per unit.
fn affordable(group: &Group, inside: Transform, area: tiny_skia::Rect, fine: f32) -> f32 {
    let (across, down) = inside.get_scale();
    let mut least = fine;
    for primitive in group.filters().iter().flat_map(|f| f.primitives()) {
        let usvg::filter::Kind::Morphology(shape) = primitive.kind() else {
            continue;
        };
        let wide = 2.0 * shape.radius_x().get() * across * fine + 1.0;
        let high = 2.0 * shape.radius_y().get() * down * fine + 1.0;
        let work = area.width() * area.height() * fine * fine * wide * high;
        if work > MOST_WORK {
            least = least.min((fine * (MOST_WORK / work).powf(0.25)).max(fine.min(1.0)));
        }
    }
    for node in group.children() {
        if let Node::Group(group) = node {
            let inside = inside.pre_concat(group.transform());
            least = least.min(affordable(group, inside, area, fine));
        }
    }
    least
}

/// The most pixels per unit of the picture a photo needs: its own, and
/// one at least, as in the window, since some readers show a small photo
/// as squares when it is enlarged. A photo that must show its squares
/// has no limit, so that their edges are sharp.
fn worth(image: &usvg::Image, place: Transform) -> f32 {
    use usvg::ImageRendering::{CrispEdges, OptimizeSpeed, Pixelated};
    if matches!(
        image.rendering_mode(),
        CrispEdges | OptimizeSpeed | Pixelated
    ) {
        return f32::INFINITY;
    }
    let (across, down) = place.get_scale();
    (1.0 / across.min(down)).max(1.0)
}

/// Glyphs of one face on one line: where the line starts, its text and
/// its glyphs, placed along it.
struct Line {
    face: Lettering,
    turn: Transform,
    back: Transform,
    text: String,
    glyphs: Vec<Glyph>,
}

impl Line {
    /// None for a text that is flattened to nothing.
    fn new(face: Lettering, turn: Transform) -> Option<Line> {
        Some(Line {
            face,
            turn,
            back: turn.invert()?,
            text: String::new(),
            glyphs: Vec::new(),
        })
    }

    /// How far along the line a glyph is, None for a glyph that is not
    /// on it or is turned another way.
    fn place(&self, turn: Transform, size: f32) -> Option<f32> {
        let here = self.back.pre_concat(turn);
        let same = (here.sx - 1.0).abs() < 1e-3
            && (here.sy - 1.0).abs() < 1e-3
            && here.kx.abs() < 1e-3
            && here.ky.abs() < 1e-3
            && here.ty.abs() < size * 1e-3;
        same.then_some(here.tx)
    }
}

/// The glyphs of a span in the order their text is read. The library
/// gives them from left to right: what reads right to left, with the
/// spaces and the signs inside it, is turned.
fn reading_order(texts: &[&str]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..texts.len()).collect();
    let mut at = 0;
    while at < texts.len() {
        if !reads_right_to_left(texts[at]) {
            at += 1;
            continue;
        }
        let start = at;
        let mut end = at;
        while at < texts.len() && !reads_left_to_right(texts[at]) {
            at += 1;
            // The glyphs with no text after a letter are of its group.
            let of_it = end + 1 == at && texts[at - 1].is_empty();
            if of_it || reads_right_to_left(texts[at - 1]) {
                end = at;
            }
        }
        order[start..end].reverse();
        at = at.max(end);
    }
    order
}

/// The glyphs drawn for the same characters, as ranges of the glyphs in
/// reading order. The library gives the characters to the last glyph of
/// a group and an empty text to the others.
fn letter_groups(texts: &[&str]) -> Vec<Range<usize>> {
    let mut groups: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    for (at, text) in texts.iter().enumerate() {
        if !text.is_empty() {
            groups.push(start..at + 1);
            start = at + 1;
        }
    }
    if start < texts.len() {
        match groups.last_mut() {
            Some(last) => last.end = texts.len(),
            None => groups.push(start..texts.len()),
        }
    }
    groups
}

/// Whether a text has a letter or a digit that reads left to right.
fn reads_left_to_right(text: &str) -> bool {
    use unicode_bidi::BidiClass::{AN, EN, L};
    text.chars()
        .any(|c| matches!(unicode_bidi::bidi_class(c), L | EN | AN))
}

fn reads_right_to_left(text: &str) -> bool {
    use unicode_bidi::BidiClass::{AL, R};
    text.chars()
        .any(|c| matches!(unicode_bidi::bidi_class(c), R | AL))
}

/// The line a gradient goes along, in the units of the gradient.
#[derive(Clone, Copy)]
enum Axis {
    Linear([f32; 4]),
    Radial {
        from: (f32, f32),
        to: (f32, f32),
        radius: f32,
    },
}

impl Axis {
    /// The axis that covers `bounds`, a box in the units `turn` leads
    /// to, and for each length of the gradient on it whether it is
    /// reversed. A PDF has no gradient that repeats.
    fn over(
        self,
        spread: usvg::SpreadMethod,
        turn: Transform,
        bounds: tiny_skia::Rect,
    ) -> (Axis, Vec<bool>) {
        let (usvg::SpreadMethod::Repeat | usvg::SpreadMethod::Reflect, Some(back)) =
            (spread, turn.invert())
        else {
            return (self, vec![false]);
        };
        let mut corners = [
            Point::from_xy(bounds.left(), bounds.top()),
            Point::from_xy(bounds.right(), bounds.top()),
            Point::from_xy(bounds.left(), bounds.bottom()),
            Point::from_xy(bounds.right(), bounds.bottom()),
        ];
        back.map_points(&mut corners);
        let (axis, first, count) = match self {
            Axis::Linear([x1, y1, x2, y2]) => {
                let (dx, dy) = (x2 - x1, y2 - y1);
                let along =
                    corners.map(|p| ((p.x - x1) * dx + (p.y - y1) * dy) / (dx * dx + dy * dy));
                let first = along.into_iter().fold(f32::INFINITY, f32::min).floor();
                let last = along.into_iter().fold(f32::NEG_INFINITY, f32::max).ceil();
                let count = (last - first).clamp(1.0, REPEATS as f32);
                let last = first + count;
                let ends = [
                    x1 + dx * first,
                    y1 + dy * first,
                    x1 + dx * last,
                    y1 + dy * last,
                ];
                (Axis::Linear(ends), first as i64, count as usize)
            }
            Axis::Radial { from, to, radius } => {
                let circle = |count: usize| {
                    let count = count as f32;
                    let x = from.0 + (to.0 - from.0) * count;
                    let y = from.1 + (to.1 - from.1) * count;
                    ((x, y), radius * count)
                };
                let count = (1..REPEATS)
                    .find(|count| {
                        let ((x, y), radius) = circle(*count);
                        corners.iter().all(|p| (p.x - x).hypot(p.y - y) <= radius)
                    })
                    .unwrap_or(REPEATS);
                let (to, radius) = circle(count);
                (Axis::Radial { from, to, radius }, 0, count)
            }
        };
        let reflects = matches!(spread, usvg::SpreadMethod::Reflect);
        let pieces: Vec<bool> = (0..count as i64)
            .map(|at| reflects && (first + at).rem_euclid(2) == 1)
            .collect();
        match (axis, &pieces[..]) {
            // One length that is reversed is the gradient from its end.
            (Axis::Linear([x1, y1, x2, y2]), [true]) => {
                (Axis::Linear([x2, y2, x1, y1]), vec![false])
            }
            _ => (axis, pieces),
        }
    }
}

/// The shape of a clip that has one, in the units of the clipped group.
/// None for several shapes, whose union is not a path that holds them
/// all, and for a shape that is clipped itself.
fn one_shape(clip: &usvg::ClipPath) -> Option<(Path, FillRule)> {
    fn add(group: &Group, at: Transform, out: &mut Vec<(Path, FillRule)>) -> Option<()> {
        for node in group.children() {
            match node {
                Node::Path(path) => {
                    let Some(fill) = path.fill().filter(|_| path.is_visible()) else {
                        continue;
                    };
                    let rule = match fill.rule() {
                        usvg::FillRule::NonZero => FillRule::Winding,
                        usvg::FillRule::EvenOdd => FillRule::EvenOdd,
                    };
                    out.push((path.data().clone().transform(at)?, rule));
                }
                Node::Group(group) if group.clip_path().is_some() => return None,
                Node::Group(group) => add(group, at.pre_concat(group.transform()), out)?,
                Node::Text(text) => add(text.flattened(), at, out)?,
                Node::Image(_) => {}
            }
        }
        Some(())
    }
    let mut shapes = Vec::new();
    add(clip.root(), clip.transform(), &mut shapes)?;
    (shapes.len() == 1).then(|| shapes.remove(0))
}

fn kind(mask: &usvg::Mask) -> MaskType {
    match mask.kind() {
        usvg::MaskType::Luminance => MaskType::Luminosity,
        usvg::MaskType::Alpha => MaskType::Alpha,
    }
}

fn blend_mode(mode: usvg::BlendMode) -> BlendMode {
    match mode {
        usvg::BlendMode::Normal => BlendMode::Normal,
        usvg::BlendMode::Multiply => BlendMode::Multiply,
        usvg::BlendMode::Screen => BlendMode::Screen,
        usvg::BlendMode::Overlay => BlendMode::Overlay,
        usvg::BlendMode::Darken => BlendMode::Darken,
        usvg::BlendMode::Lighten => BlendMode::Lighten,
        usvg::BlendMode::ColorDodge => BlendMode::ColorDodge,
        usvg::BlendMode::ColorBurn => BlendMode::ColorBurn,
        usvg::BlendMode::HardLight => BlendMode::HardLight,
        usvg::BlendMode::SoftLight => BlendMode::SoftLight,
        usvg::BlendMode::Difference => BlendMode::Difference,
        usvg::BlendMode::Exclusion => BlendMode::Exclusion,
        usvg::BlendMode::Hue => BlendMode::Hue,
        usvg::BlendMode::Saturation => BlendMode::Saturation,
        usvg::BlendMode::Color => BlendMode::Color,
        usvg::BlendMode::Luminosity => BlendMode::Luminosity,
    }
}

fn unit(color: usvg::Color) -> [f32; 3] {
    [color.red, color.green, color.blue].map(|value| f32::from(value) / 255.0)
}

fn numbers(t: Transform) -> [f32; 6] {
    [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty]
}

/// The box of a form, a unit wider on each side: a reader cuts what is
/// outside, the soft edge of a shape too.
fn around(bounds: tiny_skia::Rect) -> Rect {
    Rect::new(
        bounds.left() - 1.0,
        bounds.top() - 1.0,
        bounds.right() + 1.0,
        bounds.bottom() + 1.0,
    )
}

/// Writes the names a content uses.
fn list(mut resources: pdf_writer::writers::Resources, sheet: &Sheet, fonts: &[(String, Ref)]) {
    if !fonts.is_empty() {
        let mut dict = resources.fonts();
        for (name, id) in fonts {
            dict.pair(Name(name.as_bytes()), *id);
        }
    }
    if !sheet.states.is_empty() {
        let mut dict = resources.ext_g_states();
        for (at, id) in sheet.states.iter().enumerate() {
            dict.pair(Name(name("G", at).as_bytes()), *id);
        }
    }
    if !sheet.objects.is_empty() {
        let mut dict = resources.x_objects();
        for (at, id) in sheet.objects.iter().enumerate() {
            dict.pair(Name(name("X", at).as_bytes()), *id);
        }
    }
    if !sheet.shadings.is_empty() {
        let mut dict = resources.shadings();
        for (at, id) in sheet.shadings.iter().enumerate() {
            dict.pair(Name(name("S", at).as_bytes()), *id);
        }
    }
    if !sheet.patterns.is_empty() {
        let mut dict = resources.patterns();
        for (at, id) in sheet.patterns.iter().enumerate() {
            dict.pair(Name(name("P", at).as_bytes()), *id);
        }
    }
    resources.finish();
}

/// Fills a shape with the paint that is set.
fn fill_shape(content: &mut Content, shape: &Shape) {
    trace(content, shape.path);
    match shape.rule {
        FillRule::Winding => content.fill_nonzero(),
        FillRule::EvenOdd => content.fill_even_odd(),
    };
}

/// Clips what follows to a path.
fn clip_to(content: &mut Content, path: &Path, rule: FillRule) {
    trace(content, path);
    match rule {
        FillRule::Winding => content.clip_nonzero(),
        FillRule::EvenOdd => content.clip_even_odd(),
    };
    content.end_path();
}

fn trace(content: &mut Content, path: &Path) {
    let mut last = Point::zero();
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(p) => {
                content.move_to(p.x, p.y);
                last = p;
            }
            PathSegment::LineTo(p) => {
                content.line_to(p.x, p.y);
                last = p;
            }
            // A PDF has curves of two handles only.
            PathSegment::QuadTo(c, p) => {
                let toward = |from: f32, to: f32| from + (to - from) * 2.0 / 3.0;
                content.cubic_to(
                    toward(last.x, c.x),
                    toward(last.y, c.y),
                    toward(p.x, c.x),
                    toward(p.y, c.y),
                    p.x,
                    p.y,
                );
                last = p;
            }
            PathSegment::CubicTo(a, b, p) => {
                content.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y);
                last = p;
            }
            PathSegment::Close => {
                content.close_path();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::{build, Job};
    use super::{affordable, letter_groups, reading_order, MOST_WORK};
    use crate::doc::images::{BookSource, MediaCache};
    use crate::doc::markdown;
    use crate::export::paginate::paginate;
    use crate::export::{ExportSettings, PageGeometry};
    use crate::layout::{layout, ViewConfig};
    use crate::style::fonts::FontStore;
    use crate::style::theme::Theme;
    use lopdf::content::Content as Read;
    use lopdf::{Dictionary, Document as Pdf, Object, Stream};
    use resvg::tiny_skia::{self, Transform};
    use resvg::usvg::{Options, Tree};

    /// The PDF of a page of markdown whose pictures `media` has.
    fn page(source: &str, media: &mut MediaCache) -> Pdf {
        let mut fonts = FontStore::new();
        let settings = ExportSettings::default();
        let geometry = PageGeometry::new(settings.page, settings.orientation, settings.body_size);
        let cfg = ViewConfig {
            body_size: settings.body_size,
            code_size: settings.code_size,
            zoom: 1.0,
            print: true,
            ..ViewConfig::default()
        };
        let theme = Theme::default_dark();
        let doc = markdown::parse(source);
        let laid = layout(&doc, &theme, &mut fonts, media, &cfg, geometry.width);
        let pages = paginate(&doc, &laid, &geometry);
        let job = Job {
            doc: &doc,
            layout: &laid,
            theme: &theme,
            geometry: &geometry,
            settings: &settings,
            title: "test",
            toc: &[],
        };
        let bytes = build(&job, &pages, &mut fonts, media).expect("the export builds");
        Pdf::load_mem(&bytes).expect("the PDF reads")
    }

    /// An SVG of 200 by 100 with `inside` as its content.
    fn svg(inside: &str) -> String {
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" \
             xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
             width=\"200\" height=\"100\">{inside}</svg>"
        )
    }

    /// A page with that SVG alone, as a picture of a book.
    fn drawn(inside: &str) -> Pdf {
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        media.adopt(vec![(
            "pic".to_string(),
            BookSource::Svg(svg(inside)),
            Some((200, 100)),
        )]);
        page("![p](pic)", &mut media)
    }

    fn resolved<'a>(pdf: &'a Pdf, object: &'a Object) -> &'a Object {
        match object {
            Object::Reference(id) => pdf.get_object(*id).expect("the object is in the file"),
            other => other,
        }
    }

    /// The entries of one kind of a dictionary of resources.
    fn resources<'a>(pdf: &'a Pdf, dict: &'a Dictionary, kind: &[u8]) -> Vec<(String, &'a Object)> {
        let Ok(all) = dict.get(b"Resources") else {
            return Vec::new();
        };
        let all = resolved(pdf, all).as_dict().expect("resources");
        let Ok(entries) = all.get(kind) else {
            return Vec::new();
        };
        resolved(pdf, entries)
            .as_dict()
            .expect("a kind of resources")
            .iter()
            .map(|(name, object)| {
                let name = String::from_utf8_lossy(name).to_string();
                (name, resolved(pdf, object))
            })
            .collect()
    }

    fn subtype(stream: &Stream) -> &[u8] {
        stream
            .dict
            .get(b"Subtype")
            .and_then(|s| s.as_name())
            .unwrap_or(b"")
    }

    /// The form of the first picture of the first page.
    fn form(pdf: &Pdf) -> &Stream {
        let id = *pdf.get_pages().get(&1).expect("a first page");
        let page = pdf.get_object(id).unwrap().as_dict().unwrap();
        resources(pdf, page, b"XObject")
            .into_iter()
            .filter_map(|(_, object)| object.as_stream().ok())
            .find(|stream| subtype(stream) == b"Form")
            .expect("the picture is a form")
    }

    /// The operators of a stream with their numbers.
    fn ops(stream: &Stream) -> Vec<(String, Vec<f32>)> {
        Read::decode(&stream.get_plain_content().expect("the stream reads"))
            .expect("the content reads")
            .operations
            .into_iter()
            .map(|op| {
                let values = op.operands.iter().filter_map(|o| o.as_float().ok());
                (op.operator, values.collect())
            })
            .collect()
    }

    /// The width of the picture on the page, in points.
    fn points_wide(pdf: &Pdf) -> f32 {
        let page = pdf.get_page_content(*pdf.get_pages().get(&1).unwrap());
        let page = Read::decode(&page).unwrap().operations;
        let at = page.iter().position(|op| op.operator == "Do").unwrap();
        page[at - 1].operands[0].as_float().unwrap()
    }

    fn count(ops: &[(String, Vec<f32>)], operator: &str) -> usize {
        ops.iter().filter(|(op, _)| op == operator).count()
    }

    /// The streams of the file of one subtype, `Image` or `Form`.
    fn streams<'a>(pdf: &'a Pdf, kind: &[u8]) -> Vec<&'a Stream> {
        pdf.objects
            .values()
            .filter_map(|object| object.as_stream().ok())
            .filter(|stream| subtype(stream) == kind)
            .collect()
    }

    /// The dictionaries of the file that have `key`.
    fn having<'a>(pdf: &'a Pdf, key: &[u8]) -> Vec<&'a Dictionary> {
        pdf.objects
            .values()
            .filter_map(|object| match object {
                Object::Dictionary(dict) => Some(dict),
                Object::Stream(stream) => Some(&stream.dict),
                _ => None,
            })
            .filter(|dict| dict.has(key))
            .collect()
    }

    /// The kinds of the soft masks of the file, `Alpha` or `Luminosity`.
    fn masks(pdf: &Pdf) -> Vec<String> {
        having(pdf, b"SMask")
            .into_iter()
            .filter_map(|dict| dict.get(b"SMask").ok()?.as_dict().ok())
            .map(|mask| String::from_utf8_lossy(mask.get(b"S").unwrap().as_name().unwrap()).into())
            .collect()
    }

    /// What the texts of a form say, one entry per text object.
    fn texts(pdf: &Pdf, stream: &Stream) -> Vec<String> {
        let fonts = resources(pdf, &stream.dict, b"Font");
        let content = Read::decode(&stream.get_plain_content().unwrap()).unwrap();
        let (mut out, mut font) = (Vec::new(), None);
        for op in content.operations {
            match op.operator.as_str() {
                "BT" => out.push(String::new()),
                "Tf" => {
                    let name = String::from_utf8_lossy(op.operands[0].as_name().unwrap());
                    font = fonts.iter().find(|(known, _)| *known == name);
                }
                "TJ" => {
                    let dict = font.expect("a font is set").1.as_dict().unwrap();
                    let encoding = dict.get_font_encoding(pdf).expect("the font has its texts");
                    for item in op.operands[0].as_array().unwrap() {
                        if let Ok(bytes) = item.as_str() {
                            let text = Pdf::decode_text(&encoding, bytes).unwrap();
                            out.last_mut().unwrap().push_str(&text);
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    #[test]
    fn shapes_are_paths_and_no_image() {
        let pdf = drawn(
            "<rect x=\"10\" y=\"20\" width=\"50\" height=\"30\" fill=\"#ff0000\"/>\
             <circle cx=\"150\" cy=\"50\" r=\"20\" fill=\"none\" stroke=\"#0000ff\" \
             stroke-width=\"3\" stroke-dasharray=\"4 2\" stroke-linecap=\"round\"/>",
        );
        assert_eq!(streams(&pdf, b"Image").len(), 0);
        let form = form(&pdf);
        let ops = ops(form);
        assert!(ops.contains(&("rg".to_string(), vec![1.0, 0.0, 0.0])));
        assert!(ops.contains(&("RG".to_string(), vec![0.0, 0.0, 1.0])));
        assert!(ops.contains(&("w".to_string(), vec![3.0])));
        assert!(ops.contains(&("J".to_string(), vec![1.0])));
        assert_eq!((count(&ops, "f"), count(&ops, "S")), (1, 1));
        assert_eq!(count(&ops, "d"), 1);
        // The square of an image, one unit wide and high, whose heights
        // grow up the page.
        let matrix: Vec<f32> = form
            .dict
            .get(b"Matrix")
            .and_then(|m| m.as_array())
            .expect("the form has a matrix")
            .iter()
            .map(|v| v.as_float().unwrap())
            .collect();
        assert_eq!(matrix, [1.0 / 200.0, 0.0, 0.0, -1.0 / 100.0, 0.0, 1.0]);
        // A picture with no blend mode is no group of transparency.
        assert!(!form.dict.has(b"Group"));
    }

    /// The text is read back, and its font is the one the page has for
    /// its own words.
    #[test]
    fn text_is_text_in_the_font_of_the_page() {
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let text = "<text x=\"10\" y=\"50\" font-size=\"16\">Hello drawing</text>";
        media.adopt(vec![(
            "pic".to_string(),
            BookSource::Svg(svg(
                &text.replace("<text", "<text font-family=\"sans-serif\"")
            )),
            Some((200, 100)),
        )]);
        let pdf = page("Hello page\n\n![p](pic)", &mut media);
        let form = form(&pdf);
        assert_eq!(texts(&pdf, form), ["Hello drawing"]);
        assert_eq!(having(&pdf, b"DescendantFonts").len(), 1);
        assert_eq!(count(&ops(form), "f"), 0);
    }

    /// Two weights and two colors: a text object for each, each in its
    /// place, and the line under the second.
    #[test]
    fn a_text_of_two_spans_is_two_texts() {
        let pdf = drawn(
            "<text x=\"10\" y=\"50\" font-family=\"DejaVu Sans\" font-size=\"16\">one \
             <tspan font-weight=\"bold\" fill=\"#00ff00\" fill-opacity=\"0.5\" \
             text-decoration=\"underline\">two</tspan></text>",
        );
        let form = form(&pdf);
        let texts = texts(&pdf, form);
        assert_eq!(texts.concat(), "one two");
        assert_eq!(texts.len(), 2);
        let ops = ops(form);
        assert!(ops.contains(&("rg".to_string(), vec![0.0, 1.0, 0.0])));
        assert_eq!(count(&ops, "f"), 1, "the line under the word");
        let alphas: Vec<f32> = having(&pdf, b"ca")
            .iter()
            .map(|dict| dict.get(b"ca").unwrap().as_float().unwrap())
            .collect();
        assert!(alphas.iter().any(|a| (a - 0.5).abs() < 0.01), "{alphas:?}");
    }

    /// An Arabic word and a pair of brackets around it: the codes say
    /// the characters typed.
    #[test]
    fn arabic_text_says_its_characters() {
        let pdf = drawn(
            "<text x=\"10\" y=\"50\" font-family=\"Amiri\" font-size=\"16\">(\u{644}\u{627} \
             \u{633}\u{644}\u{627}\u{645})</text>",
        );
        let said = texts(&pdf, form(&pdf)).concat();
        let sorted = |text: &str| {
            let mut chars: Vec<char> = text.chars().collect();
            chars.sort_unstable();
            chars
        };
        let typed = "(\u{644}\u{627} \u{633}\u{644}\u{627}\u{645})";
        assert_eq!(sorted(&said), sorted(typed), "{said:?}");
    }

    /// A word that reads right to left is written from its first letter,
    /// each mark after its letter, as on a page: a reader finds no space
    /// in it.
    #[test]
    fn a_word_is_written_in_the_order_it_is_read() {
        let word = "\u{643}\u{64e}\u{62a}\u{64e}\u{628}\u{64e}";
        let pdf = drawn(&format!(
            "<text x=\"10\" y=\"50\" font-family=\"Amiri\" font-size=\"16\">{word}</text>"
        ));
        assert_eq!(texts(&pdf, form(&pdf)), [word]);
    }

    /// An invisible character is drawn as a space of no width, which is
    /// not written: a reader would copy a space.
    #[test]
    fn an_invisible_character_is_no_space() {
        for (family, word, wanted) in [
            (
                "Amiri",
                "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
                "\u{645}\u{6cc}\u{62e}\u{648}\u{627}\u{647}\u{645}",
            ),
            ("DejaVu Sans", "ab\u{200c}cd\u{ad}ef", "abcdef"),
        ] {
            let pdf = drawn(&format!(
                "<text x=\"10\" y=\"50\" font-family=\"{family}\" font-size=\"16\">{word}</text>"
            ));
            assert_eq!(texts(&pdf, form(&pdf)), [wanted]);
        }
    }

    /// The marks this font raises are pieces of text after the line of
    /// their letters, so the letters stay together.
    #[test]
    fn raised_marks_do_not_cut_a_word() {
        let pdf = drawn(
            "<text x=\"10\" y=\"50\" font-family=\"David Libre\" font-size=\"40\">\
             \u{5e9}\u{5c1}\u{5b8}\u{5dc}\u{5d5}\u{5b9}\u{5dd}</text>",
        );
        let found = texts(&pdf, form(&pdf));
        let letters: String = found[0]
            .chars()
            .filter(|c| ('\u{5d0}'..='\u{5ea}').contains(c))
            .collect();
        assert_eq!(letters, "\u{5e9}\u{5dc}\u{5d5}\u{5dd}", "{found:?}");
    }

    /// The library gives the glyphs from left to right.
    #[test]
    fn glyphs_are_read_in_the_order_of_their_text() {
        let (kaf, teh) = ("\u{643}\u{64e}", "\u{62a}\u{64e}");
        assert_eq!(reading_order(&["a", "", "b"]), [0, 1, 2]);
        // Two letters with a mark each: the word is turned whole.
        assert_eq!(reading_order(&[teh, "", kaf, ""]), [3, 2, 1, 0]);
        // A space inside is turned with its words. Latin letters and
        // digits are not, and they end what is turned.
        assert_eq!(
            reading_order(&[teh, " ", kaf, " ", "a", "b"]),
            [2, 1, 0, 3, 4, 5]
        );
        assert_eq!(reading_order(&["1", "2", " ", teh, kaf]), [0, 1, 2, 4, 3]);
        assert_eq!(reading_order(&[teh, "1", "2", kaf]), [0, 1, 2, 3]);
        assert!(reading_order(&[]).is_empty());
    }

    /// The characters of a group of glyphs are on its last glyph.
    #[test]
    fn glyphs_are_grouped_by_their_characters() {
        assert_eq!(
            letter_groups(&["a", "", "e\u{301}", "b"]),
            [0..1, 1..3, 3..4]
        );
        assert_eq!(letter_groups(&["a", "", "b", ""]), [0..1, 1..4]);
        assert_eq!(letter_groups(&["", ""]).first(), Some(&(0..2)));
        assert!(letter_groups(&[]).is_empty());
    }

    /// A text that a font of the PDF cannot draw as it is drawn in the
    /// window is shapes: a line around its letters, a gradient.
    #[test]
    fn a_text_with_an_outline_is_shapes() {
        for paint in ["fill=\"red\" stroke=\"blue\"", "fill=\"url(#g)\""] {
            let pdf = drawn(&format!(
                "<linearGradient id=\"g\"><stop offset=\"0\" stop-color=\"red\"/>\
                 <stop offset=\"1\" stop-color=\"blue\"/></linearGradient>\
                 <text x=\"10\" y=\"50\" font-family=\"DejaVu Sans\" {paint}>word</text>"
            ));
            let ops = ops(form(&pdf));
            assert_eq!(count(&ops, "BT"), 0, "{paint}");
            assert!(count(&ops, "f") > 0, "{paint}");
            assert_eq!(streams(&pdf, b"Image").len(), 0, "{paint}");
        }
    }

    /// Only the part under a filter is pixels, at 300 per inch of the
    /// placed picture, and it ends at the edge of the picture.
    #[test]
    fn only_the_part_under_a_filter_is_pixels() {
        let pdf = drawn(
            "<filter id=\"b\"><feGaussianBlur stdDeviation=\"3\"/></filter>\
             <rect width=\"50\" height=\"50\" fill=\"#00ff00\"/>\
             <rect x=\"150\" y=\"10\" width=\"100\" height=\"40\" filter=\"url(#b)\"/>",
        );
        let images = streams(&pdf, b"Image");
        assert_eq!(images.len(), 2, "the pixels and their opacities");
        let ops = ops(form(&pdf));
        assert_eq!(count(&ops, "f"), 1, "the other square is a path");
        // From the blurred left edge to the right edge of the picture.
        let placed = ops.iter().rfind(|(op, _)| op == "cm").unwrap();
        let (width, left) = (placed.1[0], placed.1[4]);
        assert!((120.0..150.0).contains(&left), "{placed:?}");
        assert!(left + width <= 201.0, "{placed:?}");
        let wide = images[0].dict.get(b"Width").unwrap().as_i64().unwrap() as f32;
        let wanted = width * points_wide(&pdf) / 200.0 * 300.0 / 72.0;
        assert!((wide - wanted).abs() < 2.0, "{wide} for {wanted}");
    }

    /// The work of a morphology grows with its radius in pixels, so its
    /// pixels are fewer than those of another filter, and not fewer
    /// than the window's.
    #[test]
    fn a_wide_morphology_has_fewer_pixels() {
        let fine = |filter: &str, wanted: f32| {
            let source = svg(&format!(
                "<filter id=\"b\">{filter}</filter><g transform=\"scale(2)\">\
                 <rect width=\"60\" height=\"40\" filter=\"url(#b)\"/></g>"
            ));
            let tree = Tree::from_str(&source, &Options::default()).unwrap();
            let area = tiny_skia::Rect::from_xywh(0.0, 0.0, 200.0, 100.0).unwrap();
            affordable(tree.root(), Transform::identity(), area, wanted)
        };
        let thick = "<feMorphology operator=\"dilate\" radius=\"10\"/>";
        assert_eq!(fine("<feGaussianBlur stdDeviation=\"10\"/>", 8.0), 8.0);
        let chosen = fine(thick, 8.0);
        assert!((1.0..8.0).contains(&chosen), "{chosen}");
        // Twenty units of the picture on each side of a pixel.
        let side = 2.0 * 20.0 * chosen + 1.0;
        let work = 200.0 * 100.0 * chosen * chosen * side * side;
        assert!((MOST_WORK / 4.0..MOST_WORK * 1.5).contains(&work), "{work}");
        // A small one is not changed.
        assert_eq!(fine("<feMorphology radius=\"1\"/>", 2.0), 2.0);
        // A wider one than the window can draw fast is the window's.
        let wide = "<feMorphology operator=\"dilate\" radius=\"90\"/>";
        assert_eq!(fine(wide, 8.0), 1.0);
        assert_eq!(fine(wide, 0.5), 0.5);
    }

    /// The width in pixels of a photo of `width` by half that, drawn
    /// over the whole picture.
    fn photo(width: u32, attributes: &str) -> i64 {
        use base64::Engine;
        let mut pixels = tiny_skia::Pixmap::new(width, width / 2).unwrap();
        pixels.fill(tiny_skia::Color::from_rgba8(200, 60, 20, 255));
        let data = base64::engine::general_purpose::STANDARD.encode(pixels.encode_png().unwrap());
        let pdf = drawn(&format!(
            "<image width=\"200\" height=\"100\" {attributes} \
             xlink:href=\"data:image/png;base64,{data}\"/>"
        ));
        streams(&pdf, b"Image")[0]
            .dict
            .get(b"Width")
            .unwrap()
            .as_i64()
            .unwrap()
    }

    /// The picture is 200 units wide, and wider than 500 pixels at 300
    /// per inch on the page.
    #[test]
    fn a_photo_has_its_own_pixels() {
        assert_eq!(photo(400, ""), 400);
        // A small photo has the pixels of the window's picture.
        assert_eq!(photo(20, ""), 200);
        // The pixels of this one are to be seen, with sharp edges.
        let squares = photo(20, "style=\"image-rendering: pixelated\"");
        assert!((500..1000).contains(&squares), "{squares}");
        let large = photo(4000, "");
        assert_eq!(large, squares);
    }

    #[test]
    fn a_mask_is_a_mask() {
        let pdf = drawn(
            "<mask id=\"m\"><rect width=\"100\" height=\"100\" fill=\"#888888\"/></mask>\
             <rect width=\"200\" height=\"100\" fill=\"red\" mask=\"url(#m)\"/>",
        );
        assert_eq!(masks(&pdf), ["Luminosity"]);
        assert_eq!(streams(&pdf, b"Image").len(), 0);
    }

    /// One shape is a clip of the PDF. The union of two is a mask, as a
    /// path of both would leave a hole where they cross.
    #[test]
    fn a_clip_of_one_shape_is_a_clip_and_of_two_a_mask() {
        let clipped = |shapes: &str| {
            drawn(&format!(
                "<clipPath id=\"c\">{shapes}</clipPath>\
                 <rect width=\"200\" height=\"100\" fill=\"red\" clip-path=\"url(#c)\"/>"
            ))
        };
        let one = clipped("<circle cx=\"50\" cy=\"50\" r=\"40\"/>");
        assert_eq!(count(&ops(form(&one)), "W"), 1);
        assert!(masks(&one).is_empty());
        let two = clipped(
            "<path d=\"M0 0H60V60H0Z\"/><path d=\"M30 30V90H90V30Z\" clip-rule=\"evenodd\"/>",
        );
        assert_eq!(masks(&two), ["Alpha"]);
        for pdf in [&one, &two] {
            assert_eq!(streams(pdf, b"Image").len(), 0);
        }
        // A clip with no shape hides the whole.
        let none = clipped("");
        let drawn = ops(form(&none));
        assert!(count(&drawn, "f") == 0 || count(&drawn, "W") == 1);
    }

    /// A clip of two shapes and a mask on one group: both apply.
    #[test]
    fn a_clip_and_a_mask_together_are_two_masks() {
        let pdf = drawn(
            "<clipPath id=\"c\"><path d=\"M0 0H60V60H0Z\"/><path d=\"M30 30V90H90V30Z\"/></clipPath>\
             <mask id=\"m\"><rect width=\"100\" height=\"100\" fill=\"#888888\"/></mask>\
             <rect width=\"200\" height=\"100\" fill=\"red\" clip-path=\"url(#c)\" mask=\"url(#m)\"/>",
        );
        let mut found = masks(&pdf);
        found.sort();
        assert_eq!(found, ["Alpha", "Luminosity"]);
    }

    #[test]
    fn a_pattern_is_a_pattern() {
        let pdf = drawn(
            "<pattern id=\"p\" width=\"10\" height=\"10\" patternUnits=\"userSpaceOnUse\">\
             <circle cx=\"5\" cy=\"5\" r=\"3\" fill=\"red\"/></pattern>\
             <rect width=\"200\" height=\"100\" fill=\"url(#p)\"/>",
        );
        let tiles = having(&pdf, b"XStep");
        assert_eq!(tiles.len(), 1);
        let value = |v: &Object| v.as_float().unwrap();
        let step = value(tiles[0].get(b"XStep").unwrap());
        let matrix = tiles[0].get(b"Matrix").unwrap().as_array().unwrap();
        assert!((step * value(&matrix[0]) - 10.0).abs() < 1e-3);
        assert_eq!(streams(&pdf, b"Image").len(), 0);
    }

    /// Poppler places the inner pattern by the numbers of the tile, read
    /// as points.
    #[test]
    fn a_tile_with_a_pattern_in_it_has_a_unit_per_point() {
        let pdf = drawn(
            "<pattern id=\"q\" width=\"5\" height=\"4\" patternUnits=\"userSpaceOnUse\">\
             <rect width=\"3\" height=\"3\" fill=\"red\"/></pattern>\
             <pattern id=\"p\" width=\"50\" height=\"20\" patternUnits=\"userSpaceOnUse\">\
             <rect width=\"40\" height=\"10\" fill=\"url(#q)\"/></pattern>\
             <rect width=\"200\" height=\"100\" fill=\"url(#p)\"/>",
        );
        let point = points_wide(&pdf) / 200.0;
        let mut steps: Vec<[f32; 2]> = having(&pdf, b"XStep")
            .into_iter()
            .map(|tile| {
                [b"XStep", b"YStep"].map(|key| tile.get(key).unwrap().as_float().unwrap() / point)
            })
            .collect();
        steps.sort_by(|one, other| one[0].total_cmp(&other[0]));
        for (found, wanted) in steps.concat().into_iter().zip([9.0, 9.0, 50.0, 20.0]) {
            assert!((found - wanted).abs() < 0.1, "{steps:?}");
        }
    }

    /// Poppler places a gradient in a tile well when it is drawn in a
    /// clip, and cuts it to the numbers of the tile's box, in points.
    /// MuPDF starts a tile with the opacity of what it fills, and draws
    /// what goes past the edge of a turned tile.
    #[test]
    fn a_gradient_in_a_tile_is_drawn_in_a_clip() {
        let pdf = drawn(
            "<linearGradient id=\"g\"><stop stop-color=\"red\"/>\
             <stop offset=\"1\" stop-color=\"blue\"/></linearGradient>\
             <pattern id=\"p\" width=\"50\" height=\"10\" patternUnits=\"userSpaceOnUse\" \
             patternTransform=\"rotate(45)\">\
             <rect width=\"40\" height=\"8\" fill=\"url(#g)\"/></pattern>\
             <rect width=\"200\" height=\"100\" fill=\"url(#p)\"/>",
        );
        let tile = pdf
            .objects
            .values()
            .filter_map(|object| object.as_stream().ok())
            .find(|stream| stream.dict.has(b"XStep"))
            .expect("a tile");
        let ops = ops(tile);
        assert_eq!(ops[0].0, "gs", "{ops:?}");
        let states = resources(&pdf, &tile.dict, b"ExtGState");
        let first = states[0].1.as_dict().unwrap();
        for key in [b"ca", b"CA"] {
            assert_eq!(first.get(key).unwrap().as_float().unwrap(), 1.0);
        }
        // The clip of the tile, then the one of the gradient.
        let edge = &ops.iter().find(|(op, _)| op == "re").unwrap().1;
        assert_eq!(
            edge[2],
            tile.dict.get(b"XStep").unwrap().as_float().unwrap()
        );
        assert_eq!((count(&ops, "W"), count(&ops, "sh")), (2, 1));
        assert_eq!(resources(&pdf, &tile.dict, b"Pattern").len(), 0);
        let point = points_wide(&pdf) / 200.0;
        for side in [b"XStep", b"YStep"] {
            let side = tile.dict.get(side).unwrap().as_float().unwrap();
            assert!((side - 60.0 * point).abs() < 0.1, "{side} of {point}");
        }
    }

    fn gradient(attributes: &str, last: &str) -> Pdf {
        drawn(&format!(
            "<linearGradient id=\"g\" gradientUnits=\"userSpaceOnUse\" x1=\"0\" x2=\"50\" \
             {attributes}><stop offset=\"0.2\" stop-color=\"red\"/>\
             <stop offset=\"1\" stop-color=\"blue\" {last}/></linearGradient>\
             <rect width=\"200\" height=\"100\" fill=\"url(#g)\"/>"
        ))
    }

    /// The ends of the axis of each shading of a file.
    fn axes(pdf: &Pdf) -> Vec<Vec<f32>> {
        having(pdf, b"ShadingType")
            .into_iter()
            .map(|dict| {
                let coords = dict.get(b"Coords").unwrap().as_array().unwrap();
                coords.iter().map(|v| v.as_float().unwrap()).collect()
            })
            .collect()
    }

    #[test]
    fn a_gradient_is_a_shading() {
        let plain = gradient("", "");
        assert_eq!(axes(&plain), [[0.0, 0.0, 50.0, 0.0]]);
        assert!(masks(&plain).is_empty());
        // The opacities of the stops are the same gradient in grays.
        let fading = gradient("", "stop-opacity=\"0\"");
        assert_eq!(axes(&fading).len(), 2);
        assert_eq!(masks(&fading), ["Luminosity"]);
        for pdf in [&plain, &fading] {
            assert_eq!(streams(pdf, b"Image").len(), 0);
        }
    }

    /// A PDF has no gradient that repeats: its axis goes to the end of
    /// the shape, and its colors are written once per length.
    #[test]
    fn a_gradient_that_repeats_goes_to_the_end_of_its_shape() {
        for spread in ["repeat", "reflect"] {
            let pdf = gradient(&format!("spreadMethod=\"{spread}\""), "");
            assert_eq!(axes(&pdf), [[0.0, 0.0, 200.0, 0.0]], "{spread}");
            let longest = having(&pdf, b"Functions")
                .into_iter()
                .map(|dict| dict.get(b"Functions").unwrap().as_array().unwrap().len())
                .max();
            assert_eq!(longest, Some(4), "{spread}");
            assert_eq!(streams(&pdf, b"Image").len(), 0, "{spread}");
        }
    }

    /// Between 50 and 100 the gradient is reversed: it is written from
    /// its end.
    #[test]
    fn a_shape_in_one_reversed_length_has_its_colors_reversed() {
        let shape = |spread: &str| {
            let pdf = drawn(&format!(
                "<linearGradient id=\"g\" gradientUnits=\"userSpaceOnUse\" x1=\"0\" x2=\"50\" \
                 spreadMethod=\"{spread}\"><stop stop-color=\"red\"/>\
                 <stop offset=\"1\" stop-color=\"blue\"/></linearGradient>\
                 <rect x=\"55\" width=\"40\" height=\"100\" fill=\"url(#g)\"/>"
            ));
            axes(&pdf)
        };
        assert_eq!(shape("reflect"), [[100.0, 0.0, 50.0, 0.0]]);
        assert_eq!(shape("repeat"), [[50.0, 0.0, 100.0, 0.0]]);
    }

    /// A line with a gradient is filled as a shape, whose curves are as
    /// fine in the units of a small icon as in those of the picture.
    #[test]
    fn a_line_with_a_gradient_is_as_round_in_a_small_unit() {
        let curves = |unit: f32| {
            let pdf = drawn(&format!(
                "<linearGradient id=\"g\"><stop stop-color=\"red\"/>\
                 <stop offset=\"1\" stop-color=\"blue\"/></linearGradient>\
                 <g transform=\"scale({unit})\"><circle cx=\"{0}\" cy=\"{0}\" r=\"{1}\" \
                 fill=\"none\" stroke=\"url(#g)\" stroke-width=\"{2}\"/></g>",
                50.0 / unit,
                40.0 / unit,
                8.0 / unit,
            ));
            count(&ops(form(&pdf)), "c")
        };
        assert_eq!(curves(100.0), curves(1.0));
    }

    #[test]
    fn the_opacity_of_a_group_is_of_the_group() {
        let pdf = drawn(
            "<g opacity=\"0.5\"><rect width=\"60\" height=\"60\" fill=\"red\"/>\
             <rect x=\"30\" width=\"60\" height=\"60\" fill=\"blue\"/></g>",
        );
        let groups = having(&pdf, b"Group");
        assert_eq!(groups.len(), 1, "the two squares are one group");
        assert_eq!(count(&ops(form(&pdf)), "Do"), 1);
    }

    /// A blend mode mixes with the picture, not with the page under it.
    #[test]
    fn a_picture_with_a_blend_mode_is_a_group() {
        let pdf = drawn(
            "<rect width=\"60\" height=\"60\" fill=\"red\"/>\
             <rect width=\"60\" height=\"60\" fill=\"blue\" style=\"mix-blend-mode:multiply\"/>",
        );
        assert!(form(&pdf).dict.has(b"Group"));
        assert!(having(&pdf, b"BM")
            .iter()
            .any(|dict| dict.get(b"BM").unwrap().as_name().unwrap() == b"Multiply"));
    }

    /// Past the depth some readers take, a group is pixels.
    #[test]
    fn a_group_too_deep_is_pixels() {
        let nested = |depth: usize| {
            drawn(&format!(
                "{}<rect width=\"50\" height=\"50\" fill=\"red\"/>{}",
                "<g opacity=\"0.9\">".repeat(depth),
                "</g>".repeat(depth)
            ))
        };
        assert_eq!(streams(&nested(5), b"Image").len(), 0);
        assert_eq!(streams(&nested(60), b"Image").len(), 2);
    }

    /// A picture shown twice is one form, and it is drawn twice.
    #[test]
    fn a_picture_shown_twice_is_written_once() {
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        media.adopt(vec![(
            "pic".to_string(),
            BookSource::Svg(svg("<rect width=\"50\" height=\"50\"/>")),
            Some((200, 100)),
        )]);
        let pdf = page("![p](pic)\n\n![p](pic)", &mut media);
        assert_eq!(streams(&pdf, b"Form").len(), 1);
    }

    /// A book gives the SVG files of its pictures as bytes.
    #[test]
    fn a_picture_file_of_a_book_is_a_drawing() {
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let picture = svg("<rect width=\"50\" height=\"50\" fill=\"red\"/>");
        media.adopt(vec![(
            "pic".to_string(),
            BookSource::Raster(picture.into_bytes()),
            Some((200, 100)),
        )]);
        let pdf = page("![p](pic)", &mut media);
        assert_eq!(streams(&pdf, b"Image").len(), 0);
        assert_eq!(count(&ops(form(&pdf)), "f"), 1);
    }

    /// A local file and a picture of the fetch cache are drawings too.
    #[test]
    fn a_local_and_an_online_picture_are_drawings() {
        let folder = std::env::temp_dir().join(format!("oryx-svg-pdf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let picture = svg("<rect width=\"50\" height=\"50\" fill=\"red\"/>");
        let url = "https://oryx.example/badge";
        std::fs::write(folder.join("local.svg"), &picture).unwrap();
        std::fs::write(folder.join(crate::doc::fetch::key(url)), &picture).unwrap();
        for source in ["local.svg", url] {
            let mut media = MediaCache::with_cache_dir(folder.clone(), Some(folder.clone()));
            let pdf = page(&format!("![p]({source})"), &mut media);
            assert_eq!(streams(&pdf, b"Image").len(), 0, "{source}");
            assert_eq!(count(&ops(form(&pdf)), "f"), 1, "{source}");
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
