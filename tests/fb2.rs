//! FB2 reading: the element mapping, the outline, note links, binary
//! images, the windows-1251 encoding, the zip wrappers, and refusals.

#[path = "fixtures/epub_common.rs"]
mod epub_common;

use oryx::doc::epub;
use oryx::doc::fb2;
use oryx::doc::load::{self, FileKind};
use oryx::doc::model::{BlockKind, Document};

/// A minimal FictionBook around the given bodies and binaries.
fn book(bodies: &str, binaries: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\" \
         xmlns:l=\"http://www.w3.org/1999/xlink\">\n\
         <description><title-info><book-title>Test Book</book-title></title-info>\n\
         <document-info><id>fb2-test-1</id></document-info></description>\n\
         {bodies}\n{binaries}</FictionBook>"
    )
    .into_bytes()
}

fn plain_text(doc: &Document) -> String {
    let mut out = String::new();
    for block in &doc.blocks {
        let spans = match &block.kind {
            BlockKind::Paragraph { spans } => spans,
            BlockKind::Heading { spans, .. } => spans,
            _ => continue,
        };
        for span in spans {
            out.push_str(span.text(&doc.source));
        }
        out.push('\n');
    }
    out
}

#[test]
fn sections_become_chapters_and_the_outline() {
    let bytes = book(
        "<body><title><p>The Book</p></title>\
         <section><title><p>One</p></title><p>First chapter text.</p>\
         <section id=\"part2\"><title><p>Inside One</p></title><p>Nested text.</p></section>\
         </section>\
         <section><title><p>Two</p></title><p>Second chapter text.</p></section>\
         <section><title>Three / III</title><p>Third chapter text.</p></section></body>",
        "",
    );
    let opened = fb2::open_book(bytes).unwrap();
    let doc = &opened.document;
    assert_eq!(doc.title.as_deref(), Some("Test Book"));

    let headings: Vec<(u8, String)> = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.kind {
            BlockKind::Heading { level, spans, .. } => {
                Some((*level, spans.iter().map(|s| s.text(&doc.source)).collect()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        headings,
        [
            (1, "The Book".to_string()),
            (1, "One".to_string()),
            (2, "Inside One".to_string()),
            (1, "Two".to_string()),
            (1, "Three / III".to_string()),
        ],
        "each section title heads its chapter, the bare-text shape real books use included"
    );

    let toc: Vec<(String, u8, Option<String>)> = opened
        .toc
        .iter()
        .map(|e| (e.label.clone(), e.depth, e.fragment.clone()))
        .collect();
    assert_eq!(toc.len(), 4, "titled sections make the outline: {toc:?}");
    assert_eq!(toc[0], ("One".to_string(), 0, None));
    assert_eq!(
        toc[1],
        ("Inside One".to_string(), 1, Some("part2".to_string())),
        "a nested section targets its own anchor"
    );
    assert_eq!(toc[2], ("Two".to_string(), 0, None));

    let inside = epub::resolve_target(doc, &opened.toc[1].path, opened.toc[1].fragment.as_deref())
        .expect("the nested entry resolves");
    let two = epub::resolve_target(doc, &opened.toc[2].path, None).expect("chapter two resolves");
    assert!(inside < two, "outline targets sit in document order");
    assert!(inside > 0, "the nested target is past the start");
}

#[test]
fn inline_styles_map() {
    let bytes = book(
        "<body><section><p>plain <emphasis>lean</emphasis> <strong>loud</strong> \
         <strikethrough>gone</strikethrough> <code>mono</code></p></section></body>",
        "",
    );
    let doc = fb2::open_book(bytes).unwrap().document;
    let spans = doc
        .blocks
        .iter()
        .find_map(|b| match &b.kind {
            BlockKind::Paragraph { spans } => Some(spans),
            _ => None,
        })
        .expect("the paragraph is there");
    let styled = |needle: &str| {
        spans
            .iter()
            .find(|s| s.text(&doc.source).contains(needle))
            .unwrap_or_else(|| panic!("no span holds {needle:?}"))
    };
    assert!(styled("lean").italic, "emphasis reads italic");
    assert!(styled("loud").bold, "strong reads bold");
    assert!(styled("gone").strike, "strikethrough reads struck");
    assert!(styled("mono").code, "code reads in the code face");
    assert!(!styled("plain").italic && !styled("plain").bold);
}

/// Task 452, claim E1 of the gate's hunt: an empty line is a blank line
/// between two paragraphs, the scene break of an FB2. Before, the book
/// reader dropped it.
#[test]
fn an_empty_line_of_an_fb2_is_a_blank_line() {
    let bytes = book(
        "<body><section><title><p>One</p></title><p>Before the break.</p><empty-line/>\
         <p>After the break.</p><empty-line/><empty-line/><p>Last, with Mr.&#160;Holmes.</p>\
         </section></body>",
        "",
    );
    let doc = fb2::open_book(bytes).unwrap().document;
    let paragraphs: Vec<String> = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.kind {
            BlockKind::Paragraph { spans } => {
                Some(spans.iter().map(|s| s.text(&doc.source)).collect())
            }
            _ => None,
        })
        .skip_while(|text: &String| text != "Before the break.")
        .collect();
    assert_eq!(
        paragraphs,
        [
            "Before the break.",
            "\u{a0}",
            "After the break.",
            "\u{a0}",
            "\u{a0}",
            "Last, with Mr.\u{a0}Holmes."
        ]
    );
}

#[test]
fn poems_epigraphs_and_subtitles_map() {
    let bytes = book(
        "<body><section><title><p>Verse</p></title>\
         <epigraph><p>An opening thought.</p></epigraph>\
         <subtitle>Part the first</subtitle>\
         <poem><stanza><v>First line of verse</v><v>Second line of verse</v></stanza></poem>\
         <cite><p>A quoted passage.</p></cite>\
         <p>Prose after.</p></section></body>",
        "",
    );
    let doc = fb2::open_book(bytes).unwrap().document;
    let quoted = |needle: &str| {
        doc.blocks
            .iter()
            .find(|b| match &b.kind {
                BlockKind::Paragraph { spans } => {
                    spans.iter().any(|s| s.text(&doc.source).contains(needle))
                }
                _ => false,
            })
            .unwrap_or_else(|| panic!("no paragraph holds {needle:?}"))
    };
    assert!(
        quoted("An opening thought.").quote_depth > 0,
        "an epigraph reads as a quote"
    );
    assert!(
        quoted("First line of verse").quote_depth > 0,
        "a poem reads as a quote"
    );
    assert!(
        quoted("A quoted passage.").quote_depth > 0,
        "a citation reads as a quote"
    );
    assert_eq!(
        quoted("Prose after.").quote_depth,
        0,
        "prose after the quotes is plain"
    );

    let verse = quoted("First line of verse");
    let BlockKind::Paragraph { spans } = &verse.kind else {
        unreachable!()
    };
    let text: String = spans.iter().map(|s| s.text(&doc.source)).collect();
    assert!(
        text.contains("First line of verse") && text.contains("Second line of verse"),
        "the stanza's verses share one paragraph: {text:?}"
    );

    let BlockKind::Paragraph { spans } = &quoted("Part the first").kind else {
        unreachable!()
    };
    assert!(
        spans
            .iter()
            .find(|s| s.text(&doc.source).contains("Part the first"))
            .unwrap()
            .bold,
        "a subtitle reads bold"
    );
}

#[test]
fn a_note_link_round_trips() {
    let bytes = book(
        "<body><section><title><p>One</p></title>\
         <p>A claim<a l:href=\"#n1\" type=\"note\">1</a> in prose.</p></section></body>\
         <body name=\"notes\"><title><p>Notes</p></title>\
         <section id=\"n1\"><title><p>1</p></title><p>The note text.</p></section></body>",
        "",
    );
    let doc = fb2::open_book(bytes).unwrap().document;
    assert!(
        plain_text(&doc).contains("The note text."),
        "the notes body lands in the document"
    );
    let link = doc
        .blocks
        .iter()
        .find_map(|b| match &b.kind {
            BlockKind::Paragraph { spans } => spans.iter().find_map(|s| s.link.clone()),
            _ => None,
        })
        .expect("the note link is a link span");
    let target = link
        .strip_prefix("book:")
        .expect("a note link targets the book");
    let (path, fragment) = target.split_once('#').expect("the target has a fragment");
    assert_eq!(fragment, "n1");
    let offset =
        epub::resolve_target(&doc, path, Some(fragment)).expect("the note anchor resolves");
    let note_pos = doc.source.find("The note text.").unwrap();
    assert!(
        offset <= note_pos && note_pos - offset < 40,
        "the anchor sits at the note, offset {offset} against text at {note_pos}"
    );
}

#[test]
fn a_binary_image_arrives_with_dimensions() {
    use base64::Engine;
    let png = epub_common::png_bytes(8, 4);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
    let bytes = book(
        "<body><section><title><p>One</p></title>\
         <p>Before the picture.</p><image l:href=\"#pic\"/>\
         <p><image l:href=\"#pic2\"/></p>\
         <p>Inline <image l:href=\"#pic3\"/> stays in the text.</p></section></body>",
        &format!(
            "<binary id=\"pic\" content-type=\"image/png\">{encoded}</binary>\
             <binary id=\"pic2\" content-type=\"image/png\">{encoded}</binary>\
             <binary id=\"pic3\" content-type=\"image/png\">{encoded}</binary>"
        ),
    );

    let opened = fb2::open_book(bytes.clone()).unwrap();
    assert_eq!(opened.images.len(), 3);
    let (key, img) = opened
        .images
        .iter()
        .find(|(k, _)| k == "pic")
        .expect("the section image decodes");
    assert_eq!(img.dimensions(), (8, 4));
    let block_of = |src: &str| {
        opened
            .document
            .blocks
            .iter()
            .find(|b| match &b.kind {
                BlockKind::Paragraph { spans } => spans
                    .iter()
                    .any(|s| s.image.as_ref().is_some_and(|i| i.src == src)),
                _ => false,
            })
            .unwrap_or_else(|| panic!("no block holds image {src:?}"))
    };
    let section_level = block_of(key);
    assert!(
        section_level.centered,
        "a section-level image centers; FB2 has no stylesheet, so the choice is the reader's"
    );
    assert!(
        block_of("pic2").centered,
        "a paragraph holding only an image is a block image and centers, the shape real books use"
    );
    assert!(
        !block_of("pic3").centered,
        "an image among text stays in the text flow"
    );

    let (_, _, job) = fb2::open_prefix(bytes).unwrap();
    let mut job = job.expect("a book with images carries a job");
    let sources = job.take_sources();
    let entry = sources.iter().find(|(k, _, _)| k == "pic").unwrap();
    assert_eq!(
        entry.2,
        Some((8, 4)),
        "the header dimensions ride the source entry"
    );
}

#[test]
fn windows_1251_decodes() {
    let mut bytes: Vec<u8> = Vec::new();
    bytes.extend_from_slice(
        b"<?xml version=\"1.0\" encoding=\"windows-1251\"?>\n\
          <FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\">\n\
          <description><title-info><book-title>",
    );
    // "Привет" in windows-1251.
    bytes.extend_from_slice(&[0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2]);
    bytes.extend_from_slice(b"</book-title></title-info></description><body><section><p>");
    bytes.extend_from_slice(&[0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2]);
    bytes.extend_from_slice(b", world.</p></section></body></FictionBook>");

    let doc = fb2::open_book(bytes).unwrap().document;
    assert_eq!(doc.title.as_deref(), Some("Привет"));
    assert!(
        doc.source.contains("Привет, world."),
        "the 1251 body decodes: {:?}",
        doc.source
    );
}

#[test]
fn an_fb2_zip_unwraps() {
    use std::io::Write;
    let inner = book(
        "<body><section><title><p>One</p></title><p>Wrapped text.</p></section></body>",
        "",
    );
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("book.fb2", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(&inner).unwrap();
    let bytes = zip.finish().unwrap().into_inner();

    let doc = fb2::open_book(bytes).unwrap().document;
    assert_eq!(doc.title.as_deref(), Some("Test Book"));
    assert!(plain_text(&doc).contains("Wrapped text."));
}

/// A stored zip of one entry under the name given.
fn zipped(name: &str, inner: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file(name, stored).unwrap();
    zip.write_all(inner).unwrap();
    zip.finish().unwrap().into_inner()
}

/// The first place the pattern occurs in the bytes.
fn find(bytes: &[u8], pattern: &[u8]) -> Option<usize> {
    bytes.windows(pattern.len()).position(|w| w == pattern)
}

/// The inner name of a zipped FB2 made on a Russian Windows is Cyrillic
/// in CP866, with no UTF-8 flag. zip 9 keys its entries by the raw name
/// bytes, so the entry is read by the index the scan found, not by the
/// name it decoded (claim 11 of the hunt of Task 328). The name is
/// written in place of an ASCII stand-in of the same length, in the
/// local header and in the central directory.
#[test]
fn an_fb2_zip_with_a_name_in_a_legacy_encoding_opens() {
    let inner = book(
        "<body><section><title><p>One</p></title><p>Legacy name.</p></section></body>",
        "",
    );
    let mut bytes = zipped("kniga.fb2", &inner);
    let legacy = [0x8A, 0xAD, 0xA8, 0xA3, 0xA0, b'.', b'f', b'b', b'2'];
    while let Some(at) = find(&bytes, b"kniga.fb2") {
        bytes[at..at + 9].copy_from_slice(&legacy);
    }
    let doc = fb2::open_book(bytes).unwrap().document;
    assert_eq!(doc.title.as_deref(), Some("Test Book"));
    assert!(plain_text(&doc).contains("Legacy name."));
}

/// A zip whose header declares a size far past its bytes is read by its
/// bytes (claim 29 of the hunt of Task 328): the buffer grows with the
/// read, and nothing is sized from the header. The lie stays under the
/// reader's ceiling of 1 GB, so that the read is reached.
#[test]
fn an_fb2_zip_whose_header_lies_about_the_size_is_read_by_its_bytes() {
    let inner = book(
        "<body><section><title><p>One</p></title><p>Sized by the bytes.</p></section></body>",
        "",
    );
    let mut bytes = zipped("book.fb2", &inner);
    let lie = (900u32 << 20).to_le_bytes();
    let local = find(&bytes, b"PK\x03\x04").unwrap();
    let central = find(&bytes, b"PK\x01\x02").unwrap();
    bytes[local + 22..local + 26].copy_from_slice(&lie);
    bytes[central + 24..central + 28].copy_from_slice(&lie);
    let doc = fb2::open_book(bytes).unwrap().document;
    assert!(plain_text(&doc).contains("Sized by the bytes."));
}

#[test]
fn refusals_speak_plainly() {
    let malformed = fb2::open_book(b"<FictionBook><body>".to_vec()).unwrap_err();
    assert!(malformed.to_string().contains("FB2"), "{malformed}");

    let not_fb2 =
        fb2::open_book(b"<?xml version=\"1.0\"?><html><body/></html>".to_vec()).unwrap_err();
    assert!(not_fb2.to_string().contains("FB2"), "{not_fb2}");

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("readme.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    std::io::Write::write_all(&mut zip, b"nothing here").unwrap();
    let empty_zip = fb2::open_book(zip.finish().unwrap().into_inner()).unwrap_err();
    assert!(empty_zip.to_string().contains("FB2"), "{empty_zip}");
}

#[test]
fn detection_covers_the_fb2_family() {
    use std::path::Path;
    assert_eq!(load::detect(Path::new("book.fb2")), FileKind::Fb2);
    assert_eq!(load::detect(Path::new("BOOK.FB2")), FileKind::Fb2);
    assert_eq!(load::detect(Path::new("book.fbz")), FileKind::Fb2);
    assert_eq!(load::detect(Path::new("book.fb2.zip")), FileKind::Fb2);
    assert_eq!(load::detect(Path::new("book.zip")), FileKind::Unknown);
    let exts = load::recognized_extensions();
    assert!(exts.contains(&"fb2") && exts.contains(&"fbz"));
}

/// Stage-timing probe for real books; run with
/// ORYX_BOOK=<path> cargo test --release --test fb2 field_probe -- --ignored --nocapture
#[test]
#[ignore]
fn field_probe() {
    use std::time::Instant;
    let path = std::env::var("ORYX_BOOK").expect("set ORYX_BOOK");
    let bytes = std::fs::read(&path).unwrap();
    let size = bytes.len();

    let t = Instant::now();
    let (document, toc, job) = fb2::open_prefix(bytes.clone()).unwrap();
    let t_prefix = t.elapsed();

    let t = Instant::now();
    let book = fb2::open_book(bytes).unwrap();
    let t_whole = t.elapsed();

    println!("{path}: {size} bytes");
    println!(
        "prefix: {}ms, {} blocks, {} toc entries, job {}",
        t_prefix.as_millis(),
        document.blocks.len(),
        toc.len(),
        if job.is_some() { "carried" } else { "none" }
    );
    println!(
        "whole book: {}ms, {} blocks, {} chars of source, {} images decoded",
        t_whole.as_millis(),
        book.document.blocks.len(),
        book.document.source.len(),
        book.images.len()
    );
    for (key, img) in &book.images {
        println!(
            "  image {key}: {}x{}",
            img.dimensions().0,
            img.dimensions().1
        );
    }
    for entry in book.toc.iter().take(12) {
        println!(
            "  toc {}{} -> {}{}",
            "  ".repeat(entry.depth as usize),
            entry.label,
            entry.path,
            entry
                .fragment
                .as_deref()
                .map(|f| format!("#{f}"))
                .unwrap_or_default()
        );
    }
}

#[test]
fn an_fb2_file_opens_through_load() {
    let bytes = book(
        "<body><section><title><p>One</p></title><p>Loaded text.</p></section></body>",
        "",
    );
    let path = std::env::temp_dir().join(format!("oryx-fb2-load-{}.fb2", std::process::id()));
    std::fs::write(&path, &bytes).unwrap();
    let opened = load::open(&path, None).unwrap();
    std::fs::remove_file(&path).ok();
    assert_eq!(opened.document.title.as_deref(), Some("Test Book"));
    assert_eq!(opened.toc.len(), 1);
    assert_eq!(
        opened.document.book_id.as_deref(),
        Some("fb2-test-1|fb2"),
        "the position key carries the container, so the same book in \
         another format keeps its own place"
    );
    assert!(plain_text(&opened.document).contains("Loaded text."));
}
