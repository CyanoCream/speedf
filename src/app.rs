//! egui front-end: ribbon, document tabs, side panels, page canvas and tools.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, Key, KeyboardShortcut, Modifiers, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use pdfium_render::prelude::{PdfColor, Pdfium};

use crate::engine::{self, AnnotInfo, Doc, FieldKind, Markup, SearchHit};
use crate::ocr::OcrWord;
use crate::platform::{shortcut, TRAFFIC_LIGHTS_INSET};
use crate::{export, ocr, office, platform, print, security};

mod extra;
mod panes;
mod ribbon;

use extra::{Cmd, Dlg, FieldTool, Unit, ViewMode};

const GAP: f32 = 14.0;
const THUMB_W: f32 = 104.0;
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 8.0;
const RENDERS_PER_FRAME: usize = 2;
const KEEP_TEXTURES_AROUND: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tool {
    Hand,
    Select,
    Highlight,
    Underline,
    Strikeout,
    Squiggly,
    Note,
    TextBox,
    Rect,
    Pen,
    AddText,
    Image,
    Eraser,
    Redact,
    EditText,
    Sign,
    Whiteout,
    Stamp,
    Callout,
    ReplaceText,
    Link,
    Distance,
    Area,
    Crop,
    NewField(FieldTool),
    SelectFields,
    TableExtract,
    CreateTag,
    Attach,
    Certify,
}

impl Tool {
    fn hint(self) -> &'static str {
        match self {
            Tool::Hand => "Drag to scroll",
            Tool::Select => "Drag over text to copy it",
            Tool::Highlight | Tool::Underline | Tool::Strikeout | Tool::Squiggly => {
                "Drag over text to mark it up"
            }
            Tool::Note => "Click to place a sticky note",
            Tool::TextBox => "Drag to draw a text box comment",
            Tool::Rect => "Drag to draw a rectangle",
            Tool::Pen => "Draw freehand",
            Tool::AddText => "Click where the new text should start",
            Tool::Image => "Click where the image should be placed",
            Tool::Eraser => "Click a comment to delete it",
            Tool::Redact => "Drag over content to mark it for redaction",
            Tool::EditText => "Click existing text to edit or delete it",
            Tool::Sign => "Drag where the visible signature should go",
            Tool::Whiteout => "Drag over the content to white out (it is removed)",
            Tool::Stamp => "Click to place the stamp, or drag to size it",
            Tool::Callout => "Press on what to point at, drag to where the comment box goes",
            Tool::ReplaceText => "Drag over the text to replace",
            Tool::Link => "Drag the clickable area of the link",
            Tool::Distance => "Drag from one point to another to measure the distance",
            Tool::Area => "Drag a rectangle to measure its area",
            Tool::Crop => "Drag the area to keep",
            Tool::NewField(_) => "Drag where the form field goes",
            Tool::SelectFields => "Click a form field to edit its properties",
            Tool::TableExtract => "Drag around a table to extract it",
            Tool::CreateTag => "Drag around the text or image to tag",
            Tool::Attach => "Click where the attachment comment goes",
            Tool::Certify => "Drag where the certification signature goes",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
/// Ribbon tabs, in Nitro Pro's order.
enum Ribbon {
    File,
    Home,
    Convert,
    Review,
    PageLayout,
    Forms,
    Share,
    Erase,
    Protect,
    Accessibility,
    SmartTools,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Pages,
    Search,
    Bookmarks,
    Comments,
    Attachments,
}

enum Modal {
    Watermark { text: String, size: f32, opacity: f32, angle: f32 },
    PageNumbers { fmt: String, size: f32, top: bool },
    Extract { from: usize, to: usize },
    Split { every: usize },
    Password { path: PathBuf, pw: String },
    ConfirmClose { tab: usize },
    ConfirmRedact { marks: usize, remove_hidden: bool },
    ConfirmMetadata,
    Combine { files: Vec<PathBuf>, selected: Option<usize> },
    ConfirmWhiteout { page: usize, a: (f32, f32), b: (f32, f32), dont_ask: bool },
    EditText { page: usize, index: usize, text: String },
    Sign {
        page: usize,
        a: (f32, f32),
        b: (f32, f32),
        reason: String,
        location: String,
        timestamp: bool,
        tsa: String,
        /// macOS keychain identities to choose from (Windows uses its own picker).
        identities: Vec<String>,
        chosen: usize,
        /// Protect › Certify: DocMDP permission level (1-3).
        certify: Option<u8>,
    },
    NewId { name: String, email: String },
    Signatures(Vec<security::SigCheck>),
    Properties,
    About,
    X(Dlg),
}

/// Deferred UI intents, applied after drawing to keep borrows simple.
enum Action {
    Open,
    OpenPath(PathBuf, Option<String>),
    NewBlank,
    Save,
    SaveAs,
    CloseTab(usize),
    ForceCloseTab(usize),
    Undo,
    Redo,
    Zoom(f32),
    ZoomTo(f32),
    FitWidth,
    FitPage,
    GoPage(usize),
    Rotate { all: bool, cw: bool },
    DeletePage,
    InsertBlank,
    InsertFile,
    MovePage(i32),
    Extract(usize, usize),
    Split(usize),
    Combine,
    CombineFiles(Vec<PathBuf>),
    FromImages,
    ExportPng { all: bool },
    ExportText,
    Watermark(String, f32, f32, f32),
    PageNumbers(String, f32, bool),
    Flatten,
    Search,
    SearchStep(i32),
    DeleteAnnot(usize, usize),
    SelectText { page: usize, a: (f32, f32), b: (f32, f32) },
    MarkupText { page: usize, a: (f32, f32), b: (f32, f32), kind: Markup },
    Square { page: usize, a: (f32, f32), b: (f32, f32) },
    Ink { page: usize, pts: Vec<(f32, f32)> },
    Note { page: usize, at: (f32, f32), text: String },
    AddText { page: usize, at: (f32, f32), text: String, size: f32 },
    PlaceImage { page: usize, at: (f32, f32) },
    EraseAt { page: usize, at: (f32, f32) },
    MarkRedaction { page: usize, a: (f32, f32), b: (f32, f32) },
    MarkSearchHits,
    ClearRedactions,
    ApplyRedactions { remove_hidden: bool },
    /// quiet: clicked with the Hand tool, so a miss is not reported.
    FormClick { page: usize, at: (f32, f32), quiet: bool },
    /// Tab in a field: fill in the next text field.
    FormFocusNext { page: usize, annot: usize },
    SetFieldText { page: usize, annot: usize, value: String },
    EditTextAt { page: usize, at: (f32, f32) },
    SetObjectText { page: usize, index: usize, text: String },
    DeleteObject { page: usize, index: usize },
    Print,
    Ocr,
    OfficeToPdf,
    PdfToWord,
    Protect(security::Protection),
    RemoveHiddenInfo,
    Sign {
        page: usize,
        a: (f32, f32),
        b: (f32, f32),
        reason: String,
        location: String,
        tsa: Option<String>,
        identity: Option<String>,
        certify: Option<u8>,
    },
    NewId { name: String, email: String },
    SetFieldChoice { name: String, value: String },
    VerifySignatures,
    Whiteout { page: usize, a: (f32, f32), b: (f32, f32) },
    MarkPage,
    ExtractImages,
    ToggleComments,
    Exit,
    X(Cmd),
}

const DEFAULT_TSA: &str = "http://timestamp.digicert.com";

/// Result of work done on a background thread.
enum JobDone {
    Open(PathBuf, String),
    Info(String),
    Error(String),
    Ocr { tab: u64, pages: Vec<(usize, f32, Vec<OcrWord>)> },
    /// Files ready to combine (Office documents already converted to PDF).
    Combine(Vec<PathBuf>),
    /// A scanned page image to insert after the current page.
    #[cfg_attr(not(windows), allow(dead_code))]
    Scanned(PathBuf),
}

struct Job {
    label: String,
    rx: mpsc::Receiver<JobDone>,
}

static NEXT_TAB_ID: AtomicU64 = AtomicU64::new(1);

struct PageTex {
    rev: u64,
    scale: f32,
    tex: TextureHandle,
}

struct Drag {
    page: usize,
    start: (f32, f32),
    cur: (f32, f32),
}

#[derive(Default)]
struct Search {
    query: String,
    match_case: bool,
    whole_word: bool,
    /// Also look in comment text, as Nitro's "Include Comments".
    include_comments: bool,
    hits: Vec<SearchHit>,
    /// Display-space boxes per hit, computed once per search.
    boxes: Vec<Vec<(f32, f32, f32, f32)>>,
    /// The line of text around each hit, for the results list.
    snippets: Vec<String>,
    current: usize,
    rev: u64,
    focus: bool,
}

struct Tab {
    /// Stable identity, so background jobs can find their document again.
    id: u64,
    doc: Doc,
    zoom: f32,
    textures: HashMap<usize, PageTex>,
    thumbs: HashMap<usize, PageTex>,
    current: usize,
    scroll_to: Option<usize>,
    pending_offset: Option<Vec2>,
    last_offset: Vec2,
    viewport: Vec2,
    search: Search,
    drag: Option<Drag>,
    ink: Vec<(f32, f32)>,
    selection: Option<(usize, (f32, f32, f32, f32))>,
    comments: Vec<AnnotInfo>,
    comments_rev: u64,
    page_input: String,
    fit_on_open: bool,
    /// Presentation mode was entered: fit the page once the size is known.
    fit_on_present: bool,
    field_edit: Option<FieldEdit>,
    inline_edit: Option<InlineEdit>,
}

/// A note, text box or typed text being written on the page itself, as in Nitro.
struct InlineEdit {
    page: usize,
    kind: InlineKind,
    text: String,
    size: f32,
    /// 0 left, 1 centre, 2 right (text boxes).
    align: u8,
    focus: bool,
}

#[derive(Clone, Copy)]
enum InlineKind {
    Note { at: (f32, f32) },
    TextBox { a: (f32, f32), b: (f32, f32) },
    TypeText { at: (f32, f32) },
}

/// A form field being filled in on the page itself, as in Nitro.
struct FieldEdit {
    page: usize,
    annot: usize,
    name: String,
    /// Display-space box of the widget.
    rect: (f32, f32, f32, f32),
    kind: FieldEditKind,
    /// Give the editor keyboard focus on the next frame.
    focus: bool,
}

enum FieldEditKind {
    Text { value: String, original: String, multiline: bool },
    Choice { value: String, options: Vec<String> },
}

impl Tab {
    fn new(doc: Doc) -> Self {
        Self {
            id: NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed),
            doc,
            zoom: 1.0,
            textures: HashMap::new(),
            thumbs: HashMap::new(),
            current: 0,
            scroll_to: None,
            pending_offset: None,
            last_offset: Vec2::ZERO,
            viewport: Vec2::new(800.0, 600.0),
            search: Search::default(),
            drag: None,
            ink: Vec::new(),
            selection: None,
            comments: Vec::new(),
            comments_rev: u64::MAX,
            page_input: "1".into(),
            fit_on_open: false,
            fit_on_present: false,
            field_edit: None,
            inline_edit: None,
        }
    }

    fn label(&self) -> String {
        if self.doc.dirty {
            format!("{} •", self.doc.title)
        } else {
            self.doc.title.clone()
        }
    }

    fn max_width(&self) -> f32 {
        self.doc.sizes.iter().map(|s| s.0).fold(1.0, f32::max)
    }

    /// Position of every page in content space for the view mode: x is the
    /// left edge relative to the content's centre line, y the top (NaN for
    /// pages not shown in a paged mode). Also the total height and the
    /// widest row.
    fn layout(&self, mode: ViewMode) -> (Vec<Pos2>, f32, f32) {
        let n = self.doc.page_count();
        let size = |i: usize| (self.doc.sizes[i].0 * self.zoom, self.doc.sizes[i].1 * self.zoom);
        let mut pos = vec![Pos2::new(0.0, f32::NAN); n];
        let (mut y, mut row_w) = (GAP, 0.0f32);
        let per_row = if mode.facing() { 2 } else { 1 };
        let rows: Vec<Vec<usize>> = (0..n).collect::<Vec<_>>().chunks(per_row).map(<[usize]>::to_vec).collect();
        for (r, row) in rows.iter().enumerate() {
            if mode.paged() && r != self.current / per_row {
                continue;
            }
            let w: f32 = row.iter().map(|&i| size(i).0).sum::<f32>() + GAP * (row.len() as f32 - 1.0);
            let h = row.iter().map(|&i| size(i).1).fold(0.0, f32::max);
            let mut x = -w / 2.0;
            for &i in row {
                pos[i] = Pos2::new(x, y);
                x += size(i).0 + GAP;
            }
            row_w = row_w.max(w);
            y += h + GAP;
        }
        (pos, y, row_w)
    }

    fn set_zoom(&mut self, z: f32) {
        let z = z.clamp(MIN_ZOOM, MAX_ZOOM);
        if (z - self.zoom).abs() < f32::EPSILON {
            return;
        }
        let ratio = z / self.zoom;
        self.zoom = z;
        self.pending_offset = Some(self.last_offset * ratio);
    }

    fn fit_width(&mut self, facing: bool) {
        let w = if facing { self.max_width() * 2.0 + GAP } else { self.max_width() };
        let z = (self.viewport.x - 2.0 * GAP - 16.0) / w;
        self.set_zoom(z);
        self.scroll_to = Some(self.current);
    }

    fn fit_page(&mut self, facing: bool) {
        if let Some(&(w, h)) = self.doc.sizes.get(self.current) {
            let w = if facing { w * 2.0 + GAP } else { w };
            let zw = (self.viewport.x - 2.0 * GAP - 16.0) / w;
            let zh = (self.viewport.y - 2.0 * GAP) / h;
            self.set_zoom(zw.min(zh));
            self.scroll_to = Some(self.current);
        }
    }

    fn refresh_comments(&mut self) {
        if self.comments_rev != self.doc.revision {
            self.comments = self.doc.annotations();
            self.comments_rev = self.doc.revision;
        }
    }

    fn refresh_search_boxes(&mut self) {
        if self.search.rev == self.doc.revision {
            return;
        }
        self.search.rev = self.doc.revision;
        if !self.search.hits.is_empty() {
            match self
                .doc
                .search(&self.search.query, self.search.match_case, self.search.whole_word)
            {
                Ok(mut h) => {
                    if self.search.include_comments {
                        h.extend(self.doc.search_comments(&self.search.query, self.search.match_case));
                        h.sort_by_key(|x| x.page);
                    }
                    self.search.hits = h
                }
                Err(_) => self.search.hits.clear(),
            }
        }
        self.search.boxes = self
            .search
            .hits
            .iter()
            .map(|h| {
                h.rects
                    .iter()
                    .filter_map(|r| self.doc.pdf_rect_to_display(h.page, r).ok())
                    .collect()
            })
            .collect();
        self.search.snippets = self
            .search
            .hits
            .iter()
            .map(|h| {
                if let Some(c) = &h.comment {
                    let c: String = c.split_whitespace().collect::<Vec<_>>().join(" ");
                    return format!("Comment: {}", c.chars().take(56).collect::<String>());
                }
                let Some(r) = h.rects.first() else { return String::new() };
                let w = self.doc.sizes.get(h.page).map_or(2000.0, |s| s.0.max(s.1) * 2.0);
                let line = pdfium_render::prelude::PdfRect::new_from_values(r.bottom().value + 1.0, -w, r.top().value - 1.0, w);
                let text = self.doc.text_in_rect(h.page, line).unwrap_or_default();
                let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if text.chars().count() > 60 { format!("{}…", text.chars().take(60).collect::<String>()) } else { text }
            })
            .collect();
        self.search.current = self.search.current.min(self.search.hits.len().saturating_sub(1));
    }
}

struct Status {
    text: String,
    error: bool,
    at: Instant,
}

pub struct App {
    pdfium: &'static Pdfium,
    tabs: Vec<Tab>,
    active: usize,
    tool: Tool,
    ribbon: Ribbon,
    side: Side,
    show_side: bool,
    color: Color32,
    stroke_width: f32,
    modal: Option<Modal>,
    status: Option<Status>,
    actions: Vec<Action>,
    jobs: Vec<Job>,
    /// File › Recent, most recent first.
    recent: Vec<PathBuf>,
    /// The whiteout warning was dismissed with "Do not show again".
    whiteout_confirmed: bool,
    /// Forms › Highlight Fields: tint fillable fields (on by default, as in Nitro).
    highlight_fields: bool,
    view_mode: ViewMode,
    fullscreen: bool,
    mark_preview: Option<extra::MarkPreview>,
    /// Tag last chosen in Create Tag.
    last_tag: String,
    /// Presentation mode, with the view mode to restore.
    presentation: Option<ViewMode>,
    speaker: crate::access::Speaker,
    /// Review › Stamp: label and colour of the stamp tool.
    stamp: (String, [f32; 3]),
    /// Review › Measure unit.
    unit: Unit,
    /// Protect › Certify: allowed changes (DocMDP P).
    certify_level: u8,
    /// The next OCR run makes the pages editable.
    ocr_editable: bool,
    bm_sel: Option<usize>,
    bm_rename: Option<(usize, String)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, pdfium: &'static Pdfium, files: Vec<PathBuf>) -> Self {
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        crate::icons::install(&cc.egui_ctx);
        cc.egui_ctx.all_styles_mut(|s| {
            // Nitro's orange instead of egui's blue for selections and toggles.
            s.visuals.selection.bg_fill = ribbon::ACCENT;
            s.visuals.selection.stroke.color = Color32::WHITE;
            s.visuals.hyperlink_color = ribbon::ACCENT;
        });
        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.spacing.button_padding = Vec2::new(8.0, 4.0);
        cc.egui_ctx.set_global_style(style);

