//! Thin document layer over PDFium: loading, rendering, coordinate mapping,
//! undo/redo snapshots and every editing operation the UI exposes.

use std::path::{Path, PathBuf};

use pdfium_render::prelude::*;

pub type PResult<T> = Result<T, PdfiumError>;

mod ext;
pub use ext::{Corner, Line, Word};

const UNDO_LIMIT: usize = 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Markup {
    Highlight,
    Underline,
    Strikeout,
    Squiggly,
}

#[derive(Clone, Debug)]
pub struct OutlineItem {
    pub title: String,
    pub page: Option<usize>,
    pub depth: usize,
}

#[derive(Clone, Debug)]
pub struct AnnotInfo {
    pub page: usize,
    pub index: usize,
    pub kind: String,
    pub contents: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Text { value: String, multiline: bool },
    Checkbox { checked: bool },
    Radio { checked: bool },
    /// Combo or list box.
    Choice { value: Option<String>, options: Vec<String> },
    /// Push buttons, signature fields and anything unknown: shown read-only.
    Other { kind: String, value: Option<String> },
}

/// An interactive form field (widget annotation) on a page.
#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub annot: usize,
    pub name: String,
    pub kind: FieldKind,
}

/// An existing text object on a page, for "Edit Text".
#[derive(Clone, Debug)]
pub struct TextObjInfo {
    pub index: usize,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct SearchHit {
    pub page: usize,
    pub rects: Vec<PdfRect>,
    /// Set for a match in a comment's text (Search › Include Comments).
    pub comment: Option<String>,
}

/// What `apply_redactions` removed or rewrote.
#[derive(Clone, Copy, Debug, Default)]
pub struct RedactReport {
    pub chars: usize,
    pub objects: usize,
    pub images: usize,
    pub annots: usize,
    /// Form XObjects only partly under a mark, flattened to an image with the
    /// marked area painted over.
    pub rasterized_forms: usize,
    /// Partly covered form XObjects on rotated pages; left as is.
    pub skipped_forms: usize,
}

/// A glyph is redacted once this share of its box lies under a mark
/// (the same rule as Nitro's `CRedaction::RedactText`).
const REDACT_CHAR_OVERLAP: f32 = 0.25;

/// Render resolution for OCR; Windows OCR reads 300 dpi scans well.
const OCR_DPI: f32 = 300.0;
/// Second, coarser OCR pass; see ocr::merge_passes.
pub const OCR_SECOND_DPI: f32 = 108.0;
const OCR_MIN_CHARS: usize = 16;

pub struct Doc {
    pdfium: &'static Pdfium,
    pub doc: PdfDocument<'static>,
    pub path: Option<PathBuf>,
    pub title: String,
    /// Displayed page sizes in points (already accounts for /Rotate).
    pub sizes: Vec<(f32, f32)>,
    pub outline: Vec<OutlineItem>,
    /// Bumped on every content change so the UI can drop stale textures.
    pub revision: u64,
    pub dirty: bool,
    /// Pending redaction areas (page, PDF-space rect), applied by `apply_redactions`.
    pub redact_marks: Vec<(usize, PdfRect)>,
    /// The file's bytes as on disk, while unmodified; signing appends to these
    /// so existing signatures stay valid.
    source: Option<Vec<u8>>,
    password: Option<String>,
    /// Review › Hide Comments turns this off.
    pub show_annotations: bool,
    /// View › Rotate View: clockwise quarter turns applied to the display
    /// only; the file is not changed (Nitro's "Temporarily Rotate").
    pub view_rotation: u8,
    /// Redactions were applied and not yet saved: Save asks for a new file
    /// name ("..._redacted.pdf") so the original stays intact, as in Nitro.
    pub redacted: bool,
    undo: Vec<Vec<u8>>,
    redo: Vec<Vec<u8>>,
}

impl Doc {
    pub fn open(pdfium: &'static Pdfium, path: &Path, password: Option<&str>) -> PResult<Self> {
        let bytes = std::fs::read(path).map_err(PdfiumError::IoError)?;
        // Load from memory so the file is not locked and "Save" can overwrite it.
        let (doc, cert_secured) = match pdfium.load_pdf_from_byte_vec(bytes.clone(), password) {
            Ok(d) => (d, false),
            // PDFium has no public-key security handler: open it with the user's digital ID.
            Err(_) if crate::security::is_certificate_encrypted(&bytes) => {
                let plain = crate::security::decrypt_with_certificate(&bytes).map_err(io_err)?;
                (pdfium.load_pdf_from_byte_vec(plain, None)?, true)
            }
            Err(err) => return Err(err),
        };
        let title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".into());
        let mut d = Self::from_doc(pdfium, doc, Some(path.to_path_buf()), title);
        d.password = password.map(str::to_string);
        if password.is_none() && !cert_secured {
            d.source = Some(bytes);
        }
        Ok(d)
    }

    pub fn from_doc(
        pdfium: &'static Pdfium,
        doc: PdfDocument<'static>,
        path: Option<PathBuf>,
        title: String,
    ) -> Self {
        let mut d = Self {
            pdfium,
            doc,
            path,
            title,
            sizes: Vec::new(),
            outline: Vec::new(),
            revision: 0,
            dirty: false,
            redact_marks: Vec::new(),
            source: None,
            password: None,
            show_annotations: true,
            view_rotation: 0,
            redacted: false,
            undo: Vec::new(),
            redo: Vec::new(),
        };
        d.refresh();
        d
    }

    pub fn page_count(&self) -> usize {
        self.sizes.len()
    }

    fn refresh(&mut self) {
        self.sizes = self
            .doc
            .pages()
            .iter()
            .map(|p| (p.width().value, p.height().value))
            .map(|(w, h)| if self.view_rotation % 2 == 1 { (h, w) } else { (w, h) })
            .collect();
        self.outline = read_outline(&self.doc);
        self.revision += 1;
    }

    // ---------------------------------------------------------------- undo

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn snapshot(&mut self) -> PResult<()> {
        let bytes = self.doc.save_to_bytes()?;
        self.undo.push(bytes);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        Ok(())
    }

    fn reload(&mut self, bytes: Vec<u8>) -> PResult<()> {
        self.doc = self.pdfium.load_pdf_from_byte_vec(bytes, self.password.as_deref())?;
        self.redact_marks.clear();
        self.source = None;
        self.refresh();
        Ok(())
    }

    /// Bytes to sign: the untouched file when possible (so earlier signatures
    /// survive the incremental update), otherwise the current state.
    pub fn signing_bytes(&self) -> PResult<Vec<u8>> {
        match &self.source {
            Some(b) if !self.dirty => Ok(b.clone()),
            _ => self.doc.save_to_bytes(),
        }
    }

    pub fn undo(&mut self) -> PResult<()> {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(self.doc.save_to_bytes()?);
            self.reload(prev)?;
            self.dirty = true;
        }
        Ok(())
    }

    pub fn redo(&mut self) -> PResult<()> {
        if let Some(next) = self.redo.pop() {
            self.undo.push(self.doc.save_to_bytes()?);
            self.reload(next)?;
            self.dirty = true;
        }
        Ok(())
    }

    /// Runs an edit with an undo snapshot; rolls back if the edit fails.
    pub fn edit<F>(&mut self, f: F) -> PResult<()>
    where
        F: FnOnce(&mut PdfDocument<'static>, &'static Pdfium) -> PResult<()>,
    {
        self.snapshot()?;
        match f(&mut self.doc, self.pdfium) {
            Ok(()) => {
                self.dirty = true;
                self.refresh();
                Ok(())
            }
            Err(e) => {
                if let Some(prev) = self.undo.pop() {
                    let _ = self.reload(prev);
                }
                Err(e)
            }
        }
    }

    // ------------------------------------------------------------ file I/O

    pub fn save_as(&mut self, path: &Path) -> PResult<()> {
        // Write to a temp file first so a failed save never truncates the original.
        let tmp = path.with_extension("pdf.tmp");
        self.doc.save_to_file(&tmp)?;
        std::fs::rename(&tmp, path).map_err(PdfiumError::IoError)?;
        if self.password.is_none() {
            self.source = std::fs::read(path).ok();
        }
        self.redacted = false;
        self.path = Some(path.to_path_buf());
        self.title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.dirty = false;
        Ok(())
    }

    // ----------------------------------------------------------- rendering

    /// Renders a page at `scale` device pixels per PDF point.
    pub fn render(&self, index: usize, scale: f32) -> PResult<(usize, usize, Vec<u8>)> {
        let page = self.doc.pages().get(index as PdfPageIndex)?;
        let cfg = PdfRenderConfig::new()
            .scale_page_by_factor(scale)
            .rotate(self.render_rotation(), true)
            .render_form_data(true)
            .render_annotations(self.show_annotations);
        let bmp = page.render_with_config(&cfg)?;
        Ok((bmp.width() as usize, bmp.height() as usize, bmp.as_rgba_bytes()))
    }

    fn render_rotation(&self) -> PdfPageRenderRotation {
        match self.view_rotation % 4 {
            1 => PdfPageRenderRotation::Degrees90,
            2 => PdfPageRenderRotation::Degrees180,
            3 => PdfPageRenderRotation::Degrees270,
            _ => PdfPageRenderRotation::None,
        }
    }

    /// Turns the view a quarter clockwise (or back); nothing is saved.
    pub fn rotate_view(&mut self, clockwise: bool) {
        self.view_rotation = (self.view_rotation + if clockwise { 1 } else { 3 }) % 4;
        self.refresh();
    }

    pub fn set_show_annotations(&mut self, show: bool) {
        if self.show_annotations != show {
            self.show_annotations = show;
            self.revision += 1;
        }
    }

    // Display space: points, origin top-left of the displayed (rotated) page.
    // PDF space: user-space points of the page, origin bottom-left.
    const MAP_PRECISION: f32 = 8.0;

    fn map_config(&self, _index: usize) -> PdfRenderConfig {
        PdfRenderConfig::new()
            .scale_page_by_factor(Self::MAP_PRECISION)
            .rotate(self.render_rotation(), true)
    }

    pub fn display_to_pdf(&self, index: usize, x: f32, y: f32) -> PResult<(f32, f32)> {
        let page = self.doc.pages().get(index as PdfPageIndex)?;
        let cfg = self.map_config(index);
        let (px, py) = page.pixels_to_points(
            (x * Self::MAP_PRECISION).round() as Pixels,
            (y * Self::MAP_PRECISION).round() as Pixels,
            &cfg,
        )?;
        Ok((px.value, py.value))
    }

