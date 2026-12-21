//! Whole-file edits with lopdf for Nitro features PDFium has no API for:
//! stamps, call-outs, links, measurements, file attachment comments, crop,
//! bookmarks, PDF portfolios and PDF/A identification. Every annotation gets
//! its own appearance stream so any viewer shows it as Speedf does.
//!
//! All coordinates are PDF user space of the page (points, origin bottom left).

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream, StringFormat};

use crate::cos::pdf_literal;

pub type XResult<T> = Result<T, String>;

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

pub(crate) fn load(bytes: &[u8]) -> XResult<Document> {
    Document::load_mem(bytes).map_err(|err| format!("Cannot parse PDF: {err}"))
}

pub(crate) fn save(doc: &mut Document) -> XResult<Vec<u8>> {
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(e)?;
    Ok(out)
}

/// 0-based page index to its object id.
pub(crate) fn page_id(doc: &Document, page: usize) -> XResult<ObjectId> {
    doc.get_pages().get(&(page as u32 + 1)).copied().ok_or_else(|| format!("Page {} does not exist", page + 1))
}

/// A PDF text string: plain literal for ASCII, UTF-16BE with BOM otherwise.
pub(crate) fn text_string(s: &str) -> Object {
    if s.is_ascii() {
        Object::String(s.as_bytes().to_vec(), StringFormat::Literal)
    } else {
        let mut b = vec![0xFE, 0xFF];
        for u in s.encode_utf16() {
            b.extend_from_slice(&u.to_be_bytes());
        }
        Object::String(b, StringFormat::Hexadecimal)
    }
}

pub(crate) fn rect_obj(r: [f32; 4]) -> Object {
    Object::Array(r.iter().map(|&v| Object::Real(v)).collect())
}

fn now_pdf_date() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("D:{y:04}{m:02}{d:02}{:02}{:02}{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Appends an annotation to the page's /Annots.
pub(crate) fn push_annot(doc: &mut Document, page: ObjectId, annot: ObjectId) -> XResult<()> {
    let annots = doc.get_dictionary(page).map_err(e)?.get(b"Annots").ok().cloned();
    match annots {
        Some(Object::Reference(r)) => {
            if let Ok(Object::Array(a)) = doc.get_object_mut(r) {
                a.push(Object::Reference(annot));
            }
        }
        Some(Object::Array(mut a)) => {
            a.push(Object::Reference(annot));
            doc.get_dictionary_mut(page).map_err(e)?.set("Annots", a);
        }
        _ => doc.get_dictionary_mut(page).map_err(e)?.set("Annots", vec![Object::Reference(annot)]),
    }
    Ok(())
}

/// The annotation references of a page.
pub(crate) fn page_annots(doc: &Document, page: ObjectId) -> Vec<ObjectId> {
    let annots = doc.get_dictionary(page).ok().and_then(|d| d.get(b"Annots").ok().cloned());
    let arr = match annots {
        Some(Object::Reference(r)) => doc.get_object(r).ok().and_then(|o| o.as_array().ok().cloned()),
        Some(Object::Array(a)) => Some(a),
        _ => None,
    };
    arr.unwrap_or_default().iter().filter_map(|o| o.as_reference().ok()).collect()
}

/// A form XObject usable as an annotation's normal appearance. `bbox` is in
/// page space and the content draws in page space too (identity matrix).
pub(crate) fn appearance(doc: &mut Document, bbox: [f32; 4], content: String, bold: bool) -> ObjectId {
    let font = dictionary! {
        "Type" => "Font", "Subtype" => "Type1",
        "BaseFont" => if bold { "Helvetica-Bold" } else { "Helvetica" },
        "Encoding" => "WinAnsiEncoding",
    };
    let stream = Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form", "BBox" => rect_obj(bbox),
            "Resources" => dictionary! { "Font" => dictionary! { "Helv" => font } },
        },
        content.into_bytes(),
    );
    doc.add_object(stream)
}

/// Rough Helvetica advance width; enough to centre and wrap labels.
pub(crate) fn text_width(s: &str, size: f32, bold: bool) -> f32 {
    let per: f32 = s
        .chars()
        .map(|c| match c {
            'i' | 'j' | 'l' | '.' | ',' | ':' | ';' | '!' | '|' | '\'' => 0.28,
            'f' | 't' | 'r' | 'I' | ' ' | '(' | ')' | '-' => 0.36,
            'm' | 'w' | 'M' | 'W' => 0.85,
            c if c.is_uppercase() => 0.68,
            c if c.is_ascii_digit() => 0.56,
            _ => 0.53,
        })
        .sum();
    per * size * if bold { 1.07 } else { 1.0 }
}

/// Greedy word wrap to `width` points.
pub(crate) fn wrap(text: &str, size: f32, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if text_width(&candidate, size, false) > width && !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            } else {
                line = candidate;
            }
        }
        lines.push(line);
    }
    lines
}

fn rgb(c: [f32; 3]) -> String {
    format!("{} {} {}", c[0], c[1], c[2])
}

fn markup_base(subtype: &str, page: ObjectId, rect: [f32; 4], contents: &str, author: &str, color: [f32; 3]) -> Dictionary {
    dictionary! {
        "Type" => "Annot", "Subtype" => subtype, "Rect" => rect_obj(rect), "P" => page, "F" => 4,
        "Contents" => text_string(contents), "T" => text_string(author), "M" => Object::string_literal(now_pdf_date()),
        "CreationDate" => Object::string_literal(now_pdf_date()),
        "C" => Object::Array(color.iter().map(|&v| Object::Real(v)).collect()),
    }
}

// ---------------------------------------------------------------- stamps

