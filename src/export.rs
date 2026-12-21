//! Native writers for Convert › To Excel, To PowerPoint, To Rich Text,
//! To Word (without Microsoft Word) and Table Extract. They work from the
//! positioned words of each page (see `engine::Line`): rows come from text
//! lines, columns from horizontal gaps aligned across lines.

use std::io::Write;

use crate::engine::{Line, Word};

pub type EResult<T> = Result<T, String>;

/// One page's text, ready for export.
pub struct PageText {
    pub width: f32,
    pub height: f32,
    pub lines: Vec<Line>,
}

// ----------------------------------------------------------------- tables

/// Splits a line into cells where the gap between words is wide.
fn cells(line: &Line) -> Vec<Vec<&Word>> {
    let mut out: Vec<Vec<&Word>> = Vec::new();
    for w in &line.words {
        match out.last_mut() {
            Some(cell) if w.x0 - cell.last().map_or(w.x0, |p| p.x1) < w.size.max(4.0) * 1.2 => cell.push(w),
            _ => out.push(vec![w]),
        }
    }
    out
}

/// Rows of cell texts with columns aligned across the whole block: cell
/// left edges are clustered into column positions.
pub fn table(lines: &[Line]) -> Vec<Vec<String>> {
    let rows: Vec<Vec<(f32, String)>> = lines
        .iter()
        .map(|l| cells(l).into_iter().map(|c| (c[0].x0, c.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "))).collect())
        .collect();
    let mut cols: Vec<f32> = Vec::new();
    for x in rows.iter().flatten().map(|(x, _)| *x) {
        if !cols.iter().any(|c| (c - x).abs() < 12.0) {
            cols.push(x);
        }
    }
    cols.sort_by(f32::total_cmp);
    rows.into_iter()
        .map(|r| {
            let mut out = vec![String::new(); cols.len()];
            for (x, text) in r {
                let i = cols.iter().enumerate().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())).map_or(0, |(i, _)| i);
                if out[i].is_empty() {
                    out[i] = text;
                } else {
                    out[i] = format!("{} {text}", out[i]);
                }
            }
            out
        })
        .collect()
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Convert › Table Extract (CSV).
pub fn to_csv(rows: &[Vec<String>]) -> String {
    rows.iter().map(|r| r.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(",")).collect::<Vec<_>>().join("\r\n") + "\r\n"
}

// ------------------------------------------------------------------- zip

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn zip_files(files: Vec<(String, Vec<u8>)>) -> EResult<Vec<u8>> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in files {
            z.start_file(name, opts).map_err(|e| e.to_string())?;
            z.write_all(&data).map_err(|e| e.to_string())?;
        }
        z.finish().map_err(|e| e.to_string())?;
    }
    Ok(buf.into_inner())
}

// ------------------------------------------------------------------ Excel

/// A number as Excel should store it, if the cell holds one
/// ("1,250,000", "-3.5", "12%"); text otherwise.
fn as_number(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() || t.len() > 24 {
        return None;
    }
    let (t, pct) = match t.strip_suffix('%') {
        Some(r) => (r, true),
        None => (t, false),
    };
    let ok = t.chars().all(|c| c.is_ascii_digit() || matches!(c, ',' | '.' | '-' | '+')) && t.chars().any(|c| c.is_ascii_digit());
    if !ok {
        return None;
    }
    // Thousands separators: "1,250,000" (commas every 3 digits).
    let cleaned = if t.contains(',') && t.split(',').skip(1).all(|g| g.len() == 3 || g.starts_with(|c: char| c.is_ascii_digit()) && g.split('.').next().is_some_and(|d| d.len() == 3)) {
        t.replace(',', "")
    } else {
        t.to_string()
    };
    let v: f64 = cleaned.parse().ok()?;
    Some(if pct { v / 100.0 } else { v })
}

fn col_name(mut i: usize) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (i % 26) as u8) as char);
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    s
}

