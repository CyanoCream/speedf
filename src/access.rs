//! Accessibility tab: Embed Fonts, Auto Tag, Role Map and Read Aloud.

use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};

use crate::pdfx::{load, save, text_string, XResult};

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

// ----------------------------------------------------------- Embed Fonts

/// The installed font file standing in for a standard-14 or named font.
fn font_file_for(base: &str) -> Option<std::path::PathBuf> {
    let name = base.split_once('+').map_or(base, |(p, r)| if p.len() == 6 { r } else { base });
    let substitute = match name {
        "Helvetica" => "ArialMT",
        "Helvetica-Bold" => "Arial-BoldMT",
        "Helvetica-Oblique" => "Arial-ItalicMT",
        "Helvetica-BoldOblique" => "Arial-BoldItalicMT",
        "Times-Roman" => "TimesNewRomanPSMT",
        "Times-Bold" => "TimesNewRomanPS-BoldMT",
        "Times-Italic" => "TimesNewRomanPS-ItalicMT",
        "Times-BoldItalic" => "TimesNewRomanPS-BoldItalicMT",
        "Courier" => "CourierNewPSMT",
        "Courier-Bold" => "CourierNewPS-BoldMT",
        "Courier-Oblique" => "CourierNewPS-ItalicMT",
        "Courier-BoldOblique" => "CourierNewPS-BoldItalicMT",
        "Symbol" => "SymbolMT",
        other => other,
    };
    crate::platform::system_font_for(substitute).or_else(|| crate::platform::system_font_for(name))
}

/// Windows-1252 code to Unicode, for WinAnsiEncoding widths.
fn win_ansi(code: u8) -> Option<char> {
    const HIGH: [u16; 32] = [
        0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0, 0x017D, 0, 0, 0x2018, 0x2019,
        0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
    ];
    match code {
        0x80..=0x9F => char::from_u32(HIGH[(code - 0x80) as usize] as u32).filter(|c| *c != '\0'),
        c => Some(c as char),
    }
}

/// What Embed Fonts did.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct EmbedReport {
    pub embedded: Vec<String>,
    /// Fonts that could not be embedded and why.
    pub skipped: Vec<(String, String)>,
}

