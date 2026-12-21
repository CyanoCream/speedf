//! Further document operations for parity with Nitro Pro: whole-file edits
//! through lopdf, positioned text for conversions, pattern search (Smart
//! Redact), Bates numbering, page replacement, de-skew, document
//! attachments and automatic form field detection.

use super::*;

/// A word on a page, in display space (points, origin top left).
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub size: f32,
    pub bold: bool,
}

/// Words sharing a baseline, left to right.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub words: Vec<Word>,
    pub y0: f32,
    pub y1: f32,
}

impl Line {
    pub fn text(&self) -> String {
        self.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
    }
}

/// Where Bates numbers go on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

/// A field found by Forms › Form Create.
#[derive(Clone, Debug, PartialEq)]
pub struct DetectedField {
    pub page: usize,
    /// PDF space.
    pub rect: [f32; 4],
    pub checkbox: bool,
    pub name: String,
}

impl Doc {
    /// Applies a whole-file edit (usually done with lopdf) as one undo step.
    pub fn transform(&mut self, f: impl FnOnce(&[u8]) -> Result<Vec<u8>, String>) -> PResult<()> {
        let bytes = f(&self.doc.save_to_bytes()?).map_err(io_err)?;
        self.snapshot()?;
        self.reload(bytes)?;
        self.dirty = true;
        Ok(())
    }

    /// Characters with display-space boxes, font size and boldness.
    fn page_chars(&self, page: usize) -> Vec<(char, (f32, f32, f32, f32), f32, bool)> {
        let Ok(p) = self.doc.pages().get(page as PdfPageIndex) else { return Vec::new() };
        let Ok(text) = p.text() else { return Vec::new() };
        let mut out = Vec::new();
        for c in text.chars().iter() {
            let Some(ch) = c.unicode_char() else { continue };
            let Ok(b) = c.loose_bounds() else { continue };
            let Ok(d) = self.pdf_rect_to_display(page, &b) else { continue };
            let bold = c.font_weight().is_some_and(|w| matches!(w, PdfFontWeight::Weight700Bold | PdfFontWeight::Weight800 | PdfFontWeight::Weight900))
                || c.font_name().to_ascii_lowercase().contains("bold");
            out.push((ch, d, c.scaled_font_size().value, bold));
        }
        out
    }

    /// The page's text as lines of words, top to bottom.
    pub fn page_lines(&self, page: usize) -> Vec<Line> {
        let chars = self.page_chars(page);
        let mut lines: Vec<Line> = Vec::new();
        let mut word: Option<Word> = None;
        let flush = |word: &mut Option<Word>, lines: &mut Vec<Line>| {
            let Some(w) = word.take() else { return };
            let cy = (w.y0 + w.y1) / 2.0;
            match lines.iter_mut().rev().take(3).find(|l| cy > l.y0 && cy < l.y1) {
                Some(l) => {
                    l.y0 = l.y0.min(w.y0);
                    l.y1 = l.y1.max(w.y1);
                    l.words.push(w);
                }
                None => lines.push(Line { y0: w.y0, y1: w.y1, words: vec![w] }),
            }
        };
        for (ch, (x0, y0, x1, y1), size, bold) in chars {
            if ch.is_whitespace() || ch == '\u{fffe}' {
                flush(&mut word, &mut lines);
                continue;
            }
            let joins = word.as_ref().is_some_and(|w| {
                let gap = x0 - w.x1;
                gap < size.max(1.0) * 0.25 && gap > -size && ((y0 + y1) / 2.0 - (w.y0 + w.y1) / 2.0).abs() < size * 0.5
            });
            if !joins {
                flush(&mut word, &mut lines);
            }
            match word.as_mut() {
                Some(w) => {
                    w.text.push(ch);
                    w.x0 = w.x0.min(x0);
                    w.x1 = w.x1.max(x1);
                    w.y0 = w.y0.min(y0);
                    w.y1 = w.y1.max(y1);
                    w.bold &= bold;
                }
                None => word = Some(Word { text: ch.to_string(), x0, y0, x1, y1, size, bold }),
            }
        }
        flush(&mut word, &mut lines);
        for l in &mut lines {
            l.words.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        }
        lines.sort_by(|a, b| a.y0.total_cmp(&b.y0));
        lines
    }

