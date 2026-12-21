//! Form authoring with lopdf, as on Nitro's Forms tab: new fields of every
//! type, field properties, deleting, tab and calculation order, document
//! JavaScript, and form data import/export/reset.

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};

use crate::cos::{inherited, number, pdf_literal};
use crate::pdfx::{load, page_annots, page_id, push_annot, rect_obj, save, text_string, text_width, XResult};

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

#[derive(Clone, Debug, PartialEq)]
pub enum ButtonAction {
    ResetForm,
    Print,
    OpenUrl(String),
    /// Submit the form data (as HTML form fields) to a web address.
    Submit(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum NewField {
    Text { multiline: bool },
    Checkbox,
    /// Buttons sharing `group` form one radio group; `export` is this button's value.
    Radio { export: String },
    Combo { options: Vec<String>, editable: bool },
    List { options: Vec<String>, multi: bool },
    Button { caption: String, action: ButtonAction },
    Signature,
}

/// How a field's value is computed from others (Acrobat's AFSimple_Calculate).
#[derive(Clone, Debug, PartialEq)]
pub struct Calc {
    /// SUM, PRD, AVG, MIN or MAX.
    pub op: String,
    pub fields: Vec<String>,
}

/// Properties shown in Nitro's field properties panel.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FieldProps {
    pub name: String,
    pub tooltip: String,
    pub required: bool,
    pub read_only: bool,
    pub default: String,
    /// Combo/list options.
    pub options: Vec<String>,
    /// Text fields: 0 = no limit.
    pub max_len: i64,
    pub font_size: f32,
    pub calc: Option<Calc>,
}

/// One field as listed by `fields`.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldDef {
    pub name: String,
    /// Tx, Btn, Ch or Sig.
    pub ft: String,
    pub kind: String,
    pub page: usize,
    pub rect: [f32; 4],
    pub value: String,
    pub props: FieldProps,
}

const FF_READ_ONLY: i64 = 1;
const FF_REQUIRED: i64 = 2;
const FF_MULTILINE: i64 = 1 << 12;
const FF_RADIO: i64 = 1 << 15;
const FF_PUSHBUTTON: i64 = 1 << 16;
const FF_COMBO: i64 = 1 << 17;
const FF_EDIT: i64 = 1 << 18;
const FF_MULTISELECT: i64 = 1 << 21;
const FF_NO_TOGGLE_OFF: i64 = 1 << 14;

fn catalog(doc: &Document) -> XResult<ObjectId> {
    doc.trailer.get(b"Root").and_then(Object::as_reference).map_err(e)
}

/// The AcroForm dictionary id, creating one (with Helvetica in /DR) if needed.
fn acroform(doc: &mut Document) -> XResult<ObjectId> {
    let cat = catalog(doc)?;
    match doc.get_dictionary(cat).map_err(e)?.get(b"AcroForm").ok().cloned() {
        Some(Object::Reference(id)) => Ok(id),
        Some(Object::Dictionary(d)) => {
            let id = doc.add_object(d);
            doc.get_dictionary_mut(cat).map_err(e)?.set("AcroForm", id);
            Ok(id)
        }
        _ => {
            let helv = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
            let zadb = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "ZapfDingbats" });
            let id = doc.add_object(dictionary! {
                "Fields" => Vec::<Object>::new(),
                "DR" => dictionary! { "Font" => dictionary! { "Helv" => helv, "ZaDb" => zadb } },
                "DA" => Object::string_literal("/Helv 0 Tf 0 g"),
            });
            doc.get_dictionary_mut(cat).map_err(e)?.set("AcroForm", id);
            Ok(id)
        }
    }
}