/// Accessibility › Embed Fonts: every simple font (Type1/TrueType) without
/// an embedded font program gets the installed TrueType file, with widths
/// taken from it. Standard-14 fonts use their metric-compatible system
/// equivalents (Helvetica → Arial, Times → Times New Roman, Courier →
/// Courier New).
pub fn embed_fonts(bytes: &[u8]) -> XResult<(Vec<u8>, EmbedReport)> {
    let mut doc = load(bytes)?;
    let mut report = EmbedReport::default();
    let fonts: Vec<ObjectId> = doc
        .objects
        .iter()
        .filter(|(_, o)| o.as_dict().is_ok_and(|d| d.has_type(b"Font")))
        .map(|(id, _)| *id)
        .collect();
    let mut cache: std::collections::HashMap<std::path::PathBuf, ObjectId> = std::collections::HashMap::new();
    for id in fonts {
        let d = doc.get_dictionary(id).map_err(e)?.clone();
        let subtype = d.get(b"Subtype").and_then(Object::as_name).map(|n| n.to_vec()).unwrap_or_default();
        let base = d.get(b"BaseFont").and_then(Object::as_name).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
        if subtype != b"Type1" && subtype != b"TrueType" && subtype != b"MMType1" {
            continue;
        }
        let desc = match d.get(b"FontDescriptor") {
            Ok(Object::Reference(r)) => doc.get_dictionary(*r).ok().cloned(),
            _ => None,
        };
        if desc.as_ref().is_some_and(|fd| fd.has(b"FontFile") || fd.has(b"FontFile2") || fd.has(b"FontFile3")) {
            continue;
        }
        if base == "ZapfDingbats" {
            report.skipped.push((base, "no installed equivalent".into()));
            continue;
        }
        let encoding_ok = match d.get(b"Encoding") {
            Err(_) => true,
            Ok(Object::Name(n)) => n == b"WinAnsiEncoding" || n == b"StandardEncoding",
            _ => false,
        };
        if !encoding_ok {
            report.skipped.push((base, "custom encoding".into()));
            continue;
        }
        let Some(path) = font_file_for(&base) else {
            report.skipped.push((base, "font not installed".into()));
            continue;
        };
        let Ok(data) = std::fs::read(&path) else {
            report.skipped.push((base, "font file unreadable".into()));
            continue;
        };
        let Ok(face) = ttf_parser::Face::parse(&data, 0) else {
            report.skipped.push((base, "unsupported font file".into()));
            continue;
        };
        let upem = face.units_per_em() as f32;
        let scale = |v: f32| (v * 1000.0 / upem).round() as i64;
        let ps_name = face
            .names()
            .into_iter()
            .find(|n| n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
            .and_then(|n| n.to_string())
            .unwrap_or_else(|| base.clone());
        let widths: Vec<Object> = (32u8..=255)
            .map(|c| {
                let w = win_ansi(c).and_then(|ch| face.glyph_index(ch)).and_then(|g| face.glyph_hor_advance(g)).unwrap_or(0);
                Object::Integer(scale(w as f32))
            })
            .collect();
        let bb = face.global_bounding_box();
        let mut flags = 32i64;
        if face.is_monospaced() {
            flags |= 1;
        }
        if face.is_italic() {
            flags |= 64;
        }
        if ps_name.contains("Times") || ps_name.contains("Georgia") || ps_name.contains("Cambria") {
            flags |= 2;
        }
        let file = *cache.entry(path.clone()).or_insert_with(|| {
            let len = data.len() as i64;
            doc.add_object(Stream::new(dictionary! { "Length1" => len }, data.clone()))
        });
        let fd = doc.add_object(dictionary! {
            "Type" => "FontDescriptor", "FontName" => Object::Name(ps_name.clone().into_bytes()), "Flags" => flags,
            "FontBBox" => vec![scale(bb.x_min as f32).into(), scale(bb.y_min as f32).into(), scale(bb.x_max as f32).into(), scale(bb.y_max as f32).into()],
            "ItalicAngle" => Object::Real(face.italic_angle()), "Ascent" => scale(face.ascender() as f32), "Descent" => scale(face.descender() as f32),
            "CapHeight" => scale(face.capital_height().unwrap_or(face.ascender()) as f32), "StemV" => 80, "FontFile2" => file,
        });
        let f = doc.get_dictionary_mut(id).map_err(e)?;
        f.set("Subtype", "TrueType");
        f.set("BaseFont", Object::Name(ps_name.clone().into_bytes()));
        f.set("Encoding", "WinAnsiEncoding");
        f.set("FontDescriptor", fd);
        if !(subtype == b"TrueType" && f.has(b"Widths")) {
            f.set("FirstChar", 32);
            f.set("LastChar", 255);
            f.set("Widths", widths);
        }
        report.embedded.push(if base == ps_name { base } else { format!("{base} → {ps_name}") });
    }
    Ok((save(&mut doc)?, report))
}

/// Names of fonts that are not embedded.
#[cfg(test)]
pub fn unembedded_fonts(bytes: &[u8]) -> XResult<Vec<String>> {
    let doc = load(bytes)?;
    let mut out = Vec::new();
    for o in doc.objects.values() {
        let Ok(d) = o.as_dict() else { continue };
        if !d.has_type(b"Font") || d.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Type0" || s == b"Type3") {
            continue;
        }
        let embedded = match d.get(b"FontDescriptor") {
            Ok(Object::Reference(r)) => doc.get_dictionary(*r).is_ok_and(|fd| fd.has(b"FontFile") || fd.has(b"FontFile2") || fd.has(b"FontFile3")),
            _ => false,
        };
        if !embedded {
            let name = d.get(b"BaseFont").and_then(Object::as_name).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    Ok(out)
}

// ------------------------------------------------------------- Auto Tag

/// What Auto Tag created.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TagReport {
    pub paragraphs: usize,
    pub headings: usize,
    pub figures: usize,
}

fn operand_f32(o: &Object) -> f32 {
    crate::cos::number(o).unwrap_or(0.0)
}

/// Accessibility › Auto Tag: marks each text block (BT…ET) and image as
/// marked content and builds a structure tree of P / H1 / H2 / Figure
/// elements in reading (content) order, so screen readers and Reflow work.
/// Headings are text noticeably larger than the body text.
pub fn auto_tag(bytes: &[u8], lang: &str) -> XResult<(Vec<u8>, TagReport)> {
    let mut doc = load(bytes)?;
    let catalog = doc.trailer.get(b"Root").and_then(Object::as_reference).map_err(e)?;
    if doc.get_dictionary(catalog).map_err(e)?.has(b"StructTreeRoot") {
        return Err("The document is already tagged".into());
    }
    let pages: Vec<(u32, ObjectId)> = doc.get_pages().into_iter().collect();

    // First pass: decode pages and collect text sizes for the heading rule.
    let mut decoded: Vec<(ObjectId, Vec<Operation>)> = Vec::new();
    let mut sizes: Vec<f32> = Vec::new();
    for (_, pid) in &pages {
        let content = doc.get_page_content(*pid);
        let ops = Content::decode(&content).map_err(e)?.operations;
        let mut tm = 1.0f32;
        for op in &ops {
            match op.operator.as_str() {
                "Tm" if op.operands.len() == 6 => tm = operand_f32(&op.operands[3]).abs().max(operand_f32(&op.operands[0]).abs()),
                "Tf" if op.operands.len() == 2 => sizes.push(operand_f32(&op.operands[1]) * tm),
                _ => {}
            }
        }
        decoded.push((*pid, ops));
    }
    let body = {
        let mut s = sizes.clone();
        s.sort_by(f32::total_cmp);
        s.get(s.len() / 2).copied().unwrap_or(12.0).max(1.0)
    };

    let root = doc.new_object_id();
    let document = doc.new_object_id();
    let mut report = TagReport::default();
    let mut doc_kids: Vec<Object> = Vec::new();
    let mut parent_nums: Vec<Object> = Vec::new();
    for (pi, (pid, ops)) in decoded.into_iter().enumerate() {
        let xobjects = image_xobjects(&doc, pid);
        let mut out: Vec<Operation> = Vec::with_capacity(ops.len() + 16);
        let mut mcid = 0i64;
        let mut page_elems: Vec<Object> = Vec::new();
        let mut in_text = false;
        let mut block_size = 0.0f32;
        let mut tm = 1.0f32;
        let mut start = 0usize;
        let mut depth = 0i32;
        for op in ops {
            match op.operator.as_str() {
                // Existing marked content is kept as is.
                "BDC" | "BMC" => depth += 1,
                "EMC" => depth -= 1,
                _ => {}
            }
            match op.operator.as_str() {
                "BT" if depth == 0 => {
                    in_text = true;
                    block_size = 0.0;
                    start = out.len();
                    out.push(op);
                }
                "Tm" if op.operands.len() == 6 => {
                    tm = operand_f32(&op.operands[3]).abs().max(operand_f32(&op.operands[0]).abs());
                    out.push(op);
                }
                "Tf" if op.operands.len() == 2 => {
                    block_size = block_size.max(operand_f32(&op.operands[1]) * tm);
                    out.push(op);
                }
                "ET" if in_text => {
                    in_text = false;
                    out.push(op);
                    let tag: &[u8] = if block_size >= body * 1.5 {
                        b"H1"
                    } else if block_size >= body * 1.2 {
                        b"H2"
                    } else {
                        b"P"
                    };
                    if tag == b"P" {
                        report.paragraphs += 1;
                    } else {
                        report.headings += 1;
                    }
                    out.insert(start, Operation::new("BDC", vec![Object::Name(tag.to_vec()), Object::Dictionary(dictionary! { "MCID" => mcid })]));
                    out.push(Operation::new("EMC", vec![]));
                    let el = doc.add_object(dictionary! { "Type" => "StructElem", "S" => Object::Name(tag.to_vec()), "P" => document, "Pg" => pid, "K" => mcid });
                    page_elems.push(el.into());
                    doc_kids.push(el.into());
                    mcid += 1;
                }
                "Do" if depth == 0 && !in_text && op.operands.first().and_then(|o| o.as_name().ok()).is_some_and(|n| xobjects.contains(&n.to_vec())) => {
                    out.push(Operation::new("BDC", vec![Object::Name(b"Figure".to_vec()), Object::Dictionary(dictionary! { "MCID" => mcid })]));
                    out.push(op);
                    out.push(Operation::new("EMC", vec![]));
                    let el = doc.add_object(dictionary! {
                        "Type" => "StructElem", "S" => "Figure", "P" => document, "Pg" => pid, "K" => mcid, "Alt" => text_string("Image"),
                    });
                    page_elems.push(el.into());
                    doc_kids.push(el.into());
                    report.figures += 1;
                    mcid += 1;
                }
                _ => out.push(op),
            }
        }
        let encoded = Content { operations: out }.encode().map_err(e)?;
        let cs = doc.add_object(Stream::new(Dictionary::new(), encoded));
        let page = doc.get_dictionary_mut(pid).map_err(e)?;
        page.set("Contents", cs);
        page.set("StructParents", pi as i64);
        page.set("Tabs", "S");
        parent_nums.push(Object::Integer(pi as i64));
        parent_nums.push(Object::Array(page_elems));
    }
    let n_pages = pages.len() as i64;
    doc.objects.insert(document, Object::Dictionary(dictionary! { "Type" => "StructElem", "S" => "Document", "P" => root, "K" => doc_kids }));
    let parent_tree = doc.add_object(dictionary! { "Nums" => parent_nums });
    doc.objects.insert(
        root,
        Object::Dictionary(dictionary! {
            "Type" => "StructTreeRoot", "K" => vec![Object::Reference(document)], "ParentTree" => parent_tree, "ParentTreeNextKey" => n_pages,
        }),
    );
    let cat = doc.get_dictionary_mut(catalog).map_err(e)?;
    cat.set("StructTreeRoot", root);
    cat.set("MarkInfo", dictionary! { "Marked" => true });
    if !cat.has(b"Lang") {
        cat.set("Lang", text_string(lang));
    }
    cat.set("ViewerPreferences", dictionary! { "DisplayDocTitle" => true });
    doc.prune_objects();
    Ok((save(&mut doc)?, report))
}

/// Resource names of the page's image XObjects.
fn image_xobjects(doc: &Document, page: ObjectId) -> Vec<Vec<u8>> {
    let res = match crate::cos::inherited(doc, page, b"Resources") {
        Some(Object::Dictionary(d)) => d,
        _ => return Vec::new(),
    };
    let xo = match res.get(b"XObject") {
        Ok(Object::Dictionary(d)) => d.clone(),
        Ok(Object::Reference(r)) => doc.get_dictionary(*r).cloned().unwrap_or_default(),
        _ => return Vec::new(),
    };
    xo.iter()
        .filter(|(_, v)| match v {
            Object::Reference(r) => matches!(doc.get_object(*r), Ok(Object::Stream(s)) if s.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Image")),
            _ => false,
        })
        .map(|(k, _)| k.clone())
        .collect()
}

/// Whether the document has a structure tree.
#[cfg(test)]
pub fn is_tagged(bytes: &[u8]) -> bool {
    load(bytes).ok().and_then(|d| d.catalog().ok().map(|c| c.has(b"StructTreeRoot"))).unwrap_or(false)
}

// -------------------------------------------------------------- Role Map

fn struct_root(doc: &Document) -> XResult<ObjectId> {
    let cat = doc.catalog().map_err(e)?;
    cat.get(b"StructTreeRoot").and_then(Object::as_reference).map_err(|_| "The document has no tags; run Auto Tag first".to_string())
}

/// Accessibility › Role Map: custom tag → standard tag.
pub fn role_map(bytes: &[u8]) -> XResult<Vec<(String, String)>> {
    let doc = load(bytes)?;
    let root = struct_root(&doc)?;
    let map = match doc.get_dictionary(root).map_err(e)?.get(b"RoleMap") {
        Ok(Object::Dictionary(d)) => d.clone(),
        Ok(Object::Reference(r)) => doc.get_dictionary(*r).map_err(e)?.clone(),
        _ => Dictionary::new(),
    };
    Ok(map
        .iter()
        .map(|(k, v)| (String::from_utf8_lossy(k).into_owned(), v.as_name().map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default()))
        .collect())
}

pub fn set_role_map(bytes: &[u8], entries: &[(String, String)]) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let root = struct_root(&doc)?;
    let mut map = Dictionary::new();
    for (k, v) in entries {
        let (k, v) = (k.trim(), v.trim());
        if !k.is_empty() && !v.is_empty() {
            map.set(k.as_bytes().to_vec(), Object::Name(v.as_bytes().to_vec()));
        }
    }
    doc.get_dictionary_mut(root).map_err(e)?.set("RoleMap", map);
    save(&mut doc)
}

// ------------------------------------------------------------ Create Tag

type Matrix = [f32; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `m` then `n` (PDF row-vector convention).
fn mul(m: &Matrix, n: &Matrix) -> Matrix {
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

fn apply(m: &Matrix, x: f32, y: f32) -> (f32, f32) {
    (x * m[0] + y * m[2] + m[4], x * m[1] + y * m[3] + m[5])
}

fn matrix(ops: &[Object]) -> Option<Matrix> {
    (ops.len() == 6).then(|| std::array::from_fn(|i| operand_f32(&ops[i])))
}

/// A taggable piece of page content: a text block, an image/form, or
/// content already marked with an MCID.
struct Piece {
    start: usize,
    end: usize,
    anchor: Option<(f32, f32)>,
    mcid: Option<i64>,
}

/// Splits page content into pieces, each with the point where it starts.
fn pieces(ops: &[Operation]) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    let mut open: Option<Piece> = None;
    let (mut ctm, mut stack) = (IDENTITY, Vec::<Matrix>::new());
    let (mut tm, mut tlm, mut leading) = (IDENTITY, IDENTITY, 0.0f32);
    let mut depth = 0i32;
    for (i, op) in ops.iter().enumerate() {
        let args = &op.operands;
        let mut anchor = None;
        match op.operator.as_str() {
            "q" => stack.push(ctm),
            "Q" => ctm = stack.pop().unwrap_or(IDENTITY),
            "cm" => {
                if let Some(m) = matrix(args) {
                    ctm = mul(&m, &ctm);
                }
            }
            "BT" => {
                tm = IDENTITY;
                tlm = IDENTITY;
                if depth == 0 && open.is_none() {
                    open = Some(Piece { start: i, end: i, anchor: None, mcid: None });
                }
            }
            "ET" => {
                if depth == 0 {
                    if let Some(mut p) = open.take() {
                        p.end = i;
                        out.push(p);
                    }
                }
            }
            "Tm" => {
                if let Some(m) = matrix(args) {
                    tm = m;
                    tlm = m;
                }
            }
            "Td" | "TD" if args.len() == 2 => {
                let (tx, ty) = (operand_f32(&args[0]), operand_f32(&args[1]));
                if op.operator == "TD" {
                    leading = -ty;
                }
                tlm = mul(&[1.0, 0.0, 0.0, 1.0, tx, ty], &tlm);
                tm = tlm;
            }
            "TL" if args.len() == 1 => leading = operand_f32(&args[0]),
            "T*" => {
                tlm = mul(&[1.0, 0.0, 0.0, 1.0, 0.0, -leading], &tlm);
                tm = tlm;
            }
            "Tj" | "TJ" | "'" | "\"" => {
                if op.operator == "'" || op.operator == "\"" {
                    tlm = mul(&[1.0, 0.0, 0.0, 1.0, 0.0, -leading], &tlm);
                    tm = tlm;
                }
                anchor = Some(apply(&ctm, tm[4], tm[5]));
            }
            "Do" => {
                anchor = Some(apply(&ctm, 0.5, 0.5));
                if depth == 0 && open.is_none() {
                    out.push(Piece { start: i, end: i, anchor, mcid: None });
                    continue;
                }
            }
            "BDC" | "BMC" => {
                let mcid = args.get(1).and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"MCID").ok()).and_then(|o| o.as_i64().ok());
                if depth == 0 && open.is_none() && mcid.is_some() {
                    open = Some(Piece { start: i, end: i, anchor: None, mcid });
                }
                depth += 1;
            }
            "EMC" => {
                depth -= 1;
                if depth == 0 && open.as_ref().is_some_and(|p| p.mcid.is_some()) {
                    let mut p = open.take().unwrap();
                    p.end = i;
                    out.push(p);
                }
            }
            _ => {}
        }
        if let (Some(a), Some(p)) = (anchor, open.as_mut()) {
            p.anchor.get_or_insert(a);
        }
    }
    out
}