/// Review › Stamp: a rubber stamp with a double border and a bold label,
/// like Nitro's standard business stamps.
pub fn add_stamp(bytes: &[u8], page: usize, rect: [f32; 4], label: &str, color: [f32; 3], author: &str) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let pid = page_id(&doc, page)?;
    let [x0, y0, x1, y1] = rect;
    let (w, h) = (x1 - x0, y1 - y0);
    let mut size = (h * 0.5).min(36.0);
    let tw = text_width(label, size, true);
    if tw > w * 0.8 {
        size *= w * 0.8 / tw;
    }
    let tw = text_width(label, size, true);
    let c = rgb(color);
    let content = format!(
        "q {c} RG 2.5 w {} {} {} {} re S 1 w {} {} {} {} re S BT /Helv {size} Tf {c} rg {} {} Td ({}) Tj ET Q",
        x0 + 1.5, y0 + 1.5, w - 3.0, h - 3.0,
        x0 + 5.0, y0 + 5.0, w - 10.0, h - 10.0,
        x0 + (w - tw) / 2.0, y0 + (h - size * 0.7) / 2.0, pdf_literal(label),
    );
    let ap = appearance(&mut doc, rect, content, true);
    let mut d = markup_base("Stamp", pid, rect, label, author, color);
    let name: String = label.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    d.set("Name", Object::Name(if name.is_empty() { b"Draft".to_vec() } else { name.into_bytes() }));
    d.set("Subj", text_string("Stamp"));
    d.set("AP", dictionary! { "N" => ap });
    let id = doc.add_object(d);
    push_annot(&mut doc, pid, id)?;
    save(&mut doc)
}

// -------------------------------------------------------------- call-outs

/// Review › Call Out: a text box with a leader line ending in an arrow at
/// `anchor` (FreeText with /IT /FreeTextCallout).
pub fn add_callout(bytes: &[u8], page: usize, anchor: (f32, f32), boxr: [f32; 4], text: &str, author: &str) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let pid = page_id(&doc, page)?;
    let [bx0, by0, bx1, by1] = boxr;
    // Leader ends at the box edge nearest the anchor.
    let ex = anchor.0.clamp(bx0, bx1);
    let ey = anchor.1.clamp(by0, by1);
    let (ex, ey) = if (ex - anchor.0).abs() >= (ey - anchor.1).abs() {
        (if anchor.0 < bx0 { bx0 } else { bx1 }, (by0 + by1) / 2.0)
    } else {
        ((bx0 + bx1) / 2.0, if anchor.1 < by0 { by0 } else { by1 })
    };
    let (ax, ay) = anchor;
    let outer = [bx0.min(ax) - 6.0, by0.min(ay) - 6.0, bx1.max(ax) + 6.0, by1.max(ay) + 6.0];
    let size = 11.0;
    let lines = wrap(text, size, (bx1 - bx0 - 8.0).max(20.0));
    let mut content = format!(
        "q 1 g {bx0} {by0} {} {} re f 0 G 1 w {bx0} {by0} {} {} re S {ax} {ay} m {ex} {ey} l S ",
        bx1 - bx0, by1 - by0, bx1 - bx0, by1 - by0
    );
    // Arrow head at the anchor.
    let ang = (ey - ay).atan2(ex - ax);
    let (l, s) = (7.0f32, 0.45f32);
    content += &format!(
        "0 g {ax} {ay} m {} {} l {} {} l f ",
        ax + l * (ang + s).cos(), ay + l * (ang + s).sin(), ax + l * (ang - s).cos(), ay + l * (ang - s).sin()
    );
    content += &format!("BT /Helv {size} Tf 0 g {} TL {} {} Td ", size * 1.2, bx0 + 4.0, by1 - 4.0 - size);
    for line in &lines {
        content += &format!("({}) Tj T* ", pdf_literal(line));
    }
    content += "ET Q";
    let ap = appearance(&mut doc, outer, content, false);
    let mut d = markup_base("FreeText", pid, outer, text, author, [0.0, 0.0, 0.0]);
    d.set("IT", Object::Name(b"FreeTextCallout".to_vec()));
    d.set("CL", Object::Array([ax, ay, ex, ey].iter().map(|&v| Object::Real(v)).collect()));
    d.set("LE", Object::Name(b"OpenArrow".to_vec()));
    d.set("RD", rect_obj([bx0 - outer[0], by0 - outer[1], outer[2] - bx1, outer[3] - by1]));
    d.set("DA", Object::string_literal(format!("/Helv {size} Tf 0 g")));
    d.set("AP", dictionary! { "N" => ap });
    let id = doc.add_object(d);
    push_annot(&mut doc, pid, id)?;
    save(&mut doc)
}

// ------------------------------------------------------ pagination marks

/// Watermarks, headers/footers and Bates numbers are written as Acrobat
/// "pagination artifacts" (`/Artifact <</Type /Pagination /Subtype …>> BDC`),
/// the convention Nitro and Acrobat use, so they can be found and removed
/// again and screen readers skip them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pagination {
    Watermark,
    Header,
    Footer,
    Bates,
}

impl Pagination {
    fn subtype(self) -> &'static [u8] {
        match self {
            Pagination::Watermark => b"Watermark",
            Pagination::Header => b"Header",
            Pagination::Footer => b"Footer",
            Pagination::Bates => b"BatesN",
        }
    }
}

/// One line of pagination text, in page space.
#[derive(Clone, Debug, PartialEq)]
pub struct PageMark {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    /// Counter-clockwise, degrees.
    pub angle: f32,
    pub rgb: [f32; 3],
    pub opacity: f32,
    pub bold: bool,
}

fn resolved_dict(doc: &Document, o: Option<Object>) -> Dictionary {
    match o {
        Some(Object::Dictionary(d)) => d,
        Some(Object::Reference(r)) => doc.get_dictionary(r).cloned().unwrap_or_default(),
        _ => Dictionary::new(),
    }
}