        let mut app = Self {
            pdfium,
            tabs: Vec::new(),
            active: 0,
            tool: Tool::Hand,
            ribbon: Ribbon::Home,
            side: Side::Pages,
            show_side: false,
            color: Color32::from_rgb(255, 214, 0),
            stroke_width: 2.0,
            modal: None,
            status: None,
            actions: Vec::new(),
            jobs: Vec::new(),
            recent: platform::load_recent(),
            whiteout_confirmed: false,
            highlight_fields: true,
            view_mode: ViewMode::Continuous,
            fullscreen: false,
            mark_preview: None,
            last_tag: "P".into(),
            presentation: None,
            speaker: Default::default(),
            stamp: (extra::STAMPS[0].0.to_string(), extra::STAMPS[0].1),
            unit: Unit::Cm,
            certify_level: 2,
            ocr_editable: false,
            bm_sel: None,
            bm_rename: None,
        };
        for f in files {
            app.actions.push(Action::OpenPath(f, None));
        }
        app
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.status = Some(Status { text: msg.into(), error: false, at: Instant::now() });
    }

    fn error(&mut self, msg: impl Into<String>) {
        self.status = Some(Status { text: msg.into(), error: true, at: Instant::now() });
    }

    /// Runs `work` on a background thread; its result is handled in `poll_jobs`.
    fn spawn(&mut self, label: impl Into<String>, work: impl FnOnce() -> JobDone + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        self.jobs.push(Job { label: label.into(), rx });
    }