/// Number-tree entries (flattened).
fn nums(doc: &Document, node: &Object, out: &mut Vec<(i64, Object)>) {
    let Ok(d) = (match node {
        Object::Reference(r) => doc.get_dictionary(*r),
        Object::Dictionary(d) => Ok(d),
        _ => return,
    }) else {
        return;
    };
    if let Ok(a) = d.get(b"Nums").and_then(Object::as_array) {
        for pair in a.chunks(2) {
            if let [Object::Integer(k), v] = pair {
                out.push((*k, v.clone()));
            }
        }
    }
    if let Ok(kids) = d.get(b"Kids").and_then(Object::as_array) {
        for k in kids {
            nums(doc, k, out);
        }
    }
}

/// The structure tree root and the element new tags go under (the
/// Document element, created when the file has no tags yet).
fn ensure_struct_tree(doc: &mut Document, lang: &str) -> XResult<(ObjectId, ObjectId)> {
    let catalog = doc.trailer.get(b"Root").and_then(Object::as_reference).map_err(e)?;
    if let Ok(root) = struct_root(doc) {
        let first = match doc.get_dictionary(root).map_err(e)?.get(b"K") {
            Ok(Object::Array(a)) => a.first().and_then(|o| o.as_reference().ok()),
            Ok(Object::Reference(r)) => Some(*r),
            _ => None,
        };
        let is_document = first.and_then(|r| doc.get_dictionary(r).ok()).and_then(|d| d.get(b"S").ok()).and_then(|s| s.as_name().ok()).is_some_and(|s| s == b"Document");
        return Ok((root, if is_document { first.unwrap() } else { root }));
    }
    let root = doc.new_object_id();
    let document = doc.add_object(dictionary! { "Type" => "StructElem", "S" => "Document", "P" => root, "K" => Vec::<Object>::new() });
    let parent_tree = doc.add_object(dictionary! { "Nums" => Vec::<Object>::new() });
    doc.objects.insert(
        root,
        Object::Dictionary(dictionary! { "Type" => "StructTreeRoot", "K" => vec![Object::Reference(document)], "ParentTree" => parent_tree, "ParentTreeNextKey" => 0 }),
    );
    let cat = doc.get_dictionary_mut(catalog).map_err(e)?;
    cat.set("StructTreeRoot", root);
    cat.set("MarkInfo", dictionary! { "Marked" => true });
    if !cat.has(b"Lang") {
        cat.set("Lang", text_string(lang));
    }
    Ok((root, document))
}