fn fields_array(doc: &Document, form: ObjectId) -> Vec<ObjectId> {
    match doc.get_dictionary(form).ok().and_then(|d| d.get(b"Fields").ok()) {
        Some(Object::Array(a)) => a.iter().filter_map(|o| o.as_reference().ok()).collect(),
        Some(Object::Reference(r)) => doc.get_object(*r).ok().and_then(|o| o.as_array().ok()).map(|a| a.iter().filter_map(|o| o.as_reference().ok()).collect()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn set_fields_array(doc: &mut Document, form: ObjectId, ids: Vec<ObjectId>) -> XResult<()> {
    doc.get_dictionary_mut(form).map_err(e)?.set("Fields", ids.into_iter().map(Object::Reference).collect::<Vec<_>>());
    Ok(())
}

fn str_of(o: &Object) -> String {
    match o {
        Object::String(..) => lopdf::decode_text_string(o).unwrap_or_default(),
        Object::Name(n) => String::from_utf8_lossy(n).into_owned(),
        Object::Integer(i) => i.to_string(),
        Object::Real(r) => r.to_string(),
        _ => String::new(),
    }
}

/// Fully qualified name of a field dictionary.
pub(crate) fn full_name(doc: &Document, mut id: ObjectId) -> String {
    let mut parts = Vec::new();
    for _ in 0..32 {
        let Ok(d) = doc.get_dictionary(id) else { break };
        if let Ok(t) = d.get(b"T") {
            parts.push(str_of(t));
        }
        match d.get(b"Parent").and_then(Object::as_reference) {
            Ok(p) => id = p,
            Err(_) => break,
        }
    }
    parts.reverse();
    parts.join(".")
}

/// Every terminal field: (field id, its widget ids).
fn terminal_fields(doc: &Document) -> Vec<(ObjectId, Vec<ObjectId>)> {
    let mut out = Vec::new();
    let Ok(cat) = catalog(doc) else { return out };
    let Some(form) = doc.get_dictionary(cat).ok().and_then(|c| c.get(b"AcroForm").ok().cloned()) else { return out };
    let form = match form {
        Object::Reference(r) => doc.get_dictionary(r).ok().cloned(),
        Object::Dictionary(d) => Some(d),
        _ => None,
    };
    let roots: Vec<ObjectId> = match form.as_ref().and_then(|f| f.get(b"Fields").ok()) {
        Some(Object::Array(a)) => a.iter().filter_map(|o| o.as_reference().ok()).collect(),
        _ => Vec::new(),
    };
    fn walk(doc: &Document, id: ObjectId, out: &mut Vec<(ObjectId, Vec<ObjectId>)>, depth: usize) {
        let Ok(d) = doc.get_dictionary(id) else { return };
        let kids: Vec<ObjectId> = match d.get(b"Kids") {
            Ok(Object::Array(a)) => a.iter().filter_map(|o| o.as_reference().ok()).collect(),
            _ => Vec::new(),
        };
        // Kids that carry /T are fields; kids without are this field's widgets.
        let (fields, widgets): (Vec<ObjectId>, Vec<ObjectId>) =
            kids.into_iter().partition(|k| doc.get_dictionary(*k).is_ok_and(|kd| kd.has(b"T")));
        if fields.is_empty() || depth > 16 {
            let widgets = if widgets.is_empty() { vec![id] } else { widgets };
            out.push((id, widgets));
        } else {
            for f in fields {
                walk(doc, f, out, depth + 1);
            }
        }
    }
    for r in roots {
        walk(doc, r, &mut out, 0);
    }
    out
}

fn find_field(doc: &Document, name: &str) -> XResult<(ObjectId, Vec<ObjectId>)> {
    terminal_fields(doc).into_iter().find(|(id, _)| full_name(doc, *id) == name).ok_or_else(|| format!("No form field named \"{name}\""))
}

fn widget_page(doc: &Document, widget: ObjectId) -> Option<usize> {
    if let Ok(p) = doc.get_dictionary(widget).and_then(|d| d.get(b"P")).and_then(Object::as_reference) {
        return doc.get_pages().iter().find(|(_, id)| **id == p).map(|(n, _)| *n as usize - 1);
    }
    doc.get_pages().iter().find(|(_, pid)| page_annots(doc, **pid).contains(&widget)).map(|(n, _)| *n as usize - 1)
}

fn rect_of(doc: &Document, id: ObjectId) -> [f32; 4] {
    let n: Vec<f32> = match doc.get_dictionary(id).and_then(|d| d.get(b"Rect")) {
        Ok(Object::Array(a)) => a.iter().filter_map(number).collect(),
        _ => Vec::new(),
    };
    if n.len() == 4 {
        [n[0].min(n[2]), n[1].min(n[3]), n[0].max(n[2]), n[1].max(n[3])]
    } else {
        [0.0; 4]
    }
}

/// Every field with its properties, in /Fields order.
pub fn fields(bytes: &[u8]) -> XResult<Vec<FieldDef>> {
    let doc = load(bytes)?;
    let co = calc_order_ids(&doc);
    let mut out = Vec::new();
    for (id, widgets) in terminal_fields(&doc) {
        let ft = inherited(&doc, id, b"FT").map(|o| str_of(&o)).unwrap_or_default();
        let ff = inherited(&doc, id, b"Ff").and_then(|o| o.as_i64().ok()).unwrap_or(0);
        let kind = match ft.as_str() {
            "Tx" => "Text Field",
            "Btn" if ff & FF_PUSHBUTTON != 0 => "Button",
            "Btn" if ff & FF_RADIO != 0 => "Radio Button",
            "Btn" => "Checkbox",
            "Ch" if ff & FF_COMBO != 0 => "Combo Box",
            "Ch" => "List Box",
            "Sig" => "Digital Signature",
            _ => "Field",
        }
        .to_string();
        let options = match inherited(&doc, id, b"Opt") {
            Some(Object::Array(a)) => a
                .iter()
                .map(|o| match o {
                    Object::Array(pair) => pair.get(1).map(str_of).unwrap_or_default(),
                    o => str_of(o),
                })
                .collect(),
            _ => Vec::new(),
        };
        let d = doc.get_dictionary(id).map_err(e)?;
        let da = inherited(&doc, id, b"DA").map(|o| str_of(&o)).unwrap_or_default();
        let font_size = da.split_whitespace().collect::<Vec<_>>().windows(2).find(|w| w[1] == "Tf").and_then(|w| w[0].parse().ok()).unwrap_or(0.0);
        let calc = co.contains(&id).then(|| calc_of(&doc, id)).flatten();
        let props = FieldProps {
            name: full_name(&doc, id),
            tooltip: d.get(b"TU").map(str_of).unwrap_or_default(),
            required: ff & FF_REQUIRED != 0,
            read_only: ff & FF_READ_ONLY != 0,
            default: inherited(&doc, id, b"DV").map(|o| str_of(&o)).unwrap_or_default(),
            options,
            max_len: inherited(&doc, id, b"MaxLen").and_then(|o| o.as_i64().ok()).unwrap_or(0),
            font_size,
            calc,
        };
        out.push(FieldDef {
            name: props.name.clone(),
            ft,
            kind,
            page: widgets.first().and_then(|w| widget_page(&doc, *w)).unwrap_or(0),
            rect: widgets.first().map(|w| rect_of(&doc, *w)).unwrap_or([0.0; 4]),
            value: inherited(&doc, id, b"V").map(|o| str_of(&o)).unwrap_or_default(),
            props,
        });
    }
    Ok(out)
}

// ------------------------------------------------------------ appearances

fn ap_stream(doc: &mut Document, w: f32, h: f32, content: String, dr: Option<Dictionary>) -> ObjectId {
    let mut res = dr.unwrap_or_default();
    if !res.has(b"Font") {
        res.set("Font", dictionary! {
            "Helv" => dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" },
            "ZaDb" => dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "ZapfDingbats" },
        });
    }
    doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => rect_obj([0.0, 0.0, w, h]), "Resources" => res },
        content.into_bytes(),
    ))
}

const BORDER: &str = "0 G 1 w 0.5 0.5";