    /// Matches of `re` in each page's text, with the PDF-space boxes of the
    /// matched characters (one box per line the match spans).
    pub fn find_pattern(&self, re: &regex::Regex) -> Vec<(usize, String, Vec<PdfRect>)> {
        let mut out = Vec::new();
        for page in 0..self.page_count() {
            let Ok(p) = self.doc.pages().get(page as PdfPageIndex) else { continue };
            let Ok(text) = p.text() else { continue };
            let mut s = String::new();
            let mut boxes: Vec<Option<PdfRect>> = Vec::new();
            for c in text.chars().iter() {
                let ch = c.unicode_char().unwrap_or(' ');
                // Line ends come as CR LF; one space keeps patterns that span lines matching.
                if ch == '\r' {
                    continue;
                }
                let ch = if ch == '\n' || ch == '\u{fffe}' { ' ' } else { ch };
                for _ in 0..ch.len_utf8() {
                    boxes.push(c.loose_bounds().ok());
                }
                s.push(ch);
            }
            for m in re.find_iter(&s) {
                let mut rects: Vec<PdfRect> = Vec::new();
                for b in boxes[m.start()..m.end()].iter().flatten() {
                    match rects.last_mut() {
                        Some(r) if (r.bottom().value - b.bottom().value).abs() < 2.0 && b.left().value >= r.left().value - 1.0 => *r = union(r, b),
                        _ => rects.push(*b),
                    }
                }
                if !rects.is_empty() {
                    out.push((page, m.as_str().to_string(), rects));
                }
            }
        }
        out
    }

    /// Renders page `index` as it would look after `f`, leaving this
    /// document unchanged (preview in the Watermark / Header & Footer /
    /// Bates dialogs).
    pub fn preview(&self, index: usize, scale: f32, f: impl FnOnce(&mut Doc) -> PResult<()>) -> PResult<(usize, usize, Vec<u8>)> {
        let doc = self.pdfium.load_pdf_from_byte_vec(self.doc.save_to_bytes()?, self.password.as_deref())?;
        let mut tmp = Doc::from_doc(self.pdfium, doc, None, String::new());
        tmp.password = self.password.clone();
        tmp.show_annotations = self.show_annotations;
        tmp.view_rotation = self.view_rotation;
        f(&mut tmp)?;
        tmp.render(index, scale)
    }

    /// Page Layout › Watermark: text across the middle of every page.
    pub fn watermark(&mut self, text: &str, size: f32, color: PdfColor, angle: f32) -> PResult<()> {
        use crate::pdfx::{add_pagination, PageMark, Pagination};
        let rgb = [color.red() as f32 / 255.0, color.green() as f32 / 255.0, color.blue() as f32 / 255.0];
        let opacity = color.alpha() as f32 / 255.0;
        let tw = crate::pdfx::text_width(text, size, true);
        self.transform(|b| {
            add_pagination(b, Pagination::Watermark, |_, bx| {
                let (cx, cy) = ((bx[0] + bx[2]) / 2.0, (bx[1] + bx[3]) / 2.0);
                let (s, c) = angle.to_radians().sin_cos();
                // Centre the rotated text on the page.
                let (hx, hy) = (tw / 2.0, size / 3.0);
                let x = cx - (hx * c - hy * s);
                let y = cy - (hx * s + hy * c);
                vec![PageMark { text: text.to_string(), x, y, size, angle, rgb, opacity, bold: true }]
            })
        })
    }

    /// Header & Footer: page numbering; `fmt` supports {n} and {N}.
    pub fn page_numbers(&mut self, fmt: &str, size: f32, at_top: bool) -> PResult<()> {
        use crate::pdfx::{add_pagination, PageMark, Pagination};
        let total = self.page_count();
        let kind = if at_top { Pagination::Header } else { Pagination::Footer };
        self.transform(|b| {
            add_pagination(b, kind, |i, bx| {
                let label = fmt.replace("{n}", &(i + 1).to_string()).replace("{N}", &total.to_string());
                let tw = crate::pdfx::text_width(&label, size, false);
                let y = if at_top { bx[3] - 30.0 } else { bx[1] + 24.0 };
                vec![PageMark { text: label, x: (bx[0] + bx[2] - tw) / 2.0, y, size, angle: 0.0, rgb: [0.0; 3], opacity: 1.0, bold: false }]
            })
        })
    }

