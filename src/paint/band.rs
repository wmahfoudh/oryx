//! Paints a vertical slice of the laid-out document into a pixel buffer.
//! Rects first, glyphs above. The result is the frame's pixel format,
//! packed by `paint::pixel`.

use cosmic_text::{Buffer, Color};
use tiny_skia::{Pixmap, Rect, Transform};

use crate::doc::images::MediaCache;
use crate::doc::model::Document;
use crate::layout::{relative_y, DecoRect, DocY, LayoutDoc, MathGlyph, Placed, TextRun};
use crate::style::fonts::{shape_part, FontStore};
use crate::style::theme::{Rgba, Theme};

use super::painter::JOIN;

/// The color of the page itself. A code file's page is code: the theme's
/// code background becomes the paper, edge to edge, where the dropped
/// panel used to carry it.
pub fn paper(doc: &Document, theme: &Theme) -> Rgba {
    if doc.code_file {
        theme.blocks.code_bg
    } else {
        theme.surface.background
    }
}

/// Paints the document slice `[y_top, y_top + height)` at full width.
/// `extra` rects (the selection highlight) paint above the document's own
/// rects and below images and glyphs.
#[allow(clippy::too_many_arguments)]
pub fn band(
    layout: &LayoutDoc,
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    extra: &[DecoRect],
    y_top: DocY,
    width: u32,
    height: u32,
) -> Vec<u32> {
    band_numbered(
        layout, doc, theme, fonts, media, extra, None, y_top, width, height,
    )
}