/// Normal appearance(s) for a new widget.
fn widget_ap(doc: &mut Document, kind: &NewField, w: f32, h: f32, export: &[u8]) -> Dictionary {
    let border = format!("{BORDER} {} {} re S", w - 1.0, h - 1.0);
    match kind {
        NewField::Checkbox | NewField::Radio { .. } => {
            let radio = matches!(kind, NewField::Radio { .. });
            let s = w.min(h);
            let frame = if radio {
                let r = s / 2.0 - 0.5;
                circle(w / 2.0, h / 2.0, r) + " S"
            } else {
                border.clone()
            };
            let mark = if radio {
                format!("0 g {} f", circle(w / 2.0, h / 2.0, s / 4.0))
            } else {
                // A tick drawn with ZapfDingbats "4".
                let size = s * 0.8;
                format!("BT /ZaDb {size} Tf 0 g {} {} Td (4) Tj ET", (w - size * 0.75) / 2.0, (h - size * 0.7) / 2.0)
            };
            let on = ap_stream(doc, w, h, format!("q 1 g 0 0 {w} {h} re f Q q {frame} Q q {mark} Q"), None);
            let off = ap_stream(doc, w, h, format!("q 1 g 0 0 {w} {h} re f Q q {frame} Q"), None);
            let mut n = Dictionary::new();
            n.set(export.to_vec(), on);
            n.set("Off", off);
            dictionary! { "N" => n }
        }
        NewField::Button { caption, .. } => {
            let size = (h * 0.5).min(12.0);
            let tw = text_width(caption, size, false);
            let s = format!(
                "q 0.85 g 0 0 {w} {h} re f 1 g 1 {} m 1 1 l {} 1 l {} 2 l 2 2 l 2 {} l f 0.5 g {} 1 m {} {} l 1 {} l 2 {} l {} {} l {} 2 l f Q q {border} Q BT /Helv {size} Tf 0 g {} {} Td ({}) Tj ET",
                h - 1.0, w - 1.0, w - 2.0, h - 2.0, w - 1.0, w - 1.0, h - 1.0, h - 1.0, h - 2.0, w - 2.0, h - 2.0, w - 2.0,
                (w - tw) / 2.0, (h - size * 0.7) / 2.0, pdf_literal(caption),
            );
            let n = ap_stream(doc, w, h, s, None);
            dictionary! { "N" => n }
        }
        NewField::Combo { .. } => {
            let a = h * 0.3;
            let s = format!(
                "q 1 g 0 0 {w} {h} re f Q q {border} Q q 0.9 g {} 1 {} {} re f 0 g {} {} m {} {} l {} {} l f Q",
                w - h, h - 1.0, h - 2.0,
                w - h / 2.0 - a / 2.0, h / 2.0 + a / 3.0, w - h / 2.0 + a / 2.0, h / 2.0 + a / 3.0, w - h / 2.0, h / 2.0 - a / 3.0,
            );
            let n = ap_stream(doc, w, h, s, None);
            dictionary! { "N" => n }
        }
        _ => {
            let n = ap_stream(doc, w, h, format!("q 1 g 0 0 {w} {h} re f Q q {border} Q"), None);
            dictionary! { "N" => n }
        }
    }
}

/// Bézier circle path (4 arcs).
fn circle(cx: f32, cy: f32, r: f32) -> String {
    let k = 0.5523 * r;
    format!(
        "{} {cy} m {} {} {} {} {cx} {} c {} {} {} {} {} {cy} c {} {} {} {} {cx} {} c {} {} {} {} {} {cy} c",
        cx + r, cx + r, cy + k, cx + k, cy + r, cy + r,
        cx - k, cy + r, cx - r, cy + k, cx - r,
        cx - r, cy - k, cx - k, cy - r, cy - r,
        cx + k, cy - r, cx + r, cy - k, cx + r,
    )
}

fn sanitize_name(name: &str) -> String {
    // Periods separate hierarchy levels in field names.
    name.trim().replace('.', "_")
}

/// Forms › Text Field, Checkbox, …: a new field and widget at `rect` on `page`.
/// Radio buttons with the same name join one group.
pub fn add_field(bytes: &[u8], page: usize, rect: [f32; 4], name: &str, kind: &NewField) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let pid = page_id(&doc, page)?;
    let form = acroform(&mut doc)?;
    let name = sanitize_name(name);
    if name.is_empty() {
        return Err("Enter a field name".into());
    }
    let existing = terminal_fields(&doc).into_iter().find(|(id, _)| full_name(&doc, *id) == name);
    let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);

    let export: Vec<u8> = match kind {
        NewField::Radio { export } if !export.trim().is_empty() => export.trim().replace(' ', "_").into_bytes(),
        NewField::Radio { .. } => format!("Choice{}", existing.as_ref().map_or(1, |(_, w)| w.len() + 1)).into_bytes(),
        _ => b"Yes".to_vec(),
    };
    let ap = widget_ap(&mut doc, kind, w, h, &export);
    let mut widget = dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "Rect" => rect_obj(rect), "P" => pid, "F" => 4,
        "MK" => dictionary! { "BC" => vec![Object::Real(0.0)], "BG" => vec![Object::Real(1.0)] },
        "AP" => ap,
    };

    if let NewField::Radio { .. } = kind {
        widget.set("AS", "Off");
        widget.get_mut(b"MK").ok().and_then(|m| m.as_dict_mut().ok()).map(|m| m.set("CA", Object::string_literal("l")));
        if let Some((parent, _)) = existing {
            let ff = inherited(&doc, parent, b"Ff").and_then(|o| o.as_i64().ok()).unwrap_or(0);
            if ff & FF_RADIO == 0 {
                return Err(format!("A field named \"{name}\" already exists"));
            }
            widget.set("Parent", parent);
            let wid = doc.add_object(widget);
            let p = doc.get_dictionary_mut(parent).map_err(e)?;
            let mut kids = match p.get(b"Kids") {
                Ok(Object::Array(a)) => a.clone(),
                _ => Vec::new(),
            };
            kids.push(wid.into());
            p.set("Kids", kids);
            push_annot(&mut doc, pid, wid)?;
            return save(&mut doc);
        }
        let parent = doc.new_object_id();
        widget.set("Parent", parent);
        let wid = doc.add_object(widget);
        doc.objects.insert(
            parent,
            Object::Dictionary(dictionary! {
                "FT" => "Btn", "T" => text_string(&name), "Ff" => FF_RADIO | FF_NO_TOGGLE_OFF, "V" => "Off", "Kids" => vec![Object::Reference(wid)],
            }),
        );
        push_annot(&mut doc, pid, wid)?;
        let mut all = fields_array(&doc, form);
        all.push(parent);
        set_fields_array(&mut doc, form, all)?;
        return save(&mut doc);
    }

    if existing.is_some() {
        return Err(format!("A field named \"{name}\" already exists"));
    }
    widget.set("T", text_string(&name));
    match kind {
        NewField::Text { multiline } => {
            widget.set("FT", "Tx");
            widget.set("DA", Object::string_literal("/Helv 0 Tf 0 g"));
            if *multiline {
                widget.set("Ff", FF_MULTILINE);
            }
        }
        NewField::Checkbox => {
            widget.set("FT", "Btn");
            widget.set("V", "Off");
            widget.set("AS", "Off");
            widget.get_mut(b"MK").ok().and_then(|m| m.as_dict_mut().ok()).map(|m| m.set("CA", Object::string_literal("4")));
        }
        NewField::Combo { options, editable } | NewField::List { options, multi: editable } => {
            let combo = matches!(kind, NewField::Combo { .. });
            widget.set("FT", "Ch");
            let mut ff = if combo { FF_COMBO } else { 0 };
            if *editable {
                ff |= if combo { FF_EDIT } else { FF_MULTISELECT };
            }
            widget.set("Ff", ff);
            widget.set("Opt", options.iter().map(|o| text_string(o)).collect::<Vec<_>>());
            widget.set("DA", Object::string_literal("/Helv 0 Tf 0 g"));
        }
        NewField::Button { caption, action } => {
            widget.set("FT", "Btn");
            widget.set("Ff", FF_PUSHBUTTON);
            widget.get_mut(b"MK").ok().and_then(|m| m.as_dict_mut().ok()).map(|m| {
                m.set("CA", text_string(caption));
                m.set("BG", vec![Object::Real(0.85)]);
            });
            widget.set("H", "P");
            let a = match action {
                ButtonAction::ResetForm => dictionary! { "S" => "ResetForm" },
                ButtonAction::Print => dictionary! { "S" => "Named", "N" => "Print" },
                ButtonAction::OpenUrl(u) => dictionary! { "S" => "URI", "URI" => Object::string_literal(u.as_str()) },
                ButtonAction::Submit(u) => dictionary! {
                    "S" => "SubmitForm",
                    "F" => dictionary! { "FS" => "URL", "F" => Object::string_literal(u.as_str()) },
                    "Flags" => 4,
                },
            };
            widget.set("A", a);
        }
        NewField::Signature => {
            widget.set("FT", "Sig");
        }
        NewField::Radio { .. } => unreachable!(),
    }
    let wid = doc.add_object(widget);
    push_annot(&mut doc, pid, wid)?;
    let mut all = fields_array(&doc, form);
    all.push(wid);
    set_fields_array(&mut doc, form, all)?;
    let mut out = save(&mut doc)?;
    if matches!(kind, NewField::Combo { .. } | NewField::List { .. }) {
        out = crate::cos::refresh_text_appearances(&out)?;
    }
    Ok(out)
}

