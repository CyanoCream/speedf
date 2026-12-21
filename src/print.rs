//! Printing. Windows: the standard print dialog and GDI, each page rendered
//! by PDFium and stretched onto the printable area. macOS: PDFKit's print panel.

use crate::engine::Doc;

/// Highest resolution pages are rendered at before GDI scales them to the device.
const MAX_PRINT_DPI: f32 = 300.0;

/// Shows the print dialog and prints. Returns the number of pages sent, or
/// `None` when the user cancelled.
#[cfg(windows)]
pub fn print(doc: &Doc) -> Result<Option<usize>, String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows::Win32::Graphics::Gdi::{
        DeleteDC, GetDeviceCaps, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HORZRES,
        LOGPIXELSX, SRCCOPY, VERTRES,
    };
    use windows::Win32::Storage::Xps::{EndDoc, EndPage, StartDocW, StartPage, DOCINFOW};
    use windows::Win32::UI::Controls::Dialogs::{
        PrintDlgW, PD_NOSELECTION, PD_PAGENUMS, PD_RETURNDC, PD_USEDEVMODECOPIESANDCOLLATE, PRINTDLGW,
    };

    let n = doc.page_count();
    if n == 0 {
        return Ok(Some(0));
    }
    let mut pd = PRINTDLGW {
        lStructSize: std::mem::size_of::<PRINTDLGW>() as u32,
        Flags: PD_RETURNDC | PD_NOSELECTION | PD_USEDEVMODECOPIESANDCOLLATE,
        nFromPage: 1,
        nToPage: n as u16,
        nMinPage: 1,
        nMaxPage: n as u16,
        nCopies: 1,
        ..Default::default()
    };
    unsafe {
        if !PrintDlgW(&mut pd).as_bool() {
            return Ok(None);
        }
    }
    let hdc = pd.hDC;
    let free = |pd: &PRINTDLGW| unsafe {
        let _ = DeleteDC(pd.hDC);
        for h in [pd.hDevMode, pd.hDevNames] {
            if !h.is_invalid() {
                let _ = GlobalFree(Some(HGLOBAL(h.0)));
            }
        }
    };
    let (from, to) = if (pd.Flags & PD_PAGENUMS).0 != 0 {
        (pd.nFromPage.max(1) as usize - 1, (pd.nToPage as usize).min(n) - 1)
    } else {
        (0, n - 1)
    };

    let result = (|| -> Result<usize, String> {
        let (dev_w, dev_h, dpi) = unsafe {
            (
                GetDeviceCaps(Some(hdc), HORZRES) as f32,
                GetDeviceCaps(Some(hdc), VERTRES) as f32,
                GetDeviceCaps(Some(hdc), LOGPIXELSX) as f32,
            )
        };
        let title: Vec<u16> = doc.title.encode_utf16().chain(Some(0)).collect();
        let info = DOCINFOW {
            cbSize: std::mem::size_of::<DOCINFOW>() as i32,
            lpszDocName: PCWSTR(title.as_ptr()),
            ..Default::default()
        };
        if unsafe { StartDocW(hdc, &info) } <= 0 {
            return Err("The printer refused the job".into());
        }
        let mut printed = 0;
        for page in from..=to {
            let (w, h) = doc.sizes[page];
            // Fit the page into the printable area, centred, keeping its aspect.
            let fit = (dev_w / w).min(dev_h / h);
            let (out_w, out_h) = (w * fit, h * fit);
            let scale = fit * (MAX_PRINT_DPI / dpi).min(1.0);
            let (bw, bh, mut px) = doc.render(page, scale).map_err(|e| e.to_string())?;
            for p in px.chunks_exact_mut(4) {
                p.swap(0, 2); // RGBA -> BGRA
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: bw as i32,
                    biHeight: -(bh as i32), // top-down rows
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            unsafe {
                StartPage(hdc);
                StretchDIBits(
                    hdc,
                    ((dev_w - out_w) / 2.0) as i32,
                    ((dev_h - out_h) / 2.0) as i32,
                    out_w as i32,
                    out_h as i32,
                    0,
                    0,
                    bw as i32,
                    bh as i32,
                    Some(px.as_ptr().cast()),
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                EndPage(hdc);
            }
            printed += 1;
        }
        unsafe { EndDoc(hdc) };
        Ok(printed)
    })();
    free(&pd);
    result.map(Some)
}

/// Shows the standard macOS print panel through PDFKit, which prints the
/// document itself (vector output, its own page-range and scaling options).
/// Must run on the main thread, where egui calls it.
#[cfg(target_os = "macos")]
pub fn print(doc: &Doc) -> Result<Option<usize>, String> {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::NSPrintInfo;
    use objc2_foundation::NSData;
    use objc2_pdf_kit::{PDFDocument, PDFPrintScalingMode};

    let _ = MAX_PRINT_DPI;
    let mtm = MainThreadMarker::new().ok_or("printing must start on the main thread")?;
    let bytes = doc.to_bytes().map_err(|e| e.to_string())?;
    unsafe {
        let pdf = PDFDocument::initWithData(PDFDocument::alloc(), &NSData::with_bytes(&bytes)).ok_or("PDFKit could not read the document")?;
        let op = pdf
            .printOperationForPrintInfo_scalingMode_autoRotate(
                Some(&NSPrintInfo::sharedPrintInfo()),
                PDFPrintScalingMode::PageScaleToFit,
                true,
                mtm,
            )
            .ok_or("PDFKit could not create a print job")?;
        op.setShowsPrintPanel(true);
        Ok(op.runOperation().then_some(doc.page_count()))
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn print(_: &Doc) -> Result<Option<usize>, String> {
    Err("Printing is implemented on Windows and macOS".into())
}