/// Adds pagination text to every page; `marks(page, box)` gives the lines
/// for a page from its visible box [x0, y0, x1, y1].
pub fn add_pagination(bytes: &[u8], kind: Pagination, marks: impl Fn(usize, [f32; 4]) -> Vec<PageMark>) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
    let bold = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica-Bold", "Encoding" => "WinAnsiEncoding" });
    let pages: Vec<(u32, ObjectId)> = doc.get_pages().into_iter().collect();
    for (num, pid) in pages {
        let page_index = num as usize - 1;
        let bx = page_box(&doc, pid, b"CropBox").or_else(|| page_box(&doc, pid, b"MediaBox")).unwrap_or([0.0, 0.0, 612.0, 792.0]);
        let lines = marks(page_index, bx);
        if lines.is_empty() {
            continue;
        }
        // Resources: the page's own (resolving inheritance) plus our font and opacity states.
        let mut res = resolved_dict(&doc, crate::cos::inherited(&doc, pid, b"Resources"));
        let mut fonts = resolved_dict(&doc, res.get(b"Font").ok().cloned());
        fonts.set("FrHelv", font);
        fonts.set("FrHelvB", bold);
        res.set("Font", fonts);
        let mut gs = resolved_dict(&doc, res.get(b"ExtGState").ok().cloned());
        let mut content = format!("/Artifact <</Type /Pagination /Subtype /{}>> BDC q ", String::from_utf8_lossy(kind.subtype()));
        for (i, m) in lines.iter().enumerate() {
            let gname = format!("FrGS{i}");
            gs.set(gname.as_bytes().to_vec(), dictionary! { "Type" => "ExtGState", "ca" => Object::Real(m.opacity), "CA" => Object::Real(m.opacity) });
            let (s, c) = m.angle.to_radians().sin_cos();
            content += &format!(
                "/{gname} gs {} rg BT /{} {} Tf {c} {s} {} {c} {} {} Tm ({}) Tj ET ",
                rgb(m.rgb),
                if m.bold { "FrHelvB" } else { "FrHelv" },
                m.size,
                -s,
                m.x,
                m.y,
                pdf_literal(&m.text)
            );
        }
        content += "Q EMC";
        res.set("ExtGState", gs);
        // Isolate the existing content's graphics state from ours.
        let open = doc.add_object(Stream::new(Dictionary::new(), b"q".to_vec()));
        let close = doc.add_object(Stream::new(Dictionary::new(), b"Q".to_vec()));
        let ours = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        // /Contents is a stream, an array of streams, or a reference to either.
        let old: Vec<Object> = match doc.get_dictionary(pid).map_err(e)?.get(b"Contents") {
            Ok(Object::Array(a)) => a.clone(),
            Ok(Object::Reference(r)) => match doc.get_object(*r) {
                Ok(Object::Array(a)) => a.clone(),
                _ => vec![Object::Reference(*r)],
            },
            _ => Vec::new(),
        };
        let mut contents = vec![Object::Reference(open)];
        contents.extend(old);
        contents.push(Object::Reference(close));
        contents.push(Object::Reference(ours));
        let page = doc.get_dictionary_mut(pid).map_err(e)?;
        page.set("Contents", contents);
        page.set("Resources", res);
    }
    save(&mut doc)
}

/// Page Layout › Watermark/Header & Footer/Bates Number › Remove: deletes
/// the pagination artifacts of these kinds (from Speedf, Nitro or Acrobat).
/// Returns the number of pages changed.
pub fn remove_pagination(bytes: &[u8], kinds: &[Pagination]) -> XResult<(Vec<u8>, usize)> {
    use lopdf::content::Content;
    let mut doc = load(bytes)?;
    let wanted: Vec<&[u8]> = kinds.iter().map(|k| k.subtype()).collect();
    let mut changed = 0;
    let pages: Vec<ObjectId> = doc.get_pages().values().copied().collect();
    for pid in pages {
        let raw = doc.get_page_content(pid);
        let Ok(content) = Content::decode(&raw) else { continue };
        let mut out = Vec::with_capacity(content.operations.len());
        // Depth of marked content inside a removed artifact (0: keeping).
        let mut skip = 0usize;
        let mut removed = false;
        for op in content.operations {
            let is_target = op.operator == "BDC"
                && op.operands.first().and_then(|o| o.as_name().ok()) == Some(b"Artifact".as_slice())
                && op.operands.get(1).is_some_and(|p| {
                    let d = match p {
                        Object::Dictionary(d) => Some(d.clone()),
                        Object::Name(n) => {
                            // Properties by name from the page resources.
                            let res = resolved_dict(&doc, crate::cos::inherited(&doc, pid, b"Resources"));
                            let props = resolved_dict(&doc, res.get(b"Properties").ok().cloned());
                            props.get(n).ok().map(|o| resolved_dict(&doc, Some(o.clone())))
                        }
                        _ => None,
                    };
                    d.and_then(|d| d.get(b"Subtype").ok().and_then(|s| s.as_name().ok()).map(|s| s.to_vec())).is_some_and(|s| wanted.contains(&s.as_slice()))
                });
            if skip > 0 {
                match op.operator.as_str() {
                    "BDC" | "BMC" => skip += 1,
                    "EMC" => skip -= 1,
                    _ => {}
                }
                continue;
            }
            if is_target {
                skip = 1;
                removed = true;
                continue;
            }
            out.push(op);
        }
        if removed {
            let bytes = Content { operations: out }.encode().map_err(e)?;
            let cs = doc.add_object(Stream::new(Dictionary::new(), bytes));
            doc.get_dictionary_mut(pid).map_err(e)?.set("Contents", cs);
            changed += 1;
        }
    }
    if changed > 0 {
        doc.prune_objects();
    }
    Ok((save(&mut doc)?, changed))
}

// ----------------------------------------------------------- batch marks

/// A highlight over word boxes or a sticky note, for `add_marks`.
#[derive(Clone, Debug)]
pub enum Mark {
    Highlight { page: usize, rects: Vec<[f32; 4]>, color: [f32; 3], contents: String },
    Note { page: usize, at: (f32, f32), color: [f32; 3], contents: String },
}

