# Speedf

A native Rust PDF viewer and editor modeled on Nitro PDF Pro's feature set.
Rendering and editing use PDFium (`pdfium-render`), and the UI uses `egui`/`eframe`.

## Install on macOS

```sh
curl -fsSL https://raw.githubusercontent.com/CyanoCream/speedf/main/install.sh | bash
```

Needs macOS 11 or later. The script ([install.sh](install.sh)) picks the Apple
Silicon or Intel build from the [latest release](https://github.com/CyanoCream/speedf/releases/latest),
checks its SHA-256 and puts Speedf in Applications. Run it again to update.

The app is not notarised by Apple, so use the command above: a zip downloaded
with a browser is blocked by Gatekeeper on first open.

## Build and run

Install Git and the current stable Rust toolchain with [rustup](https://rustup.rs/).
Run these commands once, then use the instructions for your OS from the repository root.

```sh
git clone https://github.com/CyanoCream/speedf.git
cd speedf
rustup update stable
```

### Windows (x64)

Install [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/)
with the **Desktop development with C++** workload and Windows SDK. Use the
`x86_64-pc-windows-msvc` Rust toolchain. In PowerShell, run:

```powershell
cargo run --locked --release
cargo run --locked --release -- "C:\path\to\file.pdf"
cargo build --locked --release
.\target\release\speedf.exe
```

`build.rs` copies `vendor/pdfium/bin/pdfium.dll` (from bblanchon/pdfium-binaries,
build 8111) next to the executable and embeds the icon (`assets/speedf.ico`).

#### Installer

```
powershell -ExecutionPolicy Bypass -File installer\build.ps1
```

builds the app and `dist\Speedf-Setup-<version>.exe`, a single setup
program with the app and PDFium compressed inside. It installs for the current
user without administrator rights (default `%LOCALAPPDATA%\Programs\Speedf`),
adds Start menu and (optionally) desktop shortcuts, registers Speedf for
PDF files (Open with, and Settings › Default apps, where the user picks it as
the default), and adds an entry to Settings › Apps › Installed apps whose
Uninstall removes everything except the user's settings. Running a newer setup
updates in place. `/quiet` installs or (with `/uninstall`) removes silently.
The setup is not code-signed, so SmartScreen warns on first run ("More info" ›
"Run anyway").

### macOS (11 Big Sur or later, Apple Silicon or Intel)

Install the Xcode Command Line Tools with `xcode-select --install`, then run:

```sh
cargo run --locked --release
cargo run --locked --release -- "/path/to/file.pdf"
cargo build --locked --release
./target/release/speedf
```

To build the app bundles, one per architecture to keep each download small:

```sh
sh macos/bundle.sh
open target/apple-silicon/Speedf.app   # or target/intel/Speedf.app
```

`build.rs` copies `vendor/pdfium-mac/lib/libpdfium.dylib` (universal build 8111)
next to the binary; each bundle gets only its own architecture of it in
`Contents/Frameworks`. The bundles are ad-hoc signed. The script also writes
`dist/Speedf-mac-apple-silicon.zip`, `dist/Speedf-mac-intel.zip` and
`dist/SHA256SUMS`; `install.sh` needs all three attached to the latest release.

On macOS the window uses a unified title bar: the traffic lights sit at the top
left of the ribbon, the strip next to them drags the window (double-click
zooms), and every shortcut uses ⌘ instead of Ctrl.

### Linux (x86_64 or ARM64, glibc)

Use an X11 or Wayland desktop session. On Ubuntu or Debian, install the native
dependencies:

```sh
sudo apt update
sudo apt install build-essential pkg-config curl ca-certificates libgtk-3-dev \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev \
  libwayland-dev libgl1-mesa-dev libssl-dev
```

Download [PDFium build 8111](https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8111)
once from the repository root. Set `pdfium_arch=arm64` on ARM64.

```sh
pdfium_arch=x64
mkdir -p vendor/pdfium-linux
curl -fL "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F8111/pdfium-linux-${pdfium_arch}.tgz" -o vendor/pdfium-linux/pdfium.tgz
tar -xzf vendor/pdfium-linux/pdfium.tgz -C vendor/pdfium-linux
```

The build copies `vendor/pdfium-linux/lib/libpdfium.so` beside the executable.
Keep the two files together if you move the build output.

```sh
cargo run --locked --release
cargo run --locked --release -- "/path/to/file.pdf"
cargo build --locked --release
./target/release/speedf
```

The feature table below describes the Windows and macOS integrations.

### Platform differences

| Feature | Windows | macOS |
|---|---|---|
| Window controls | native title bar (minimise/maximise/close on the right) | traffic lights on the left, unified title bar |
| Shortcuts | Ctrl+… | ⌘… (labels adapt) |
| OCR | Windows.Media.Ocr | Vision (VNRecognizeTextRequest) |
| Print | Windows print dialog, GDI | macOS print panel via PDFKit |
| Office → PDF | Microsoft Office via COM | LibreOffice if installed, else Microsoft Office via AppleScript |
| PDF → Word | Microsoft Word via COM; Speedf's own .docx writer when Word is missing | same, via AppleScript |
| Certificate security | CryptoAPI (CryptEncryptMessage / CryptDecryptMessage) | Security.framework (CMSEncoder / CMSDecoder) |
| Insert › From Scanner | Windows Image Acquisition | not available (use Image Capture, then From Clipboard) |
| Share › Email | default mail program via Simple MAPI | Mail.app |
| Voice Over (read aloud) | System.Speech | `say` |
| Digital IDs | Windows certificate store + picker | login keychain, chosen in the Sign dialog |
| Signing / verifying | CryptoAPI (CryptSignMessage / CryptVerifyDetachedMessageSignature) | Security.framework (CMSEncoder / CMSDecoder) |
| Timestamps | CryptRetrieveTimeStamp | RFC 3161 request built in `tsa.rs`, sent with `curl` |
| Create digital ID | New-SelfSignedCertificate | openssl + `security import` |
| Unicode fallback font | Arial | Arial Unicode |

Opening a PDF from Finder ("Open With") is not wired yet on macOS; use File →
Open, drag and drop, or pass the path on the command line.

## Feature map

I inventoried the installed Nitro PDF Pro 14 (`C:\Program Files\Nitro\PDF Pro\CV`):
its plugin modules (`np_*.dll`) and the UI strings in `en-US\*.mui`. These are
the parts implemented here:

The window follows Nitro Pro 14's layout so Nitro users find commands in the
same place: a quick access toolbar (Save, Print, Undo, Redo) beside the ribbon
tabs File · Home · Convert · Review · Page Layout · Forms · Share · Erase ·
Protect · Accessibility · Smart Tools;
each tab shows titled groups of large icon buttons and drop-downs with Nitro's
group and command names (e.g. Home › Tools: Hand, Select, Edit, Type Text,
QuickSign; Erase › Redact: Mark for Redaction, Apply All Redactions, Search &
Redact); File opens a backstage with New/Open/Save/Print and recent documents.
Icons are Phosphor (MIT, `assets/Phosphor.ttf`).

| Nitro module | Speedf |
|---|---|
| viewer core | single page, continuous, facing and facing-continuous display, temporarily rotate the view (not saved), full screen and presentation mode, zoom (Ctrl+wheel, Ctrl +/-), fit width/page, tabs, thumbnails, drag & drop |
| np_bookmarks | bookmarks panel: navigate, add (current page), rename, delete, move, indent/outdent, re-target |
| np_annotations | highlight, underline, cross out, squiggly, replace text, sticky note and text box typed in place (with a Format bar: size, alignment), call-out, stamps (business stamps and custom), rectangle, pencil (ink), measure distance and area/perimeter (cm/mm/in/pt), file attachment comments, delete comment, comments list, hide comments, import comments from another version (Migrate), compare with an older version (added words highlighted, removed words noted), summarize |
| np_objects | type text in place, add image, edit or delete existing text |
| np_watermarks / np_stamper | watermark, header/footer page numbers and Bates numbers with a live preview of the current page, written as pagination artifacts so each can be removed again (also Nitro's/Acrobat's) |
| np_page_edit | rotate (left/right, advanced: ranges, even/odd), insert blank pages (count, position, size), insert from file / image / clipboard / scanner, delete pages (ranges, even/odd), replace pages from another PDF, crop (margins, current or all pages), move up/down, extract, split, auto de-skew of scans |
| links | link areas to a web address or a page |
| attachments | document attachments panel (add, open, save, delete), PDF portfolios |
| np_create_pdf | new blank, images → PDF, Combine Files dialog (ordered list of PDFs, images and Office files; add open documents, move up/down, remove) |
| np_convert_pdf | page/all → PNG, plain text, Rich Text, Excel (rows and columns, numbers as numbers), PowerPoint (a slide per page), Word (Microsoft Word, or Speedf's own writer), PDF/A-2b, extract images, table extract (area → CSV/XLSX), form extract (many PDFs → CSV) |
| np_create_pdf (Office) | Word/Excel/PowerPoint → PDF (via installed Microsoft Office) |
| np_ocr | OCR of pages without text using the OS text recognition (Windows OCR / Apple Vision): Make Searchable (invisible text over the scan) or Make Searchable and Editable (the scan replaced by text); two resolutions are recognised and merged because Windows OCR sometimes drops a word at one of them |
| np_forms | fill fields in place as in Nitro (click a field with the Hand tool, type, Tab to the next one; tick boxes; pick from a list under combo boxes), highlight fields, flatten; filled text fields get a generated appearance stream so other viewers and flattening show the value. Form design: text field, checkbox, radio button, combo box, list box, button (reset, print, open URL, submit), digital signature field, QR barcode; Form Create finds blanks and boxes; Select Fields edits properties (name, tooltip, required, read-only, default, options, length, font size, position) and deletes; calculations (sum, product, average, min, max) evaluated as you fill, calculation order, tab order, document JavaScript, import/export (XFDF, FDF, CSV), reset |
| np_redaction | whiteout (removes the content under the area, like Nitro; asks first), mark areas / whole page / search results, apply: glyphs ≥25% covered removed, covered objects dropped, image pixels overwritten, partly covered form XObjects flattened to a painted image, touching comments deleted, black boxes drawn, then (optionally, on by default as in Nitro) hidden information removed: metadata, comments, links/actions/JavaScript, form fields, bookmarks, attachments, thumbnails, tags; surviving glyphs keep their place in the reading order; Save then asks for a `_redacted.pdf` copy |
| np_security | Password Security as in Nitro (open and permissions passwords with confirmation, printing none/low/high, allowed changes, copying, screen-reader access, 256- or 128-bit AES, metadata encrypted or not, saved profiles); Certificate Security (copy for chosen people's digital IDs, opened by Nitro/Acrobat and by Speedf); trusted contacts; remove hidden info; Smart Redact (e-mail, phone, card numbers with Luhn check, dates, URLs, IP, IBAN, NIK, NPWP, SSN, account numbers) |
| np_digital_signatures | visible PKCS#7 (adbe.pkcs7.detached, SHA-256) signature with a certificate from the Windows store, appended as an incremental update so earlier signatures stay valid; certification signatures (DocMDP: no changes / form filling / comments); optional RFC 3161 timestamp; verify signatures (integrity, later changes, certificate trust or trusted contact, timestamp); create a self-signed digital ID |
| accessibility | Auto Tag (headings, paragraphs, figures), Create Tag (drag over content to tag or re-tag it, with alternate text for figures), Role Map, Embed Fonts (installed equivalents of the standard 14 fonts), Voice Over |
| share | Email (attach the PDF to a new message) |
| print | Windows print dialog, page range, fit to printable area |
| search | find with match case, whole word and in comments; results with the surrounding text; F3 / Shift+F3 |
| other | undo/redo (snapshot based), password-protected open, document properties |

Notes:

- Edited text keeps the original font when it can show every character;
  otherwise that text object switches to an embedded Arial.
- A partly redacted form XObject becomes an image (its remaining text is no
  longer selectable); on rotated pages such forms are left as is and reported.
- Signing keeps earlier signatures valid only when the document is unmodified
  since it was opened or saved; any edit (or a normal Save) rewrites the file.
- Office conversions need Microsoft Office (or LibreOffice on macOS); OCR on
  Windows needs an OCR language pack (en-US is usually present).
- Not implemented: Nitro's cloud services (Request Signatures, Share Document,
  My Documents, account) and Microsoft Purview sensitivity labels; both need
  online services (Nitro's servers, a Microsoft 365 tenant).
- Summarize and Smart Redact run locally: Summarize picks the most
  representative sentences, Smart Redact finds patterns; neither uses an AI
  service.
- PDF/A output adds the identification, an sRGB output intent and embedded
  fonts; it does not convert transparency or colour spaces, so use a validator
  when PDF/A compliance is required.

## Shortcuts

Ctrl+O open · Ctrl+S save · Ctrl+Shift+S save as · Ctrl+N new · Ctrl+P print · Ctrl+W close ·
Ctrl+Z / Ctrl+Y undo/redo · Ctrl+F find · Ctrl+0/1/2 100%/fit page/fit width ·
PgUp/PgDn/Home/End navigate · Esc back to Hand tool (on macOS, ⌘ replaces Ctrl)

## Test

```
cargo test
```

The engine round-trip test adds every annotation type, text, a watermark and
page numbers. It then rotates, moves, deletes and undoes pages, saves, reloads,
splits, combines, exports a PNG and flattens. Further tests cover redaction,
form filling, text editing, OCR (real Windows OCR), encryption, metadata
removal and the signature byte range. Tests run one at a time
(`.cargo/config.toml`) because PDFium is not thread-safe.

`cargo test -- --ignored` also runs a PDF → Word → PDF round trip through the
installed Microsoft Word, a real signing test that creates a temporary
self-signed ID in the user's certificate store (removed afterwards), signs,
detects tampering, and fetches a timestamp from timestamp.digicert.com, and a
certificate-security round trip with a temporary encryption certificate.
