use std::{fmt::Write, fs};
use tinypdf_pdf::Pdfium;

fn fixture() -> String {
    let content = "BT /F1 18 Tf 0.2 0.3 0.5 rg 20 190 Td [(A Nice) -80 ( Original)] TJ ET\n\
                   0 0 1 rg 150 150 30 30 re f\n\
                   BT /F1 12 Tf 20 120 Td (Keep this text) Tj ET\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".into(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
    }
    let xref = pdf.len();
    write!(pdf, "xref\n0 6\n0000000000 65535 f \n").unwrap();
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        pdf,
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    )
    .unwrap();
    pdf
}

#[test]
fn replaces_original_content_and_round_trips_rendering_and_undo() {
    let engine = Pdfium::load().expect("load the staged PDFium runtime");
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("source.pdf");
    let output = temp.path().join("edited.pdf");
    let source = fixture();
    fs::write(&input, &source).unwrap();
    let doc = engine.open(&input, None).unwrap();
    let baseline = doc.page_object_text(0, 0).unwrap();
    let render = |doc: &tinypdf_pdf::Document<'_>| {
        let mut pixels = vec![0; 200 * 200 * 4];
        doc.render_rgba(0, 200, 200, 0, &mut pixels, || false)
            .unwrap();
        pixels
    };
    let original_pixels = render(&doc);
    assert!(doc.supports_text_editing());
    assert_eq!(baseline.text, "A Nice Original");
    assert_eq!(baseline.font_name, "Helvetica");
    assert_eq!(baseline.font_size, 18.0);
    assert!(!baseline.embedded);

    for bad_text in [
        "This replacement is too long to fit the available width",
        "Unsupported 🦀",
        "Multiple\nlines",
    ] {
        assert!(
            doc.replace_page_object_text(0, 0, &baseline.text, bad_text)
                .is_err()
        );
        assert_eq!(doc.page_object_text(0, 0).unwrap(), baseline);
        assert_eq!(render(&doc), original_pixels);
    }
    assert!(doc.replace_page_object_text(0, 0, "stale", "Cafe").is_err());
    assert!(
        doc.replace_page_object_text(0, 0, &baseline.text, &baseline.text)
            .unwrap()
            .is_none()
    );

    let mut first = doc
        .replace_page_object_text(0, 0, &baseline.text, "Café")
        .unwrap()
        .unwrap();
    let edited_pixels = render(&doc);
    assert_ne!(original_pixels, edited_pixels);
    assert_eq!(&original_pixels[40 * 800..], &edited_pixels[40 * 800..]);
    assert_eq!(doc.page_object_text(0, 0).unwrap().text, "Café");
    let mut second = doc
        .replace_page_object_text(0, 0, "Café", "Tea")
        .unwrap()
        .unwrap();
    assert!(doc.swap_page_text_edit(&mut first).is_err());
    doc.swap_page_text_edit(&mut second).unwrap();
    assert_eq!(render(&doc), edited_pixels);
    doc.swap_page_text_edit(&mut first).unwrap();
    assert_eq!(doc.page_object_text(0, 0).unwrap(), baseline);
    assert_eq!(render(&doc), original_pixels);
    doc.swap_page_text_edit(&mut first).unwrap();
    doc.swap_page_text_edit(&mut second).unwrap();
    assert_eq!(doc.page_object_text(0, 0).unwrap().text, "Tea");
    doc.swap_page_text_edit(&mut second).unwrap();
    assert_eq!(render(&doc), edited_pixels);
    doc.recycle_stream_cache(0);
    doc.save_new_copy(&output).unwrap();

    let reopened = engine.open(&output, None).unwrap();
    let text = reopened.page_text(0).unwrap();
    assert!(
        text.contains("Café") && text.contains("Keep this text"),
        "{text}"
    );
    assert!(!text.contains("Original"), "{text}");
    assert_eq!(reopened.page_objects(0).unwrap().len(), 3);
    assert_eq!(render(&reopened), edited_pixels);
    assert_eq!(fs::read(&input).unwrap(), source.as_bytes());
    drop(doc);
    assert!(reopened.swap_page_text_edit(&mut first).is_err());
}