/// Adds many highlights and notes in one pass (Compare's results).
pub fn add_marks(bytes: &[u8], marks: &[Mark], author: &str) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    for m in marks {
        match m {
            Mark::Highlight { page, rects, color, contents } => {
                if rects.is_empty() {
                    continue;
                }
                let pid = page_id(&doc, *page)?;
                let outer = rects.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |a, r| [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])]);
                let mut quads = Vec::new();
                let mut content = format!("q {} rg /GS0 gs ", rgb(*color));
                for r in rects {
                    quads.extend([r[0], r[3], r[2], r[3], r[0], r[1], r[2], r[1]].map(Object::Real));
                    content += &format!("{} {} {} {} re f ", r[0], r[1], r[2] - r[0], r[3] - r[1]);
                }
                content += "Q";
                let ap = doc.add_object(Stream::new(
                    dictionary! {
                        "Type" => "XObject", "Subtype" => "Form", "BBox" => rect_obj(outer),
                        "Resources" => dictionary! { "ExtGState" => dictionary! { "GS0" => dictionary! { "BM" => "Multiply", "ca" => 0.5 } } },
                    },
                    content.into_bytes(),
                ));
                let mut d = markup_base("Highlight", pid, outer, contents, author, *color);
                d.set("QuadPoints", quads);
                d.set("AP", dictionary! { "N" => ap });
                let id = doc.add_object(d);
                push_annot(&mut doc, pid, id)?;
            }
            Mark::Note { page, at, color, contents } => {
                let pid = page_id(&doc, *page)?;
                let rect = [at.0, at.1 - 16.0, at.0 + 16.0, at.1];
                let content = format!(
                    "q {} rg 0 G 0.5 w {} {} 15 13 re B 0 g {} {} m {} {} l {} {} l f Q",
                    rgb(*color), at.0 + 0.5, at.1 - 13.5, at.0 + 3.0, at.1 - 13.5, at.0 + 3.0, at.1 - 16.0, at.0 + 6.0, at.1 - 13.5,
                );
                let ap = appearance(&mut doc, rect, content, false);
                let mut d = markup_base("Text", pid, rect, contents, author, *color);
                d.set("Name", "Comment");
                d.set("AP", dictionary! { "N" => ap });
                let id = doc.add_object(d);
                push_annot(&mut doc, pid, id)?;
            }
        }
    }
    save(&mut doc)
}

/// Copies an object graph from `src` into `dst`, remapping references.
/// Back-links to pages and parents are dropped (the caller re-links them).
fn copy_object(src: &Document, dst: &mut Document, obj: &Object, map: &mut std::collections::HashMap<ObjectId, ObjectId>) -> Object {
    match obj {
        Object::Reference(r) => {
            if let Some(n) = map.get(r) {
                return Object::Reference(*n);
            }
            let Ok(target) = src.get_object(*r) else { return Object::Null };
            if target.as_dict().is_ok_and(|d| d.has_type(b"Page") || d.has_type(b"Pages") || d.has_type(b"Catalog")) {
                return Object::Null;
            }
            let id = dst.new_object_id();
            map.insert(*r, id);
            let copied = copy_object(src, dst, target, map);
            dst.objects.insert(id, copied);
            Object::Reference(id)
        }
        Object::Array(a) => Object::Array(a.iter().map(|o| copy_object(src, dst, o, map)).collect()),
        Object::Dictionary(d) => {
            let mut out = Dictionary::new();
            for (k, v) in d.iter() {
                if matches!(k.as_slice(), b"P" | b"Parent" | b"Popup" | b"IRT") {
                    continue;
                }
                out.set(k.clone(), copy_object(src, dst, v, map));
            }
            Object::Dictionary(out)
        }
        Object::Stream(s) => {
            let mut dict = Dictionary::new();
            for (k, v) in s.dict.iter() {
                dict.set(k.clone(), copy_object(src, dst, v, map));
            }
            Object::Stream(Stream::new(dict, s.content.clone()).with_compression(false))
        }
        o => o.clone(),
    }
}

/// Review › Migrate (import comments): copies the comments of `src` onto the
/// same pages of `dst`. Form fields, links and pop-ups are not copied.
pub fn import_comments(dst_bytes: &[u8], src_bytes: &[u8]) -> XResult<(Vec<u8>, usize)> {
    let src = load(src_bytes)?;
    let mut dst = load(dst_bytes)?;
    let mut map = std::collections::HashMap::new();
    let mut n = 0;
    let dst_pages = dst.get_pages();
    for (num, spid) in src.get_pages() {
        let Some(&dpid) = dst_pages.get(&num) else { continue };
        for a in page_annots(&src, spid) {
            let Ok(d) = src.get_dictionary(a) else { continue };
            let sub = d.get(b"Subtype").and_then(Object::as_name).unwrap_or(b"");
            if matches!(sub, b"Widget" | b"Link" | b"Popup") {
                continue;
            }
            let Object::Dictionary(mut copy) = copy_object(&src, &mut dst, &Object::Dictionary(d.clone()), &mut map) else { continue };
            copy.set("P", dpid);
            let id = dst.add_object(copy);
            push_annot(&mut dst, dpid, id)?;
            n += 1;
        }
    }
    Ok((save(&mut dst)?, n))
}

// ------------------------------------------------------------- text box