/// Forms › Select Fields › Delete.
pub fn delete_field(bytes: &[u8], name: &str) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let (id, widgets) = find_field(&doc, name)?;
    let form = acroform(&mut doc)?;
    let pages: Vec<ObjectId> = doc.get_pages().values().copied().collect();
    for pid in pages {
        let annots = page_annots(&doc, pid);
        if annots.iter().any(|a| widgets.contains(a)) {
            let kept: Vec<Object> = annots.into_iter().filter(|a| !widgets.contains(a)).map(Object::Reference).collect();
            doc.get_dictionary_mut(pid).map_err(e)?.set("Annots", kept);
        }
    }
    // Detach from the parent or from the top-level list.
    match doc.get_dictionary(id).and_then(|d| d.get(b"Parent")).and_then(Object::as_reference) {
        Ok(parent) => {
            if let Ok(p) = doc.get_dictionary_mut(parent) {
                if let Ok(Object::Array(kids)) = p.get(b"Kids").cloned() {
                    p.set("Kids", kids.into_iter().filter(|k| k.as_reference().ok() != Some(id)).collect::<Vec<_>>());
                }
            }
        }
        Err(_) => {
            let all: Vec<ObjectId> = fields_array(&doc, form).into_iter().filter(|f| *f != id).collect();
            set_fields_array(&mut doc, form, all)?;
        }
    }
    let co: Vec<ObjectId> = calc_order_ids(&doc).into_iter().filter(|c| *c != id).collect();
    set_calc_order_ids(&mut doc, co)?;
    doc.objects.remove(&id);
    for w in widgets {
        doc.objects.remove(&w);
    }
    doc.prune_objects();
    save(&mut doc)
}

