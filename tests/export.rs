//! Exported PDFs read back through an independent parser, so the
//! assertions are what a reader sees rather than what we just wrote.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use lopdf::Document as Pdf;

use oryx::doc::images::MediaCache;
use oryx::doc::markdown;
use oryx::doc::model::Document;
use oryx::export::paginate::{paginate, Paginator};
use oryx::export::{pdf, ExportPass, ExportSettings, Orientation, PageGeometry, PageSize};
use oryx::layout::metrics::Measures;
use oryx::layout::{layout, layout_begin, layout_step, ViewConfig};
use oryx::style::fonts::FontStore;
use oryx::style::theme::Theme;

#[path = "fixtures/epub_common.rs"]
mod epub_common;

fn export_to_bytes(doc: &Document, page: PageSize) -> Vec<u8> {
    export_with(doc, page, false)
}

/// A book export: the same pass with the authored table of contents
/// driving the PDF outline.
fn export_book(book: &oryx::doc::epub::Book) -> Vec<u8> {
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    export_book_with(book, &mut media)
}

fn export_book_with(book: &oryx::doc::epub::Book, media: &mut MediaCache) -> Vec<u8> {
    let mut fonts = FontStore::new();
    let cfg = ViewConfig {
        body_size: 11.0,
        code_size: 9.0,
        zoom: 1.0,
        print: true,
        ..ViewConfig::default()
    };
    let theme = Theme::default_dark();
    let geometry = PageGeometry::new(PageSize::A4, Orientation::Portrait, cfg.body_size);
    let settings = ExportSettings {
        body_size: cfg.body_size,
        code_size: cfg.code_size,
        ..ExportSettings::default()
    };
    let doc = &book.document;
    let laid = layout(doc, &theme, &mut fonts, media, &cfg, geometry.width);
    let pages = paginate(doc, &laid, &geometry);
    let job = pdf::Job {
        doc,
        layout: &laid,
        theme: &theme,
        geometry: &geometry,
        settings: &settings,
        title: "test",
        toc: &book.toc,
    };
    pdf::build(&job, &pages, &mut fonts, media).expect("the export builds")
}

/// A cold book image, adopted as its stored source only, still embeds
/// as pixels: the export warms each image synchronously instead of
/// racing the decode pool.
#[test]
fn a_cold_book_image_exports_as_pixels() {
    let bytes = epub_common::book()
        .image("images/pic.png", epub_common::png_bytes(8, 4))
        .chapter(
            "one.xhtml",
            "<html><body><p><img src=\"../images/pic.png\"/></p></body></html>",
        )
        .build();
    let (_, _, job) = oryx::doc::epub::open_prefix(bytes.clone()).unwrap();
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    media.adopt(job.expect("images leave a job").take_sources());
    let book = oryx::doc::epub::open_book(bytes).unwrap();
    let pdf = Pdf::load_mem(&export_book_with(&book, &mut media)).unwrap();
    assert!(
        image_xobjects(&pdf) >= 1,
        "the image embeds, not the placeholder"
    );
}

#[test]
fn book_chapters_start_on_fresh_pages() {
    let bytes = epub_common::book()
        .chapter(
            "one.xhtml",
            "<html><body><p>Alpha chapter text.</p></body></html>",
        )
        .chapter(
            "two.xhtml",
            "<html><body><p>Beta chapter text.</p></body></html>",
        )
        .chapter(
            "three.xhtml",
            "<html><body><p>Gamma chapter text.</p></body></html>",
        )
        .build();
    let book = oryx::doc::epub::open_book(bytes).unwrap();
    let pdf = Pdf::load_mem(&export_to_bytes(&book.document, PageSize::A4)).unwrap();
    assert_eq!(pdf.get_pages().len(), 3, "one page per chapter");
    let first = pdf.extract_text(&[1]).unwrap();
    assert!(
        first.contains("Alpha") && !first.contains("Beta"),
        "{first}"
    );
    let second = pdf.extract_text(&[2]).unwrap();
    assert!(
        second.contains("Beta") && !second.contains("Gamma"),
        "{second}"
    );
    let third = pdf.extract_text(&[3]).unwrap();
    assert!(third.contains("Gamma"), "{third}");
}

/// A chapter that is a picture alone, such as a cover, has its page.
#[test]
fn a_chapter_of_one_picture_has_its_page() {
    let bytes = epub_common::book()
        .image("images/pic.png", epub_common::png_bytes(8, 4))
        .chapter(
            "cover.xhtml",
            "<html><body><p><img src=\"../images/pic.png\"/></p></body></html>",
        )
        .chapter(
            "one.xhtml",
            "<html><body><p>Alpha chapter text.</p></body></html>",
        )
        .chapter(
            "plate.xhtml",
            "<html><body><p><img src=\"../images/pic.png\"/></p></body></html>",
        )
        .build();
    let (_, _, job) = oryx::doc::epub::open_prefix(bytes.clone()).unwrap();
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    media.adopt(job.expect("images leave a job").take_sources());
    let book = oryx::doc::epub::open_book(bytes).unwrap();
    let pdf = Pdf::load_mem(&export_book_with(&book, &mut media)).unwrap();
    assert_eq!(pdf.get_pages().len(), 3, "one page per chapter");
    assert!(pdf.extract_text(&[2]).unwrap().contains("Alpha"));
}

#[test]
fn adjacent_and_trailing_chapter_breaks_collapse() {
    use oryx::doc::model::{Block, BlockKind, Span};
    let para = |text: &str| {
        Block::plain(BlockKind::Paragraph {
            spans: vec![Span::plain(text)],
        })
    };
    let chapter_break = |spine| Block::plain(BlockKind::ChapterBreak { spine });
    let doc = Document {
        blocks: vec![
            para("start"),
            chapter_break(1),
            chapter_break(2),
            para("end"),
            chapter_break(3),
        ],
        ..Document::default()
    };
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    assert_eq!(
        pdf.get_pages().len(),
        2,
        "adjacent markers make one break, a trailing one makes none"
    );
}

#[test]
fn markdown_page_breaks_start_fresh_pages() {
    let doc = markdown::parse(
        "Alpha text.\n\n<div style=\"page-break-after: always\"></div>\n\nBeta text.\n\n\\newpage\n\nGamma text.\n",
    );
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    assert_eq!(pdf.get_pages().len(), 3, "one page per stretch");
    let first = pdf.extract_text(&[1]).unwrap();
    assert!(
        first.contains("Alpha") && !first.contains("Beta"),
        "{first}"
    );
    let second = pdf.extract_text(&[2]).unwrap();
    assert!(
        second.contains("Beta") && !second.contains("Gamma"),
        "{second}"
    );
    let third = pdf.extract_text(&[3]).unwrap();
    assert!(third.contains("Gamma"), "{third}");
    // The one fill on a page is the background; the dashed line of the
    // screen, a row of filled paths, stays off the paper.
    for (_, id) in pdf.get_pages() {
        let content = String::from_utf8_lossy(&pdf.get_page_content(id)).to_string();
        let fills = content.matches("\nf\n").count();
        assert_eq!(fills, 1, "one fill, the background: {content}");
    }
}

/// Ledger probe: whole-book export wall time. Run with
/// ORYX_BOOK=<path> cargo test --release --test export book_export_probe -- --ignored --nocapture
/// Writes the PDF of a markdown file for a look at the pages, the way a
/// display proof looks at screenshots: `ORYX_MARKDOWN` names the file,
/// `ORYX_PDF` where the export goes.
#[test]
#[ignore]
fn markdown_export_probe() {
    let path = std::env::var("ORYX_MARKDOWN").expect("set ORYX_MARKDOWN");
    let out = std::env::var("ORYX_PDF").expect("set ORYX_PDF");
    let source = std::fs::read_to_string(&path).unwrap();
    let doc = markdown::parse(source);
    let bytes = export_to_bytes(&doc, PageSize::A4);
    std::fs::write(&out, &bytes).unwrap();
    let pages = Pdf::load_mem(&bytes).unwrap().get_pages().len();
    println!("export: {pages} pages, {} bytes of pdf", bytes.len());
}

#[test]
#[ignore]
fn book_export_probe() {
    let path = std::env::var("ORYX_BOOK").expect("set ORYX_BOOK");
    let book = oryx::doc::epub::open_book(std::fs::read(&path).unwrap()).unwrap();
    let t = Instant::now();
    let bytes = export_book(&book);
    let pages = Pdf::load_mem(&bytes).unwrap().get_pages().len();
    // ORYX_PDF names a file for the pages, for a look at them.
    if let Ok(out) = std::env::var("ORYX_PDF") {
        std::fs::write(&out, &bytes).unwrap();
    }
    println!(
        "export: {:?}, {} pages, {} bytes of pdf",
        t.elapsed(),
        pages,
        bytes.len()
    );
}

#[test]
fn the_pdf_outline_follows_the_book_toc() {
    let bytes = epub_common::book()
        .nav_doc(
            "<html><body><nav epub:type=\"toc\"><ol>\
             <li><a href=\"text/one.xhtml\">First Case</a></li>\
             <li><a href=\"text/two.xhtml\">Second Case</a><ol>\
             <li><a href=\"text/two.xhtml#tw\">A Twist</a></li></ol></li>\
             </ol></nav></body></html>",
        )
        .chapter(
            "one.xhtml",
            "<html><body><h1>Heading One</h1><p>First chapter text.</p></body></html>",
        )
        .chapter(
            "two.xhtml",
            "<html><body><h1 id=\"tw\">Heading Two</h1><p>Second chapter text.</p></body></html>",
        )
        .build();
    let book = oryx::doc::epub::open_book(bytes).unwrap();
    let pdf = Pdf::load_mem(&export_book(&book)).unwrap();
    assert_eq!(
        outline_titles(&pdf),
        vec!["First Case", "Second Case", "A Twist"],
        "the authored table of contents, not the heading scan"
    );
}