    fn poll_jobs(&mut self, ctx: &egui::Context) {
        let mut done = Vec::new();
        self.jobs.retain(|j| match j.rx.try_recv() {
            Ok(r) => {
                done.push(r);
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => {
                done.push(JobDone::Error(format!("{} stopped unexpectedly", j.label)));
                false
            }
        });
        for r in done {
            match r {
                JobDone::Open(path, msg) => {
                    self.actions.push(Action::OpenPath(path, None));
                    self.info(msg);
                }
                JobDone::Info(msg) => self.info(msg),
                JobDone::Error(msg) => self.error(msg),
                JobDone::Scanned(path) => self.actions.push(Action::X(Cmd::InsertImageFile(path))),
                JobDone::Combine(files) => match combine_mixed(self.pdfium, &files) {
                    Ok(doc) => {
                        self.tabs.push(Tab::new(doc));
                        self.active = self.tabs.len() - 1;
                        self.info(format!("Combined {} files", files.len()));
                    }
                    Err(e) => self.error(e),
                },
                JobDone::Ocr { tab, pages } => {
                    let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { continue };
                    let n_pages = pages.len();
                    let done: Vec<usize> = pages.iter().map(|p| p.0).collect();
                    match t.doc.add_ocr_text(&pages) {
                        Ok(n) if self.ocr_editable => match t.doc.make_ocr_editable(&done) {
                            Ok(()) => self.info(format!("OCR: {n} words recognised on {n_pages} pages; the text is now editable")),
                            Err(e) => self.error(format!("OCR: {e}")),
                        },
                        Ok(n) => self.info(format!("OCR: {n} words recognised on {n_pages} pages; the text is now searchable")),
                        Err(e) => self.error(format!("OCR: {e}")),
                    }
                    self.ocr_editable = false;
                }
            }
        }
        if !self.jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    /// Adds a file to File › Recent.
    fn remember(&mut self, path: &Path) {
        let p = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.recent.retain(|r| r != &p);
        self.recent.insert(0, p);
        self.recent.truncate(12);
        platform::save_recent(&self.recent);
    }

    fn tab(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    fn pdf_color(&self, alpha: u8) -> PdfColor {
        PdfColor::new(self.color.r(), self.color.g(), self.color.b(), alpha)
    }

    // ================================================================ actions

    fn apply_actions(&mut self, ctx: &egui::Context) {
        let actions = std::mem::take(&mut self.actions);
        for a in actions {
            if let Err(e) = self.apply(a, ctx) {
                self.error(e);
            }
        }
    }

    fn apply(&mut self, action: Action, ctx: &egui::Context) -> Result<(), String> {
        let s = |e: pdfium_render::prelude::PdfiumError| e.to_string();
        match action {
            Action::Open => {
                if let Some(files) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_files() {
                    for f in files {
                        self.actions.push(Action::OpenPath(f, None));
                    }
                }
            }
            Action::OpenPath(path, pw) => {
                if let Some(i) = self.tabs.iter().position(|t| t.doc.path.as_deref() == Some(&path)) {
                    self.active = i;
                    return Ok(());
                }
                match Doc::open(self.pdfium, &path, pw.as_deref()) {
                    Ok(doc) => {
                        self.tabs.push(Tab::new(doc));
                        self.active = self.tabs.len() - 1;
                        self.remember(&path);
                        if self.tabs.last().is_some_and(|t| !t.doc.fields().is_empty()) {
                            self.info("This document contains fillable form fields. Click a field to fill it in.");
                        } else {
                            self.info(format!("Opened {}", path.display()));
                        }
                    }
                    Err(e) if format!("{e:?}").contains("Password") => {
                        self.modal = Some(Modal::Password { path, pw: String::new() });
                    }
                    Err(e) => return Err(format!("Cannot open {}: {e}", path.display())),
                }
            }
            Action::NewBlank => {
                let doc = engine::new_blank(self.pdfium).map_err(s)?;
                self.tabs.push(Tab::new(doc));
                self.active = self.tabs.len() - 1;
            }
            Action::Save => {
                let Some(tab) = self.tab() else { return Ok(()) };
                match tab.doc.path.clone() {
                    // After redaction, save to a new file as Nitro does.
                    Some(_) if tab.doc.redacted => self.actions.push(Action::SaveAs),
                    Some(p) => {
                        tab.doc.save_as(&p).map_err(s)?;
                        self.info(format!("Saved {}", p.display()));
                    }
                    None => self.actions.push(Action::SaveAs),
                }
            }
            Action::SaveAs => {
                let Some(tab) = self.tab() else { return Ok(()) };
                if let Some(p) = doc_dialog(&tab.doc)
                    .add_filter("PDF", &["pdf"])
                    .set_file_name(if tab.doc.redacted { format!("{}_redacted.pdf", file_stem(&tab.doc.title)) } else { tab.doc.title.clone() })
                    .save_file()
                {
                    tab.doc.save_as(&p).map_err(s)?;
                    self.remember(&p);
                    self.info(format!("Saved {}", p.display()));
                }
            }
            Action::CloseTab(i) => {
                if self.tabs.get(i).is_some_and(|t| t.doc.dirty) {
                    self.modal = Some(Modal::ConfirmClose { tab: i });
                } else {
                    self.actions.push(Action::ForceCloseTab(i));
                }
            }
            Action::ForceCloseTab(i) => {
                if i < self.tabs.len() {
                    self.tabs.remove(i);
                    if self.active >= self.tabs.len() {
                        self.active = self.tabs.len().saturating_sub(1);
                    }
                }
            }
            Action::Undo => {
                if let Some(t) = self.tab() {
                    t.doc.undo().map_err(s)?;
                }
            }
            Action::Redo => {
                if let Some(t) = self.tab() {
                    t.doc.redo().map_err(s)?;
                }
            }
            Action::Zoom(f) => {
                if let Some(t) = self.tab() {
                    let z = t.zoom * f;
                    t.set_zoom(z);
                }
            }
            Action::ZoomTo(z) => {
                if let Some(t) = self.tab() {
                    t.set_zoom(z);
                    t.scroll_to = Some(t.current);
                }
            }
            Action::FitWidth => {
                let facing = self.view_mode.facing();
                if let Some(t) = self.tab() {
                    t.fit_width(facing);
                }
            }
            Action::FitPage => {
                let facing = self.view_mode.facing();
                if let Some(t) = self.tab() {
                    t.fit_page(facing);
                }
            }
            Action::GoPage(p) => {
                if let Some(t) = self.tab() {
                    let p = p.min(t.doc.page_count().saturating_sub(1));
                    t.current = p;
                    t.scroll_to = Some(p);
                }
            }
            Action::Rotate { all, cw } => {
                if let Some(t) = self.tab() {
                    let pages: Vec<usize> = if all { (0..t.doc.page_count()).collect() } else { vec![t.current] };
                    t.doc.rotate_pages(&pages, cw).map_err(s)?;
                }
            }
            Action::DeletePage => {
                if let Some(t) = self.tab() {
                    let cur = t.current;
                    t.doc.delete_pages(vec![cur]).map_err(|_| "A document must keep at least one page".to_string())?;
                    t.current = cur.min(t.doc.page_count() - 1);
                }
            }
            Action::InsertBlank => {
                if let Some(t) = self.tab() {
                    let at = t.current + 1;
                    t.doc.insert_blank(at).map_err(s)?;
                    t.current = at;
                    t.scroll_to = Some(at);
                }
            }
            Action::InsertFile => {
                let Some(file) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_file() else {
                    return Ok(());
                };
                if let Some(t) = self.tab() {
                    let at = t.current + 1;
                    t.doc.insert_file(&file, at).map_err(s)?;
                    t.scroll_to = Some(at);
                }
            }
            Action::MovePage(d) => {
                if let Some(t) = self.tab() {
                    let to = t.current as i64 + d as i64;
                    if to >= 0 && (to as usize) < t.doc.page_count() {
                        t.doc.move_page(t.current, to as usize).map_err(s)?;
                        t.current = to as usize;
                        t.scroll_to = Some(t.current);
                    }
                }
            }
            Action::Extract(from, to) => {
                let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                if let Some(out) = doc_dialog(&t.doc)
                    .add_filter("PDF", &["pdf"])
                    .set_file_name(format!("pages_{}-{}.pdf", from + 1, to + 1))
                    .save_file()
                {
                    t.doc.extract(from, to, &out).map_err(s)?;
                    self.info(format!("Extracted pages {}-{} to {}", from + 1, to + 1, out.display()));
                }
            }
            Action::Split(every) => {
                let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    let files = t.doc.split(every.max(1), &dir).map_err(s)?;
                    self.info(format!("Wrote {} files to {}", files.len(), dir.display()));
                }
            }
            Action::Combine => {
                // Nitro's Combine Files dialog: an ordered list to build up first.
                let files = self.tabs.get(self.active).and_then(|t| t.doc.path.clone()).into_iter().collect();
                self.modal = Some(Modal::Combine { files, selected: None });
            }
            Action::CombineFiles(files) => {
                let office: Vec<&PathBuf> = files.iter().filter(|f| has_ext(f, office::OFFICE_EXTS)).collect();
                if office.is_empty() {
                    let doc = combine_mixed(self.pdfium, &files)?;
                    self.tabs.push(Tab::new(doc));
                    self.active = self.tabs.len() - 1;
                    self.info(format!("Combined {} files", files.len()));
                } else {
                    let n = office.len();
                    self.spawn(format!("Converting {n} Office files to combine"), move || {
                        let dir = std::env::temp_dir().join(format!("speedf_combine_{}", std::process::id()));
                        let _ = std::fs::create_dir_all(&dir);
                        let mut ready = Vec::with_capacity(files.len());
                        for (i, f) in files.into_iter().enumerate() {
                            if has_ext(&f, office::OFFICE_EXTS) {
                                let out = dir.join(format!("{i}_{}.pdf", file_stem(&f.to_string_lossy())));
                                if let Err(e) = office::to_pdf(&f, &out) {
                                    return JobDone::Error(format!("{}: {e}", f.display()));
                                }
                                ready.push(out);
                            } else {
                                ready.push(f);
                            }
                        }
                        JobDone::Combine(ready)
                    });
                }
            }
            Action::FromImages => {
                if let Some(files) = rfd::FileDialog::new()
                    .add_filter("Images", &["png", "jpg", "jpeg"])
                    .pick_files()
                {
                    let doc = engine::from_images(self.pdfium, &files)?;
                    self.tabs.push(Tab::new(doc));
                    self.active = self.tabs.len() - 1;
                }
            }
            Action::ExportPng { all } => {
                let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                if all {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        let stem = file_stem(&t.doc.title);
                        for i in 0..t.doc.page_count() {
                            t.doc.export_png(i, 2.0, &dir.join(format!("{stem}_{:03}.png", i + 1)))?;
                        }
                        self.info(format!("Exported {} images", t.doc.page_count()));
                    }
                } else if let Some(out) = doc_dialog(&t.doc)
                    .add_filter("PNG", &["png"])
                    .set_file_name(format!("{}_{}.png", file_stem(&t.doc.title), t.current + 1))
                    .save_file()
                {
                    t.doc.export_png(t.current, 2.0, &out)?;
                    self.info(format!("Exported {}", out.display()));
                }
            }
            Action::ExportText => {
                let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                if let Some(out) = doc_dialog(&t.doc)
                    .add_filter("Text", &["txt"])
                    .set_file_name(format!("{}.txt", file_stem(&t.doc.title)))
                    .save_file()
                {
                    let text = t.doc.all_text().map_err(s)?;
                    std::fs::write(&out, text).map_err(|e| e.to_string())?;
                    self.info(format!("Exported text to {}", out.display()));
                }
            }
            Action::Watermark(text, size, opacity, angle) => {
                let c = self.pdf_color((opacity * 255.0) as u8);
                if let Some(t) = self.tab() {
                    t.doc.watermark(&text, size, c, angle).map_err(s)?;
                }
            }
            Action::PageNumbers(fmt, size, top) => {
                if let Some(t) = self.tab() {
                    t.doc.page_numbers(&fmt, size, top).map_err(s)?;
                }
            }
            Action::Flatten => {
                if let Some(t) = self.tab() {
                    t.doc.flatten().map_err(s)?;
                    self.info("Flattened annotations and form fields into page content");
                }
            }
            Action::Search => {
                if let Some(t) = self.tab() {
                    let mut hits = t
                        .doc
                        .search(&t.search.query, t.search.match_case, t.search.whole_word)
                        .map_err(s)?;
                    if t.search.include_comments {
                        hits.extend(t.doc.search_comments(&t.search.query, t.search.match_case));
                        hits.sort_by_key(|h| h.page);
                    }
                    t.search.hits = hits;
                    t.search.current = 0;
                    t.search.rev = u64::MAX;
                    t.refresh_search_boxes();
                    let n = t.search.hits.len();
                    if let Some(h) = t.search.hits.first() {
                        t.scroll_to = Some(h.page);
                    }
                    self.info(format!("{n} matches"));
                }
            }
            Action::SearchStep(d) => {
                if let Some(t) = self.tab() {
                    let n = t.search.hits.len();
                    if n > 0 {
                        t.search.current = (t.search.current as i64 + d as i64).rem_euclid(n as i64) as usize;
                        t.scroll_to = Some(t.search.hits[t.search.current].page);
                    }
                }
            }
            Action::DeleteAnnot(page, idx) => {
                if let Some(t) = self.tab() {
                    t.doc.delete_annotation(page, idx).map_err(s)?;
                }
            }
            Action::SelectText { page, a, b } => {
                if let Some(t) = self.tab() {
                    let rect = t.doc.display_box_to_pdf(page, a, b).map_err(s)?;
                    let text = t.doc.text_in_rect(page, rect).map_err(s)?;
                    t.selection = Some((page, norm_box(a, b)));
                    let n = text.chars().count();
                    if n > 0 {
                        ctx.copy_text(text);
                        self.info(format!("Copied {n} characters to clipboard"));
                    } else {
                        self.info("No text in selection");
                    }
                }
            }
            Action::MarkupText { page, a, b, kind } => {
                let c = self.pdf_color(255);
                if let Some(t) = self.tab() {
                    let rect = t.doc.display_box_to_pdf(page, a, b).map_err(s)?;
                    if !t.doc.add_markup(page, rect, kind, c).map_err(s)? {
                        self.info("No text under selection");
                    }
                }
            }
            Action::Square { page, a, b } => {
                let c = self.pdf_color(255);
                if let Some(t) = self.tab() {
                    let rect = t.doc.display_box_to_pdf(page, a, b).map_err(s)?;
                    t.doc.add_square(page, rect, c).map_err(s)?;
                }
            }
            Action::Ink { page, pts } => {
                let c = self.pdf_color(255);
                let w = self.stroke_width;
                if let Some(t) = self.tab() {
                    let pdf: Vec<(f32, f32)> = pts
                        .iter()
                        .filter_map(|&(x, y)| t.doc.display_to_pdf(page, x, y).ok())
                        .collect();
                    t.doc.add_ink(page, &pdf, c, w).map_err(s)?;
                }
            }
            Action::Note { page, at, text } => {
                let c = self.pdf_color(255);
                if let Some(t) = self.tab() {
                    let (x, y) = t.doc.display_to_pdf(page, at.0, at.1).map_err(s)?;
                    t.doc.add_note(page, x, y, &text, c).map_err(s)?;
                }
            }
            Action::AddText { page, at, text, size } => {
                let c = self.pdf_color(255);
                if let Some(t) = self.tab() {
                    let (x, y) = t.doc.display_to_pdf(page, at.0, at.1).map_err(s)?;
                    t.doc.add_text(page, x, y, &text, size, c).map_err(s)?;
                }
            }
            Action::PlaceImage { page, at } => {
                let Some(file) = rfd::FileDialog::new()
                    .add_filter("Images", &["png", "jpg", "jpeg"])
                    .pick_file()
                else {
                    return Ok(());
                };
                let img = image::open(&file).map_err(|e| e.to_string())?;
                if let Some(t) = self.tab() {
                    let (x, y) = t.doc.display_to_pdf(page, at.0, at.1).map_err(s)?;
                    let w = (img.width() as f32 * 0.75).min(t.doc.sizes[page].0 * 0.6);
                    t.doc.add_image(page, x, y, &img, w).map_err(s)?;
                }
            }
            Action::EraseAt { page, at } => {
                if let Some(t) = self.tab() {
                    let (x, y) = t.doc.display_to_pdf(page, at.0, at.1).map_err(s)?;
                    match t.doc.annotation_at(page, x, y) {
                        Some(i) => t.doc.delete_annotation(page, i).map_err(s)?,
                        None => self.info("No comment here"),
                    }
                }
            }
            Action::MarkRedaction { page, a, b } => {
                if let Some(t) = self.tab() {
                    let rect = t.doc.display_box_to_pdf(page, a, b).map_err(s)?;
                    t.doc.mark_redaction(page, rect);
                }
            }
            Action::MarkSearchHits => {
                if let Some(t) = self.tab() {
                    let hits = std::mem::take(&mut t.search.hits);
                    let n = t.doc.mark_search_hits(&hits);
                    t.search.hits = hits;
                    if n == 0 {
                        self.info(format!("No search results to mark — search first ({})", shortcut("F")));
                    } else {
                        self.info(format!("Marked {n} areas for redaction"));
                    }
                }
            }
            Action::ClearRedactions => {
                if let Some(t) = self.tab() {
                    t.doc.redact_marks.clear();
                }
            }
            Action::ApplyRedactions { remove_hidden } => {
                if let Some(t) = self.tab() {
                    let r = t.doc.apply_redactions(PdfColor::BLACK, remove_hidden).map_err(s)?;
                    t.search.hits.clear();
                    t.search.rev = u64::MAX;
                    let mut msg = format!(
                        "Redacted {} characters, {} objects, {} images, {} comments",
                        r.chars, r.objects, r.images, r.annots
                    );
                    if r.rasterized_forms > 0 {
                        msg += &format!(", {} embedded forms flattened to images", r.rasterized_forms);
                    }
                    if r.skipped_forms > 0 {
                        msg += &format!(" — {} embedded forms on rotated pages were left untouched", r.skipped_forms);
                    }
                    self.info(msg);
                }
            }
            Action::FormClick { page, at, quiet } => {
                let Some(t) = self.tab() else { return Ok(()) };
                // Top-most widget under the point.
                let hit = t.doc.page_fields(page).into_iter().rev().find(|(_, b)| at.0 >= b.0 && at.0 <= b.2 && at.1 >= b.1 && at.1 <= b.3);
                match hit {
                    Some((f, rect)) => match f.kind {
                        FieldKind::Text { value, multiline } => {
                            let kind = FieldEditKind::Text { original: value.clone(), value, multiline };
                            t.field_edit = Some(FieldEdit { page, annot: f.annot, name: f.name, rect, kind, focus: true });
                        }
                        FieldKind::Checkbox { checked } | FieldKind::Radio { checked } => {
                            t.doc.set_field_checked(page, f.annot, !checked).map_err(s)?;
                        }
                        FieldKind::Choice { value, options } => {
                            let kind = FieldEditKind::Choice { value: value.unwrap_or_default(), options };
                            t.field_edit = Some(FieldEdit { page, annot: f.annot, name: f.name, rect, kind, focus: true });
                        }
                        FieldKind::Other { kind, .. } if !quiet => self.info(format!("{kind} \"{}\" cannot be filled in", f.name)),
                        FieldKind::Other { .. } => {}
                    },
                    None if !quiet => self.info("No form field here"),
                    None => {}
                }
            }
            Action::FormFocusNext { page, annot } => {
                let Some(t) = self.tab() else { return Ok(()) };
                let next = (page..t.doc.page_count()).find_map(|p| {
                    t.doc
                        .page_fields(p)
                        .into_iter()
                        .find(|(f, _)| (p > page || f.annot > annot) && matches!(f.kind, FieldKind::Text { .. }))
                        .map(|x| (p, x))
                });
                if let Some((p, (f, rect))) = next {
                    if let FieldKind::Text { value, multiline } = f.kind {
                        let kind = FieldEditKind::Text { original: value.clone(), value, multiline };
                        t.field_edit = Some(FieldEdit { page: p, annot: f.annot, name: f.name, rect, kind, focus: true });
                        if p != page {
                            t.scroll_to = Some(p);
                        }
                    }
                }
            }
            Action::SetFieldText { page, annot, value } => {
                if let Some(t) = self.tab() {
                    t.doc.set_field_text(page, annot, &value).map_err(s)?;
                }
            }
            Action::EditTextAt { page, at } => {
                let Some(t) = self.tab() else { return Ok(()) };
                let (x, y) = t.doc.display_to_pdf(page, at.0, at.1).map_err(s)?;
                match t.doc.text_object_at(page, x, y) {
                    Some(o) => self.modal = Some(Modal::EditText { page, index: o.index, text: o.text }),
                    None => self.info("No text object here"),
                }
            }
            Action::SetObjectText { page, index, text } => {
                if let Some(t) = self.tab() {
                    if t.doc.set_object_text(page, index, &text).map_err(s)? {
                        self.info("The original font lacks some of these characters; switched this text to Arial");
                    }
                }
            }
            Action::SetFieldChoice { name, value } => {
                if let Some(t) = self.tab() {
                    t.doc.set_field_choice(&name, &value).map_err(s)?;
                }
            }
            Action::Whiteout { page, a, b } => {
                if let Some(t) = self.tab() {
                    let rect = t.doc.display_box_to_pdf(page, a, b).map_err(s)?;
                    let r = t.doc.add_whiteout(page, rect).map_err(s)?;
                    self.info(format!("Whiteout removed {} characters and {} objects", r.chars, r.objects));
                }
            }
            Action::MarkPage => {
                if let Some(t) = self.tab() {
                    let p = t.current;
                    let (w, h) = t.doc.sizes[p];
                    let rect = t.doc.display_box_to_pdf(p, (0.0, 0.0), (w, h)).map_err(s)?;
                    t.doc.mark_redaction(p, rect);
                    self.info(format!("Page {} marked for redaction", p + 1));
                }
            }
            Action::ExtractImages => {
                let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                if let Some(dir) = rfd::FileDialog::new().set_title("Folder for the extracted images").pick_folder() {
                    let n = t.doc.extract_images(&dir)?;
                    self.info(format!("Saved {n} images to {}", dir.display()));
                }
            }
            Action::ToggleComments => {
                if let Some(t) = self.tab() {
                    let show = !t.doc.show_annotations;
                    t.doc.set_show_annotations(show);
                }
            }
            Action::Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Action::VerifySignatures => {
                #[cfg(any(windows, target_os = "macos"))]
                {
                    let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                    let checks = security::verify(&t.doc.signing_bytes().map_err(s)?)?;
                    if checks.is_empty() {
                        self.info("This document has no digital signatures");
                    } else {
                        self.modal = Some(Modal::Signatures(checks));
                    }
                }
            }
            Action::DeleteObject { page, index } => {
                if let Some(t) = self.tab() {
                    t.doc.delete_object(page, index).map_err(s)?;
                }
            }
            Action::Print => {
                let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                if let Some(n) = print::print(&t.doc)? {
                    self.info(format!("Sent {n} pages to the printer"));
                }
            }
            Action::Ocr => {
                let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                let pages = t.doc.pages_needing_ocr();
                if pages.is_empty() {
                    self.info("Every page already has text; nothing to OCR");
                    return Ok(());
                }
                let mut bitmaps = Vec::with_capacity(pages.len());
                for p in pages {
                    let main = t.doc.render_for_ocr(p, None).map_err(s)?;
                    let second = t.doc.render_for_ocr(p, Some(engine::OCR_SECOND_DPI)).map_err(s)?;
                    bitmaps.push((p, main, second));
                }
                let tab = t.id;
                let n = bitmaps.len();
                self.spawn(format!("OCR of {n} pages"), move || {
                    let mut out = Vec::new();
                    for (page, (w, h, rgba, scale), (w2, h2, rgba2, scale2)) in bitmaps {
                        let words = match (ocr::recognize(w, h, rgba), ocr::recognize(w2, h2, rgba2)) {
                            (Ok(a), Ok(b)) => ocr::merge_passes(a, scale, b, scale2),
                            (Ok(a), Err(_)) => a,
                            (Err(e), _) => return JobDone::Error(e),
                        };
                        out.push((page, scale, words));
                    }
                    JobDone::Ocr { tab, pages: out }
                });
            }
            Action::OfficeToPdf => {
                let Some(input) = rfd::FileDialog::new()
                    .add_filter("Office documents", office::OFFICE_EXTS)
                    .pick_file()
                else {
                    return Ok(());
                };
                let Some(output) = rfd::FileDialog::new().set_directory(input.parent().unwrap_or(Path::new(".")))
                    .add_filter("PDF", &["pdf"])
                    .set_file_name(format!("{}.pdf", file_stem(&input.to_string_lossy())))
                    .save_file()
                else {
                    return Ok(());
                };
                self.spawn("Converting to PDF with Microsoft Office", move || match office::to_pdf(&input, &output) {
                    Ok(()) => JobDone::Open(output.clone(), format!("Created {}", output.display())),
                    Err(e) => JobDone::Error(e),
                });
            }
            Action::PdfToWord => {
                let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                let Some(output) = doc_dialog(&t.doc)
                    .add_filter("Word document", &["docx"])
                    .set_file_name(format!("{}.docx", file_stem(&t.doc.title)))
                    .save_file()
                else {
                    return Ok(());
                };
                // Word converts what is on disk, so hand it the current state.
                // Unique name: Word refuses names it once failed on until asked interactively.
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
                let tmp = std::env::temp_dir().join(format!("speedf_to_word_{}_{stamp}.pdf", t.id));
                std::fs::write(&tmp, t.doc.to_bytes().map_err(s)?).map_err(|e| e.to_string())?;
                // Without Microsoft Word, Speedf's own converter writes the .docx.
                let native = export::to_docx(&(0..t.doc.page_count()).map(|p| export::PageText { width: t.doc.sizes[p].0, height: t.doc.sizes[p].1, lines: t.doc.page_lines(p) }).collect::<Vec<_>>());
                self.spawn("Converting to Word", move || {
                    let r = office::pdf_to_word(&tmp, &output);
                    let _ = std::fs::remove_file(&tmp);
                    match (r, native) {
                        (Ok(()), _) => JobDone::Info(format!("Saved {}", output.display())),
                        (Err(_), Ok(docx)) => match std::fs::write(&output, docx) {
                            Ok(()) => JobDone::Info(format!("Saved {} (converted without Microsoft Word)", output.display())),
                            Err(e) => JobDone::Error(e.to_string()),
                        },
                        (Err(e), Err(_)) => JobDone::Error(e),
                    }
                });
            }
            Action::Protect(p) => {
                let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                let Some(out) = doc_dialog(&t.doc)
                    .add_filter("PDF", &["pdf"])
                    .set_file_name(format!("{}_protected.pdf", file_stem(&t.doc.title)))
                    .save_file()
                else {
                    return Ok(());
                };
                let bytes = security::encrypt(&t.doc.to_bytes().map_err(s)?, &p)?;
                std::fs::write(&out, bytes).map_err(|e| e.to_string())?;
                self.info(format!("Saved password-protected copy to {}", out.display()));
            }
            Action::X(cmd) => self.run(cmd, ctx)?,
            Action::RemoveHiddenInfo => {
                if let Some(t) = self.tab() {
                    t.doc.remove_hidden_info().map_err(s)?;
                    self.info("Removed metadata, private data and unused objects");
                }
            }
            Action::Sign { page, a, b, reason, location, tsa, identity, certify } => {
                #[cfg(any(windows, target_os = "macos"))]
                {
                    #[cfg(windows)]
                    let Some(cert) = ({
                        let _ = identity;
                        security::Certificate::pick()?
                    }) else {
                        return Ok(());
                    };
                    #[cfg(target_os = "macos")]
                    let cert = security::Certificate::by_subject(identity.as_deref().unwrap_or_default())?
                        .ok_or("Choose a digital ID (Protect → Create Digital ID if you have none)")?;
                    let Some(t) = self.tabs.get(self.active) else { return Ok(()) };
                    let r = t.doc.display_box_to_pdf(page, a, b).map_err(s)?;
                    let req = security::SignRequest {
                        page,
                        rect: [r.left().value, r.bottom().value, r.right().value, r.top().value],
                        signer_name: cert.subject.clone(),
                        reason,
                        location,
                        certify,
                    };
                    let Some(out) = doc_dialog(&t.doc)
                        .add_filter("PDF", &["pdf"])
                        .set_file_name(format!("{}_signed.pdf", file_stem(&t.doc.title)))
                        .save_file()
                    else {
                        return Ok(());
                    };
                    let signed = security::sign(&t.doc.signing_bytes().map_err(s)?, &req, |data| cert.sign(data, tsa.as_deref()))?;
                    std::fs::write(&out, signed).map_err(|e| e.to_string())?;
                    self.actions.push(Action::OpenPath(out.clone(), None));
                    self.info(format!("Signed as {} → {}", cert.subject, out.display()));
                }
                #[cfg(not(any(windows, target_os = "macos")))]
                {
                    let _ = (page, a, b, reason, location, tsa, identity);
                    return Err("Signing is available on Windows and macOS".into());
                }
            }
            Action::NewId { name, email } => {
                #[cfg(any(windows, target_os = "macos"))]
                {
                    self.spawn("Creating digital ID", move || match security::create_self_signed_id(&name, &email) {
                        Ok(()) => JobDone::Info(format!("Created self-signed digital ID for {name}")),
                        Err(e) => JobDone::Error(e),
                    });
                }
                #[cfg(not(any(windows, target_os = "macos")))]
                {
                    let _ = (name, email);
                }
            }
        }
        Ok(())
    }

    // ============================================================= shortcuts

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let cmd = Modifiers::COMMAND;
        let sc = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(m, k)));
        if sc(cmd, Key::O) {
            self.actions.push(Action::Open);
        }
        if sc(cmd | Modifiers::SHIFT, Key::S) {
            self.actions.push(Action::SaveAs);
        }
        if sc(cmd, Key::S) {
            self.actions.push(Action::Save);
        }
        if sc(cmd, Key::N) {
            self.actions.push(Action::NewBlank);
        }
        if sc(cmd, Key::P) && !self.tabs.is_empty() {
            self.actions.push(Action::Print);
        }
        if sc(cmd, Key::W) {
            self.actions.push(Action::CloseTab(self.active));
        }
        if sc(cmd, Key::Z) {
            self.actions.push(Action::Undo);
        }
        if sc(cmd, Key::Y) || sc(cmd | Modifiers::SHIFT, Key::Z) {
            self.actions.push(Action::Redo);
        }
        if sc(cmd, Key::Plus) || sc(cmd, Key::Equals) {
            self.actions.push(Action::Zoom(1.25));
        }
        if sc(cmd, Key::Minus) {
            self.actions.push(Action::Zoom(0.8));
        }
        if sc(cmd, Key::Num0) {
            self.actions.push(Action::ZoomTo(1.0));
        }
        if sc(cmd, Key::Num1) {
            self.actions.push(Action::FitPage);
        }
        if sc(cmd, Key::Num2) {
            self.actions.push(Action::FitWidth);
        }
        if sc(cmd, Key::F) && !self.tabs.is_empty() {
            self.open_search();
        }
        if sc(Modifiers::NONE, Key::F3) {
            self.actions.push(Action::SearchStep(1));
        }
        if sc(Modifiers::SHIFT, Key::F3) {
            self.actions.push(Action::SearchStep(-1));
        }
        if self.modal.is_none() && !ctx.egui_wants_keyboard_input() {
            if sc(Modifiers::NONE, Key::PageDown) || sc(Modifiers::NONE, Key::ArrowRight) {
                if let Some(t) = self.tabs.get(self.active) {
                    self.actions.push(Action::GoPage(t.current + 1));
                }
            }
            if sc(Modifiers::NONE, Key::PageUp) || sc(Modifiers::NONE, Key::ArrowLeft) {
                if let Some(t) = self.tabs.get(self.active) {
                    self.actions.push(Action::GoPage(t.current.saturating_sub(1)));
                }
            }
            if sc(Modifiers::NONE, Key::Home) {
                self.actions.push(Action::GoPage(0));
            }
            if sc(Modifiers::NONE, Key::End) {
                self.actions.push(Action::GoPage(usize::MAX));
            }
            if sc(Modifiers::NONE, Key::Escape) {
                self.tool = Tool::Hand;
                if let Some(t) = self.tab() {
                    t.selection = None;
                    t.drag = None;
                }
            }
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if dropped.is_empty() {
            return;
        }
        let (pdfs, images): (Vec<_>, Vec<_>) = dropped.into_iter().partition(|p| has_ext(p, &["pdf"]));
        for p in pdfs {
            self.actions.push(Action::OpenPath(p, None));
        }
        let images: Vec<_> = images.into_iter().filter(|p| has_ext(p, &["png", "jpg", "jpeg"])).collect();
        if !images.is_empty() {
            match engine::from_images(self.pdfium, &images) {
                Ok(doc) => {
                    self.tabs.push(Tab::new(doc));
                    self.active = self.tabs.len() - 1;
                }
                Err(e) => self.error(e),
            }
        }
    }

    // ================================================================= ribbon

    // ============================================================ side panel

    // ================================================================= modal

    fn modal_ui(&mut self, ctx: &egui::Context) {
        let Some(mut modal) = self.modal.take() else { return };
        let mut keep = true;
        let mut out: Option<Action> = None;
        let page_count = self.tabs.get(self.active).map(|t| t.doc.page_count()).unwrap_or(1);
        let props = match &modal {
            Modal::Properties => self.tabs.get(self.active).map(|t| {
                let mut m = t.doc.metadata();
                m.insert(0, ("Pages".into(), t.doc.page_count().to_string()));
                let fields = t.doc.fields();
                if !fields.is_empty() {
                    m.push(("Form fields".into(), fields.len().to_string()));
                }
                for (i, (reason, date)) in t.doc.signatures().into_iter().enumerate() {
                    m.push((format!("Signature {}", i + 1), format!("{date}  {reason}")));
                }
                if let Some(p) = &t.doc.path {
                    m.insert(0, ("File".into(), p.display().to_string()));
                }
                m
            }),
            _ => None,
        };

        let resp = egui::Modal::new(egui::Id::unique("speedf-modal")).show(ctx, |ui| {
            ui.set_min_width(340.0);
            let enter = ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.command);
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
            match &mut modal {
                Modal::Watermark { text, size, opacity, angle } => {
                    ui.heading("Watermark");
                    ui.text_edit_singleline(text);
                    ui.add(egui::Slider::new(size, 12.0..=160.0).text("size"));
                    ui.add(egui::Slider::new(opacity, 0.05..=1.0).text("opacity"));
                    ui.add(egui::Slider::new(angle, -90.0..=90.0).text("angle°"));
                    ui.horizontal(|ui| {
                        ui.label("Color");
                        ui.color_edit_button_srgba(&mut self.color);
                    });
                    if !text.is_empty() {
                        let c = self.pdf_color((*opacity * 255.0) as u8);
                        let (tx, sz, an) = (text.clone(), *size, *angle);
                        self.mark_preview(ui, format!("wm|{tx}|{sz}|{an}|{:?}|{}", self.color, *opacity), move |d| d.watermark(&tx, sz, c, an));
                    }
                    if let Some(ok) = buttons(ui, "Apply to all pages") {
                        keep = false;
                        if ok && !text.is_empty() {
                            out = Some(Action::Watermark(text.clone(), *size, *opacity, *angle));
                        }
                    }
                }
                Modal::PageNumbers { fmt, size, top } => {
                    ui.heading("Header & Footer: page numbers");
                    ui.text_edit_singleline(fmt);
                    ui.weak("{n} = page number, {N} = total pages");
                    ui.add(egui::Slider::new(size, 6.0..=24.0).text("size"));
                    ui.horizontal(|ui| {
                        ui.radio_value(top, false, "Footer");
                        ui.radio_value(top, true, "Header");
                    });
                    let (f, sz, tp) = (fmt.clone(), *size, *top);
                    self.mark_preview(ui, format!("hf|{f}|{sz}|{tp}"), move |d| d.page_numbers(&f, sz, tp));
                    if let Some(ok) = buttons(ui, "Apply") {
                        keep = false;
                        if ok {
                            out = Some(Action::PageNumbers(fmt.clone(), *size, *top));
                        }
                    }
                }
                Modal::Extract { from, to } => {
                    ui.heading("Extract pages");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(from).range(1..=page_count).prefix("from "));
                        ui.add(egui::DragValue::new(to).range(1..=page_count).prefix("to "));
                    });
                    if let Some(ok) = buttons(ui, "Extract…") {
                        keep = false;
                        if ok {
                            let (a, b) = ((*from).min(*to), (*from).max(*to));
                            out = Some(Action::Extract(a - 1, b - 1));
                        }
                    }
                }
                Modal::Split { every } => {
                    ui.heading("Split document");
                    ui.add(egui::DragValue::new(every).range(1..=page_count).prefix("pages per file: "));
                    if let Some(ok) = buttons(ui, "Choose folder…") {
                        keep = false;
                        if ok {
                            out = Some(Action::Split(*every));
                        }
                    }
                }
                Modal::Password { path, pw } => {
                    ui.heading("Password required");
                    ui.label(path.display().to_string());
                    let r = ui.add(egui::TextEdit::singleline(pw).password(true));
                    r.request_focus();
                    let submit = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if let Some(ok) = buttons(ui, "Open") {
                        keep = false;
                        if ok {
                            out = Some(Action::OpenPath(path.clone(), Some(pw.clone())));
                        }
                    } else if submit {
                        keep = false;
                        out = Some(Action::OpenPath(path.clone(), Some(pw.clone())));
                    }
                }
                Modal::ConfirmClose { tab } => {
                    ui.heading("Unsaved changes");
                    ui.label("Close this document and discard changes?");
                    ui.horizontal(|ui| {
                        if ui.button("Discard").clicked() {
                            keep = false;
                            out = Some(Action::ForceCloseTab(*tab));
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::ConfirmRedact { marks, remove_hidden } => {
                    ui.heading("Apply redactions");
                    ui.label(format!(
                        "This operation will permanently remove content that is marked for redaction ({marks} areas, plus any \
                         Redact annotations). Once the file is saved these changes cannot be undone. Do you want to continue?"
                    ));
                    ui.add_space(4.0);
                    ui.checkbox(remove_hidden, "Remove hidden information, such as");
                    ui.indent("hidden-info", |ui| {
                        for item in [
                            "Metadata",
                            "Comments and Markups",
                            "Links, Actions, JavaScript",
                            "Form Fields",
                            "Bookmarks",
                            "File Attachments",
                            "Embedded Thumbnail Images",
                            "Document Structure (Tagging) and Layers",
                        ] {
                            ui.weak(format!("·  {item}"));
                        }
                    });
                    if let Some(ok) = buttons(ui, "OK") {
                        keep = false;
                        if ok {
                            out = Some(Action::ApplyRedactions { remove_hidden: *remove_hidden });
                        }
                    }
                }
                Modal::Combine { files, selected } => {
                    ui.heading("Combine Files");
                    ui.label("PDF, image and Office files are combined, in this order, into one new PDF.");
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Add Files…").clicked() {
                            let mut exts = vec!["pdf", "png", "jpg", "jpeg"];
                            exts.extend_from_slice(office::OFFICE_EXTS);
                            if let Some(more) = rfd::FileDialog::new().add_filter("PDF, images and Office files", &exts).pick_files() {
                                files.extend(more);
                            }
                        }
                        if ui.button("Add Open Documents").clicked() {
                            for p in self.tabs.iter().filter_map(|t| t.doc.path.clone()) {
                                if !files.contains(&p) {
                                    files.push(p);
                                }
                            }
                        }
                        let sel = selected.filter(|&i| i < files.len());
                        if ui.add_enabled(sel.is_some_and(|i| i > 0), egui::Button::new("Move Up")).clicked() {
                            let i = sel.unwrap_or(0);
                            files.swap(i, i - 1);
                            *selected = Some(i - 1);
                        }
                        if ui.add_enabled(sel.is_some_and(|i| i + 1 < files.len()), egui::Button::new("Move Down")).clicked() {
                            let i = sel.unwrap_or(0);
                            files.swap(i, i + 1);
                            *selected = Some(i + 1);
                        }
                        if ui.add_enabled(sel.is_some(), egui::Button::new("Remove")).clicked() {
                            files.remove(sel.unwrap_or(0));
                            *selected = None;
                        }
                    });
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_min_size(Vec2::new(460.0, 220.0));
                        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                            if files.is_empty() {
                                ui.weak("Add files to combine.");
                            }
                            for (i, f) in files.iter().enumerate() {
                                let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                let dir = f.parent().map(|d| d.display().to_string()).unwrap_or_default();
                                if ui.selectable_label(*selected == Some(i), format!("{}.  {name}", i + 1)).on_hover_text(dir).clicked() {
                                    *selected = Some(i);
                                }
                            }
                        });
                    });
                    if let Some(ok) = buttons(ui, "Create") {
                        if !ok {
                            keep = false;
                        } else if files.len() >= 2 {
                            keep = false;
                            out = Some(Action::CombineFiles(std::mem::take(files)));
                        }
                    }
                }
                Modal::ConfirmMetadata => {
                    ui.heading("Remove Metadata");
                    ui.label("This will remove all metadata from document properties and page resources.");
                    if let Some(ok) = buttons(ui, "OK") {
                        keep = false;
                        if ok {
                            out = Some(Action::RemoveHiddenInfo);
                        }
                    }
                }
                Modal::ConfirmWhiteout { page, a, b, dont_ask } => {
                    ui.heading("Whiteout");
                    ui.label("Whiteout permanently removes content when the document is saved. Do you want to continue?");
                    ui.weak("The document may contain hidden data and metadata. For a better level of protection, use redaction instead.");
                    ui.checkbox(dont_ask, "Do not show again");
                    if let Some(ok) = buttons(ui, "Yes") {
                        keep = false;
                        if ok {
                            self.whiteout_confirmed = *dont_ask;
                            out = Some(Action::Whiteout { page: *page, a: *a, b: *b });
                        }
                    }
                }
                Modal::EditText { page, index, text } => {
                    ui.heading("Edit text");
                    ui.add(egui::TextEdit::multiline(text).desired_rows(3).desired_width(360.0)).request_focus();
                    ui.weak("Keeps the original font; characters missing from an embedded font may not show.");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(format!("Replace ({})", shortcut("Enter"))).clicked() || enter {
                            keep = false;
                            out = Some(Action::SetObjectText { page: *page, index: *index, text: text.clone() });
                        }
                        if ui.button("🗑 Delete").clicked() {
                            keep = false;
                            out = Some(Action::DeleteObject { page: *page, index: *index });
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::Sign { page, a, b, reason, location, timestamp, tsa, identities, chosen, certify } => {
                    ui.heading(if certify.is_some() { "Certify document" } else { "Sign document" });
                    if let Some(level) = certify {
                        ui.label("Changes allowed after certifying:");
                        ui.radio_value(level, 1, "No changes");
                        ui.radio_value(level, 2, "Filling in form fields and signing");
                        ui.radio_value(level, 3, "Commenting, filling in form fields and signing");
                    }
                    egui::Grid::new("sign").show(ui, |ui| {
                        ui.label("Reason");
                        ui.text_edit_singleline(reason);
                        ui.end_row();
                        ui.label("Location");
                        ui.text_edit_singleline(location);
                        ui.end_row();
                    });
                    ui.checkbox(timestamp, "Add a trusted timestamp (sends the signature's hash to the server)");
                    ui.add_enabled(*timestamp, egui::TextEdit::singleline(tsa).hint_text("RFC 3161 timestamp server URL"));
                    if platform::IS_MAC {
                        if identities.is_empty() {
                            ui.colored_label(Color32::from_rgb(230, 80, 60), "No digital ID in your keychain. Use Protect → Create Digital ID first.");
                        } else {
                            egui::ComboBox::from_label("Digital ID")
                                .selected_text(identities.get(*chosen).cloned().unwrap_or_default())
                                .show_index(ui, chosen, identities.len(), |i| identities[i].clone());
                        }
                        ui.weak("Next you choose where to save the signed copy.");
                    } else {
                        ui.weak("Next you choose a digital ID from Windows, then where to save the signed copy.");
                    }
                    if let Some(ok) = buttons(ui, "Choose ID and sign…") {
                        keep = false;
                        if ok {
                            out = Some(Action::Sign {
                                page: *page,
                                a: *a,
                                b: *b,
                                reason: reason.clone(),
                                location: location.clone(),
                                tsa: timestamp.then(|| tsa.clone()),
                                identity: identities.get(*chosen).cloned(),
                                certify: *certify,
                            });
                        }
                    }
                }
                Modal::Signatures(checks) => {
                    ui.heading("Signatures");
                    for c in checks.iter() {
                        ui.separator();
                        let (icon, color) = match (&c.problem, c.covers_all, c.trusted) {
                            (Some(_), _, _) => ("✖ Invalid", Color32::from_rgb(220, 60, 50)),
                            (None, true, true) => ("✔ Valid", Color32::from_rgb(40, 160, 70)),
                            (None, _, _) => ("⚠ Valid with warnings", Color32::from_rgb(220, 150, 20)),
                        };
                        ui.horizontal(|ui| {
                            ui.colored_label(color, RichText::new(icon).strong());
                            ui.strong(&c.signer);
                            ui.weak(&c.field);
                        });
                        if !c.date.is_empty() {
                            ui.label(format!("Signed: {}", c.date));
                        }
                        if !c.reason.is_empty() {
                            ui.label(format!("Reason: {}", c.reason));
                        }
                        if let Some(p) = &c.problem {
                            ui.label(p);
                        } else {
                            ui.label("Signed content is unchanged.");
                            if !c.covers_all {
                                ui.label("The document was changed after this signature (later revisions appended).");
                            }
                            if !c.trusted {
                                ui.label("The signer's certificate is not trusted on this computer (e.g. self-signed).");
                            }
                            ui.label(if c.timestamped { "Includes a trusted timestamp." } else { "No timestamp: the time is the signer's clock." });
                        }
                    }
                    ui.add_space(8.0);
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                }
                Modal::NewId { name, email } => {
                    ui.heading("Create self-signed digital ID");
                    egui::Grid::new("newid").show(ui, |ui| {
                        ui.label("Name");
                        ui.text_edit_singleline(name);
                        ui.end_row();
                        ui.label("Email");
                        ui.text_edit_singleline(email);
                        ui.end_row();
                    });
                    ui.weak(if platform::IS_MAC {
                        "Stored in your login keychain (macOS may ask for its password). Others will see it as untrusted until they trust it."
                    } else {
                        "Stored in your Windows certificate store (Current User › Personal). Others will see it as untrusted until they trust it."
                    });
                    if let Some(ok) = buttons(ui, "Create") {
                        keep = false;
                        if ok && !name.trim().is_empty() {
                            out = Some(Action::NewId { name: name.trim().to_string(), email: email.trim().to_string() });
                        }
                    }
                }
                Modal::Properties => {
                    ui.heading("Document properties");
                    egui::Grid::new("props").striped(true).show(ui, |ui| {
                        for (k, v) in props.iter().flatten() {
                            ui.strong(k);
                            ui.label(v);
                            ui.end_row();
                        }
                    });
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                }
                Modal::X(d) => {
                    let (k, o) = self.dlg_ui(ui, d, enter);
                    if !k {
                        keep = false;
                    }
                    if o.is_some() {
                        out = o;
                    }
                }
                Modal::About => {
                    ui.heading("Speedf");
                    ui.label("Native Rust PDF viewer & editor.");
                    ui.label("Rendering/editing: PDFium (pdfium-render) · UI: egui");
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                }
            }
        });
        if resp.should_close() {
            keep = false;
        }
        if keep {
            self.modal = Some(modal);
        }
        if let Some(a) = out {
            self.actions.push(a);
        }
    }
}