/// As `band`, with the line numbers of a file of lines in the left
/// margin when `numbers` gives their color.
#[allow(clippy::too_many_arguments)]
pub fn band_numbered(
    layout: &LayoutDoc,
    doc: &Document,
    theme: &Theme,
    fonts: &mut FontStore,
    media: &mut MediaCache,
    extra: &[DecoRect],
    numbers: Option<Rgba>,
    y_top: DocY,
    width: u32,
    height: u32,
) -> Vec<u32> {
    let mut pixmap = Pixmap::new(width.max(1), height.max(1)).expect("pixmap allocation");
    let bg = paper(doc, theme);
    pixmap.fill(tiny_skia::Color::from_rgba8(bg.r, bg.g, bg.b, 255));
    let band_h = height as DocY;
    let band_bottom = y_top + band_h;

    let mut paint = tiny_skia::Paint {
        anti_alias: false,
        ..tiny_skia::Paint::default()
    };
    let (rect_head, rect_tail) = layout.rects_in(y_top, band_bottom);
    for rect in layout.rects[rect_head]
        .iter()
        .chain(&layout.rects[rect_tail])
        .chain(extra)
    {
        if rect.y + rect.height < y_top || rect.y > band_bottom {
            continue;
        }
        paint.set_color_rgba8(rect.color.r, rect.color.g, rect.color.b, rect.color.a);
        let rounded = rect.radius_top > 0.0 || rect.radius_bottom > 0.0;
        let smooth = rounded || rect.anti_alias;
        paint.anti_alias = smooth;
        if !smooth && rect.stroke == 0.0 {
            if let Some(r) = whole_box(rect, y_top, pixmap.width(), pixmap.height()) {
                pixmap.fill_rect(r, &paint, Transform::identity(), None);
            }
            continue;
        }
        let Some(path) = rect_path(rect, y_top, band_h) else {
            continue;
        };
        if rect.stroke > 0.0 {
            let stroke = tiny_skia::Stroke {
                width: rect.stroke,
                ..tiny_skia::Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        } else {
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    let (image_head, image_tail) = layout.images_in(y_top, band_bottom);
    for image in layout.images[image_head]
        .iter()
        .chain(&layout.images[image_tail])
    {
        if image.y + DocY::from(image.height) < y_top || image.y > band_bottom {
            continue;
        }
        match &image.what {
            Placed::File(src) => blit_image(&mut pixmap, media, image, src, y_top),
            Placed::Diagram {
                diagram, palette, ..
            } => super::diagram::paint(
                &mut pixmap,
                fonts,
                &layout.measures(),
                diagram,
                palette,
                image.x,
                relative_y(image.y, y_top),
            ),
            Placed::Note { note, .. } => {
                let measures = layout.measures();
                for run in &note.text.runs {
                    let (word, own) = note.text.run_word(doc, run);
                    let run = TextRun {
                        x: image.x + run.x,
                        ..run.clone()
                    };
                    draw_run(
                        &mut pixmap,
                        fonts,
                        &run,
                        (&word, own),
                        note.text.run_family(&run),
                        measures.row(run.size),
                        y_top - image.y,
                    );
                }
            }
        }
    }

    let measures = layout.measures();
    let (run_head, run_tail) = layout.runs_in(y_top, band_bottom);
    for run in layout.runs[run_head].iter().chain(&layout.runs[run_tail]) {
        let line_height = measures.row(run.size);
        if run.y + DocY::from(line_height) < y_top || run.y > band_bottom {
            continue;
        }
        let (word, own) = layout.run_word(doc, run);
        draw_run(
            &mut pixmap,
            fonts,
            run,
            (&word, own),
            layout.run_family(run),
            line_height,
            y_top,
        );
    }

    let (math_head, math_tail) = layout.math_in(y_top, band_bottom);
    for g in layout.math_glyphs[math_head]
        .iter()
        .chain(&layout.math_glyphs[math_tail])
    {
        let (top, bottom) = g.ink();
        if bottom < y_top || top > band_bottom {
            continue;
        }
        draw_math_glyph(&mut pixmap, fonts, g, y_top);
    }

    if let Some(color) = numbers.filter(|_| super::gutter::numbered(doc)) {
        super::gutter::paint(&mut pixmap, fonts, layout, doc, color, y_top);
    }

    pixmap
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| super::pixel(px[0], px[1], px[2]))
        .collect()
}

/// Blends a scaled image from the cache onto the pixmap.
fn blit_image(
    pixmap: &mut Pixmap,
    media: &mut MediaCache,
    image: &crate::layout::ImagePlace,
    src: &str,
    y_top: DocY,
) {
    let tw = image.width.round().max(1.0) as u32;
    let th = image.height.round().max(1.0) as u32;
    let Some(rgba) = media.scaled(src, tw, th) else {
        return;
    };
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    // The floor, as in `blend_buffer`: an image that begins above the
    // painted range is drawn on the same pixels as in a range painted
    // from above it.
    let (ox, oy) = (image.x as i32, (image.y - y_top).floor() as i32);
    let data = pixmap.data_mut();
    for sy in 0..th as i32 {
        let ty = oy + sy;
        if ty < 0 || ty >= ph {
            continue;
        }
        for sx in 0..tw as i32 {
            let tx = ox + sx;
            if tx < 0 || tx >= pw {
                continue;
            }
            let si = ((sy * tw as i32 + sx) * 4) as usize;
            let alpha = rgba[si + 3] as u32;
            if alpha == 0 {
                continue;
            }
            let di = ((ty * pw + tx) * 4) as usize;
            data[di] = blend(rgba[si], data[di], alpha);
            data[di + 1] = blend(rgba[si + 1], data[di + 1], alpha);
            data[di + 2] = blend(rgba[si + 2], data[di + 2], alpha);
            data[di + 3] = 255;
        }
    }
}

/// The whole pixels a plain box fills in a picture of `width` by
/// `height` pixels whose top is `y_top`: from the floor of its top and
/// of its left edge, the floor of its height and of its width, a pixel
/// at least, cut to the picture. None for a box outside it.
///
/// A piece of a line drawn along a text ends at the floor of its right
/// edge, the pixel the next piece starts on. With the floor of its
/// width, the pixels of two pieces that touch can have an empty column
/// between them. The two edges are the same number to within `JOIN`,
/// which counts in favor of a line with no gap: a column can be in both
/// pieces, which shows with a translucent color alone.
///
/// tiny-skia takes the whole pixels of a rectangle by rules that depend
/// on its place: a top below zero goes a row lower, a height at a top
/// with a part of a pixel can lose a row in f32, and a picture over
/// 8191 rows fills a rectangle as a path. Each rule fills whole numbers
/// inside the picture as given. A box then fills the same pixels of the
/// document in a frame painted directly, in the band and in a strip of
/// the band.
pub(super) fn whole_box(rect: &DecoRect, y_top: DocY, width: u32, height: u32) -> Option<Rect> {
    let top = (rect.y - y_top).floor();
    let bottom = (top + rect.height.floor().max(1.0)).min(DocY::from(height));
    let top = top.max(0.0);
    let left = rect.x.floor();
    let right = if rect.along_text {
        (rect.x + rect.width + JOIN).floor()
    } else {
        left + rect.width.floor()
    };
    let right = right.max(left + 1.0).min(width as f32);
    let left = left.max(0.0);
    if top >= bottom || left >= right {
        return None;
    }
    Rect::from_ltrb(left, top as f32, right, bottom as f32)
}

/// The top and the height of a box drawn as a path, in a band of
/// `band_h` pixels whose top is `y_top`. A box that reaches more than a
/// margin past the band is cut to it first, in `DocY`, so that a code
/// panel that starts far above the band keeps its bottom edge exact.
/// The margin is wider than any corner radius or stroke, so a cut edge
/// is not painted. A box inside the margin keeps its own height.
fn band_span(top: DocY, height: DocY, y_top: DocY, band_h: DocY) -> (f32, f32) {
    const MARGIN: DocY = 256.0;
    let bottom = top + height;
    let first = top.max(y_top - MARGIN);
    let last = bottom.min(y_top + band_h + MARGIN);
    if first == top && last == bottom {
        return (relative_y(top, y_top), crate::layout::length_f32(height));
    }
    (relative_y(first, y_top), relative_y(last, first))
}

/// Builds a rectangle path with independent top and bottom corner radii.
fn rect_path(rect: &crate::layout::DecoRect, y_top: DocY, band_h: DocY) -> Option<tiny_skia::Path> {
    let (y, h) = band_span(rect.y, rect.height, y_top, band_h);
    let (x, w) = (rect.x, rect.width);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let rt = rect.radius_top.min(w / 2.0).min(h / 2.0);
    let rb = rect.radius_bottom.min(w / 2.0).min(h / 2.0);
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to(x + rt, y);
    pb.line_to(x + w - rt, y);
    pb.quad_to(x + w, y, x + w, y + rt);
    pb.line_to(x + w, y + h - rb);
    pb.quad_to(x + w, y + h, x + w - rb, y + h);
    pb.line_to(x + rb, y + h);
    pb.quad_to(x, y + h, x, y + h - rb);
    pb.line_to(x, y + rt);
    pb.quad_to(x, y, x + rt, y);
    pb.close();
    pb.finish()
}

/// Shapes one run, by its reading, and blends its glyphs onto the
/// pixmap. `word` is the text to shape and the run's bytes in it
/// (`LayoutDoc::run_word`): the run's text, with the letters of its
/// word that are in the runs beside it. The face is the one the layout
/// shaped the run in, so the glyphs are those of its line.
/// `line_height` is the row of the run's size in its layout.
pub(super) fn draw_run(
    pixmap: &mut Pixmap,
    fonts: &mut FontStore,
    run: &TextRun,
    word: (&str, std::ops::Range<usize>),
    family: &str,
    line_height: f32,
    y_top: DocY,
) {
    let shaped = shape_part(
        fonts,
        word.0,
        word.1,
        family,
        run.size,
        run.weight,
        run.italic,
        run.reading,
    );
    let color = Color::rgba(run.color.r, run.color.g, run.color.b, run.color.a);
    // The shaped line's baseline goes on the run's recorded baseline:
    // tops put together instead shift a run whose size differs from
    // its line's.
    let baseline = shaped.baseline(line_height);
    let (origin_x, origin_y) = (
        run.x + shaped.anchor(run.width),
        relative_y(run.baseline - DocY::from(baseline), y_top),
    );
    let (width, height) = (pixmap.width() as i32, pixmap.height() as i32);
    let data = pixmap.data_mut();
    let whole_y = origin_y.floor() as i32;
    shaped.draw(fonts, baseline, color, |x, y, c| {
        blend_pixel(data, width, height, origin_x as i32 + x, whole_y + y, c);
    });
}

/// Blends a shaped buffer's glyphs onto the pixmap, the buffer's origin
/// at (`origin_x`, `origin_y`). The whole pixel of the origin's height
/// is its floor, not its truncation. A line that begins above the
/// pixmap has an origin below zero: a truncation rounds it up, and the
/// line is then drawn one pixel lower than in a pixmap painted from
/// above it. `draw_run` places a run by the same rule.
pub(super) fn blend_buffer(
    pixmap: &mut Pixmap,
    fonts: &mut FontStore,
    buffer: &mut Buffer,
    color: Color,
    origin_x: f32,
    origin_y: f32,
) {
    let width = pixmap.width() as i32;
    let height = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let whole_y = origin_y.floor() as i32;
    buffer.draw(
        &mut fonts.font_system,
        &mut fonts.swash,
        color,
        |x, y, w, h, c| {
            for py in 0..h as i32 {
                for px in 0..w as i32 {
                    let (tx, ty) = (origin_x as i32 + x + px, whole_y + y + py);
                    blend_pixel(data, width, height, tx, ty, c);
                }
            }
        },
    );
}

/// Blends one pixel of a glyph over the pixmap's data, `width` by
/// `height` pixels. A place outside the pixmap is left out.
fn blend_pixel(data: &mut [u8], width: i32, height: i32, tx: i32, ty: i32, c: Color) {
    let alpha = c.a() as u32;
    if alpha == 0 || tx < 0 || ty < 0 || tx >= width || ty >= height {
        return;
    }
    let i = ((ty * width + tx) * 4) as usize;
    data[i] = blend(c.r(), data[i], alpha);
    data[i + 1] = blend(c.g(), data[i + 1], alpha);
    data[i + 2] = blend(c.b(), data[i + 2], alpha);
    data[i + 3] = 255;
}

/// Rasterizes one typeset math glyph from the swash cache by glyph id in
/// the math face; no shaping is involved, noad already positioned it. The
/// glyph's `y` is its baseline; the cache answers placement offsets from
/// that origin.
fn draw_math_glyph(pixmap: &mut Pixmap, fonts: &mut FontStore, g: &MathGlyph, y_top: DocY) {
    let (key, gx, gy) = cosmic_text::CacheKey::new(
        fonts.math_face,
        g.glyph,
        g.size,
        (g.x, relative_y(g.y, y_top)),
        cosmic_text::fontdb::Weight::NORMAL,
        cosmic_text::CacheKeyFlags::empty(),
    );
    let FontStore {
        font_system, swash, ..
    } = fonts;
    let Some(image) = swash.get_image(font_system, key).as_ref() else {
        return;
    };
    let left = gx + image.placement.left;
    let top = gy - image.placement.top;
    let width = pixmap.width() as i32;
    let height = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let (pw, ph) = (image.placement.width as i32, image.placement.height as i32);
    match image.content {
        cosmic_text::SwashContent::Mask => {
            for py in 0..ph {
                for px in 0..pw {
                    let alpha = image.data[(py * pw + px) as usize] as u32;
                    if alpha == 0 {
                        continue;
                    }
                    let (tx, ty) = (left + px, top + py);
                    if tx < 0 || ty < 0 || tx >= width || ty >= height {
                        continue;
                    }
                    let i = ((ty * width + tx) * 4) as usize;
                    data[i] = blend(g.color.r, data[i], alpha);
                    data[i + 1] = blend(g.color.g, data[i + 1], alpha);
                    data[i + 2] = blend(g.color.b, data[i + 2], alpha);
                    data[i + 3] = 255;
                }
            }
        }
        cosmic_text::SwashContent::Color => {
            for py in 0..ph {
                for px in 0..pw {
                    let s = ((py * pw + px) * 4) as usize;
                    let alpha = image.data[s + 3] as u32;
                    if alpha == 0 {
                        continue;
                    }
                    let (tx, ty) = (left + px, top + py);
                    if tx < 0 || ty < 0 || tx >= width || ty >= height {
                        continue;
                    }
                    let i = ((ty * width + tx) * 4) as usize;
                    data[i] = blend(image.data[s], data[i], alpha);
                    data[i + 1] = blend(image.data[s + 1], data[i + 1], alpha);
                    data[i + 2] = blend(image.data[s + 2], data[i + 2], alpha);
                    data[i + 3] = 255;
                }
            }
        }
        cosmic_text::SwashContent::SubpixelMask => {}
    }
}

/// Source-over blend of one channel; the destination is always opaque.
fn blend(src: u8, dst: u8, alpha: u32) -> u8 {
    ((src as u32 * alpha + dst as u32 * (255 - alpha)) / 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::load;
    use crate::layout::{layout, metrics, ViewConfig};
    use crate::style::theme::Rgba;
    use std::path::PathBuf;

    fn packed(c: Rgba) -> u32 {
        crate::paint::pixel(c.r, c.g, c.b)
    }

    #[test]
    fn a_rectangle_inside_the_margin_keeps_its_place_and_its_height() {
        assert_eq!(band_span(1000.5, 20.25, 990.0, 600.0), (10.5, 20.25));
        assert_eq!(band_span(750.0, 1100.0, 1000.0, 600.0), (-250.0, 1100.0));
    }

    #[test]
    fn a_code_panel_that_starts_far_above_the_band_still_fills_it() {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let body: String = (0..3000).map(|i| format!("line {i}\n")).collect();
        let doc = crate::doc::markdown::parse(format!("Text.\n\n```\n{body}```\n\nAfter.\n"));
        let cfg = ViewConfig::default();
        let lay = layout(&doc, &theme, &mut fonts, &mut media, &cfg, 400.0);
        let panel = lay
            .rects
            .iter()
            .filter(|r| r.color == theme.blocks.code_bg)
            .max_by(|a, b| a.height.total_cmp(&b.height))
            .expect("a code panel");
        let y_top = (lay.height / 2.0).floor();
        assert!(panel.y < y_top - 1000.0, "{} {}", panel.y, y_top);
        assert!(panel.y + panel.height > y_top + 1600.0);
        let pixels = band(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[],
            y_top,
            400,
            600,
        );
        assert_eq!(pixels[300 * 400 + 200], packed(theme.blocks.code_bg));
        assert_eq!(pixels[599 * 400 + 200], packed(theme.blocks.code_bg));
    }

    /// A page of text, a diagram, and one that is refused.
    fn diagram_page() -> (Document, LayoutDoc, FontStore, MediaCache) {
        let doc = crate::doc::markdown::parse(
            "Text.\n\n```mermaid\npie\n\"A\" : 3\n\"B\" : 1\n```\n\n\
             ```mermaid\npie\n\"A\" : -1\n```\n",
        );
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let theme = Theme::default_dark();
        let cfg = ViewConfig::default();
        let lay = layout(&doc, &theme, &mut fonts, &mut media, &cfg, 900.0);
        (doc, lay, fonts, media)
    }

    #[test]
    fn a_diagram_is_painted_at_its_place_over_the_selection() {
        let (doc, lay, mut fonts, mut media) = diagram_page();
        let theme = Theme::default_dark();
        let place = lay
            .images
            .iter()
            .find(|image| image.diagram_block().is_some());
        let place = place.expect("a diagram");
        let Placed::Diagram {
            diagram, palette, ..
        } = &place.what
        else {
            panic!("a diagram");
        };
        let lit = DecoRect::fill(
            place.x,
            place.y,
            place.width,
            DocY::from(place.height),
            theme.ui.selection_bg,
        );
        // The band starts above the diagram, then inside it.
        for (y_top, extra) in [
            (0.0, None),
            (place.y.floor() + 101.0, None),
            (20.0, Some(lit)),
        ] {
            let extra: Vec<DecoRect> = extra.into_iter().collect();
            let pixels = band(
                &lay, &doc, &theme, &mut fonts, &mut media, &extra, y_top, 900, 700,
            );
            let mut alone = Pixmap::new(900, 700).unwrap();
            let bg = theme.surface.background;
            alone.fill(tiny_skia::Color::from_rgba8(bg.r, bg.g, bg.b, 255));
            if !extra.is_empty() {
                let mut empty = lay_of_nothing(&mut fonts, &mut media);
                empty.rects = extra;
                let under = band(
                    &empty,
                    &doc,
                    &theme,
                    &mut fonts,
                    &mut media,
                    &[],
                    y_top,
                    900,
                    700,
                );
                for (pixel, color) in alone.pixels_mut().iter_mut().zip(under) {
                    let [_, r, g, b] = color.to_be_bytes();
                    *pixel = tiny_skia::ColorU8::from_rgba(r, g, b, 255).premultiply();
                }
            }
            let top = relative_y(place.y, y_top);
            super::super::diagram::paint(
                &mut alone,
                &mut fonts,
                &lay.measures(),
                diagram,
                palette,
                place.x,
                top,
            );
            let (from, to) = (top.max(0.0).ceil() as u32, (top + place.height) as u32);
            let mut drawn = 0;
            for y in from..to.min(700) {
                for x in 0..900 {
                    let want = alone.pixel(x, y).unwrap();
                    let want = crate::paint::pixel(want.red(), want.green(), want.blue());
                    assert_eq!(pixels[(y * 900 + x) as usize], want, "{x} {y} at {y_top}");
                    drawn += usize::from(want != packed(bg));
                }
            }
            assert!(drawn > 20_000, "{drawn} pixels of a diagram at {y_top}");
        }
    }

    /// A layout with nothing on it, to hold the rectangles of a test.
    fn lay_of_nothing(fonts: &mut FontStore, media: &mut MediaCache) -> LayoutDoc {
        let doc = crate::doc::markdown::parse("");
        let theme = Theme::default_dark();
        layout(&doc, &theme, fonts, media, &ViewConfig::default(), 900.0)
    }

    #[test]
    fn the_reason_of_a_refused_diagram_is_painted_under_its_panel() {
        let (doc, lay, mut fonts, mut media) = diagram_page();
        let theme = Theme::default_dark();
        let note = lay.images.last().expect("a note");
        assert!(matches!(note.what, Placed::Note { .. }));
        for above in [40.0, 400.0] {
            let y_top = note.y - above;
            let pixels = band(
                &lay,
                &doc,
                &theme,
                &mut fonts,
                &mut media,
                &[],
                y_top,
                900,
                600,
            );
            // The rows and the columns with ink, under the panel.
            let bg = packed(theme.surface.background);
            let from = above as usize;
            let inked: Vec<(usize, usize)> = (from..600)
                .flat_map(|y| (0..900).map(move |x| (x, y)))
                .filter(|(x, y)| pixels[y * 900 + x] != bg)
                .collect();
            let low = inked.iter().map(|(_, y)| *y).max().expect("ink");
            let high = inked.iter().map(|(_, y)| *y).min().unwrap();
            let left = inked.iter().map(|(x, _)| *x).min().unwrap() as f32;
            let right = inked.iter().map(|(x, _)| *x).max().unwrap() as f32;
            assert!(high >= from && low <= from + note.height.ceil() as usize);
            assert!(low - high > 8, "the height of a line of text");
            assert!((left - note.x).abs() < 3.0, "{left}");
            assert!((right - note.x - note.width).abs() < 4.0, "{right}");
            // It is in the color of a comment.
            let muted = theme.syntax.comment;
            assert!(inked
                .iter()
                .any(|(x, y)| pixels[y * 900 + x] == packed(muted)));
        }
    }

    #[test]
    fn a_rectangle_that_reaches_past_the_margin_is_clipped_to_it() {
        // From 256 px above the band to 256 px under it.
        assert_eq!(band_span(0.0, 10_000.0, 5_000.0, 600.0), (-256.0, 1_112.0));
        assert_eq!(band_span(5_100.0, 5_000.0, 5_000.0, 600.0), (100.0, 756.0));
        assert_eq!(band_span(0.0, 5_100.0, 5_000.0, 600.0), (-256.0, 356.0));
    }

    fn corner_pixel(doc: &Document) -> u32 {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let lay = layout(
            doc,
            &theme,
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            400.0,
        );
        band(&lay, doc, &theme, &mut fonts, &mut media, &[], 0.0, 40, 40)[0]
    }

    #[test]
    fn the_direct_frame_and_the_band_slice_agree_at_a_fractional_scroll() {
        use crate::paint::scroll::{frame_offset, BandCache};
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let text: String = (0..40).map(|i| format!("let value_{i} = {i};\n")).collect();
        let doc = load::code_document(Some("rust"), &text);
        let lay = layout(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            300.0,
        );
        let (width, viewport) = (300u32, 100u32);
        let scroll = 50.6;
        let exact = band(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[],
            scroll,
            width,
            viewport,
        );
        let whole = band(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[],
            50.0,
            width,
            viewport,
        );
        assert_ne!(exact, whole, "a fraction of a pixel moves the glyphs");
        let direct = band(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[],
            frame_offset(scroll),
            width,
            viewport,
        );
        let cache = BandCache::repaint(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[],
            None,
            scroll,
            width,
            viewport,
            0.0,
        );
        assert_eq!(
            direct,
            cache.view(frame_offset(scroll), viewport),
            "the frame after a keystroke and the band frame after it paint the same pixels"
        );
    }

    /// A line, a line number, an image or a plain box that begins above
    /// the painted range has a place below zero. It is drawn on the
    /// same pixels as in a range painted from above it: a frame painted
    /// directly and the band's frame after it show the same view.
    #[test]
    fn a_frame_painted_directly_equals_the_band_s_slice_at_each_zoom() {
        use crate::paint::scroll::BandCache;
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let code: String = (0..400)
            .map(|i| format!("let value_{i} = {i}; // gÿ Ålpha\n"))
            .collect();
        let page: String = (0..60)
            .map(|i| {
                format!(
                    "Paragraph {i} of the page, long enough to take two rows at this width \
                     of the window.\n\n![picture](tests/fixtures/oryx-test.png)\n\n"
                )
            })
            .collect();
        // Quotes that hold rules alone, short and tall, a rule between
        // them and a quote inside a quote. The page has no text and no
        // rounded box: a line of text a hair under a whole pixel can
        // still be a pixel apart between the two frames, and a round
        // corner a few levels of a channel.
        let quotes: String = (0..40)
            .map(|i| {
                let tall = "> ***\n>\n".repeat(2 + 10 * usize::from(i % 4 == 0));
                format!("{tall}\n***\n\n> > ***\n\n***\n\n")
            })
            .collect();
        struct Case {
            name: &'static str,
            doc: Document,
            /// The layout places pictures.
            pictures: bool,
            /// The layout makes boxes, plain ones alone.
            boxes: bool,
            /// The frame boxes each line, as a selection does.
            selection: bool,
        }
        let case = |name, doc, pictures, boxes, selection| Case {
            name,
            doc,
            pictures,
            boxes,
            selection,
        };
        let rust = || load::code_document(Some("rust"), &code);
        let docs = [
            case("a Rust file", rust(), false, false, false),
            case(
                "a Rust file with a selection over its lines",
                rust(),
                false,
                false,
                true,
            ),
            case(
                "a page with pictures",
                crate::doc::markdown::parse(page),
                true,
                false,
                false,
            ),
            case(
                "a page of quotes and rules",
                crate::doc::markdown::parse(quotes),
                false,
                true,
                false,
            ),
        ];
        let (width, viewport) = (420u32, 180u32);
        let gray = Rgba {
            r: 128,
            g: 128,
            b: 128,
            a: 255,
        };
        // The first frame that differs of each document, zoom and margin.
        let mut apart: Vec<String> = Vec::new();
        for case in &docs {
            let (name, doc) = (case.name, &case.doc);
            for zoom in [1.0f32, 1.1, 1.25, 1.5, 2.0] {
                let cfg = ViewConfig {
                    zoom,
                    ..ViewConfig::default()
                };
                let lay = layout(doc, &theme, &mut fonts, &mut media, &cfg, width as f32);
                assert_eq!(
                    lay.images.is_empty(),
                    !case.pictures,
                    "{name}: the page has its pictures"
                );
                let plain = |r: &&DecoRect| {
                    r.radius_top == 0.0
                        && r.radius_bottom == 0.0
                        && r.stroke == 0.0
                        && !r.anti_alias
                };
                assert_eq!(
                    !lay.rects.is_empty(),
                    case.boxes,
                    "{name}: the page has its boxes"
                );
                assert!(
                    lay.rects.iter().all(|r| plain(&r)),
                    "{name}: each box of the page is plain"
                );
                for numbers in [None, Some(gray)] {
                    for step in 0..24u32 {
                        let scroll = DocY::from(2 * viewport) + 3.0 + 29.0 * DocY::from(step);
                        assert!(
                            scroll + DocY::from(3 * viewport) < lay.height,
                            "{name}: a document too short for the test"
                        );
                        let extra: Vec<DecoRect> = if case.selection {
                            let lo = scroll - 4.0 * DocY::from(viewport);
                            let hi = scroll + 5.0 * DocY::from(viewport);
                            crate::layout::code_lines_in(&lay, doc, lo..hi)
                                .into_iter()
                                .flat_map(|(block, lines)| {
                                    lines
                                        .filter_map(|line| lay.code_line_seat(block, line))
                                        .map(|seat| {
                                            DecoRect::fill(
                                                seat.x,
                                                seat.y,
                                                200.0,
                                                DocY::from(seat.height),
                                                theme.ui.selection_bg,
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let direct = band_numbered(
                            &lay, doc, &theme, &mut fonts, &mut media, &extra, numbers, scroll,
                            width, viewport,
                        );
                        let cache = BandCache::repaint(
                            &lay, doc, &theme, &mut fonts, &mut media, &extra, numbers, scroll,
                            width, viewport, 0.0,
                        );
                        let view = cache.view(scroll, viewport);
                        let w = width as usize;
                        let row = (0..viewport as usize)
                            .find(|r| direct[r * w..(r + 1) * w] != view[r * w..(r + 1) * w]);
                        if let Some(row) = row {
                            apart.push(format!(
                                "{name}, zoom {zoom}, numbers {}, scroll {scroll}: row {row}",
                                numbers.is_some()
                            ));
                            break;
                        }
                    }
                }
            }
        }
        assert!(
            apart.is_empty(),
            "a frame painted directly differs from the band's slice:\n{}",
            apart.join("\n")
        );
    }

    /// Typewriter mode lets the view show an empty space under the end
    /// of the page, the tail. A band painted with that tail holds the
    /// view, and its slice is the frame painted directly: the rows of
    /// the page, then the page's color down to the view's bottom.
    #[test]
    fn a_band_under_the_end_of_the_page_equals_a_frame_painted_directly() {
        use crate::paint::scroll::BandCache;
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let gray = Rgba {
            r: 128,
            g: 128,
            b: 128,
            a: 255,
        };
        let (width, viewport) = (420u32, 180u32);
        let w = width as usize;
        // A file taller than the band, and one shorter than a view.
        for lines in [400usize, 3] {
            let code: String = (0..lines)
                .map(|i| format!("let value_{i} = {i}; // gÿ Ålpha\n"))
                .collect();
            let doc = load::code_document(Some("rust"), &code);
            let ground = paper(&doc, &theme);
            let ground = crate::paint::pixel(ground.r, ground.g, ground.b);
            for zoom in [1.0f32, 1.1, 1.25] {
                let cfg = ViewConfig {
                    zoom,
                    ..ViewConfig::default()
                };
                let lay = layout(&doc, &theme, &mut fonts, &mut media, &cfg, width as f32);
                let tail = DocY::from(viewport / 2);
                let last = (lay.height + tail - DocY::from(viewport)).max(0.0);
                for numbers in [None, Some(gray)] {
                    for back in [0.0, 1.0, 17.5, 44.0, 89.0, 90.0, 200.0] {
                        let scroll = (last - back).max(0.0).floor();
                        let direct = band_numbered(
                            &lay,
                            &doc,
                            &theme,
                            &mut fonts,
                            &mut media,
                            &[],
                            numbers,
                            scroll,
                            width,
                            viewport,
                        );
                        let cache = BandCache::repaint(
                            &lay,
                            &doc,
                            &theme,
                            &mut fonts,
                            &mut media,
                            &[],
                            numbers,
                            scroll,
                            width,
                            viewport,
                            tail,
                        );
                        assert!(
                            !cache.needs_repaint(scroll, viewport as f32),
                            "{lines} lines, zoom {zoom}, scroll {scroll}: the band holds the view"
                        );
                        let view = cache.view(scroll, viewport);
                        let row = (0..viewport as usize)
                            .find(|r| direct[r * w..(r + 1) * w] != view[r * w..(r + 1) * w]);
                        assert_eq!(
                            row, None,
                            "{lines} lines, zoom {zoom}, scroll {scroll}: the first row that differs"
                        );
                        // Under the end of the page, the page's color.
                        let end = (lay.height - scroll).ceil().max(0.0) as usize;
                        let under = direct[end.min(viewport as usize) * w..]
                            .iter()
                            .all(|pixel| *pixel == ground);
                        assert!(
                            under,
                            "{lines} lines, zoom {zoom}, scroll {scroll}: the rows under the page"
                        );
                    }
                }
            }
        }
    }

    /// The rule of `whole_box`, a line per place a box can have in a
    /// picture of 100 by 600 pixels.
    #[test]
    fn a_plain_box_takes_its_whole_pixels_by_floor() {
        let gray = Rgba {
            r: 128,
            g: 128,
            b: 128,
            a: 255,
        };
        let rows = |y: DocY, height: DocY, y_top: DocY| {
            whole_box(&DecoRect::fill(0.0, y, 10.0, height, gray), y_top, 100, 600)
                .map(|r| (r.top(), r.bottom()))
        };
        // Inside the picture: the floor of the top, the floor of the height.
        assert_eq!(rows(1020.6, 33.0, 1000.0), Some((20.0, 53.0)));
        assert_eq!(rows(1020.6, 33.9, 1000.0), Some((20.0, 53.0)));
        // Above its top, by a part of a pixel and by whole pixels: the
        // same rows of the document, cut at the picture's top.
        assert_eq!(rows(980.6, 53.0, 1000.0), Some((0.0, 33.0)));
        assert_eq!(rows(996.0, 10.0, 1000.0), Some((0.0, 6.0)));
        // Far above and far below.
        assert_eq!(rows(0.0, 10_000.0, 5_000.0), Some((0.0, 600.0)));
        assert_eq!(rows(100.7, 5_000.5, 5_000.0), Some((0.0, 100.0)));
        assert_eq!(rows(1599.9, 20.0, 1000.0), Some((599.0, 600.0)));
        // A height under a pixel fills one row.
        assert_eq!(rows(1020.6, 0.3, 1000.0), Some((20.0, 21.0)));
        assert_eq!(rows(1020.6, 0.0, 1000.0), Some((20.0, 21.0)));
        // Outside the picture.
        assert_eq!(rows(900.0, 99.5, 1000.0), None);
        assert_eq!(rows(1600.0, 20.0, 1000.0), None);

        let columns = |x: f32, width: f32| {
            whole_box(&DecoRect::fill(x, 0.0, width, 10.0, gray), 0.0, 100, 600)
                .map(|r| (r.left(), r.right()))
        };
        // A whole width at a part of a pixel keeps each column.
        assert_eq!(columns(61.0071, 32.0), Some((61.0, 93.0)));
        assert_eq!(columns(10.7, 3.3), Some((10.0, 13.0)));
        assert_eq!(columns(10.7, 0.4), Some((10.0, 11.0)));
        assert_eq!(columns(-2.5, 10.0), Some((0.0, 7.0)));
        assert_eq!(columns(95.2, 10.0), Some((95.0, 100.0)));
        assert_eq!(columns(100.0, 10.0), None);
        assert_eq!(columns(-20.0, 10.0), None);

        let along = |x: f32, width: f32| {
            let piece = DecoRect::fill(x, 0.0, width, 10.0, gray).along_text();
            whole_box(&piece, 0.0, 100, 600).map(|r| (r.left(), r.right()))
        };
        // The pieces of a line, each up to the pixel the next starts on.
        assert_eq!(along(10.7, 3.4), Some((10.0, 14.0)));
        assert_eq!(along(14.1, 3.8), Some((14.0, 17.0)));
        assert_eq!(along(17.9, 3.1), Some((17.0, 21.0)));
        // An edge a hair under a whole pixel is on that pixel.
        assert_eq!(along(17.9, 3.0999), Some((17.0, 21.0)));
        // A pixel at least, and cut to the picture.
        assert_eq!(along(10.2, 0.4), Some((10.0, 11.0)));
        assert_eq!(along(-2.5, 10.0), Some((0.0, 7.0)));
        assert_eq!(along(95.2, 10.0), Some((95.0, 100.0)));
        assert_eq!(along(-20.0, 10.0), None);
    }

    /// A struck or underlined phrase has a box per run: a run ends where
    /// the style or the script changes, and at each word of a justified
    /// row. The boxes touch in the layout, and on the pixels too.
    #[test]
    fn the_line_along_a_phrase_has_no_gap_on_the_page() {
        let theme = Theme::default_dark();
        let ground = theme.surface.background;
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let words = "one two *three* four \u{5e9}\u{5dc}\u{5d5}\u{5dd} six **seven** \
                     \u{645}\u{631}\u{62d}\u{628}\u{627} nine ten eleven twelve";
        let doc = crate::doc::markdown::parse(format!("~~{words}~~ and <u>{words}</u>\n"));
        let width = 500u32;
        for justify in [false, true] {
            for zoom in [0.8f32, 1.0, 1.1, 1.25, 1.5] {
                let cfg = ViewConfig {
                    zoom,
                    justify,
                    ..ViewConfig::default()
                };
                let lay = layout(&doc, &theme, &mut fonts, &mut media, &cfg, width as f32);
                let height = lay.height.ceil() as u32;
                let pixels = band(
                    &lay,
                    &doc,
                    &theme,
                    &mut fonts,
                    &mut media,
                    &[],
                    0.0,
                    width,
                    height,
                );
                let mut lines: Vec<&DecoRect> = lay.rects.iter().collect();
                lines.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
                for row in lines.chunk_by(|a, b| a.y == b.y) {
                    let (first, last) = (row[0], row[row.len() - 1]);
                    let from = first.x.floor() as usize;
                    // A row of two directions can run past the margin.
                    let to = (last.x + last.width).floor().min(width as f32) as usize;
                    let start = first.y.floor() as usize * width as usize;
                    let gap = (from..to).find(|x| pixels[start + x] == packed(ground));
                    assert_eq!(
                        gap,
                        None,
                        "zoom {zoom}, justified {justify}: a column of the line at {}, \
                         {} boxes from {from} to {to}",
                        first.y,
                        row.len()
                    );
                }
            }
        }
    }

    /// Random paragraphs with struck and underlined phrases, of words of
    /// three scripts, numbers and styles, at any zoom and width,
    /// justified or not: two boxes of a line that touch in the layout
    /// touch on the pixels, with one column in both at most.
    #[test]
    #[ignore]
    fn fuzz_line_along_a_text() {
        use proptest::prelude::*;
        const WORDS: [&str; 24] = [
            "the",
            "page",
            "a",
            "of",
            "lines,",
            "(and)",
            "it.",
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
            "\u{5e2}\u{5d5}\u{5dc}\u{5dd},",
            "\u{5d5}",
            "\u{645}\u{631}\u{62d}\u{628}\u{627}",
            "\u{641}\u{64a}",
            "\u{647}\u{200d}",
            "\u{25cc}\u{5b8}",
            "2024",
            "3.5",
            "\u{662}\u{660}\u{662}\u{664}",
            "[link](u)",
            "**bold**",
            "*slanted*",
            "`code`",
            "<sup>up</sup>",
            "[\u{5e9}\u{5dd}](u)",
            "**\u{646}\u{635}**",
        ];
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        let theme = Theme::default_dark();
        let fonts = std::cell::RefCell::new(FontStore::new());
        let borders = std::cell::Cell::new(0);
        proptest!(config, |(
            phrases in prop::collection::vec(
                (prop::collection::vec(0usize..WORDS.len(), 2..26), 0u8..4), 1..5),
            zoom in 0.5f32..3.5,
            width in 300.0f32..2300.0,
            justify in any::<bool>(),
        )| {
            let mut source = String::new();
            for (words, line) in &phrases {
                let text = words.iter().map(|at| WORDS[*at]).collect::<Vec<_>>().join(" ");
                source.push_str(&match line {
                    1 => format!("~~{text}~~ "),
                    2 => format!("<u>{text}</u> "),
                    3 => format!("<u>~~{text}~~</u> "),
                    _ => format!("{text} "),
                });
            }
            source.push('\n');
            let doc = crate::doc::markdown::parse(source.as_str());
            let mut media = MediaCache::offline(PathBuf::from("."));
            let cfg = ViewConfig { zoom, justify, ..ViewConfig::default() };
            let lay = layout(&doc, &theme, &mut fonts.borrow_mut(), &mut media, &cfg, width);
            let mut boxes: Vec<&DecoRect> = lay.rects.iter().filter(|r| r.along_text).collect();
            boxes.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
            for pair in boxes.windows(2) {
                let (one, next) = (pair[0], pair[1]);
                if one.y != next.y || (one.x + one.width - next.x).abs() > JOIN {
                    continue;
                }
                // A row of two directions can start past the left
                // margin, outside the picture.
                let columns = |piece| whole_box(piece, one.y.floor(), 100_000, 100);
                let (Some(left), Some(right)) = (columns(one), columns(next)) else {
                    continue;
                };
                borders.set(borders.get() + 1);
                let shared = left.right() - right.left();
                prop_assert!(
                    shared == 0.0 || shared == 1.0,
                    "{shared} columns in both of {one:?} and {next:?}, zoom {zoom}, \
                     {width} wide, justified {justify}, in {source:?}"
                );
            }
        });
        assert!(borders.get() > 0, "no two boxes of a line touch");
    }

    /// Plain boxes from `base` down, at places and of sizes with a part
    /// of a pixel: one that begins above a view at `base + 220`, a whole
    /// height at a part of a pixel, one that reaches past the margin on
    /// both sides, two thin lines, then a column of small boxes.
    fn plain_boxes(base: DocY, color: Rgba) -> Vec<DecoRect> {
        let mut boxes = vec![
            DecoRect::fill(10.3, base + 180.2, 40.25, 250.9, color),
            DecoRect::fill(60.0, base + 700.44, 30.0, 66.0, color),
            DecoRect::fill(100.5, base - 500.0, 3.3, 3000.7, color),
            DecoRect::fill(120.7, base + 290.4, 50.0, 1.1, color),
            DecoRect::fill(120.7, base + 340.9, 50.0, 1.5, color),
        ];
        boxes.extend((0..40u8).map(|i| {
            let step = f32::from(i);
            DecoRect::fill(
                200.0 + 6.37 * step,
                base + 23.37 * DocY::from(i),
                if i % 2 == 0 { 5.0 } else { 4.6 },
                if i % 3 == 0 { 66.0 } else { 41.7 },
                color,
            )
        }));
        boxes
    }

    /// The first row by which a view painted from `scroll` differs from
    /// the same rows of a picture of `tall` rows painted from `above`.
    fn first_row_apart(boxes: &[DecoRect], scroll: DocY, above: DocY, tall: u32) -> Option<usize> {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let doc = load::plain_document("\n");
        let (width, viewport) = (480u32, 300u32);
        let lay = layout(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            width as f32,
        );
        let direct = band(
            &lay, &doc, &theme, &mut fonts, &mut media, boxes, scroll, width, viewport,
        );
        let whole = band(
            &lay, &doc, &theme, &mut fonts, &mut media, boxes, above, width, tall,
        );
        let w = width as usize;
        let skip = (scroll - above) as usize;
        (0..viewport as usize)
            .find(|r| direct[r * w..(r + 1) * w] != whole[(skip + r) * w..(skip + r + 1) * w])
    }

    /// A plain box fills the same pixels of the document from each
    /// whole top: the view's own, where the box begins above the
    /// picture, and a top above it, where the box is inside.
    #[test]
    fn a_plain_box_fills_the_same_pixels_from_the_view_s_top_and_from_above_it() {
        let theme = Theme::default_dark();
        let boxes = plain_boxes(800.0, theme.ui.selection_bg);
        let apart: Vec<String> = (0..12u32)
            .filter_map(|step| {
                let scroll = 1020.0 + 37.0 * DocY::from(step);
                first_row_apart(&boxes, scroll, scroll - 700.0, 1500)
                    .map(|row| format!("scroll {scroll}: row {row}"))
            })
            .collect();
        assert!(
            apart.is_empty(),
            "a view differs from the picture painted from above it:\n{}",
            apart.join("\n")
        );
    }

    /// The same in a picture over 8191 rows, which tiny-skia fills by
    /// another rule: the band of a view over 1638 rows high.
    #[test]
    fn a_plain_box_fills_the_same_pixels_in_a_picture_over_8191_rows() {
        let theme = Theme::default_dark();
        let boxes = plain_boxes(4300.0, theme.ui.selection_bg);
        let apart: Vec<String> = [4520.0, 4557.0, 4816.0]
            .into_iter()
            .filter_map(|scroll| {
                first_row_apart(&boxes, scroll, scroll - 4000.0, 8400)
                    .map(|row| format!("scroll {scroll}: row {row}"))
            })
            .collect();
        assert!(
            apart.is_empty(),
            "a view differs from the picture over 8191 rows:\n{}",
            apart.join("\n")
        );
    }

    #[test]
    fn a_code_file_paints_the_page_in_the_code_background() {
        let theme = Theme::default_dark();
        let doc = load::code_document(Some("rust"), "let x = 1;\n");
        assert_eq!(
            corner_pixel(&doc),
            packed(theme.blocks.code_bg),
            "a page that is code keeps the theme's code background"
        );
        let prose = load::plain_document("hello\n");
        assert_eq!(
            corner_pixel(&prose),
            packed(theme.surface.background),
            "prose keeps the page background"
        );
    }

    /// softbuffer's `XRGB8888` buffer leaves the top byte unused, and
    /// KWin 6.8 reads it as the pixel's opacity: a zero there drew the
    /// window transparent. Each pixel of a band carries 0xFF there.
    #[test]
    fn every_pixel_of_a_band_is_opaque() {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let doc = load::code_document(Some("rust"), "let x = 1;\n");
        let lay = layout(
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &ViewConfig::default(),
            200.0,
        );
        let pixels = band(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[],
            0.0,
            200,
            60,
        );
        let clear = pixels.iter().find(|px| *px >> 24 != 0xFF);
        assert_eq!(clear, None, "a pixel without 0xFF in its top byte");
    }

    /// The painter takes the height of a row from the layout: a band
    /// that begins low in a tall row, under where a standard row ends,
    /// still paints the text of that row.
    #[test]
    fn a_band_that_begins_low_in_a_tall_row_paints_its_text() {
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("."));
        let doc = crate::doc::markdown::parse("gjpqy gjpqy gjpqy\n");
        let cfg = ViewConfig {
            measures: metrics::Measures {
                line: 3.0,
                gap: 1.0,
            },
            ..ViewConfig::default()
        };
        let lay = layout(&doc, &theme, &mut fonts, &mut media, &cfg, 400.0);
        let top = lay.runs[0].y.floor();
        // A standard row of this text ends 33 pixels under its top.
        let (skip, rows) = (34_u32, 70_u32);
        let whole = band(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[],
            top,
            400,
            rows,
        );
        let low = band(
            &lay,
            &doc,
            &theme,
            &mut fonts,
            &mut media,
            &[],
            top + DocY::from(skip),
            400,
            rows - skip,
        );
        let paper = packed(theme.surface.background);
        assert!(
            low.iter().any(|pixel| *pixel != paper),
            "the text of the row is painted"
        );
        assert_eq!(
            low,
            whole[(skip * 400) as usize..],
            "as in a band that begins above the row"
        );
    }
    /// A run painted as `draw_run` painted it before `shape`: from a
    /// buffer of its text, whose own letters give the direction.
    fn draw_from_a_buffer(
        pixmap: &mut Pixmap,
        fonts: &mut FontStore,
        run: &TextRun,
        text: &str,
        family: &str,
        line_height: f32,
        y_top: DocY,
    ) {
        use cosmic_text::{Attrs, Family, Metrics, Shaping, Style, Weight};
        let mut buffer = Buffer::new(&mut fonts.font_system, Metrics::new(run.size, line_height));
        buffer.set_size(&mut fonts.font_system, None, None);
        let mut attrs = Attrs::new()
            .family(Family::Name(family))
            .weight(Weight(run.weight));
        if run.italic {
            attrs = attrs.style(Style::Italic);
        }
        buffer.set_text(
            &mut fonts.font_system,
            &crate::style::fonts::shapable(text),
            &attrs,
            Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(&mut fonts.font_system, false);
        let color = Color::rgba(run.color.r, run.color.g, run.color.b, run.color.a);
        let line = buffer.layout_runs().next().expect("a line");
        let (baseline, anchor) = (
            line.line_y,
            if line.rtl {
                run.width - line.line_w
            } else {
                0.0
            },
        );
        let (origin_x, origin_y) = (
            run.x + anchor,
            relative_y(run.baseline - DocY::from(baseline), y_top),
        );
        blend_buffer(pixmap, fonts, &mut buffer, color, origin_x, origin_y);
    }

    /// `draw_run` paints a run on the pixels a buffer of its text
    /// paints it on: read alone, and with the direction of a text of
    /// one direction, in a box wider than the text as a justified
    /// group's is, from a top that is not a whole pixel.
    #[test]
    fn a_run_is_painted_as_from_a_buffer() {
        use crate::style::fonts::{
            Reading, ARABIC_FAMILY, BODY_FAMILY, CODE_FAMILY, HEBREW_FAMILY,
        };
        let mut fonts = FontStore::new();
        let cases = [
            ("hello world, office fi", BODY_FAMILY, 400, false, Reading::LeftToRight),
            ("bold words ", BODY_FAMILY, 700, false, Reading::LeftToRight),
            ("italic words", BODY_FAMILY, 400, true, Reading::LeftToRight),
            ("\tlet x = a != b;", CODE_FAMILY, 400, false, Reading::LeftToRight),
            (
                "\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645} ",
                ARABIC_FAMILY,
                400,
                false,
                Reading::RightToLeft,
            ),
            (
                "\u{5e9}\u{5dc}\u{5d5}\u{5dd} (\u{5e2}\u{5d5}\u{5dc}\u{5dd})",
                HEBREW_FAMILY,
                700,
                false,
                Reading::RightToLeft,
            ),
            (
                "abc \u{5e9}\u{5dc}\u{5d5}\u{5dd} 25 def",
                BODY_FAMILY,
                400,
                false,
                Reading::Alone,
            ),
        ];
        let mut out = LayoutDoc::default();
        for (text, family, weight, italic, reading) in cases {
            for (size, y_top) in [(16.0_f32, 0.0), (21.3, 3.4)] {
                let row = metrics::LINE_HEIGHT * size;
                let natural = crate::style::fonts::shape(
                    &mut fonts, text, family, size, weight, italic, reading,
                )
                .width;
                for reading in [reading, Reading::Alone] {
                    let run = TextRun {
                        text: out.side_ref(text),
                        x: 20.3,
                        y: 12.0,
                        baseline: 12.0 + DocY::from(0.75 * row),
                        width: natural + 9.5,
                        size,
                        rise: 0.0,
                        line_height: row,
                        family: out.family_id(family),
                        weight,
                        italic,
                        color: Rgba {
                            r: 230,
                            g: 120,
                            b: 40,
                            a: 255,
                        },
                        block: 0,
                        span: usize::MAX,
                        reading,
                        line_rtl: false,
                        before: 0,
                        after: 0,
                    };
                    let ground = tiny_skia::Color::from_rgba8(20, 30, 40, 255);
                    let mut new = Pixmap::new(420, 80).expect("a pixmap");
                    new.fill(ground);
                    let blank = new.data().to_vec();
                    let mut old = new.clone();
                    let whole = (text, 0..text.len());
                    draw_run(&mut new, &mut fonts, &run, whole, family, row, y_top);
                    draw_from_a_buffer(&mut old, &mut fonts, &run, text, family, row, y_top);
                    assert!(
                        new.data() != blank.as_slice(),
                        "{text:?}: something is drawn"
                    );
                    assert!(
                        new.data() == old.data(),
                        "{text:?} at {size}, {reading:?}: other pixels than from a buffer"
                    );
                }
            }
        }
    }
}