/// Review › Text Box: a FreeText comment with the given font size and
/// alignment (0 left, 1 centre, 2 right), a thin border and wrapped text.
pub fn add_text_box(bytes: &[u8], page: usize, rect: [f32; 4], text: &str, size: f32, rgb_text: [f32; 3], align: u8, author: &str) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let pid = page_id(&doc, page)?;
    let [x0, y0, x1, y1] = rect;
    let width = (x1 - x0 - 6.0).max(10.0);
    let lines = wrap(text, size, width);
    let mut content = format!("q 0 G 0.75 w {} {} {} {} re S Q BT /Helv {size} Tf {} rg {} TL ", x0 + 0.375, y0 + 0.375, x1 - x0 - 0.75, y1 - y0 - 0.75, rgb(rgb_text), size * 1.2);
    let mut y = y1 - 3.0 - size;
    for line in &lines {
        let lw = text_width(line, size, false);
        let x = match align {
            1 => x0 + (x1 - x0 - lw) / 2.0,
            2 => x1 - 3.0 - lw,
            _ => x0 + 3.0,
        };
        content += &format!("1 0 0 1 {x} {y} Tm ({}) Tj ", pdf_literal(line));
        y -= size * 1.2;
    }
    content += "ET";
    let ap = appearance(&mut doc, rect, content, false);
    let mut d = markup_base("FreeText", pid, rect, text, author, [0.0, 0.0, 0.0]);
    d.set("DA", Object::string_literal(format!("/Helv {size} Tf {} rg", rgb(rgb_text))));
    d.set("Q", align.min(2) as i64);
    d.set("AP", dictionary! { "N" => ap });
    let id = doc.add_object(d);
    push_annot(&mut doc, pid, id)?;
    save(&mut doc)
}

// ----------------------------------------------------------------- links

#[derive(Clone, Debug, PartialEq)]
pub enum LinkTarget {
    Url(String),
    /// 0-based page.
    Page(usize),
}

/// Page Layout › Link: a clickable area that opens a web address or jumps to a page.
pub fn add_link(bytes: &[u8], page: usize, rect: [f32; 4], target: &LinkTarget, visible: bool) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let pid = page_id(&doc, page)?;
    let action = match target {
        LinkTarget::Url(u) => dictionary! { "S" => "URI", "URI" => Object::string_literal(u.as_str()) },
        LinkTarget::Page(p) => {
            let dest = page_id(&doc, *p)?;
            dictionary! { "S" => "GoTo", "D" => vec![Object::Reference(dest), Object::Name(b"Fit".to_vec())] }
        }
    };
    let mut d = dictionary! {
        "Type" => "Annot", "Subtype" => "Link", "Rect" => rect_obj(rect), "P" => pid, "F" => 4,
        "A" => action, "H" => "I",
        "Border" => vec![0.into(), 0.into(), if visible { 1.into() } else { 0.into() }],
    };
    if visible {
        d.set("C", vec![Object::Real(0.0), Object::Real(0.0), Object::Real(1.0)]);
    }
    let id = doc.add_object(d);
    push_annot(&mut doc, pid, id)?;
    save(&mut doc)
}

// ----------------------------------------------------------- measurement

/// Review › Measure › Distance: a dimension line with the length as caption.
pub fn add_distance(bytes: &[u8], page: usize, a: (f32, f32), b: (f32, f32), label: &str, author: &str) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let pid = page_id(&doc, page)?;
    let size = 9.0;
    let tw = text_width(label, size, false);
    let (mx, my) = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let rect = [a.0.min(b.0).min(mx - tw / 2.0) - 8.0, a.1.min(b.1) - 8.0, a.0.max(b.0).max(mx + tw / 2.0) + 8.0, a.1.max(b.1).max(my + size + 4.0) + 8.0];
    // End ticks perpendicular to the line.
    let ang = (b.1 - a.1).atan2(b.0 - a.0) + std::f32::consts::FRAC_PI_2;
    let (tx, ty) = (5.0 * ang.cos(), 5.0 * ang.sin());
    let blue = "0 0.35 0.85";
    let content = format!(
        "q {blue} RG 1 w {} {} m {} {} l S {} {} m {} {} l S {} {} m {} {} l S \
         1 g {} {} {} {} re f BT /Helv {size} Tf {blue} rg {} {} Td ({}) Tj ET Q",
        a.0, a.1, b.0, b.1,
        a.0 - tx, a.1 - ty, a.0 + tx, a.1 + ty,
        b.0 - tx, b.1 - ty, b.0 + tx, b.1 + ty,
        mx - tw / 2.0 - 2.0, my + 2.0, tw + 4.0, size + 2.0,
        mx - tw / 2.0, my + 4.0, pdf_literal(label),
    );
    let ap = appearance(&mut doc, rect, content, false);
    let mut d = markup_base("Line", pid, rect, label, author, [0.0, 0.35, 0.85]);
    d.set("L", Object::Array([a.0, a.1, b.0, b.1].iter().map(|&v| Object::Real(v)).collect()));
    d.set("IT", Object::Name(b"LineDimension".to_vec()));
    d.set("Cap", true);
    d.set("Subj", text_string("Distance"));
    d.set("AP", dictionary! { "N" => ap });
    let id = doc.add_object(d);
    push_annot(&mut doc, pid, id)?;
    save(&mut doc)
}

/// Review › Measure › Area: a polygon outline with the area as caption.
pub fn add_area(bytes: &[u8], page: usize, rect: [f32; 4], label: &str, author: &str) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let pid = page_id(&doc, page)?;
    let [x0, y0, x1, y1] = rect;
    let size = 9.0;
    let tw = text_width(label, size, false);
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let outer = [x0 - 2.0, y0 - 2.0, x1 + 2.0, y1 + 2.0];
    let blue = "0 0.35 0.85";
    let content = format!(
        "q {blue} RG 1 w [4 2] 0 d {x0} {y0} {} {} re S [] 0 d 1 g {} {} {} {} re f BT /Helv {size} Tf {blue} rg {} {} Td ({}) Tj ET Q",
        x1 - x0, y1 - y0, cx - tw / 2.0 - 2.0, cy - 3.0, tw + 4.0, size + 2.0, cx - tw / 2.0, cy - 1.0, pdf_literal(label),
    );
    let ap = appearance(&mut doc, outer, content, false);
    let mut d = markup_base("Polygon", pid, outer, label, author, [0.0, 0.35, 0.85]);
    d.set("Vertices", Object::Array([x0, y0, x1, y0, x1, y1, x0, y1].iter().map(|&v| Object::Real(v)).collect()));
    d.set("IT", Object::Name(b"PolygonDimension".to_vec()));
    d.set("Subj", text_string("Area"));
    d.set("AP", dictionary! { "N" => ap });
    let id = doc.add_object(d);
    push_annot(&mut doc, pid, id)?;
    save(&mut doc)
}

