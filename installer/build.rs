//! Packs the release build of Speedf (target/release in the parent
//! folder) into a compressed payload embedded in the setup program.

use std::io::Write;
use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let release = root.join("target/release");
    let files = [
        (release.join("speedf.exe"), "speedf.exe"),
        (release.join("pdfium.dll"), "pdfium.dll"),
        (root.join("vendor/pdfium/LICENSE"), "licenses/PDFium-LICENSE.txt"),
        (root.join("assets/Phosphor-LICENSE-MIT.txt"), "licenses/Phosphor-LICENSE-MIT.txt"),
    ];

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("payload.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&out).unwrap());
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(9));
    for (src, name) in &files {
        println!("cargo:rerun-if-changed={}", src.display());
        let data = std::fs::read(src).unwrap_or_else(|e| panic!("{}: {e} (build the app with `cargo build --release` first)", src.display()));
        zip.start_file(*name, opts).unwrap();
        zip.write_all(&data).unwrap();
    }
    zip.finish().unwrap();

    // The app's version, from its Cargo.toml.
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let version = manifest
        .lines()
        .find_map(|l| l.strip_prefix("version = ").map(|v| v.trim_matches('"').to_string()))
        .unwrap_or_else(|| "0.0.0".into());
    println!("cargo:rustc-env=SPEEDF_VERSION={version}");
    println!("cargo:rerun-if-changed=../Cargo.toml");

    // Icon, and a manifest that keeps Windows from asking for administrator
    // rights (the install is per user).
    println!("cargo:rerun-if-changed=../assets/speedf.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../assets/speedf.ico")
        .set("ProductName", "Speedf")
        .set("FileDescription", "Speedf Setup")
        .set("ProductVersion", &version)
        .set_manifest(
            r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>"#,
        );
    res.compile().unwrap();
}
