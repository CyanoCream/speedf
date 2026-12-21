//! Nitro Pro commands beyond the core editor: stamps, call-outs, measuring,
//! links, compare, crop, Bates numbers, page dialogs, bookmarks editing,
//! attachments, conversions (Excel, PowerPoint, Rich Text, PDF/A, portfolio,
//! table and form extraction), form authoring, Smart Redact, password
//! options and profiles, trusted contacts, accessibility, e-mail and the
//! page display modes.

use std::path::PathBuf;

use eframe::egui::{self, Color32, Key, RichText};
use pdfium_render::prelude::PdfRect;

#[cfg(windows)]
use super::JobDone;
use super::{doc_dialog, file_stem, Action, App, Modal, Side, Tab, Tool};
use crate::engine::{self, Corner, Doc};
use crate::export::PageText;
use crate::formx::{self, ButtonAction, Calc, FieldDef, FieldProps, NewField, TabOrder};
use crate::pdfx::{self, Bookmark, LinkTarget};
use crate::security::{ChangeLevel, PrintLevel, Protection};
use crate::smart::Sensitive;
use crate::{access, export, platform, security, smart};

fn es(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn rect4(r: &PdfRect) -> [f32; 4] {
    [r.left().value, r.bottom().value, r.right().value, r.top().value]
}

/// Forms › field types drawn with a drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FieldTool {
    Text,
    Checkbox,
    Radio,
    Combo,
    List,
    Button,
    Signature,
    Barcode,
}

impl FieldTool {
    pub(super) const ALL: [FieldTool; 8] =
        [FieldTool::Text, FieldTool::Checkbox, FieldTool::Radio, FieldTool::Combo, FieldTool::List, FieldTool::Button, FieldTool::Signature, FieldTool::Barcode];

    pub(super) fn label(self) -> &'static str {
        match self {
            FieldTool::Text => "Text Field",
            FieldTool::Checkbox => "Checkbox",
            FieldTool::Radio => "Radio Button",
            FieldTool::Combo => "Combo Box",
            FieldTool::List => "List Box",
            FieldTool::Button => "Button",
            FieldTool::Signature => "Digital Signature",
            FieldTool::Barcode => "Barcode",
        }
    }

    pub(super) fn icon(self) -> &'static str {
        use crate::icons;
        match self {
            FieldTool::Text => icons::TEXTBOX_FIELD,
            FieldTool::Checkbox => icons::CHECK_SQUARE,
            FieldTool::Radio => icons::RADIO_BUTTON,
            FieldTool::Combo => icons::CARET_DOWN,
            FieldTool::List => icons::LIST_DASHES,
            FieldTool::Button => icons::RECTANGLE,
            FieldTool::Signature => icons::PEN_NIB,
            FieldTool::Barcode => icons::BARCODE,
        }
    }
}

/// Status bar › page display, as in Nitro.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ViewMode {
    SinglePage,
    Continuous,
    Facing,
    FacingContinuous,
}

impl ViewMode {
    pub(super) fn label(self) -> &'static str {
        match self {
            ViewMode::SinglePage => "Single Page",
            ViewMode::Continuous => "Continuous",
            ViewMode::Facing => "Facing",
            ViewMode::FacingContinuous => "Facing Continuous",
        }
    }

    pub(super) fn facing(self) -> bool {
        matches!(self, ViewMode::Facing | ViewMode::FacingContinuous)
    }

    /// Only the current page (or pair) is shown.
    pub(super) fn paged(self) -> bool {
        matches!(self, ViewMode::SinglePage | ViewMode::Facing)
    }
}

/// Review › Measure units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unit {
    Cm,
    Mm,
    In,
    Pt,
}

impl Unit {
    pub(super) const ALL: [Unit; 4] = [Unit::Cm, Unit::Mm, Unit::In, Unit::Pt];

    pub(super) fn name(self) -> &'static str {
        match self {
            Unit::Cm => "cm",
            Unit::Mm => "mm",
            Unit::In => "in",
            Unit::Pt => "pt",
        }
    }

    fn per_point(self) -> f32 {
        match self {
            Unit::Cm => 2.54 / 72.0,
            Unit::Mm => 25.4 / 72.0,
            Unit::In => 1.0 / 72.0,
            Unit::Pt => 1.0,
        }
    }
}

/// Review › Stamp: Nitro's standard business stamps.
pub(super) const STAMPS: [(&str, [f32; 3]); 10] = [
    ("APPROVED", [0.13, 0.55, 0.13]),
    ("NOT APPROVED", [0.8, 0.1, 0.1]),
    ("DRAFT", [0.1, 0.3, 0.75]),
    ("FINAL", [0.13, 0.55, 0.13]),
    ("CONFIDENTIAL", [0.8, 0.1, 0.1]),
    ("FOR COMMENT", [0.1, 0.3, 0.75]),
    ("RECEIVED", [0.13, 0.55, 0.13]),
    ("COMPLETED", [0.13, 0.55, 0.13]),
    ("VOID", [0.8, 0.1, 0.1]),
    ("SIGN HERE", [0.85, 0.45, 0.05]),
];

pub(super) enum Cmd {
    ToolClick { tool: Tool, page: usize, at: (f32, f32) },
    ToolDrag { tool: Tool, page: usize, a: (f32, f32), b: (f32, f32) },
    Callout { page: usize, anchor: (f32, f32), a: (f32, f32), b: (f32, f32), text: String },
    ReplaceText { page: usize, a: (f32, f32), b: (f32, f32), text: String },
    TextBox { page: usize, a: (f32, f32), b: (f32, f32), text: String, size: f32, align: u8 },
    Link { page: usize, a: (f32, f32), b: (f32, f32), target: LinkTarget, visible: bool },
    Compare,
    ImportComments,
    Summarize,
    Ocr { editable: bool },
    Crop { pages: Vec<usize>, margins: [f32; 4] },
    ReplacePages { path: PathBuf, src: (usize, usize), at: (usize, usize) },
    Bates { prefix: String, suffix: String, start: u64, digits: usize, corner: Corner, size: f32 },
    Deskew { all: bool },
    SetOutline(Vec<Bookmark>),
    RemovePagination(Vec<pdfx::Pagination>),
    DeletePages(Vec<usize>),
    RotatePages(Vec<usize>, bool),
    InsertBlank { at: usize, count: usize, size: Option<(f32, f32)> },
    InsertImageFile(PathBuf),
    InsertFromClipboard,
    InsertFromScanner,
    ToExcel,
    ToPowerPoint,
    ToRtf,
    ToPdfA,
    Portfolio,
    FormExtract,
    AddField { page: usize, a: (f32, f32), b: (f32, f32), name: String, kind: NewField },
    Barcode { page: usize, a: (f32, f32), b: (f32, f32), text: String },
    DeleteField(String),
    FieldProps { old: String, props: FieldProps, rect: [f32; 4] },
    FormCreate,
    TabOrder(TabOrder),
    CalcOrder(Vec<String>),
    Scripts(Vec<(String, String)>),
    ExportData,
    ImportData,
    ResetForm,
    SmartRedact(Vec<Sensitive>),
    RepeatMark,
    AddContact,
    RemoveContact(String),
    CertEncrypt { recipients: Vec<Vec<u8>>, protection: Protection },
    EmbedFonts,
    AutoTag,
    RoleMap(Vec<(String, String)>),
    CreateTag { page: usize, rect: [f32; 4], tag: String, alt: String },
    ReadAloud { all: bool },
    StopReading,
    Email,
    AddAttachment,
    SaveAttachment(usize),
    OpenAttachment(usize),
    DeleteAttachment(usize),
    View(ViewMode),
    FullScreen,
    Presentation,
    /// Temporarily Rotate: turns the view only.
    RotateView(bool),
    ExitFullScreen,
}

pub(super) enum Dlg {
    StampText { text: String },
    Callout { page: usize, anchor: (f32, f32), a: (f32, f32), b: (f32, f32), text: String },
    ReplaceText { page: usize, a: (f32, f32), b: (f32, f32), text: String },
    Link { page: usize, a: (f32, f32), b: (f32, f32), url: String, to_page: bool, target: usize, visible: bool },
    Crop { page: usize, margins: [f32; 4], all: bool },
    NewField { page: usize, a: (f32, f32), b: (f32, f32), tool: FieldTool, name: String, options: String, flag: bool, caption: String, action: usize, url: String },
    FieldProps { def: FieldDef, props: FieldProps, rect: [f32; 4], calc: bool, op: usize, sel: Vec<(String, bool)>, confirm_delete: bool },
    TabOrder { order: TabOrder },
    CalcOrder { names: Vec<String>, sel: Option<usize> },
    Scripts { list: Vec<(String, String)>, sel: usize, new_name: String },
    Bates { prefix: String, suffix: String, start: u64, digits: usize, corner: Corner, size: f32 },
    ReplacePages { path: PathBuf, src_count: usize, src_from: usize, src_to: usize, at_from: usize, at_to: usize },
    DeletePages { range: String, subset: usize },
    RotatePages { range: String, subset: usize, cw: bool },
    InsertBlank { count: usize, after: bool, size: usize },
    SmartRedact { kinds: Vec<(Sensitive, bool)> },
    Summary { lines: Vec<String> },
    Ocr { editable: bool },
    Password(Box<PasswordDlg>),
    Contacts,
    CertSecurity { recipients: Vec<(String, Vec<u8>)>, print: PrintLevel, changes: ChangeLevel, copy: bool, error: String },
    RoleMap { entries: Vec<(String, String)> },
    CreateTag { page: usize, rect: [f32; 4], tag: String, alt: String },
    Deskew { all: bool },
}

/// State of Nitro's Password Security dialog.
pub(super) struct PasswordDlg {
    open_on: bool,
    user: String,
    user2: String,
    perm_on: bool,
    owner: String,
    owner2: String,
    print: PrintLevel,
    changes: ChangeLevel,
    copy: bool,
    access: bool,
    aes256: bool,
    meta: bool,
    error: String,
    profile_name: String,
}

impl Default for PasswordDlg {
    fn default() -> Self {
        Self {
            open_on: true,
            user: String::new(),
            user2: String::new(),
            perm_on: false,
            owner: String::new(),
            owner2: String::new(),
            print: PrintLevel::None,
            changes: ChangeLevel::None,
            copy: false,
            access: true,
            aes256: true,
            meta: true,
            error: String::new(),
            profile_name: String::new(),
        }
    }
}

const PRINT_LEVELS: [(PrintLevel, &str); 3] =
    [(PrintLevel::None, "None"), (PrintLevel::LowResolution, "Low resolution (150 dpi)"), (PrintLevel::HighResolution, "High resolution")];
const CHANGE_LEVELS: [(ChangeLevel, &str); 5] = [
    (ChangeLevel::None, "None"),
    (ChangeLevel::Pages, "Inserting, deleting and rotating pages"),
    (ChangeLevel::FillSign, "Filling in form fields and signing"),
    (ChangeLevel::CommentFillSign, "Commenting, filling in form fields and signing"),
    (ChangeLevel::AnyExceptExtract, "Any except extracting pages"),
];
const PAGE_SIZES: [(&str, Option<(f32, f32)>); 5] =
    [("Same as current page", None), ("A4", Some((595.0, 842.0))), ("Letter", Some((612.0, 792.0))), ("Legal", Some((612.0, 1008.0))), ("A3", Some((842.0, 1191.0)))];
const CORNERS: [(Corner, &str); 6] = [
    (Corner::TopLeft, "Top left"),
    (Corner::TopCenter, "Top centre"),
    (Corner::TopRight, "Top right"),
    (Corner::BottomLeft, "Bottom left"),
    (Corner::BottomCenter, "Bottom centre"),
    (Corner::BottomRight, "Bottom right"),
];
const CALC_OPS: [(&str, &str); 5] = [("SUM", "Sum (+)"), ("PRD", "Product (×)"), ("AVG", "Average"), ("MIN", "Minimum"), ("MAX", "Maximum")];

