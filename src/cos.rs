//! Direct edits of PDF objects (via lopdf) for things PDFium has no API for.

use lopdf::{dictionary, Document, Object, ObjectId};

/// Sets the value of the combo/list box whose fully qualified name is `name`.
/// The widgets' appearance streams are dropped and /NeedAppearances is set,
/// so viewers (PDFium included) draw the new value.
pub fn set_choice_value(bytes: &[u8], name: &str, value: &str) -> Result<Vec<u8>, String> {
    let mut doc = Document::load_mem(bytes).map_err(|e| format!("Cannot parse PDF: {e}"))?;
    let field = find_field(&doc, name).ok_or_else(|| format!("Form field \"{name}\" not found"))?;

    let kids: Vec<ObjectId> = {
        let d = doc.get_dictionary_mut(field).map_err(|e| e.to_string())?;
        if value.is_empty() {
            d.remove(b"V");
        } else {
            d.set("V", Object::string_literal(value));
        }
        d.remove(b"I"); // selected indices of a list box; /V is authoritative
        d.remove(b"AP");
        match d.get(b"Kids") {
            Ok(Object::Array(a)) => a.iter().filter_map(|k| k.as_reference().ok()).collect(),
            _ => Vec::new(),
        }
    };
    for k in kids {
        if let Ok(d) = doc.get_dictionary_mut(k) {
            d.remove(b"AP");
        }
    }

    need_appearances(&mut doc)?;
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Ticks or clears the check box / radio button widget `annot` (index in the
/// page's /Annots) on `page` (0-based). /V and /AS are written as names using
/// the widget's own "on" state from its appearance dictionary; switching a
/// radio button on switches its siblings off.
pub fn set_checked(bytes: &[u8], page: usize, annot: usize, checked: bool) -> Result<Vec<u8>, String> {
    let mut doc = Document::load_mem(bytes).map_err(|e| format!("Cannot parse PDF: {e}"))?;
    let page_id = *doc.get_pages().get(&(page as u32 + 1)).ok_or("No such page")?;
    let annots = match doc.get_dictionary(page_id).map_err(|e| e.to_string())?.get(b"Annots") {
        Ok(Object::Array(a)) => a.clone(),
        Ok(Object::Reference(r)) => doc.get_object(*r).and_then(Object::as_array).map_err(|e| e.to_string())?.clone(),
        _ => return Err("The page has no annotations".into()),
    };
    let widget = annots.get(annot).and_then(|o| o.as_reference().ok()).ok_or("No such annotation")?;
    let on_state = |doc: &Document, w: ObjectId| -> Vec<u8> {
        let ap = doc.get_dictionary(w).ok().and_then(|d| d.get(b"AP").ok().cloned());
        let ap = match ap {
            Some(Object::Reference(r)) => doc.get_dictionary(r).ok().cloned(),
            Some(Object::Dictionary(d)) => Some(d),
            _ => None,
        };
        let n = ap.and_then(|d| match d.get(b"N").ok()? {
            Object::Reference(r) => doc.get_dictionary(*r).ok().cloned(),
            Object::Dictionary(d) => Some(d.clone()),
            _ => None,
        });
        n.and_then(|n| n.iter().map(|(k, _)| k.clone()).find(|k| k.as_slice() != b"Off")).unwrap_or_else(|| b"Yes".to_vec())
    };

    // The field is the widget itself or its parent (widget kids carry no /T).
    let has_t = doc.get_dictionary(widget).map_err(|e| e.to_string())?.has(b"T");
    let field = if has_t { widget } else { doc.get_dictionary(widget).and_then(|d| d.get(b"Parent")).and_then(Object::as_reference).unwrap_or(widget) };
    let radio = inherited(&doc, widget, b"Ff").and_then(|o| o.as_i64().ok()).is_some_and(|f| f & (1 << 15) != 0);
    if radio && !checked {
        return Ok(bytes.to_vec()); // a radio button is cleared by choosing another one
    }
    let on = on_state(&doc, widget);
    let value = if checked { on.clone() } else { b"Off".to_vec() };
    let kids: Vec<ObjectId> = match doc.get_dictionary(field).ok().and_then(|d| d.get(b"Kids").ok()) {
        Some(Object::Array(a)) => a.iter().filter_map(|k| k.as_reference().ok()).collect(),
        _ => vec![widget],
    };
    for k in kids {
        let state = if on_state(&doc, k) == value { value.clone() } else { b"Off".to_vec() };
        doc.get_dictionary_mut(k).map_err(|e| e.to_string())?.set("AS", Object::Name(state));
    }
    doc.get_dictionary_mut(field).map_err(|e| e.to_string())?.set("V", Object::Name(value));
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Builds a fresh normal appearance for every filled-in text field from its
/// /V and /DA, as a viewer does when the user types. PDFium's setter only
/// writes /V, and both flattening and other viewers need the appearance.
/// Text is left-aligned in the font named by /DA (WinAnsi characters only).
pub fn refresh_text_appearances(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut doc = Document::load_mem(bytes).map_err(|e| format!("Cannot parse PDF: {e}"))?;
    let root = doc.trailer.get(b"Root").and_then(Object::as_reference).map_err(|e| e.to_string())?;
    let form = match doc.get_dictionary(root).map_err(|e| e.to_string())?.get(b"AcroForm") {
        Ok(Object::Reference(id)) => doc.get_dictionary(*id).ok().cloned(),
        Ok(Object::Dictionary(d)) => Some(d.clone()),
        _ => None,
    }
    .unwrap_or_default();
    let form_da = form.get(b"DA").and_then(Object::as_str).map(|s| String::from_utf8_lossy(s).into_owned()).ok();
    let dr = match form.get(b"DR") {
        Ok(Object::Reference(id)) => doc.get_dictionary(*id).ok().cloned(),
        Ok(Object::Dictionary(d)) => Some(d.clone()),
        _ => None,
    }
    .unwrap_or_default();

    let widgets: Vec<ObjectId> = doc
        .objects
        .iter()
        .filter_map(|(&id, obj)| {
            let d = obj.as_dict().ok()?;
            let widget = d.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Widget");
            (d.has(b"Rect") && (widget || d.has(b"FT"))).then_some(id)
        })
        .collect();
    for w in widgets {
        if inherited(&doc, w, b"FT").and_then(|o| o.as_name().ok().map(<[u8]>::to_vec)).as_deref() != Some(b"Tx") {
            continue;
        }
        let Some(Object::String(v, _)) = inherited(&doc, w, b"V") else { continue };
        let value = lopdf::decode_text_string(&Object::String(v, lopdf::StringFormat::Literal)).unwrap_or_default();
        let multiline = inherited(&doc, w, b"Ff").and_then(|o| o.as_i64().ok()).is_some_and(|f| f & 4096 != 0);
        let da = inherited(&doc, w, b"DA")
            .and_then(|o| o.as_str().ok().map(|s| String::from_utf8_lossy(s).into_owned()))
            .or_else(|| form_da.clone())
            .unwrap_or_else(|| "/Helv 0 Tf 0 g".into());
        let rect: Vec<f32> = match doc.get_dictionary(w).map_err(|e| e.to_string())?.get(b"Rect") {
            Ok(Object::Array(a)) => a.iter().filter_map(number).collect(),
            _ => continue,
        };
        if rect.len() != 4 {
            continue;
        }
        let (width, height) = ((rect[2] - rect[0]).abs(), (rect[3] - rect[1]).abs());

        // /DA is "<font> <size> Tf <colour ops>"; size 0 means auto-fit.
        let tokens: Vec<&str> = da.split_whitespace().collect();
        let tf = tokens.iter().position(|t| *t == "Tf");
        let font = tf.and_then(|i| tokens.get(i.wrapping_sub(2))).map(|f| f.trim_start_matches('/')).unwrap_or("Helv").to_string();
        let mut size = tf.and_then(|i| tokens.get(i.wrapping_sub(1))).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
        if size <= 0.0 {
            size = if multiline { 10.0 } else { ((height - 4.0) * 0.75).clamp(4.0, 12.0) };
        }
        let colour: String = match tf {
            Some(i) => tokens[i + 1..].join(" "),
            None => "0 g".into(),
        };

        // Background and border from the widget's /MK, as viewers draw them.
        let mut s = String::new();
        let mk = match doc.get_dictionary(w).ok().and_then(|d| d.get(b"MK").ok()) {
            Some(Object::Dictionary(d)) => Some(d.clone()),
            Some(Object::Reference(r)) => doc.get_dictionary(*r).ok().cloned(),
            _ => None,
        };
        let colour_op = |key: &[u8], stroke: bool| -> Option<String> {
            let Ok(Object::Array(c)) = mk.as_ref()?.get(key) else { return None };
            let v: Vec<String> = c.iter().filter_map(number).map(|n| n.to_string()).collect();
            let op = match (v.len(), stroke) {
                (1, false) => "g",
                (1, true) => "G",
                (3, false) => "rg",
                (3, true) => "RG",
                (4, false) => "k",
                (4, true) => "K",
                _ => return None,
            };
            Some(format!("{} {op}", v.join(" ")))
        };
        if let Some(bg) = colour_op(b"BG", false) {
            s += &format!("q {bg} 0 0 {width} {height} re f Q ");
        }
        if let Some(bc) = colour_op(b"BC", true) {
            s += &format!("q {bc} 1 w 0.5 0.5 {} {} re S Q ", width - 1.0, height - 1.0);
        }
        s += &format!("/Tx BMC q 1 1 {} {} re W n BT /{font} {size} Tf {colour} ", width - 2.0, height - 2.0);
        if multiline {
            s += &format!("{} TL 2 {} Td ", size * 1.15, height - 2.0 - size);
            for line in value.lines() {
                s += &format!("({}) Tj T* ", pdf_literal(line));
            }
        } else {
            let y = (height - size) / 2.0 + size * 0.22;
            s += &format!("2 {y} Td ({}) Tj ", pdf_literal(value.lines().next().unwrap_or("")));
        }
        s += "ET Q EMC";

        let mut res = dr.clone();
        let mut fonts = match res.get(b"Font") {
            Ok(Object::Reference(id)) => doc.get_dictionary(*id).ok().cloned().unwrap_or_default(),
            Ok(Object::Dictionary(d)) => d.clone(),
            _ => lopdf::Dictionary::new(),
        };
        if !fonts.has(font.as_bytes()) {
            fonts.set(
                font.as_bytes(),
                dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" },
            );
        }
        res.set("Font", fonts);
        let stream = lopdf::Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), width.into(), height.into()],
                "Resources" => res,
            },
            s.into_bytes(),
        );
        let ap = doc.add_object(stream);
        doc.get_dictionary_mut(w).map_err(|e| e.to_string())?.set("AP", dictionary! { "N" => ap });
    }
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// A field attribute, looked up through the /Parent chain (PDF 12.7.4.1).
pub(crate) fn inherited(doc: &Document, mut id: ObjectId, key: &[u8]) -> Option<Object> {
    for _ in 0..32 {
        let d = doc.get_dictionary(id).ok()?;
        if let Ok(v) = d.get(key) {
            return Some(match v {
                Object::Reference(r) => doc.get_object(*r).ok()?.clone(),
                v => v.clone(),
            });
        }
        id = d.get(b"Parent").and_then(Object::as_reference).ok()?;
    }
    None
}