// ================================================================ canvas

impl App {
    fn canvas_ui(&mut self, ui: &mut egui::Ui) {
        let tool = self.tool;
        let color = self.color;
        let stroke_width = self.stroke_width;
        let highlight_fields = self.highlight_fields;
        let Some(t) = self.tabs.get_mut(self.active) else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(format!("📂  Open a PDF ({}) or drop files here", shortcut("O"))).size(18.0).weak());
            });
            return;
        };

        // Ctrl/Cmd + wheel (or pinch) zoom.
        let zoom_delta = ui.input(|i| i.zoom_delta());
        if zoom_delta != 1.0 && ui.rect_contains_pointer(ui.max_rect()) {
            let z = t.zoom * zoom_delta;
            t.set_zoom(z);
        }

        t.refresh_search_boxes();
        let ppp = ui.ctx().pixels_per_point();
        let view = self.view_mode;
        if self.presentation.is_some() {
            t.fit_page(false);
        }
        let (pos, total_h, row_w) = t.layout(view);
        let tops: Vec<f32> = pos.iter().map(|p| p.y).collect();
        let content_w_min = row_w + 2.0 * GAP;

        let mut area = egui::ScrollArea::both().auto_shrink(false).id_salt("canvas");
        if tool != Tool::Hand {
            area = area.scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL);
        }
        if let Some(p) = t.scroll_to.take() {
            if view.paged() {
                area = area.vertical_scroll_offset(0.0);
            } else if let Some(&y) = tops.get(p).filter(|y| !y.is_nan()) {
                area = area.vertical_scroll_offset((y - GAP).max(0.0));
            }
        } else if let Some(off) = t.pending_offset.take() {
            area = area.scroll_offset(off);
        }

        let mut rendered = 0usize;
        let mut new_actions = Vec::new();
        let mut open_modal = None;
        let mut need_repaint = false;

        let out = area.show_viewport(ui, |ui, viewport| {
            let content_w = content_w_min.max(viewport.width());
            ui.set_min_size(Vec2::new(content_w, total_h));
            let origin = ui.min_rect().min;
            let painter = ui.painter().clone();

            // Current page = page under the viewport's vertical centre.
            let mid = viewport.center().y;
            if !view.paged() {
                if let Some(i) = tops.iter().rposition(|&y| y <= mid) {
                    t.current = i;
                }
            }

            for i in 0..t.doc.page_count() {
                let (w, h) = t.doc.sizes[i];
                let size = Vec2::new(w * t.zoom, h * t.zoom);
                if pos[i].y.is_nan() {
                    continue;
                }
                let local = Rect::from_min_size(Pos2::new(content_w / 2.0 + pos[i].x, pos[i].y), size);
                if !local.intersects(viewport.expand(200.0)) {
                    continue;
                }
                let rect = local.translate(origin.to_vec2());

                // Page texture.
                let scale = t.zoom * ppp;
                let stale = t
                    .textures
                    .get(&i)
                    .is_none_or(|tx| tx.rev != t.doc.revision || (tx.scale - scale).abs() / scale > 0.01);
                if stale && local.intersects(viewport) {
                    if rendered < RENDERS_PER_FRAME {
                        if let Ok((pw, ph, rgba)) = t.doc.render(i, scale) {
                            let img = egui::ColorImage::from_rgba_unmultiplied([pw, ph], &rgba);
                            let tex = ui.ctx().load_texture(format!("p{i}"), img, TextureOptions::LINEAR);
                            t.textures.insert(i, PageTex { rev: t.doc.revision, scale, tex });
                        }
                        rendered += 1;
                    } else {
                        need_repaint = true;
                    }
                }
                painter.rect_filled(rect.translate(Vec2::new(2.0, 3.0)), 0.0, Color32::from_black_alpha(60));
                painter.rect_filled(rect, 0.0, Color32::WHITE);
                if let Some(tx) = t.textures.get(&i) {
                    painter.image(tx.tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }

                let to_screen = |x: f32, y: f32| rect.min + Vec2::new(x, y) * t.zoom;
                let boxed = |b: (f32, f32, f32, f32)| Rect::from_min_max(to_screen(b.0, b.1), to_screen(b.2, b.3));

                // Search hits.
                for (hi, (hit, boxes)) in t.search.hits.iter().zip(&t.search.boxes).enumerate() {
                    if hit.page != i {
                        continue;
                    }
                    let c = if hi == t.search.current {
                        Color32::from_rgba_unmultiplied(255, 120, 0, 110)
                    } else {
                        Color32::from_rgba_unmultiplied(255, 200, 0, 80)
                    };
                    for &b in boxes {
                        painter.rect_filled(boxed(b).expand(1.0), 1.0, c);
                    }
                }
                if let Some((p, b)) = t.selection {
                    if p == i {
                        painter.rect_filled(boxed(b), 0.0, Color32::from_rgba_unmultiplied(0, 120, 255, 40));
                    }
                }
                for (_, r) in t.doc.redact_marks.iter().filter(|m| m.0 == i) {
                    if let Ok(b) = t.doc.pdf_rect_to_display(i, r) {
                        painter.rect_filled(boxed(b), 0.0, Color32::from_rgba_unmultiplied(220, 0, 0, 50));
                        painter.rect_stroke(boxed(b), 0.0, Stroke::new(1.5, Color32::from_rgb(220, 0, 0)), StrokeKind::Middle);
                    }
                }

                // Form fields are filled in place with the Hand or Fill Form
                // tool; tint them as Nitro's "Highlight Fields" does.
                let fields = if matches!(tool, Tool::Hand | Tool::SelectFields | Tool::NewField(_)) { t.doc.page_fields(i) } else { Vec::new() };
                for (f, b) in fields.iter().filter(|_| highlight_fields) {
                    if !matches!(f.kind, FieldKind::Other { .. }) {
                        painter.rect_filled(boxed(*b), 0.0, Color32::from_rgba_unmultiplied(120, 165, 240, 90));
                    }
                }

                // Interaction.
                let sense = if tool == Tool::Hand { Sense::click() } else { Sense::click_and_drag() };
                let resp = ui.interact(rect, ui.scope_id().with(("page", i)), sense);
                let to_page = |p: Pos2| {
                    let v = (p - rect.min) / t.zoom;
                    (v.x.clamp(0.0, w), v.y.clamp(0.0, h))
                };
                let hovered_field = resp.hover_pos().map(to_page).and_then(|p| {
                    fields.iter().rev().find(|(_, b)| p.0 >= b.0 && p.0 <= b.2 && p.1 >= b.1 && p.1 <= b.3).map(|(f, _)| &f.kind)
                });
                if resp.hovered() {
                    let icon = match tool {
                        _ if matches!(hovered_field, Some(FieldKind::Text { .. })) => egui::CursorIcon::Text,
                        _ if matches!(hovered_field, Some(k) if !matches!(k, FieldKind::Other { .. })) => egui::CursorIcon::PointingHand,
                        Tool::Hand => egui::CursorIcon::Grab,
                        Tool::Select | Tool::Highlight | Tool::Underline | Tool::Strikeout | Tool::Squiggly => egui::CursorIcon::Text,
                        Tool::Eraser => egui::CursorIcon::NotAllowed,
                        Tool::EditText | Tool::SelectFields => egui::CursorIcon::PointingHand,
                        _ => egui::CursorIcon::Crosshair,
                    };
                    ui.ctx().set_cursor_icon(icon);
                }
                if let Some(pos) = resp.interact_pointer_pos() {
                    let pt = to_page(pos);
                    if resp.drag_started() {
                        // egui reports a drag only after the pointer has moved a few
                        // pixels; start the box where the button went down.
                        let start = ui.input(|i| i.pointer.press_origin()).map(to_page).unwrap_or(pt);
                        t.drag = Some(Drag { page: i, start, cur: pt });
                        t.ink = vec![start, pt];
                    } else if resp.dragged() {
                        if let Some(d) = t.drag.as_mut().filter(|d| d.page == i) {
                            d.cur = pt;
                            if tool == Tool::Pen && t.ink.last().is_none_or(|l| (l.0 - pt.0).abs() + (l.1 - pt.1).abs() > 0.8) {
                                t.ink.push(pt);
                            }
                        }
                    }
                    if resp.clicked() {
                        match tool {
                            Tool::Note if t.inline_edit.is_none() => {
                                t.inline_edit = Some(InlineEdit { page: i, kind: InlineKind::Note { at: pt }, text: String::new(), size: 11.0, align: 0, focus: true })
                            }
                            Tool::AddText if t.inline_edit.is_none() => {
                                t.inline_edit = Some(InlineEdit { page: i, kind: InlineKind::TypeText { at: pt }, text: String::new(), size: 12.0, align: 0, focus: true })
                            }
                            Tool::Image => new_actions.push(Action::PlaceImage { page: i, at: pt }),
                            Tool::Eraser => new_actions.push(Action::EraseAt { page: i, at: pt }),
                            Tool::Hand if hovered_field.is_some() => new_actions.push(Action::FormClick { page: i, at: pt, quiet: true }),
                            Tool::EditText => new_actions.push(Action::EditTextAt { page: i, at: pt }),
                            Tool::Select => t.selection = None,
                            Tool::Stamp | Tool::Attach | Tool::SelectFields => new_actions.push(Action::X(Cmd::ToolClick { tool, page: i, at: pt })),
                            _ => {}
                        }
                    }
                }
                if resp.drag_stopped() {
                    if let Some(d) = t.drag.take().filter(|d| d.page == i) {
                        let tiny = (d.start.0 - d.cur.0).abs() < 2.0 && (d.start.1 - d.cur.1).abs() < 2.0;
                        let (page, a, b) = (d.page, d.start, d.cur);
                        let markup = |kind| Action::MarkupText { page, a, b, kind };
                        match tool {
                            _ if tiny && tool != Tool::Pen => {}
                            Tool::Select => new_actions.push(Action::SelectText { page, a, b }),
                            Tool::Highlight => new_actions.push(markup(Markup::Highlight)),
                            Tool::Underline => new_actions.push(markup(Markup::Underline)),
                            Tool::Strikeout => new_actions.push(markup(Markup::Strikeout)),
                            Tool::Squiggly => new_actions.push(markup(Markup::Squiggly)),
                            Tool::Rect => new_actions.push(Action::Square { page, a, b }),
                            Tool::Redact => new_actions.push(Action::MarkRedaction { page, a, b }),
                            Tool::Whiteout if self.whiteout_confirmed => new_actions.push(Action::Whiteout { page, a, b }),
                            Tool::Whiteout => open_modal = Some(Modal::ConfirmWhiteout { page, a, b, dont_ask: false }),
                            Tool::Sign | Tool::Certify => {
                                open_modal = Some(Modal::Sign {
                                    page,
                                    a,
                                    b,
                                    reason: String::new(),
                                    location: String::new(),
                                    timestamp: false,
                                    tsa: DEFAULT_TSA.into(),
                                    identities: signing_identities(),
                                    chosen: 0,
                                    certify: (tool == Tool::Certify).then_some(self.certify_level),
                                })
                            }
                            Tool::Stamp
                            | Tool::Callout
                            | Tool::ReplaceText
                            | Tool::Link
                            | Tool::Distance
                            | Tool::Area
                            | Tool::Crop
                            | Tool::NewField(_)
                            | Tool::TableExtract
                            | Tool::CreateTag => new_actions.push(Action::X(Cmd::ToolDrag { tool, page, a, b })),
                            Tool::TextBox => {
                                t.inline_edit = Some(InlineEdit { page, kind: InlineKind::TextBox { a, b }, text: String::new(), size: 12.0, align: 0, focus: true })
                            }
                            Tool::Pen => new_actions.push(Action::Ink { page, pts: std::mem::take(&mut t.ink) }),
                            _ => {}
                        }
                    }
                }

                // In-place note / text box / typed text editor with Nitro's Format bar.
                if let Some(ie) = t.inline_edit.as_mut().filter(|e| e.page == i) {
                    let z = t.zoom;
                    let (r, bg, edge) = match ie.kind {
                        InlineKind::Note { at } => (Rect::from_min_size(to_screen(at.0, at.1), Vec2::new(230.0, 130.0)), Color32::from_rgb(255, 246, 170), Color32::from_rgb(205, 170, 40)),
                        InlineKind::TextBox { a, b } => (Rect::from_two_pos(to_screen(a.0, a.1), to_screen(b.0, b.1)), Color32::WHITE, Color32::from_rgb(0, 95, 220)),
                        InlineKind::TypeText { at } => {
                            let lines = ie.text.lines().count().max(1) as f32;
                            let w = ie.text.lines().map(|l| l.chars().count()).max().unwrap_or(0).max(12) as f32 * ie.size * 0.56 * z + 12.0;
                            (Rect::from_min_size(to_screen(at.0, at.1 - ie.size * 1.1), Vec2::new(w, lines * ie.size * 1.25 * z + 8.0)), Color32::from_rgba_unmultiplied(255, 255, 255, 200), Color32::from_rgb(0, 95, 220))
                        }
                    };
                    painter.rect_filled(r, 2.0, bg);
                    painter.rect_stroke(r, 2.0, Stroke::new(1.0, edge), StrokeKind::Middle);
                    let note = matches!(ie.kind, InlineKind::Note { .. });
                    let font_px = if note { 13.0 } else { ie.size * z };
                    let align = match ie.align {
                        1 => egui::Align2::CENTER_TOP,
                        2 => egui::Align2::RIGHT_TOP,
                        _ => egui::Align2::LEFT_TOP,
                    };
                    let er = ui.put(
                        r.shrink(4.0),
                        egui::TextEdit::multiline(&mut ie.text)
                            .font(egui::FontId::proportional(font_px))
                            .text_color(Color32::BLACK)
                            .frame(egui::Frame::NONE)
                            .align(align)
                            .hint_text(if note { "Type your comment" } else { "Type text" }),
                    );
                    if ie.focus {
                        er.request_focus();
                        ie.focus = false;
                    }
                    // Format bar above the box, as Nitro's contextual Format tab.
                    let bar = Rect::from_min_size(r.left_top() - Vec2::new(0.0, 32.0), Vec2::new(r.width().max(300.0), 28.0));
                    let mut finish = ui.input(|inp| inp.key_pressed(Key::Enter) && inp.modifiers.command);
                    let mut cancel = ui.input(|inp| inp.key_pressed(Key::Escape));
                    let mut bar_used = false;
                    ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| {
                        egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(4, 2)).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if !note {
                                    let r = ui.add(egui::DragValue::new(&mut ie.size).range(6.0..=72.0).speed(0.25).suffix(" pt"));
                                    bar_used |= r.changed() || r.has_focus();
                                }
                                if matches!(ie.kind, InlineKind::TextBox { .. }) {
                                    for (k, label) in [(0u8, "Left"), (1, "Centre"), (2, "Right")] {
                                        if ui.selectable_label(ie.align == k, label).clicked() {
                                            ie.align = k;
                                            bar_used = true;
                                        }
                                    }
                                }
                                if ui.button(format!("Finish ({})", shortcut("Enter"))).clicked() {
                                    finish = true;
                                }
                                if ui.button("Cancel").clicked() {
                                    cancel = true;
                                }
                            });
                        });
                    });
                    if bar_used {
                        ie.focus = true;
                    }
                    // A click elsewhere on the page finishes, as in Nitro.
                    let pressed_outside = ui.input(|inp| inp.pointer.any_pressed() && inp.pointer.press_origin().is_some_and(|p| !r.contains(p) && !bar.contains(p)));
                    if pressed_outside && !ie.text.trim().is_empty() {
                        finish = true;
                    } else if pressed_outside {
                        cancel = true;
                    }
                    if cancel {
                        t.inline_edit = None;
                    } else if finish {
                        if !ie.text.trim().is_empty() {
                            let text = ie.text.clone();
                            new_actions.push(match ie.kind {
                                InlineKind::Note { at } => Action::Note { page: i, at, text },
                                InlineKind::TextBox { a, b } => Action::X(Cmd::TextBox { page: i, a, b, text, size: ie.size, align: ie.align }),
                                InlineKind::TypeText { at } => Action::AddText { page: i, at, text, size: ie.size },
                            });
                        }
                        t.inline_edit = None;
                    }
                }

                // In-place form field editor.
                if let Some(fe) = t.field_edit.as_mut().filter(|f| f.page == i) {
                    let r = boxed(fe.rect);
                    let mut close = false;
                    match &mut fe.kind {
                        FieldEditKind::Text { value, original, multiline } => {
                            let size = if *multiline { 11.0 * t.zoom } else { (r.height() * 0.62).clamp(8.0, 40.0) };
                            let edit = if *multiline { egui::TextEdit::multiline(value) } else { egui::TextEdit::singleline(value) }
                                .font(egui::FontId::proportional(size))
                                .text_color(Color32::BLACK)
                                .background_color(Color32::from_rgb(236, 241, 255))
                                .margin(egui::Margin::symmetric(3, 0))
                                .align(egui::Align2::LEFT_CENTER);
                            let er = ui.put(r, edit);
                            if fe.focus {
                                er.request_focus();
                                fe.focus = false;
                            }
                            let (esc, tab) = ui.input(|i| (i.key_pressed(Key::Escape), i.key_pressed(Key::Tab)));
                            if esc {
                                close = true;
                            } else if er.lost_focus() {
                                // Enter, Tab or a click elsewhere commits, as in Nitro.
                                close = true;
                                if value != original {
                                    new_actions.push(Action::SetFieldText { page: i, annot: fe.annot, value: value.clone() });
                                }
                                if tab {
                                    new_actions.push(Action::FormFocusNext { page: i, annot: fe.annot });
                                }
                            }
                        }
                        FieldEditKind::Choice { value, options } => {
                            let popup = egui::Area::new(ui.scope_id().with(("field-choice", i)))
                                .order(egui::Order::Foreground)
                                .fixed_pos(r.left_bottom())
                                .show(ui.ctx(), |ui| {
                                    egui::Frame::popup(ui.style())
                                        .show(ui, |ui| {
                                            ui.set_min_width(r.width());
                                            let mut chosen = None;
                                            for o in options.iter() {
                                                if ui.selectable_label(o == value, o).clicked() {
                                                    chosen = Some(o.clone());
                                                }
                                            }
                                            chosen
                                        })
                                        .inner
                                });
                            if let Some(v) = popup.inner {
                                close = true;
                                if v != *value {
                                    new_actions.push(Action::SetFieldChoice { name: fe.name.clone(), value: v });
                                }
                            } else if !fe.focus
                                && (ui.input(|i| i.key_pressed(Key::Escape))
                                    || (ui.input(|i| i.pointer.any_pressed()) && !popup.response.contains_pointer()))
                            {
                                close = true;
                            }
                            fe.focus = false;
                        }
                    }
                    if close {
                        t.field_edit = None;
                    }
                }

                // Live previews.
                if let Some(d) = t.drag.as_ref().filter(|d| d.page == i) {
                    let r = Rect::from_two_pos(to_screen(d.start.0, d.start.1), to_screen(d.cur.0, d.cur.1));
                    match tool {
                        Tool::Pen => {
                            let pts: Vec<Pos2> = t.ink.iter().map(|&(x, y)| to_screen(x, y)).collect();
                            painter.add(egui::Shape::line(pts, Stroke::new(stroke_width * t.zoom, color)));
                        }
                        Tool::Rect | Tool::TextBox => {
                            painter.rect_stroke(r, 0.0, Stroke::new(1.5, color), StrokeKind::Middle);
                        }
                        Tool::Sign => {
                            painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(40, 90, 200, 40));
                            painter.rect_stroke(r, 0.0, Stroke::new(1.5, Color32::from_rgb(40, 90, 200)), StrokeKind::Middle);
                        }
                        Tool::Whiteout => {
                            painter.rect_filled(r, 0.0, Color32::WHITE);
                            painter.rect_stroke(r, 0.0, Stroke::new(1.0, Color32::GRAY), StrokeKind::Middle);
                        }
                        Tool::Distance | Tool::Callout => {
                            let (s, e) = (to_screen(d.start.0, d.start.1), to_screen(d.cur.0, d.cur.1));
                            painter.line_segment([s, e], Stroke::new(1.5, Color32::from_rgb(0, 90, 220)));
                            painter.circle_filled(s, 3.0, Color32::from_rgb(0, 90, 220));
                        }
                        Tool::Redact => {
                            painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(220, 0, 0, 50));
                            painter.rect_stroke(r, 0.0, Stroke::new(1.5, Color32::from_rgb(220, 0, 0)), StrokeKind::Middle);
                        }
                        _ => {
                            painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(0, 120, 255, 40));
                            painter.rect_stroke(r, 0.0, Stroke::new(1.0, Color32::from_rgb(0, 120, 255)), StrokeKind::Middle);
                        }
                    }
                }
            }
        });

        t.last_offset = out.state.clamped_offset();
        t.viewport = out.inner_rect.size();
        if t.fit_on_open && t.viewport.x > 100.0 {
            t.fit_on_open = false;
            t.fit_width(view.facing());
        }

        // Free textures far from the viewport.
        let cur = t.current;
        t.textures.retain(|&i, _| i.abs_diff(cur) <= KEEP_TEXTURES_AROUND);
        t.page_input = (t.current + 1).to_string();

        if need_repaint {
            ui.ctx().request_repaint();
        }
        self.actions.extend(new_actions);
        if open_modal.is_some() {
            self.modal = open_modal;
        }
    }

}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let dark = ui.visuals().dark_mode;
        self.handle_drops(&ctx);
        self.poll_jobs(&ctx);
        self.view_keys(&ctx);
        self.shortcuts(&ctx);

        let title = match self.tabs.get(self.active) {
            Some(t) => format!("{} — Speedf", t.label()),
            None => "Speedf".into(),
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));

        if self.fullscreen {
            let bg = if self.presentation.is_some() { Color32::BLACK } else { Color32::from_gray(if dark { 40 } else { 232 }) };
            egui::CentralPanel::no_frame().frame(egui::Frame::new().fill(bg)).show(ui, |ui| self.canvas_ui(ui));
            self.modal_ui(&ctx);
            self.apply_actions(&ctx);
            if !self.actions.is_empty() {
                ctx.request_repaint();
            }
            return;
        }
        egui::Panel::top("ribbon").show(ui, |ui| {
            ui.add_space(3.0);
            self.title_row_ui(ui);
            if self.ribbon != Ribbon::File {
                ui.add_space(3.0);
                self.ribbon_ui(ui);
            }
            ui.add_space(2.0);
        });
        if self.ribbon == Ribbon::File {
            egui::CentralPanel::default().show(ui, |ui| self.backstage_ui(ui));
        } else {
            let strip = Color32::from_gray(if dark { 30 } else { 226 });
            egui::Panel::bottom("status")
                .frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(4, 1)))
                .show(ui, |ui| self.status_ui(ui));
            egui::Panel::left("rail")
                .resizable(false)
                .exact_size(panes::RAIL_W)
                .frame(egui::Frame::new().fill(ui.visuals().panel_fill))
                .show(ui, |ui| self.nav_rail_ui(ui));
            if self.show_side {
                egui::Panel::left("side")
                    .resizable(true)
                    .default_size(THUMB_W + 60.0)
                    .size_range(140.0..=360.0)
                    .show(ui, |ui| self.side_ui(ui));
            }
            egui::Panel::top("tabs")
                .frame(egui::Frame::new().fill(strip).inner_margin(egui::Margin { left: 0, right: 0, top: 3, bottom: 0 }))
                .show(ui, |ui| self.doc_tabs_ui(ui));
            egui::CentralPanel::no_frame()
                .frame(egui::Frame::new().fill(Color32::from_gray(if dark { 40 } else { 232 })))
                .show(ui, |ui| self.canvas_ui(ui));
        }

        self.modal_ui(&ctx);
        self.apply_actions(&ctx);
        if !self.actions.is_empty() {
            ctx.request_repaint();
        }
    }
}

