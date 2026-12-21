//! Prints a JSON summary of a PDF (pages, text, annotations, form fields,
//! images, signatures, metadata, encryption) so the outputs of Speedf and
//! other PDF tools can be compared.
//!
//! Usage: cargo run --release --example pdfinfo -- file.pdf [password]

use pdfium_render::prelude::*;
use serde_json::{json, Value};

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    // --find WORD: print the PDF-space boxes of WORD instead of the summary.
    let find = args.iter().position(|a| a == "--find").map(|i| {
        let w = args.get(i + 1).cloned().unwrap_or_default();
        args.drain(i..(i + 2).min(args.len()));
        w
    });
    let path = args.get(1).expect("usage: pdfinfo <file.pdf> [password] [--find WORD]");
    let password = args.get(2).map(String::as_str);
    let lib = Pdfium::pdfium_platform_library_name_at_path(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/pdfium/bin"));
    let pdfium = Pdfium::new(Pdfium::bind_to_library(lib).or_else(|_| Pdfium::bind_to_system_library()).expect("pdfium"));
    let bytes = std::fs::read(path).expect("read file");
    let raw_has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    let encrypted_dict = raw_has(b"/Encrypt");

    let doc = match pdfium.load_pdf_from_byte_slice(&bytes, password) {
        Ok(d) => d,
        Err(e) => {
            println!("{}", json!({ "file": path, "bytes": bytes.len(), "open_error": format!("{e:?}"), "encrypted": encrypted_dict }));
            return;
        }
    };

    if let Some(word) = find {
        let mut hits = Vec::new();
        for (i, page) in doc.pages().iter().enumerate() {
            let text = page.text().unwrap();
            let search = text.search(&word, &PdfSearchOptions::new()).unwrap();
            for segs in search.iter(PdfSearchDirection::SearchForward) {
                for s in segs.iter() {
                    let b = s.bounds();
                    hits.push(json!({ "page": i + 1, "l": b.left().value, "b": b.bottom().value, "r": b.right().value, "t": b.top().value,
                        "page_w": page.width().value, "page_h": page.height().value }));
                }
            }
        }
        println!("{}", serde_json::to_string(&hits).unwrap());
        return;
    }

    let mut pages = Vec::new();
    for (i, page) in doc.pages().iter().enumerate() {
        let text = page.text().map(|t| t.all()).unwrap_or_default();
        let mut annots = Vec::new();
        for a in page.annotations().iter() {
            let mut v = json!({ "type": format!("{:?}", a.annotation_type()) });
            if let Some(c) = a.contents() {
                v["contents"] = json!(c);
            }
            if let Ok(b) = a.bounds() {
                v["rect"] = json!([b.left().value.round(), b.bottom().value.round(), b.right().value.round(), b.top().value.round()]);
            }
            if let Some(f) = a.as_widget_annotation().and_then(|w| w.form_field()) {
                v["field"] = json!(f.name());
                v["field_type"] = json!(format!("{:?}", f.field_type()));
                if let Some(t) = f.as_text_field() {
                    v["value"] = json!(t.value());
                } else if let Some(c) = f.as_checkbox_field() {
                    v["checked"] = json!(c.is_checked().unwrap_or(false));
                } else if let Some(c) = f.as_combo_box_field() {
                    v["value"] = json!(c.value());
                }
            }
            annots.push(v);
        }
        let (mut texts, mut images, mut paths, mut forms, mut invisible_text) = (0, 0, 0, 0, 0);
        for o in page.objects().iter() {
            match o.object_type() {
                PdfPageObjectType::Text => {
                    texts += 1;
                    if o.as_text_object().is_some_and(|t| t.render_mode() == PdfPageTextRenderMode::Invisible) {
                        invisible_text += 1;
                    }
                }
                PdfPageObjectType::Image => images += 1,
                PdfPageObjectType::Path => paths += 1,
                PdfPageObjectType::XObjectForm => forms += 1,
                _ => {}
            }
        }
        pages.push(json!({
            "index": i + 1,
            "size_pt": [page.width().value.round(), page.height().value.round()],
            "rotation": format!("{:?}", page.rotation().unwrap_or(PdfPageRenderRotation::None)),
            "chars": text.chars().filter(|c| !c.is_whitespace()).count(),
            "text": text.split_whitespace().collect::<Vec<_>>().join(" "),
            "objects": { "text": texts, "invisible_text": invisible_text, "image": images, "path": paths, "form": forms },
            "annotations": annots,
        }));
    }
    let meta: Value = doc
        .metadata()
        .iter()
        .map(|t| (format!("{:?}", t.tag_type()), json!(t.value())))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let sigs: Vec<Value> = doc
        .signatures()
        .iter()
        .map(|s| json!({ "reason": s.reason(), "date": s.signing_date(), "bytes": s.bytes().len() }))
        .collect();
    let mut outline = 0;
    if let Some(root) = doc.bookmarks().root() {
        fn count(b: PdfBookmark, n: &mut usize) {
            *n += 1;
            for c in b.iter_direct_children() {
                count(c, n);
            }
        }
        let rest: Vec<PdfBookmark> = root.iter_siblings().collect();
        count(root, &mut outline);
        for b in rest {
            count(b, &mut outline);
        }
    }
    let attachments: Vec<String> = doc.attachments().iter().map(|a| a.name()).collect();
    // Structure, PDF/A and fonts from the file objects.
    let (mut tagged, mut unembedded, mut crop) = (false, Vec::<String>::new(), Vec::<Value>::new());
    if let Ok(lo) = lopdf::Document::load_mem(&bytes) {
        tagged = lo.catalog().is_ok_and(|c| c.has(b"StructTreeRoot"));
        for o in lo.objects.values() {
            let Ok(d) = o.as_dict() else { continue };
            if d.has_type(b"Font") && !d.get(b"Subtype").and_then(lopdf::Object::as_name).is_ok_and(|s| s == b"Type0" || s == b"Type3") {
                let embedded = match d.get(b"FontDescriptor") {
                    Ok(lopdf::Object::Reference(r)) => lo.get_dictionary(*r).is_ok_and(|fd| fd.has(b"FontFile") || fd.has(b"FontFile2") || fd.has(b"FontFile3")),
                    _ => false,
                };
                if !embedded {
                    unembedded.push(d.get(b"BaseFont").and_then(lopdf::Object::as_name).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default());
                }
            }
        }
        for (_, pid) in lo.get_pages() {
            let c = lo.get_dictionary(pid).ok().and_then(|p| p.get(b"CropBox").ok()).and_then(|v| v.as_array().ok()).map(|a| a.iter().filter_map(|n| n.as_float().ok().or_else(|| n.as_i64().ok().map(|i| i as f32))).map(|v| json!(v.round())).collect::<Vec<_>>());
            crop.push(c.map(Value::Array).unwrap_or(Value::Null));
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "file": path,
            "bytes": bytes.len(),
            "encrypted": encrypted_dict,
            "page_count": pages.len(),
            "metadata": meta,
            "signatures": sigs,
            "outline": outline,
            "attachments": attachments,
            "tagged": tagged,
            "pdfa": raw_has(b"pdfaid:part"),
            "unembedded_fonts": unembedded,
            "crop_boxes": crop,
            "pages": pages,
        }))
        .unwrap()
    );
}