/// A book without any table of contents falls back to the heading scan;
/// a heading broken over lines with `<br>` bookmarks on one line.
#[test]
fn a_br_heading_bookmarks_on_one_line() {
    let bytes = epub_common::book()
        .chapter(
            "one.xhtml",
            "<html><body><h1>1<br/>&#160;<br/>LE MYST\u{c8}RE</h1><p>Text.</p></body></html>",
        )
        .build();
    let book = oryx::doc::epub::open_book(bytes).unwrap();
    let pdf = Pdf::load_mem(&export_book(&book)).unwrap();
    assert_eq!(outline_titles(&pdf), vec!["1 LE MYST\u{c8}RE"]);
}

fn export_with(doc: &Document, page: PageSize, page_numbers: bool) -> Vec<u8> {
    export_cfg(doc, page, Orientation::Portrait, page_numbers, None)
}

fn export_cfg(
    doc: &Document,
    page: PageSize,
    orientation: Orientation,
    page_numbers: bool,
    body_family: Option<&str>,
) -> Vec<u8> {
    export_spaced(doc, page, orientation, page_numbers, body_family, 100)
}

/// The one-shot build at a line spacing, a percent of the standard
/// space. The layout takes the measures the pass gives its own.
fn export_spaced(
    doc: &Document,
    page: PageSize,
    orientation: Orientation,
    page_numbers: bool,
    body_family: Option<&str>,
    line_spacing: u32,
) -> Vec<u8> {
    let mut fonts = FontStore::new();
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    let mut cfg = ViewConfig {
        body_size: 11.0,
        code_size: 9.0,
        zoom: 1.0,
        print: true,
        measures: Measures::spaced(line_spacing),
        ..ViewConfig::default()
    };
    if let Some(family) = body_family {
        cfg.body_family = family.to_string();
    }
    let theme = Theme::default_dark();
    let geometry = PageGeometry::new(page, orientation, cfg.body_size);
    let settings = ExportSettings {
        body_size: cfg.body_size,
        code_size: cfg.code_size,
        line_spacing,
        page,
        orientation,
        page_numbers,
        // The app seeds a markdown export from the viewer's markdown
        // preference, ragged by default; the suite exports the same way.
        justify: false,
        ..ExportSettings::default()
    };
    // The one-shot reference mirrors the pass's own gate, so the pin
    // against the streamed file compares like with like.
    cfg.justify = settings.justify && doc.justifiable();
    let laid = layout(doc, &theme, &mut fonts, &mut media, &cfg, geometry.width);
    let pages = paginate(doc, &laid, &geometry);
    let job = pdf::Job {
        doc,
        layout: &laid,
        theme: &theme,
        geometry: &geometry,
        settings: &settings,
        title: "test",
        toc: &[],
    };
    pdf::build(&job, &pages, &mut fonts, &mut media).expect("the export builds")
}

#[test]
fn a_short_document_exports_to_one_readable_page() {
    let doc = markdown::parse("# Title\n\nOne short paragraph.");
    let bytes = export_to_bytes(&doc, PageSize::A4);
    let pdf = Pdf::load_mem(&bytes).expect("a reader parses the file");
    assert_eq!(pdf.get_pages().len(), 1);
    let text = pdf.extract_text(&[1]).expect("text extracts");
    assert!(text.contains("One short paragraph."), "got {text:?}");
    assert!(text.contains("Title"), "got {text:?}");
}

#[test]
fn the_media_box_matches_the_chosen_page_size() {
    let doc = markdown::parse("Short.");
    let bytes = export_to_bytes(&doc, PageSize::Letter);
    let pdf = Pdf::load_mem(&bytes).unwrap();
    let (_, page) = pdf.get_pages().into_iter().next().unwrap();
    let media = pdf
        .get_object(page)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"MediaBox")
        .unwrap();
    let sizes: Vec<f32> = media
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_float().unwrap())
        .collect();
    assert_eq!(sizes, vec![0.0, 0.0, 612.0, 792.0]);
}

#[test]
fn a_landscape_export_writes_a_turned_media_box() {
    let doc = markdown::parse("Short.");
    let bytes = export_cfg(&doc, PageSize::Letter, Orientation::Landscape, false, None);
    let pdf = Pdf::load_mem(&bytes).unwrap();
    let (_, page) = pdf.get_pages().into_iter().next().unwrap();
    let media = pdf
        .get_object(page)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"MediaBox")
        .unwrap();
    let sizes: Vec<f32> = media
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_float().unwrap())
        .collect();
    assert_eq!(sizes, vec![0.0, 0.0, 792.0, 612.0]);
}

#[test]
fn a_long_document_pages_and_stays_readable() {
    let doc = markdown::parse("A paragraph that says something.\n\n".repeat(200).as_str());
    let bytes = export_to_bytes(&doc, PageSize::A4);
    let pdf = Pdf::load_mem(&bytes).unwrap();
    let count = pdf.get_pages().len();
    assert!(count > 3, "200 paragraphs make more than three pages");
    let last = count as u32;
    assert!(pdf
        .extract_text(&[last])
        .unwrap()
        .contains("says something"));
}

#[test]
fn the_document_carries_its_title_and_producer() {
    let doc = markdown::parse("Short.");
    let bytes = export_to_bytes(&doc, PageSize::A4);
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("oryx"), "the producer names the app");
}

fn annotation_uris(pdf: &Pdf) -> Vec<String> {
    let mut out = Vec::new();
    for (_, page_id) in pdf.get_pages() {
        let dict = pdf.get_object(page_id).unwrap().as_dict().unwrap();
        let Ok(annots) = dict.get(b"Annots").and_then(|a| a.as_array()) else {
            continue;
        };
        for entry in annots {
            let id = entry.as_reference().unwrap();
            let annot = pdf.get_object(id).unwrap().as_dict().unwrap();
            let Ok(action) = annot.get(b"A").and_then(|a| a.as_dict()) else {
                continue;
            };
            if let Ok(uri) = action.get(b"URI").and_then(|u| u.as_str()) {
                out.push(String::from_utf8_lossy(uri).to_string());
            }
        }
    }
    out
}

/// The page index an internal link points at, one-based, if there is one.
fn internal_destination_page(pdf: &Pdf) -> Option<usize> {
    let pages: Vec<_> = pdf.get_pages().into_iter().collect();
    for (_, page_id) in &pages {
        let dict = pdf.get_object(*page_id).unwrap().as_dict().unwrap();
        let Ok(annots) = dict.get(b"Annots").and_then(|a| a.as_array()) else {
            continue;
        };
        for entry in annots {
            let id = entry.as_reference().unwrap();
            let annot = pdf.get_object(id).unwrap().as_dict().unwrap();
            let Ok(action) = annot.get(b"A").and_then(|a| a.as_dict()) else {
                continue;
            };
            let Ok(dest) = action.get(b"D").and_then(|d| d.as_array()) else {
                continue;
            };
            let target = dest[0].as_reference().unwrap();
            return pages
                .iter()
                .position(|(_, id)| *id == target)
                .map(|at| at + 1);
        }
    }
    None
}

fn decode_title(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).to_string()
    }
}

fn outline_titles(pdf: &Pdf) -> Vec<String> {
    fn walk(pdf: &Pdf, id: lopdf::ObjectId, out: &mut Vec<String>) {
        let dict = pdf.get_object(id).unwrap().as_dict().unwrap();
        if let Ok(title) = dict.get(b"Title").and_then(|t| t.as_str()) {
            out.push(decode_title(title));
        }
        if let Ok(first) = dict.get(b"First").and_then(|f| f.as_reference()) {
            walk(pdf, first, out);
        }
        if let Ok(next) = dict.get(b"Next").and_then(|n| n.as_reference()) {
            walk(pdf, next, out);
        }
    }
    let catalog = pdf.catalog().unwrap();
    let Ok(root) = catalog.get(b"Outlines").and_then(|o| o.as_reference()) else {
        return Vec::new();
    };
    let dict = pdf.get_object(root).unwrap().as_dict().unwrap();
    let mut out = Vec::new();
    if let Ok(first) = dict.get(b"First").and_then(|f| f.as_reference()) {
        walk(pdf, first, &mut out);
    }
    out
}

fn image_xobjects(pdf: &Pdf) -> usize {
    pdf.objects
        .values()
        .filter(|object| {
            object.as_stream().is_ok_and(|stream| {
                stream
                    .dict
                    .get(b"Subtype")
                    .and_then(|s| s.as_name())
                    .is_ok_and(|name| name == b"Image")
            })
        })
        .count()
}

#[test]
fn an_external_link_becomes_a_uri_annotation() {
    let doc = markdown::parse("See [the site](https://oryx.example/docs).");
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    assert_eq!(
        annotation_uris(&pdf),
        vec!["https://oryx.example/docs".to_string()]
    );
}

#[test]
fn an_anchor_link_points_at_the_page_holding_its_heading() {
    let doc = markdown::parse(format!(
        "[jump](#target)\n\n{}\n## Target\n\nThe section.\n",
        "Filler paragraph here.\n\n".repeat(140)
    ));
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    let page = internal_destination_page(&pdf).expect("an internal destination");
    assert!(page > 1, "the heading is not on the first page, got {page}");
}

#[test]
fn the_outline_carries_every_heading_in_order() {
    let doc = markdown::parse("# One\n\ntext\n\n## Two\n\ntext\n\n# Three\n\ntext\n");
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    assert_eq!(outline_titles(&pdf), vec!["One", "Two", "Three"]);
}

#[test]
fn page_numbers_appear_only_when_they_are_on() {
    let doc = markdown::parse("Filler paragraph here.\n\n".repeat(200).as_str());
    let with = Pdf::load_mem(&export_with(&doc, PageSize::A4, true)).unwrap();
    let without = Pdf::load_mem(&export_with(&doc, PageSize::A4, false)).unwrap();
    let numbered = with.extract_text(&[2]).unwrap();
    let plain = without.extract_text(&[2]).unwrap();
    assert!(numbered.contains('2'), "the second page is numbered");
    assert!(!plain.contains('2'), "no number when they are off");
}

#[test]
fn a_repeated_image_is_embedded_once() {
    let doc = markdown::parse("![logo](oryx-test.png)\n\n".repeat(40).as_str());
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    let count = image_xobjects(&pdf);
    assert!(count >= 1, "the image is embedded at all");
    assert!(count <= 2, "one source, one image and at most its mask");
}