// ------------------------------------------------------ file attachments

fn embedded_file(doc: &mut Document, data: Vec<u8>, name: &str) -> ObjectId {
    let size = data.len() as i64;
    let ef = doc.add_object(Stream::new(
        dictionary! { "Type" => "EmbeddedFile", "Params" => dictionary! { "Size" => size, "ModDate" => Object::string_literal(now_pdf_date()) } },
        data,
    ));
    doc.add_object(dictionary! {
        "Type" => "Filespec", "F" => text_string(name), "UF" => text_string(name),
        "EF" => dictionary! { "F" => ef, "UF" => ef },
    })
}

/// Review › Attach File: a paper-clip comment carrying the file.
pub fn add_file_annot(bytes: &[u8], page: usize, at: (f32, f32), name: &str, data: Vec<u8>, author: &str) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let pid = page_id(&doc, page)?;
    let fs = embedded_file(&mut doc, data, name);
    let rect = [at.0, at.1 - 20.0, at.0 + 14.0, at.1];
    let [x0, y0, ..] = rect;
    // A simple paper clip.
    let content = format!(
        "q 0.2 0.3 0.6 RG 1.4 w 1 J {} {} m {} {} l {} {} {} {} {} {} c {} {} l {} {} {} {} {} {} c {} {} l S Q",
        x0 + 4.0, y0 + 6.0, x0 + 4.0, y0 + 15.0,
        x0 + 4.0, y0 + 19.0, x0 + 10.0, y0 + 19.0, x0 + 10.0, y0 + 15.0,
        x0 + 10.0, y0 + 4.0,
        x0 + 10.0, y0 + 1.0, x0 + 7.0, y0 + 1.0, x0 + 7.0, y0 + 4.0,
        x0 + 7.0, y0 + 13.0,
    );
    let ap = appearance(&mut doc, rect, content, false);
    let mut d = markup_base("FileAttachment", pid, rect, name, author, [0.2, 0.3, 0.6]);
    d.set("FS", fs);
    d.set("Name", Object::Name(b"Paperclip".to_vec()));
    d.set("AP", dictionary! { "N" => ap });
    let id = doc.add_object(d);
    push_annot(&mut doc, pid, id)?;
    save(&mut doc)
}

// ------------------------------------------------------------------ crop

fn page_box(doc: &Document, pid: ObjectId, key: &[u8]) -> Option<[f32; 4]> {
    let v = crate::cos::inherited(doc, pid, key)?;
    let a = v.as_array().ok()?;
    let n: Vec<f32> = a.iter().filter_map(crate::cos::number).collect();
    (n.len() == 4).then(|| [n[0].min(n[2]), n[1].min(n[3]), n[0].max(n[2]), n[1].max(n[3])])
}

/// The page's visible box (CropBox, else MediaBox).
pub fn visible_box(bytes: &[u8], page: usize) -> XResult<[f32; 4]> {
    let doc = load(bytes)?;
    let pid = page_id(&doc, page)?;
    page_box(&doc, pid, b"CropBox").or_else(|| page_box(&doc, pid, b"MediaBox")).ok_or_else(|| "The page has no MediaBox".into())
}

/// Page Layout › Crop: trims `margins` (left, bottom, right, top, in points)
/// off the visible box of each listed page. Margins of 0 everywhere restore
/// the full MediaBox.
pub fn crop_pages(bytes: &[u8], pages: &[usize], margins: [f32; 4]) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    for &p in pages {
        let pid = page_id(&doc, p)?;
        let Some(media) = page_box(&doc, pid, b"MediaBox") else { continue };
        let page = doc.get_dictionary_mut(pid).map_err(e)?;
        if margins.iter().all(|m| *m <= 0.0) {
            page.remove(b"CropBox");
            continue;
        }
        let r = [media[0] + margins[0], media[1] + margins[1], media[2] - margins[2], media[3] - margins[3]];
        if r[2] - r[0] < 10.0 || r[3] - r[1] < 10.0 {
            return Err("The crop area is too small".into());
        }
        page.set("CropBox", rect_obj(r));
    }
    save(&mut doc)
}

// ------------------------------------------------------------- bookmarks

/// A bookmark in the flat, depth-annotated form the outline panel uses.
#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub title: String,
    pub page: Option<usize>,
    pub depth: usize,
}