/// "1-3, 5, 8-" (1-based, inclusive) to 0-based pages, filtered to all / even / odd pages.
pub(super) fn parse_pages(range: &str, count: usize, subset: usize) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    let spec = if range.trim().is_empty() { format!("1-{count}") } else { range.to_string() };
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (part, part),
        };
        let parse = |s: &str, default: usize| -> Result<usize, String> {
            if s.is_empty() {
                return Ok(default);
            }
            s.parse::<usize>().map_err(|_| format!("\"{part}\" is not a page range"))
        };
        let (from, to) = (parse(a, 1)?, parse(b, count)?);
        if from == 0 || to > count || from > to {
            return Err(format!("Pages {part} are outside 1-{count}"));
        }
        out.extend(from - 1..to);
    }
    out.retain(|p| match subset {
        1 => (p + 1) % 2 == 0,
        2 => (p + 1) % 2 == 1,
        _ => true,
    });
    out.sort_unstable();
    out.dedup();
    if out.is_empty() {
        return Err("No pages selected".into());
    }
    Ok(out)
}

/// Page range field with all / even / odd choice; shows the result.
fn range_ui(ui: &mut egui::Ui, range: &mut String, subset: &mut usize, page_count: usize) -> Result<Vec<usize>, String> {
    ui.horizontal(|ui| {
        ui.label("Pages");
        ui.add(egui::TextEdit::singleline(range).desired_width(160.0).hint_text(format!("e.g. 1-3, 5 (1-{page_count})")));
    });
    ui.horizontal(|ui| {
        ui.radio_value(subset, 0, "All pages in range");
        ui.radio_value(subset, 1, "Even pages");
        ui.radio_value(subset, 2, "Odd pages");
    });
    let parsed = parse_pages(range, page_count, *subset);
    match &parsed {
        Ok(p) => ui.weak(format!("{} pages", p.len())),
        Err(err) => ui.colored_label(Color32::from_rgb(220, 80, 60), err),
    };
    parsed
}

/// Positioned text of every page, for the converters.
fn page_texts(doc: &Doc) -> Vec<PageText> {
    (0..doc.page_count()).map(|p| PageText { width: doc.sizes[p].0, height: doc.sizes[p].1, lines: doc.page_lines(p) }).collect()
}

fn save_as(doc: &Doc, filter: &str, ext: &str, suffix: &str) -> Option<PathBuf> {
    doc_dialog(doc).add_filter(filter, &[ext]).set_file_name(format!("{}{suffix}.{ext}", file_stem(&doc.title))).save_file()
}

fn profiles_file() -> Option<PathBuf> {
    platform::config_dir().map(|d| d.join("security_profiles.txt"))
}

/// Protect › Manage Profiles: saved permission settings (never passwords).
fn load_profiles() -> Vec<(String, PasswordDlg)> {
    let Some(text) = profiles_file().and_then(|p| std::fs::read_to_string(p).ok()) else { return Vec::new() };
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() < 8 {
                return None;
            }
            let n = |i: usize| f[i].parse::<usize>().unwrap_or(0);
            Some((
                f[0].to_string(),
                PasswordDlg {
                    open_on: f[7] == "1",
                    perm_on: true,
                    print: PRINT_LEVELS[n(1).min(2)].0,
                    changes: CHANGE_LEVELS[n(2).min(4)].0,
                    copy: f[3] == "1",
                    access: f[4] == "1",
                    aes256: f[5] == "1",
                    meta: f[6] == "1",
                    ..Default::default()
                },
            ))
        })
        .collect()
}

fn save_profile(name: &str, p: &PasswordDlg) -> Result<(), String> {
    let path = profiles_file().ok_or("No settings folder")?;
    let mut list: Vec<String> = std::fs::read_to_string(&path).unwrap_or_default().lines().filter(|l| l.split('\t').next() != Some(name)).map(String::from).collect();
    let idx = |v: usize| v.to_string();
    let b = |v: bool| if v { "1" } else { "0" };
    list.push(
        [
            name.to_string(),
            idx(PRINT_LEVELS.iter().position(|x| x.0 == p.print).unwrap_or(0)),
            idx(CHANGE_LEVELS.iter().position(|x| x.0 == p.changes).unwrap_or(0)),
            b(p.copy).into(),
            b(p.access).into(),
            b(p.aes256).into(),
            b(p.meta).into(),
            b(p.open_on).into(),
        ]
        .join("\t"),
    );
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(es)?;
    }
    std::fs::write(path, list.join("\n") + "\n").map_err(es)
}

/// A QR code as an image, for Forms › Barcode.
fn qr_image(text: &str) -> Result<image::DynamicImage, String> {
    let code = qrcode::QrCode::new(text.as_bytes()).map_err(es)?;
    let w = code.width();
    let colors = code.to_colors();
    let scale = 8u32;
    let quiet = 4u32;
    let size = (w as u32 + 2 * quiet) * scale;
    let mut img = image::GrayImage::from_pixel(size, size, image::Luma([255]));
    for (i, c) in colors.iter().enumerate() {
        if *c == qrcode::Color::Dark {
            let (x, y) = ((i % w) as u32 + quiet, (i / w) as u32 + quiet);
            for dy in 0..scale {
                for dx in 0..scale {
                    img.put_pixel(x * scale + dx, y * scale + dy, image::Luma([0]));
                }
            }
        }
    }
    Ok(image::DynamicImage::ImageLuma8(img))
}

/// Opens a file with the operating system's default application.
pub(super) fn open_with_system(path: &std::path::Path) -> Result<(), String> {
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", ""]).arg(path);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(path);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    };
    cmd.spawn().map(|_| ()).map_err(|e| format!("Cannot open {}: {e}", path.display()))
}