/// Forms › field properties: name, tooltip, flags, default, options, length,
/// font size and calculation. `rect` moves/resizes the first widget.
pub fn set_props(bytes: &[u8], old_name: &str, p: &FieldProps, rect: Option<[f32; 4]>) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let (id, widgets) = find_field(&doc, old_name)?;
    let new_name = sanitize_name(&p.name);
    if new_name.is_empty() {
        return Err("Enter a field name".into());
    }
    if new_name != old_name && terminal_fields(&doc).iter().any(|(f, _)| full_name(&doc, *f) == new_name) {
        return Err(format!("A field named \"{new_name}\" already exists"));
    }
    let ft = inherited(&doc, id, b"FT").map(|o| str_of(&o)).unwrap_or_default();
    let ff = inherited(&doc, id, b"Ff").and_then(|o| o.as_i64().ok()).unwrap_or(0);
    {
        let d = doc.get_dictionary_mut(id).map_err(e)?;
        // Only the last name part is stored on this dictionary.
        d.set("T", text_string(new_name.rsplit('.').next().unwrap_or(&new_name)));
        if p.tooltip.is_empty() {
            d.remove(b"TU");
        } else {
            d.set("TU", text_string(&p.tooltip));
        }
        let mut f = ff & !(FF_READ_ONLY | FF_REQUIRED);
        if p.required {
            f |= FF_REQUIRED;
        }
        if p.read_only {
            f |= FF_READ_ONLY;
        }
        d.set("Ff", f);
        if p.default.is_empty() {
            d.remove(b"DV");
        } else {
            d.set("DV", text_string(&p.default));
        }
        if ft == "Ch" {
            d.set("Opt", p.options.iter().map(|o| text_string(o)).collect::<Vec<_>>());
        }
        if ft == "Tx" {
            if p.max_len > 0 {
                d.set("MaxLen", p.max_len);
            } else {
                d.remove(b"MaxLen");
            }
        }
        if ft == "Tx" || ft == "Ch" {
            d.set("DA", Object::string_literal(format!("/Helv {} Tf 0 g", p.font_size.max(0.0))));
        }
    }
    if let (Some(r), Some(w)) = (rect, widgets.first()) {
        let (old, nw, nh) = (rect_of(&doc, *w), r[2] - r[0], r[3] - r[1]);
        doc.get_dictionary_mut(*w).map_err(e)?.set("Rect", rect_obj(r));
        if (old[2] - old[0] - nw).abs() > 0.5 || (old[3] - old[1] - nh).abs() > 0.5 {
            // Resized: scale the appearance box so it still fills the widget.
            if let Ok(Object::Dictionary(ap)) = doc.get_dictionary(*w).and_then(|d| d.get(b"AP")).cloned() {
                let streams: Vec<ObjectId> = ap.iter().flat_map(|(_, v)| match v {
                    Object::Reference(r) => vec![*r],
                    Object::Dictionary(d) => d.iter().filter_map(|(_, s)| s.as_reference().ok()).collect(),
                    _ => vec![],
                }).collect();
                for s in streams {
                    if let Ok(Object::Stream(st)) = doc.get_object_mut(s) {
                        let k = [nw / (old[2] - old[0]).max(1.0), nh / (old[3] - old[1]).max(1.0)];
                        st.dict.set("Matrix", vec![Object::Real(k[0]), 0.into(), 0.into(), Object::Real(k[1]), 0.into(), 0.into()]);
                    }
                }
            }
        }
    }
    // Calculation.
    let mut co = calc_order_ids(&doc);
    match &p.calc {
        Some(c) if !c.fields.is_empty() => {
            let list = c.fields.iter().map(|f| format!("\"{}\"", f.replace('"', "\\\""))).collect::<Vec<_>>().join(", ");
            let js = format!("AFSimple_Calculate(\"{}\", new Array({list}));", c.op);
            let d = doc.get_dictionary_mut(id).map_err(e)?;
            let mut aa = match d.get(b"AA") {
                Ok(Object::Dictionary(a)) => a.clone(),
                _ => Dictionary::new(),
            };
            aa.set("C", dictionary! { "S" => "JavaScript", "JS" => text_string(&js) });
            d.set("AA", aa);
            if !co.contains(&id) {
                co.push(id);
            }
        }
        _ => {
            if let Ok(Object::Dictionary(mut aa)) = doc.get_dictionary(id).and_then(|d| d.get(b"AA")).cloned() {
                aa.remove(b"C");
                doc.get_dictionary_mut(id).map_err(e)?.set("AA", aa);
            }
            co.retain(|c| *c != id);
        }
    }
    set_calc_order_ids(&mut doc, co)?;
    let out = save(&mut doc)?;
    crate::cos::refresh_text_appearances(&out)
}

// ---------------------------------------------------------- calculations

fn calc_order_ids(doc: &Document) -> Vec<ObjectId> {
    let Ok(cat) = catalog(doc) else { return Vec::new() };
    let form = match doc.get_dictionary(cat).ok().and_then(|c| c.get(b"AcroForm").ok()) {
        Some(Object::Reference(r)) => doc.get_dictionary(*r).ok(),
        Some(Object::Dictionary(d)) => Some(d),
        _ => None,
    };
    match form.and_then(|f| f.get(b"CO").ok()) {
        Some(Object::Array(a)) => a.iter().filter_map(|o| o.as_reference().ok()).collect(),
        _ => Vec::new(),
    }
}

fn set_calc_order_ids(doc: &mut Document, ids: Vec<ObjectId>) -> XResult<()> {
    let form = acroform(doc)?;
    let d = doc.get_dictionary_mut(form).map_err(e)?;
    if ids.is_empty() {
        d.remove(b"CO");
    } else {
        d.set("CO", ids.into_iter().map(Object::Reference).collect::<Vec<_>>());
    }
    Ok(())
}

/// The AFSimple_Calculate in a field's calculate action, if any.
fn calc_of(doc: &Document, id: ObjectId) -> Option<Calc> {
    let aa = doc.get_dictionary(id).ok()?.get(b"AA").ok()?;
    let aa = match aa {
        Object::Reference(r) => doc.get_dictionary(*r).ok()?,
        Object::Dictionary(d) => d,
        _ => return None,
    };
    let c = match aa.get(b"C").ok()? {
        Object::Reference(r) => doc.get_dictionary(*r).ok()?,
        Object::Dictionary(d) => d,
        _ => return None,
    };
    let js = match c.get(b"JS").ok()? {
        Object::Reference(r) => match doc.get_object(*r).ok()? {
            Object::Stream(s) => String::from_utf8_lossy(&s.decompressed_content().unwrap_or_else(|_| s.content.clone())).into_owned(),
            o => str_of(o),
        },
        o => str_of(o),
    };
    let rest = js.split("AFSimple_Calculate(").nth(1)?;
    let op = rest.split('"').nth(1)?.to_string();
    let arr = rest.split("Array(").nth(1)?.split(')').next()?;
    let fields = arr.split(',').map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string()).filter(|s| !s.is_empty()).collect();
    Some(Calc { op, fields })
}

/// Forms › Calculation Order: names of calculated fields, in order.
pub fn calc_order(bytes: &[u8]) -> XResult<Vec<String>> {
    let doc = load(bytes)?;
    Ok(calc_order_ids(&doc).into_iter().map(|id| full_name(&doc, id)).collect())
}

pub fn set_calc_order(bytes: &[u8], names: &[String]) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let ids = names.iter().map(|n| find_field(&doc, n).map(|f| f.0)).collect::<XResult<Vec<_>>>()?;
    set_calc_order_ids(&mut doc, ids)?;
    save(&mut doc)
}

fn parse_num(s: &str) -> f64 {
    s.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect::<String>().parse().unwrap_or(0.0)
}