    /// Page Layout › Bates Number: `prefix` + zero-padded number + `suffix`.
    pub fn bates(&mut self, prefix: &str, suffix: &str, start: u64, digits: usize, corner: Corner, size: f32) -> PResult<()> {
        use crate::pdfx::{add_pagination, PageMark, Pagination};
        self.transform(|b| {
            add_pagination(b, Pagination::Bates, |i, bx| {
                let label = format!("{prefix}{:0width$}{suffix}", start + i as u64, width = digits);
                let tw = crate::pdfx::text_width(&label, size, false);
                let x = match corner {
                    Corner::TopLeft | Corner::BottomLeft => bx[0] + 36.0,
                    Corner::TopCenter | Corner::BottomCenter => (bx[0] + bx[2] - tw) / 2.0,
                    Corner::TopRight | Corner::BottomRight => bx[2] - 36.0 - tw,
                };
                let y = match corner {
                    Corner::TopLeft | Corner::TopCenter | Corner::TopRight => bx[3] - 30.0,
                    _ => bx[1] + 20.0,
                };
                vec![PageMark { text: label, x, y, size, angle: 0.0, rgb: [0.0; 3], opacity: 1.0, bold: false }]
            })
        })
    }

    /// Removes watermarks, headers/footers or Bates numbers; returns the pages changed.
    pub fn remove_pagination(&mut self, kinds: &[crate::pdfx::Pagination]) -> PResult<usize> {
        let mut n = 0;
        self.transform(|b| crate::pdfx::remove_pagination(b, kinds).map(|(out, k)| {
            n = k;
            out
        }))?;
        Ok(n)
    }

    /// Page Layout › Replace: pages `at` (0-based, inclusive) are replaced by
    /// pages `src` of another PDF.
    pub fn replace_pages(&mut self, path: &Path, src: (usize, usize), at: (usize, usize)) -> PResult<()> {
        let bytes = std::fs::read(path).map_err(PdfiumError::IoError)?;
        let other = self.pdfium.load_pdf_from_byte_vec(bytes, None)?;
        let n = other.pages().len() as usize;
        if src.0 > src.1 || src.1 >= n || at.0 > at.1 || at.1 >= self.page_count() {
            return Err(PdfiumError::PageIndexOutOfBounds);
        }
        self.redact_marks.clear();
        self.edit(|doc, _| {
            for i in (at.0..=at.1).rev() {
                doc.pages().get(i as PdfPageIndex)?.delete()?;
            }
            doc.pages_mut().copy_page_range_from_document(&other, src.0 as PdfPageIndex..=src.1 as PdfPageIndex, at.0 as PdfPageIndex)
        })
    }

    /// Skew of a scanned page in degrees (positive: text runs down to the
    /// right), found by maximising the sharpness of the row profile.
    pub fn detect_skew(&self, page: usize) -> PResult<f32> {
        let (w, h, rgba) = self.render(page, 1.0)?;
        let mut dark: Vec<(f32, f32)> = Vec::new();
        for y in (0..h).step_by(1) {
            for x in (0..w).step_by(2) {
                let i = (y * w + x) * 4;
                let l = (rgba[i] as u32 * 3 + rgba[i + 1] as u32 * 6 + rgba[i + 2] as u32) / 10;
                if l < 110 {
                    dark.push((x as f32, y as f32));
                }
            }
        }
        if dark.len() < 50 {
            return Ok(0.0);
        }
        let score = |deg: f32| -> f64 {
            let (s, c) = deg.to_radians().sin_cos();
            let mut hist = vec![0u32; h * 2 + w];
            for &(x, y) in &dark {
                let yy = (y * c - x * s + w as f32) as usize;
                if let Some(b) = hist.get_mut(yy) {
                    *b += 1;
                }
            }
            hist.iter().map(|&v| (v as f64) * (v as f64)).sum()
        };
        let mut best = (0.0f32, score(0.0));
        let mut deg = -6.0f32;
        while deg <= 6.0 {
            let sc = score(deg);
            if sc > best.1 {
                best = (deg, sc);
            }
            deg += 0.25;
        }
        // Refine around the best coarse angle.
        let centre = best.0;
        let mut d = centre - 0.25;
        while d <= centre + 0.25 {
            let sc = score(d);
            if sc > best.1 {
                best = (d, sc);
            }
            d += 0.05;
        }
        Ok(best.0)
    }