fn image_sample_widths(pdf: &Pdf) -> Vec<i64> {
    pdf.objects
        .values()
        .filter_map(|object| {
            let stream = object.as_stream().ok()?;
            let subtype = stream.dict.get(b"Subtype").ok()?.as_name().ok()?;
            (subtype == b"Image").then(|| stream.dict.get(b"Width").ok()?.as_i64().ok())?
        })
        .collect()
}

#[test]
fn an_image_is_embedded_at_its_own_resolution() {
    // The fixture is 220 pixels square and lands in a box of about 110
    // points, so sampling at the placed size would halve it.
    let doc = markdown::parse("![logo](oryx-test.png)");
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    let widths = image_sample_widths(&pdf);
    assert!(!widths.is_empty(), "the image is embedded");
    for width in widths {
        assert_eq!(width, 220, "the source's own pixels, not the placed size");
    }
}

/// Every descendant font in the file: its subtype and which font file
/// entry its descriptor carries.
fn cid_fonts(pdf: &Pdf) -> Vec<(String, bool, bool)> {
    pdf.objects
        .values()
        .filter_map(|object| {
            let dict = object.as_dict().ok()?;
            let subtype = dict.get(b"Subtype").ok()?.as_name().ok()?;
            let subtype = String::from_utf8_lossy(subtype).to_string();
            if subtype != "CIDFontType0" && subtype != "CIDFontType2" {
                return None;
            }
            let descriptor = dict.get(b"FontDescriptor").ok()?.as_reference().ok()?;
            let descriptor = pdf.get_object(descriptor).ok()?.as_dict().ok()?;
            Some((
                subtype,
                descriptor.get(b"FontFile2").is_ok(),
                descriptor.get(b"FontFile3").is_ok(),
            ))
        })
        .collect()
}

#[test]
fn a_truetype_face_embeds_as_cidfonttype2_with_fontfile2() {
    let doc = markdown::parse("Some body text in the bundled face.");
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    let fonts = cid_fonts(&pdf);
    assert!(!fonts.is_empty(), "the file embeds a font");
    for (subtype, file2, file3) in fonts {
        assert_eq!(subtype, "CIDFontType2", "the bundled faces are TrueType");
        assert!(file2 && !file3, "TrueType data rides FontFile2");
    }
}

/// The face the shaper draws a word of `family` in, at the weight the
/// layout asks the family for a text of weight `asked`.
fn drawn_in(fonts: &mut FontStore, family: &str, asked: u16) -> Option<cosmic_text::fontdb::ID> {
    use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Weight};
    let weight = fonts.weight_for(family, Weight(asked));
    let mut buffer = Buffer::new(&mut fonts.font_system, Metrics::new(11.0, 14.0));
    buffer.set_size(&mut fonts.font_system, None, None);
    let attrs = Attrs::new().family(Family::Name(family)).weight(weight);
    buffer.set_text(
        &mut fonts.font_system,
        "HHH",
        &attrs,
        Shaping::Advanced,
        None,
    );
    buffer.shape_until_scroll(&mut fonts.font_system, false);
    let face = buffer.layout_runs().next()?.glyphs.first()?.font_id;
    Some(face)
}

/// The face of `family` with CFF2 outlines, when the shaper draws the
/// family's plain and bold words in it: its data and its index in its
/// file. A machine can hold the family in files of other outlines,
/// alone or beside that face, or not at all. None then: the test says
/// so and checks nothing.
fn cff2_face(family: &str) -> Option<(Vec<u8>, u32)> {
    let mut fonts = FontStore::new();
    let plain = drawn_in(&mut fonts, family, 400)?;
    let bold = drawn_in(&mut fonts, family, 700)?;
    let db = fonts.font_system.db();
    let named = db
        .face(plain)?
        .families
        .iter()
        .any(|(name, _)| name == family);
    if plain != bold || !named {
        return None;
    }
    db.with_face_data(plain, |data, index| {
        let cff2 =
            ttf_parser::Face::parse(data, index).is_ok_and(|face| face.tables().cff2.is_some());
        cff2.then(|| (data.to_vec(), index))
    })?
}

/// The TrueType fonts a file embeds: each program, inflated, beside
/// the widths the file gives its codes, in thousandths of the size.
fn embedded_truetype(pdf: &Pdf) -> Vec<(Vec<u8>, Vec<f32>)> {
    pdf.objects
        .values()
        .filter_map(|object| {
            let dict = object.as_dict().ok()?;
            if dict.get(b"Subtype").ok()?.as_name().ok()? != b"CIDFontType2" {
                return None;
            }
            let widths = dict
                .get(b"W")
                .ok()?
                .as_array()
                .ok()?
                .get(1)?
                .as_array()
                .ok()?;
            let widths = widths.iter().filter_map(|w| w.as_float().ok()).collect();
            let descriptor = dict.get(b"FontDescriptor").ok()?.as_reference().ok()?;
            let descriptor = pdf.get_object(descriptor).ok()?.as_dict().ok()?;
            let file = descriptor.get(b"FontFile2").ok()?.as_reference().ok()?;
            let program = pdf.get_object(file).ok()?.as_stream().ok()?;
            Some((program.decompressed_content().ok()?, widths))
        })
        .collect()
}

struct NoPen;

impl ttf_parser::OutlineBuilder for NoPen {
    fn move_to(&mut self, _: f32, _: f32) {}
    fn line_to(&mut self, _: f32, _: f32) {}
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    fn close(&mut self) {}
}

/// Whether one of `programs` holds the H of the variable face `data`
/// at `weight`: a glyph with its advance and the box of its outline,
/// within a unit of the font, in a font that is no longer variable,
/// whose width in the file is that advance, within a unit too.
fn holds_the_h_at(programs: &[(Vec<u8>, Vec<f32>)], data: &[u8], index: u32, weight: f32) -> bool {
    let mut source = ttf_parser::Face::parse(data, index).expect("the face parses");
    source
        .set_variation(ttf_parser::Tag::from_bytes(b"wght"), weight)
        .expect("the face has a weight axis");
    let h = source.glyph_index('H').expect("the face has an H");
    let advance = i32::from(source.glyph_hor_advance(h).expect("an advance"));
    let edges = |face: &ttf_parser::Face, glyph: ttf_parser::GlyphId| {
        face.outline_glyph(glyph, &mut NoPen)
            .map(|b| [b.x_min, b.y_min, b.x_max, b.y_max].map(i32::from))
    };
    let wanted = edges(&source, h).expect("the H has an outline");
    let unit = 1000.0 / f32::from(source.units_per_em());
    programs.iter().any(|(program, widths)| {
        let Ok(face) = ttf_parser::Face::parse(program, 0) else {
            return false;
        };
        !face.is_variable()
            && (0..face.number_of_glyphs()).any(|code| {
                let glyph = ttf_parser::GlyphId(code);
                let near = |a: i32, b: i32| (a - b).abs() <= 1;
                let same_advance = face
                    .glyph_hor_advance(glyph)
                    .is_some_and(|found| near(i32::from(found), advance));
                let same_box = edges(&face, glyph)
                    .is_some_and(|found| found.iter().zip(&wanted).all(|(a, b)| near(*a, *b)));
                let same_width = widths
                    .get(usize::from(code))
                    .is_some_and(|width| (width - advance as f32 * unit).abs() <= unit + 0.01);
                same_advance && same_box && same_width
            })
    })
}

/// A font with CFF2 outlines, which a PDF cannot hold as they are, is
/// embedded as TrueType outlines, at the weight the layout draws it:
/// the one its file declares, for the bold words too. The export gave
/// no file for it.
#[test]
fn a_cff2_body_font_is_embedded_as_truetype() {
    let family = "Cantarell";
    let Some((data, index)) = cff2_face(family) else {
        eprintln!("no face with CFF2 outlines draws {family} on this machine: nothing checked");
        return;
    };
    let doc = markdown::parse("HHH HHH\n\n**HHH HHH**");
    let bytes = export_cfg(
        &doc,
        PageSize::A4,
        Orientation::Portrait,
        false,
        Some(family),
    );
    let pdf = Pdf::load_mem(&bytes).unwrap();
    for (subtype, file2, file3) in cid_fonts(&pdf) {
        assert_eq!(subtype, "CIDFontType2");
        assert!(file2 && !file3, "TrueType data rides FontFile2");
    }
    let programs = embedded_truetype(&pdf);
    assert!(
        holds_the_h_at(&programs, &data, index, 400.0),
        "no font of the file holds the H of {family} at weight 400"
    );
    let text = pdf.extract_text(&[1]).expect("text extracts");
    assert_eq!(text.matches("HHH").count(), 4, "got {text:?}");
}

/// A character no font holds (U+0378, unassigned) is drawn by the face
/// of the missing characters, which the file embeds as its other faces.
#[test]
fn a_character_no_font_has_embeds_the_face_of_its_box() {
    let doc = markdown::parse("Before \u{378} after.");
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    let fonts = cid_fonts(&pdf);
    assert_eq!(fonts.len(), 2, "the body's face and the box's: {fonts:?}");
    for (subtype, file2, file3) in fonts {
        assert_eq!(subtype, "CIDFontType2");
        assert!(file2 && !file3, "TrueType data rides FontFile2");
    }
    let text = pdf.extract_text(&[1]).expect("text extracts");
    assert!(
        text.contains("Before") && text.contains("after."),
        "got {text:?}"
    );
}

/// What a reader copies from the first page when it knows the map of
/// each font and nothing else: lopdf reads no `/ActualText`.
fn copied(source: &str) -> String {
    let doc = markdown::parse(source);
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    pdf.extract_text(&[1]).expect("text extracts")
}

/// The characters of `text` that `keep` accepts, in their order.
fn only(text: &str, keep: impl Fn(char) -> bool) -> String {
    text.chars().filter(|c| keep(*c)).collect()
}

/// A letter drawn with a separate mark is two glyphs for one group of
/// characters: each glyph reads as its own character, so the pair is
/// copied once and a later plain letter has no mark.
#[test]
fn a_letter_with_a_combining_mark_is_copied_once() {
    let text = copied("x\u{304} first, then a plain x.");
    let letters = only(&text, |c| !c.is_whitespace());
    assert_eq!(letters, "x\u{304}first,thenaplainx.", "got {text:?}");
}