// ============================================================== helpers

fn thumbnails_ui(ui: &mut egui::Ui, t: &mut Tab, actions: &mut Vec<Action>) {
    let ppp = ui.ctx().pixels_per_point();
    let mut rendered = 0;
    // Small thumbnails, as in Nitro's Pages panel; widening the panel does not enlarge them much.
    let width = (ui.available_width() - 28.0).clamp(60.0, THUMB_W * 1.3);
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.vertical_centered(|ui| {
            for i in 0..t.doc.page_count() {
                let (w, h) = t.doc.sizes[i];
                let size = Vec2::new(width, width * h / w);
                let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                if ui.is_rect_visible(rect) {
                    let scale = width / w * ppp;
                    let stale = t.thumbs.get(&i).is_none_or(|tx| tx.rev != t.doc.revision || (tx.scale - scale).abs() / scale > 0.05);
                    if stale && rendered < RENDERS_PER_FRAME {
                        if let Ok((pw, ph, rgba)) = t.doc.render(i, scale) {
                            let img = egui::ColorImage::from_rgba_unmultiplied([pw, ph], &rgba);
                            let tex = ui.ctx().load_texture(format!("t{i}"), img, TextureOptions::LINEAR);
                            t.thumbs.insert(i, PageTex { rev: t.doc.revision, scale, tex });
                        }
                        rendered += 1;
                    } else if stale {
                        ui.ctx().request_repaint();
                    }
                    let p = ui.painter();
                    p.rect_filled(rect, 0.0, Color32::WHITE);
                    if let Some(tx) = t.thumbs.get(&i) {
                        p.image(tx.tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    let stroke = if i == t.current {
                        Stroke::new(3.0, Color32::from_rgb(220, 70, 40))
                    } else {
                        Stroke::new(1.0, Color32::from_gray(120))
                    };
                    p.rect_stroke(rect, 0.0, stroke, StrokeKind::Outside);
                }
                if resp.clicked() {
                    actions.push(Action::GoPage(i));
                }
                resp.context_menu(|ui| {
                    if ui.button("Rotate right").clicked() {
                        t.current = i;
                        actions.push(Action::Rotate { all: false, cw: true });
                    }
                    if ui.button("Insert blank page after").clicked() {
                        t.current = i;
                        actions.push(Action::InsertBlank);
                    }
                    if ui.button("Delete page").clicked() {
                        t.current = i;
                        actions.push(Action::DeletePage);
                    }
                });
                ui.label(RichText::new((i + 1).to_string()).small());
                ui.add_space(6.0);
            }
        });
    });
}