    /// Page Layout › Auto De-skew: straightens the images of a scanned page.
    /// Returns the correction applied in degrees (0 when the page is straight
    /// or has no images).
    pub fn deskew(&mut self, page: usize) -> PResult<f32> {
        let angle = self.detect_skew(page)?;
        if angle.abs() < 0.2 {
            return Ok(0.0);
        }
        let has_image = self.doc.pages().get(page as PdfPageIndex)?.objects().iter().any(|o| o.object_type() == PdfPageObjectType::Image);
        if !has_image {
            return Ok(0.0);
        }
        self.edit(|doc, _| {
            let mut p = doc.pages().get(page as PdfPageIndex)?;
            let (cx, cy) = (p.width().value / 2.0, p.height().value / 2.0);
            // Rotate counter-clockwise (PDF space) by the visual clockwise skew.
            let (s, c) = angle.to_radians().sin_cos();
            let m = PdfMatrix::new(c, s, -s, c, cx - c * cx + s * cy, cy - s * cx - c * cy);
            let n = p.objects().len();
            for i in 0..n {
                let mut o = p.objects().get(i)?;
                if o.object_type() == PdfPageObjectType::Image {
                    o.apply_matrix(m)?;
                }
            }
            p.regenerate_content()?;
            Ok(())
        })?;
        Ok(angle)
    }

    // -------------------------------------------------------------- compare

    /// Review › Compare: word differences against an older version, as
    /// marks for this document — green highlights on added words and notes
    /// where words were removed. Returns the marks and (added, removed) counts.
    pub fn compare_with(&self, old: &Doc) -> (Vec<crate::pdfx::Mark>, usize, usize) {
        use crate::pdfx::Mark;
        use crate::smart::{diff, Edit};
        let mut marks = Vec::new();
        let (mut added, mut removed) = (0, 0);
        for page in 0..self.page_count().max(old.page_count()) {
            if page >= self.page_count() {
                let lost: usize = old.page_lines(page).iter().map(|l| l.words.len()).sum();
                removed += lost;
                marks.push(Mark::Note { page: self.page_count() - 1, at: (20.0, 40.0), color: [0.9, 0.2, 0.2], contents: format!("Page {} of the older version was removed ({lost} words)", page + 1) });
                continue;
            }
            let new_words: Vec<Word> = self.page_lines(page).into_iter().flat_map(|l| l.words).collect();
            let old_words: Vec<String> = if page < old.page_count() { old.page_lines(page).into_iter().flat_map(|l| l.words).map(|w| w.text).collect() } else { Vec::new() };
            let texts: Vec<String> = new_words.iter().map(|w| w.text.clone()).collect();
            let (edits, gone) = diff(&old_words, &texts);
            // Added words, merged per line into highlight boxes.
            let mut rects: Vec<[f32; 4]> = Vec::new();
            let mut words_added: Vec<String> = Vec::new();
            for (w, e) in new_words.iter().zip(&edits) {
                if *e != Edit::Added {
                    continue;
                }
                added += 1;
                words_added.push(w.text.clone());
                let Ok(r) = self.display_box_to_pdf(page, (w.x0, w.y0), (w.x1, w.y1)) else { continue };
                let r = [r.left().value, r.bottom().value, r.right().value, r.top().value];
                match rects.last_mut() {
                    Some(l) if (l[1] - r[1]).abs() < 2.0 && r[0] - l[2] < 12.0 => {
                        l[2] = l[2].max(r[2]);
                        l[3] = l[3].max(r[3]);
                    }
                    _ => rects.push(r),
                }
            }
            if !rects.is_empty() {
                marks.push(Mark::Highlight { page, rects, color: [0.45, 0.85, 0.45], contents: format!("Added: {}", words_added.join(" ")) });
            }
            for (before, words) in gone {
                removed += words.len();
                let at = new_words
                    .get(before)
                    .or_else(|| new_words.last())
                    .and_then(|w| self.display_to_pdf(page, w.x0, w.y0).ok())
                    .unwrap_or((20.0, self.sizes[page].1 - 20.0));
                marks.push(Mark::Note { page, at: (at.0 - 8.0, at.1 + 14.0), color: [0.95, 0.35, 0.3], contents: format!("Removed: {}", words.join(" ")) });
            }
        }
        (marks, added, removed)
    }