/// Runs every simple calculation (sum, product, average, min, max) in
/// calculation order, as a viewer with JavaScript would. Returns the new
/// bytes and whether any value changed.
pub fn recalculate(bytes: &[u8]) -> XResult<(Vec<u8>, bool)> {
    let mut doc = load(bytes)?;
    let order = calc_order_ids(&doc);
    if order.is_empty() {
        return Ok((bytes.to_vec(), false));
    }
    let mut changed = false;
    for id in order {
        let Some(c) = calc_of(&doc, id) else { continue };
        let vals: Vec<f64> = c
            .fields
            .iter()
            .filter_map(|n| find_field(&doc, n).ok())
            .map(|(f, _)| inherited(&doc, f, b"V").map(|o| parse_num(&str_of(&o))).unwrap_or(0.0))
            .collect();
        if vals.is_empty() {
            continue;
        }
        let r = match c.op.as_str() {
            "PRD" => vals.iter().product(),
            "AVG" => vals.iter().sum::<f64>() / vals.len() as f64,
            "MIN" => vals.iter().copied().fold(f64::INFINITY, f64::min),
            "MAX" => vals.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            _ => vals.iter().sum(),
        };
        let text = if (r - r.round()).abs() < 1e-9 { format!("{}", r.round() as i64) } else { format!("{r:.2}") };
        let cur = inherited(&doc, id, b"V").map(|o| str_of(&o)).unwrap_or_default();
        if cur != text {
            doc.get_dictionary_mut(id).map_err(e)?.set("V", text_string(&text));
            changed = true;
        }
    }
    if !changed {
        return Ok((bytes.to_vec(), false));
    }
    let out = save(&mut doc)?;
    Ok((crate::cos::refresh_text_appearances(&out)?, true))
}

// ------------------------------------------------------------- tab order

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabOrder {
    Row,
    Column,
    Structure,
}

/// Forms › Tab Order: sets /Tabs and sorts each page's widgets to match, so
/// Tab moves through the fields in that order.
pub fn set_tab_order(bytes: &[u8], order: TabOrder) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let pages: Vec<ObjectId> = doc.get_pages().values().copied().collect();
    for pid in pages {
        let mut annots = page_annots(&doc, pid);
        let is_widget = |doc: &Document, a: ObjectId| doc.get_dictionary(a).ok().and_then(|d| d.get(b"Subtype").ok()).and_then(|s| s.as_name().ok()) == Some(b"Widget".as_slice());
        let rects: std::collections::HashMap<ObjectId, [f32; 4]> = annots.iter().map(|a| (*a, rect_of(&doc, *a))).collect();
        if order != TabOrder::Structure {
            // Widgets sorted among themselves; other annotations keep their slots.
            let mut widgets: Vec<ObjectId> = annots.iter().copied().filter(|a| is_widget(&doc, *a)).collect();
            widgets.sort_by(|a, b| {
                let (ra, rb) = (rects[a], rects[b]);
                let row = |r: [f32; 4]| (-(r[3] / 6.0).round() as i64, r[0] as i64);
                let col = |r: [f32; 4]| ((r[0] / 6.0).round() as i64, -r[3] as i64);
                if order == TabOrder::Row { row(ra).cmp(&row(rb)) } else { col(ra).cmp(&col(rb)) }
            });
            let mut it = widgets.into_iter();
            for a in annots.iter_mut() {
                if is_widget(&doc, *a) {
                    *a = it.next().unwrap_or(*a);
                }
            }
        }
        let tabs = match order {
            TabOrder::Row => "R",
            TabOrder::Column => "C",
            TabOrder::Structure => "S",
        };
        let d = doc.get_dictionary_mut(pid).map_err(e)?;
        d.set("Tabs", tabs);
        if !annots.is_empty() {
            d.set("Annots", annots.into_iter().map(Object::Reference).collect::<Vec<_>>());
        }
    }
    save(&mut doc)
}

// ------------------------------------------------------------ JavaScript

fn js_names_tree(doc: &Document) -> Vec<(String, ObjectId)> {
    let Ok(cat) = catalog(doc) else { return Vec::new() };
    let names = match doc.get_dictionary(cat).ok().and_then(|c| c.get(b"Names").ok()) {
        Some(Object::Reference(r)) => doc.get_dictionary(*r).ok(),
        Some(Object::Dictionary(d)) => Some(d),
        _ => None,
    };
    let tree = match names.and_then(|n| n.get(b"JavaScript").ok()) {
        Some(Object::Reference(r)) => doc.get_dictionary(*r).ok(),
        Some(Object::Dictionary(d)) => Some(d),
        _ => None,
    };
    let mut out = Vec::new();
    if let Some(Ok(Object::Array(a))) = tree.map(|t| t.get(b"Names")) {
        for pair in a.chunks(2) {
            if let [k, Object::Reference(v)] = pair {
                out.push((str_of(k), *v));
            }
        }
    }
    out
}

/// Forms › JavaScript: the document-level scripts as (name, code).
pub fn doc_scripts(bytes: &[u8]) -> XResult<Vec<(String, String)>> {
    let doc = load(bytes)?;
    Ok(js_names_tree(&doc)
        .into_iter()
        .map(|(name, id)| {
            let code = doc
                .get_dictionary(id)
                .ok()
                .and_then(|d| d.get(b"JS").ok())
                .map(|js| match js {
                    Object::Reference(r) => match doc.get_object(*r) {
                        Ok(Object::Stream(s)) => String::from_utf8_lossy(&s.decompressed_content().unwrap_or_else(|_| s.content.clone())).into_owned(),
                        Ok(o) => str_of(o),
                        Err(_) => String::new(),
                    },
                    o => str_of(o),
                })
                .unwrap_or_default();
            (name, code)
        })
        .collect())
}

pub fn set_doc_scripts(bytes: &[u8], scripts: &[(String, String)]) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    let cat = catalog(&doc)?;
    let mut names = match doc.get_dictionary(cat).map_err(e)?.get(b"Names").ok().cloned() {
        Some(Object::Reference(r)) => doc.get_dictionary(r).map_err(e)?.clone(),
        Some(Object::Dictionary(d)) => d,
        _ => Dictionary::new(),
    };
    if scripts.is_empty() {
        names.remove(b"JavaScript");
    } else {
        let mut sorted: Vec<&(String, String)> = scripts.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        let mut arr = Vec::new();
        for (name, code) in sorted {
            let stream = doc.add_object(Stream::new(Dictionary::new(), code.as_bytes().to_vec()));
            let action = doc.add_object(dictionary! { "S" => "JavaScript", "JS" => stream });
            arr.push(text_string(name));
            arr.push(action.into());
        }
        names.set("JavaScript", dictionary! { "Names" => arr });
    }
    doc.get_dictionary_mut(cat).map_err(e)?.set("Names", names);
    save(&mut doc)
}

// --------------------------------------------------------------- data

