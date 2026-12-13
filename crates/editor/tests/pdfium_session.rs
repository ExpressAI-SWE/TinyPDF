use std::{fmt::Write, fs, io};
use tinypdf_editor::{EditCommand, EditorDocument, EditorError, PageObjectKind, Point};
use tinypdf_pdf::{PdfError, Pdfium};

fn fixture() -> String {
    let content = "1 0 0 rg 20 30 40 50 re f\n0 0 1 rg 30 40 40 50 re f\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /CropBox [10 20 170 240] /Contents 4 0 R >>".into(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
    }
    let xref = pdf.len();
    write!(pdf, "xref\n0 5\n0000000000 65535 f \n").unwrap();
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        pdf,
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    )
    .unwrap();
    pdf
}

#[test]
fn pdfium_snapshot_rotated_viewport_and_no_overwrite_copy() {
    let engine = Pdfium::load().expect("load the staged PDFium runtime");
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("source.pdf");
    let output = dir.path().join("copy.pdf");
    let source = fixture();
    fs::write(&input, &source).unwrap();

    let document = engine.open(&input, None).unwrap();
    let editor = EditorDocument::new(&document);
    assert!(editor.capabilities().inspect_page_objects);
    assert!(editor.capabilities().save_new_copy);
    assert_eq!(editor.page_count(), 1);
    assert!(editor.begin(1).is_err());
    let mut session = editor.begin(0).unwrap();
    assert_eq!(session.page(), 0);
    assert_eq!(session.objects().len(), 2);
    assert!(
        session
            .objects()
            .iter()
            .all(|object| object.kind == PageObjectKind::Path)
    );

    let origin = Point { x: 8.0, y: 12.0 };
    let size = Point { x: 440.0, y: 320.0 };
    let point = Point { x: 40.0, y: 50.0 };
    for rotation in 0..4 {
        let viewport = editor.viewport(0, rotation, origin, size).unwrap();
        let screen = viewport.pdf_to_screen(point).unwrap();
        let pdf = viewport.screen_to_pdf(screen).unwrap();
        assert!((pdf.x - point.x).abs() < 0.001 && (pdf.y - point.y).abs() < 0.001);
        assert_eq!(session.hit_test(pdf).unwrap(), Some(1));
    }
    let viewport = editor.viewport(0, 0, origin, size).unwrap();
    let corner = viewport.screen_to_pdf(origin).unwrap();
    assert!((corner.x - 10.0).abs() < 0.001 && (corner.y - 240.0).abs() < 0.001);
    assert!(
        viewport
            .pdf_to_screen(Point {
                x: f32::NAN,
                y: 0.0
            })
            .is_err()
    );
    assert!(editor.viewport(0, 0, origin, Point::default()).is_err());
    session.execute(EditCommand::Select(Some(1))).unwrap();

    let assert_exists = |error| {
        assert!(matches!(error,
        EditorError::Pdf(PdfError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists))
    };
    assert_exists(editor.save_new_copy(&input).unwrap_err());
    editor.save_new_copy(&output).unwrap();
    let saved = fs::read(&output).unwrap();
    assert_exists(editor.save_new_copy(&output).unwrap_err());
    assert_eq!(fs::read(&output).unwrap(), saved);
    assert_eq!(fs::read(&input).unwrap(), source.as_bytes());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);

    let copy = engine.open(&output, None).unwrap();
    let copy_session = EditorDocument::new(&copy).begin(0).unwrap();
    assert_eq!(copy_session.objects().len(), 2);
    assert_eq!(copy_session.selected(), None);
}