/// Share › Email: a new message in the default mail program with the PDF attached.
fn email_with_attachment(path: &std::path::Path, subject: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::core::{s, PCWSTR};
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        #[repr(C)]
        struct FileDesc {
            reserved: u32,
            flags: u32,
            position: u32,
            path: *const u16,
            name: *const u16,
            file_type: *const std::ffi::c_void,
        }
        #[repr(C)]
        struct Message {
            reserved: u32,
            subject: *const u16,
            note: *const u16,
            message_type: *const u16,
            date: *const u16,
            conversation: *const u16,
            flags: u32,
            originator: *const std::ffi::c_void,
            recip_count: u32,
            recips: *const std::ffi::c_void,
            file_count: u32,
            files: *const FileDesc,
        }
        type SendMail = unsafe extern "system" fn(usize, usize, *const Message, u32, u32) -> u32;
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let p = wide(&path.to_string_lossy());
        let name = wide(&path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        let subj = wide(subject);
        let lib = wide("mapi32.dll");
        unsafe {
            let h = LoadLibraryW(PCWSTR(lib.as_ptr())).map_err(|_| "No e-mail program is set up (MAPI is not available)".to_string())?;
            let f = GetProcAddress(h, s!("MAPISendMailW")).ok_or("Your e-mail program does not support sending attachments (MAPI)")?;
            let send: SendMail = std::mem::transmute(f);
            let file = FileDesc { reserved: 0, flags: 0, position: u32::MAX, path: p.as_ptr(), name: name.as_ptr(), file_type: std::ptr::null() };
            let msg = Message {
                reserved: 0,
                subject: subj.as_ptr(),
                note: std::ptr::null(),
                message_type: std::ptr::null(),
                date: std::ptr::null(),
                conversation: std::ptr::null(),
                flags: 0,
                originator: std::ptr::null(),
                recip_count: 0,
                recips: std::ptr::null(),
                file_count: 1,
                files: &file,
            };
            // MAPI_LOGON_UI | MAPI_DIALOG: let the user address and send it.
            let r = send(0, 0, &msg, 0x1 | 0x8, 0);
            match r {
                0 | 1 => Ok(()), // success or user cancelled
                code => Err(format!("The e-mail program reported error {code}")),
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = subject;
        std::process::Command::new("open").args(["-a", "Mail"]).arg(path).spawn().map(|_| ()).map_err(es)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::process::Command::new("xdg-email").args(["--subject", subject, "--attach"]).arg(path).spawn().map(|_| ()).map_err(es)
    }
}

impl App {
    fn doc_tab(&mut self) -> Result<&mut Tab, String> {
        self.tabs.get_mut(self.active).ok_or_else(|| "Open a document first".to_string())
    }

    /// A whole-file edit through lopdf, as one undo step.
    fn tf(&mut self, f: impl FnOnce(&[u8]) -> Result<Vec<u8>, String>) -> Result<(), String> {
        self.doc_tab()?.doc.transform(f).map_err(es)
    }

    pub(super) fn run(&mut self, cmd: Cmd, ctx: &egui::Context) -> Result<(), String> {
        match cmd {
            Cmd::ToolClick { tool, page, at } => self.tool_click(tool, page, at)?,
            Cmd::ToolDrag { tool, page, a, b } => self.tool_drag(tool, page, a, b)?,
            Cmd::Callout { page, anchor, a, b, text } => {
                let t = self.doc_tab()?;
                let anchor = t.doc.display_to_pdf(page, anchor.0, anchor.1).map_err(es)?;
                let r = rect4(&t.doc.display_box_to_pdf(page, a, b).map_err(es)?);
                let who = engine::whoami();
                self.tf(|b| pdfx::add_callout(b, page, anchor, r, &text, &who))?;
            }
            Cmd::TextBox { page, a, b, text, size, align } => {
                let r = rect4(&self.doc_tab()?.doc.display_box_to_pdf(page, a, b).map_err(es)?);
                // Text in the style colour, unless that is a light highlighter colour.
                let c = self.color;
                let rgb = if c.r() > 200 && c.g() > 200 { [0.0; 3] } else { [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0] };
                let who = engine::whoami();
                self.tf(|bytes| pdfx::add_text_box(bytes, page, r, &text, size, rgb, align, &who))?;
            }
            Cmd::ReplaceText { page, a, b, text } => {
                let t = self.doc_tab()?;
                let area = t.doc.display_box_to_pdf(page, a, b).map_err(es)?;
                let old = t.doc.text_in_rect(page, area).unwrap_or_default();
                if !t.doc.add_markup(page, area, engine::Markup::Strikeout, pdfium_render::prelude::PdfColor::new(220, 30, 30, 255)).map_err(es)? {
                    return Err("Drag over the text to replace".into());
                }
                // The replacement goes in a caret note at the end of the struck-out text.
                let at = (area.right().value, area.top().value + 2.0);
                let contents = format!("Replace \"{}\" with \"{text}\"", old.trim());
                let who = engine::whoami();
                self.tf(|b| pdfx::add_marks(b, &[pdfx::Mark::Note { page, at, color: [0.85, 0.1, 0.1], contents }], &who))?;
            }
            Cmd::Link { page, a, b, target, visible } => {
                let r = rect4(&self.doc_tab()?.doc.display_box_to_pdf(page, a, b).map_err(es)?);
                self.tf(|bytes| pdfx::add_link(bytes, page, r, &target, visible))?;
            }
            Cmd::Compare => {
                let Some(other) = rfd::FileDialog::new().set_title("Compare with an older version").add_filter("PDF", &["pdf"]).pick_file() else { return Ok(()) };
                let old = Doc::open(self.pdfium, &other, None).map_err(es)?;
                let t = self.doc_tab()?;
                let (marks, added, removed) = t.doc.compare_with(&old);
                let bytes = pdfx::add_marks(&t.doc.to_bytes().map_err(es)?, &marks, "Compare")?;
                let title = format!("Compare - {}", t.doc.title);
                let pdf = self.pdfium.load_pdf_from_byte_vec(bytes, None).map_err(es)?;
                let doc = Doc::from_doc(self.pdfium, pdf, None, title);
                self.tabs.push(Tab::new(doc));
                self.active = self.tabs.len() - 1;
                self.side = Side::Comments;
                self.show_side = true;
                self.info(format!("Compared with {}: {added} words added (green), {removed} removed (notes)", other.display()));
            }
            Cmd::ImportComments => {
                let Some(src) = rfd::FileDialog::new().set_title("Import comments from").add_filter("PDF", &["pdf"]).pick_file() else { return Ok(()) };
                let data = std::fs::read(&src).map_err(es)?;
                let mut n = 0;
                self.tf(|b| pdfx::import_comments(b, &data).map(|(out, k)| {
                    n = k;
                    out
                }))?;
                self.info(format!("Imported {n} comments from {}", src.display()));
            }
            Cmd::Summarize => {
                let text = self.doc_tab()?.doc.all_text().map_err(es)?;
                let lines = smart::summarize(&text, 6);
                if lines.is_empty() {
                    return Err("There is not enough text to summarise (run OCR on scans first)".into());
                }
                self.modal = Some(Modal::X(Dlg::Summary { lines }));
            }
            Cmd::Ocr { editable } => {
                self.ocr_editable = editable;
                self.actions.push(Action::Ocr);
            }
            Cmd::Crop { pages, margins } => {
                self.tf(|b| pdfx::crop_pages(b, &pages, margins))?;
                self.info(if margins.iter().all(|m| *m <= 0.0) { "Crop removed".to_string() } else { format!("Cropped {} pages", pages.len()) });
            }
            Cmd::ReplacePages { path, src, at } => {
                let t = self.doc_tab()?;
                t.doc.replace_pages(&path, src, at).map_err(es)?;
                t.scroll_to = Some(at.0);
                self.info(format!("Replaced pages {}-{} with pages {}-{} of {}", at.0 + 1, at.1 + 1, src.0 + 1, src.1 + 1, path.display()));
            }
            Cmd::Bates { prefix, suffix, start, digits, corner, size } => {
                self.doc_tab()?.doc.bates(&prefix, &suffix, start, digits, corner, size).map_err(es)?;
                self.info("Bates numbers added to every page");
            }
            Cmd::Deskew { all } => {
                let t = self.doc_tab()?;
                let pages: Vec<usize> = if all { (0..t.doc.page_count()).collect() } else { vec![t.current] };
                let mut fixed = 0;
                for p in pages {
                    if t.doc.deskew(p).map_err(es)?.abs() > 0.0 {
                        fixed += 1;
                    }
                }
                self.info(if fixed == 0 { "No skewed scanned pages found".to_string() } else { format!("Straightened {fixed} pages") });
            }
            Cmd::SetOutline(items) => self.tf(|b| pdfx::set_outline(b, &items))?,
            Cmd::RemovePagination(kinds) => {
                let n = self.doc_tab()?.doc.remove_pagination(&kinds).map_err(es)?;
                self.info(if n == 0 { "Nothing to remove on any page".to_string() } else { format!("Removed from {n} pages") });
            }
            Cmd::DeletePages(pages) => {
                let t = self.doc_tab()?;
                let n = pages.len();
                t.doc.delete_pages(pages).map_err(|_| "A document must keep at least one page".to_string())?;
                t.current = t.current.min(t.doc.page_count() - 1);
                self.info(format!("Deleted {n} pages"));
            }
            Cmd::RotatePages(pages, cw) => self.doc_tab()?.doc.rotate_pages(&pages, cw).map_err(es)?,
            Cmd::RotateView(cw) => self.doc_tab()?.doc.rotate_view(cw),
            Cmd::InsertBlank { at, count, size } => {
                let t = self.doc_tab()?;
                for i in 0..count {
                    t.doc.insert_blank(at + i).map_err(es)?;
                    if let Some((w, h)) = size {
                        let page = at + i;
                        t.doc.transform(|b| {
                            let mut d = pdfx::load(b)?;
                            let pid = pdfx::page_id(&d, page)?;
                            d.get_dictionary_mut(pid).map_err(es)?.set("MediaBox", pdfx::rect_obj([0.0, 0.0, w, h]));
                            pdfx::save(&mut d)
                        })
                        .map_err(es)?;
                    }
                }
                t.current = at;
                t.scroll_to = Some(at);
            }
            Cmd::InsertImageFile(path) => {
                let page = engine::from_images(self.pdfium, std::slice::from_ref(&path))?;
                let tmp = std::env::temp_dir().join(format!("speedf_insert_{}.pdf", std::process::id()));
                std::fs::write(&tmp, page.to_bytes().map_err(es)?).map_err(es)?;
                let t = self.doc_tab()?;
                let at = t.current + 1;
                t.doc.insert_file(&tmp, at).map_err(es)?;
                let _ = std::fs::remove_file(&tmp);
                t.current = at;
                t.scroll_to = Some(at);
                if path.starts_with(std::env::temp_dir()) {
                    let _ = std::fs::remove_file(&path);
                }
            }
            Cmd::InsertFromClipboard => {
                let img = arboard::Clipboard::new().and_then(|mut c| c.get_image()).map_err(|_| "The clipboard holds no image (copy a picture or screenshot first)".to_string())?;
                let rgba = image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned()).ok_or("Unreadable clipboard image")?;
                let path = std::env::temp_dir().join(format!("speedf_clip_{}.png", std::process::id()));
                rgba.save(&path).map_err(es)?;
                self.run(Cmd::InsertImageFile(path), ctx)?;
                self.info("Inserted the clipboard image as a new page");
            }
            Cmd::InsertFromScanner => {
                #[cfg(windows)]
                {
                    let path = std::env::temp_dir().join(format!("speedf_scan_{}.jpg", std::process::id()));
                    let _ = std::fs::remove_file(&path);
                    let target = path.clone();
                    // Windows Image Acquisition shows the scanner's own dialog.
                    self.spawn("Scanning", move || {
                        let script = format!(
                            "$d = New-Object -ComObject WIA.CommonDialog; $i = $d.ShowAcquireImage(1); if ($i) {{ $i.SaveFile('{}') }}",
                            target.display()
                        );
                        let out = std::process::Command::new("powershell").args(["-NoProfile", "-STA", "-Command", &script]).output();
                        match out {
                            Ok(_) if target.exists() => JobDone::Scanned(target.clone()),
                            Ok(o) => {
                                let err = String::from_utf8_lossy(&o.stderr);
                                JobDone::Error(if err.contains("0x80210015") || err.contains("WIA") {
                                    "No scanner was found (Windows Image Acquisition)".to_string()
                                } else if err.trim().is_empty() {
                                    "Scanning was cancelled".to_string()
                                } else {
                                    format!("Scanning failed: {}", err.lines().next().unwrap_or(""))
                                })
                            }
                            Err(e) => JobDone::Error(e.to_string()),
                        }
                    });
                }
                #[cfg(not(windows))]
                return Err("Scan with Image Capture, then use Insert › From File or From Clipboard".into());
            }
            Cmd::ToExcel => {
                let t = self.doc_tab()?;
                let Some(out) = save_as(&t.doc, "Excel workbook", "xlsx", "") else { return Ok(()) };
                std::fs::write(&out, export::to_xlsx(&page_texts(&t.doc))?).map_err(es)?;
                self.info(format!("Saved {}", out.display()));
            }
            Cmd::ToPowerPoint => {
                let t = self.doc_tab()?;
                let Some(out) = save_as(&t.doc, "PowerPoint presentation", "pptx", "") else { return Ok(()) };
                let mut slides = Vec::new();
                for p in 0..t.doc.page_count() {
                    let (w, h, rgba) = t.doc.render(p, 150.0 / 72.0).map_err(es)?;
                    let img = image::RgbaImage::from_raw(w as u32, h as u32, rgba).ok_or("bad bitmap")?;
                    let mut png = Vec::new();
                    image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).map_err(es)?;
                    let (pw, ph) = t.doc.sizes[p];
                    slides.push((pw, ph, png, String::new()));
                }
                std::fs::write(&out, export::to_pptx(&slides)?).map_err(es)?;
                self.info(format!("Saved {}", out.display()));
            }
            Cmd::ToRtf => {
                let t = self.doc_tab()?;
                let Some(out) = save_as(&t.doc, "Rich Text", "rtf", "") else { return Ok(()) };
                std::fs::write(&out, export::to_rtf(&page_texts(&t.doc))).map_err(es)?;
                self.info(format!("Saved {}", out.display()));
            }
            Cmd::ToPdfA => {
                let icc = pdfx::srgb_profile().ok_or("No sRGB colour profile found on this computer")?;
                let t = self.doc_tab()?;
                let Some(out) = save_as(&t.doc, "PDF/A", "pdf", "_pdfa") else { return Ok(()) };
                let (bytes, fonts) = access::embed_fonts(&t.doc.to_bytes().map_err(es)?)?;
                let bytes = pdfx::mark_pdfa(&bytes, &file_stem(&t.doc.title), &icc)?;
                std::fs::write(&out, bytes).map_err(es)?;
                let mut msg = format!("Saved PDF/A-2b copy to {}", out.display());
                if !fonts.skipped.is_empty() {
                    msg += &format!(" — {} fonts could not be embedded", fonts.skipped.len());
                }
                self.info(msg);
            }
            Cmd::Portfolio => {
                let Some(files) = rfd::FileDialog::new().set_title("Files for the portfolio").pick_files() else { return Ok(()) };
                let mut data = Vec::new();
                for f in &files {
                    data.push((f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), std::fs::read(f).map_err(es)?));
                }
                let dir = files[0].parent().map(PathBuf::from).unwrap_or_default();
                let Some(out) = rfd::FileDialog::new().set_directory(dir).add_filter("PDF Portfolio", &["pdf"]).set_file_name("Portfolio.pdf").save_file() else { return Ok(()) };
                std::fs::write(&out, pdfx::portfolio(&data)?).map_err(es)?;
                self.actions.push(Action::OpenPath(out.clone(), None));
                self.side = Side::Attachments;
                self.show_side = true;
            }
            Cmd::FormExtract => {
                let Some(files) = rfd::FileDialog::new().set_title("Filled-in forms to extract").add_filter("PDF", &["pdf"]).pick_files() else { return Ok(()) };
                let mut data = Vec::new();
                for f in &files {
                    data.push((f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), std::fs::read(f).map_err(es)?));
                }
                let csv = formx::extract_to_csv(&data)?;
                let dir = files[0].parent().map(PathBuf::from).unwrap_or_default();
                let Some(out) = rfd::FileDialog::new().set_directory(dir).add_filter("CSV", &["csv"]).set_file_name("Form data.csv").save_file() else { return Ok(()) };
                std::fs::write(&out, csv).map_err(es)?;
                self.info(format!("Extracted the fields of {} forms to {}", files.len(), out.display()));
            }
            Cmd::AddField { page, a, b, name, kind } => {
                let r = rect4(&self.doc_tab()?.doc.display_box_to_pdf(page, a, b).map_err(es)?);
                self.tf(|bytes| formx::add_field(bytes, page, r, &name, &kind))?;
                self.highlight_fields = true;
            }
            Cmd::Barcode { page, a, b, text } => {
                let t = self.doc_tab()?;
                let r = t.doc.display_box_to_pdf(page, a, b).map_err(es)?;
                let side = r.width().value.min(r.height().value);
                t.doc.add_image(page, r.left().value, r.top().value, &qr_image(&text)?, side).map_err(es)?;
            }
            Cmd::DeleteField(name) => {
                self.tf(|b| formx::delete_field(b, &name))?;
                self.info(format!("Deleted the field \"{name}\""));
            }
            Cmd::FieldProps { old, props, rect } => self.tf(|b| formx::set_props(b, &old, &props, Some(rect)))?,
            Cmd::FormCreate => {
                let found = self.doc_tab()?.doc.detect_fields();
                if found.is_empty() {
                    return Err("No blanks, boxes or lines that look like form fields were found".into());
                }
                let n = found.len();
                self.tf(|b| {
                    let mut out = b.to_vec();
                    for f in &found {
                        let kind = if f.checkbox { NewField::Checkbox } else { NewField::Text { multiline: false } };
                        out = formx::add_field(&out, f.page, f.rect, &f.name, &kind)?;
                    }
                    Ok(out)
                })?;
                self.highlight_fields = true;
                self.info(format!("Form Create added {n} fields; check them with Select Fields"));
            }
            Cmd::TabOrder(order) => self.tf(|b| formx::set_tab_order(b, order))?,
            Cmd::CalcOrder(names) => self.tf(|b| formx::set_calc_order(b, &names))?,
            Cmd::Scripts(list) => self.tf(|b| formx::set_doc_scripts(b, &list))?,
            Cmd::ExportData => {
                let t = self.doc_tab()?;
                let bytes = t.doc.to_bytes().map_err(es)?;
                let Some(out) = doc_dialog(&t.doc)
                    .add_filter("XFDF", &["xfdf"])
                    .add_filter("FDF", &["fdf"])
                    .add_filter("CSV", &["csv"])
                    .set_file_name(format!("{}.xfdf", file_stem(&t.doc.title)))
                    .save_file()
                else {
                    return Ok(());
                };
                let ext = out.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                let data = match ext.as_str() {
                    "fdf" => formx::export_fdf(&bytes, &t.doc.title)?,
                    "csv" => formx::export_csv(&bytes)?.into_bytes(),
                    _ => formx::export_xfdf(&bytes, &t.doc.title)?.into_bytes(),
                };
                std::fs::write(&out, data).map_err(es)?;
                self.info(format!("Exported form data to {}", out.display()));
            }
            Cmd::ImportData => {
                let Some(src) = rfd::FileDialog::new().add_filter("Form data", &["xfdf", "fdf", "csv", "xml"]).pick_file() else { return Ok(()) };
                let pairs = formx::parse_form_data(&std::fs::read(&src).map_err(es)?)?;
                let mut n = 0;
                self.tf(|b| formx::import_values(b, &pairs).map(|(out, k)| {
                    n = k;
                    out
                }))?;
                self.info(format!("Filled {n} fields from {}", src.display()));
            }
            Cmd::ResetForm => {
                self.tf(formx::reset_form)?;
                self.info("Form reset");
            }
            Cmd::SmartRedact(kinds) => {
                let t = self.doc_tab()?;
                let mut n = 0;
                let mut seen: Vec<(usize, String)> = Vec::new();
                for k in kinds {
                    for (page, text, rects) in t.doc.find_pattern(&k.regex()) {
                        if !k.accepts(&text) {
                            continue;
                        }
                        let key = (page, format!("{:?}", rects.first().map(rect4)));
                        if seen.contains(&key) {
                            continue;
                        }
                        seen.push(key);
                        for r in rects {
                            t.doc.mark_redaction(page, r);
                        }
                        n += 1;
                    }
                }
                self.info(if n == 0 { "Smart Redact found nothing to mark".to_string() } else { format!("Smart Redact marked {n} items; review them, then Apply All Redactions") });
            }
            Cmd::RepeatMark => {
                let t = self.doc_tab()?;
                let Some(&(page, r)) = t.doc.redact_marks.last() else { return Err("Mark an area for redaction first".into()) };
                for p in (0..t.doc.page_count()).filter(|p| *p != page) {
                    t.doc.mark_redaction(p, r);
                }
                self.info("The last redaction mark was repeated on every page");
            }
            Cmd::AddContact => {
                let Some(f) = rfd::FileDialog::new().add_filter("Certificate", &["cer", "crt", "pem", "der"]).pick_file() else { return Ok(()) };
                let der = security::read_certificate(&std::fs::read(&f).map_err(es)?)?;
                let name = security::add_trusted_contact(&der)?;
                self.info(format!("{name} is now a trusted contact"));
                self.modal = Some(Modal::X(Dlg::Contacts));
            }
            Cmd::CertEncrypt { recipients, protection } => {
                let t = self.doc_tab()?;
                let Some(out) = save_as(&t.doc, "PDF", "pdf", "_secured") else { return Ok(()) };
                let bytes = security::encrypt_for_certificates(&t.doc.to_bytes().map_err(es)?, &recipients, &protection)?;
                std::fs::write(&out, bytes).map_err(es)?;
                self.info(format!("Saved a copy only {} recipient(s) can open: {}", recipients.len(), out.display()));
            }
            Cmd::RemoveContact(fp) => {
                security::remove_trusted_contact(&fp)?;
                self.modal = Some(Modal::X(Dlg::Contacts));
            }
            Cmd::EmbedFonts => {
                let mut report = access::EmbedReport::default();
                self.tf(|b| access::embed_fonts(b).map(|(out, r)| {
                    report = r;
                    out
                }))?;
                let mut msg = format!("Embedded {} fonts", report.embedded.len());
                if !report.skipped.is_empty() {
                    msg += &format!("; not embedded: {}", report.skipped.iter().map(|(n, why)| format!("{n} ({why})")).collect::<Vec<_>>().join(", "));
                }
                self.info(msg);
            }
            Cmd::AutoTag => {
                let mut report = access::TagReport::default();
                self.tf(|b| access::auto_tag(b, "en-US").map(|(out, r)| {
                    report = r;
                    out
                }))?;
                self.info(format!("Tagged {} headings, {} paragraphs and {} figures", report.headings, report.paragraphs, report.figures));
            }
            Cmd::RoleMap(entries) => self.tf(|b| access::set_role_map(b, &entries))?,
            Cmd::CreateTag { page, rect, tag, alt } => {
                let mut n = 0;
                self.tf(|b| access::tag_area(b, page, rect, &tag, &alt).map(|(out, k)| {
                    n = k;
                    out
                }))?;
                self.info(format!("Tagged {n} item{} as {tag}", if n == 1 { "" } else { "s" }));
            }
            Cmd::ReadAloud { all } => {
                let t = self.doc_tab()?;
                let text = if all {
                    t.doc.all_text().map_err(es)?
                } else {
                    t.doc.page_lines(t.current).iter().map(|l| l.text()).collect::<Vec<_>>().join("\n")
                };
                if text.trim().is_empty() {
                    return Err("There is no text to read on this page (run OCR on scans first)".into());
                }
                self.speaker.speak(&text)?;
                self.info("Reading aloud… (Stop Reading to end)");
            }
            Cmd::StopReading => self.speaker.stop(),
            Cmd::Email => {
                let t = self.doc_tab()?;
                let dir = std::env::temp_dir().join(format!("speedf_mail_{}", std::process::id()));
                std::fs::create_dir_all(&dir).map_err(es)?;
                let file = dir.join(if t.doc.title.to_ascii_lowercase().ends_with(".pdf") { t.doc.title.clone() } else { format!("{}.pdf", t.doc.title) });
                std::fs::write(&file, t.doc.to_bytes().map_err(es)?).map_err(es)?;
                let subject = file_stem(&t.doc.title);
                email_with_attachment(&file, &subject)?;
            }
            Cmd::AddAttachment => {
                let Some(files) = rfd::FileDialog::new().set_title("Attach files to the document").pick_files() else { return Ok(()) };
                let t = self.doc_tab()?;
                for f in &files {
                    t.doc.add_attachment(f).map_err(es)?;
                }
                self.side = Side::Attachments;
                self.show_side = true;
            }
            Cmd::SaveAttachment(i) => {
                let t = self.doc_tab()?;
                let name = t.doc.attachments().get(i).map(|a| a.0.clone()).unwrap_or_default();
                let Some(out) = rfd::FileDialog::new().set_file_name(&name).save_file() else { return Ok(()) };
                std::fs::write(&out, t.doc.attachment_bytes(i).map_err(es)?).map_err(es)?;
                self.info(format!("Saved {}", out.display()));
            }
            Cmd::OpenAttachment(i) => {
                let t = self.doc_tab()?;
                let name = t.doc.attachments().get(i).map(|a| a.0.clone()).unwrap_or_else(|| "attachment".into());
                let dir = std::env::temp_dir().join(format!("speedf_attach_{}", std::process::id()));
                std::fs::create_dir_all(&dir).map_err(es)?;
                let file = dir.join(name.replace(['/', '\\', ':'], "_"));
                std::fs::write(&file, t.doc.attachment_bytes(i).map_err(es)?).map_err(es)?;
                if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
                    self.actions.push(Action::OpenPath(file, None));
                } else {
                    open_with_system(&file)?;
                }
            }
            Cmd::DeleteAttachment(i) => self.doc_tab()?.doc.delete_attachment(i).map_err(es)?,
            Cmd::View(mode) => {
                self.view_mode = mode;
                if let Some(t) = self.tab() {
                    t.scroll_to = Some(t.current);
                }
            }
            Cmd::FullScreen => {
                self.fullscreen = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                self.info("Full screen — press Esc to leave");
            }
            Cmd::Presentation => {
                self.presentation = Some(self.view_mode);
                self.fullscreen = true;
                self.view_mode = ViewMode::SinglePage;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                if let Some(t) = self.tab() {
                    t.fit_on_present = true;
                }
            }
            Cmd::ExitFullScreen => {
                if let Some(mode) = self.presentation.take() {
                    self.view_mode = mode;
                }
                self.fullscreen = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
        }
        Ok(())
    }

    /// Convert › Table Extract: the text in an area as rows and columns.
    fn table_extract(&mut self, page: usize, a: (f32, f32), b: (f32, f32)) -> Result<(), String> {
                let t = self.doc_tab()?;
                let (x0, y0, x1, y1) = super::norm_box(a, b);
                let lines: Vec<engine::Line> = t
                    .doc
                    .page_lines(page)
                    .into_iter()
                    .filter_map(|mut l| {
                        l.words.retain(|w| w.x0 >= x0 - 1.0 && w.x1 <= x1 + 1.0 && w.y0 >= y0 - 1.0 && w.y1 <= y1 + 1.0);
                        (!l.words.is_empty()).then_some(l)
                    })
                    .collect();
                if lines.is_empty() {
                    return Err("No text in the selected area".into());
                }
                let rows = export::table(&lines);
                let Some(out) = doc_dialog(&t.doc).add_filter("CSV", &["csv"]).add_filter("Excel workbook", &["xlsx"]).set_file_name(format!("{}_table.csv", file_stem(&t.doc.title))).save_file() else {
                    return Ok(());
                };
                if out.extension().is_some_and(|e| e.eq_ignore_ascii_case("xlsx")) {
                    std::fs::write(&out, export::to_xlsx(&[PageText { width: 0.0, height: 0.0, lines }])?).map_err(es)?;
                } else {
                    std::fs::write(&out, export::to_csv(&rows)).map_err(es)?;
                }
                self.info(format!("Saved a table of {} rows to {}", rows.len(), out.display()));
                    Ok(())
    }

    fn tool_click(&mut self, tool: Tool, page: usize, at: (f32, f32)) -> Result<(), String> {
        match tool {
            Tool::Stamp => {
                let label = self.stamp.0.clone();
                let size = 22.0;
                let w = pdfx::text_width(&label, size, true) * 1.15 + 40.0;
                self.tool_drag(Tool::Stamp, page, (at.0 - w / 2.0, at.1 - 22.0), (at.0 + w / 2.0, at.1 + 22.0))
            }
            Tool::Attach => {
                let Some(f) = rfd::FileDialog::new().set_title("File to attach").pick_file() else { return Ok(()) };
                let data = std::fs::read(&f).map_err(es)?;
                let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let at = self.doc_tab()?.doc.display_to_pdf(page, at.0, at.1).map_err(es)?;
                let who = engine::whoami();
                self.tf(|b| pdfx::add_file_annot(b, page, at, &name, data, &who))
            }
            Tool::SelectFields => {
                let t = self.doc_tab()?;
                let (x, y) = t.doc.display_to_pdf(page, at.0, at.1).map_err(es)?;
                let all = formx::fields(&t.doc.to_bytes().map_err(es)?)?;
                let Some(def) = all.iter().rev().find(|f| f.page == page && x >= f.rect[0] && x <= f.rect[2] && y >= f.rect[1] && y <= f.rect[3]).cloned() else {
                    return Err("No form field here".into());
                };
                let calc = def.props.calc.clone();
                let sel = all
                    .iter()
                    .filter(|f| f.name != def.name && f.ft == "Tx")
                    .map(|f| (f.name.clone(), calc.as_ref().is_some_and(|c| c.fields.contains(&f.name))))
                    .collect();
                let op = calc.as_ref().and_then(|c| CALC_OPS.iter().position(|o| o.0 == c.op)).unwrap_or(0);
                self.modal = Some(Modal::X(Dlg::FieldProps { rect: def.rect, props: def.props.clone(), calc: calc.is_some(), op, sel, def, confirm_delete: false }));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn tool_drag(&mut self, tool: Tool, page: usize, a: (f32, f32), b: (f32, f32)) -> Result<(), String> {
        let tiny = (a.0 - b.0).abs() < 3.0 || (a.1 - b.1).abs() < 3.0;
        match tool {
            Tool::Stamp => {
                let (label, color) = self.stamp.clone();
                let r = rect4(&self.doc_tab()?.doc.display_box_to_pdf(page, a, b).map_err(es)?);
                let who = engine::whoami();
                self.tf(|bytes| pdfx::add_stamp(bytes, page, r, &label, color, &who))?;
            }
            Tool::Callout => {
                // Pressed on what the call-out points at; the box goes where it was released.
                let (w, h) = (170.0, 56.0);
                let ba = (b.0 - w / 2.0, b.1 - h / 2.0);
                let bb = (b.0 + w / 2.0, b.1 + h / 2.0);
                self.modal = Some(Modal::X(Dlg::Callout { page, anchor: a, a: ba, b: bb, text: String::new() }));
            }
            Tool::ReplaceText if !tiny => self.modal = Some(Modal::X(Dlg::ReplaceText { page, a, b, text: String::new() })),
            Tool::Link if !tiny => {
                let target = self.tab().map_or(0, |t| t.current);
                self.modal = Some(Modal::X(Dlg::Link { page, a, b, url: "https://".into(), to_page: false, target, visible: false }));
            }
            Tool::Distance => {
                let t = self.doc_tab()?;
                let pa = t.doc.display_to_pdf(page, a.0, a.1).map_err(es)?;
                let pb = t.doc.display_to_pdf(page, b.0, b.1).map_err(es)?;
                let len = ((pb.0 - pa.0).powi(2) + (pb.1 - pa.1).powi(2)).sqrt() * self.unit.per_point();
                let label = format!("{len:.2} {}", self.unit.name());
                let who = engine::whoami();
                self.tf(|bytes| pdfx::add_distance(bytes, page, pa, pb, &label, &who))?;
                self.info(format!("Distance: {label}"));
            }
            Tool::Area if !tiny => {
                let r = rect4(&self.doc_tab()?.doc.display_box_to_pdf(page, a, b).map_err(es)?);
                let k = self.unit.per_point();
                let area = (r[2] - r[0]) * k * (r[3] - r[1]) * k;
                let label = format!("{area:.2} {}\u{b2}", self.unit.name());
                let who = engine::whoami();
                self.tf(|bytes| pdfx::add_area(bytes, page, r, &label, &who))?;
                self.info(format!("Area: {label}  ·  perimeter {:.2} {}", 2.0 * ((r[2] - r[0]) + (r[3] - r[1])) * k, self.unit.name()));
            }
            Tool::Crop if !tiny => {
                let t = self.doc_tab()?;
                let r = rect4(&t.doc.display_box_to_pdf(page, a, b).map_err(es)?);
                let bytes = t.doc.to_bytes().map_err(es)?;
                let vis = pdfx::visible_box(&bytes, page)?;
                let doc = pdfx::load(&bytes)?;
                let pid = pdfx::page_id(&doc, page)?;
                let media = crate::cos::inherited(&doc, pid, b"MediaBox")
                    .and_then(|o| o.as_array().ok().map(|a| a.iter().filter_map(crate::cos::number).collect::<Vec<f32>>()))
                    .filter(|v| v.len() == 4)
                    .map_or(vis, |v| [v[0], v[1], v[2], v[3]]);
                let margins = [(r[0] - media[0]).max(0.0), (r[1] - media[1]).max(0.0), (media[2] - r[2]).max(0.0), (media[3] - r[3]).max(0.0)];
                self.modal = Some(Modal::X(Dlg::Crop { page, margins, all: false }));
            }
            Tool::NewField(ft) if !tiny => {
                let existing: Vec<String> = self.doc_tab()?.doc.fields().into_iter().map(|f| f.name).collect();
                let base = ft.label().replace(' ', "");
                let mut k = 1;
                while existing.contains(&format!("{base}{k}")) {
                    k += 1;
                }
                self.modal = Some(Modal::X(Dlg::NewField {
                    page,
                    a,
                    b,
                    tool: ft,
                    name: format!("{base}{k}"),
                    options: String::new(),
                    flag: false,
                    caption: "Submit".into(),
                    action: 0,
                    url: String::new(),
                }));
            }
            Tool::TableExtract if !tiny => self.table_extract(page, a, b)?,
            Tool::CreateTag if !tiny => {
                let rect = rect4(&self.doc_tab()?.doc.display_box_to_pdf(page, a, b).map_err(es)?);
                let tag = self.last_tag.clone();
                self.modal = Some(Modal::X(Dlg::CreateTag { page, rect, tag, alt: String::new() }));
            }
            _ => {}
        }
        Ok(())
    }

    /// Live preview of the current page in a page-marking dialog, redrawn
    /// once the settings have stopped changing for a moment.
    pub(super) fn mark_preview(&mut self, ui: &mut egui::Ui, key: String, f: impl FnOnce(&mut Doc) -> engine::PResult<()>) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let key = format!("{}|{}|{}|{key}", self.active, t.doc.revision, t.current);
        let now = ui.input(|i| i.time);
        let p = self.mark_preview.get_or_insert_with(MarkPreview::default);
        if p.key != key {
            p.key = key;
            p.changed = now;
        }
        if p.rendered != p.key {
            if now - p.changed >= 0.25 {
                let page = t.current.min(t.doc.page_count().saturating_sub(1));
                let (w, h) = t.doc.sizes[page];
                let scale = (240.0 / h).min(320.0 / w) * ui.ctx().pixels_per_point();
                p.tex = t.doc.preview(page, scale, f).ok().map(|(pw, ph, rgba)| {
                    let img = egui::ColorImage::from_rgba_unmultiplied([pw, ph], &rgba);
                    ui.ctx().load_texture("mark-preview", img, egui::TextureOptions::LINEAR)
                });
                p.rendered = p.key.clone();
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
            }
        }
        ui.add_space(6.0);
        ui.weak(format!("Preview (page {})", t.current + 1));
        match &p.tex {
            Some(tex) => {
                let size = tex.size_vec2() / ui.ctx().pixels_per_point();
                egui::Frame::new().stroke(egui::Stroke::new(1.0, Color32::GRAY)).show(ui, |ui| {
                    ui.add(egui::Image::new((tex.id(), size)));
                });
            }
            None => {
                ui.add_sized([240.0, 240.0], egui::Spinner::new());
            }
        }
    }

    /// Dialogs of the extra commands; returns whether to keep the dialog open.
    pub(super) fn dlg_ui(&mut self, ui: &mut egui::Ui, d: &mut Dlg, enter: bool) -> (bool, Option<Action>) {
        let mut keep = true;
        let mut out: Option<Action> = None;
        let page_count = self.tabs.get(self.active).map_or(1, |t| t.doc.page_count());
        let current = self.tabs.get(self.active).map_or(0, |t| t.current);
        let buttons = |ui: &mut egui::Ui, ok: &str| -> Option<bool> {
            ui.add_space(8.0);
            let mut r = None;
            ui.horizontal(|ui| {
                if ui.button(ok).clicked() || enter {
                    r = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    r = Some(false);
                }
            });
            r
        };
        let x = |c: Cmd| Some(Action::X(c));
        match d {
            Dlg::StampText { text } => {
                ui.heading("Custom stamp");
                ui.add(egui::TextEdit::singleline(text).hint_text("Stamp text")).request_focus();
                if let Some(ok) = buttons(ui, "Use") {
                    keep = false;
                    if ok && !text.trim().is_empty() {
                        self.stamp = (text.trim().to_uppercase(), [0.1, 0.3, 0.75]);
                        self.tool = Tool::Stamp;
                    }
                }
            }
            Dlg::Callout { page, anchor, a, b, text } => {
                ui.heading("Call Out");
                ui.add(egui::TextEdit::multiline(text).desired_rows(3).hint_text("Comment text")).request_focus();
                if let Some(ok) = buttons(ui, "Add") {
                    keep = false;
                    if ok && !text.trim().is_empty() {
                        out = x(Cmd::Callout { page: *page, anchor: *anchor, a: *a, b: *b, text: text.clone() });
                    }
                }
            }
            Dlg::ReplaceText { page, a, b, text } => {
                ui.heading("Replace Text");
                ui.label("The selected text is crossed out and your replacement is added as a comment.");
                ui.add(egui::TextEdit::singleline(text).hint_text("Replacement text")).request_focus();
                if let Some(ok) = buttons(ui, "Replace Text") {
                    keep = false;
                    if ok {
                        out = x(Cmd::ReplaceText { page: *page, a: *a, b: *b, text: text.clone() });
                    }
                }
            }
            Dlg::Link { page, a, b, url, to_page, target, visible } => {
                ui.heading("Link");
                ui.radio_value(to_page, false, "Open a web address");
                ui.add_enabled(!*to_page, egui::TextEdit::singleline(url).desired_width(320.0));
                ui.radio_value(to_page, true, "Go to a page in this document");
                ui.add_enabled(*to_page, egui::DragValue::new(target).range(0..=page_count - 1).custom_formatter(|v, _| format!("Page {}", v as usize + 1)).custom_parser(|s| s.trim_start_matches("Page").trim().parse::<f64>().ok().map(|v| v - 1.0)));
                ui.checkbox(visible, "Show a blue border around the link");
                if let Some(ok) = buttons(ui, "Create Link") {
                    keep = false;
                    if ok {
                        let tgt = if *to_page { LinkTarget::Page(*target) } else { LinkTarget::Url(url.trim().to_string()) };
                        out = x(Cmd::Link { page: *page, a: *a, b: *b, target: tgt, visible: *visible });
                    }
                }
            }
            Dlg::Crop { page, margins, all } => {
                ui.heading("Crop Pages");
                ui.label("Margins to trim, in points (72 pt = 1 inch):");
                egui::Grid::new("crop").num_columns(4).show(ui, |ui| {
                    for (i, name) in ["Left", "Bottom", "Right", "Top"].iter().enumerate() {
                        ui.label(*name);
                        ui.add(egui::DragValue::new(&mut margins[i]).range(0.0..=2000.0).speed(1.0).suffix(" pt"));
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
                ui.radio_value(all, false, format!("Current page ({})", *page + 1));
                ui.radio_value(all, true, format!("All {page_count} pages"));
                ui.horizontal(|ui| {
                    if ui.button("Apply Crop").clicked() || enter {
                        keep = false;
                        let pages = if *all { (0..page_count).collect() } else { vec![*page] };
                        out = x(Cmd::Crop { pages, margins: *margins });
                    }
                    if ui.button("Remove Crop").clicked() {
                        keep = false;
                        let pages = if *all { (0..page_count).collect() } else { vec![*page] };
                        out = x(Cmd::Crop { pages, margins: [0.0; 4] });
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            }
            Dlg::NewField { page, a, b, tool, name, options, flag, caption, action, url } => {
                ui.heading(tool.label());
                if *tool != FieldTool::Barcode {
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        ui.add(egui::TextEdit::singleline(name).desired_width(220.0)).request_focus();
                    });
                }
                match tool {
                    FieldTool::Text => {
                        ui.checkbox(flag, "Multi-line");
                    }
                    FieldTool::Radio => {
                        ui.weak("Radio buttons with the same name form a group.");
                        ui.horizontal(|ui| {
                            ui.label("Value when selected");
                            ui.add(egui::TextEdit::singleline(options).desired_width(160.0).hint_text("e.g. Yes"));
                        });
                    }
                    FieldTool::Combo | FieldTool::List => {
                        ui.label("Options (one per line)");
                        ui.add(egui::TextEdit::multiline(options).desired_rows(4).desired_width(260.0));
                        ui.checkbox(flag, if *tool == FieldTool::Combo { "Allow typing a value" } else { "Allow several selections" });
                    }
                    FieldTool::Button => {
                        ui.horizontal(|ui| {
                            ui.label("Caption");
                            ui.text_edit_singleline(caption);
                        });
                        egui::ComboBox::from_label("Action").selected_text(["Reset form", "Print", "Open web address", "Submit form to"][*action]).show_index(ui, action, 4, |i| {
                            ["Reset form", "Print", "Open web address", "Submit form to"][i].to_string()
                        });
                        if *action >= 2 {
                            ui.add(egui::TextEdit::singleline(url).hint_text("https://"));
                        }
                    }
                    FieldTool::Barcode => {
                        ui.label("Text to encode in the QR code");
                        ui.add(egui::TextEdit::multiline(options).desired_rows(3)).request_focus();
                    }
                    _ => {}
                }
                if let Some(ok) = buttons(ui, "Create") {
                    keep = false;
                    if ok {
                        let opts: Vec<String> = options.lines().map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
                        let kind = match tool {
                            FieldTool::Text => Some(NewField::Text { multiline: *flag }),
                            FieldTool::Checkbox => Some(NewField::Checkbox),
                            FieldTool::Radio => Some(NewField::Radio { export: options.trim().to_string() }),
                            FieldTool::Combo => Some(NewField::Combo { options: opts, editable: *flag }),
                            FieldTool::List => Some(NewField::List { options: opts, multi: *flag }),
                            FieldTool::Button => Some(NewField::Button {
                                caption: caption.clone(),
                                action: match *action {
                                    0 => ButtonAction::ResetForm,
                                    1 => ButtonAction::Print,
                                    2 => ButtonAction::OpenUrl(url.clone()),
                                    _ => ButtonAction::Submit(url.clone()),
                                },
                            }),
                            FieldTool::Signature => Some(NewField::Signature),
                            FieldTool::Barcode => None,
                        };
                        out = match kind {
                            Some(kind) => x(Cmd::AddField { page: *page, a: *a, b: *b, name: name.clone(), kind }),
                            None if !options.trim().is_empty() => x(Cmd::Barcode { page: *page, a: *a, b: *b, text: options.clone() }),
                            None => None,
                        };
                    }
                }
            }
            Dlg::FieldProps { def, props, rect, calc, op, sel, confirm_delete } => {
                ui.heading(format!("{} properties", def.kind));
                egui::Grid::new("fprops").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.label("Name");
                    ui.text_edit_singleline(&mut props.name);
                    ui.end_row();
                    ui.label("Tooltip");
                    ui.text_edit_singleline(&mut props.tooltip);
                    ui.end_row();
                    if def.ft == "Tx" || def.ft == "Ch" {
                        ui.label("Default value");
                        ui.text_edit_singleline(&mut props.default);
                        ui.end_row();
                        ui.label("Font size");
                        ui.add(egui::DragValue::new(&mut props.font_size).range(0.0..=72.0).speed(0.5).custom_formatter(|v, _| if v == 0.0 { "Auto".into() } else { format!("{v:.0} pt") }));
                        ui.end_row();
                    }
                    if def.ft == "Tx" {
                        ui.label("Maximum characters");
                        ui.add(egui::DragValue::new(&mut props.max_len).range(0..=10_000).custom_formatter(|v, _| if v == 0.0 { "No limit".into() } else { format!("{v:.0}") }));
                        ui.end_row();
                    }
                    ui.label("Position (pt)");
                    ui.horizontal(|ui| {
                        let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
                        let (mut x0, mut y0, mut w2, mut h2) = (rect[0], rect[1], w, h);
                        ui.add(egui::DragValue::new(&mut x0).prefix("x "));
                        ui.add(egui::DragValue::new(&mut y0).prefix("y "));
                        ui.add(egui::DragValue::new(&mut w2).range(4.0..=2000.0).prefix("w "));
                        ui.add(egui::DragValue::new(&mut h2).range(4.0..=2000.0).prefix("h "));
                        *rect = [x0, y0, x0 + w2, y0 + h2];
                    });
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut props.required, "Required");
                    ui.checkbox(&mut props.read_only, "Read only");
                });
                if def.ft == "Ch" {
                    ui.label("Options (one per line)");
                    let mut text = props.options.join("\n");
                    if ui.add(egui::TextEdit::multiline(&mut text).desired_rows(4)).changed() {
                        props.options = text.lines().map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
                    }
                }
                if def.ft == "Tx" {
                    ui.separator();
                    ui.checkbox(calc, "Calculate the value from other fields");
                    if *calc {
                        egui::ComboBox::from_label("Operation").selected_text(CALC_OPS[*op].1).show_index(ui, op, CALC_OPS.len(), |i| CALC_OPS[i].1.to_string());
                        egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                            for (name, on) in sel.iter_mut() {
                                ui.checkbox(on, name.as_str());
                            }
                        });
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() || enter {
                        keep = false;
                        let mut p = props.clone();
                        p.calc = calc.then(|| Calc { op: CALC_OPS[*op].0.to_string(), fields: sel.iter().filter(|s| s.1).map(|s| s.0.clone()).collect() });
                        out = x(Cmd::FieldProps { old: def.name.clone(), props: p, rect: *rect });
                    }
                    if *confirm_delete {
                        if ui.button(RichText::new("Confirm delete").color(Color32::from_rgb(220, 60, 50))).clicked() {
                            keep = false;
                            out = x(Cmd::DeleteField(def.name.clone()));
                        }
                    } else if ui.button("Delete Field").clicked() {
                        *confirm_delete = true;
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            }
            Dlg::TabOrder { order } => {
                ui.heading("Tab Order");
                ui.label("Order in which Tab moves through the fields:");
                ui.radio_value(order, TabOrder::Row, "By rows (left to right, top to bottom)");
                ui.radio_value(order, TabOrder::Column, "By columns (top to bottom, left to right)");
                ui.radio_value(order, TabOrder::Structure, "By document structure (tags)");
                if let Some(ok) = buttons(ui, "Apply") {
                    keep = false;
                    if ok {
                        out = x(Cmd::TabOrder(*order));
                    }
                }
            }
            Dlg::CalcOrder { names, sel } => {
                ui.heading("Calculation Order");
                if names.is_empty() {
                    ui.weak("No field has a calculation. Use Select Fields › field properties › Calculate.");
                }
                for (i, n) in names.iter().enumerate() {
                    if ui.selectable_label(*sel == Some(i), format!("{}.  {n}", i + 1)).clicked() {
                        *sel = Some(i);
                    }
                }
                ui.horizontal(|ui| {
                    let s = sel.filter(|&i| i < names.len());
                    if ui.add_enabled(s.is_some_and(|i| i > 0), egui::Button::new("Move Up")).clicked() {
                        let i = s.unwrap_or(0);
                        names.swap(i, i - 1);
                        *sel = Some(i - 1);
                    }
                    if ui.add_enabled(s.is_some_and(|i| i + 1 < names.len()), egui::Button::new("Move Down")).clicked() {
                        let i = s.unwrap_or(0);
                        names.swap(i, i + 1);
                        *sel = Some(i + 1);
                    }
                });
                if let Some(ok) = buttons(ui, "Apply") {
                    keep = false;
                    if ok {
                        out = x(Cmd::CalcOrder(names.clone()));
                    }
                }
            }
            Dlg::Scripts { list, sel, new_name } => {
                ui.heading("Document JavaScript");
                ui.weak("Scripts run in viewers with JavaScript (Acrobat, Nitro) when the document opens. Speedf does not run them.");
                ui.horizontal(|ui| {
                    for (i, (n, _)) in list.iter().enumerate() {
                        if ui.selectable_label(*sel == i, n.as_str()).clicked() {
                            *sel = i;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(new_name).hint_text("New script name").desired_width(160.0));
                    if ui.add_enabled(!new_name.trim().is_empty(), egui::Button::new("Add")).clicked() {
                        list.push((new_name.trim().to_string(), String::new()));
                        *sel = list.len() - 1;
                        new_name.clear();
                    }
                    if ui.add_enabled(*sel < list.len(), egui::Button::new("Delete")).clicked() {
                        list.remove(*sel);
                        *sel = sel.saturating_sub(1);
                    }
                });
                if let Some((_, code)) = list.get_mut(*sel) {
                    ui.add(egui::TextEdit::multiline(code).code_editor().desired_rows(10).desired_width(480.0));
                }
                if let Some(ok) = buttons(ui, "Save Scripts") {
                    keep = false;
                    if ok {
                        out = x(Cmd::Scripts(list.clone()));
                    }
                }
            }
            Dlg::Bates { prefix, suffix, start, digits, corner, size } => {
                ui.heading("Bates Number");
                egui::Grid::new("bates").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.label("Prefix");
                    ui.text_edit_singleline(prefix);
                    ui.end_row();
                    ui.label("Start number");
                    ui.add(egui::DragValue::new(start).range(0..=999_999_999));
                    ui.end_row();
                    ui.label("Digits");
                    ui.add(egui::DragValue::new(digits).range(1..=15));
                    ui.end_row();
                    ui.label("Suffix");
                    ui.text_edit_singleline(suffix);
                    ui.end_row();
                    ui.label("Position");
                    egui::ComboBox::from_id_salt("bates-pos").selected_text(CORNERS.iter().find(|c| c.0 == *corner).map_or("", |c| c.1)).show_ui(ui, |ui| {
                        for (c, n) in CORNERS {
                            ui.selectable_value(corner, c, n);
                        }
                    });
                    ui.end_row();
                    ui.label("Font size");
                    ui.add(egui::DragValue::new(size).range(6.0..=24.0).suffix(" pt"));
                    ui.end_row();
                });
                ui.weak(format!("Example: {prefix}{:0width$}{suffix}", *start, width = *digits));
                let (pr, su, st, di, co, sz) = (prefix.clone(), suffix.clone(), *start, *digits, *corner, *size);
                self.mark_preview(ui, format!("bates|{pr}|{su}|{st}|{di}|{co:?}|{sz}"), move |d| d.bates(&pr, &su, st, di, co, sz));
                if let Some(ok) = buttons(ui, "Apply") {
                    keep = false;
                    if ok {
                        out = x(Cmd::Bates { prefix: prefix.clone(), suffix: suffix.clone(), start: *start, digits: *digits, corner: *corner, size: *size });
                    }
                }
            }
            Dlg::ReplacePages { path, src_count, src_from, src_to, at_from, at_to } => {
                ui.heading("Replace Pages");
                ui.label(format!("Replace pages of this document with pages from {}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
                egui::Grid::new("replace").num_columns(3).show(ui, |ui| {
                    ui.label("Replace pages");
                    ui.add(egui::DragValue::new(at_from).range(1..=page_count));
                    ui.add(egui::DragValue::new(at_to).range(1..=page_count).prefix("to "));
                    ui.end_row();
                    ui.label("With pages");
                    ui.add(egui::DragValue::new(src_from).range(1..=*src_count));
                    ui.add(egui::DragValue::new(src_to).range(1..=*src_count).prefix("to "));
                    ui.end_row();
                });
                if let Some(ok) = buttons(ui, "Replace Pages") {
                    keep = false;
                    if ok && at_from <= at_to && src_from <= src_to {
                        out = x(Cmd::ReplacePages { path: path.clone(), src: (*src_from - 1, *src_to - 1), at: (*at_from - 1, *at_to - 1) });
                    }
                }
            }
            Dlg::DeletePages { range, subset } => {
                ui.heading("Delete Pages");
                let parsed = range_ui(ui, range, subset, page_count);
                if let Some(ok) = buttons(ui, "Delete Pages") {
                    keep = false;
                    if let (true, Ok(pages)) = (ok, parsed) {
                        out = x(Cmd::DeletePages(pages));
                    }
                }
            }
            Dlg::RotatePages { range, subset, cw } => {
                ui.heading("Rotate Pages");
                let parsed = range_ui(ui, range, subset, page_count);
                ui.horizontal(|ui| {
                    ui.radio_value(cw, true, "Clockwise 90°");
                    ui.radio_value(cw, false, "Counter-clockwise 90°");
                });
                if let Some(ok) = buttons(ui, "Rotate Pages") {
                    keep = false;
                    if let (true, Ok(pages)) = (ok, parsed) {
                        out = x(Cmd::RotatePages(pages, *cw));
                    }
                }
            }
            Dlg::InsertBlank { count, after, size } => {
                ui.heading("Insert Blank Pages");
                ui.horizontal(|ui| {
                    ui.label("Number of pages");
                    ui.add(egui::DragValue::new(count).range(1..=100));
                });
                ui.horizontal(|ui| {
                    ui.radio_value(after, false, format!("Before page {}", current + 1));
                    ui.radio_value(after, true, format!("After page {}", current + 1));
                });
                egui::ComboBox::from_label("Page size").selected_text(PAGE_SIZES[*size].0).show_index(ui, size, PAGE_SIZES.len(), |i| PAGE_SIZES[i].0.to_string());
                if let Some(ok) = buttons(ui, "Insert") {
                    keep = false;
                    if ok {
                        out = x(Cmd::InsertBlank { at: current + usize::from(*after), count: *count, size: PAGE_SIZES[*size].1 });
                    }
                }
            }
            Dlg::SmartRedact { kinds } => {
                ui.heading("Smart Redact");
                ui.label("Find and mark sensitive information for redaction:");
                egui::Grid::new("smart").num_columns(2).show(ui, |ui| {
                    for (i, (k, on)) in kinds.iter_mut().enumerate() {
                        ui.checkbox(on, k.label());
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
                ui.weak("Matches are marked only; review them and choose Apply All Redactions to remove them.");
                if let Some(ok) = buttons(ui, "Mark") {
                    keep = false;
                    if ok {
                        out = x(Cmd::SmartRedact(kinds.iter().filter(|k| k.1).map(|k| k.0).collect()));
                    }
                }
            }
            Dlg::Summary { lines } => {
                ui.heading("Summary");
                ui.weak("The most representative sentences, picked on this computer.");
                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    ui.set_max_width(520.0);
                    for l in lines.iter() {
                        ui.label(format!("•  {l}"));
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(lines.join("\n"));
                    }
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                });
            }
            Dlg::Ocr { editable } => {
                ui.heading("Optical Character Recognition (OCR)");
                ui.label("Make scanned documents searchable and editable.");
                ui.radio_value(editable, false, "Make Searchable — keeps the scan; adds invisible text for search, copy and mark-up");
                ui.radio_value(editable, true, "Make Searchable and Editable — replaces the scan with recognised text");
                ui.weak("Uses the text recognition built into the operating system.");
                if let Some(ok) = buttons(ui, "OK") {
                    keep = false;
                    if ok {
                        out = x(Cmd::Ocr { editable: *editable });
                    }
                }
            }
            Dlg::Password(p) => {
                let (k, o) = self.password_ui(ui, p, enter);
                keep = k;
                out = o;
            }
            Dlg::Contacts => {
                ui.heading("Trusted Contacts");
                ui.weak("Signatures from these certificates are shown as trusted, even if they are self-signed.");
                let list = security::trusted_contacts();
                if list.is_empty() {
                    ui.label("No trusted contacts yet.");
                }
                for (fp, name) in &list {
                    ui.horizontal(|ui| {
                        ui.label(name);
                        ui.weak(&fp[..16.min(fp.len())]);
                        if ui.small_button("Remove").clicked() {
                            keep = false;
                            out = x(Cmd::RemoveContact(fp.clone()));
                        }
                    });
                }
                ui.horizontal(|ui| {
                    if ui.button("Add from certificate file…").clicked() {
                        keep = false;
                        out = x(Cmd::AddContact);
                    }
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                });
            }
            Dlg::CertSecurity { recipients, print, changes, copy, error } => {
                ui.heading("Certificate Security");
                ui.weak("Only the people below can open the copy, with their digital ID (no password to share).");
                let mut remove = None;
                for (i, (name, _)) in recipients.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("•  {name}"));
                        if ui.small_button("Remove").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    recipients.remove(i);
                }
                if recipients.is_empty() {
                    ui.label("No recipients yet.");
                }
                ui.horizontal(|ui| {
                    #[cfg(windows)]
                    if ui.button("Add My Digital ID…").clicked() {
                        match security::Certificate::pick() {
                            Ok(Some(c)) => recipients.push((c.subject.clone(), c.der())),
                            Ok(None) => {}
                            Err(err) => *error = err,
                        }
                    }
                    if ui.button("Add Certificate File…").clicked() {
                        if let Some(files) = rfd::FileDialog::new().add_filter("Certificate", &["cer", "crt", "pem", "der"]).pick_files() {
                            for f in files {
                                match std::fs::read(&f).map_err(es).and_then(|d| security::read_certificate(&d)) {
                                    Ok(der) => recipients.push((security::certificate_name(&der), der)),
                                    Err(err) => *error = format!("{}: {err}", f.display()),
                                }
                            }
                        }
                    }
                });
                ui.separator();
                ui.label("Recipients may:");
                egui::ComboBox::from_label("Printing").selected_text(PRINT_LEVELS.iter().find(|x| x.0 == *print).map_or("", |x| x.1)).show_ui(ui, |ui| {
                    for (v, n) in PRINT_LEVELS {
                        ui.selectable_value(print, v, n);
                    }
                });
                egui::ComboBox::from_label("Changes").width(300.0).selected_text(CHANGE_LEVELS.iter().find(|x| x.0 == *changes).map_or("", |x| x.1)).show_ui(ui, |ui| {
                    for (v, n) in CHANGE_LEVELS {
                        ui.selectable_value(changes, v, n);
                    }
                });
                ui.checkbox(copy, "Copy text and images");
                if !error.is_empty() {
                    ui.colored_label(Color32::from_rgb(220, 80, 60), error.as_str());
                }
                if let Some(ok) = buttons(ui, "Save secured copy…") {
                    if !ok {
                        keep = false;
                    } else if recipients.is_empty() {
                        *error = "Add at least one recipient".into();
                    } else {
                        keep = false;
                        let protection = Protection {
                            user_password: String::new(),
                            owner_password: String::new(),
                            print: *print,
                            changes: *changes,
                            allow_copy: *copy,
                            allow_accessibility: true,
                            aes256: true,
                            encrypt_metadata: true,
                        };
                        out = x(Cmd::CertEncrypt { recipients: recipients.iter().map(|r| r.1.clone()).collect(), protection });
                    }
                }
            }
            Dlg::RoleMap { entries } => {
                ui.heading("Role Map");
                ui.weak("Maps custom tags to standard PDF structure types so assistive technology understands them.");
                let mut remove = None;
                for (i, (k, v)) in entries.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(k).desired_width(140.0).hint_text("Custom tag"));
                        ui.label("→");
                        egui::ComboBox::from_id_salt(("role", i)).selected_text(v.as_str()).show_ui(ui, |ui| {
                            for s in access::STANDARD_TAGS {
                                ui.selectable_value(v, s.to_string(), *s);
                            }
                        });
                        if ui.small_button("Remove").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    entries.remove(i);
                }
                if ui.button("Add mapping").clicked() {
                    entries.push((String::new(), "P".into()));
                }
                if let Some(ok) = buttons(ui, "Save Role Map") {
                    keep = false;
                    if ok {
                        out = x(Cmd::RoleMap(entries.clone()));
                    }
                }
            }
            Dlg::CreateTag { page, rect, tag, alt } => {
                ui.heading("Create Tag");
                ui.weak("Text and images that start in the selected area get this tag; content that is already tagged is re-tagged.");
                ui.horizontal(|ui| {
                    ui.label("Tag");
                    egui::ComboBox::from_id_salt("create-tag").selected_text(tag.as_str()).show_ui(ui, |ui| {
                        for s in access::STANDARD_TAGS.iter().filter(|s| !matches!(**s, "Document" | "Part" | "Art" | "Sect" | "Div" | "TR" | "THead" | "TBody" | "TFoot")) {
                            ui.selectable_value(tag, s.to_string(), *s);
                        }
                    });
                });
                if tag == "Figure" || tag == "Formula" {
                    ui.horizontal(|ui| {
                        ui.label("Alternate text");
                        ui.add(egui::TextEdit::singleline(alt).desired_width(220.0).hint_text("What the image shows"));
                    });
                }
                if let Some(ok) = buttons(ui, "Apply Tag") {
                    keep = false;
                    if ok {
                        self.last_tag = tag.clone();
                        out = x(Cmd::CreateTag { page: *page, rect: *rect, tag: tag.clone(), alt: alt.trim().to_string() });
                    }
                }
            }
            Dlg::Deskew { all } => {
                ui.heading("Auto De-skew");
                ui.label("Straighten scanned pages that were fed in at an angle.");
                ui.radio_value(all, false, format!("Current page ({})", current + 1));
                ui.radio_value(all, true, "All pages");
                if let Some(ok) = buttons(ui, "De-skew") {
                    keep = false;
                    if ok {
                        out = x(Cmd::Deskew { all: *all });
                    }
                }
            }
        }
        (keep, out)
    }

    fn password_ui(&mut self, ui: &mut egui::Ui, p: &mut PasswordDlg, enter: bool) -> (bool, Option<Action>) {
        let mut keep = true;
        let mut out = None;
        ui.heading("Password Security");
        ui.weak("Open passwords are needed to open the document; a permissions password restricts what users can do.");
        let profiles = load_profiles();
        if !profiles.is_empty() {
            egui::ComboBox::from_label("Apply profile").selected_text("Choose…").show_ui(ui, |ui| {
                for (name, prof) in &profiles {
                    if ui.selectable_label(false, name).clicked() {
                        p.open_on = prof.open_on;
                        p.perm_on = prof.perm_on;
                        p.print = prof.print;
                        p.changes = prof.changes;
                        p.copy = prof.copy;
                        p.access = prof.access;
                        p.aes256 = prof.aes256;
                        p.meta = prof.meta;
                    }
                }
            });
        }
        let pw = |ui: &mut egui::Ui, label: &str, v: &mut String, enabled: bool| {
            let l = ui.label(label);
            ui.add_enabled(enabled, egui::TextEdit::singleline(v).password(true).desired_width(220.0)).labelled_by(l.id);
            ui.end_row();
        };
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.checkbox(&mut p.open_on, "Require a password to open the document");
            egui::Grid::new("pw-open").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                pw(ui, "Open password", &mut p.user, p.open_on);
                pw(ui, "Confirm open password", &mut p.user2, p.open_on);
            });
        });
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.checkbox(&mut p.perm_on, "Require a password to change security settings and access specific functions");
            let on = p.perm_on;
            egui::Grid::new("pw-perm").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                pw(ui, "Permissions password", &mut p.owner, on);
                pw(ui, "Confirm permissions password", &mut p.owner2, on);
                ui.label("Printing allowed");
                ui.add_enabled_ui(on, |ui| {
                    egui::ComboBox::from_id_salt("print").selected_text(PRINT_LEVELS.iter().find(|x| x.0 == p.print).map_or("", |x| x.1)).show_ui(ui, |ui| {
                        for (v, n) in PRINT_LEVELS {
                            ui.selectable_value(&mut p.print, v, n);
                        }
                    });
                });
                ui.end_row();
                ui.label("Changes allowed");
                ui.add_enabled_ui(on, |ui| {
                    egui::ComboBox::from_id_salt("changes").width(300.0).selected_text(CHANGE_LEVELS.iter().find(|x| x.0 == p.changes).map_or("", |x| x.1)).show_ui(ui, |ui| {
                        for (v, n) in CHANGE_LEVELS {
                            ui.selectable_value(&mut p.changes, v, n);
                        }
                    });
                });
                ui.end_row();
            });
            ui.add_enabled(on, egui::Checkbox::new(&mut p.copy, "Enable copying of text, images and other content"));
            ui.add_enabled(on, egui::Checkbox::new(&mut p.access, "Enable text access for screen reader devices for the visually impaired"));
        });
        egui::CollapsingHeader::new("Security level").show(ui, |ui| {
            egui::ComboBox::from_label("Algorithm").selected_text(if p.aes256 { "256-bit AES (Acrobat X and above)" } else { "128-bit AES (Acrobat 7 and above)" }).show_ui(ui, |ui| {
                ui.selectable_value(&mut p.aes256, true, "256-bit AES (Acrobat X and above)");
                ui.selectable_value(&mut p.aes256, false, "128-bit AES (Acrobat 7 and above)");
            });
            egui::ComboBox::from_label("Encrypt").selected_text(if p.meta { "All document content" } else { "All document content except metadata" }).show_ui(ui, |ui| {
                ui.selectable_value(&mut p.meta, true, "All document content");
                ui.selectable_value(&mut p.meta, false, "All document content except metadata");
            });
        });
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut p.profile_name).desired_width(150.0).hint_text("Profile name"));
            if ui.add_enabled(!p.profile_name.trim().is_empty(), egui::Button::new("Save as profile")).on_hover_text("Saves the settings, not the passwords").clicked() {
                match save_profile(p.profile_name.trim(), p) {
                    Ok(()) => p.error = format!("Saved profile \"{}\"", p.profile_name.trim()),
                    Err(e) => p.error = e,
                }
            }
        });
        if !p.error.is_empty() {
            ui.colored_label(Color32::from_rgb(220, 120, 40), &p.error);
        }
        ui.weak("A protected copy is saved; this tab stays unprotected.");
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Save protected copy…").clicked() || enter {
                p.error.clear();
                if !p.open_on && !p.perm_on {
                    p.error = "Choose an open password, a permissions password, or both".into();
                } else if p.open_on && p.user.is_empty() {
                    p.error = "Enter an open password".into();
                } else if p.open_on && p.user != p.user2 {
                    p.error = "The open passwords do not match".into();
                } else if p.perm_on && p.owner.is_empty() {
                    p.error = "Enter a permissions password".into();
                } else if p.perm_on && p.owner != p.owner2 {
                    p.error = "The permissions passwords do not match".into();
                } else if p.open_on && p.perm_on && p.user == p.owner {
                    p.error = "The open and permissions passwords must be different".into();
                } else {
                    keep = false;
                    out = Some(Action::Protect(Protection {
                        user_password: if p.open_on { p.user.clone() } else { String::new() },
                        owner_password: if p.perm_on { p.owner.clone() } else { super::random_password() },
                        print: if p.perm_on { p.print } else { PrintLevel::HighResolution },
                        changes: if p.perm_on { p.changes } else { ChangeLevel::AnyExceptExtract },
                        allow_copy: !p.perm_on || p.copy,
                        allow_accessibility: !p.perm_on || p.access,
                        aes256: p.aes256,
                        encrypt_metadata: p.meta,
                    }));
                }
            }
            if ui.button("Cancel").clicked() {
                keep = false;
            }
        });
        (keep, out)
    }

    pub(super) fn password_dialog() -> Modal {
        Modal::X(Dlg::Password(Box::default()))
    }

    /// Navigation pane › Bookmarks with Nitro's editing commands.
    pub(super) fn bookmarks_panel(&mut self, ui: &mut egui::Ui) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let mut items: Vec<Bookmark> = t.doc.outline.iter().map(|o| Bookmark { title: o.title.clone(), page: o.page, depth: o.depth }).collect();
        let current = t.current;
        let sel = self.bm_sel.filter(|&i| i < items.len());
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let b = |ui: &mut egui::Ui, icon: &str, tip: &str, on: bool| {
                let r = ui.add_enabled(on, egui::Button::new(RichText::new(icon).size(14.0))).on_hover_text(tip);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, tip));
                r.clicked()
            };
            use crate::icons;
            if b(ui, icons::PLUS, "Add bookmark for the current page", true) {
                let at = sel.map_or(items.len(), |i| i + 1);
                let depth = sel.map_or(0, |i| items[i].depth);
                items.insert(at, Bookmark { title: format!("Page {}", current + 1), page: Some(current), depth });
                self.bm_sel = Some(at);
                self.bm_rename = Some((at, format!("Page {}", current + 1)));
                changed = true;
            }
            if b(ui, icons::PENCIL_LINE, "Rename", sel.is_some()) {
                if let Some(i) = sel {
                    self.bm_rename = Some((i, items[i].title.clone()));
                }
            }
            if b(ui, icons::TRASH, "Delete (with its children)", sel.is_some()) {
                if let Some(i) = sel {
                    let d = items[i].depth;
                    let end = (i + 1..items.len()).find(|&j| items[j].depth <= d).unwrap_or(items.len());
                    items.drain(i..end);
                    self.bm_sel = None;
                    changed = true;
                }
            }
            if b(ui, icons::ARROW_UP, "Move up", sel.is_some_and(|i| i > 0)) {
                if let Some(i) = sel {
                    items.swap(i, i - 1);
                    self.bm_sel = Some(i - 1);
                    changed = true;
                }
            }
            if b(ui, icons::ARROW_DOWN, "Move down", sel.is_some_and(|i| i + 1 < items.len())) {
                if let Some(i) = sel {
                    items.swap(i, i + 1);
                    self.bm_sel = Some(i + 1);
                    changed = true;
                }
            }
            if b(ui, icons::CARET_RIGHT, "Make child of the bookmark above", sel.is_some_and(|i| i > 0 && items[i].depth <= items[i - 1].depth)) {
                if let Some(i) = sel {
                    items[i].depth += 1;
                    changed = true;
                }
            }
            if b(ui, icons::CARET_LEFT, "Move one level up", sel.is_some_and(|i| items[i].depth > 0)) {
                if let Some(i) = sel {
                    items[i].depth -= 1;
                    changed = true;
                }
            }
            if b(ui, icons::BOOKMARK, "Set to the current page", sel.is_some()) {
                if let Some(i) = sel {
                    items[i].page = Some(current);
                    changed = true;
                }
            }
        });
        ui.separator();
        if items.is_empty() {
            ui.weak("This document has no bookmarks. Use + to add one for the current page.");
        }
        let mut commit_rename = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (i, item) in items.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.add_space(item.depth as f32 * 12.0);
                    match &mut self.bm_rename {
                        Some((ri, text)) if *ri == i => {
                            let r = ui.add(egui::TextEdit::singleline(text).desired_width(ui.available_width()));
                            r.request_focus();
                            if r.lost_focus() {
                                commit_rename = Some((i, text.clone(), ui.input(|inp| inp.key_pressed(Key::Escape))));
                            }
                        }
                        _ => {
                            let r = ui.selectable_label(sel == Some(i), &item.title);
                            if r.clicked() {
                                self.bm_sel = Some(i);
                                if let Some(p) = item.page {
                                    self.actions.push(Action::GoPage(p));
                                }
                            }
                            if r.double_clicked() {
                                self.bm_rename = Some((i, item.title.clone()));
                            }
                        }
                    }
                });
            }
        });
        if let Some((i, text, cancelled)) = commit_rename {
            self.bm_rename = None;
            if !cancelled && !text.trim().is_empty() && items[i].title != text.trim() {
                items[i].title = text.trim().to_string();
                changed = true;
            }
        }
        if changed {
            self.actions.push(Action::X(Cmd::SetOutline(items)));
        }
    }

    /// Navigation pane › Attachments.
    pub(super) fn attachments_panel(&mut self, ui: &mut egui::Ui) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let list = t.doc.attachments();
        ui.horizontal(|ui| {
            if ui.button("Add…").clicked() {
                self.actions.push(Action::X(Cmd::AddAttachment));
            }
        });
        ui.separator();
        if list.is_empty() {
            ui.weak("No files are attached to this document.");
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (i, (name, size)) in list.iter().enumerate() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(name).strong());
                    ui.weak(format!("{:.1} KB", *size as f32 / 1024.0));
                    ui.horizontal(|ui| {
                        if ui.small_button("Open").clicked() {
                            self.actions.push(Action::X(Cmd::OpenAttachment(i)));
                        }
                        if ui.small_button("Save As…").clicked() {
                            self.actions.push(Action::X(Cmd::SaveAttachment(i)));
                        }
                        if ui.small_button("Delete").clicked() {
                            self.actions.push(Action::X(Cmd::DeleteAttachment(i)));
                        }
                    });
                });
            }
        });
    }

    /// Keys of full screen and presentation mode.
    pub(super) fn view_keys(&mut self, ctx: &egui::Context) {
        if !self.fullscreen || self.modal.is_some() {
            return;
        }
        let pressed = |k: Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        if pressed(Key::Escape) {
            self.actions.push(Action::X(Cmd::ExitFullScreen));
        }
        if self.presentation.is_some() {
            let next = pressed(Key::Space) || pressed(Key::ArrowDown) || pressed(Key::Enter) || ctx.input(|i| i.pointer.primary_clicked());
            let prev = pressed(Key::Backspace) || pressed(Key::ArrowUp);
            if let Some(t) = self.tabs.get(self.active) {
                if next {
                    self.actions.push(Action::GoPage(t.current + 1));
                }
                if prev {
                    self.actions.push(Action::GoPage(t.current.saturating_sub(1)));
                }
            }
        }
    }

    /// Ribbon "Stamp" menu choice.
    pub(super) fn choose_stamp(&mut self, i: usize) {
        self.stamp = (STAMPS[i].0.to_string(), STAMPS[i].1);
        self.tool = Tool::Stamp;
    }

    pub(super) fn open_smart_redact(&mut self) {
        let kinds = Sensitive::ALL.iter().map(|k| (*k, !matches!(k, Sensitive::Date | Sensitive::Url))).collect();
        self.open_dlg(Dlg::SmartRedact { kinds });
    }

    pub(super) fn open_dlg(&mut self, d: Dlg) {
        self.modal = Some(Modal::X(d));
    }

    /// Dialogs that need the document to fill them in first.
    pub(super) fn open_calc_order(&mut self) {
        let names = self.tabs.get(self.active).and_then(|t| t.doc.to_bytes().ok()).and_then(|b| formx::calc_order(&b).ok()).unwrap_or_default();
        self.open_dlg(Dlg::CalcOrder { names, sel: None });
    }

    pub(super) fn open_scripts(&mut self) {
        let list = self.tabs.get(self.active).and_then(|t| t.doc.to_bytes().ok()).and_then(|b| formx::doc_scripts(&b).ok()).unwrap_or_default();
        self.open_dlg(Dlg::Scripts { list, sel: 0, new_name: String::new() });
    }

    pub(super) fn open_role_map(&mut self) {
        let bytes = self.tabs.get(self.active).and_then(|t| t.doc.to_bytes().ok()).unwrap_or_default();
        match access::role_map(&bytes) {
            Ok(entries) => self.open_dlg(Dlg::RoleMap { entries }),
            Err(e) => self.error(e),
        }
    }

    pub(super) fn open_replace_pages(&mut self) {
        let Some(path) = rfd::FileDialog::new().set_title("Replace with pages from").add_filter("PDF", &["pdf"]).pick_file() else { return };
        let src_count = Doc::open(self.pdfium, &path, None).map(|d| d.page_count()).unwrap_or(0);
        if src_count == 0 {
            self.error(format!("Cannot read {}", path.display()));
            return;
        }
        let cur = self.tabs.get(self.active).map_or(1, |t| t.current + 1);
        self.open_dlg(Dlg::ReplacePages { path, src_count, src_from: 1, src_to: 1, at_from: cur, at_to: cur });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_ranges() {
        assert_eq!(parse_pages("1-3, 5", 6, 0).unwrap(), vec![0, 1, 2, 4]);
        assert_eq!(parse_pages("", 4, 1).unwrap(), vec![1, 3]);
        assert_eq!(parse_pages("2-", 5, 2).unwrap(), vec![2, 4]);
        assert!(parse_pages("7", 6, 0).is_err());
        assert!(parse_pages("a-b", 6, 0).is_err());
    }
}

/// State of the dialog preview (see `App::mark_preview`).
#[derive(Default)]
pub(super) struct MarkPreview {
    key: String,
    changed: f64,
    rendered: String,
    tex: Option<egui::TextureHandle>,
}