#[test]
fn arabic_vowel_marks_are_copied_with_their_letters() {
    let source = "\u{643}\u{64e}\u{62a}\u{64e}\u{628}\u{64e}\n\n\u{643}\u{62a}\u{628}\n\n\u{643}\u{64f}\u{62a}\u{650}\u{628}\u{64e}";
    let arabic = |c: char| ('\u{600}'..='\u{6ff}').contains(&c);
    let text = copied(source);
    assert_eq!(only(&text, arabic), only(source, arabic), "got {text:?}");
}

/// Each letter is copied once, with its own points. Two points on one
/// letter come in the order the shaper drew them, which is an
/// equivalent text: the points of a letter are compared as a set.
#[test]
fn hebrew_points_are_copied_with_their_letters() {
    let source = "\u{5e9}\u{5b8}\u{5c1}\u{5dc}\u{5d5}\u{5b9}\u{5dd}\n\n\u{5e9}\u{5dc}\u{5d5}\u{5dd}\n\n\u{5e9}\u{5b5}\u{5c1}\u{5dc}\u{5b4}\u{5dd}";
    let hebrew = |c: char| ('\u{590}'..='\u{5ff}').contains(&c);
    let letters = |text: &str| {
        let mut groups: Vec<Vec<char>> = Vec::new();
        for c in only(text, hebrew).chars() {
            match groups.last_mut() {
                Some(group) if !('\u{5d0}'..='\u{5ea}').contains(&c) => group.push(c),
                _ => groups.push(vec![c]),
            }
        }
        for group in &mut groups {
            group[1..].sort_unstable();
        }
        groups
    };
    let text = copied(source);
    assert_eq!(letters(&text), letters(source), "got {text:?}");
}

/// A tab is drawn as a space: it reads as one, and a tab that comes
/// before the first space of a font does not turn each space into a tab.
#[test]
fn a_tab_before_the_first_space_leaves_each_space_a_space() {
    let text = copied("```\n\tif x {\n\t\ty = 1 2 3;\n\t}\n```\n");
    assert!(!text.contains('\t'), "got {text:?}");
    assert!(text.contains("y = 1 2 3;"), "got {text:?}");
}

/// A soft hyphen is drawn as a space of no width: it is not written,
/// whether it comes before the first space of a font or after it.
#[test]
fn a_soft_hyphen_is_not_copied_and_each_space_stays_a_space() {
    for source in ["hy\u{ad}phen then a b c.", "a b c then hy\u{ad}phen."] {
        let text = copied(source);
        let wanted = source.replace('\u{ad}', "");
        assert!(text.contains(&wanted), "{source:?} gave {text:?}");
    }
}

/// The same for the zero-width non-joiner of a Persian word.
#[test]
fn a_zero_width_non_joiner_is_not_copied_and_each_space_stays_a_space() {
    let source = "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645} \u{6a9}\u{62a}\u{627}\u{628} \u{62e}\u{648}\u{628}";
    let text = copied(source);
    assert_eq!(
        text.trim(),
        only(source, |c| c != '\u{200c}'),
        "got {text:?}"
    );
}

/// How many spans of the first page are written with their actual
/// text, the way a reader that knows `/ActualText` gets the characters
/// a code of the font cannot say.
fn actual_texts(source: &str) -> usize {
    let doc = markdown::parse(source);
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    let page = *pdf.get_pages().get(&1).expect("a first page");
    let content = pdf.get_page_content(page);
    String::from_utf8_lossy(&content)
        .matches("/ActualText")
        .count()
}

/// Each character no font has is drawn with one glyph, the box, whose
/// code says the first of them: the others are written with their
/// actual text.
#[test]
fn a_second_character_no_font_has_is_written_with_its_actual_text() {
    assert_eq!(actual_texts("One \u{378} two \u{378} three \u{378}."), 0);
    assert_eq!(actual_texts("One \u{378} two \u{379} three \u{38b}."), 2);
}

/// A thin space the code font lacks is drawn with the glyph of the
/// space, whose code says a space.
#[test]
fn a_space_the_face_lacks_is_written_with_its_actual_text() {
    assert_eq!(actual_texts("`aa\u{2009}bb cc dd`"), 1);
}

/// A capital with a breve and an acute is drawn with two glyphs: the
/// capital with its breve, and an acute for capitals that the character
/// map gives to no character. The first glyph says the three
/// characters and the second has nothing to say. A reader gives the
/// code of such a glyph as a character, so the group is written with
/// its actual text.
#[test]
fn a_glyph_that_says_nothing_is_written_with_its_actual_text() {
    assert_eq!(actual_texts("tO\u{306}\u{301}t then a plain O."), 1);
}

/// Where each code says the characters it is drawn for, nothing more
/// is written: plain text, a tab, a letter with its mark.
#[test]
fn text_its_codes_can_say_has_no_actual_text() {
    for source in [
        "Plain text, with a b c - d.",
        "```\n\tif x {\n```\n",
        "x\u{304} then x.",
        "\u{643}\u{64e}\u{62a}\u{64e}\u{628}\u{64e} \u{643}\u{62a}\u{628}",
    ] {
        assert_eq!(actual_texts(source), 0, "{source:?}");
    }
}

/// A bracket of right-to-left text is drawn with the glyph of its
/// mirror, and is copied as it was typed, whether the left-to-right
/// text used that glyph before it or after it. The bracket follows a
/// Latin word, which puts it in the face of the left-to-right line.
#[test]
fn a_bracket_of_right_to_left_text_is_copied_as_typed() {
    let hebrew = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} abc) \u{5e2}\u{5d5}\u{5dc}\u{5dd}.";
    for (source, wanted) in [
        (format!("Text (first here.\n\n{hebrew}"), "()"),
        (format!("{hebrew}\n\nText (last here."), ")("),
    ] {
        let text = copied(&source);
        assert_eq!(
            only(&text, |c| c == '(' || c == ')'),
            wanted,
            "{source:?} gave {text:?}"
        );
        assert_eq!(actual_texts(&source), 0, "{source:?}");
    }
}

/// In right-to-left text nothing is written with an actual text:
/// readers put the characters of such a span in reverse. Two
/// characters no font has, of the Hebrew block, so that their boxes
/// are in a right-to-left run.
#[test]
fn right_to_left_text_has_no_actual_text() {
    assert_eq!(
        actual_texts("\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5eb} \u{5ec} \u{5e9}"),
        0
    );
}

/// A spec-conformant pairing for CFF faces: CIDFontType0 with FontFile3.
/// The bundled defaults are TrueType, so the case only shows with an
/// installed OpenType/CFF family; the test hunts for one and skips with
/// a note when the system has none.
#[test]
fn a_cff_face_embeds_as_cidfonttype0_with_fontfile3() {
    let fonts = FontStore::new();
    let infos: Vec<(cosmic_text::fontdb::ID, Option<String>)> = fonts
        .font_system
        .db()
        .faces()
        .map(|face| (face.id, face.families.first().map(|(name, _)| name.clone())))
        .collect();
    let mut family = None;
    for (id, name) in infos {
        let cff = fonts
            .font_system
            .db()
            .with_face_data(id, |data, _| data.starts_with(b"OTTO"))
            .unwrap_or(false);
        if cff && name.is_some() {
            family = name;
            break;
        }
    }
    let Some(family) = family else {
        eprintln!("skipped: no OpenType/CFF face installed");
        return;
    };
    let doc = markdown::parse("Some body text in a CFF face.");
    let bytes = export_cfg(
        &doc,
        PageSize::A4,
        Orientation::Portrait,
        false,
        Some(&family),
    );
    let pdf = Pdf::load_mem(&bytes).unwrap();
    let fonts = cid_fonts(&pdf);
    assert!(
        fonts
            .iter()
            .any(|(subtype, _, _)| subtype == "CIDFontType0"),
        "the CFF face {family} embeds as CIDFontType0, got {fonts:?}"
    );
    for (subtype, file2, file3) in fonts {
        let cff = subtype == "CIDFontType0";
        assert_eq!(file3, cff, "CFF data rides FontFile3");
        assert_eq!(file2, !cff, "TrueType data rides FontFile2");
    }
}

// The field failure behind this test: a document whose emoji resolve
// through a color bitmap font (Noto Color Emoji has no outlines) failed
// the whole export at the subsetter. Bitmap glyphs embed as images
// instead. On a machine without such a font the emoji resolves to an
// outline face and the test still pins that the export succeeds and the
// surrounding text survives.
#[test]
fn emoji_exports_without_failing_the_document() {
    let doc = markdown::parse("before \u{1F389} after\n");
    let bytes = export_to_bytes(&doc, PageSize::A4);
    let pdf = Pdf::load_mem(&bytes).expect("a reader parses the file");
    assert_eq!(pdf.get_pages().len(), 1);
    let text = pdf.extract_text(&[1]).expect("text extracts");
    assert!(text.contains("before"), "got {text:?}");
    assert!(text.contains("after"), "got {text:?}");
}

// Task 53: the export stream. Pages flush to the sibling `.part` file
// as they are written, pagination consumes placed blocks behind the
// layout cursor, and the assembled file reads back identical to the
// one-shot builder's.

/// A document that exercises every break rule: headings, split code
/// panels, a table, a quote region, footnotes, across several pages.
fn paged_source() -> String {
    let mut source = String::from("# Title\n\nintro paragraph\n\n");
    source.push_str("```rust\n");
    for i in 0..120 {
        source.push_str(&format!("let value_{i} = compute({i});\n"));
    }
    source.push_str("```\n\n");
    source.push_str("|h1|h2|\n|-|-|\n|a|b|\n|c|d|\n\n");
    source.push_str("> quoted one\n>\n> quoted two\n\n");
    source.push_str("Inline math $a_i^2 + b$ rides its sentence.\n\n");
    source.push_str("```math\n\\sum_{i=1}^{n} \\frac{1}{i^2}\n```\n\n");
    for i in 0..160 {
        source.push_str(&format!("Filler paragraph number {i} with body.\n\n"));
    }
    source.push_str("## Late\n\ntail with a note[^n]\n\n[^n]: the note text\n");
    source
}