/// Field values as (name, value), for export.
pub fn values(bytes: &[u8]) -> XResult<Vec<(String, String)>> {
    Ok(fields(bytes)?.into_iter().filter(|f| f.kind != "Button" && f.kind != "Digital Signature").map(|f| (f.name, f.value)).collect())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Forms › Export › XFDF.
pub fn export_xfdf(bytes: &[u8], pdf_name: &str) -> XResult<String> {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xfdf xmlns=\"http://ns.adobe.com/xfdf/\" xml:space=\"preserve\">\n<fields>\n");
    for (n, v) in values(bytes)? {
        s += &format!("<field name=\"{}\"><value>{}</value></field>\n", xml_escape(&n), xml_escape(&v));
    }
    s += &format!("</fields>\n<f href=\"{}\"/>\n</xfdf>\n", xml_escape(pdf_name));
    Ok(s)
}

/// Forms › Export › FDF.
pub fn export_fdf(bytes: &[u8], pdf_name: &str) -> XResult<Vec<u8>> {
    let mut s = String::from("%FDF-1.2\n1 0 obj\n<< /FDF << /Fields [\n");
    for (n, v) in values(bytes)? {
        s += &format!("<< /T ({}) /V ({}) >>\n", pdf_literal(&n), pdf_literal(&v));
    }
    s += &format!("] /F ({}) >> >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n", pdf_literal(pdf_name));
    Ok(s.into_bytes())
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Forms › Export › CSV: a header row of names and one row of values.
pub fn export_csv(bytes: &[u8]) -> XResult<String> {
    let v = values(bytes)?;
    let head = v.iter().map(|(n, _)| csv_cell(n)).collect::<Vec<_>>().join(",");
    let row = v.iter().map(|(_, x)| csv_cell(x)).collect::<Vec<_>>().join(",");
    Ok(format!("{head}\n{row}\n"))
}

pub fn parse_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// Reads (name, value) pairs from XFDF, FDF or CSV data.
pub fn parse_form_data(data: &[u8]) -> XResult<Vec<(String, String)>> {
    let text = String::from_utf8_lossy(data);
    if text.contains("<xfdf") {
        let mut out = Vec::new();
        for part in text.split("<field ").skip(1) {
            let name = part.split("name=\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or_default();
            let value = part.split("<value>").nth(1).and_then(|s| s.split("</value>").next()).unwrap_or_default();
            out.push((xml_unescape(name), xml_unescape(value)));
        }
        return Ok(out);
    }
    if text.starts_with("%FDF") {
        let mut out = Vec::new();
        for part in text.split("/T").skip(1) {
            let lit = |s: &str| -> Option<String> {
                let s = s.trim_start();
                if let Some(rest) = s.strip_prefix('(') {
                    let mut v = String::new();
                    let mut chars = rest.chars();
                    while let Some(c) = chars.next() {
                        match c {
                            '\\' => v.extend(chars.next()),
                            ')' => return Some(v),
                            c => v.push(c),
                        }
                    }
                    None
                } else {
                    s.strip_prefix('/').map(|n| n.split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("").to_string())
                }
            };
            let Some(name) = lit(part) else { continue };
            let value = part.split("/V").nth(1).and_then(lit).unwrap_or_default();
            out.push((name, value));
        }
        return Ok(out);
    }
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let (Some(head), Some(row)) = (lines.next(), lines.next()) else {
        return Err("The file holds no form data (expected XFDF, FDF or CSV with a header row)".into());
    };
    Ok(parse_csv_line(head).into_iter().zip(parse_csv_line(row)).collect())
}

/// Forms › Import: sets the named fields' values.
pub fn import_values(bytes: &[u8], data: &[(String, String)]) -> XResult<(Vec<u8>, usize)> {
    let mut doc = load(bytes)?;
    let mut n = 0;
    for (name, value) in data {
        let Ok((id, widgets)) = find_field(&doc, name) else { continue };
        let ft = inherited(&doc, id, b"FT").map(|o| str_of(&o)).unwrap_or_default();
        if ft == "Btn" {
            let on = !(value.is_empty() || value.eq_ignore_ascii_case("off") || value == "0" || value.eq_ignore_ascii_case("false"));
            let mut chosen: Option<Vec<u8>> = None;
            for w in &widgets {
                let states: Vec<Vec<u8>> = match doc.get_dictionary(*w).ok().and_then(|d| d.get(b"AP").ok()).cloned() {
                    Some(Object::Dictionary(ap)) => match ap.get(b"N") {
                        Ok(Object::Dictionary(nd)) => nd.iter().map(|(k, _)| k.clone()).filter(|k| k.as_slice() != b"Off").collect(),
                        _ => vec![b"Yes".to_vec()],
                    },
                    _ => vec![b"Yes".to_vec()],
                };
                let state = states.first().cloned().unwrap_or_else(|| b"Yes".to_vec());
                // Radio: the button whose export value matches; checkbox: any "on" value.
                let pick = if widgets.len() > 1 { state.as_slice() == value.as_bytes() } else { on };
                let s = if pick { state.clone() } else { b"Off".to_vec() };
                if pick {
                    chosen = Some(state);
                }
                doc.get_dictionary_mut(*w).map_err(e)?.set("AS", Object::Name(s));
            }
            doc.get_dictionary_mut(id).map_err(e)?.set("V", Object::Name(chosen.unwrap_or_else(|| b"Off".to_vec())));
        } else {
            doc.get_dictionary_mut(id).map_err(e)?.set("V", text_string(value));
        }
        n += 1;
    }
    let out = save(&mut doc)?;
    let out = crate::cos::refresh_text_appearances(&out)?;
    Ok((recalculate(&out)?.0, n))
}

/// Forms › Reset: every field back to its default (or empty / unticked).
pub fn reset_form(bytes: &[u8]) -> XResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    for (id, widgets) in terminal_fields(&doc) {
        let ft = inherited(&doc, id, b"FT").map(|o| str_of(&o)).unwrap_or_default();
        let dv = inherited(&doc, id, b"DV");
        let d = doc.get_dictionary_mut(id).map_err(e)?;
        match (ft.as_str(), dv) {
            ("Btn", _) => {
                d.set("V", "Off");
                for w in widgets {
                    if let Ok(wd) = doc.get_dictionary_mut(w) {
                        if wd.has(b"AS") {
                            wd.set("AS", "Off");
                        }
                    }
                }
            }
            ("Sig", _) => {}
            (_, Some(v)) => d.set("V", v),
            _ => {
                d.remove(b"V");
                if let Ok(wd) = doc.get_dictionary_mut(id) {
                    wd.remove(b"AP");
                }
            }
        }
    }
    let out = save(&mut doc)?;
    crate::cos::refresh_text_appearances(&out)
}

/// Convert › Form Extract: one CSV row per PDF with every field's value.
pub fn extract_to_csv(files: &[(String, Vec<u8>)]) -> XResult<String> {
    let mut names: Vec<String> = Vec::new();
    let mut rows: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for (file, bytes) in files {
        let v = values(bytes).map_err(|err| format!("{file}: {err}"))?;
        for (n, _) in &v {
            if !names.contains(n) {
                names.push(n.clone());
            }
        }
        rows.push((file.clone(), v));
    }
    let mut s = String::from("File");
    for n in &names {
        s += &format!(",{}", csv_cell(n));
    }
    s.push('\n');
    for (file, v) in rows {
        s += &csv_cell(&file);
        for n in &names {
            let val = v.iter().find(|(k, _)| k == n).map(|(_, x)| x.as_str()).unwrap_or("");
            s += &format!(",{}", csv_cell(val));
        }
        s.push('\n');
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank() -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages = doc.new_object_id();
        let page = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()] });
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        save(&mut doc).unwrap()
    }

    #[test]
    fn create_fill_calculate_export() {
        let b = blank();
        let b = add_field(&b, 0, [100.0, 700.0, 200.0, 720.0], "qty", &NewField::Text { multiline: false }).unwrap();
        let b = add_field(&b, 0, [100.0, 670.0, 200.0, 690.0], "price", &NewField::Text { multiline: false }).unwrap();
        let b = add_field(&b, 0, [100.0, 640.0, 200.0, 660.0], "total", &NewField::Text { multiline: false }).unwrap();
        let b = add_field(&b, 0, [100.0, 610.0, 115.0, 625.0], "agree", &NewField::Checkbox).unwrap();
        let b = add_field(&b, 0, [100.0, 580.0, 115.0, 595.0], "size", &NewField::Radio { export: "S".into() }).unwrap();
        let b = add_field(&b, 0, [130.0, 580.0, 145.0, 595.0], "size", &NewField::Radio { export: "L".into() }).unwrap();
        let b = add_field(&b, 0, [100.0, 540.0, 250.0, 560.0], "city", &NewField::Combo { options: vec!["Jakarta".into(), "Bandung".into()], editable: false }).unwrap();
        assert!(add_field(&b, 0, [0.0, 0.0, 10.0, 10.0], "qty", &NewField::Checkbox).is_err());

        let all = fields(&b).unwrap();
        let names: Vec<&str> = all.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["qty", "price", "total", "agree", "size", "city"]);
        assert_eq!(all[4].kind, "Radio Button");

        let mut p = all[2].props.clone();
        p.calc = Some(Calc { op: "PRD".into(), fields: vec!["qty".into(), "price".into()] });
        p.read_only = true;
        let b = set_props(&b, "total", &p, None).unwrap();
        assert_eq!(calc_order(&b).unwrap(), vec!["total".to_string()]);

        let (b, n) = import_values(&b, &[("qty".into(), "3".into()), ("price".into(), "2.5".into()), ("agree".into(), "Yes".into()), ("size".into(), "L".into())]).unwrap();
        assert_eq!(n, 4);
        let v = values(&b).unwrap();
        let get = |k: &str| v.iter().find(|(n, _)| n == k).map(|(_, x)| x.clone()).unwrap();
        assert_eq!(get("total"), "7.50");
        assert_eq!(get("agree"), "Yes");
        assert_eq!(get("size"), "L");

        let xfdf = export_xfdf(&b, "x.pdf").unwrap();
        assert_eq!(parse_form_data(xfdf.as_bytes()).unwrap().iter().find(|(k, _)| k == "qty").unwrap().1, "3");
        let fdf = export_fdf(&b, "x.pdf").unwrap();
        assert_eq!(parse_form_data(&fdf).unwrap().iter().find(|(k, _)| k == "price").unwrap().1, "2.5");
        let csv = export_csv(&b).unwrap();
        assert!(csv.starts_with("qty,price,total"), "{csv}");

        let b = reset_form(&b).unwrap();
        assert_eq!(values(&b).unwrap().iter().find(|(k, _)| k == "agree").unwrap().1, "Off");
        let b = delete_field(&b, "city").unwrap();
        assert_eq!(fields(&b).unwrap().len(), 5);
    }

    #[test]
    fn scripts_and_tab_order() {
        let b = blank();
        let b = add_field(&b, 0, [300.0, 700.0, 400.0, 720.0], "right", &NewField::Text { multiline: false }).unwrap();
        let b = add_field(&b, 0, [100.0, 700.0, 200.0, 720.0], "left", &NewField::Text { multiline: false }).unwrap();
        let b = add_field(&b, 0, [100.0, 600.0, 200.0, 620.0], "below", &NewField::Text { multiline: false }).unwrap();
        let b = set_tab_order(&b, TabOrder::Row).unwrap();
        let doc = load(&b).unwrap();
        let order: Vec<String> = page_annots(&doc, page_id(&doc, 0).unwrap()).into_iter().map(|a| full_name(&doc, a)).collect();
        assert_eq!(order, ["left", "right", "below"]);
        let b = set_tab_order(&b, TabOrder::Column).unwrap();
        let doc = load(&b).unwrap();
        let order: Vec<String> = page_annots(&doc, page_id(&doc, 0).unwrap()).into_iter().map(|a| full_name(&doc, a)).collect();
        assert_eq!(order, ["left", "below", "right"]);

        let b = set_doc_scripts(&b, &[("init".into(), "app.alert('hi');".into())]).unwrap();
        assert_eq!(doc_scripts(&b).unwrap(), vec![("init".to_string(), "app.alert('hi');".to_string())]);
        let b = set_doc_scripts(&b, &[]).unwrap();
        assert!(doc_scripts(&b).unwrap().is_empty());
    }

    #[test]
    fn form_extract_csv() {
        let a = add_field(&blank(), 0, [100.0, 700.0, 200.0, 720.0], "name", &NewField::Text { multiline: false }).unwrap();
        let (a, _) = import_values(&a, &[("name".into(), "Budi, S.".into())]).unwrap();
        let csv = extract_to_csv(&[("a.pdf".into(), a)]).unwrap();
        assert_eq!(csv, "File,name\na.pdf,\"Budi, S.\"\n");
    }
}
