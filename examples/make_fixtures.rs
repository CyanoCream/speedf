//! Writes the comparison test corpus into a folder:
//! form.pdf (text field, checkbox, combo box) and scan.pdf (an image-only
//! page for OCR, rendered from the text "INVOICE NUMBER 4821 ...").
//!
//! Usage: cargo run --release --example make_fixtures -- <out-dir>

use lopdf::{dictionary, Document, Object, Stream};
use pdfium_render::prelude::*;

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("usage: make_fixtures <out-dir>"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("form.pdf"), form_pdf()).unwrap();

    let lib = Pdfium::pdfium_platform_library_name_at_path(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/pdfium/bin"));
    let pdfium = Pdfium::new(Pdfium::bind_to_library(lib).expect("pdfium"));
    // Text page rendered to pixels, then placed as the only content of scan.pdf.
    let mut doc = pdfium.create_new_pdf().unwrap();
    {
        let font = doc.fonts_mut().helvetica();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4()).unwrap();
        for (i, line) in ["INVOICE NUMBER 4821", "Customer: Budi Santoso", "Total due: 1,250,000 IDR"].iter().enumerate() {
            page.objects_mut()
                .create_text_object(PdfPoints::new(60.0), PdfPoints::new(740.0 - i as f32 * 40.0), *line, font, PdfPoints::new(24.0))
                .unwrap();
        }
    }
    let first = doc.pages().get(0).unwrap();
    let bmp = first.render_with_config(&PdfRenderConfig::new().scale_page_by_factor(2.0)).unwrap();
    let img = bmp.as_image().expect("bitmap to image");
    let mut scan = pdfium.create_new_pdf().unwrap();
    let mut page = scan.pages_mut().create_page_at_end(PdfPagePaperSize::a4()).unwrap();
    page.objects_mut()
        .create_image_object(PdfPoints::ZERO, PdfPoints::ZERO, &img, Some(PdfPoints::new(595.0)), Some(PdfPoints::new(842.0)))
        .unwrap();
    scan.save_to_file(&dir.join("scan.pdf")).unwrap();
    println!("wrote {}", dir.display());
}

fn form_pdf() -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let page_id = doc.new_object_id();
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let bbox = |w: i64, h: i64| Object::Array(vec![0.into(), 0.into(), w.into(), h.into()]);
    let on = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => bbox(15, 15) }, b"0 g 2 2 11 11 re f".to_vec()));
    let off = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => bbox(15, 15) }, Vec::new()));
    let rect = |l: i64, b: i64, r: i64, t: i64| Object::Array(vec![l.into(), b.into(), r.into(), t.into()]);
    let name = doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx", "F" => 4, "P" => page_id,
        "T" => Object::string_literal("full_name"), "V" => Object::string_literal(""),
        "DA" => Object::string_literal("/Helv 12 Tf 0 g"), "Rect" => rect(150, 700, 400, 722), "MK" => dictionary! { "BC" => vec![0.into()] },
    });
    let agree = doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "FT" => "Btn", "F" => 4, "P" => page_id,
        "T" => Object::string_literal("agree"), "V" => "Off", "AS" => "Off", "Rect" => rect(150, 650, 165, 665),
        "AP" => dictionary! { "N" => dictionary! { "Yes" => on, "Off" => off } }, "MK" => dictionary! { "BC" => vec![0.into()] },
    });
    let city = doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "FT" => "Ch", "Ff" => 131072, "F" => 4, "P" => page_id,
        "T" => Object::string_literal("city"), "V" => Object::string_literal("Jakarta"),
        "Opt" => vec![Object::string_literal("Jakarta"), Object::string_literal("Bandung"), Object::string_literal("Surabaya")],
        "DA" => Object::string_literal("/Helv 12 Tf 0 g"), "Rect" => rect(150, 600, 300, 622), "MK" => dictionary! { "BC" => vec![0.into()] },
    });
    let labels = Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 60 706 Td (Full name:) Tj 0 -50 Td (I agree:) Tj 0 -50 Td (City:) Tj ET".to_vec(),
    );
    let content = doc.add_object(labels);
    doc.objects.insert(page_id, Object::Dictionary(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "MediaBox" => rect(0, 0, 595, 842), "Contents" => content,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        "Annots" => vec![name.into(), agree.into(), city.into()],
    }));
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }));
    let catalog = doc.add_object(dictionary! {
        "Type" => "Catalog", "Pages" => pages_id,
        "AcroForm" => dictionary! {
            "Fields" => vec![name.into(), agree.into(), city.into()],
            "DA" => Object::string_literal("/Helv 0 Tf 0 g"),
            "DR" => dictionary! { "Font" => dictionary! { "Helv" => font } },
        },
    });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}