fn geometry_and_cfg() -> (PageGeometry, ViewConfig) {
    let cfg = ViewConfig {
        body_size: 11.0,
        code_size: 9.0,
        zoom: 1.0,
        ..ViewConfig::default()
    };
    (
        PageGeometry::new(PageSize::A4, Orientation::Portrait, cfg.body_size),
        cfg,
    )
}

/// Feeds the paginator a layout grown `stride` steps at a time and
/// collects what it finalizes along the way.
fn paginate_in_slices(doc: &Document, stride: usize) -> Vec<oryx::export::paginate::Page> {
    let (geometry, cfg) = geometry_and_cfg();
    let mut fonts = FontStore::new();
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    let theme = Theme::default_dark();
    let (mut lay, mut pass) = layout_begin(doc, &cfg, geometry.width);
    let mut paginator = Paginator::new();
    let mut pages = Vec::new();
    let mut done = false;
    while !done {
        for _ in 0..stride {
            done = layout_step(
                doc, &theme, &mut fonts, &mut media, &cfg, &mut lay, &mut pass,
            );
            if done {
                break;
            }
        }
        pages.extend(paginator.advance(doc, &lay, &geometry, done));
    }
    pages
}

#[test]
fn incremental_pagination_matches_the_one_shot_pages() {
    let doc = markdown::parse(paged_source().as_str());
    let (geometry, cfg) = geometry_and_cfg();
    let mut fonts = FontStore::new();
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    let lay = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts,
        &mut media,
        &cfg,
        geometry.width,
    );
    let whole = paginate(&doc, &lay, &geometry);
    assert!(
        whole.len() > 3,
        "the fixture spans pages, got {}",
        whole.len()
    );
    for stride in [1usize, 7, 1000] {
        let sliced = paginate_in_slices(&doc, stride);
        assert_eq!(sliced.len(), whole.len(), "page count at stride {stride}");
        for (index, (a, b)) in sliced.iter().zip(&whole).enumerate() {
            assert_eq!(a, b, "page {index} at stride {stride}");
        }
    }
}

/// A table under some paragraphs: a short row, a row whose cell wraps
/// over three lines, and a last row of one line.
fn table_under(above: usize) -> String {
    let mut source = "Filler paragraph here.\n\n".repeat(above);
    source.push_str("| Setting | What it does |\n|---|---|\n| first | short |\n");
    source.push_str(
        "| second | A cell written long enough that it wraps over several lines inside its \
         column and makes the row band tall, with a few words more so that it takes three \
         lines of the page at this size. |\n",
    );
    source.push_str("| last | x |\n");
    source
}

/// A row kept whole above a last row of one line is in both paginators
/// (Task 512): pages cut while the layout grows are the pages cut at
/// once, with a break at each place of the table.
#[test]
fn incremental_pagination_matches_the_one_shot_pages_on_a_table_with_a_short_last_row() {
    for above in 0..80 {
        let doc = markdown::parse(table_under(above).as_str());
        let (geometry, cfg) = geometry_and_cfg();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let lay = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            geometry.width,
        );
        let whole = paginate(&doc, &lay, &geometry);
        for stride in [1usize, 7, 1000] {
            let sliced = paginate_in_slices(&doc, stride);
            assert_eq!(
                sliced, whole,
                "{above} paragraphs above the table, stride {stride}"
            );
        }
    }
}

/// The pad of a quote's panel is in both paginators: pages cut while
/// the layout grows are the pages cut at once, with a break at each
/// place of a panel.
#[test]
fn incremental_pagination_matches_the_one_shot_pages_on_a_page_of_panels() {
    for shift in 0..6 {
        let mut source = "Filler paragraph number one.\n\n".repeat(shift);
        for i in 0..40 {
            source.push_str(&format!(
                "Paragraph {i} of the page.\n\n\
                 > [!NOTE]\n> Note {i}, a first paragraph long enough to wrap over two \
                 lines of an A4 page at this size, so that a break can cut it.\n>\n\
                 > Second paragraph of note {i}.\n\n\
                 > Quote {i}.\n>\n> > A quote inside quote {i}.\n\n\
                 > ```\n> code of {i}\n> more code\n> ```\n\n\
                 > ```math\n> x_{i} + y\n> ```\n\n"
            ));
        }
        let doc = markdown::parse(source.as_str());
        let (geometry, cfg) = geometry_and_cfg();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let lay = layout(
            &doc,
            &Theme::default_dark(),
            &mut fonts,
            &mut media,
            &cfg,
            geometry.width,
        );
        let whole = paginate(&doc, &lay, &geometry);
        assert!(whole.len() > 5, "{} pages", whole.len());
        for stride in [1usize, 7, 1000] {
            let sliced = paginate_in_slices(&doc, stride);
            assert_eq!(sliced.len(), whole.len(), "page count at stride {stride}");
            for (index, (a, b)) in sliced.iter().zip(&whole).enumerate() {
                assert_eq!(a, b, "page {index} at stride {stride}, shift {shift}");
            }
        }
    }
}

/// Drives an export pass to completion against a target file.
fn stream_to(
    doc: &Document,
    target: &std::path::Path,
    pool: Option<&std::sync::Arc<oryx::layout::ShapePool>>,
) -> (usize, bool) {
    stream_spaced(doc, target, pool, 100)
}

/// The same pass at a line spacing, a percent of the standard space.
fn stream_spaced(
    doc: &Document,
    target: &std::path::Path,
    pool: Option<&std::sync::Arc<oryx::layout::ShapePool>>,
    line_spacing: u32,
) -> (usize, bool) {
    let settings = ExportSettings {
        body_size: 11.0,
        code_size: 9.0,
        line_spacing,
        page: PageSize::A4,
        page_numbers: true,
        // The app seeds a markdown export from the viewer's markdown
        // preference, ragged by default; the suite exports the same way.
        justify: false,
        ..ExportSettings::default()
    };
    let mut fonts = FontStore::new();
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    let mut pass = ExportPass::new(&settings, Theme::default_dark(), target.to_path_buf());
    let mut part = target.to_path_buf().into_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    let mut part_grew = false;
    let mut last_size = 0u64;
    while !pass.is_done() {
        pass.step(
            Instant::now() + Duration::from_millis(30),
            doc,
            &mut fonts,
            &mut media,
            false,
            pool,
        );
        if let Ok(meta) = std::fs::metadata(&part) {
            if meta.len() > last_size {
                part_grew = true;
                last_size = meta.len();
            }
        }
    }
    let pages = pass.finish(doc, &fonts).expect("the export lands");
    (pages, part_grew)
}

#[test]
fn the_streamed_file_reads_back_like_the_one_shot_build() {
    let source = std::fs::read_to_string("tests/fixtures/tour.md").expect("the tour fixture");
    let doc = markdown::parse(source.as_str());
    let target = std::env::temp_dir().join(format!("oryx-stream-{}.pdf", std::process::id()));

    let (pages, part_grew) = stream_to(&doc, &target, None);
    let streamed = std::fs::read(&target).expect("the streamed file");
    std::fs::remove_file(&target).ok();
    assert!(
        part_grew,
        "the .part file grows while pages are written, not only at finish"
    );

    let reference = export_with(&doc, PageSize::A4, true);
    let streamed = Pdf::load_mem(&streamed).expect("a reader parses the streamed file");
    let reference = Pdf::load_mem(&reference).expect("a reader parses the reference");
    assert_eq!(streamed.get_pages().len(), pages);
    assert_eq!(
        streamed.get_pages().len(),
        reference.get_pages().len(),
        "page count"
    );
    let count = reference.get_pages().len() as u32;
    for page in 1..=count {
        assert_eq!(
            streamed.extract_text(&[page]).expect("streamed text"),
            reference.extract_text(&[page]).expect("reference text"),
            "text of page {page}"
        );
    }
    assert_eq!(
        annotation_uris(&streamed),
        annotation_uris(&reference),
        "link targets"
    );
    assert_eq!(
        internal_destination_page(&streamed),
        internal_destination_page(&reference),
        "internal destinations"
    );
    assert_eq!(
        outline_titles(&streamed),
        outline_titles(&reference),
        "the outline"
    );
}

/// The pass gives its layout the line spacing of its settings. At 150%
/// the streamed file reads back like the one-shot build under the same
/// measures, page for page, and takes more pages than at 100%.
#[test]
fn the_streamed_file_follows_the_line_spacing_of_its_settings() {
    let source = std::fs::read_to_string("tests/fixtures/tour.md").expect("the tour fixture");
    let doc = markdown::parse(source.as_str());
    let target =
        std::env::temp_dir().join(format!("oryx-stream-spaced-{}.pdf", std::process::id()));

    let (pages, _) = stream_spaced(&doc, &target, None, 150);
    let streamed = std::fs::read(&target).expect("the streamed file");
    std::fs::remove_file(&target).ok();

    let reference = export_spaced(&doc, PageSize::A4, Orientation::Portrait, true, None, 150);
    let standard = export_with(&doc, PageSize::A4, true);
    let streamed = Pdf::load_mem(&streamed).expect("a reader parses the streamed file");
    let reference = Pdf::load_mem(&reference).expect("a reader parses the reference");
    let standard = Pdf::load_mem(&standard).expect("a reader parses the standard build");
    assert_eq!(streamed.get_pages().len(), pages);
    assert_eq!(
        streamed.get_pages().len(),
        reference.get_pages().len(),
        "page count at 150%"
    );
    assert!(
        reference.get_pages().len() > standard.get_pages().len(),
        "150% takes more pages than 100%: {} and {}",
        reference.get_pages().len(),
        standard.get_pages().len()
    );
    let count = reference.get_pages().len() as u32;
    for page in 1..=count {
        assert_eq!(
            streamed.extract_text(&[page]).expect("streamed text"),
            reference.extract_text(&[page]).expect("reference text"),
            "text of page {page}"
        );
    }
}