    pub fn pdf_to_display(&self, index: usize, x: f32, y: f32) -> PResult<(f32, f32)> {
        let page = self.doc.pages().get(index as PdfPageIndex)?;
        let cfg = self.map_config(index);
        let (dx, dy) = page.points_to_pixels(PdfPoints::new(x), PdfPoints::new(y), &cfg)?;
        Ok((
            dx as f32 / Self::MAP_PRECISION,
            dy as f32 / Self::MAP_PRECISION,
        ))
    }

    /// Converts a PDF-space rect to a display-space (x0, y0, x1, y1) box.
    pub fn pdf_rect_to_display(&self, index: usize, r: &PdfRect) -> PResult<(f32, f32, f32, f32)> {
        let (ax, ay) = self.pdf_to_display(index, r.left().value, r.top().value)?;
        let (bx, by) = self.pdf_to_display(index, r.right().value, r.bottom().value)?;
        Ok((ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)))
    }

    /// Converts two display-space corners into a normalised PDF-space rect.
    pub fn display_box_to_pdf(
        &self,
        index: usize,
        a: (f32, f32),
        b: (f32, f32),
    ) -> PResult<PdfRect> {
        let (ax, ay) = self.display_to_pdf(index, a.0, a.1)?;
        let (bx, by) = self.display_to_pdf(index, b.0, b.1)?;
        Ok(PdfRect::new_from_values(
            ay.min(by),
            ax.min(bx),
            ay.max(by),
            ax.max(bx),
        ))
    }

    // --------------------------------------------------------- text access

    pub fn text_in_rect(&self, index: usize, rect: PdfRect) -> PResult<String> {
        let page = self.doc.pages().get(index as PdfPageIndex)?;
        let text = page.text()?;
        Ok(text.inside_rect(rect))
    }

    pub fn all_text(&self) -> PResult<String> {
        let mut out = String::new();
        for (i, page) in self.doc.pages().iter().enumerate() {
            out.push_str(&format!("----- Page {} -----\n", i + 1));
            out.push_str(&page.text()?.all());
            out.push_str("\n\n");
        }
        Ok(out)
    }

    pub fn search(&self, query: &str, match_case: bool, whole_word: bool) -> PResult<Vec<SearchHit>> {
        let mut hits = Vec::new();
        if query.is_empty() {
            return Ok(hits);
        }
        let opts = PdfSearchOptions::new()
            .match_case(match_case)
            .match_whole_word(whole_word);
        for (i, page) in self.doc.pages().iter().enumerate() {
            let text = page.text()?;
            let search = text.search(query, &opts)?;
            for segments in search.iter(PdfSearchDirection::SearchForward) {
                let rects = segments.iter().map(|s| s.bounds()).collect::<Vec<_>>();
                if !rects.is_empty() {
                    hits.push(SearchHit { page: i, rects, comment: None });
                }
            }
        }
        Ok(hits)
    }

    // --------------------------------------------------------- annotations

    pub fn annotations(&self) -> Vec<AnnotInfo> {
        let mut out = Vec::new();
        for (pi, page) in self.doc.pages().iter().enumerate() {
            for (ai, a) in page.annotations().iter().enumerate() {
                let kind = a.annotation_type();
                if matches!(
                    kind,
                    PdfPageAnnotationType::Widget
                        | PdfPageAnnotationType::Popup
                        | PdfPageAnnotationType::Link
                ) {
                    continue;
                }
                out.push(AnnotInfo {
                    page: pi,
                    index: ai,
                    kind: format!("{kind:?}"),
                    contents: a.contents().unwrap_or_default(),
                });
            }
        }
        out
    }

    /// Index of the top-most markup annotation containing the PDF point.
    pub fn annotation_at(&self, index: usize, x: f32, y: f32) -> Option<usize> {
        let page = self.doc.pages().get(index as PdfPageIndex).ok()?;
        let mut found = None;
        for (ai, a) in page.annotations().iter().enumerate() {
            if matches!(
                a.annotation_type(),
                PdfPageAnnotationType::Widget | PdfPageAnnotationType::Popup | PdfPageAnnotationType::Link
            ) {
                continue;
            }
            if let Ok(b) = a.bounds() {
                if b.contains(PdfPoints::new(x), PdfPoints::new(y)) {
                    found = Some(ai);
                }
            }
        }
        found
    }

    pub fn delete_annotation(&mut self, page: usize, annot: usize) -> PResult<()> {
        self.edit(|doc, _| {
            let mut p = doc.pages().get(page as PdfPageIndex)?;
            let annots = p.annotations_mut();
            let a = annots.get(annot as PdfPageAnnotationIndex)?;
            annots.delete_annotation(a)
        })
    }

    pub fn add_markup(&mut self, page: usize, area: PdfRect, kind: Markup, color: PdfColor) -> PResult<bool> {
        let p = self.doc.pages().get(page as PdfPageIndex)?;
        let text = p.text()?;
        let rects: Vec<PdfRect> = text
            .segments()
            .iter()
            .map(|s| s.bounds())
            .filter(|b| overlaps(b, &area))
            .collect();
        drop(text);
        drop(p);
        if rects.is_empty() {
            return Ok(false);
        }
        self.edit(|doc, _| {
            let mut p = doc.pages().get(page as PdfPageIndex)?;
            let annots = p.annotations_mut();
            let union = rects.iter().skip(1).fold(rects[0], |acc, r| union(&acc, r));
            macro_rules! fill {
                ($a:expr) => {{
                    let mut a = $a;
                    for r in &rects {
                        a.attachment_points_mut()
                            .create_attachment_point_at_end(acrobat_quad(r))?;
                    }
                    a.set_bounds(union)?;
                    a.set_stroke_color(color)?;
                    a.set_fill_color(color)?;
                }};
            }
            match kind {
                Markup::Highlight => fill!(annots.create_highlight_annotation()?),
                Markup::Underline => fill!(annots.create_underline_annotation()?),
                Markup::Strikeout => fill!(annots.create_strikeout_annotation()?),
                Markup::Squiggly => fill!(annots.create_squiggly_annotation()?),
            }
            Ok(())
        })?;
        Ok(true)
    }

    pub fn add_note(&mut self, page: usize, x: f32, y: f32, text: &str, color: PdfColor) -> PResult<()> {
        self.edit(|doc, _| {
            let mut p = doc.pages().get(page as PdfPageIndex)?;
            let mut a = p.annotations_mut().create_text_annotation(text)?;
            a.set_bounds(PdfRect::new_from_values(y - 20.0, x, y, x + 20.0))?;
            a.set_stroke_color(color)?;
            a.set_creator(&whoami())?;
            Ok(())
        })
    }

    pub fn add_square(&mut self, page: usize, rect: PdfRect, color: PdfColor) -> PResult<()> {
        self.edit(|doc, _| {
            let mut p = doc.pages().get(page as PdfPageIndex)?;
            let mut a = p.annotations_mut().create_square_annotation()?;
            a.set_bounds(rect)?;
            a.set_stroke_color(color)?;
            Ok(())
        })
    }

    /// Erase › Whiteout, as in Nitro: the content under the area is removed
    /// (same rules as redaction) and the area painted white. Unlike
    /// redaction, metadata and other hidden data are left alone.
    pub fn add_whiteout(&mut self, page: usize, rect: PdfRect) -> PResult<RedactReport> {
        let mut report = RedactReport::default();
        self.edit(|doc, pdfium| redact_page(doc, pdfium, page, &[rect], PdfColor::WHITE, &mut report))?;
        Ok(report)
    }

    /// Convert › Extract Images: every image object saved as PNG into `dir`.
    pub fn extract_images(&self, dir: &Path) -> Result<usize, String> {
        let stem = Path::new(&self.title).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "document".into());
        let mut n = 0;
        for (pi, page) in self.doc.pages().iter().enumerate() {
            for obj in page.objects().iter() {
                let Some(img) = obj.as_image_object() else { continue };
                let Ok(raw) = img.get_raw_image() else { continue };
                n += 1;
                raw.save(dir.join(format!("{stem}_p{}_img{n}.png", pi + 1))).map_err(|e| e.to_string())?;
            }
        }
        Ok(n)
    }

    pub fn add_ink(&mut self, page: usize, pts: &[(f32, f32)], color: PdfColor, width: f32) -> PResult<()> {
        if pts.len() < 2 {
            return Ok(());
        }
        self.edit(|doc, _| {
            let mut path = PdfPagePathObject::new(
                doc,
                PdfPoints::new(pts[0].0),
                PdfPoints::new(pts[0].1),
                Some(color),
                Some(PdfPoints::new(width)),
                None,
            )?;
            for &(x, y) in &pts[1..] {
                path.line_to(PdfPoints::new(x), PdfPoints::new(y))?;
            }
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for &(x, y) in pts {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
            let pad = width;
            let mut p = doc.pages().get(page as PdfPageIndex)?;
            let mut a = p.annotations_mut().create_ink_annotation()?;
            a.set_bounds(PdfRect::new_from_values(y0 - pad, x0 - pad, y1 + pad, x1 + pad))?;
            a.set_stroke_color(color)?;
            a.objects_mut().add_path_object(path)?;
            Ok(())
        })
    }

    // ----------------------------------------------------------- redaction

    pub fn mark_redaction(&mut self, page: usize, rect: PdfRect) {
        self.redact_marks.push((page, rect));
    }

    /// Marks every search hit for redaction (Nitro "Search & Redact").
    pub fn mark_search_hits(&mut self, hits: &[SearchHit]) -> usize {
        let before = self.redact_marks.len();
        for h in hits {
            for r in &h.rects {
                self.redact_marks.push((h.page, *r));
            }
        }
        self.redact_marks.len() - before
    }

    /// Permanently removes everything under the pending marks and under any
    /// Redact annotations already in the file, then paints `fill` boxes over
    /// the areas. Follows Nitro's CRedaction: glyphs go when 25% of their box
    /// is covered, objects fully inside a mark are dropped, images have the
    /// covered pixels overwritten, and annotations touching a mark are deleted.
    /// With `remove_hidden`, the document is also stripped of hidden
    /// information as Nitro's checkbox does (see `security::Clean::Everything`);
    /// otherwise only unreferenced objects (the replaced content) are dropped.
    pub fn apply_redactions(&mut self, fill: PdfColor, remove_hidden: bool) -> PResult<RedactReport> {
        let mut by_page: Vec<Vec<PdfRect>> = vec![Vec::new(); self.page_count()];
        for &(p, r) in &self.redact_marks {
            if let Some(v) = by_page.get_mut(p) {
                v.push(r);
            }
        }
        for (pi, page) in self.doc.pages().iter().enumerate() {
            for a in page.annotations().iter() {
                if a.annotation_type() == PdfPageAnnotationType::Redacted {
                    if let Ok(b) = a.bounds() {
                        by_page[pi].push(b);
                    }
                }
            }
        }
        let mut report = RedactReport::default();
        if by_page.iter().all(|v| v.is_empty()) {
            return Ok(report);
        }
        self.edit(|doc, pdfium| {
            for (pi, rects) in by_page.iter().enumerate() {
                if !rects.is_empty() {
                    redact_page(doc, pdfium, pi, rects, fill, &mut report)?;
                }
            }
            Ok(())
        })?;
        // Drop the now-unreferenced original streams (and, if asked, hidden
        // information) within the same undo step.
        let level = if remove_hidden { crate::security::Clean::Everything } else { crate::security::Clean::Unreferenced };
        let clean = crate::security::clean(&self.doc.save_to_bytes()?, level).map_err(io_err)?;
        self.reload(clean)?;
        self.redacted = true;
        Ok(report)
    }

    /// Removes metadata, private application data and unreferenced objects.
    pub fn remove_hidden_info(&mut self) -> PResult<()> {
        let clean = crate::security::sanitize(&self.doc.save_to_bytes()?).map_err(io_err)?;
        self.snapshot()?;
        self.reload(clean)?;
        self.dirty = true;
        Ok(())
    }

    pub fn to_bytes(&self) -> PResult<Vec<u8>> {
        self.doc.save_to_bytes()
    }

    /// (reason, signing date) of each digital signature in the file.
    pub fn signatures(&self) -> Vec<(String, String)> {
        self.doc
            .signatures()
            .iter()
            .map(|s| (s.reason().unwrap_or_default(), s.signing_date().unwrap_or_default()))
            .collect()
    }

    // --------------------------------------------------------------- forms

    pub fn fields(&self) -> Vec<FieldInfo> {
        let mut out = Vec::new();
        for page in self.doc.pages().iter() {
            for (ai, a) in page.annotations().iter().enumerate() {
                if let Some(f) = a.as_widget_annotation().and_then(|w| w.form_field()) {
                    out.push(FieldInfo { annot: ai, name: f.name().unwrap_or_default(), kind: field_kind(f) });
                }
            }
        }
        out
    }

    /// Form widgets on a page with their display-space boxes, in annotation order.
    pub fn page_fields(&self, page: usize) -> Vec<(FieldInfo, (f32, f32, f32, f32))> {
        let Ok(p) = self.doc.pages().get(page as PdfPageIndex) else { return Vec::new() };
        let mut out = Vec::new();
        for (ai, a) in p.annotations().iter().enumerate() {
            let Some(f) = a.as_widget_annotation().and_then(|w| w.form_field()) else { continue };
            let Some(b) = a.bounds().ok().and_then(|b| self.pdf_rect_to_display(page, &b).ok()) else { continue };
            out.push((FieldInfo { annot: ai, name: f.name().unwrap_or_default(), kind: field_kind(f) }, b));
        }
        out
    }

    /// The form field whose widget contains the PDF point, if any.
    #[cfg(test)]
    pub fn field_at(&self, page: usize, x: f32, y: f32) -> Option<FieldInfo> {
        let p = self.doc.pages().get(page as PdfPageIndex).ok()?;
        let mut found = None;
        for (ai, a) in p.annotations().iter().enumerate() {
            let Some(f) = a.as_widget_annotation().and_then(|w| w.form_field()) else { continue };
            if a.bounds().is_ok_and(|b| b.contains(PdfPoints::new(x), PdfPoints::new(y))) {
                found = Some(FieldInfo { annot: ai, name: f.name().unwrap_or_default(), kind: field_kind(f) });
            }
        }
        found
    }

    pub fn set_field_text(&mut self, page: usize, annot: usize, value: &str) -> PResult<()> {
        self.edit(|doc, _| {
            let p = doc.pages().get(page as PdfPageIndex)?;
            let mut a = p.annotations().get(annot as PdfPageAnnotationIndex)?;
            match a.as_widget_annotation_mut().and_then(|w| w.form_field_mut()).and_then(|f| f.as_text_field_mut()) {
                Some(t) => t.set_value(value),
                None => Err(PdfiumError::UnknownFormFieldType),
            }
        })?;
        // Same undo step: give the field an appearance showing the new value,
        // so other viewers and flattening see it.
        let bytes = crate::cos::refresh_text_appearances(&self.doc.save_to_bytes()?).map_err(io_err)?;
        self.reload(bytes)?;
        self.recalculate_fields()
    }

    /// Ticks or clears a check box, or switches a radio button on. Done on the
    /// PDF objects: pdfium-render's setters write /V and /AS as strings, which
    /// no viewer (PDFium included) draws as ticked.
    pub fn set_field_checked(&mut self, page: usize, annot: usize, checked: bool) -> PResult<()> {
        let bytes = crate::cos::set_checked(&self.doc.save_to_bytes()?, page, annot, checked).map_err(io_err)?;
        self.snapshot()?;
        self.reload(bytes)?;
        self.dirty = true;
        self.recalculate_fields()
    }

    // ----------------------------------------------------------------- OCR

    /// Pages with (almost) no extractable text, i.e. likely scans.
    pub fn pages_needing_ocr(&self) -> Vec<usize> {
        self.doc
            .pages()
            .iter()
            .enumerate()
            .filter(|(_, p)| p.text().map(|t| t.all().trim().chars().count() < OCR_MIN_CHARS).unwrap_or(true))
            .map(|(i, _)| i)
            .collect()
    }

    /// Renders a page for OCR (dpi = None: the main pass resolution);
    /// returns (width, height, rgba, pixels per point).
    pub fn render_for_ocr(&self, page: usize, dpi: Option<f32>) -> PResult<(u32, u32, Vec<u8>, f32)> {
        let (w, h) = self.sizes[page];
        let scale = (dpi.unwrap_or(OCR_DPI) / 72.0).min(crate::ocr::max_dimension() as f32 / w.max(h));
        let (pw, ph, rgba) = self.render(page, scale)?;
        Ok((pw as u32, ph as u32, rgba, scale))
    }

    /// Adds recognised words as invisible text so scanned pages become
    /// searchable and selectable. `scale` is the render's pixels per point.
    pub fn add_ocr_text(&mut self, pages: &[(usize, f32, Vec<crate::ocr::OcrWord>)]) -> PResult<usize> {
        let mut placed: Vec<(usize, String, PdfRect)> = Vec::new();
        for (page, scale, words) in pages {
            for w in words.iter().filter(|w| w.w > 0.0 && w.h > 0.0 && !w.text.trim().is_empty()) {
                let a = (w.x / scale, w.y / scale);
                let b = ((w.x + w.w) / scale, (w.y + w.h) / scale);
                placed.push((*page, w.text.clone(), self.display_box_to_pdf(*page, a, b)?));
            }
        }
        if placed.is_empty() {
            return Ok(0);
        }
        let n = placed.len();
        self.edit(|doc, _| {
            let font = doc.fonts_mut().helvetica();
            let mut page_nums: Vec<usize> = placed.iter().map(|w| w.0).collect();
            page_nums.dedup();
            for pi in page_nums {
                // Objects must be added and the content regenerated on one page handle.
                let mut p = doc.pages().get(pi as PdfPageIndex)?;
                p.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
                for (_, text, r) in placed.iter().filter(|w| w.0 == pi) {
                    place_ocr_word(&mut p, font, text, r)?;
                }
                p.regenerate_content()?;
            }
            Ok(())
        })?;
        Ok(n)
    }

    // ----------------------------------------------------- edit page text

    /// Top-most text object under the PDF point.
    pub fn text_object_at(&self, page: usize, x: f32, y: f32) -> Option<TextObjInfo> {
        let p = self.doc.pages().get(page as PdfPageIndex).ok()?;
        let mut found = None;
        for (i, obj) in p.objects().iter().enumerate() {
            let Some(t) = obj.as_text_object() else { continue };
            let Ok(b) = obj.bounds().map(|q| q.to_rect()) else { continue };
            if b.contains(PdfPoints::new(x), PdfPoints::new(y)) {
                found = Some(TextObjInfo { index: i, text: t.text() });
            }
        }
        found
    }

    /// Replaces the text of an existing text object, keeping its position
    /// and style. When the object's (often subset) font cannot show every new
    /// character, the object is recreated with an embedded Unicode font;
    /// returns true in that case.
    pub fn set_object_text(&mut self, page: usize, index: usize, text: &str) -> PResult<bool> {
        let mut substituted = false;
        self.edit(|doc, _| {
            let i = index as PdfPageObjectIndex;
            let (fits, m, size, fill, mode, base_font) = {
                let mut p = doc.pages().get(page as PdfPageIndex)?;
                let r = {
                    let mut obj = p.objects().get(i)?;
                    let t = obj.as_text_object_mut().ok_or(PdfiumError::UnsupportedPdfPageObjectType)?;
                    let base_font = t.font().name();
                    t.set_text(text)?;
                    (same_text(&t.text(), text), t.matrix()?, t.unscaled_font_size(), t.fill_color()?, t.render_mode(), base_font)
                };
                p.regenerate_content()?;
                r
            };
            if fits {
                return Ok(());
            }
            // The embedded subset lacks some characters: use the installed
            // copy of the same typeface if there is one, else a Unicode font.
            let font = match crate::platform::system_font_for(&base_font) {
                Some(path) => doc.fonts_mut().load_true_type_from_file(&path, true)?,
                None => {
                    substituted = true;
                    unicode_font(doc)?
                }
            };
            let mut p = doc.pages().get(page as PdfPageIndex)?;
            p.objects_mut().remove_object_at_index(i)?;
            let mut o = PdfPageTextObject::new(doc, text, font, size)?;
            o.apply_matrix(m)?;
            o.set_fill_color(fill)?;
            o.set_render_mode(mode)?;
            // Same position in the content stream, so reading order is kept.
            p.objects_mut().insert_object_at_index(i, PdfPageObject::Text(o))?;
            Ok(())
        })?;
        Ok(substituted)
    }

    /// Sets a combo/list box value. PDFium has no setter for choice fields,
    /// so the field dictionary is rewritten and its appearance regenerated.
    pub fn set_field_choice(&mut self, name: &str, value: &str) -> PResult<()> {
        let bytes = crate::cos::set_choice_value(&self.doc.save_to_bytes()?, name, value).map_err(io_err)?;
        self.snapshot()?;
        self.reload(bytes)?;
        self.dirty = true;
        self.recalculate_fields()
    }

    pub fn delete_object(&mut self, page: usize, index: usize) -> PResult<()> {
        self.edit(|doc, _| {
            let mut p = doc.pages().get(page as PdfPageIndex)?;
            p.objects_mut().remove_object_at_index(index as PdfPageObjectIndex)?;
            Ok(())
        })
    }

    /// Bakes annotations and form fields into page content.
    pub fn flatten(&mut self) -> PResult<()> {
        self.snapshot()?;
        let result = (|| {
            // PDFium's flatten only copies appearance streams; make sure every
            // filled-in text field has one first.
            if !self.fields().is_empty() {
                let bytes = crate::cos::refresh_text_appearances(&self.doc.save_to_bytes()?).map_err(io_err)?;
                self.reload(bytes)?;
            }
            for mut p in self.doc.pages().iter() {
                p.flatten()?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.dirty = true;
                self.refresh();
                Ok(())
            }
            Err(e) => {
                if let Some(prev) = self.undo.pop() {
                    let _ = self.reload(prev);
                }
                Err(e)
            }
        }
    }

    // ------------------------------------------------------ page content

    pub fn add_text(&mut self, page: usize, x: f32, y: f32, text: &str, size: f32, color: PdfColor) -> PResult<()> {
        self.edit(|doc, _| {
            let font = doc.fonts_mut().helvetica();
            let mut p = doc.pages().get(page as PdfPageIndex)?;
            let mut lines = text.lines().enumerate().peekable();
            if lines.peek().is_none() {
                return Ok(());
            }
            for (i, line) in lines {
                let mut obj = p.objects_mut().create_text_object(
                    PdfPoints::new(x),
                    PdfPoints::new(y - size - i as f32 * size * 1.2),
                    line,
                    font,
                    PdfPoints::new(size),
                )?;
                obj.set_fill_color(color)?;
            }
            Ok(())
        })
    }

    pub fn add_image(&mut self, page: usize, x: f32, y: f32, img: &image::DynamicImage, width: f32) -> PResult<()> {
        let height = width * img.height() as f32 / img.width().max(1) as f32;
        self.edit(|doc, _| {
            let mut p = doc.pages().get(page as PdfPageIndex)?;
            p.objects_mut().create_image_object(
                PdfPoints::new(x),
                PdfPoints::new(y - height),
                img,
                Some(PdfPoints::new(width)),
                Some(PdfPoints::new(height)),
            )?;
            Ok(())
        })
    }

    // ------------------------------------------------------------- pages

    pub fn rotate_pages(&mut self, pages: &[usize], clockwise: bool) -> PResult<()> {
        self.edit(|doc, _| {
            for &i in pages {
                let mut p = doc.pages().get(i as PdfPageIndex)?;
                let next = rotate_step(p.rotation()?, clockwise);
                p.set_rotation(next);
            }
            Ok(())
        })
    }

    pub fn delete_pages(&mut self, mut pages: Vec<usize>) -> PResult<()> {
        pages.sort_unstable();
        pages.dedup();
        if pages.len() >= self.page_count() {
            return Err(PdfiumError::PageIndexOutOfBounds);
        }
        self.redact_marks.clear();
        self.edit(|doc, _| {
            for &i in pages.iter().rev() {
                doc.pages().get(i as PdfPageIndex)?.delete()?;
            }
            Ok(())
        })
    }

    pub fn insert_blank(&mut self, at: usize) -> PResult<()> {
        let (w, h) = self
            .sizes
            .get(at.saturating_sub(1))
            .copied()
            .unwrap_or((595.0, 842.0));
        self.redact_marks.clear();
        self.edit(|doc, _| {
            doc.pages_mut().create_page_at_index(
                PdfPagePaperSize::from_points(PdfPoints::new(w), PdfPoints::new(h)),
                at as PdfPageIndex,
            )?;
            Ok(())
        })
    }

    pub fn insert_file(&mut self, path: &Path, at: usize) -> PResult<()> {
        let bytes = std::fs::read(path).map_err(PdfiumError::IoError)?;
        let src = self.pdfium.load_pdf_from_byte_vec(bytes, None)?;
        let n = src.pages().len();
        if n == 0 {
            return Ok(());
        }
        self.redact_marks.clear();
        self.edit(|doc, _| {
            doc.pages_mut()
                .copy_page_range_from_document(&src, 0..=n - 1, at as PdfPageIndex)
        })
    }

    pub fn move_page(&mut self, from: usize, to: usize) -> PResult<()> {
        if from == to || to >= self.page_count() {
            return Ok(());
        }
        let src = self
            .pdfium
            .load_pdf_from_byte_vec(self.doc.save_to_bytes()?, None)?;
        self.redact_marks.clear();
        self.edit(|doc, _| {
            doc.pages().get(from as PdfPageIndex)?.delete()?;
            doc.pages_mut().copy_page_from_document(
                &src,
                from as PdfPageIndex,
                to as PdfPageIndex,
            )
        })
    }

    /// Writes pages `range` (0-based, inclusive) into a new PDF file.
    pub fn extract(&self, from: usize, to: usize, out: &Path) -> PResult<()> {
        let mut new = self.pdfium.create_new_pdf()?;
        new.pages_mut().copy_page_range_from_document(
            &self.doc,
            from as PdfPageIndex..=to as PdfPageIndex,
            0,
        )?;
        new.save_to_file(out)
    }

    /// Splits into files of `every` pages each; returns the files written.
    pub fn split(&self, every: usize, dir: &Path) -> PResult<Vec<PathBuf>> {
        let stem = Path::new(&self.title)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "document".into());
        let n = self.page_count();
        let mut written = Vec::new();
        let mut start = 0;
        while start < n {
            let end = (start + every).min(n) - 1;
            let out = dir.join(format!("{stem}_p{}-{}.pdf", start + 1, end + 1));
            self.extract(start, end, &out)?;
            written.push(out);
            start = end + 1;
        }
        Ok(written)
    }

    pub fn export_png(&self, index: usize, scale: f32, out: &Path) -> Result<(), String> {
        let (w, h, rgba) = self.render(index, scale).map_err(|e| e.to_string())?;
        image::RgbaImage::from_raw(w as u32, h as u32, rgba)
            .ok_or("bad bitmap")?
            .save(out)
            .map_err(|e| e.to_string())
    }

    pub fn metadata(&self) -> Vec<(String, String)> {
        self.doc
            .metadata()
            .iter()
            .map(|t| (format!("{:?}", t.tag_type()), t.value().to_string()))
            .collect()
    }
}