/// Accessibility › Create Tag: tags the content that starts inside `rect`
/// (PDF space, [x0, y0, x1, y1]) on page `page` as `tag` (with `alt` text
/// for figures). Content that is already tagged, for example by Auto Tag,
/// gets the new tag; untagged text blocks and images are marked and
/// collected in one new element. Returns how many pieces were tagged.
pub fn tag_area(bytes: &[u8], page: usize, rect: [f32; 4], tag: &str, alt: &str) -> XResult<(Vec<u8>, usize)> {
    let mut doc = load(bytes)?;
    let pid = crate::pdfx::page_id(&doc, page)?;
    let (root, parent) = ensure_struct_tree(&mut doc, "en-US")?;
    let ops = Content::decode(&doc.get_page_content(pid)).map_err(e)?.operations;
    let inside = |(x, y): (f32, f32)| x >= rect[0] && x <= rect[2] && y >= rect[1] && y <= rect[3];
    let all = pieces(&ops);
    let chosen: Vec<&Piece> = all.iter().filter(|p| p.anchor.is_some_and(inside)).collect();
    if chosen.is_empty() {
        return Err("No text or image starts inside the selected area".into());
    }

    // The page's entry in the parent tree (MCID → element), flattened.
    let pt_obj = doc.get_dictionary(root).map_err(e)?.get(b"ParentTree").cloned().unwrap_or(Object::Null);
    let mut entries = Vec::new();
    nums(&doc, &pt_obj, &mut entries);
    let key = match doc.get_dictionary(pid).map_err(e)?.get(b"StructParents").and_then(Object::as_i64) {
        Ok(k) => k,
        Err(_) => {
            let next = doc.get_dictionary(root).map_err(e)?.get(b"ParentTreeNextKey").and_then(Object::as_i64).unwrap_or(0);
            let k = entries.iter().map(|(k, _)| k + 1).max().unwrap_or(0).max(next);
            doc.get_dictionary_mut(pid).map_err(e)?.set("StructParents", k);
            doc.get_dictionary_mut(root).map_err(e)?.set("ParentTreeNextKey", k + 1);
            k
        }
    };
    let mut page_arr: Vec<Object> = match entries.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone()) {
        Some(Object::Reference(r)) => doc.get_object(r).ok().and_then(|o| o.as_array().ok().cloned()).unwrap_or_default(),
        Some(Object::Array(a)) => a,
        _ => Vec::new(),
    };

    // Already tagged pieces: change their element's type.
    let mut count = 0;
    for p in chosen.iter().filter(|p| p.mcid.is_some()) {
        let mcid = p.mcid.unwrap() as usize;
        if let Some(Object::Reference(el)) = page_arr.get(mcid) {
            if let Ok(d) = doc.get_dictionary_mut(*el) {
                d.set("S", Object::Name(tag.as_bytes().to_vec()));
                if !alt.is_empty() {
                    d.set("Alt", text_string(alt));
                }
                count += 1;
            }
        }
    }

    // Untagged pieces: wrap each in marked content, all in one new element.
    let fresh: Vec<&&Piece> = chosen.iter().filter(|p| p.mcid.is_none()).collect();
    if !fresh.is_empty() {
        let mut next = all.iter().filter_map(|p| p.mcid).max().map_or(0, |m| m + 1).max(page_arr.len() as i64);
        let el = doc.new_object_id();
        let mut kids: Vec<Object> = Vec::new();
        let mut out: Vec<Operation> = Vec::with_capacity(ops.len() + 2 * fresh.len());
        let mut fi = fresh.iter().peekable();
        for (i, op) in ops.into_iter().enumerate() {
            let cur = fi.peek().copied();
            if cur.is_some_and(|p| p.start == i) {
                out.push(Operation::new("BDC", vec![Object::Name(tag.as_bytes().to_vec()), Object::Dictionary(dictionary! { "MCID" => next })]));
                if page_arr.len() <= next as usize {
                    page_arr.resize(next as usize + 1, Object::Null);
                }
                page_arr[next as usize] = Object::Reference(el);
                kids.push(Object::Integer(next));
                next += 1;
            }
            out.push(op);
            if cur.is_some_and(|p| p.end == i) {
                out.push(Operation::new("EMC", vec![]));
                fi.next();
            }
        }
        count += kids.len();
        let mut d = dictionary! { "Type" => "StructElem", "S" => Object::Name(tag.as_bytes().to_vec()), "P" => parent, "Pg" => pid, "K" => if kids.len() == 1 { kids[0].clone() } else { Object::Array(kids) } };
        if !alt.is_empty() {
            d.set("Alt", text_string(alt));
        }
        doc.objects.insert(el, Object::Dictionary(d));
        let pd = doc.get_dictionary_mut(parent).map_err(e)?;
        let mut k = match pd.get(b"K") {
            Ok(Object::Array(a)) => a.clone(),
            Ok(o @ Object::Reference(_)) => vec![o.clone()],
            _ => Vec::new(),
        };
        k.push(Object::Reference(el));
        pd.set("K", k);
        let encoded = Content { operations: out }.encode().map_err(e)?;
        let cs = doc.add_object(Stream::new(Dictionary::new(), encoded));
        let page_dict = doc.get_dictionary_mut(pid).map_err(e)?;
        page_dict.set("Contents", cs);
        page_dict.set("Tabs", "S");
    }

    // Write the parent tree back flat, with this page's array.
    entries.retain(|(k, _)| *k != key);
    entries.push((key, Object::Array(page_arr)));
    entries.sort_by_key(|(k, _)| *k);
    let flat: Vec<Object> = entries.into_iter().flat_map(|(k, v)| [Object::Integer(k), v]).collect();
    let pt = doc.add_object(dictionary! { "Nums" => flat });
    doc.get_dictionary_mut(root).map_err(e)?.set("ParentTree", pt);
    doc.prune_objects();
    Ok((save(&mut doc)?, count))
}