#[test]
fn a_pool_of_one_emits_the_same_bytes_as_a_pool_of_many() {
    let doc = markdown::parse(paged_source().as_str());
    let fonts = FontStore::new();
    let one = std::sync::Arc::new(oryx::layout::ShapePool::new(1, &fonts.seed()));
    let many = std::sync::Arc::new(oryx::layout::ShapePool::new(4, &fonts.seed()));
    // The same file name in two directories, since the name becomes the
    // document title and the bytes must compare whole.
    let dir_a = std::env::temp_dir().join(format!("oryx-pool1-{}", std::process::id()));
    let dir_b = std::env::temp_dir().join(format!("oryx-pool4-{}", std::process::id()));
    std::fs::create_dir_all(&dir_a).expect("a scratch directory");
    std::fs::create_dir_all(&dir_b).expect("a scratch directory");
    let target_a = dir_a.join("streamed.pdf");
    let target_b = dir_b.join("streamed.pdf");
    stream_to(&doc, &target_a, Some(&one));
    stream_to(&doc, &target_b, Some(&many));
    let a = std::fs::read(&target_a).expect("pool-of-one file");
    let b = std::fs::read(&target_b).expect("pool-of-many file");
    std::fs::remove_dir_all(&dir_a).ok();
    std::fs::remove_dir_all(&dir_b).ok();
    assert!(a == b, "emission is deterministic across pool widths");
}

#[test]
fn a_cancelled_export_leaves_the_target_and_no_part_behind() {
    let doc = markdown::parse(paged_source().as_str());
    let target = std::env::temp_dir().join(format!("oryx-cancel-{}.pdf", std::process::id()));
    std::fs::write(&target, b"previous export").expect("the previous file");
    let mut part = target.clone().into_os_string();
    part.push(".part");
    let part = PathBuf::from(part);

    let settings = ExportSettings {
        body_size: 11.0,
        code_size: 9.0,
        page: PageSize::A4,
        page_numbers: true,
        ..ExportSettings::default()
    };
    let mut fonts = FontStore::new();
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    let mut pass = ExportPass::new(&settings, Theme::default_dark(), target.clone());
    for _ in 0..50 {
        if pass.is_done() {
            break;
        }
        pass.step(
            Instant::now() + Duration::from_millis(10),
            &doc,
            &mut fonts,
            &mut media,
            false,
            None,
        );
    }
    assert!(part.exists(), "the run reached the disk before the cancel");
    drop(pass);
    assert!(!part.exists(), "the cancel removes the .part file");
    assert_eq!(
        std::fs::read(&target).expect("the target survives"),
        b"previous export",
        "the target is untouched"
    );
    std::fs::remove_file(&target).ok();
}

// Task 61: math in the PDF export. Equations reach the emitter as STIX
// glyphs; rules and literal fallbacks already travel as rects and runs.

#[test]
fn an_equation_exports_typeset_and_extracts_its_characters() {
    let doc = markdown::parse("Before.\n\n```math\n\\frac{12}{34}\n```\n\nInline $a+b=c$ after.\n");
    let bytes = export_to_bytes(&doc, PageSize::A4);
    let pdf = Pdf::load_mem(&bytes).expect("a reader parses the file");
    let text = pdf.extract_text(&[1]).expect("text extracts");
    assert!(
        !text.contains("frac"),
        "the equation typesets rather than printing its TeX, got {text:?}"
    );
    assert!(
        text.contains("12") && text.contains("34"),
        "the fraction's digits extract, got {text:?}"
    );
    for ch in ['\u{1D44E}', '\u{1D44F}', '\u{1D450}', '+', '='] {
        assert!(text.contains(ch), "{ch:?} extracts, got {text:?}");
    }
    let fonts = cid_fonts(&pdf);
    assert!(
        fonts
            .iter()
            .any(|(subtype, _, file3)| subtype == "CIDFontType0" && *file3),
        "STIX embeds as a CFF CID font, got {fonts:?}"
    );
}

#[test]
fn a_colored_formula_exports_with_its_color() {
    // Task 353: `\color` reaches the PDF through the glyph's color, which
    // `draw_math` groups by; the red run sets its own fill.
    let doc = markdown::parse("Plain $a {\\color{red} b}$ after.\n");
    let bytes = export_to_bytes(&doc, PageSize::A4);
    let pdf = Pdf::load_mem(&bytes).expect("a reader parses the file");
    let content: String = pdf
        .page_iter()
        .map(|id| String::from_utf8_lossy(&pdf.get_page_content(id)).into_owned())
        .collect();
    assert!(
        content.contains("1 0 0 rg"),
        "a red fill in the page's content, got {content:?}"
    );
}

/// A table with a formula in a cell exports the formula's glyphs on its
/// page (Task 355).
#[test]
fn a_table_with_a_formula_exports_its_glyphs() {
    let doc = markdown::parse("| a | b |\n|---|---|\n| $\\frac{x}{y}$ | t |\n");
    let (geometry, cfg) = geometry_and_cfg();
    let mut fonts = FontStore::new();
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    let lay = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts,
        &mut media,
        &cfg,
        geometry.width,
    );
    let pages = paginate(&doc, &lay, &geometry);
    assert_eq!(pages.len(), 1);
    assert!(
        !pages[0].math.is_empty(),
        "the cell's glyphs reach the page"
    );
    assert!(pages[0]
        .math
        .iter()
        .all(|g| g.y >= pages[0].top && g.y <= pages[0].bottom));
    let bytes = export_to_bytes(&doc, PageSize::A4);
    assert!(Pdf::load_mem(&bytes).is_ok());
}

#[test]
fn every_display_equation_lands_whole_on_one_page() {
    let mut source = String::new();
    for i in 0..60 {
        source.push_str(&format!("Filler paragraph number {i} with body.\n\n"));
        source.push_str("```math\n\\frac{a+b}{c+d}\n```\n\n");
    }
    let doc = markdown::parse(source.as_str());
    let (geometry, cfg) = geometry_and_cfg();
    let mut fonts = FontStore::new();
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    let lay = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts,
        &mut media,
        &cfg,
        geometry.width,
    );
    let pages = paginate(&doc, &lay, &geometry);
    assert!(pages.len() > 3, "the fixture spans pages");
    let mut seen: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    let mut total = 0usize;
    for (index, page) in pages.iter().enumerate() {
        for glyph in &page.math {
            total += 1;
            assert!(
                glyph.y >= page.top - 0.01 && glyph.y <= page.bottom + 0.01,
                "glyph baseline {} inside page {} [{}, {}]",
                glyph.y,
                index,
                page.top,
                page.bottom
            );
            let entry = seen.entry(glyph.block).or_insert(index);
            assert_eq!(
                *entry, index,
                "equation block {} splits across pages {} and {}",
                glyph.block, entry, index
            );
        }
    }
    assert!(total > 0, "pages carry math glyphs at all");
    assert_eq!(seen.len(), 60, "every equation lands");
}

/// The showcase collection is the field's export scenario: emoji through
/// a bitmap font where one is installed, footnotes, tables, math. The
/// export must build and keep the text a reader extracts.
#[test]
fn the_showcase_collection_exports() {
    let mut names: Vec<_> = std::fs::read_dir("tests/showcase")
        .expect("showcase directory")
        .map(|entry| entry.expect("entry").path())
        .collect();
    names.sort();
    let mut source = String::new();
    for path in names {
        source.push_str(&std::fs::read_to_string(path).expect("showcase file"));
    }
    let doc = markdown::parse(source.as_str());
    let bytes = export_to_bytes(&doc, PageSize::A4);
    let pdf = Pdf::load_mem(&bytes).expect("a reader parses the file");
    let pages: Vec<u32> = pdf.get_pages().keys().copied().collect();
    assert!(pages.len() > 1, "the collection spans pages");
    let text = pdf.extract_text(&pages).expect("text extracts");
    assert!(
        text.contains("pushed around"),
        "the footnote text survives, got tail {:?}",
        &text[text.len().saturating_sub(200)..]
    );
}

#[test]
fn a_book_export_justifies_when_asked() {
    let body = format!(
        "<html><body><p>{}end.</p></body></html>",
        "justify word ".repeat(60)
    );
    let bytes = epub_common::book().chapter("one.xhtml", &body).build();
    let book = oryx::doc::epub::open_book(bytes).unwrap();
    let pdf_for = |justify: bool| {
        let settings = ExportSettings {
            justify,
            body_size: 11.0,
            code_size: 9.0,
            ..ExportSettings::default()
        };
        let target =
            std::env::temp_dir().join(format!("oryx-justify-{justify}-{}.pdf", std::process::id()));
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let mut pass = ExportPass::new(&settings, Theme::default_dark(), target.clone());
        while !pass.is_done() {
            pass.step(
                Instant::now() + Duration::from_millis(30),
                &book.document,
                &mut fonts,
                &mut media,
                false,
                None,
            );
        }
        pass.finish(&book.document, &fonts)
            .expect("the export lands");
        let out = std::fs::read(&target).expect("the exported file");
        std::fs::remove_file(&target).ok();
        out
    };
    let just = pdf_for(true);
    let plain = pdf_for(false);
    let content = |bytes: &[u8]| {
        let pdf = Pdf::load_mem(bytes).unwrap();
        let page = *pdf.get_pages().get(&1).unwrap();
        pdf.get_page_content(page)
    };
    assert_ne!(
        content(&just),
        content(&plain),
        "justification moves the page's text positions"
    );
    let text = Pdf::load_mem(&just).unwrap().extract_text(&[1]).unwrap();
    assert!(
        text.contains("justify") && text.contains("word"),
        "the words survive: {text}"
    );
}