/// Replaces the document outline with `items` (pre-order, depth-annotated).
pub fn set_outline(bytes: &[u8], items: &[Bookmark]) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let catalog = doc.trailer.get(b"Root").and_then(Object::as_reference).map_err(e)?;
    if items.is_empty() {
        doc.get_dictionary_mut(catalog).map_err(e)?.remove(b"Outlines");
        return save(&mut doc);
    }
    let pages = doc.get_pages();
    let root = doc.new_object_id();
    let ids: Vec<ObjectId> = items.iter().map(|_| doc.new_object_id()).collect();
    // Parent of each item: nearest earlier item one level up.
    let parent_of = |i: usize| -> Option<usize> { (0..i).rev().find(|&j| items[j].depth < items[i].depth) };
    let mut dicts: Vec<Dictionary> = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        let mut d = dictionary! { "Title" => text_string(&it.title) };
        d.set("Parent", parent_of(i).map_or(root, |p| ids[p]));
        if let Some(pid) = it.page.and_then(|p| pages.get(&(p as u32 + 1))) {
            d.set("Dest", vec![Object::Reference(*pid), Object::Name(b"Fit".to_vec())]);
        }
        dicts.push(d);
    }
    // Sibling links and child ranges.
    let link = |kids: &[usize], dicts: &mut Vec<Dictionary>| {
        for (k, &i) in kids.iter().enumerate() {
            if k > 0 {
                dicts[i].set("Prev", ids[kids[k - 1]]);
            }
            if k + 1 < kids.len() {
                dicts[i].set("Next", ids[kids[k + 1]]);
            }
        }
    };
    let top: Vec<usize> = (0..items.len()).filter(|&i| parent_of(i).is_none()).collect();
    link(&top, &mut dicts);
    for i in 0..items.len() {
        let kids: Vec<usize> = (0..items.len()).filter(|&j| parent_of(j) == Some(i)).collect();
        if !kids.is_empty() {
            link(&kids, &mut dicts);
            dicts[i].set("First", ids[kids[0]]);
            dicts[i].set("Last", ids[*kids.last().unwrap_or(&kids[0])]);
            dicts[i].set("Count", kids.len() as i64);
        }
    }
    for (i, d) in dicts.into_iter().enumerate() {
        doc.objects.insert(ids[i], Object::Dictionary(d));
    }
    doc.objects.insert(
        root,
        Object::Dictionary(dictionary! {
            "Type" => "Outlines", "First" => ids[top[0]], "Last" => ids[*top.last().unwrap_or(&top[0])], "Count" => top.len() as i64,
        }),
    );
    let cat = doc.get_dictionary_mut(catalog).map_err(e)?;
    cat.set("Outlines", root);
    cat.set("PageMode", Object::Name(b"UseOutlines".to_vec()));
    save(&mut doc)
}

// ------------------------------------------------------------- portfolio

/// Convert › Portfolio: a PDF portfolio (collection) holding `files`, with a
/// cover page listing them. Viewers show the files in a portfolio view.
pub fn portfolio(files: &[(String, Vec<u8>)]) -> XResult<Vec<u8>> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let size = 11.0;
    let mut content = format!("BT /Helv 20 Tf 72 770 Td (PDF Portfolio) Tj ET BT /Helv {size} Tf 72 740 Td {} TL ", size * 1.6);
    content += &format!("(This portfolio contains {} files. Open the attachments to view them.) Tj T* T* ", files.len());
    for (i, (name, data)) in files.iter().enumerate() {
        content += &format!("({}.  {}   \\({} KB\\)) Tj T* ", i + 1, pdf_literal(name), data.len().div_ceil(1024));
    }
    content += "ET";
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
    let cs = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Contents" => cs, "Resources" => dictionary! { "Font" => dictionary! { "Helv" => font } },
    });
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let mut names = Vec::new();
    let mut sorted: Vec<&(String, Vec<u8>)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, data) in sorted {
        let fs = embedded_file(&mut doc, data.clone(), name);
        names.push(text_string(name));
        names.push(fs.into());
    }
    let catalog = doc.add_object(dictionary! {
        "Type" => "Catalog", "Pages" => pages_id,
        "Names" => dictionary! { "EmbeddedFiles" => dictionary! { "Names" => names } },
        "Collection" => dictionary! { "Type" => "Collection", "View" => "D" },
        "PageMode" => "UseAttachments",
    });
    doc.trailer.set("Root", catalog);
    save(&mut doc)
}

// ------------------------------------------------------------------ PDF/A

/// Convert › To PDF/A: marks the file as PDF/A-2b and adds what that needs
/// beyond the page content: XMP metadata with the identification, an sRGB
/// output intent, no JavaScript or launch actions, and a document ID.
/// Fonts must already be embedded (see `access::embed_fonts`); transparency
/// and colour spaces are left as they are, so this is not a full validator-
/// grade conversion.
pub fn mark_pdfa(bytes: &[u8], title: &str, icc: &[u8]) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    if doc.trailer.get(b"Encrypt").is_ok() {
        return Err("PDF/A does not allow encryption; remove the password first".into());
    }
    doc.version = "1.7".into();
    let catalog = doc.trailer.get(b"Root").and_then(Object::as_reference).map_err(e)?;
    let now = now_pdf_date();
    let iso = format!("{}-{}-{}T{}:{}:{}Z", &now[2..6], &now[6..8], &now[8..10], &now[10..12], &now[12..14], &now[14..16]);
    let xml_title = title.replace('&', "&amp;").replace('<', "&lt;");
    let xmp = format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:pdf="http://ns.adobe.com/pdf/1.3/">
<pdfaid:part>2</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance>
<dc:title><rdf:Alt><rdf:li xml:lang="x-default">{xml_title}</rdf:li></rdf:Alt></dc:title>
<xmp:CreateDate>{iso}</xmp:CreateDate><xmp:ModifyDate>{iso}</xmp:ModifyDate><xmp:CreatorTool>Speedf</xmp:CreatorTool>
<pdf:Producer>Speedf</pdf:Producer>
</rdf:Description></rdf:RDF></x:xmpmeta>
<?xpacket end="w"?>"#
    );
    let meta = doc.add_object(Stream::new(dictionary! { "Type" => "Metadata", "Subtype" => "XML" }, xmp.into_bytes()).with_compression(false));
    let profile = doc.add_object(Stream::new(dictionary! { "N" => 3 }, icc.to_vec()));
    let intent = dictionary! {
        "Type" => "OutputIntent", "S" => "GTS_PDFA1", "OutputConditionIdentifier" => Object::string_literal("sRGB IEC61966-2.1"),
        "Info" => Object::string_literal("sRGB IEC61966-2.1"), "DestOutputProfile" => profile,
    };
    {
        let cat = doc.get_dictionary_mut(catalog).map_err(e)?;
        cat.set("Metadata", meta);
        cat.set("OutputIntents", vec![Object::Dictionary(intent)]);
        cat.remove(b"OpenAction");
        cat.remove(b"AA");
    }
    // Document-level JavaScript is not allowed.
    if let Ok(Object::Dictionary(names)) = doc.get_dictionary(catalog).and_then(|c| c.get(b"Names")).cloned() {
        let mut names = names;
        names.remove(b"JavaScript");
        doc.get_dictionary_mut(catalog).map_err(e)?.set("Names", names);
    }
    // Info dictionary in step with the XMP.
    let info = doc.add_object(dictionary! { "Title" => text_string(title), "Producer" => text_string("Speedf"), "CreationDate" => Object::string_literal(now.clone()), "ModDate" => Object::string_literal(now) });
    doc.trailer.set("Info", info);
    if doc.trailer.get(b"ID").is_err() {
        use sha2::{Digest, Sha256};
        let h = Sha256::digest(bytes);
        let id = Object::String(h[..16].to_vec(), StringFormat::Hexadecimal);
        doc.trailer.set("ID", vec![id.clone(), id]);
    }
    // Annotations must print and may not be hidden.
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        if let Ok(d) = doc.get_dictionary_mut(id) {
            if d.has_type(b"Annot") {
                let f = d.get(b"F").and_then(Object::as_i64).unwrap_or(0);
                d.set("F", (f | 4) & !(1 | 2 | 32));
            }
            if d.get(b"S").and_then(Object::as_name).is_ok_and(|s| s == b"JavaScript" || s == b"Launch") {
                d.set("S", Object::Name(b"NOP".to_vec()));
                d.remove(b"JS");
            }
        }
    }
    save(&mut doc)
}