pub(crate) fn number(o: &Object) -> Option<f32> {
    match o {
        Object::Integer(i) => Some(*i as f32),
        Object::Real(r) => Some(*r as f32),
        _ => None,
    }
}

/// Escapes text for a literal string in a content stream (WinAnsi bytes).
pub(crate) fn pdf_literal(text: &str) -> String {
    let mut s = String::new();
    for c in text.chars() {
        match c {
            '(' | ')' | '\\' => {
                s.push('\\');
                s.push(c);
            }
            c if (c as u32) < 0x80 => s.push(c),
            c if (c as u32) < 0x100 => s += &format!("\\{:03o}", c as u32),
            _ => s.push('?'),
        }
    }
    s
}

fn need_appearances(doc: &mut Document) -> Result<(), String> {
    let root = doc.trailer.get(b"Root").and_then(Object::as_reference).map_err(|e| e.to_string())?;
    let form = doc.get_dictionary(root).map_err(|e| e.to_string())?.get(b"AcroForm").ok().cloned();
    match form {
        Some(Object::Reference(id)) => doc.get_dictionary_mut(id).map_err(|e| e.to_string())?.set("NeedAppearances", true),
        Some(Object::Dictionary(mut d)) => {
            d.set("NeedAppearances", true);
            doc.get_dictionary_mut(root).map_err(|e| e.to_string())?.set("AcroForm", d);
        }
        _ => return Err("The document has no interactive form".into()),
    }
    Ok(())
}

/// Finds a field dictionary by its fully qualified name (partial names joined with '.').
fn find_field(doc: &Document, name: &str) -> Option<ObjectId> {
    doc.objects.iter().find_map(|(&id, obj)| {
        let d = obj.as_dict().ok()?;
        d.get(b"T").ok()?;
        (full_name(doc, id) == name).then_some(id)
    })
}

fn full_name(doc: &Document, mut id: ObjectId) -> String {
    let mut parts = Vec::new();
    for _ in 0..32 {
        let Ok(d) = doc.get_dictionary(id) else { break };
        if let Ok(t) = d.get(b"T").and_then(Object::as_str) {
            parts.push(lopdf::decode_text_string(&Object::String(t.to_vec(), lopdf::StringFormat::Literal)).unwrap_or_default());
        }
        match d.get(b"Parent").and_then(Object::as_reference) {
            Ok(p) => id = p,
            Err(_) => break,
        }
    }
    parts.reverse();
    parts.join(".")
}