#[test]
fn a_markdown_export_justifies_on_request() {
    let doc = markdown::parse(format!("{}end.\n", "justify word ".repeat(40)));
    let pdf_for = |justify: bool| {
        let settings = ExportSettings {
            justify,
            body_size: 11.0,
            code_size: 9.0,
            ..ExportSettings::default()
        };
        let target =
            std::env::temp_dir().join(format!("oryx-md-just-{justify}-{}.pdf", std::process::id()));
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let mut pass = ExportPass::new(&settings, Theme::default_dark(), target.clone());
        while !pass.is_done() {
            pass.step(
                Instant::now() + Duration::from_millis(30),
                &doc,
                &mut fonts,
                &mut media,
                false,
                None,
            );
        }
        pass.finish(&doc, &fonts).expect("the export lands");
        let out = std::fs::read(&target).expect("the exported file");
        std::fs::remove_file(&target).ok();
        out
    };
    let content = |bytes: &[u8]| {
        let pdf = Pdf::load_mem(bytes).unwrap();
        let page = *pdf.get_pages().get(&1).unwrap();
        pdf.get_page_content(page)
    };
    assert_ne!(
        content(&pdf_for(true)),
        content(&pdf_for(false)),
        "the setting justifies markdown prose"
    );
}

#[test]
fn a_code_file_export_ignores_justify() {
    let path = std::env::temp_dir().join(format!("oryx-just-code-{}.rs", std::process::id()));
    std::fs::write(&path, format!("// {}end\n", "justify word ".repeat(40))).unwrap();
    let doc = oryx::doc::load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();
    let pdf_for = |justify: bool| {
        let settings = ExportSettings {
            justify,
            body_size: 11.0,
            code_size: 9.0,
            ..ExportSettings::default()
        };
        let target = std::env::temp_dir().join(format!(
            "oryx-just-code-{justify}-{}.pdf",
            std::process::id()
        ));
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let mut pass = ExportPass::new(&settings, Theme::default_dark(), target.clone());
        while !pass.is_done() {
            pass.step(
                Instant::now() + Duration::from_millis(30),
                &doc,
                &mut fonts,
                &mut media,
                false,
                None,
            );
        }
        pass.finish(&doc, &fonts).expect("the export lands");
        let out = std::fs::read(&target).expect("the exported file");
        std::fs::remove_file(&target).ok();
        out
    };
    let content = |bytes: &[u8]| {
        let pdf = Pdf::load_mem(bytes).unwrap();
        let page = *pdf.get_pages().get(&1).unwrap();
        pdf.get_page_content(page)
    };
    assert_eq!(
        content(&pdf_for(true)),
        content(&pdf_for(false)),
        "code files export at natural width whatever the setting says"
    );
}

#[test]
fn book_trim_media_boxes_match_their_points() {
    let doc = markdown::parse("Short.");
    let cases = [
        (PageSize::A5, 419.53, 595.28),
        (PageSize::SixByNine, 432.0, 648.0),
        (PageSize::FiveByEight, 360.0, 576.0),
    ];
    for (page, w, h) in cases {
        let bytes = export_to_bytes(&doc, page);
        let pdf = Pdf::load_mem(&bytes).unwrap();
        let (_, first) = pdf.get_pages().into_iter().next().unwrap();
        let media = pdf
            .get_object(first)
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"MediaBox")
            .unwrap();
        let sizes: Vec<f32> = media
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_float().unwrap())
            .collect();
        assert_eq!(sizes, vec![0.0, 0.0, w, h], "{page:?}");
    }
}

/// Units-per-em of every embedded TrueType font file. The subsets keep
/// the head table, and the value identifies the face: Amiri sits at
/// 1000, every other bundled face at 2048.
fn embedded_upems(pdf: &Pdf) -> Vec<u16> {
    pdf.objects
        .values()
        .filter_map(|object| {
            let dict = object.as_dict().ok()?;
            let file = dict.get(b"FontFile2").ok()?.as_reference().ok()?;
            let stream = pdf.get_object(file).ok()?.as_stream().ok()?;
            let data = stream.decompressed_content().ok()?;
            let tables = u16::from_be_bytes([data[4], data[5]]) as usize;
            (0..tables).find_map(|i| {
                let rec = 12 + i * 16;
                if &data[rec..rec + 4] == b"head" {
                    let off = u32::from_be_bytes(data[rec + 8..rec + 12].try_into().ok()?) as usize;
                    Some(u16::from_be_bytes([data[off + 18], data[off + 19]]))
                } else {
                    None
                }
            })
        })
        .collect()
}

#[test]
fn arabic_text_exports_in_the_arabic_face_and_extracts() {
    let doc = markdown::parse("اعلم أن فن التاريخ فن عزيز المذهب");
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    let upems = embedded_upems(&pdf);
    assert!(
        upems.contains(&1000),
        "the Amiri subset embeds, got units per em {upems:?}"
    );
    let text = pdf.extract_text(&[1]).expect("text extracts");
    for ch in "اعلم".chars() {
        assert!(text.contains(ch), "{ch:?} extracts, got {text:?}");
    }
}