/// Standard structure types for the Role Map editor.
pub const STANDARD_TAGS: &[&str] = &[
    "Document", "Part", "Art", "Sect", "Div", "BlockQuote", "Caption", "TOC", "TOCI", "Index", "P", "H", "H1", "H2", "H3", "H4", "H5", "H6", "L", "LI", "Lbl",
    "LBody", "Table", "TR", "TH", "TD", "THead", "TBody", "TFoot", "Span", "Quote", "Note", "Reference", "Code", "Link", "Annot", "Figure", "Formula", "Form",
];

// ------------------------------------------------------------ Read Aloud

/// Accessibility › Read Aloud: speaks text with the system voice.
#[derive(Default)]
pub struct Speaker {
    child: Option<std::process::Child>,
}

impl Speaker {
    pub fn speak(&mut self, text: &str) -> Result<(), String> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        self.stop();
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("powershell");
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.Speak([Console]::In.ReadToEnd())",
            ]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            c
        } else if cfg!(target_os = "macos") {
            let mut c = Command::new("say");
            c.args(["-f", "-"]);
            c
        } else {
            let mut c = Command::new("espeak");
            c.arg("--stdin");
            c
        };
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|err| format!("Cannot start the speech engine: {err}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).map_err(e)?;
        }
        self.child = Some(child);
        Ok(())
    }

    pub fn speaking(&mut self) -> bool {
        match self.child.as_mut().map(|c| c.try_wait()) {
            Some(Ok(None)) => true,
            _ => {
                self.child = None;
                false
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_pdf() -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages = doc.new_object_id();
        let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
        let content = b"BT /F1 24 Tf 72 760 Td (Title) Tj ET BT /F1 11 Tf 72 720 Td (Body one) Tj ET BT /F1 11 Tf 72 700 Td (Body two) Tj ET".to_vec();
        let cs = doc.add_object(Stream::new(dictionary! {}, content));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()], "Contents" => cs,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        });
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        save(&mut doc).unwrap()
    }

    #[test]
    fn tags_text_blocks() {
        let (b, r) = auto_tag(&text_pdf(), "en-US").unwrap();
        assert_eq!(r, TagReport { paragraphs: 2, headings: 1, figures: 0 });
        assert!(is_tagged(&b));
        assert!(auto_tag(&b, "en-US").is_err());
        let doc = load(&b).unwrap();
        let pid = *doc.get_pages().get(&1).unwrap();
        let content = String::from_utf8_lossy(&doc.get_page_content(pid)).into_owned();
        assert!(content.contains("/H1") && content.contains("MCID 2"), "{content}");
        let b = set_role_map(&b, &[("Heading".into(), "H1".into())]).unwrap();
        assert_eq!(role_map(&b).unwrap(), vec![("Heading".to_string(), "H1".to_string())]);
    }

    #[test]
    fn tags_an_area_and_retags() {
        // Untagged: the two body lines become one P element.
        let (b, n) = tag_area(&text_pdf(), 0, [60.0, 690.0, 300.0, 730.0], "P", "").unwrap();
        assert_eq!(n, 2);
        assert!(is_tagged(&b));
        let doc = load(&b).unwrap();
        let pid = *doc.get_pages().get(&1).unwrap();
        let content = String::from_utf8_lossy(&doc.get_page_content(pid)).into_owned();
        assert!(content.contains("/P <</MCID 0>>") && content.contains("/P <</MCID 1>>"), "{content}");
        // The title next, then re-tag it as H1 after Auto Tag made it H1 already.
        let (b, n) = tag_area(&b, 0, [60.0, 750.0, 300.0, 790.0], "H1", "").unwrap();
        assert_eq!(n, 1);
        let (b2, _) = auto_tag(&text_pdf(), "en-US").unwrap();
        let (b2, n) = tag_area(&b2, 0, [60.0, 750.0, 300.0, 790.0], "H2", "").unwrap();
        assert_eq!(n, 1);
        let doc = load(&b2).unwrap();
        let h2 = doc.objects.values().filter_map(|o| o.as_dict().ok()).filter(|d| d.get(b"S").and_then(Object::as_name).is_ok_and(|s| s == b"H2")).count();
        assert_eq!(h2, 1);
        assert!(tag_area(&b, 0, [0.0, 0.0, 10.0, 10.0], "P", "").is_err());
    }

    #[test]
    fn embeds_standard_fonts() {
        if font_file_for("Helvetica").is_none() {
            return; // no Arial on this machine
        }
        assert_eq!(unembedded_fonts(&text_pdf()).unwrap(), vec!["Helvetica".to_string()]);
        let (b, r) = embed_fonts(&text_pdf()).unwrap();
        assert_eq!(r.embedded.len(), 1, "{r:?}");
        assert!(unembedded_fonts(&b).unwrap().is_empty());
    }
}