/// The system's sRGB ICC profile, for the PDF/A output intent.
pub fn srgb_profile() -> Option<Vec<u8>> {
    let candidates: &[&str] = if cfg!(windows) {
        &["C:\\Windows\\System32\\spool\\drivers\\color\\sRGB Color Space Profile.icm"]
    } else {
        &["/System/Library/ColorSync/Profiles/sRGB Profile.icc", "/usr/share/color/icc/colord/sRGB.icc", "/usr/share/color/icc/sRGB.icc"]
    };
    candidates.iter().find_map(|p| std::fs::read(p).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank() -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages = doc.new_object_id();
        let page = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()] });
        let page2 = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()] });
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into(), page2.into()], "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        save(&mut doc).unwrap()
    }

    fn annots_of(bytes: &[u8], page: usize) -> Vec<Dictionary> {
        let doc = load(bytes).unwrap();
        page_annots(&doc, page_id(&doc, page).unwrap()).into_iter().map(|id| doc.get_dictionary(id).unwrap().clone()).collect()
    }

    #[test]
    fn annotations_with_appearances() {
        let b = blank();
        let b = add_stamp(&b, 0, [100.0, 600.0, 260.0, 650.0], "APPROVED", [0.0, 0.5, 0.0], "me").unwrap();
        let b = add_callout(&b, 0, (90.0, 500.0), [150.0, 480.0, 300.0, 540.0], "Check this", "me").unwrap();
        let b = add_link(&b, 0, [50.0, 50.0, 150.0, 70.0], &LinkTarget::Page(1), false).unwrap();
        let b = add_distance(&b, 0, (100.0, 300.0), (300.0, 300.0), "7.06 cm", "me").unwrap();
        let b = add_area(&b, 0, [100.0, 100.0, 200.0, 200.0], "12.46 cm²", "me").unwrap();
        let b = add_file_annot(&b, 0, (400.0, 400.0), "notes.txt", b"hello".to_vec(), "me").unwrap();
        let a = annots_of(&b, 0);
        let kinds: Vec<Vec<u8>> = a.iter().map(|d| d.get(b"Subtype").unwrap().as_name().unwrap().to_vec()).collect();
        assert_eq!(kinds, vec![b"Stamp".to_vec(), b"FreeText".to_vec(), b"Link".to_vec(), b"Line".to_vec(), b"Polygon".to_vec(), b"FileAttachment".to_vec()]);
        for d in a.iter().filter(|d| d.get(b"Subtype").unwrap().as_name().unwrap() != b"Link") {
            assert!(d.has(b"AP"), "{d:?}");
        }
    }

    #[test]
    fn crop_and_restore() {
        let b = crop_pages(&blank(), &[0], [10.0, 20.0, 30.0, 40.0]).unwrap();
        assert_eq!(visible_box(&b, 0).unwrap(), [10.0, 20.0, 565.0, 802.0]);
        assert_eq!(visible_box(&b, 1).unwrap(), [0.0, 0.0, 595.0, 842.0]);
        let b = crop_pages(&b, &[0], [0.0; 4]).unwrap();
        assert_eq!(visible_box(&b, 0).unwrap(), [0.0, 0.0, 595.0, 842.0]);
    }

    #[test]
    fn outline_tree() {
        let items = vec![
            Bookmark { title: "Intro".into(), page: Some(0), depth: 0 },
            Bookmark { title: "Détails".into(), page: Some(1), depth: 1 },
            Bookmark { title: "End".into(), page: Some(1), depth: 0 },
        ];
        let b = set_outline(&blank(), &items).unwrap();
        let doc = load(&b).unwrap();
        let cat = doc.catalog().unwrap();
        let root = doc.get_dictionary(cat.get(b"Outlines").unwrap().as_reference().unwrap()).unwrap();
        assert_eq!(root.get(b"Count").unwrap().as_i64().unwrap(), 2);
        let first = doc.get_dictionary(root.get(b"First").unwrap().as_reference().unwrap()).unwrap();
        assert!(first.has(b"First") && first.has(b"Next"));
    }

    #[test]
    fn portfolio_holds_files() {
        let b = portfolio(&[("a.txt".into(), b"aaa".to_vec()), ("b.pdf".into(), blank())]).unwrap();
        let doc = load(&b).unwrap();
        let cat = doc.catalog().unwrap();
        assert!(cat.has(b"Collection"));
        assert_eq!(doc.get_pages().len(), 1);
    }
}
