#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod access;
mod app;
mod cos;
mod engine;
mod export;
mod formx;
mod icons;
mod ocr;
mod office;
mod pdfx;
mod platform;
mod print;
mod security;
mod smart;
#[cfg(any(target_os = "macos", test))]
mod tsa;

use std::path::PathBuf;

use pdfium_render::prelude::Pdfium;

/// Looks for the PDFium library next to the executable (and, inside a macOS
/// .app bundle, in Contents/Frameworks), in the working directory, in the
/// bundled vendor folder, and finally on the system search path.
fn load_pdfium() -> Result<Pdfium, String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
        dirs.push(dir.join("../Frameworks"));
        dirs.push(dir);
    }
    dirs.push(PathBuf::from("."));
    let vendor = if cfg!(target_os = "macos") { "vendor/pdfium-mac/lib" } else { "vendor/pdfium/bin" };
    dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(vendor));

    for dir in &dirs {
        let lib = Pdfium::pdfium_platform_library_name_at_path(dir);
        if lib.exists() {
            if let Ok(bindings) = Pdfium::bind_to_library(&lib) {
                return Ok(Pdfium::new(bindings));
            }
        }
    }
    Pdfium::bind_to_system_library().map(Pdfium::new).map_err(|e| {
        format!(
            "PDFium library not found ({e}). Put {} next to the executable.",
            Pdfium::pdfium_platform_library_name().to_string_lossy()
        )
    })
}

fn main() -> eframe::Result<()> {
    let pdfium: &'static Pdfium = match load_pdfium() {
        Ok(p) => Box::leak(Box::new(p)),
        Err(e) => {
            rfd::MessageDialog::new()
                .set_title("Speedf")
                .set_description(&e)
                .set_level(rfd::MessageLevel::Error)
                .show();
            std::process::exit(1);
        }
    };

    let files: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        // Finder may pass a process serial number when launching a bundle.
        .filter(|a| !a.to_string_lossy().starts_with("-psn_"))
        .map(PathBuf::from)
        .collect();

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Speedf")
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([720.0, 480.0])
        .with_drag_and_drop(true);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/speedf.png")) {
        viewport = viewport.with_icon(icon);
    }
    if platform::IS_MAC {
        // Unified title bar: the traffic lights float over the ribbon, which
        // leaves room for them (see platform::TRAFFIC_LIGHTS_INSET).
        viewport = viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };

    eframe::run_native(
        "Speedf",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, pdfium, files)))),
    )
}
