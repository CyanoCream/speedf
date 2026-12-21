//! Nitro Pro-style chrome: app button and quick access toolbar beside the
//! ribbon tab names, a ribbon card of titled groups whose commands are
//! icon + label buttons stacked two high, and the File backstage. Tab, group
//! and command names follow Nitro Pro 14 (winui/ribbon/main_ribbons/*.xbf).

use eframe::egui::{self, Align, Align2, Color32, CornerRadius, FontId, Popup, Response, RichText, Sense, Stroke, Ui, Vec2};

use super::extra::{self, Cmd, Dlg};
use super::{shortcut, window_drag, Action, App, Modal, Ribbon, Tool, TRAFFIC_LIGHTS_INSET};
use crate::pdfx::Pagination;
use crate::{engine, icons, platform};

/// Nitro's brand orange, used for the selected tab and active tools.
pub const ACCENT: Color32 = Color32::from_rgb(242, 101, 34);

/// One ribbon command row; two rows make a group column, as in Nitro.
const BTN_H: f32 = 36.0;
const ROW_GAP: f32 = 4.0;
const GROUP_TITLE_H: f32 = 18.0;
const ICON_SIZE: f32 = 20.0;
const LABEL_SIZE: f32 = 13.0;

/// Visible ribbon tabs; File is opened from the app button, as in Nitro.
const TABS: [(Ribbon, &str); 10] = [
    (Ribbon::Home, "Home"),
    (Ribbon::Convert, "Convert"),
    (Ribbon::Review, "Review"),
    (Ribbon::PageLayout, "Page Layout"),
    (Ribbon::Forms, "Forms"),
    (Ribbon::Share, "Share"),
    (Ribbon::Erase, "Erase"),
    (Ribbon::Protect, "Protect"),
    (Ribbon::Accessibility, "Accessibility"),
    (Ribbon::SmartTools, "Smart Tools"),
];

// ---------------------------------------------------------------- widgets

fn colors(ui: &Ui, resp: &Response, active: bool, enabled: bool) -> (Option<Color32>, Color32) {
    let v = ui.visuals();
    let text = if enabled { v.text_color() } else { v.weak_text_color() };
    let bg = if active {
        Some(ACCENT.gamma_multiply(if v.dark_mode { 0.30 } else { 0.14 }))
    } else if enabled && resp.hovered() {
        Some(v.widgets.hovered.weak_bg_fill)
    } else {
        None
    };
    (bg, text)
}

/// Ribbon command: icon then label (then ▾ for a drop-down), like Nitro's
/// ribbon buttons. Active tools get an orange marker on the left edge.
fn btn(ui: &mut Ui, icon: &str, label: &str, active: bool, enabled: bool, dropdown: bool) -> Response {
    let font = FontId::proportional(LABEL_SIZE);
    let text_w = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), Color32::WHITE).size().x;
    let caret_w = if dropdown { 18.0 } else { 0.0 };
    let w = 10.0 + ICON_SIZE + 8.0 + text_w + caret_w + 10.0;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, BTN_H), sense);
    let (bg, color) = colors(ui, &resp, active, enabled);
    let p = ui.painter();
    if let Some(bg) = bg {
        p.rect_filled(rect, 4.0, bg);
    }
    if active {
        let bar = egui::Rect::from_min_size(egui::pos2(rect.left(), rect.top() + 7.0), Vec2::new(3.0, rect.height() - 14.0));
        p.rect_filled(bar, CornerRadius::same(1), ACCENT);
    }
    let y = rect.center().y;
    let icon_color = if active && enabled { ACCENT } else { color };
    p.text(egui::pos2(rect.left() + 10.0 + ICON_SIZE / 2.0, y), Align2::CENTER_CENTER, icon, FontId::proportional(ICON_SIZE), icon_color);
    p.text(egui::pos2(rect.left() + 10.0 + ICON_SIZE + 8.0, y), Align2::LEFT_CENTER, label, font, color);
    if dropdown {
        p.text(egui::pos2(rect.right() - 14.0, y), Align2::CENTER_CENTER, icons::CARET_DOWN, FontId::proportional(12.0), color);
    }
    // Accessible name (screen readers, UI Automation).
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, active, label));
    resp
}

/// A ribbon group: title on top, commands below, a vertical rule after.
fn group(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    let title_color = ui.visuals().weak_text_color();
    let title_w = ui.painter().layout_no_wrap(title.to_owned(), FontId::proportional(12.0), title_color).size().x + 16.0;
    ui.vertical(|ui| {
        let (title_rect, _) = ui.allocate_exact_size(Vec2::new(title_w, GROUP_TITLE_H), Sense::hover());
        let body = ui
            .horizontal_top(|ui| {
                ui.set_min_width(title_w);
                ui.spacing_mut().item_spacing.x = 6.0;
                add(ui);
            })
            .response
            .rect;
        // Centre the title over the whole group.
        let center_x = (body.left() + body.right().max(title_rect.right())) / 2.0;
        ui.painter().text(
            egui::pos2(center_x, title_rect.center().y),
            Align2::CENTER_CENTER,
            title,
            FontId::proportional(12.0),
            title_color,
        );
    });
    let h = GROUP_TITLE_H + 2.0 * BTN_H + ROW_GAP + 6.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(13.0, h), Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [egui::pos2(x, rect.top() + 2.0), egui::pos2(x, rect.bottom() - 2.0)],
        Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
    );
}

/// One column of (up to) two commands.
fn col(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = ROW_GAP;
        add(ui);
    });
}

fn menu_item(ui: &mut Ui, icon: &str, label: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(format!("{icon}   {label}")).size(LABEL_SIZE)).frame(false).min_size(Vec2::new(210.0, 28.0)),
    )
    .clicked()
}

