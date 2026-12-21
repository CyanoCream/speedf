//! Text recognition with the engine built into the OS (Windows.Media.Ocr on
//! Windows, Vision on macOS), used to make scanned pages searchable. Nitro
//! ships IRIS for this.

/// A recognised word, in pixels of the bitmap that was passed in.
#[derive(Clone, Debug)]
pub struct OcrWord {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Windows' engine sometimes skips a word at one resolution and reads it at
/// another (e.g. "1,250,000" in 24 pt text). Adds the words of a second pass,
/// scaled into the first pass's pixels, that do not overlap a word already found.
pub fn merge_passes(mut primary: Vec<OcrWord>, primary_scale: f32, extra: Vec<OcrWord>, extra_scale: f32) -> Vec<OcrWord> {
    let k = primary_scale / extra_scale;
    let overlaps = |a: &OcrWord, b: &OcrWord| {
        let iw = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let ih = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        iw > 0.0 && ih > 0.0 && iw * ih > 0.3 * (a.w * a.h).min(b.w * b.h)
    };
    let found = primary.len();
    for w in extra {
        let w = OcrWord { text: w.text, x: w.x * k, y: w.y * k, w: w.w * k, h: w.h * k };
        if !primary[..found].iter().any(|p| overlaps(p, &w)) {
            primary.push(w);
        }
    }
    if primary.len() > found {
        // Back into reading order: group into lines by vertical centre, then left to right.
        primary.sort_by(|a, b| (a.y + a.h / 2.0).total_cmp(&(b.y + b.h / 2.0)));
        let mut line = 0usize;
        let mut line_y = f32::MIN;
        let mut keyed: Vec<(usize, OcrWord)> = Vec::with_capacity(primary.len());
        for w in primary {
            let cy = w.y + w.h / 2.0;
            if cy - line_y > w.h / 2.0 {
                line += 1;
                line_y = cy;
            }
            keyed.push((line, w));
        }
        keyed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.x.total_cmp(&b.1.x)));
        return keyed.into_iter().map(|(_, w)| w).collect();
    }
    primary
}

/// Recognises words in an RGBA bitmap. Runs the WinRT call on its own
/// multithreaded-apartment thread so it is safe from the UI thread too.
#[cfg(windows)]
pub fn recognize(width: u32, height: u32, rgba: Vec<u8>) -> Result<Vec<OcrWord>, String> {
    std::thread::spawn(move || recognize_mta(width, height, rgba))
        .join()
        .map_err(|_| "OCR thread panicked".to_string())?
}

#[cfg(windows)]
fn recognize_mta(width: u32, height: u32, mut rgba: Vec<u8>) -> Result<Vec<OcrWord>, String> {
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    let e = |err: windows::core::Error| format!("Windows OCR: {}", err.message());
    unsafe {
        // Already-initialised is fine; any other failure surfaces below.
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2); // RGBA -> BGRA
    }
    let writer = DataWriter::new().map_err(e)?;
    writer.WriteBytes(&rgba).map_err(e)?;
    let buffer = writer.DetachBuffer().map_err(e)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, width as i32, height as i32)
        .map_err(e)?;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&"en-US".into())?))
        .map_err(|_| "No Windows OCR language is installed (Settings → Time & language → Language).".to_string())?;
    let result = engine.RecognizeAsync(&bitmap).map_err(e)?.join().map_err(e)?;

    let mut words = Vec::new();
    let lines = result.Lines().map_err(e)?;
    for li in 0..lines.Size().map_err(e)? {
        let line_words = lines.GetAt(li).map_err(e)?.Words().map_err(e)?;
        for wi in 0..line_words.Size().map_err(e)? {
            let word = line_words.GetAt(wi).map_err(e)?;
            let r = word.BoundingRect().map_err(e)?;
            words.push(OcrWord {
                text: word.Text().map_err(e)?.to_string_lossy(),
                x: r.X,
                y: r.Y,
                w: r.Width,
                h: r.Height,
            });
        }
    }
    Ok(words)
}

/// Largest bitmap side the OCR engine accepts.
#[cfg(windows)]
pub fn max_dimension() -> u32 {
    windows::Media::Ocr::OcrEngine::MaxImageDimension().unwrap_or(10_000)
}

/// Recognises words with Apple's Vision framework (VNRecognizeTextRequest).
#[cfg(target_os = "macos")]
pub fn recognize(width: u32, height: u32, rgba: Vec<u8>) -> Result<Vec<OcrWord>, String> {
    use objc2::AnyThread;
    use objc2_foundation::{NSArray, NSData, NSDictionary, NSRange};
    use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel};

    let img = image::RgbaImage::from_raw(width, height, rgba).ok_or("bad bitmap")?;
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).map_err(|e| e.to_string())?;
    let (w, h) = (width as f64, height as f64);

    objc2::rc::autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setUsesLanguageCorrection(true);
        let data = NSData::with_bytes(&png);
        let handler = VNImageRequestHandler::initWithData_options(VNImageRequestHandler::alloc(), &data, &NSDictionary::new());
        let as_request: &VNRequest = &request;
        handler
            .performRequests_error(&NSArray::from_slice(&[as_request]))
            .map_err(|err| format!("Vision OCR: {}", err.localizedDescription()))?;

        let mut words = Vec::new();
        let Some(results) = request.results() else { return Ok(words) };
        for obs in results.iter() {
            let Some(cand) = obs.topCandidates(1).firstObject() else { continue };
            let text = cand.string().to_string();
            // Word ranges in UTF-16 units, as NSString expects.
            let mut start = 0usize;
            let mut pos = 0usize;
            let mut chars = text.chars().peekable();
            let mut current = String::new();
            while let Some(c) = chars.next() {
                let n = c.len_utf16();
                if !c.is_whitespace() {
                    if current.is_empty() {
                        start = pos;
                    }
                    current.push(c);
                }
                pos += n;
                if (c.is_whitespace() || chars.peek().is_none()) && !current.is_empty() {
                    let range = NSRange { location: start, length: pos - start - usize::from(c.is_whitespace()) * n };
                    if let Ok(r) = unsafe { cand.boundingBoxForRange_error(range) } {
                        let b = unsafe { r.boundingBox() };
                        words.push(OcrWord {
                            text: std::mem::take(&mut current),
                            x: (b.origin.x * w) as f32,
                            y: ((1.0 - b.origin.y - b.size.height) * h) as f32,
                            w: (b.size.width * w) as f32,
                            h: (b.size.height * h) as f32,
                        });
                    }
                    current.clear();
                }
            }
        }
        Ok(words)
    })
}

#[cfg(target_os = "macos")]
pub fn max_dimension() -> u32 {
    8_000
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn recognize(_: u32, _: u32, _: Vec<u8>) -> Result<Vec<OcrWord>, String> {
    Err("OCR is available on Windows and macOS".into())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn max_dimension() -> u32 {
    10_000
}