    /// OCR › "Searchable and Editable": the recognised (invisible) text is
    /// made visible and the page image removed, so the text can be edited.
    pub fn make_ocr_editable(&mut self, pages: &[usize]) -> PResult<()> {
        self.edit(|doc, _| {
            for &pi in pages {
                let mut p = doc.pages().get(pi as PdfPageIndex)?;
                for i in (0..p.objects().len()).rev() {
                    let is_image = {
                        let mut o = p.objects().get(i)?;
                        if let Some(t) = o.as_text_object_mut() {
                            if t.render_mode() == PdfPageTextRenderMode::Invisible {
                                t.set_render_mode(PdfPageTextRenderMode::FilledUnstroked)?;
                                t.set_fill_color(PdfColor::BLACK)?;
                            }
                        }
                        o.object_type() == PdfPageObjectType::Image
                    };
                    if is_image {
                        p.objects_mut().remove_object_at_index(i)?;
                    }
                }
                p.regenerate_content()?;
            }
            Ok(())
        })
    }

    /// Runs the form's simple calculations after a value changed (same undo step).
    pub(crate) fn recalculate_fields(&mut self) -> PResult<()> {
        let bytes = self.doc.save_to_bytes()?;
        let (out, changed) = crate::formx::recalculate(&bytes).map_err(io_err)?;
        if changed {
            self.reload(out)?;
        }
        Ok(())
    }

    // ---------------------------------------------------- comment search

    /// Search › Include Comments: comments whose text contains `query`.
    pub fn search_comments(&self, query: &str, match_case: bool) -> Vec<SearchHit> {
        let q = if match_case { query.to_string() } else { query.to_lowercase() };
        if q.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (pi, page) in self.doc.pages().iter().enumerate() {
            for a in page.annotations().iter() {
                let Some(text) = a.contents() else { continue };
                let hay = if match_case { text.clone() } else { text.to_lowercase() };
                if hay.contains(&q) {
                    let rects = a.bounds().map(|b| vec![b]).unwrap_or_default();
                    out.push(SearchHit { page: pi, rects, comment: Some(text) });
                }
            }
        }
        out
    }

    // --------------------------------------------------------- attachments

    /// Files attached to the document (not to a comment): (name, size).
    pub fn attachments(&self) -> Vec<(String, usize)> {
        self.doc.attachments().iter().map(|a| (a.name(), a.len())).collect()
    }

    pub fn attachment_bytes(&self, index: usize) -> PResult<Vec<u8>> {
        self.doc.attachments().get(index as PdfAttachmentIndex)?.save_to_bytes()
    }

