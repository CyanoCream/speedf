//! Copies the bundled PDFium library for the target OS next to the built executable.

use std::path::PathBuf;

fn main() {
    // Windows: the app icon and version information in the .exe.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/speedf.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/speedf.ico")
            .set("ProductName", "Speedf")
            .set("FileDescription", "Speedf")
            .set("CompanyName", "Speedf")
            .set("LegalCopyright", "Speedf contributors");
        if let Err(e) = res.compile() {
            println!("cargo:warning=no icon in the executable: {e}");
        }
    }

    let (dir, lib) = match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => ("vendor/pdfium-mac/lib", "libpdfium.dylib"),
        Ok("windows") => ("vendor/pdfium/bin", "pdfium.dll"),
        _ => ("vendor/pdfium-linux/lib", "libpdfium.so"),
    };
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(dir).join(lib);
    println!("cargo:rerun-if-changed={}", src.display());
    if !src.exists() {
        println!("cargo:warning={dir}/{lib} missing; the app will look for {lib} on the system search path");
        return;
    }
    // OUT_DIR = target/[<triple>/]<profile>/build/<pkg>-<hash>/out
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    if let Some(profile_dir) = out.ancestors().nth(3) {
        let _ = std::fs::copy(&src, profile_dir.join(lib));
    }
}