// ------------------------------------------------------------------ App UI

impl App {
    /// Top row: (macOS traffic-light space) app button, quick access
    /// toolbar, ribbon tab names.
    pub(super) fn title_row_ui(&mut self, ui: &mut Ui) {
        let has_doc = !self.tabs.is_empty();
        let (can_undo, can_redo) =
            self.tabs.get(self.active).map(|t| (t.doc.can_undo(), t.doc.can_redo())).unwrap_or((false, false));
        ui.horizontal(|ui| {
            ui.set_height(34.0);
            if platform::IS_MAC {
                let (_, drag) = ui.allocate_exact_size(Vec2::new(TRAFFIC_LIGHTS_INSET, 30.0), Sense::click_and_drag());
                window_drag(ui, &drag);
            }
            ui.add_space(6.0);
            // App button: opens the File backstage, like Nitro's logo.
            let file_open = self.ribbon == Ribbon::File;
            let logo = ui
                .add(
                    egui::Button::new(RichText::new(icons::FILE_PDF).size(22.0).color(ACCENT))
                        .frame(file_open)
                        .sense(Sense::click_and_drag()),
                )
                .on_hover_text("File");
            logo.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "File"));
            if logo.clicked() {
                self.ribbon = if file_open { Ribbon::Home } else { Ribbon::File };
            }
            if platform::IS_MAC {
                window_drag(ui, &logo);
            }
            ui.add_space(10.0);

            // Quick Access Toolbar.
            ui.spacing_mut().item_spacing.x = 10.0;
            let qat = |ui: &mut Ui, icon: &str, name: &str, key: &str, enabled: bool| {
                let r = ui
                    .add_enabled(enabled, egui::Button::new(RichText::new(icon).size(18.0)).frame(false))
                    .on_hover_text(format!("{name} ({})", shortcut(key)));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
                r.clicked()
            };
            if qat(ui, icons::FOLDER_OPEN, "Open", "O", true) {
                self.actions.push(Action::Open);
            }
            if qat(ui, icons::SAVE, "Save", "S", has_doc) {
                self.actions.push(Action::Save);
            }
            if qat(ui, icons::PRINTER, "Print", "P", has_doc) {
                self.actions.push(Action::Print);
            }
            if qat(ui, icons::UNDO, "Undo", "Z", can_undo) {
                self.actions.push(Action::Undo);
            }
            if qat(ui, icons::REDO, "Redo", "Y", can_redo) {
                self.actions.push(Action::Redo);
            }
            ui.add_space(8.0);
            ui.add(egui::Separator::default().vertical().spacing(12.0));
            ui.add_space(8.0);

            // Ribbon tabs, spaced like Nitro's.
            ui.spacing_mut().item_spacing.x = 22.0;
            for (r, name) in TABS {
                let selected = self.ribbon == r;
                let color = if selected { ui.visuals().strong_text_color() } else { ui.visuals().text_color() };
                let resp = ui.add(egui::Label::new(RichText::new(name).size(14.0).color(color)).sense(Sense::click()));
                let rr = resp.rect;
                if selected {
                    let cx = rr.center().x;
                    ui.painter().line_segment(
                        [egui::pos2(cx - 9.0, rr.bottom() + 4.0), egui::pos2(cx + 9.0, rr.bottom() + 4.0)],
                        Stroke::new(3.0, ACCENT),
                    );
                } else if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    self.ribbon = r;
                }
            }

            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                if ui.add(egui::Button::new(RichText::new(icons::QUESTION).size(18.0)).frame(false)).on_hover_text("About Speedf").clicked() {
                    self.modal = Some(Modal::About);
                }
            });
        });
    }

    /// The ribbon card with the commands of the selected tab.
    pub(super) fn ribbon_ui(&mut self, ui: &mut Ui) {
        let has_doc = !self.tabs.is_empty();
        let mut out: Vec<Action> = Vec::new();
        let v = ui.visuals();
        let frame = egui::Frame::new()
            .fill(v.panel_fill)
            .stroke(Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color))
            .corner_radius(6)
            .inner_margin(egui::Margin { left: 8, right: 8, top: 2, bottom: 6 })
            .outer_margin(egui::Margin { left: 8, right: 8, top: 0, bottom: 6 });
        frame.show(ui, |ui| {
            egui::ScrollArea::horizontal()
                .id_salt("ribbon")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        match self.ribbon {
                            Ribbon::File | Ribbon::Home => self.home_tab(ui, has_doc, &mut out),
                            Ribbon::Convert => self.convert_tab(ui, has_doc, &mut out),
                            Ribbon::Review => self.review_tab(ui, has_doc, &mut out),
                            Ribbon::PageLayout => self.page_layout_tab(ui, has_doc, &mut out),
                            Ribbon::Forms => self.forms_tab(ui, has_doc, &mut out),
                            Ribbon::Erase => self.erase_tab(ui, has_doc, &mut out),
                            Ribbon::Protect => self.protect_tab(ui, has_doc, &mut out),
                            Ribbon::Share => self.share_tab(ui, has_doc, &mut out),
                            Ribbon::Accessibility => self.accessibility_tab(ui, has_doc, &mut out),
                            Ribbon::SmartTools => self.smart_tools_tab(ui, has_doc, &mut out),
                        }
                        ui.allocate_space(Vec2::new(ui.available_width().max(0.0), 1.0));
                    });
                });
        });
        self.actions.extend(out);
    }

    /// Opens the navigation pane's Search panel and focuses its field.
    pub(super) fn open_search(&mut self) {
        self.side = super::Side::Search;
        self.show_side = true;
        if let Some(t) = self.tab() {
            t.search.focus = true;
        }
    }

    fn tool(&mut self, ui: &mut Ui, tool: Tool, icon: &str, label: &str, enabled: bool) {
        if btn(ui, icon, label, self.tool == tool, enabled, false).on_hover_text(tool.hint()).clicked() {
            self.tool = tool;
        }
    }

    fn insert_menu(modal: &mut Option<Modal>, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        let r = btn(ui, icons::FILE_PLUS, "Insert", false, has_doc, true);
        Popup::menu(&r).show(|ui| {
            if menu_item(ui, icons::FILE_PDF, "From File…", true) {
                out.push(Action::InsertFile);
            }
            if menu_item(ui, icons::FILE, "Blank Page", true) {
                out.push(Action::InsertBlank);
            }
            if menu_item(ui, icons::FILES, "Blank Pages…", true) {
                *modal = Some(Modal::X(Dlg::InsertBlank { count: 1, after: true, size: 0 }));
            }
            ui.separator();
            if menu_item(ui, icons::IMAGE, "From Image File…", true) {
                if let Some(f) = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg"]).pick_file() {
                    out.push(Action::X(Cmd::InsertImageFile(f)));
                }
            }
            if menu_item(ui, icons::CLIPBOARD, "From Clipboard", true) {
                out.push(Action::X(Cmd::InsertFromClipboard));
            }
            if menu_item(ui, icons::SCAN, "From Scanner…", true) {
                out.push(Action::X(Cmd::InsertFromScanner));
            }
        });
    }

    fn rotate_menu(modal: &mut Option<Modal>, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        let r = btn(ui, icons::ROTATE_RIGHT, "Rotate", false, has_doc, true);
        Popup::menu(&r).show(|ui| {
            if menu_item(ui, icons::ROTATE_LEFT, "Rotate Left", true) {
                out.push(Action::Rotate { all: false, cw: false });
            }
            if menu_item(ui, icons::ROTATE_RIGHT, "Rotate Right", true) {
                out.push(Action::Rotate { all: false, cw: true });
            }
            ui.separator();
            if menu_item(ui, icons::STACK, "Advanced Rotate…", true) {
                *modal = Some(Modal::X(Dlg::RotatePages { range: String::new(), subset: 0, cw: true }));
            }
            ui.separator();
            if menu_item(ui, icons::ROTATE_LEFT, "Temporarily Rotate Left", true) {
                out.push(Action::X(Cmd::RotateView(false)));
            }
            if menu_item(ui, icons::ROTATE_RIGHT, "Temporarily Rotate Right", true) {
                out.push(Action::X(Cmd::RotateView(true)));
            }
        });
    }

    fn to_image_menu(ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        let r = btn(ui, icons::FILE_IMAGE, "To Image", false, has_doc, true);
        Popup::menu(&r).show(|ui| {
            if menu_item(ui, icons::FILE_IMAGE, "Current Page (PNG)…", true) {
                out.push(Action::ExportPng { all: false });
            }
            if menu_item(ui, icons::STACK, "All Pages (PNG)…", true) {
                out.push(Action::ExportPng { all: true });
            }
        });
    }

    fn extract_button(&mut self, ui: &mut Ui, has_doc: bool) {
        if btn(ui, icons::EXTRACT, "Extract", false, has_doc, false).on_hover_text("Save pages as a new PDF").clicked() {
            let t = &self.tabs[self.active];
            self.modal = Some(Modal::Extract { from: t.current + 1, to: t.current + 1 });
        }
    }

    /// Nitro's Delete Pages dialog (range, even/odd).
    fn delete_button(&mut self, ui: &mut Ui, has_doc: bool) {
        if btn(ui, icons::TRASH, "Delete", false, has_doc, false).on_hover_text("Delete pages").clicked() {
            let cur = self.tabs.get(self.active).map_or(1, |t| t.current + 1);
            self.open_dlg(Dlg::DeletePages { range: cur.to_string(), subset: 0 });
        }
    }

    fn home_tab(&mut self, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        group(ui, "Tools", |ui| {
            col(ui, |ui| {
                self.tool(ui, Tool::Hand, icons::HAND, "Hand", true);
                self.tool(ui, Tool::EditText, icons::PENCIL_LINE, "Edit", has_doc);
            });
            col(ui, |ui| {
                self.tool(ui, Tool::Select, icons::CURSOR_TEXT, "Select", has_doc);
                self.tool(ui, Tool::AddText, icons::TEXT_T, "Type Text", has_doc);
            });
            col(ui, |ui| {
                self.tool(ui, Tool::Sign, icons::SIGNATURE, "Quick Sign", has_doc);
            });
        });
        group(ui, "Create", |ui| {
            col(ui, |ui| {
                Self::create_menu(ui, out);
                if btn(ui, icons::FILES, "Combine", false, true, false).on_hover_text("Combine files into one PDF").clicked() {
                    out.push(Action::Combine);
                }
            });
        });
        group(ui, "Convert", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::FILE_DOC, "To Word", false, has_doc, false).clicked() {
                    out.push(Action::PdfToWord);
                }
                if btn(ui, icons::FILE_XLS, "To Excel", false, has_doc, false).clicked() {
                    out.push(Action::X(Cmd::ToExcel));
                }
            });
        });
        group(ui, "Review & Page Layout", |ui| {
            col(ui, |ui| {
                Self::insert_menu(&mut self.modal, ui, has_doc, out);
                self.tool(ui, Tool::Highlight, icons::HIGHLIGHTER, "Highlight", has_doc);
            });
            col(ui, |ui| {
                Self::rotate_menu(&mut self.modal, ui, has_doc, out);
                self.extract_button(ui, has_doc);
            });
            col(ui, |ui| {
                self.delete_button(ui, has_doc);
            });
        });
        group(ui, "Document", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::SEARCH, "Search", false, has_doc, false).on_hover_text(shortcut("F")).clicked() {
                    self.open_search();
                }
                Self::zoom_menu(ui, has_doc, out);
            });
        });
    }

    fn create_menu(ui: &mut Ui, out: &mut Vec<Action>) {
        let r = btn(ui, icons::FILE_PDF, "PDF", false, true, true);
        Popup::menu(&r).show(|ui| {
            if menu_item(ui, icons::FILE_DOC, "From Office File…", true) {
                out.push(Action::OfficeToPdf);
            }
            if menu_item(ui, icons::IMAGES, "From Images…", true) {
                out.push(Action::FromImages);
            }
            if menu_item(ui, icons::FILES, "From Multiple Files…", true) {
                out.push(Action::Combine);
            }
            if menu_item(ui, icons::ARCHIVE, "Portfolio…", true) {
                out.push(Action::X(Cmd::Portfolio));
            }
            if menu_item(ui, icons::FILE, &format!("Blank Document ({})", shortcut("N")), true) {
                out.push(Action::NewBlank);
            }
        });
    }

    fn zoom_menu(ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        let r = btn(ui, icons::ZOOM_IN, "Zoom", false, has_doc, true);
        Popup::menu(&r).show(|ui| {
            if menu_item(ui, icons::ZOOM_IN, &format!("Zoom In ({})", shortcut("+")), true) {
                out.push(Action::Zoom(1.25));
            }
            if menu_item(ui, icons::ZOOM_OUT, &format!("Zoom Out ({})", shortcut("-")), true) {
                out.push(Action::Zoom(0.8));
            }
            ui.separator();
            if menu_item(ui, icons::FIT_WIDTH, &format!("Fit Width ({})", shortcut("2")), true) {
                out.push(Action::FitWidth);
            }
            if menu_item(ui, icons::FIT_PAGE, &format!("Fit Page ({})", shortcut("1")), true) {
                out.push(Action::FitPage);
            }
            if menu_item(ui, icons::FILE, &format!("Actual Size ({})", shortcut("0")), true) {
                out.push(Action::ZoomTo(1.0));
            }
        });
    }

    fn convert_tab(&mut self, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        group(ui, "Tools", |ui| {
            col(ui, |ui| {
                self.tool(ui, Tool::Hand, icons::HAND, "Hand", true);
                self.tool(ui, Tool::EditText, icons::PENCIL_LINE, "Edit", has_doc);
            });
        });
        group(ui, "Convert PDF", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::FILE_DOC, "To Word", false, has_doc, false).on_hover_text("Microsoft Word (.docx)").clicked() {
                    out.push(Action::PdfToWord);
                }
                if btn(ui, icons::FILE_PPT, "To PowerPoint", false, has_doc, false).on_hover_text("One slide per page (.pptx)").clicked() {
                    out.push(Action::X(Cmd::ToPowerPoint));
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::FILE_XLS, "To Excel", false, has_doc, false).on_hover_text("Rows and columns of each page (.xlsx)").clicked() {
                    out.push(Action::X(Cmd::ToExcel));
                }
                Self::to_image_menu(ui, has_doc, out);
            });
            col(ui, |ui| {
                if btn(ui, icons::ARTICLE, "To Rich Text", false, has_doc, false).clicked() {
                    out.push(Action::X(Cmd::ToRtf));
                }
                if btn(ui, icons::FILE_TEXT, "To Plain Text", false, has_doc, false).clicked() {
                    out.push(Action::ExportText);
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::SEAL, "To PDF/A", false, has_doc, false).on_hover_text("Archival PDF/A-2b copy").clicked() {
                    out.push(Action::X(Cmd::ToPdfA));
                }
            });
        });
        group(ui, "Extract", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::IMAGES, "Extract Images", false, has_doc, false).on_hover_text("Save every image as PNG").clicked() {
                    out.push(Action::ExtractImages);
                }
                self.tool(ui, Tool::TableExtract, icons::TABLE, "Table Extract", has_doc);
            });
            col(ui, |ui| {
                if btn(ui, icons::FILE_CSV, "Form Extract", false, true, false).on_hover_text("Field values of many forms to one CSV").clicked() {
                    out.push(Action::X(Cmd::FormExtract));
                }
            });
        });
        group(ui, "Create", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::ARCHIVE, "Portfolio", false, true, false).on_hover_text("Bundle files into a PDF portfolio").clicked() {
                    out.push(Action::X(Cmd::Portfolio));
                }
                if btn(ui, icons::FILE_DOC, "From Office", false, true, false).on_hover_text("Word, Excel or PowerPoint file to PDF").clicked() {
                    out.push(Action::OfficeToPdf);
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::IMAGES, "From Images", false, true, false).clicked() {
                    out.push(Action::FromImages);
                }
            });
        });
    }

    fn review_tab(&mut self, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        group(ui, "Tools", |ui| {
            col(ui, |ui| {
                self.tool(ui, Tool::Hand, icons::HAND, "Hand", true);
                self.tool(ui, Tool::EditText, icons::PENCIL_LINE, "Edit", has_doc);
            });
        });
        group(ui, "Comment", |ui| {
            col(ui, |ui| {
                self.tool(ui, Tool::Select, icons::CURSOR_TEXT, "Select", has_doc);
                self.tool(ui, Tool::Callout, icons::CHAT_TEXT, "Call Out", has_doc);
            });
            col(ui, |ui| {
                self.tool(ui, Tool::Highlight, icons::HIGHLIGHTER, "Highlight", has_doc);
                self.tool(ui, Tool::Note, icons::NOTE, "Add Note", has_doc);
            });
            col(ui, |ui| {
                self.tool(ui, Tool::TextBox, icons::TEXTBOX, "Text Box", has_doc);
                self.tool(ui, Tool::Strikeout, icons::STRIKE, "Cross Out", has_doc);
            });
            col(ui, |ui| {
                self.tool(ui, Tool::Underline, icons::UNDERLINE, "Underline", has_doc);
                self.tool(ui, Tool::ReplaceText, icons::TEXT_STRIKE, "Replace", has_doc);
            });
            col(ui, |ui| {
                self.tool(ui, Tool::Squiggly, icons::SQUIGGLY, "Squiggly", has_doc);
            });
        });
        group(ui, "Draw & Insert", |ui| {
            col(ui, |ui| {
                let r = btn(ui, icons::STAMP, "Stamp", self.tool == Tool::Stamp, has_doc, true);
                Popup::menu(&r).show(|ui| {
                    for (i, (label, _)) in extra::STAMPS.iter().enumerate() {
                        if menu_item(ui, icons::STAMP, label, true) {
                            self.choose_stamp(i);
                        }
                    }
                    ui.separator();
                    if menu_item(ui, icons::PENCIL_LINE, "Custom Stamp…", true) {
                        self.open_dlg(Dlg::StampText { text: String::new() });
                    }
                });
                let r = btn(ui, icons::SQUARE, "Shapes", self.tool == Tool::Rect, has_doc, true);
                Popup::menu(&r).show(|ui| {
                    if menu_item(ui, icons::SQUARE, "Rectangle", true) {
                        self.tool = Tool::Rect;
                    }
                });
            });
            col(ui, |ui| {
                let drawing = matches!(self.tool, Tool::Pen | Tool::Eraser);
                let r = btn(ui, icons::PENCIL, "Drawing", drawing, has_doc, true);
                Popup::menu(&r).show(|ui| {
                    if menu_item(ui, icons::PENCIL, "Pencil", true) {
                        self.tool = Tool::Pen;
                    }
                    if menu_item(ui, icons::ERASER, "Delete Comment", true) {
                        self.tool = Tool::Eraser;
                    }
                });
                self.tool(ui, Tool::Image, icons::IMAGE, "Add Image", has_doc);
            });
            col(ui, |ui| {
                let measuring = matches!(self.tool, Tool::Distance | Tool::Area);
                let r = btn(ui, icons::RULER, "Measure", measuring, has_doc, true);
                Popup::menu(&r).show(|ui| {
                    if menu_item(ui, icons::RULER, "Distance", true) {
                        self.tool = Tool::Distance;
                    }
                    if menu_item(ui, icons::SQUARE, "Area and Perimeter", true) {
                        self.tool = Tool::Area;
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Units");
                        for u in extra::Unit::ALL {
                            ui.selectable_value(&mut self.unit, u, u.name());
                        }
                    });
                });
                let r = btn(ui, icons::PAPERCLIP, "Attach Files", self.tool == Tool::Attach, has_doc, true);
                Popup::menu(&r).show(|ui| {
                    if menu_item(ui, icons::PAPERCLIP, "Attach File to Page", true) {
                        self.tool = Tool::Attach;
                    }
                    if menu_item(ui, icons::FILE_ARROW_UP, "Attach File to Document…", true) {
                        out.push(Action::X(Cmd::AddAttachment));
                    }
                });
            });
        });
        group(ui, "Style", |ui| {
            col(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| super::color_ui(ui, &mut self.color));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Line width");
                    ui.add(egui::DragValue::new(&mut self.stroke_width).range(0.5..=12.0).speed(0.1).suffix(" pt"));
                });
            });
        });
        group(ui, "Document", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::SCAN, "OCR", false, has_doc, false).on_hover_text("Recognise text on scanned pages").clicked() {
                    self.open_dlg(Dlg::Ocr { editable: false });
                }
                if btn(ui, icons::GIT_DIFF, "Compare", false, has_doc, false).on_hover_text("Show what changed since an older version").clicked() {
                    out.push(Action::X(Cmd::Compare));
                }
            });
            col(ui, |ui| {
                let hidden = self.tabs.get(self.active).is_some_and(|t| !t.doc.show_annotations);
                if btn(ui, icons::EYE_SLASH, "Hide Comments", hidden, has_doc, false).clicked() {
                    out.push(Action::ToggleComments);
                }
                if btn(ui, icons::SPARKLE, "Summarize", false, has_doc, false).on_hover_text("Key sentences of the document").clicked() {
                    out.push(Action::X(Cmd::Summarize));
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::CHATS, "Migrate", false, has_doc, false).on_hover_text("Import the comments of another version").clicked() {
                    out.push(Action::X(Cmd::ImportComments));
                }
                if btn(ui, icons::STACK_SIMPLE, "Flatten", false, has_doc, false)
                    .on_hover_text("Bake comments and form fields into page content")
                    .clicked()
                {
                    out.push(Action::Flatten);
                }
            });
        });
    }

    fn page_layout_tab(&mut self, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        group(ui, "Pages", |ui| {
            col(ui, |ui| {
                Self::insert_menu(&mut self.modal, ui, has_doc, out);
                self.delete_button(ui, has_doc);
            });
            col(ui, |ui| {
                Self::rotate_menu(&mut self.modal, ui, has_doc, out);
                self.tool(ui, Tool::Crop, icons::CROP, "Crop", has_doc);
            });
            col(ui, |ui| {
                self.extract_button(ui, has_doc);
                if btn(ui, icons::SWAP_PAGES, "Replace", false, has_doc, false).on_hover_text("Replace pages with pages from another PDF").clicked() {
                    self.open_replace_pages();
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::SCISSORS, "Split", false, has_doc, false).clicked() {
                    self.modal = Some(Modal::Split { every: 1 });
                }
                if btn(ui, icons::FILES, "Combine", false, true, false).clicked() {
                    out.push(Action::Combine);
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::ARROW_UP, "Move Up", false, has_doc, false).clicked() {
                    out.push(Action::MovePage(-1));
                }
                if btn(ui, icons::ARROW_DOWN, "Move Down", false, has_doc, false).clicked() {
                    out.push(Action::MovePage(1));
                }
            });
        });
        group(ui, "Page Marks", |ui| {
            col(ui, |ui| {
                let r = btn(ui, icons::HASH, "Header & Footer", false, has_doc, true);
                Popup::menu(&r).show(|ui| {
                    if menu_item(ui, icons::HASH, "Add Header & Footer…", true) {
                        self.modal = Some(Modal::PageNumbers { fmt: "Page {n} of {N}".into(), size: 10.0, top: false });
                    }
                    if menu_item(ui, icons::TRASH, "Remove Header & Footer", true) {
                        out.push(Action::X(Cmd::RemovePagination(vec![Pagination::Header, Pagination::Footer])));
                    }
                });
                let r = btn(ui, icons::DROP, "Watermark", false, has_doc, true);
                Popup::menu(&r).show(|ui| {
                    if menu_item(ui, icons::DROP, "Add Watermark…", true) {
                        self.modal = Some(Modal::Watermark { text: "CONFIDENTIAL".into(), size: 64.0, opacity: 0.25, angle: 45.0 });
                    }
                    if menu_item(ui, icons::TRASH, "Remove Watermark", true) {
                        out.push(Action::X(Cmd::RemovePagination(vec![Pagination::Watermark])));
                    }
                });
            });
            col(ui, |ui| {
                let r = btn(ui, icons::LIST_NUMBERS, "Bates Number", false, has_doc, true);
                Popup::menu(&r).show(|ui| {
                    if menu_item(ui, icons::LIST_NUMBERS, "Add Bates Number…", true) {
                        self.open_dlg(Dlg::Bates { prefix: "ABC".into(), suffix: String::new(), start: 1, digits: 6, corner: crate::engine::Corner::BottomRight, size: 9.0 });
                    }
                    if menu_item(ui, icons::TRASH, "Remove Bates Number", true) {
                        out.push(Action::X(Cmd::RemovePagination(vec![Pagination::Bates])));
                    }
                });
            });
        });
        group(ui, "Navigation", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::BOOKMARK, "Bookmark", false, has_doc, false).on_hover_text("Bookmarks panel: add and edit bookmarks").clicked() {
                    self.side = super::Side::Bookmarks;
                    self.show_side = true;
                }
                self.tool(ui, Tool::Link, icons::LINK, "Link", has_doc);
            });
        });
        group(ui, "Scan", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::FRAME_CORNERS, "Auto De-skew", false, has_doc, false).on_hover_text("Straighten scanned pages").clicked() {
                    self.open_dlg(Dlg::Deskew { all: true });
                }
            });
        });
    }

    fn forms_tab(&mut self, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        group(ui, "Tools", |ui| {
            col(ui, |ui| {
                self.tool(ui, Tool::Hand, icons::HAND, "Hand", true);
                self.tool(ui, Tool::SelectFields, icons::CURSOR_CLICK, "Select Fields", has_doc);
            });
        });
        group(ui, "Form Fields", |ui| {
            for pair in extra::FieldTool::ALL.chunks(2) {
                col(ui, |ui| {
                    for ft in pair {
                        self.tool(ui, Tool::NewField(*ft), ft.icon(), ft.label(), has_doc);
                    }
                });
            }
        });
        group(ui, "Form Design", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::MAGIC_WAND, "Form Create", false, has_doc, false).on_hover_text("Find blanks and boxes and turn them into fields").clicked() {
                    out.push(Action::X(Cmd::FormCreate));
                }
                if btn(ui, icons::CODE, "JavaScript", false, has_doc, false).on_hover_text("Document-level scripts").clicked() {
                    self.open_scripts();
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::CALCULATOR, "Calculation Order", false, has_doc, false).clicked() {
                    self.open_calc_order();
                }
                if btn(ui, icons::ARROWS_DOWN_UP, "Tab Order", false, has_doc, false).clicked() {
                    self.open_dlg(Dlg::TabOrder { order: crate::formx::TabOrder::Row });
                }
            });
        });
        group(ui, "Form Data", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::DOWNLOAD, "Import", false, has_doc, false).on_hover_text("Fill in from XFDF, FDF or CSV").clicked() {
                    out.push(Action::X(Cmd::ImportData));
                }
                if btn(ui, icons::ARROW_CCW, "Reset", false, has_doc, false).on_hover_text("Clear every field").clicked() {
                    out.push(Action::X(Cmd::ResetForm));
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::UPLOAD, "Export", false, has_doc, false).on_hover_text("Save the field values as XFDF, FDF or CSV").clicked() {
                    out.push(Action::X(Cmd::ExportData));
                }
                if btn(ui, icons::STACK_SIMPLE, "Flatten", false, has_doc, false)
                    .on_hover_text("Bake form fields and comments into page content")
                    .clicked()
                {
                    out.push(Action::Flatten);
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::HIGHLIGHTER, "Highlight Fields", self.highlight_fields, has_doc, false).on_hover_text("Tint fillable form fields").clicked() {
                    self.highlight_fields = !self.highlight_fields;
                }
                if btn(ui, icons::INFO, "Fields", false, has_doc, false).on_hover_text("Document properties, including the number of form fields").clicked() {
                    self.modal = Some(Modal::Properties);
                }
            });
        });
    }

    fn share_tab(&mut self, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        group(ui, "Tools", |ui| {
            col(ui, |ui| {
                self.tool(ui, Tool::Hand, icons::HAND, "Hand", true);
                self.tool(ui, Tool::EditText, icons::PENCIL_LINE, "Edit", has_doc);
            });
        });
        group(ui, "Send", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::ENVELOPE, "Email", false, has_doc, false).on_hover_text("New message in your e-mail program with this PDF attached").clicked() {
                    out.push(Action::X(Cmd::Email));
                }
            });
        });
    }

    fn erase_tab(&mut self, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        group(ui, "Mask", |ui| {
            col(ui, |ui| {
                self.tool(ui, Tool::Hand, icons::HAND, "Hand", true);
                self.tool(ui, Tool::EditText, icons::PENCIL_LINE, "Edit", has_doc);
            });
            col(ui, |ui| {
                self.tool(ui, Tool::Whiteout, icons::RECTANGLE, "Whiteout", has_doc);
            });
        });
        let marks = self.tabs.get(self.active).map_or(0, |t| t.doc.redact_marks.len());
        group(ui, "Redact", |ui| {
            col(ui, |ui| {
                self.tool(ui, Tool::Redact, icons::SELECTION, "Mark for Redaction", has_doc);
                if btn(ui, icons::CHECK_CIRCLE, "Apply All Redactions", false, has_doc, false)
                    .on_hover_text("Permanently remove marked content and Redact annotations")
                    .clicked()
                {
                    self.modal = Some(Modal::ConfirmRedact { marks, remove_hidden: true });
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::SEARCH, "Search & Redact", false, has_doc, false)
                    .on_hover_text("Mark every match of the current search for redaction")
                    .clicked()
                {
                    let searched = self.tabs.get(self.active).is_some_and(|t| !t.search.hits.is_empty());
                    if searched {
                        out.push(Action::MarkSearchHits);
                    } else {
                        self.open_search();
                        self.info("Search for the text to redact, then click Search & Redact again");
                    }
                }
                if btn(ui, icons::SELECTION_ALL, "Mark Pages", false, has_doc, false).on_hover_text("Mark the whole current page").clicked() {
                    out.push(Action::MarkPage);
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::STACK, "Repeat Mark Across Pages", false, marks > 0, false).on_hover_text("Mark the same area on every page").clicked() {
                    out.push(Action::X(Cmd::RepeatMark));
                }
                if btn(ui, icons::BROOM, "Remove Metadata", false, has_doc, false)
                    .on_hover_text("Remove metadata, private application data and unused objects")
                    .clicked()
                {
                    self.modal = Some(Modal::ConfirmMetadata);
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::CLOSE, "Clear Marks", false, marks > 0, false).clicked() {
                    out.push(Action::ClearRedactions);
                }
            });
        });
        group(ui, "Smart Tools", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::MAGIC_WAND, "Smart Redact", false, has_doc, false).on_hover_text("Find e-mail addresses, numbers, dates and other sensitive data").clicked() {
                    self.open_smart_redact();
                }
            });
        });
    }

    fn protect_tab(&mut self, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        group(ui, "Secure Document", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::LOCK_KEY, "Password Security", false, has_doc, false)
                    .on_hover_text("Save a copy with an open password and/or permissions")
                    .clicked()
                {
                    self.modal = Some(Self::password_dialog());
                }
                if btn(ui, icons::SLIDERS, "Manage Profiles", false, has_doc, false).on_hover_text("Save password security settings as profiles").clicked() {
                    self.modal = Some(Self::password_dialog());
                }
            });
            col(ui, |ui| {
                if btn(ui, icons::CERTIFICATE, "Certificate Security", false, has_doc, false).on_hover_text("Secure a copy for chosen people's digital IDs").clicked() {
                    self.open_dlg(Dlg::CertSecurity {
                        recipients: Vec::new(),
                        print: crate::security::PrintLevel::HighResolution,
                        changes: crate::security::ChangeLevel::None,
                        copy: true,
                        error: String::new(),
                    });
                }
            });
        });
        group(ui, "Certify Document", |ui| {
            col(ui, |ui| {
                self.tool(ui, Tool::Sign, icons::PEN_NIB, "Sign", has_doc);
                let r = btn(ui, icons::CERTIFICATE, "Certify", self.tool == Tool::Certify, has_doc, true);
                Popup::menu(&r).show(|ui| {
                    for (level, label) in [(1u8, "No changes allowed"), (2, "Form filling and signing allowed"), (3, "Commenting, form filling and signing allowed")] {
                        if menu_item(ui, icons::CERTIFICATE, label, true) {
                            self.certify_level = level;
                            self.tool = Tool::Certify;
                        }
                    }
                });
            });
            col(ui, |ui| {
                if btn(ui, icons::SEAL_CHECK, "Verify", false, has_doc, false).on_hover_text("Check every digital signature").clicked() {
                    out.push(Action::VerifySignatures);
                }
            });
        });
        group(ui, "Identification", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::ID_CARD, "My Digital IDs", false, true, false).on_hover_text("Create a self-signed digital ID").clicked() {
                    self.modal = Some(Modal::NewId { name: engine::whoami(), email: String::new() });
                }
                if btn(ui, icons::USERS, "Trusted Contacts", false, true, false).on_hover_text("Certificates whose signatures you trust").clicked() {
                    self.open_dlg(Dlg::Contacts);
                }
            });
        });
    }

    fn accessibility_tab(&mut self, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        group(ui, "Read", |ui| {
            col(ui, |ui| {
                let r = btn(ui, icons::SPEAKER_HIGH, "Voice Over", false, has_doc, true);
                Popup::menu(&r).show(|ui| {
                    if menu_item(ui, icons::SPEAKER_HIGH, "Read This Page", true) {
                        out.push(Action::X(Cmd::ReadAloud { all: false }));
                    }
                    if menu_item(ui, icons::BOOK, "Read Whole Document", true) {
                        out.push(Action::X(Cmd::ReadAloud { all: true }));
                    }
                });
                let speaking = self.speaker.speaking();
                if btn(ui, icons::SPEAKER_SLASH, "Stop Reading", false, speaking, false).clicked() {
                    out.push(Action::X(Cmd::StopReading));
                }
            });
        });
        group(ui, "Tags", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::TAG, "Auto Tag", false, has_doc, false).on_hover_text("Add structure tags for screen readers").clicked() {
                    out.push(Action::X(Cmd::AutoTag));
                }
                if btn(ui, icons::SWAP_PAGES, "Role Map", false, has_doc, false).on_hover_text("Map custom tags to standard ones").clicked() {
                    self.open_role_map();
                }
            });
            col(ui, |ui| {
                self.tool(ui, Tool::CreateTag, icons::TAG, "Create Tag", has_doc);
            });
        });
        group(ui, "Fonts", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::TEXT_T, "Embed Fonts", false, has_doc, false).on_hover_text("Embed every font so the document looks the same everywhere").clicked() {
                    out.push(Action::X(Cmd::EmbedFonts));
                }
            });
        });
    }

    fn smart_tools_tab(&mut self, ui: &mut Ui, has_doc: bool, out: &mut Vec<Action>) {
        group(ui, "Smart Tools", |ui| {
            col(ui, |ui| {
                if btn(ui, icons::MAGIC_WAND, "Smart Redact", false, has_doc, false).on_hover_text("Find sensitive data to redact").clicked() {
                    self.open_smart_redact();
                }
                if btn(ui, icons::SPARKLE, "Summarize", false, has_doc, false).on_hover_text("Key sentences of the document").clicked() {
                    out.push(Action::X(Cmd::Summarize));
                }
            });
        });
    }

    /// File backstage: commands on the left, recent documents on the right.
    /// Any command returns to the Home tab.
    pub(super) fn backstage_ui(&mut self, ui: &mut Ui) {
        let has_doc = !self.tabs.is_empty();
        let mut out: Vec<Action> = Vec::new();
        let mut leave = ui.input(|i| i.key_pressed(egui::Key::Escape));
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(240.0);
                ui.add_space(12.0);
                let item = |ui: &mut Ui, icon: &str, label: &str, enabled: bool| -> bool {
                    ui.add_enabled(
                        enabled,
                        egui::Button::new(RichText::new(format!("{icon}    {label}")).size(15.0)).frame(false).min_size(Vec2::new(230.0, 38.0)),
                    )
                    .clicked()
                };
                if item(ui, icons::CARET_LEFT, "Back", true) {
                    leave = true;
                }
                ui.separator();
                if item(ui, icons::FILE, "New", true) {
                    out.push(Action::NewBlank);
                }
                if item(ui, icons::FOLDER_OPEN, "Open…", true) {
                    out.push(Action::Open);
                }
                if item(ui, icons::SAVE, "Save", has_doc) {
                    out.push(Action::Save);
                }
                if item(ui, icons::SAVE, &format!("Save As…   {}", platform::shortcut_shift("S")), has_doc) {
                    out.push(Action::SaveAs);
                }
                if item(ui, icons::PRINTER, "Print…", has_doc) {
                    out.push(Action::Print);
                }
                ui.separator();
                if item(ui, icons::FILE_DOC, "Create from Office…", true) {
                    out.push(Action::OfficeToPdf);
                }
                if item(ui, icons::IMAGES, "Create from Images…", true) {
                    out.push(Action::FromImages);
                }
                if item(ui, icons::FILES, "Combine Files…", true) {
                    out.push(Action::Combine);
                }
                ui.separator();
                if item(ui, icons::INFO, "Document Properties", has_doc) {
                    self.modal = Some(Modal::Properties);
                    leave = true;
                }
                if item(ui, icons::CLOSE, "Close", has_doc) {
                    out.push(Action::CloseTab(self.active));
                }
                if item(ui, icons::SIGN_OUT, "Exit", true) {
                    out.push(Action::Exit);
                }
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.add_space(16.0);
                ui.heading(RichText::new(format!("{}  Recent Documents", icons::RECENT)).size(20.0));
                ui.add_space(10.0);
                if self.recent.is_empty() {
                    ui.weak("Files you open appear here.");
                }
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for p in self.recent.clone() {
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let dir = p.parent().map(|d| d.display().to_string()).unwrap_or_default();
                        let r = ui.add_enabled(
                            p.exists(),
                            egui::Button::new(RichText::new(format!("{}  {name}\n      {dir}", icons::FILE_PDF)))
                                .frame(false)
                                .min_size(Vec2::new(ui.available_width().min(720.0), 42.0)),
                        );
                        if r.clicked() {
                            out.push(Action::OpenPath(p.clone(), None));
                        }
                    }
                });
            });
        });
        if leave || !out.is_empty() {
            self.ribbon = Ribbon::Home;
        }
        self.actions.extend(out);
    }
}