    pub fn add_attachment(&mut self, path: &Path) -> PResult<()> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into());
        let bytes = std::fs::read(path).map_err(PdfiumError::IoError)?;
        self.edit(|doc, _| doc.attachments_mut().create_attachment_from_bytes(&name, &bytes).map(|_| ()))
    }

    pub fn delete_attachment(&mut self, index: usize) -> PResult<()> {
        self.edit(|doc, _| doc.attachments_mut().delete_at_index(index as PdfAttachmentIndex))
    }

    // ---------------------------------------------------------- form create

    /// Forms › Form Create: finds places that look like form fields: runs of
    /// underscores, empty boxes drawn on the page (text fields) and small
    /// empty squares (checkboxes). Existing fields are skipped.
    pub fn detect_fields(&self) -> Vec<DetectedField> {
        let mut out: Vec<DetectedField> = Vec::new();
        let mut used: Vec<String> = self.fields().into_iter().map(|f| f.name).collect();
        let name_for = |label: &str, used: &mut Vec<String>| -> String {
            let base: String = label.trim().trim_end_matches(':').chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect::<String>().trim().replace(' ', "_");
            let base = if base.is_empty() { "Text".to_string() } else { base };
            let mut name = base.clone();
            let mut k = 2;
            while used.contains(&name) {
                name = format!("{base}_{k}");
                k += 1;
            }
            used.push(name.clone());
            name
        };
        for page in 0..self.page_count() {
            let existing: Vec<(f32, f32, f32, f32)> = self.page_fields(page).into_iter().map(|(_, b)| b).collect();
            let free = |b: (f32, f32, f32, f32)| !existing.iter().any(|e| e.0 < b.2 && b.0 < e.2 && e.1 < b.3 && b.1 < e.3);
            let lines = self.page_lines(page);
            // Underscore runs.
            for l in &lines {
                for (wi, w) in l.words.iter().enumerate() {
                    if w.text.chars().filter(|c| *c == '_').count() < 4 {
                        continue;
                    }
                    let b = (w.x0, w.y1 - w.size * 1.25, w.x1, w.y1 + 1.0);
                    if !free(b) {
                        continue;
                    }
                    let label = if wi > 0 { l.words[..wi].iter().rev().take(3).rev().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ") } else { String::new() };
                    if let Ok(r) = self.display_box_to_pdf(page, (b.0, b.1), (b.2, b.3)) {
                        out.push(DetectedField {
                            page,
                            rect: [r.left().value, r.bottom().value, r.right().value, r.top().value],
                            checkbox: false,
                            name: name_for(&label, &mut used),
                        });
                    }
                }
            }
            // Empty drawn boxes.
            let Ok(p) = self.doc.pages().get(page as PdfPageIndex) else { continue };
            let Ok(text) = p.text() else { continue };
            for o in p.objects().iter() {
                if o.object_type() != PdfPageObjectType::Path {
                    continue;
                }
                let Ok(q) = o.bounds() else { continue };
                let r = q.to_rect();
                let (w, h) = (r.width().value, r.height().value);
                let square = (6.0..=24.0).contains(&w) && (w - h).abs() < 2.5;
                let field = w >= 40.0 && (10.0..=60.0).contains(&h);
                if !square && !field {
                    continue;
                }
                if !text.inside_rect(r).trim().is_empty() {
                    continue;
                }
                let Ok(b) = self.pdf_rect_to_display(page, &r) else { continue };
                if !free(b) || out.iter().any(|d| d.page == page && (d.rect[0] - r.left().value).abs() < 2.0 && (d.rect[1] - r.bottom().value).abs() < 2.0) {
                    continue;
                }
                // Label: nearest words to the left on the same line.
                let cy = (b.1 + b.3) / 2.0;
                let label = lines
                    .iter()
                    .find(|l| cy > l.y0 - 2.0 && cy < l.y1 + 2.0)
                    .map(|l| l.words.iter().filter(|w| w.x1 <= b.0 + 1.0).rev().take(3).collect::<Vec<_>>().into_iter().rev().map(|w| w.text.clone()).collect::<Vec<_>>().join(" "))
                    .unwrap_or_default();
                out.push(DetectedField {
                    page,
                    rect: [r.left().value, r.bottom().value, r.right().value, r.top().value],
                    checkbox: square,
                    name: name_for(if label.is_empty() && square { "Check" } else { &label }, &mut used),
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::pdfium;
    use super::*;

    #[test]
    fn lines_and_patterns() {
        let mut d = new_blank(pdfium()).unwrap();
        d.add_text(0, 72.0, 760.0, "Contact budi@example.com or +62 812-3456-7890", 12.0, PdfColor::BLACK).unwrap();
        d.add_text(0, 72.0, 700.0, "Second line", 12.0, PdfColor::BLACK).unwrap();
        let lines = d.page_lines(0);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0].words[0].text, "Contact");
        assert_eq!(lines[1].text(), "Second line");
        let re = regex::Regex::new(r"[\w.+-]+@[\w-]+\.[\w.]+").unwrap();
        let hits = d.find_pattern(&re);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1, "budi@example.com");
    }

    #[test]
    fn deskew_straightens_scan() {
        // A page image with text lines tilted by 3 degrees.
        let mut img = image::RgbImage::from_pixel(800, 1000, image::Rgb([255, 255, 255]));
        let t = 3f32.to_radians().tan();
        for row in 0..12 {
            let y0 = 100.0 + row as f32 * 60.0;
            for x in 80..720 {
                for dy in 0..8 {
                    if (x / 6) % 4 != 3 {
                        let y = (y0 + x as f32 * t) as u32 + dy;
                        img.put_pixel(x, y, image::Rgb([0, 0, 0]));
                    }
                }
            }
        }
        let dir = std::env::temp_dir().join("speedf_pdf_test");
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("skewed.png");
        img.save(&png).unwrap();
        let mut d = from_images(pdfium(), &[png]).unwrap();
        let skew = d.detect_skew(0).unwrap();
        assert!((skew - 3.0).abs() < 0.5, "detected {skew}");
        let fixed = d.deskew(0).unwrap();
        assert!(fixed.abs() > 2.0);
        let after = d.detect_skew(0).unwrap();
        assert!(after.abs() < 0.6, "still {after}");
    }

    #[test]
    fn pagination_marks_can_be_removed() {
        use crate::pdfx::Pagination;
        // Artifacts are drawn but (as the PDF spec intends) not part of the
        // extracted text, so check the drawing and the content streams.
        let raw = |d: &Doc| String::from_utf8_lossy(&d.to_bytes().unwrap()).into_owned();
        let red = |d: &Doc| {
            let (w, h, rgba) = d.render(0, 1.0).unwrap();
            (0..w * h).filter(|i| rgba[i * 4] > 150 && rgba[i * 4 + 1] < 120).count()
        };
        let mut d = new_blank(pdfium()).unwrap();
        d.add_text(0, 72.0, 760.0, "Body text", 12.0, PdfColor::BLACK).unwrap();
        assert_eq!(red(&d), 0);
        d.watermark("DRAFT", 60.0, PdfColor::new(220, 0, 0, 200), 45.0).unwrap();
        assert!(red(&d) > 500, "watermark drawn");
        d.page_numbers("Page {n} of {N}", 10.0, false).unwrap();
        d.bates("ABC", "", 7, 4, Corner::BottomRight, 9.0).unwrap();
        let b = d.to_bytes().unwrap();
        let lo = lopdf::Document::load_mem(&b).unwrap();
        let content = String::from_utf8_lossy(&lo.get_page_content(*lo.get_pages().get(&1).unwrap())).into_owned();
        assert!(content.contains("(DRAFT)") && content.contains("(Page 1 of 1)") && content.contains("(ABC0007)"), "{content}");
        assert_eq!(d.remove_pagination(&[Pagination::Watermark]).unwrap(), 1);
        assert_eq!(red(&d), 0, "watermark removed");
        d.remove_pagination(&[Pagination::Header, Pagination::Footer, Pagination::Bates]).unwrap();
        let b = d.to_bytes().unwrap();
        let lo = lopdf::Document::load_mem(&b).unwrap();
        let content = String::from_utf8_lossy(&lo.get_page_content(*lo.get_pages().get(&1).unwrap())).into_owned();
        assert!(!content.contains("Page 1 of 1") && !content.contains("ABC0007"), "{content}");
        assert!(d.all_text().unwrap().contains("Body text"));
        let _ = raw;
    }

    #[test]
    fn outline_is_read_back() {
        let mut d = new_blank(pdfium()).unwrap();
        d.insert_blank(1).unwrap();
        let items = vec![
            crate::pdfx::Bookmark { title: "Intro".into(), page: Some(0), depth: 0 },
            crate::pdfx::Bookmark { title: "Part".into(), page: Some(1), depth: 1 },
        ];
        d.transform(|b| crate::pdfx::set_outline(b, &items)).unwrap();
        let got: Vec<(String, Option<usize>, usize)> = d.outline.iter().map(|o| (o.title.clone(), o.page, o.depth)).collect();
        assert_eq!(got, vec![("Intro".to_string(), Some(0), 0), ("Part".to_string(), Some(1), 1)]);
    }

    #[test]
    fn attachments_roundtrip() {
        let mut d = new_blank(pdfium()).unwrap();
        let dir = std::env::temp_dir().join("speedf_pdf_test");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("note.txt");
        std::fs::write(&f, b"hello").unwrap();
        d.add_attachment(&f).unwrap();
        assert_eq!(d.attachments(), vec![("note.txt".to_string(), 5)]);
        assert_eq!(d.attachment_bytes(0).unwrap(), b"hello");
        d.delete_attachment(0).unwrap();
        assert!(d.attachments().is_empty());
    }

    #[test]
    fn form_create_finds_blanks() {
        let mut d = new_blank(pdfium()).unwrap();
        d.add_text(0, 72.0, 760.0, "Name: ____________", 12.0, PdfColor::BLACK).unwrap();
        let found = d.detect_fields();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].name, "Name");
        assert!(!found[0].checkbox);
    }
}