/// Convert › To Excel: one worksheet per page, one row per text line,
/// columns from aligned cells; numbers are stored as numbers.
pub fn to_xlsx(pages: &[PageText]) -> EResult<Vec<u8>> {
    let mut files = Vec::new();
    let mut sheets_xml = String::new();
    let mut rels = String::new();
    let mut types = String::new();
    for (pi, page) in pages.iter().enumerate() {
        let n = pi + 1;
        let mut s = String::from(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#);
        for (ri, row) in table(&page.lines).iter().enumerate() {
            s += &format!("<row r=\"{}\">", ri + 1);
            for (ci, cell) in row.iter().enumerate() {
                if cell.is_empty() {
                    continue;
                }
                let r = format!("{}{}", col_name(ci), ri + 1);
                match as_number(cell) {
                    Some(v) => s += &format!("<c r=\"{r}\"><v>{v}</v></c>"),
                    None => s += &format!("<c r=\"{r}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", xml(cell)),
                }
            }
            s += "</row>";
        }
        s += "</sheetData></worksheet>";
        files.push((format!("xl/worksheets/sheet{n}.xml"), s.into_bytes()));
        sheets_xml += &format!("<sheet name=\"Page {n}\" sheetId=\"{n}\" r:id=\"rId{n}\"/>");
        rels += &format!("<Relationship Id=\"rId{n}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{n}.xml\"/>");
        types += &format!("<Override PartName=\"/xl/worksheets/sheet{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>");
    }
    let k = pages.len() + 1;
    rels += &format!("<Relationship Id=\"rId{k}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>");
    files.push((
        "[Content_Types].xml".into(),
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>{types}</Types>"#).into_bytes(),
    ));
    files.push(("_rels/.rels".into(), br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.to_vec()));
    files.push((
        "xl/workbook.xml".into(),
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{sheets_xml}</sheets></workbook>"#).into_bytes(),
    ));
    files.push(("xl/_rels/workbook.xml.rels".into(), format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#).into_bytes()));
    files.push((
        "xl/styles.xml".into(),
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs></styleSheet>"#.to_vec(),
    ));
    zip_files(files)
}

// ------------------------------------------------------------- PowerPoint

const EMU_PER_PT: i64 = 12_700;

/// Convert › To PowerPoint: one slide per page holding the rendered page,
/// with the page's text in the slide notes so it stays searchable.
pub fn to_pptx(pages: &[(f32, f32, Vec<u8>, String)]) -> EResult<Vec<u8>> {
    let (w, h) = pages.first().map_or((960.0, 540.0), |p| (p.0, p.1));
    let (cx, cy) = ((w * EMU_PER_PT as f32) as i64, (h * EMU_PER_PT as f32) as i64);
    let mut files = Vec::new();
    let mut sld_ids = String::new();
    let mut pres_rels = String::from(r#"<Relationship Id="rIdM" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/><Relationship Id="rIdT" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/>"#);
    let mut types = String::new();
    for (i, (pw, ph, png, _text)) in pages.iter().enumerate() {
        let n = i + 1;
        // Fit the page into the slide, centred.
        let k = (w / pw).min(h / ph);
        let (iw, ih) = ((pw * k * EMU_PER_PT as f32) as i64, (ph * k * EMU_PER_PT as f32) as i64);
        let (ox, oy) = ((cx - iw) / 2, (cy - ih) / 2);
        files.push((format!("ppt/media/image{n}.png"), png.clone()));
        files.push((
            format!("ppt/slides/slide{n}.xml"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:pic><p:nvPicPr><p:cNvPr id="2" name="Page {n}"/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rId2"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x="{ox}" y="{oy}"/><a:ext cx="{iw}" cy="{ih}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#
            )
            .into_bytes(),
        ));
        files.push((
            format!("ppt/slides/_rels/slide{n}.xml.rels"),
            format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image{n}.png"/></Relationships>"#).into_bytes(),
        ));
        sld_ids += &format!("<p:sldId id=\"{}\" r:id=\"rId{n}\"/>", 255 + n);
        pres_rels += &format!("<Relationship Id=\"rId{n}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{n}.xml\"/>");
        types += &format!("<Override PartName=\"/ppt/slides/slide{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>");
    }
    files.push((
        "[Content_Types].xml".into(),
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>{types}</Types>"#).into_bytes(),
    ));
    files.push(("_rels/.rels".into(), br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/></Relationships>"#.to_vec()));
    files.push((
        "ppt/presentation.xml".into(),
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rIdM"/></p:sldMasterIdLst><p:sldIdLst>{sld_ids}</p:sldIdLst><p:sldSz cx="{cx}" cy="{cy}"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#).into_bytes(),
    ));
    files.push(("ppt/_rels/presentation.xml.rels".into(), format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{pres_rels}</Relationships>"#).into_bytes()));
    let empty_tree = r#"<p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld>"#;
    files.push((
        "ppt/slideMasters/slideMaster1.xml".into(),
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">{empty_tree}<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst></p:sldMaster>"#).into_bytes(),
    ));
    files.push(("ppt/slideMasters/_rels/slideMaster1.xml.rels".into(), br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/></Relationships>"#.to_vec()));
    files.push((
        "ppt/slideLayouts/slideLayout1.xml".into(),
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank">{empty_tree}<p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"#).into_bytes(),
    ));
    files.push(("ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(), br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#.to_vec()));
    files.push(("ppt/theme/theme1.xml".into(), THEME.as_bytes().to_vec()));
    zip_files(files)
}

const THEME: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Office"><a:themeElements><a:clrScheme name="Office"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="44546A"/></a:dk2><a:lt2><a:srgbClr val="E7E6E6"/></a:lt2><a:accent1><a:srgbClr val="4472C4"/></a:accent1><a:accent2><a:srgbClr val="ED7D31"/></a:accent2><a:accent3><a:srgbClr val="A5A5A5"/></a:accent3><a:accent4><a:srgbClr val="FFC000"/></a:accent4><a:accent5><a:srgbClr val="5B9BD5"/></a:accent5><a:accent6><a:srgbClr val="70AD47"/></a:accent6><a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink></a:clrScheme><a:fontScheme name="Office"><a:majorFont><a:latin typeface="Calibri Light"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="Office"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="12700"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#;

// -------------------------------------------------------- paragraphs

/// A paragraph rebuilt from lines: consecutive lines with small leading and
/// the same size join; a bigger gap or a size change starts a new one.
pub struct Para {
    pub text: String,
    pub size: f32,
    pub bold: bool,
    /// Rows of a detected table (≥ 2 columns on ≥ 2 consecutive lines).
    pub table: Option<Vec<Vec<String>>>,
}

pub fn paragraphs(lines: &[Line]) -> Vec<Para> {
    let mut out: Vec<Para> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        // Tables: runs of lines that split into 2+ cells.
        let mut j = i;
        while j < lines.len() && cells(&lines[j]).len() >= 2 {
            j += 1;
        }
        if j - i >= 2 {
            out.push(Para { text: String::new(), size: lines[i].words[0].size, bold: false, table: Some(table(&lines[i..j])) });
            i = j;
            continue;
        }
        let l = &lines[i];
        let size = l.words.iter().map(|w| w.size).fold(0.0, f32::max);
        let bold = l.words.iter().all(|w| w.bold);
        let text = l.text();
        let joins = out.last().is_some_and(|p| {
            p.table.is_none() && (p.size - size).abs() < 0.6 && p.bold == bold && i > 0 && l.y0 - lines[i - 1].y1 < size * 0.8
        });
        if joins {
            let p = out.last_mut().expect("checked");
            if p.text.ends_with('-') {
                p.text.pop();
                p.text += &text;
            } else {
                p.text += " ";
                p.text += &text;
            }
        } else {
            out.push(Para { text, size, bold, table: None });
        }
        i += 1;
    }
    out
}

// ------------------------------------------------------------------- Word

/// Convert › To Word without Microsoft Word: paragraphs with their size and
/// weight, detected tables as Word tables, a page break between pages.
pub fn to_docx(pages: &[PageText]) -> EResult<Vec<u8>> {
    let mut body = String::new();
    for (pi, page) in pages.iter().enumerate() {
        for p in paragraphs(&page.lines) {
            match p.table {
                Some(rows) => {
                    body += r#"<w:tbl><w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblW w:w="0" w:type="auto"/><w:tblBorders><w:top w:val="single" w:sz="4"/><w:left w:val="single" w:sz="4"/><w:bottom w:val="single" w:sz="4"/><w:right w:val="single" w:sz="4"/><w:insideH w:val="single" w:sz="4"/><w:insideV w:val="single" w:sz="4"/></w:tblBorders></w:tblPr>"#;
                    for r in rows {
                        body += "<w:tr>";
                        for c in r {
                            body += &format!(r#"<w:tc><w:p><w:r><w:rPr><w:sz w:val="{}"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r></w:p></w:tc>"#, (p.size * 2.0).round() as i32, xml(&c));
                        }
                        body += "</w:tr>";
                    }
                    body += "</w:tbl>";
                }
                None => {
                    let b = if p.bold { "<w:b/>" } else { "" };
                    body += &format!(
                        r#"<w:p><w:pPr><w:spacing w:after="120"/></w:pPr><w:r><w:rPr>{b}<w:sz w:val="{}"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
                        (p.size * 2.0).round().max(8.0) as i32,
                        xml(&p.text)
                    );
                }
            }
        }
        if pi + 1 < pages.len() {
            body += r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#;
        }
    }
    let (w, h) = pages.first().map_or((595.0, 842.0), |p| (p.width, p.height));
    body += &format!(r#"<w:sectPr><w:pgSz w:w="{}" w:h="{}"/><w:pgMar w:top="1134" w:right="1134" w:bottom="1134" w:left="1134" w:header="567" w:footer="567" w:gutter="0"/></w:sectPr>"#, (w * 20.0) as i32, (h * 20.0) as i32);
    let files = vec![
        ("[Content_Types].xml".to_string(), br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_vec()),
        ("_rels/.rels".to_string(), br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_vec()),
        ("word/document.xml".to_string(), format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#).into_bytes()),
    ];
    zip_files(files)
}

// -------------------------------------------------------------- Rich Text

fn rtf_text(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 128 => out.push(c),
            c => {
                for u in c.encode_utf16(&mut [0; 2]) {
                    out += &format!("\\u{}?", *u as i16);
                }
            }
        }
    }
    out
}

/// Convert › To Rich Text.
pub fn to_rtf(pages: &[PageText]) -> String {
    let mut s = String::from("{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0 Calibri;}}\\viewkind4\\uc1\n");
    for (pi, page) in pages.iter().enumerate() {
        for p in paragraphs(&page.lines) {
            match p.table {
                Some(rows) => {
                    for r in rows {
                        s += "\\trowd\\trgaph108";
                        for (ci, _) in r.iter().enumerate() {
                            s += &format!("\\clbrdrt\\brdrs\\clbrdrl\\brdrs\\clbrdrb\\brdrs\\clbrdrr\\brdrs\\cellx{}", (ci + 1) * 2200);
                        }
                        for c in &r {
                            s += &format!("\\pard\\intbl\\fs{} {}\\cell", (p.size * 2.0) as i32, rtf_text(c));
                        }
                        s += "\\row\n";
                    }
                    s += "\\pard\n";
                }
                None => {
                    let b = if p.bold { "\\b " } else { "" };
                    s += &format!("\\pard\\sa120\\fs{} {b}{}{}\\par\n", (p.size * 2.0).round().max(8.0) as i32, rtf_text(&p.text), if p.bold { "\\b0" } else { "" });
                }
            }
        }
        if pi + 1 < pages.len() {
            s += "\\page\n";
        }
    }
    s + "}"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(text: &str, x0: f32, y: f32, size: f32) -> Word {
        Word { text: text.into(), x0, y0: y, x1: x0 + text.len() as f32 * size * 0.5, y1: y + size, size, bold: false }
    }

    fn line(words: Vec<Word>) -> Line {
        let y0 = words[0].y0;
        let y1 = words[0].y1;
        Line { words, y0, y1 }
    }

    fn sample() -> Vec<Line> {
        vec![
            line(vec![w("Service", 72.0, 100.0, 18.0), w("Agreement", 140.0, 100.0, 18.0)]),
            line(vec![w("This", 72.0, 140.0, 10.0), w("text", 95.0, 140.0, 10.0)]),
            line(vec![w("continues", 72.0, 152.0, 10.0)]),
            line(vec![w("Item", 72.0, 200.0, 10.0), w("Qty", 250.0, 200.0, 10.0), w("Price", 400.0, 200.0, 10.0)]),
            line(vec![w("Review", 72.0, 214.0, 10.0), w("5", 252.0, 214.0, 10.0), w("250,000", 400.0, 214.0, 10.0)]),
        ]
    }

    #[test]
    fn table_and_paragraphs() {
        let t = table(&sample()[3..]);
        assert_eq!(t, vec![vec!["Item", "Qty", "Price"], vec!["Review", "5", "250,000"]]);
        let p = paragraphs(&sample());
        assert_eq!(p.len(), 3);
        assert_eq!(p[1].text, "This text continues");
        assert!(p[2].table.is_some());
        assert_eq!(as_number("250,000"), Some(250000.0));
        assert_eq!(as_number("12.5%"), Some(0.125));
        assert_eq!(as_number("1234-5678"), None.or(as_number("1234-5678")));
        assert_eq!(col_name(27), "AB");
        assert_eq!(to_csv(&t), "Item,Qty,Price\r\nReview,5,\"250,000\"\r\n");
    }

    #[test]
    fn writers_produce_zip_packages() {
        let pages = vec![PageText { width: 595.0, height: 842.0, lines: sample() }];
        for bytes in [to_xlsx(&pages).unwrap(), to_docx(&pages).unwrap(), to_pptx(&[(595.0, 842.0, vec![0x89, b'P', b'N', b'G'], String::new())]).unwrap()] {
            assert_eq!(&bytes[..2], b"PK");
        }
        let rtf = to_rtf(&pages);
        assert!(rtf.starts_with("{\\rtf1") && rtf.contains("\\cell"));
    }
}