// ------------------------------------------------------------- builders

/// Combines several PDFs into a new in-memory document.
pub fn combine(pdfium: &'static Pdfium, files: &[PathBuf]) -> PResult<Doc> {
    let mut out = pdfium.create_new_pdf()?;
    for f in files {
        let bytes = std::fs::read(f).map_err(PdfiumError::IoError)?;
        let src = pdfium.load_pdf_from_byte_vec(bytes, None)?;
        out.pages_mut().append(&src)?;
    }
    Ok(Doc::from_doc(pdfium, out, None, "Combined.pdf".into()))
}

/// Creates a PDF with one page per image (Nitro "Create PDF from files").
pub fn from_images(pdfium: &'static Pdfium, files: &[PathBuf]) -> Result<Doc, String> {
    let mut out = pdfium.create_new_pdf().map_err(|e| e.to_string())?;
    for f in files {
        let img = image::open(f).map_err(|e| format!("{}: {e}", f.display()))?;
        // 96 dpi pixels -> points
        let w = img.width() as f32 * 0.75;
        let h = img.height() as f32 * 0.75;
        let mut page = out
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::from_points(PdfPoints::new(w), PdfPoints::new(h)))
            .map_err(|e| e.to_string())?;
        page.objects_mut()
            .create_image_object(
                PdfPoints::ZERO,
                PdfPoints::ZERO,
                &img,
                Some(PdfPoints::new(w)),
                Some(PdfPoints::new(h)),
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(Doc::from_doc(pdfium, out, None, "Images.pdf".into()))
}

pub fn new_blank(pdfium: &'static Pdfium) -> PResult<Doc> {
    let mut out = pdfium.create_new_pdf()?;
    out.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
    Ok(Doc::from_doc(pdfium, out, None, "Untitled.pdf".into()))
}

// -------------------------------------------------------------- helpers

fn read_outline(doc: &PdfDocument) -> Vec<OutlineItem> {
    fn walk(b: PdfBookmark, depth: usize, out: &mut Vec<OutlineItem>) {
        if out.len() > 5000 || depth > 32 {
            return;
        }
        let page = b
            .destination()
            .and_then(|d| d.page_index().ok())
            .map(|i| i as usize);
        out.push(OutlineItem {
            title: b.title().unwrap_or_default(),
            page,
            depth,
        });
        for c in b.iter_direct_children() {
            walk(c, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    if let Some(first) = doc.bookmarks().root() {
        // iter_siblings() leaves out the bookmark it starts from.
        let rest: Vec<PdfBookmark> = first.iter_siblings().collect();
        walk(first, 0, &mut out);
        for b in rest {
            walk(b, 0, &mut out);
        }
    }
    out
}

fn rotate_step(r: PdfPageRenderRotation, cw: bool) -> PdfPageRenderRotation {
    use PdfPageRenderRotation::*;
    match (r, cw) {
        (None, true) | (Degrees180, false) => Degrees90,
        (Degrees90, true) | (Degrees270, false) => Degrees180,
        (Degrees180, true) | (None, false) => Degrees270,
        (Degrees270, true) | (Degrees90, false) => None,
    }
}

/// Quad in the order PDFium (and Acrobat) expect for markup:
/// upper-left, upper-right, lower-left, lower-right.
fn acrobat_quad(r: &PdfRect) -> PdfQuadPoints {
    PdfQuadPoints::new(r.left(), r.top(), r.right(), r.top(), r.left(), r.bottom(), r.right(), r.bottom())
}

fn overlaps(a: &PdfRect, b: &PdfRect) -> bool {
    a.left().value < b.right().value
        && a.right().value > b.left().value
        && a.bottom().value < b.top().value
        && a.top().value > b.bottom().value
}

fn union(a: &PdfRect, b: &PdfRect) -> PdfRect {
    PdfRect::new_from_values(
        a.bottom().value.min(b.bottom().value),
        a.left().value.min(b.left().value),
        a.top().value.max(b.top().value),
        a.right().value.max(b.right().value),
    )
}

/// Invisible Helvetica word sized and stretched to the scanned word's box.
fn place_ocr_word(p: &mut PdfPage, font: PdfFontToken, text: &str, r: &PdfRect) -> PResult<()> {
    let (x, h) = (r.left().value, r.height().value);
    let mut obj = p.objects_mut().create_text_object(
        PdfPoints::new(x),
        PdfPoints::new(r.bottom().value + h * 0.2),
        text,
        font,
        PdfPoints::new(h * 0.85),
    )?;
    let t = obj.as_text_object_mut().ok_or(PdfiumError::UnsupportedPdfPageObjectType)?;
    t.set_render_mode(PdfPageTextRenderMode::Invisible)?;
    let natural = obj.bounds()?.to_rect().width().value;
    if natural > 0.0 {
        // Stretch horizontally about the word's left edge to match the scan.
        let sx = r.width().value / natural;
        obj.apply_matrix(PdfMatrix::new(sx, 0.0, 0.0, 1.0, x * (1.0 - sx), 0.0))?;
    }
    Ok(())
}

fn io_err(msg: String) -> PdfiumError {
    PdfiumError::IoError(std::io::Error::other(msg))
}

fn field_kind(f: &PdfFormField) -> FieldKind {
    if let Some(t) = f.as_text_field() {
        FieldKind::Text { value: t.value().unwrap_or_default(), multiline: t.is_multiline() }
    } else if let Some(c) = f.as_checkbox_field() {
        FieldKind::Checkbox { checked: c.is_checked().unwrap_or(false) }
    } else if let Some(r) = f.as_radio_button_field() {
        FieldKind::Radio { checked: r.is_checked().unwrap_or(false) }
    } else if let Some(c) = f.as_combo_box_field() {
        FieldKind::Choice { value: c.value(), options: option_labels(c.options()) }
    } else if let Some(l) = f.as_list_box_field() {
        FieldKind::Choice { value: l.value(), options: option_labels(l.options()) }
    } else {
        FieldKind::Other { kind: format!("{:?}", f.field_type()), value: None }
    }
}

fn option_labels(opts: &PdfFormFieldOptions) -> Vec<String> {
    opts.iter().filter_map(|o| o.label().cloned()).collect()
}

/// A font that can show (almost) any character (Arial / Arial Unicode),
/// embedded as a CID font.
fn unicode_font(doc: &mut PdfDocument) -> PResult<PdfFontToken> {
    let path = crate::platform::unicode_font_candidates()
        .into_iter()
        .find(|p| p.exists())
        .ok_or(PdfiumError::IoError(std::io::Error::other("no Unicode font found on this system")))?;
    doc.fonts_mut().load_true_type_from_file(&path, true)
}

/// Text read back from an object matches what was written (modulo spacing).
fn same_text(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

enum RedactPlan {
    Remove,
    /// Replace a partly covered text object with one object per surviving glyph.
    Rewrite(Vec<KeptGlyph>),
    /// Overwrite the covered pixels.
    Repaint(image::DynamicImage),
    /// Replace a partly covered form XObject by a painted raster of it.
    Rasterize(image::DynamicImage, PdfRect),
}

/// Resolution of rasterised form XObjects.
const REDACT_RASTER_DPI: f32 = 300.0;

/// Renders one page object alone (transparent background) and paints the
/// marked areas, for form XObjects whose nested content PDFium cannot edit.
fn rasterize_object(
    doc: &PdfDocument,
    pdfium: &Pdfium,
    page: usize,
    index: PdfPageObjectIndex,
    bounds: &PdfRect,
    rects: &[PdfRect],
    fill: PdfColor,
) -> PResult<image::DynamicImage> {
    let copy = pdfium.load_pdf_from_byte_vec(doc.save_to_bytes()?, None)?;
    let mut cp = copy.pages().get(page as PdfPageIndex)?;
    cp.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
    for j in (0..cp.objects().len()).rev() {
        if j != index {
            cp.objects_mut().remove_object_at_index(j)?;
        }
    }
    let cfg = PdfRenderConfig::new()
        .scale_page_by_factor(REDACT_RASTER_DPI / 72.0)
        .render_annotations(false)
        .render_form_data(false)
        .set_clear_color(PdfColor::new(255, 255, 255, 0));
    let bmp = cp.render_with_config(&cfg)?;
    let (bw, bh) = (bmp.width() as u32, bmp.height() as u32);
    let mut full = image::RgbaImage::from_raw(bw, bh, bmp.as_rgba_bytes()).ok_or(PdfiumError::ImageError)?;
    let pixel_box = |r: &PdfRect| -> PResult<(u32, u32, u32, u32)> {
        let (ax, ay) = cp.points_to_pixels(r.left(), r.top(), &cfg)?;
        let (bx, by) = cp.points_to_pixels(r.right(), r.bottom(), &cfg)?;
        let c = |v: i32, max: u32| v.clamp(0, max as i32) as u32;
        Ok((c(ax.min(bx), bw), c(ay.min(by), bh), c(ax.max(bx), bw), c(ay.max(by), bh)))
    };
    let px = image::Rgba([fill.red(), fill.green(), fill.blue(), 255]);
    for r in rects {
        let (x0, y0, x1, y1) = pixel_box(r)?;
        for y in y0..y1 {
            for x in x0..x1 {
                full.put_pixel(x, y, px);
            }
        }
    }
    let (x0, y0, x1, y1) = pixel_box(bounds)?;
    let crop = image::imageops::crop_imm(&full, x0, y0, (x1 - x0).max(1), (y1 - y0).max(1)).to_image();
    Ok(image::DynamicImage::ImageRgba8(crop))
}

struct KeptGlyph {
    text: String,
    x: f32,
    y: f32,
}

fn redact_page(
    doc: &PdfDocument,
    pdfium: &Pdfium,
    index: usize,
    rects: &[PdfRect],
    fill: PdfColor,
    report: &mut RedactReport,
) -> PResult<()> {
    let mut page = doc.pages().get(index as PdfPageIndex)?;
    page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
    let rotated = !matches!(page.rotation(), Ok(PdfPageRenderRotation::None));

    let mut plans: Vec<(PdfPageObjectIndex, RedactPlan)> = Vec::new();
    let mut fonts = Vec::new();
    {
        let text = page.text()?;
        for (i, obj) in page.objects().iter().enumerate() {
            let Ok(bounds) = obj.bounds().map(|q| q.to_rect()) else { continue };
            if !rects.iter().any(|r| overlaps(&bounds, r)) {
                continue;
            }
            let i = i as PdfPageObjectIndex;
            let fully = rects.iter().any(|r| contains(r, &bounds));
            match obj.object_type() {
                PdfPageObjectType::Text => {
                    let Some(t) = obj.as_text_object() else { continue };
                    let mut kept = Vec::new();
                    let mut removed = 0;
                    for ch in text.chars_for_object(t)?.iter() {
                        let covered = ch
                            .loose_bounds()
                            .map(|b| covered_share(&b, rects) > REDACT_CHAR_OVERLAP)
                            .unwrap_or(true);
                        let s = ch.unicode_string().unwrap_or_default();
                        if covered || s.is_empty() {
                            removed += 1;
                        } else if !s.trim().is_empty() {
                            let (x, y) = ch.origin()?;
                            kept.push(KeptGlyph { text: s, x: x.value, y: y.value });
                        }
                    }
                    if removed == 0 {
                        continue;
                    }
                    report.chars += removed;
                    if kept.is_empty() {
                        plans.push((i, RedactPlan::Remove));
                    } else {
                        fonts.push((i, t.font().token(), t.unscaled_font_size(), t.matrix()?, t.fill_color()?, t.render_mode()));
                        plans.push((i, RedactPlan::Rewrite(kept)));
                    }
                }
                PdfPageObjectType::Image if !fully => {
                    let Some(img) = obj.as_image_object() else { continue };
                    match img.get_raw_image() {
                        Ok(raw) => {
                            let painted = paint_image(raw, img.matrix()?, rects, fill);
                            plans.push((i, RedactPlan::Repaint(painted)));
                        }
                        // Undecodable image: dropping it is the only safe option.
                        Err(_) => plans.push((i, RedactPlan::Remove)),
                    }
                }
                PdfPageObjectType::XObjectForm if !fully => {
                    match (!rotated).then(|| rasterize_object(doc, pdfium, index, i, &bounds, rects, fill)) {
                        Some(Ok(img)) => plans.push((i, RedactPlan::Rasterize(img, bounds))),
                        _ => report.skipped_forms += 1,
                    }
                }
                _ if fully => plans.push((i, RedactPlan::Remove)),
                _ => {}
            }
        }
    }

    // Highest index first so earlier indices stay valid.
    plans.sort_by(|a, b| b.0.cmp(&a.0));
    for (i, plan) in plans {
        match plan {
            RedactPlan::Remove => {
                page.objects_mut().remove_object_at_index(i)?;
                report.objects += 1;
            }
            RedactPlan::Repaint(img) => {
                let mut obj = page.objects().get(i)?;
                if let Some(o) = obj.as_image_object_mut() {
                    o.set_image(&img)?;
                }
                report.images += 1;
            }
            RedactPlan::Rasterize(img, b) => {
                page.objects_mut().remove_object_at_index(i)?;
                // Same stacking position as the form it replaces.
                let mut o = PdfPageImageObject::new(doc, &img)?;
                o.apply_matrix(PdfMatrix::new(b.width().value, 0.0, 0.0, b.height().value, b.left().value, b.bottom().value))?;
                page.objects_mut().insert_object_at_index(i, PdfPageObject::Image(o))?;
                report.rasterized_forms += 1;
            }
            RedactPlan::Rewrite(glyphs) => {
                let Some(&(_, font, size, m, color, mode)) = fonts.iter().find(|f| f.0 == i) else {
                    continue;
                };
                page.objects_mut().remove_object_at_index(i)?;
                // Re-insert the surviving glyphs where the object was, so the
                // reading order of the page text is unchanged.
                for (k, g) in glyphs.into_iter().enumerate() {
                    let mut o = PdfPageTextObject::new(doc, &g.text, font, size)?;
                    o.apply_matrix(PdfMatrix::new(m.a(), m.b(), m.c(), m.d(), g.x, g.y))?;
                    o.set_fill_color(color)?;
                    o.set_render_mode(mode)?;
                    page.objects_mut().insert_object_at_index(i + k as PdfPageObjectIndex, PdfPageObject::Text(o))?;
                }
            }
        }
    }

    let annots = page.annotations_mut();
    for ai in (0..annots.len()).rev() {
        let a = annots.get(ai)?;
        let hit = match a.annotation_type() {
            PdfPageAnnotationType::Redacted => true,
            PdfPageAnnotationType::Popup => false,
            _ => a.bounds().is_ok_and(|b| rects.iter().any(|r| overlaps(&b, r))),
        };
        if hit {
            annots.delete_annotation(a)?;
            report.annots += 1;
        }
    }

    for r in rects {
        page.objects_mut().create_path_object_rect(*r, None, None, Some(fill))?;
    }
    page.regenerate_content()
}

/// Share of `b`'s area under the union of `rects` (overlaps between marks
/// are counted twice, which only makes redaction more eager).
fn covered_share(b: &PdfRect, rects: &[PdfRect]) -> f32 {
    let mut b = *b;
    // Zero-width/height glyph boxes are widened by 1pt each side, as Nitro does.
    if b.width().value.abs() < f32::EPSILON {
        b = PdfRect::new_from_values(b.bottom().value, b.left().value - 1.0, b.top().value, b.right().value + 1.0);
    }
    if b.height().value.abs() < f32::EPSILON {
        b = PdfRect::new_from_values(b.bottom().value - 1.0, b.left().value, b.top().value + 1.0, b.right().value);
    }
    let area = b.width().value * b.height().value;
    let covered: f32 = rects
        .iter()
        .map(|r| {
            let w = b.right().value.min(r.right().value) - b.left().value.max(r.left().value);
            let h = b.top().value.min(r.top().value) - b.bottom().value.max(r.bottom().value);
            w.max(0.0) * h.max(0.0)
        })
        .sum();
    covered / area
}

/// Paints the parts of `img` that fall under `rects`. The image object's
/// matrix maps the unit square (origin bottom-left) onto the page.
fn paint_image(img: image::DynamicImage, m: PdfMatrix, rects: &[PdfRect], fill: PdfColor) -> image::DynamicImage {
    let mut rgba = img.to_rgba8();
    let (w, h) = (rgba.width() as f32, rgba.height() as f32);
    let inv = m.invert();
    let px = image::Rgba([fill.red(), fill.green(), fill.blue(), 255]);
    for r in rects {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in [(r.left(), r.bottom()), (r.left(), r.top()), (r.right(), r.bottom()), (r.right(), r.top())] {
            let (u, v) = inv.apply_to_points(x, y);
            let (ix, iy) = (u.value * w, (1.0 - v.value) * h);
            x0 = x0.min(ix);
            y0 = y0.min(iy);
            x1 = x1.max(ix);
            y1 = y1.max(iy);
        }
        let (x0, y0) = (x0.floor().max(0.0) as u32, y0.floor().max(0.0) as u32);
        let (x1, y1) = (x1.ceil().min(w) as u32, y1.ceil().min(h) as u32);
        for y in y0..y1 {
            for x in x0..x1 {
                rgba.put_pixel(x, y, px);
            }
        }
    }
    image::DynamicImage::ImageRgba8(rgba)
}

/// True when `inner` lies inside `outer`, with half a point of slack.
fn contains(outer: &PdfRect, inner: &PdfRect) -> bool {
    const SLACK: f32 = 0.5;
    inner.left().value >= outer.left().value - SLACK
        && inner.right().value <= outer.right().value + SLACK
        && inner.bottom().value >= outer.bottom().value - SLACK
        && inner.top().value <= outer.top().value + SLACK
}

pub fn whoami() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "Speedf".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn pdfium() -> &'static Pdfium {
        use std::sync::OnceLock;
        static P: OnceLock<usize> = OnceLock::new();
        let ptr = *P.get_or_init(|| {
            let dir = if cfg!(target_os = "macos") {
                concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/pdfium-mac/lib")
            } else {
                concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/pdfium/bin")
            };
            let lib = Pdfium::pdfium_platform_library_name_at_path(dir);
            let p = Pdfium::new(Pdfium::bind_to_library(lib).expect("PDFium library"));
            Box::leak(Box::new(p)) as *const Pdfium as usize
        });
        unsafe { &*(ptr as *const Pdfium) }
    }

    #[test]
    fn edit_save_reload_roundtrip() {
        let p = pdfium();
        let mut d = new_blank(p).unwrap();
        assert_eq!(d.page_count(), 1);

        d.add_text(0, 72.0, 760.0, "Hello Speedf\nSecond line", 14.0, PdfColor::BLACK).unwrap();
        let hits = d.search("Speedf", false, false).unwrap();
        assert_eq!(hits.len(), 1, "added text must be searchable");

        // Markup over the added text.
        let r = hits[0].rects[0];
        assert!(d.add_markup(0, r, Markup::Highlight, PdfColor::YELLOW).unwrap());
        d.add_note(0, 300.0, 700.0, "a note", PdfColor::YELLOW).unwrap();
        d.add_square(0, PdfRect::new_from_values(500.0, 100.0, 600.0, 300.0), PdfColor::RED).unwrap();
        d.add_ink(0, &[(100.0, 100.0), (150.0, 140.0), (200.0, 110.0)], PdfColor::BLUE, 2.0).unwrap();
        d.transform(|b| crate::pdfx::add_text_box(b, 0, [300.0, 400.0, 500.0, 440.0], "box", 12.0, [0.0; 3], 1, "me")).unwrap();
        let kinds: Vec<String> = d.annotations().into_iter().map(|a| a.kind).collect();
        assert_eq!(kinds.len(), 5, "{kinds:?}");

        // Coordinate mapping is an inverse pair.
        let (x, y) = d.display_to_pdf(0, 100.0, 100.0).unwrap();
        let (dx, dy) = d.pdf_to_display(0, x, y).unwrap();
        assert!((dx - 100.0).abs() < 0.5 && (dy - 100.0).abs() < 0.5);

        d.insert_blank(1).unwrap();
        d.insert_blank(2).unwrap();
        d.watermark("DRAFT", 48.0, PdfColor::new(255, 0, 0, 64), 45.0).unwrap();
        d.page_numbers("Page {n} of {N}", 10.0, false).unwrap();
        assert_eq!(d.page_count(), 3);
        assert_eq!(d.search("Page 3 of 3", true, false).unwrap().len(), 1);

        d.rotate_pages(&[1], true).unwrap();
        assert_eq!(d.sizes[1].0 > d.sizes[1].1, true, "rotated page is landscape");
        d.move_page(0, 2).unwrap();
        assert_eq!(d.search("Speedf", false, false).unwrap()[0].page, 2);
        d.delete_pages(vec![0]).unwrap();
        assert_eq!(d.page_count(), 2);

        d.undo().unwrap();
        assert_eq!(d.page_count(), 3);
        d.redo().unwrap();
        assert_eq!(d.page_count(), 2);

        let dir = std::env::temp_dir().join("speedf_pdf_test");
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("roundtrip.pdf");
        d.save_as(&out).unwrap();
        let back = Doc::open(p, &out, None).unwrap();
        assert_eq!(back.page_count(), 2);
        assert_eq!(back.annotations().len(), 5);
        assert!(back.all_text().unwrap().contains("Hello Speedf"));

        let split = back.split(1, &dir).unwrap();
        assert_eq!(split.len(), 2);
        let combined = combine(p, &split).unwrap();
        assert_eq!(combined.page_count(), 2);
        back.export_png(0, 1.0, &dir.join("p1.png")).unwrap();
        back.export_png(1, 1.0, &dir.join("p2.png")).unwrap();

        let mut flat = Doc::open(p, &out, None).unwrap();
        flat.flatten().unwrap();
        assert_eq!(flat.annotations().len(), 0);
    }

    /// One page with a text field, a checkbox and an Info dictionary, built with lopdf.
    fn form_pdf() -> Vec<u8> {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let page_id = doc.new_object_id();
        let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let on = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 15.into(), 15.into()] }, b"0 g 2 2 11 11 re f".to_vec()));
        let off = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 15.into(), 15.into()] }, Vec::new()));
        let rect = |l: i64, b: i64, r: i64, t: i64| Object::Array(vec![l.into(), b.into(), r.into(), t.into()]);
        let text_field = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx", "F" => 4, "P" => page_id,
            "T" => Object::string_literal("name"), "V" => Object::string_literal(""),
            "DA" => Object::string_literal("/Helv 12 Tf 0 g"), "Rect" => rect(100, 700, 300, 720),
        });
        let checkbox = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Btn", "F" => 4, "P" => page_id,
            "T" => Object::string_literal("agree"), "V" => "Off", "AS" => "Off", "Rect" => rect(100, 650, 115, 665),
            "AP" => dictionary! { "N" => dictionary! { "Yes" => on, "Off" => off } },
        });
        let blank = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 200.into(), 20.into()] }, Vec::new()));
        let combo = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Ch", "Ff" => 131072, "F" => 4, "P" => page_id,
            "T" => Object::string_literal("fruit"), "V" => Object::string_literal("Apple"),
            "Opt" => vec![Object::string_literal("Apple"), Object::string_literal("Banana")],
            "DA" => Object::string_literal("/Helv 12 Tf 0 g"), "Rect" => rect(100, 600, 300, 620),
            "AP" => dictionary! { "N" => blank },
        });
        doc.objects.insert(page_id, Object::Dictionary(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "MediaBox" => rect(0, 0, 612, 792),
            "Annots" => vec![text_field.into(), checkbox.into(), combo.into()],
        }));
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }));
        let catalog = doc.add_object(dictionary! {
            "Type" => "Catalog", "Pages" => pages_id,
            "AcroForm" => dictionary! {
                "Fields" => vec![text_field.into(), checkbox.into(), combo.into()],
                "DA" => Object::string_literal("/Helv 0 Tf 0 g"),
                "DR" => dictionary! { "Font" => dictionary! { "Helv" => font } },
            },
        });
        let info = doc.add_object(dictionary! { "Title" => Object::string_literal("Secret Title") });
        doc.trailer.set("Root", catalog);
        doc.trailer.set("Info", info);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    pub(super) fn from_bytes(bytes: Vec<u8>) -> Doc {
        let p = pdfium();
        Doc::from_doc(p, p.load_pdf_from_byte_vec(bytes, None).unwrap(), None, "t.pdf".into())
    }

    #[test]
    fn fill_form_fields() {
        let mut d = from_bytes(form_pdf());
        let fields = d.fields();
        assert_eq!(fields.len(), 3, "{fields:?}");
        let name = d.field_at(0, 150.0, 710.0).expect("text field hit");
        assert_eq!(name.kind, FieldKind::Text { value: String::new(), multiline: false });
        let agree = d.field_at(0, 107.0, 657.0).expect("checkbox hit");
        assert_eq!(agree.kind, FieldKind::Checkbox { checked: false });

        d.set_field_text(0, name.annot, "Alice").unwrap();
        d.set_field_checked(0, agree.annot, true).unwrap();
        let back = from_bytes(d.to_bytes().unwrap());
        let kinds: Vec<FieldKind> = back.fields().into_iter().map(|f| f.kind).collect();
        assert!(kinds.contains(&FieldKind::Text { value: "Alice".into(), multiline: false }), "{kinds:?}");
        assert!(kinds.contains(&FieldKind::Checkbox { checked: true }), "{kinds:?}");

        // Viewers draw the tick from /AS, which must be a name (not a string).
        let lo = lopdf::Document::load_mem(&d.to_bytes().unwrap()).unwrap();
        let widget = lo.objects.values().filter_map(|o| o.as_dict().ok()).find(|w| w.has(b"AS")).expect("checkbox widget");
        assert!(matches!(widget.get(b"AS"), Ok(lopdf::Object::Name(n)) if n.as_slice() == b"Yes"), "{widget:?}");
        assert!(matches!(widget.get(b"V"), Ok(lopdf::Object::Name(n)) if n.as_slice() == b"Yes"), "{widget:?}");

        // Flattening must keep the typed value (it needs an appearance stream).
        d.flatten().unwrap();
        let text = d.doc.pages().get(0).unwrap().text().unwrap().all();
        assert!(text.contains("Alice"), "{text:?}");
        assert!(d.fields().is_empty());
    }

    /// Dark pixels inside a display-space box of page 0 rendered at 1:1.
    fn ink_in(d: &Doc, x0: usize, y0: usize, x1: usize, y1: usize) -> usize {
        let (w, _, rgba) = d.render(0, 1.0).unwrap();
        (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| rgba[(y * w + x) * 4] < 128).count()
    }

    #[test]
    fn choice_field() {
        let mut d = from_bytes(form_pdf());
        let f = d.field_at(0, 150.0, 610.0).expect("combo hit");
        assert_eq!(f.kind, FieldKind::Choice { value: Some("Apple".into()), options: vec!["Apple".into(), "Banana".into()] });
        // The fixture's appearance is blank; display y of the field is 172..192.
        let before = ink_in(&d, 100, 172, 300, 192);
        d.set_field_choice(&f.name, "Banana").unwrap();
        let f = d.field_at(0, 150.0, 610.0).unwrap();
        assert_eq!(f.kind, FieldKind::Choice { value: Some("Banana".into()), options: vec!["Apple".into(), "Banana".into()] });
        assert!(ink_in(&d, 100, 172, 300, 192) > before, "new value is drawn");
        d.undo().unwrap();
        assert!(matches!(d.field_at(0, 150.0, 610.0).unwrap().kind, FieldKind::Choice { value: Some(ref v), .. } if v == "Apple"));
    }

    #[test]
    fn edit_text_falls_back_to_unicode_font() {
        let mut d = new_blank(pdfium()).unwrap();
        d.add_text(0, 72.0, 760.0, "Hello", 14.0, PdfColor::BLACK).unwrap();
        let r = d.search("Hello", true, false).unwrap()[0].rects[0];
        let o = d.text_object_at(0, r.left().value + 2.0, (r.bottom().value + r.top().value) / 2.0).unwrap();
        // Standard Helvetica cannot encode Cyrillic or Greek.
        assert!(d.set_object_text(0, o.index, "Привет Ω").unwrap(), "font substituted");
        assert_eq!(d.search("Привет", true, false).unwrap().len(), 1, "{}", d.all_text().unwrap());
        let r2 = d.search("Привет", true, false).unwrap()[0].rects[0];
        assert!((r2.left().value - r.left().value).abs() < 1.0, "kept position");
        // Text the original font can show keeps that font.
        d.add_text(0, 72.0, 600.0, "Plain", 14.0, PdfColor::BLACK).unwrap();
        let r = d.search("Plain", true, false).unwrap()[0].rects[0];
        let o = d.text_object_at(0, r.left().value + 2.0, (r.bottom().value + r.top().value) / 2.0).unwrap();
        assert!(!d.set_object_text(0, o.index, "Simple").unwrap());
    }

    /// Page whose text sits inside a form XObject, built with lopdf.
    fn form_xobject_pdf() -> Vec<u8> {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let fm = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            },
            b"BT /F1 24 Tf 72 700 Td (Keep SECRET here) Tj ET".to_vec(),
        ));
        let content = doc.add_object(Stream::new(dictionary! {}, b"q /Fm0 Do Q".to_vec()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Fm0" => fm } },
            "Contents" => content,
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn redaction_inside_form_xobject() {
        let mut d = from_bytes(form_xobject_pdf());
        let hits = d.search("SECRET", true, false).unwrap();
        assert_eq!(d.mark_search_hits(&hits), 1);
        let rep = d.apply_redactions(PdfColor::BLACK, true).unwrap();
        assert_eq!((rep.rasterized_forms, rep.skipped_forms), (1, 0), "{rep:?}");
        assert!(!d.all_text().unwrap().contains("SECRET"));
        let bytes = d.to_bytes().unwrap();
        assert!(!bytes.windows(6).any(|w| w == b"SECRET"), "form stream still in the file");
        // "Keep" survives as pixels left of the black box (display x 72.., y ~70..95).
        assert!(ink_in(&d, 72, 70, 120, 95) > 50, "unmarked part still visible");
    }

    #[test]
    fn edit_existing_text() {
        let mut d = new_blank(pdfium()).unwrap();
        d.add_text(0, 72.0, 760.0, "Hello there", 14.0, PdfColor::BLACK).unwrap();
        let hit = d.search("Hello", true, false).unwrap()[0].rects[0];
        let (x, y) = (hit.left().value + 2.0, (hit.bottom().value + hit.top().value) / 2.0);
        let obj = d.text_object_at(0, x, y).expect("text object under point");
        assert_eq!(obj.text, "Hello there");
        d.set_object_text(0, obj.index, "Goodbye now").unwrap();
        assert_eq!(d.search("Goodbye now", true, false).unwrap().len(), 1);
        assert!(d.search("Hello", true, false).unwrap().is_empty());
        d.delete_object(0, obj.index).unwrap();
        assert!(d.all_text().unwrap().trim().ends_with("-----"), "object deleted");
    }

    #[test]
    #[ignore]
    fn ocr_debug_words() {
        let d = from_bytes(std::fs::read(std::env::var("OCR_PDF").unwrap()).unwrap());
        let (w, h, rgba, s1) = d.render_for_ocr(0, None).unwrap();
        let first = crate::ocr::recognize(w, h, rgba).unwrap();
        let (w, h, rgba, s2) = d.render_for_ocr(0, Some(OCR_SECOND_DPI)).unwrap();
        let second = crate::ocr::recognize(w, h, rgba).unwrap();
        let words: Vec<String> = crate::ocr::merge_passes(first, s1, second, s2).into_iter().map(|w| w.text).collect();
        println!("merged: {}", words.join(" "));
    }

    #[test]
    fn ocr_makes_scans_searchable() {
        let p = pdfium();
        let mut d = new_blank(p).unwrap();
        d.add_text(0, 60.0, 700.0, "INVOICE NUMBER 4821", 36.0, PdfColor::BLACK).unwrap();
        let dir = std::env::temp_dir().join("speedf_pdf_test");
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("scan.png");
        d.export_png(0, 2.0, &png).unwrap();

        let mut scan = from_images(p, &[png]).unwrap();
        assert_eq!(scan.pages_needing_ocr(), vec![0]);
        let (w, h, rgba, scale) = scan.render_for_ocr(0, None).unwrap();
        let words = crate::ocr::recognize(w, h, rgba).unwrap();
        let n = scan.add_ocr_text(&[(0, scale, words)]).unwrap();
        assert!(n >= 3, "{n} words");
        assert_eq!(scan.search("INVOICE", false, false).unwrap().len(), 1, "{}", scan.all_text().unwrap());
        assert!(scan.pages_needing_ocr().is_empty());
    }

    #[test]
    fn password_protect() {
        let mut d = new_blank(pdfium()).unwrap();
        d.add_text(0, 72.0, 760.0, "Locked content", 14.0, PdfColor::BLACK).unwrap();
        let prot = crate::security::Protection {
            user_password: "open-me".into(),
            owner_password: "owner".into(),
            print: crate::security::PrintLevel::HighResolution,
            changes: crate::security::ChangeLevel::None,
            allow_copy: false,
            allow_accessibility: true,
            aes256: true,
            encrypt_metadata: true,
        };
        let enc = crate::security::encrypt(&d.to_bytes().unwrap(), &prot).unwrap();
        assert!(pdfium().load_pdf_from_byte_vec(enc.clone(), None).is_err(), "opens without password");
        let doc = pdfium().load_pdf_from_byte_vec(enc, Some("open-me")).unwrap();
        assert!(doc.pages().get(0).unwrap().text().unwrap().all().contains("Locked content"));
    }

    #[test]
    fn sanitize_drops_metadata() {
        let raw = form_pdf();
        assert!(raw.windows(12).any(|w| w == b"Secret Title"));
        let clean = crate::security::sanitize(&raw).unwrap();
        assert!(!clean.windows(12).any(|w| w == b"Secret Title"));
        assert_eq!(from_bytes(clean).fields().len(), 3, "content kept");
    }

    #[test]
    fn sign_adds_valid_byte_range() {
        let d = from_bytes(form_pdf());
        let req = crate::security::SignRequest {
            page: 0,
            rect: [300.0, 100.0, 500.0, 150.0],
            signer_name: "Test Signer".into(),
            reason: "Approved".into(),
            location: "Jakarta".into(),
            certify: None,
        };
        let mut covered = Vec::new();
        let signed = crate::security::sign(&d.to_bytes().unwrap(), &req, |data| {
            covered = data.to_vec();
            Ok(vec![0x30, 0x82, 0x01, 0x00, 0xAB])
        })
        .unwrap();

        // /ByteRange must cover everything except the /Contents hex string.
        let text = String::from_utf8_lossy(&signed);
        let br = text.split("/ByteRange").nth(1).unwrap();
        let nums: Vec<usize> = br[br.find('[').unwrap() + 1..br.find(']').unwrap()]
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect();
        assert_eq!(nums[0], 0);
        assert_eq!(nums[2] + nums[3], signed.len());
        assert_eq!(signed[nums[1]], b'<');
        assert_eq!(signed[nums[2] - 1], b'>');
        assert!(signed[nums[1] + 1..].starts_with(b"308201") || signed[nums[1] + 1..].starts_with(b"308201".to_ascii_uppercase().as_slice()));
        let mut expect = signed[..nums[1]].to_vec();
        expect.extend_from_slice(&signed[nums[2]..]);
        assert_eq!(covered, expect, "signed bytes = byte range");

        let back = from_bytes(signed.clone());
        assert_eq!(back.signatures(), vec![("Approved".to_string(), back.signatures()[0].1.clone())]);
        assert_eq!(back.fields().len(), 4);

        // A second signature is appended; the first signed revision stays a byte-exact prefix.
        let req2 = crate::security::SignRequest { reason: "Countersigned".into(), page: 0, rect: [0.0; 4], ..req };
        let twice = crate::security::sign(&signed, &req2, |_| Ok(vec![0x30, 0x03, 0x02, 0x01, 0x01])).unwrap();
        assert!(twice.starts_with(&signed), "incremental update");
        let back = from_bytes(twice);
        assert_eq!(back.signatures().len(), 2);
        assert_eq!(back.fields().len(), 5);
    }

    /// Certificate security with a throw-away encryption certificate in the
    /// user's store (removed again). Run with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn certificate_security_roundtrip() {
        let ps = |cmd: &str| {
            let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", cmd]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let b64 = ps("$c = New-SelfSignedCertificate -Subject 'CN=Speedf PubSec Test' -CertStoreLocation Cert:\\CurrentUser\\My \
                      -KeyUsage KeyEncipherment,DataEncipherment -KeySpec KeyExchange -KeyAlgorithm RSA -KeyLength 2048 \
                      -Provider 'Microsoft Enhanced RSA and AES Cryptographic Provider' -Type DocumentEncryptionCert; \
                      [Convert]::ToBase64String($c.RawData)");
        let cleanup = || ps("Get-ChildItem Cert:\\CurrentUser\\My | Where-Object Subject -eq 'CN=Speedf PubSec Test' | Remove-Item");
        let result = std::panic::catch_unwind(|| {
            let der = crate::security::read_certificate(format!("-----BEGIN CERTIFICATE-----\n{b64}\n-----END CERTIFICATE-----").as_bytes()).unwrap();
            let mut d = new_blank(pdfium()).unwrap();
            d.add_text(0, 72.0, 760.0, "Only for the recipient", 14.0, PdfColor::BLACK).unwrap();
            let prot = crate::security::Protection {
                user_password: String::new(),
                owner_password: String::new(),
                print: crate::security::PrintLevel::HighResolution,
                changes: crate::security::ChangeLevel::None,
                allow_copy: true,
                allow_accessibility: true,
                aes256: true,
                encrypt_metadata: true,
            };
            let enc = crate::security::encrypt_for_certificates(&d.to_bytes().unwrap(), &[der], &prot).unwrap();
            assert!(crate::security::is_certificate_encrypted(&enc));
            assert!(pdfium().load_pdf_from_byte_vec(enc.clone(), None).is_err(), "PDFium alone cannot open it");
            let dir = std::env::temp_dir().join("speedf_pdf_test");
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("secured.pdf");
            std::fs::write(&file, &enc).unwrap();
            let opened = Doc::open(pdfium(), &file, None).unwrap();
            assert!(opened.all_text().unwrap().contains("Only for the recipient"));
            if let Ok(out) = std::env::var("SPEEDF_PUBSEC_OUT") {
                std::fs::write(out, &enc).unwrap();
            }
        });
        if std::env::var("SPEEDF_PUBSEC_OUT").is_err() {
            cleanup();
        }
        result.unwrap();
    }

    #[test]
    fn certification_signature_sets_docmdp() {
        let d = from_bytes(form_pdf());
        let req = crate::security::SignRequest {
            page: 0,
            rect: [0.0; 4],
            signer_name: "Certifier".into(),
            reason: String::new(),
            location: String::new(),
            certify: Some(2),
        };
        let signed = crate::security::sign(&d.to_bytes().unwrap(), &req, |_| Ok(vec![0x30, 0x03, 0x02, 0x01, 0x01])).unwrap();
        let lo = lopdf::Document::load_mem(&signed).unwrap();
        let perms = lo.catalog().unwrap().get(b"Perms").unwrap().as_dict().unwrap().clone();
        let sig = lo.get_dictionary(perms.get(b"DocMDP").unwrap().as_reference().unwrap()).unwrap();
        let reference = sig.get(b"Reference").unwrap().as_array().unwrap()[0].as_dict().unwrap();
        assert_eq!(reference.get(b"TransformMethod").unwrap().as_name().unwrap(), b"DocMDP");
        let p = reference.get(b"TransformParams").unwrap().as_dict().unwrap().get(b"P").unwrap().as_i64().unwrap();
        assert_eq!(p, 2);
        // Certification must come first.
        assert!(crate::security::sign(&signed, &req, |_| Ok(vec![0x30, 0x00])).is_err());
    }

    /// Creates a throw-away self-signed ID in the user's store, signs (with and
    /// without a timestamp, the latter needs internet), verifies, and removes
    /// the ID again. Run with `cargo test -- --ignored`.
    #[cfg(windows)] // uses the Windows certificate store and PowerShell
    #[test]
    #[ignore]
    fn real_signature_roundtrip() {
        let subject = format!("Speedf Test {}", std::process::id());
        crate::security::create_self_signed_id(&subject, "").unwrap();
        let cleanup = |s: &str| {
            let _ = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-Command", &format!("Get-ChildItem Cert:\\CurrentUser\\My | Where-Object Subject -eq 'CN={s}' | Remove-Item")])
                .status();
        };
        let result = std::panic::catch_unwind(|| {
            let cert = crate::security::Certificate::find(&subject).unwrap().expect("test ID in store");
            let d = from_bytes(form_pdf());
            let req = crate::security::SignRequest {
                page: 0,
                rect: [300.0, 100.0, 500.0, 150.0],
                signer_name: cert.subject.clone(),
                reason: "Test".into(),
                location: String::new(),
                certify: None,
            };
            let signed = crate::security::sign(&d.to_bytes().unwrap(), &req, |data| cert.sign(data, None)).unwrap();
            let checks = crate::security::verify(&signed).unwrap();
            assert_eq!(checks.len(), 1);
            let c = &checks[0];
            assert!(c.problem.is_none() && c.covers_all && !c.timestamped && !c.trusted, "{c:?}");
            assert_eq!(c.signer, subject);

            // Tampering is detected.
            let mut bad = signed.clone();
            let i = bad.windows(4).position(|w| w == b"/Tx ").unwrap_or(10);
            bad[i + 1] = b'X';
            assert!(crate::security::verify(&bad).unwrap()[0].problem.is_some(), "tampering detected");

            let stamped = crate::security::sign(&signed, &req, |data| cert.sign(data, Some("http://timestamp.digicert.com"))).unwrap();
            let checks = crate::security::verify(&stamped).unwrap();
            assert_eq!(checks.len(), 2);
            assert!(checks.iter().all(|c| c.problem.is_none()), "{checks:?}");
            assert!(checks.iter().any(|c| c.timestamped), "{checks:?}");
            assert!(checks.iter().any(|c| !c.covers_all), "first signature sees the later revision");

            // The hand-built RFC 3161 path used on macOS, checked by Windows' verifier.
            let manual = crate::security::sign(&d.to_bytes().unwrap(), &req, |data| {
                crate::tsa::timestamp(&cert.sign(data, None)?, "http://timestamp.digicert.com")
            })
            .unwrap();
            let c = &crate::security::verify(&manual).unwrap()[0];
            assert!(c.problem.is_none() && c.timestamped, "{c:?}");
        });
        cleanup(&subject);
        if let Err(p) = result {
            std::panic::resume_unwind(p);
        }
    }

    /// Drives the installed Microsoft Word; run with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn office_roundtrip() {
        let mut d = new_blank(pdfium()).unwrap();
        d.add_text(0, 72.0, 760.0, "Quarterly report draft", 18.0, PdfColor::BLACK).unwrap();
        let dir = std::env::temp_dir().join("speedf_pdf_test");
        std::fs::create_dir_all(&dir).unwrap();
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
        let (pdf, docx, back) = (
            dir.join(format!("office_in_{stamp}.pdf")),
            dir.join(format!("office_{stamp}.docx")),
            dir.join(format!("office_back_{stamp}.pdf")),
        );
        d.save_as(&pdf).unwrap();
        crate::office::pdf_to_word(&pdf, &docx).unwrap();
        crate::office::to_pdf(&docx, &back).unwrap();
        let again = Doc::open(pdfium(), &back, None).unwrap();
        assert!(again.all_text().unwrap().contains("Quarterly report"), "{}", again.all_text().unwrap());
    }

    #[test]
    fn redaction_removes_content() {
        let p = pdfium();
        let mut d = new_blank(p).unwrap();
        d.add_text(0, 72.0, 760.0, "Public SECRET text", 14.0, PdfColor::BLACK).unwrap();
        d.add_text(0, 72.0, 600.0, "WHOLE", 14.0, PdfColor::BLACK).unwrap();
        let red = image::RgbaImage::from_pixel(40, 40, image::Rgba([255, 0, 0, 255]));
        // Occupies x 300..400, y 400..500.
        d.add_image(0, 300.0, 500.0, &image::DynamicImage::ImageRgba8(red), 100.0).unwrap();
        d.add_note(0, 80.0, 610.0, "note over WHOLE", PdfColor::YELLOW).unwrap();

        // Part of a text object (search & redact), a whole text object, a quarter of the image.
        let secret = d.search("SECRET", true, false).unwrap();
        assert_eq!(d.mark_search_hits(&secret), 1);
        let w = d.search("WHOLE", true, false).unwrap()[0].rects[0];
        d.mark_redaction(
            0,
            PdfRect::new_from_values(w.bottom().value - 12.0, w.left().value - 2.0, w.top().value + 2.0, w.right().value + 2.0),
        );
        d.mark_redaction(0, PdfRect::new_from_values(400.0, 300.0, 450.0, 350.0));

        let rep = d.apply_redactions(PdfColor::BLACK, true).unwrap();
        assert!(d.redact_marks.is_empty());
        let text = d.all_text().unwrap();
        assert!(!text.contains("SECRET") && !text.contains("WHOLE"), "{text}");
        assert!(text.contains("Public") && text.contains("text"), "surviving glyphs kept: {text}");
        assert_eq!(rep.chars, "SECRET".len() + "WHOLE".len(), "{rep:?}");
        assert_eq!((rep.images, rep.annots), (1, 1), "{rep:?}");

        {
            let page = d.doc.pages().get(0).unwrap();
            let img = page
                .objects()
                .iter()
                .find_map(|o| o.as_image_object().and_then(|i| i.get_raw_image().ok()))
                .expect("partly covered image is kept")
                .to_rgba8();
            assert_eq!(img.get_pixel(5, 35)[0], 0, "covered corner painted");
            assert_eq!(img.get_pixel(35, 5)[0], 255, "uncovered corner intact");
        }

        let bytes = d.doc.save_to_bytes().unwrap();
        assert!(!bytes.windows(6).any(|w| w == b"SECRET"), "redacted text left in the file");
        let dir = std::env::temp_dir().join("speedf_pdf_test");
        std::fs::create_dir_all(&dir).unwrap();
        d.export_png(0, 1.0, &dir.join("redacted.png")).unwrap();
        d.undo().unwrap();
        assert!(d.all_text().unwrap().contains("SECRET"), "redaction is undoable");
    }
}