fn color_ui(ui: &mut egui::Ui, color: &mut Color32) {
    for c in [
        Color32::from_rgb(255, 214, 0),
        Color32::from_rgb(120, 220, 90),
        Color32::from_rgb(80, 170, 255),
        Color32::from_rgb(255, 110, 160),
        Color32::from_rgb(230, 50, 40),
        Color32::BLACK,
    ] {
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
        ui.painter().rect_filled(r, 3.0, c);
        if *color == c {
            ui.painter().rect_stroke(r, 3.0, Stroke::new(2.0, ui.visuals().strong_text_color()), StrokeKind::Outside);
        }
        if resp.clicked() {
            *color = c;
        }
    }
    ui.color_edit_button_srgba(color);
}

fn norm_box(a: (f32, f32), b: (f32, f32)) -> (f32, f32, f32, f32) {
    (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
}

fn has_ext(p: &Path, exts: &[&str]) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn random_password() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut s = String::new();
    for _ in 0..2 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        s += &format!("{:016x}", h.finish());
    }
    s
}

/// Combines PDFs and images (one page each) in order into a new document.
fn combine_mixed(pdfium: &'static Pdfium, files: &[PathBuf]) -> Result<engine::Doc, String> {
    let dir = std::env::temp_dir().join(format!("speedf_combine_{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut pdfs = Vec::with_capacity(files.len());
    for (i, f) in files.iter().enumerate() {
        if has_ext(f, &["png", "jpg", "jpeg"]) {
            let page = engine::from_images(pdfium, std::slice::from_ref(f))?;
            let out = dir.join(format!("img_{i}.pdf"));
            std::fs::write(&out, page.to_bytes().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            pdfs.push(out);
        } else {
            pdfs.push(f.clone());
        }
    }
    engine::combine(pdfium, &pdfs).map_err(|e| e.to_string())
}

/// A save dialog that starts in the document's folder, as Nitro's does.
fn doc_dialog(doc: &engine::Doc) -> rfd::FileDialog {
    let d = rfd::FileDialog::new();
    match doc.path.as_deref().and_then(Path::parent) {
        Some(dir) => d.set_directory(dir),
        None => d,
    }
}

fn file_stem(title: &str) -> String {
    Path::new(title)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".into())
}

/// Title-bar behaviour for a custom drag area: drag moves the window,
/// double-click zooms (maximises) it.
fn window_drag(ui: &egui::Ui, r: &egui::Response) {
    if r.drag_started() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    if r.double_clicked() {
        let max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
    }
}

/// Signing identities to offer in the Sign dialog (macOS keychain); Windows
/// shows its own certificate picker instead.
fn signing_identities() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        security::Certificate::all().map(|v| v.into_iter().map(|c| c.subject).collect()).unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}