/// The pages of a markdown source laid out beside two tall pictures,
/// `tall.png` (200 by 3000) and `wide.png` (1500 by 3000), and the
/// geometry they were cut for.
fn pages_with_tall_images(source: &str) -> (Vec<oryx::export::paginate::Page>, PageGeometry) {
    let dir = std::env::temp_dir().join(format!("oryx-export-tall-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, width) in [("tall.png", 200), ("wide.png", 1500)] {
        let path = dir.join(name);
        if !path.exists() {
            image::RgbaImage::from_pixel(width, 3000, image::Rgba([10, 20, 30, 255]))
                .save(&path)
                .unwrap();
        }
    }
    let doc = markdown::parse(source);
    let (geometry, cfg) = geometry_and_cfg();
    let mut fonts = FontStore::new();
    let mut media = MediaCache::offline(dir);
    let lay = layout(
        &doc,
        &Theme::default_dark(),
        &mut fonts,
        &mut media,
        &cfg,
        geometry.width,
    );
    (paginate(&doc, &lay, &geometry), geometry)
}

/// Finding 4 of the read of Task 358: an image taller than the page is
/// scaled to the page's height, and it stays where its paragraph places
/// it: in the middle, at the right margin, or at the left.
#[test]
fn a_scaled_tall_image_stays_where_its_paragraph_places_it() {
    let image_of = |source: &str| {
        let (pages, geometry) = pages_with_tall_images(source);
        let image = pages
            .iter()
            .flat_map(|p| p.images.iter())
            .next()
            .expect("the image on a page")
            .clone();
        assert!(
            image.height <= geometry.content_height() + 0.5,
            "{source}: scaled to the page"
        );
        (image, geometry)
    };
    for source in [
        "Before.\n\n![t](tall.png)\n\nAfter.",
        "Before.\n\n![w](wide.png)\n\nAfter.",
        "Before.\n\n<p align=\"center\"><img src=\"tall.png\"></p>\n\nAfter.",
    ] {
        let (image, geometry) = image_of(source);
        let middle = image.x + image.width / 2.0;
        assert!(
            (middle - geometry.width / 2.0).abs() < 1.0,
            "{source}: the image's middle at {middle} on a page {} wide",
            geometry.width
        );
    }
    let (image, geometry) = image_of("Before.\n\n<img src=\"tall.png\" align=\"right\">\n\nAfter.");
    assert!(
        (image.x + image.width - (geometry.width - geometry.margin_x)).abs() < 1.0,
        "placed right: the image ends at {} against the margin {}",
        image.x + image.width,
        geometry.width - geometry.margin_x
    );
    let (image, geometry) = image_of("Before.\n\n<img src=\"tall.png\" align=\"left\">\n\nAfter.");
    assert!(
        (image.x - geometry.margin_x).abs() < 1.0,
        "placed left: the image starts at {}",
        image.x
    );
    let (image, geometry) = image_of("Before.\n\n- ![t](tall.png)\n- second\n\nAfter.");
    assert!(
        image.x < geometry.width / 4.0,
        "in a list item: the image starts at {}",
        image.x
    );
}

/// Found by the proof of Task 361: the export of a page with an image
/// taller than the PDF page crashed, the streamed pagination reading an
/// item past the last one. The pages of the streamed pass are the pages
/// of the one-shot pass.
#[test]
fn a_tall_image_paginates_in_slices_as_in_one_shot() {
    let source = "A line before the image.\n\n![tall](tall.png)\n\nA line after the image.";
    let (whole, geometry) = pages_with_tall_images(source);
    let dir = std::env::temp_dir().join(format!("oryx-export-tall-{}", std::process::id()));
    let doc = markdown::parse(source);
    let (_, cfg) = geometry_and_cfg();
    for stride in [1, 2, 64] {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(dir.clone());
        let theme = Theme::default_dark();
        let (mut lay, mut pass) = layout_begin(&doc, &cfg, geometry.width);
        let mut paginator = Paginator::new();
        let mut pages = Vec::new();
        let mut done = false;
        while !done {
            for _ in 0..stride {
                done = layout_step(
                    &doc, &theme, &mut fonts, &mut media, &cfg, &mut lay, &mut pass,
                );
                if done {
                    break;
                }
            }
            pages.extend(paginator.advance(&doc, &lay, &geometry, done));
        }
        assert_eq!(pages.len(), whole.len(), "stride {stride}: the page count");
        for (a, b) in pages.iter().zip(&whole) {
            assert_eq!(a.runs, b.runs, "stride {stride}: the runs of a page");
            assert_eq!(
                a.images.len(),
                b.images.len(),
                "stride {stride}: the images"
            );
        }
    }
}

/// The export drains what it has paged from the front of the layout
/// while the pass is still inside a long code block. The block's own
/// marks into the layout move with the drain: a code block in a quote,
/// after a page of text with marks, once ended the export in a panic.
#[test]
fn a_long_code_block_in_a_quote_exports() {
    let mut source = String::new();
    for i in 0..300 {
        source.push_str(&format!(
            "Paragraph {i} with `code {i}` and ==mark== here.\n\n"
        ));
    }
    source.push_str("> A quote opens.\n>\n> ```rust\n");
    for i in 0..6000 {
        source.push_str(&format!("> let line_{i} = {i};\n"));
    }
    source.push_str("> ```\n>\n> The quote ends.\n\n<div align=\"center\">\n\n```\ncentered code\n```\n\n</div>\n\nAfter.\n");
    let doc = markdown::parse(source.as_str());
    let target = std::env::temp_dir().join(format!("oryx-export-quote-{}.pdf", std::process::id()));
    let settings = ExportSettings {
        body_size: 11.0,
        code_size: 9.0,
        page: PageSize::A4,
        ..ExportSettings::default()
    };
    // Short slices, alone and with the app's pool of shaping workers,
    // which places a code block's lines step by step: the drain then
    // falls inside the block.
    for workers in [0, 4] {
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let pool = (workers > 0)
            .then(|| std::sync::Arc::new(oryx::layout::ShapePool::new(workers, &fonts.seed())));
        let mut pass = ExportPass::new(&settings, Theme::default_dark(), target.clone());
        while !pass.is_done() {
            pass.step(
                Instant::now() + Duration::from_millis(2),
                &doc,
                &mut fonts,
                &mut media,
                false,
                pool.as_ref(),
            );
        }
        let pages = pass.finish(&doc, &fonts).expect("the export lands");
        std::fs::remove_file(&target).ok();
        assert!(pages > 50, "{pages} pages");
    }
}

/// A page of the streamed export can end between the rows of one
/// wrapped code line: the drain then cuts that line's record, which
/// keeps the runs that remain. The subtraction once went below zero,
/// a panic in the debug build.
#[test]
fn a_fenced_block_with_a_very_long_line_exports() {
    let long: String = (0..9000).map(|i| format!("\"key{i}\": {i}, ")).collect();
    let source = format!("Some text.\n\n```json\n{long}\n```\n\nAfter.\n");
    let doc = markdown::parse(source.as_str());
    let target = std::env::temp_dir().join(format!("oryx-export-long-{}.pdf", std::process::id()));
    let settings = ExportSettings {
        body_size: 11.0,
        code_size: 9.0,
        page: PageSize::A4,
        ..ExportSettings::default()
    };
    let mut fonts = FontStore::new();
    let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
    let mut pass = ExportPass::new(&settings, Theme::default_dark(), target.clone());
    while !pass.is_done() {
        pass.step(
            Instant::now() + Duration::from_millis(2),
            &doc,
            &mut fonts,
            &mut media,
            false,
            None,
        );
    }
    let pages = pass.finish(&doc, &fonts).expect("the export lands");
    std::fs::remove_file(&target).ok();
    assert!(pages > 5, "{pages} pages");
}

/// A code file that is one very long line is exported a piece of the
/// line at a step: the pages are written as the rows come and the
/// written rows are dropped, so the pass holds a small part of the line
/// at a time and a step ends inside the line. With workers it holds
/// the pieces they have ready, four a worker, whatever the line's
/// length: one worker here, the line being 46 pieces. The pages are
/// those of the layout made in one go.
#[test]
fn a_code_file_of_one_very_long_line_exports_in_steps() {
    let long: String = (0..20000).map(|i| format!("\"key{i}\": {i}, ")).collect();
    let path = std::env::temp_dir().join(format!("oryx-one-line-{}.json", std::process::id()));
    std::fs::write(&path, format!("{long}\n")).unwrap();
    let doc = oryx::doc::load::open(&path, None).unwrap().document;
    std::fs::remove_file(&path).ok();

    let reference = export_with(&doc, PageSize::A4, true);
    let reference = Pdf::load_mem(&reference).expect("a reader parses the reference");
    let count = reference.get_pages().len();
    assert!(count > 20, "the line spans pages, got {count}");
    let whole = {
        let (geometry, mut cfg) = geometry_and_cfg();
        cfg.print = true;
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let theme = Theme::default_dark();
        layout(&doc, &theme, &mut fonts, &mut media, &cfg, geometry.width)
            .runs
            .len()
    };

    let settings = ExportSettings {
        body_size: 11.0,
        code_size: 9.0,
        page: PageSize::A4,
        page_numbers: true,
        justify: false,
        ..ExportSettings::default()
    };
    for workers in [0, 1] {
        let target = std::env::temp_dir().join(format!(
            "oryx-one-line-{workers}-{}.pdf",
            std::process::id()
        ));
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
        let pool = (workers > 0)
            .then(|| std::sync::Arc::new(oryx::layout::ShapePool::new(workers, &fonts.seed())));
        let mut pass = ExportPass::new(&settings, Theme::default_dark(), target.clone());
        let mut peak = 0;
        let mut steps = 0;
        // The rows of written pages are dropped once no closed page
        // waits, so a step is given the time to write those it closed,
        // in the debug build too.
        while !pass.is_done() {
            steps += 1;
            pass.step(
                Instant::now() + Duration::from_millis(500),
                &doc,
                &mut fonts,
                &mut media,
                false,
                pool.as_ref(),
            );
            peak = peak.max(pass.runs_held());
        }
        let pages = pass.finish(&doc, &fonts).expect("the export lands");
        let streamed = std::fs::read(&target).expect("the streamed file");
        std::fs::remove_file(&target).ok();
        assert!(
            peak * 4 < whole,
            "{workers} workers: {peak} runs held at a step, of the line's {whole}, {steps} steps"
        );
        let streamed = Pdf::load_mem(&streamed).expect("a reader parses the streamed file");
        assert_eq!(pages, count, "{workers} workers: the page count");
        assert_eq!(streamed.get_pages().len(), count);
        for page in 1..=count as u32 {
            assert_eq!(
                streamed.extract_text(&[page]).expect("streamed text"),
                reference.extract_text(&[page]).expect("reference text"),
                "{workers} workers: the text of page {page}"
            );
        }
    }
}

#[test]
fn a_code_block_of_wrapped_lines_exports() {
    for (lines, width, code_size, lead) in
        [(2000usize, 300usize, 9.0f32, 0usize), (150, 2500, 8.0, 2)]
    {
        let mut source = String::new();
        for i in 0..lead {
            source.push_str(&format!("Paragraph {i} with `code` and ==mark== here.\n\n"));
        }
        source.push_str("```rust\n");
        for i in 0..lines {
            let mut line = format!("let line_{i} = ");
            while line.len() < width {
                line.push_str(&format!("value_{i} + "));
            }
            source.push_str(&line);
            source.push('\n');
        }
        source.push_str("```\n\nAfter.\n");
        let doc = markdown::parse(source.as_str());
        let target =
            std::env::temp_dir().join(format!("oryx-export-wrapped-{}.pdf", std::process::id()));
        let settings = ExportSettings {
            body_size: 11.0,
            code_size,
            page: PageSize::A4,
            ..ExportSettings::default()
        };
        for workers in [0, 4] {
            let mut fonts = FontStore::new();
            let mut media = MediaCache::offline(PathBuf::from("tests/fixtures"));
            let pool = (workers > 0)
                .then(|| std::sync::Arc::new(oryx::layout::ShapePool::new(workers, &fonts.seed())));
            let mut pass = ExportPass::new(&settings, Theme::default_dark(), target.clone());
            while !pass.is_done() {
                pass.step(
                    Instant::now() + Duration::from_millis(2),
                    &doc,
                    &mut fonts,
                    &mut media,
                    false,
                    pool.as_ref(),
                );
            }
            let pages = pass.finish(&doc, &fonts).expect("the export lands");
            std::fs::remove_file(&target).ok();
            assert!(pages > 20, "{pages} pages");
        }
    }
}

const PIE: &str = "```mermaid\npie showData\n\"Dogs\" : 386\n\"Cats\" : 85\n```\n\n";

/// The labels of a diagram and the line under a refused one are text of
/// the PDF, and the diagram is drawn with no picture.
#[test]
fn a_diagram_is_exported_as_shapes_and_text() {
    let refused = "```mermaid\npie\n\"A\" : -1\n```\n";
    let doc = markdown::parse(format!("Before.\n\n{PIE}Between.\n\n{refused}\nAfter.\n"));
    let pdf = Pdf::load_mem(&export_to_bytes(&doc, PageSize::A4)).unwrap();
    let pages: Vec<u32> = pdf.get_pages().into_keys().collect();
    let text = pdf.extract_text(&pages).expect("text extracts");
    for said in [
        "Dogs", "Cats", "82%", "18%", "Before.", "Between.", "After.",
    ] {
        assert!(text.contains(said), "{said} in {text:?}");
    }
    assert!(!text.contains("showData"), "the source is not written");
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let reason = "Diagram not drawn, line 2: a value cannot be negative: '-1'";
    assert!(words.contains(reason), "{words:?}");
    assert_eq!(image_xobjects(&pdf), 0);
    // The colored slices are paths: the page has curves, which a page of
    // the same text in another language lacks.
    let curves = |pdf: &Pdf| -> usize {
        let pages = pdf.page_iter();
        let page = |id| lopdf::content::Content::decode(&pdf.get_page_content(id)).unwrap();
        pages
            .flat_map(|id| page(id).operations)
            .filter(|op| op.operator == "c")
            .count()
    };
    let other = markdown::parse(format!("Before.\n\n{PIE}").replace("mermaid", "text"));
    let other = Pdf::load_mem(&export_to_bytes(&other, PageSize::A4)).unwrap();
    assert!(curves(&pdf) > curves(&other) + 4);
}

#[test]
fn a_streamed_export_of_diagrams_reads_back_like_the_one_shot_build() {
    let refused = "```mermaid\npie\n\"A\" : -1\n```\n\n";
    let round = format!(
        "# Pets\n\nA line.\n\n{PIE}{refused}> {}\n",
        PIE.trim_end().replace('\n', "\n> ")
    );
    let doc = markdown::parse(format!("{round}\n").repeat(8));
    let target = std::env::temp_dir().join(format!("oryx-mermaid-{}.pdf", std::process::id()));
    let (pages, _) = stream_to(&doc, &target, None);
    let streamed = std::fs::read(&target).expect("the streamed file");
    std::fs::remove_file(&target).ok();
    let streamed = Pdf::load_mem(&streamed).expect("a reader parses the streamed file");
    let reference = Pdf::load_mem(&export_with(&doc, PageSize::A4, true)).unwrap();
    assert!(pages > 4);
    assert_eq!(reference.get_pages().len(), pages);
    let content = |pdf: &Pdf| -> Vec<Vec<u8>> {
        pdf.page_iter().map(|id| pdf.get_page_content(id)).collect()
    };
    assert_eq!(content(&streamed), content(&reference));
}
