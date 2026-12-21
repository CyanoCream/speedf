//! Nitro Pro-style panes around the page: browser-like document tabs, the
//! thin navigation rail on the left with its collapsible panel (Pages,
//! Search, Bookmarks, Comments), and the status bar with centred page
//! navigation and the zoom slider on the right.

use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2};

use super::ribbon::ACCENT;
use super::extra::{Cmd, ViewMode};
use super::{shortcut, thumbnails_ui, Action, App, Side};
use crate::icons;

/// Width of the icon rail at the left edge, as in Nitro.
pub const RAIL_W: f32 = 28.0;

impl App {
    /// Browser-like document tabs on a tinted strip.
    pub(super) fn doc_tabs_ui(&mut self, ui: &mut Ui) {
        let mut close = None;
        ui.horizontal(|ui| {
            ui.set_height(30.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.add_space(4.0);
            for (i, t) in self.tabs.iter().enumerate() {
                let selected = i == self.active;
                let name = std::path::Path::new(&t.doc.title)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| t.doc.title.clone());
                let label = if t.doc.dirty { format!("{name} •") } else { name };
                let font = FontId::proportional(12.5);
                let text_w = ui.painter().layout_no_wrap(label.clone(), font.clone(), Color32::WHITE).size().x;
                let w = (text_w + 58.0).clamp(110.0, 240.0);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
                let v = ui.visuals();
                let p = ui.painter();
                if selected {
                    p.rect_filled(rect, egui::CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, v.panel_fill);
                    p.line_segment([rect.left_top(), rect.right_top()], Stroke::new(2.0, ACCENT));
                } else if resp.hovered() {
                    p.rect_filled(rect, 4.0, v.widgets.hovered.weak_bg_fill);
                }
                let color = if selected { v.strong_text_color() } else { v.text_color() };
                p.text(egui::pos2(rect.left() + 16.0, rect.center().y), Align2::CENTER_CENTER, icons::FILE, FontId::proportional(14.0), color);
                let text_rect = Rect::from_min_max(egui::pos2(rect.left() + 28.0, rect.top()), egui::pos2(rect.right() - 24.0, rect.bottom()));
                p.with_clip_rect(text_rect).text(egui::pos2(text_rect.left(), rect.center().y), Align2::LEFT_CENTER, &label, font, color);
                let x_rect = Rect::from_center_size(egui::pos2(rect.right() - 13.0, rect.center().y), Vec2::splat(18.0));
                let x_resp = ui.interact(x_rect, ui.make_persistent_id(("close-tab", i)), Sense::click());
                if x_resp.hovered() {
                    ui.painter().rect_filled(x_rect, 3.0, v.widgets.hovered.bg_fill);
                }
                ui.painter().text(x_rect.center(), Align2::CENTER_CENTER, icons::CLOSE, FontId::proportional(12.0), color);
                x_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Close {label}")));
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &label));
                if x_resp.on_hover_text(format!("Close ({})", shortcut("W"))).clicked() {
                    close = Some(i);
                } else if resp.clicked() {
                    self.active = i;
                }
            }
            ui.add_space(4.0);
            if ui
                .add(egui::Button::new(RichText::new(icons::PLUS).size(14.0)).frame(false))
                .on_hover_text(format!("Open ({})", shortcut("O")))
                .clicked()
            {
                self.actions.push(Action::Open);
            }
        });
        if let Some(i) = close {
            self.actions.push(Action::CloseTab(i));
        }
    }

    /// Thin icon rail; each icon opens (or closes) its navigation panel.
    pub(super) fn nav_rail_ui(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(6.0);
            for (side, icon, tip) in [
                (Side::Pages, icons::STACK, "Pages"),
                (Side::Search, icons::SEARCH, "Search"),
                (Side::Bookmarks, icons::BOOKMARK, "Bookmarks"),
                (Side::Comments, icons::NOTE, "Comments"),
                (Side::Attachments, icons::PAPERCLIP, "Attachments"),
            ] {
                let on = self.show_side && self.side == side;
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(RAIL_W - 6.0, 30.0), Sense::click());
                let v = ui.visuals();
                if on {
                    ui.painter().rect_filled(rect, 4.0, ACCENT.gamma_multiply(if v.dark_mode { 0.3 } else { 0.14 }));
                    ui.painter().line_segment([rect.left_top() + Vec2::new(0.0, 6.0), rect.left_bottom() - Vec2::new(0.0, 6.0)], Stroke::new(2.0, ACCENT));
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 4.0, v.widgets.hovered.weak_bg_fill);
                }
                let color = if on { ACCENT } else { v.text_color() };
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, FontId::proportional(17.0), color);
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, tip));
                if resp.on_hover_text(tip).clicked() {
                    if on {
                        self.show_side = false;
                    } else {
                        self.side = side;
                        self.show_side = true;
                        if side == Side::Search {
                            if let Some(t) = self.tab() {
                                t.search.focus = true;
                            }
                        }
                    }
                }
            }
        });
    }

    /// The open navigation panel.
    pub(super) fn side_ui(&mut self, ui: &mut Ui) {
        let title = match self.side {
            Side::Pages => "Pages",
            Side::Search => "Search",
            Side::Bookmarks => "Bookmarks",
            Side::Comments => "Comments",
            Side::Attachments => "Attachments",
        };
        ui.horizontal(|ui| {
            ui.add_space(2.0);
            ui.strong(title);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new(icons::CLOSE).size(13.0)).frame(false)).on_hover_text("Close panel").clicked() {
                    self.show_side = false;
                }
            });
        });
        ui.separator();
        if self.tabs.is_empty() {
            ui.weak("No document");
            return;
        }
        match self.side {
            Side::Bookmarks => return self.bookmarks_panel(ui),
            Side::Attachments => return self.attachments_panel(ui),
            _ => {}
        }
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        match self.side {
            Side::Pages => thumbnails_ui(ui, t, &mut self.actions),
            Side::Search => {
                let s = &mut t.search;
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut s.query).hint_text("Find in document").desired_width(ui.available_width() - 36.0));
                    if s.focus {
                        r.request_focus();
                        s.focus = false;
                    }
                    let go_r = ui.add(egui::Button::new(RichText::new(icons::SEARCH).size(15.0))).on_hover_text("Search (Enter)");
                    go_r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Run search"));
                    let go = go_r.clicked();
                    if go || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                        self.actions.push(Action::Search);
                    }
                });
                ui.checkbox(&mut s.match_case, "Match case");
                ui.checkbox(&mut s.whole_word, "Whole words only");
                ui.checkbox(&mut s.include_comments, "Include comments");
                ui.add_space(4.0);
                let n = s.hits.len();
                ui.horizontal(|ui| {
                    ui.label(if n == 0 { "No results".to_string() } else { format!("{} of {n} results", s.current + 1) });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(n > 0, egui::Button::new(RichText::new(icons::CARET_RIGHT).size(13.0))).on_hover_text("Next (F3)").clicked() {
                            self.actions.push(Action::SearchStep(1));
                        }
                        if ui.add_enabled(n > 0, egui::Button::new(RichText::new(icons::CARET_LEFT).size(13.0))).on_hover_text("Previous (Shift+F3)").clicked() {
                            self.actions.push(Action::SearchStep(-1));
                        }
                    });
                });
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for (i, hit) in s.hits.iter().enumerate() {
                        let snippet = s.snippets.get(i).map(String::as_str).unwrap_or("");
                        let label = if snippet.is_empty() { format!("Page {}  ·  result {}", hit.page + 1, i + 1) } else { format!("Page {}:  {snippet}", hit.page + 1) };
                        if ui.selectable_label(i == s.current, label).clicked() {
                            self.actions.push(Action::SearchStep(i as i32 - s.current as i32));
                        }
                    }
                });
            }
            Side::Bookmarks | Side::Attachments => {}
            Side::Comments => {
                t.refresh_comments();
                if t.comments.is_empty() {
                    ui.weak("No comments.");
                }
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for c in &t.comments {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                if ui.link(format!("Page {} · {}", c.page + 1, c.kind)).clicked() {
                                    self.actions.push(Action::GoPage(c.page));
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.add(egui::Button::new(RichText::new(icons::TRASH).size(13.0)).frame(false)).on_hover_text("Delete").clicked() {
                                        self.actions.push(Action::DeleteAnnot(c.page, c.index));
                                    }
                                });
                            });
                            if !c.contents.is_empty() {
                                ui.label(&c.contents);
                            }
                        });
                    }
                });
            }
        }
    }

    /// Status bar: messages on the left, page navigation in the centre,
    /// zoom on the right, as in Nitro.
    pub(super) fn status_ui(&mut self, ui: &mut Ui) {
        let (full, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
        let center = Rect::from_center_size(full.center(), Vec2::new(250.0, full.height()));
        let right = Rect::from_min_max(egui::pos2(full.right() - 430.0, full.top()), full.max);
        let left = Rect::from_min_max(full.min, egui::pos2(center.left() - 8.0, full.bottom()));

        // Left: background jobs, then the latest message or the tool hint.
        ui.scope_builder(UiBuilder::new().max_rect(left).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.set_clip_rect(left);
            ui.add_space(6.0);
            for j in &self.jobs {
                ui.spinner();
                ui.label(format!("{}…", j.label));
            }
            match &self.status {
                Some(st) if st.at.elapsed() < std::time::Duration::from_secs(8) => {
                    let c = if st.error { Color32::from_rgb(230, 80, 60) } else { ui.visuals().text_color() };
                    ui.label(RichText::new(&st.text).color(c));
                }
                _ => {
                    ui.weak(self.tool.hint());
                }
            }
        });

        let current_mode = self.view_mode;
        let mut view_cmd = None;
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let n = t.doc.page_count();
        let mut go = None;
        ui.scope_builder(UiBuilder::new().max_rect(center).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let nav = |ui: &mut Ui, icon: &str, tip: &str, enabled: bool| {
                ui.add_enabled(enabled, egui::Button::new(RichText::new(icon).size(14.0)).frame(false)).on_hover_text(tip).clicked()
            };
            if nav(ui, icons::FIRST, "First page (Home)", t.current > 0) {
                go = Some(0);
            }
            if nav(ui, icons::CARET_LEFT, "Previous page", t.current > 0) {
                go = Some(t.current.saturating_sub(1));
            }
            let r = ui.add(egui::TextEdit::singleline(&mut t.page_input).desired_width(34.0));
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Ok(p) = t.page_input.trim().parse::<usize>() {
                    go = Some(p.saturating_sub(1));
                }
            }
            ui.label(format!("OF {n}"));
            if nav(ui, icons::CARET_RIGHT, "Next page", t.current + 1 < n) {
                go = Some(t.current + 1);
            }
            if nav(ui, icons::LAST, "Last page (End)", t.current + 1 < n) {
                go = Some(n.saturating_sub(1));
            }
        });

        ui.scope_builder(UiBuilder::new().max_rect(right).layout(Layout::right_to_left(Align::Center)), |ui| {
            ui.add_space(8.0);
            let mut pct = t.zoom * 100.0;
            let changed_text = ui.add(egui::DragValue::new(&mut pct).range(10.0..=800.0).suffix("%").speed(1.0)).changed();
            if ui.add(egui::Button::new(RichText::new(icons::PLUS).size(13.0)).frame(false)).on_hover_text("Zoom in").clicked() {
                pct *= 1.25;
            }
            ui.spacing_mut().slider_width = 110.0;
            let changed_slider = ui
                .add(egui::Slider::new(&mut pct, 10.0..=800.0).logarithmic(true).show_value(false))
                .changed();
            if ui.add(egui::Button::new(RichText::new(icons::ZOOM_OUT).size(13.0)).frame(false)).on_hover_text("Zoom out").clicked() {
                pct *= 0.8;
            }
            if changed_text || changed_slider || (pct - t.zoom * 100.0).abs() > 0.01 {
                t.set_zoom(pct / 100.0);
            }
            ui.add_space(10.0);
            // Page display, as in Nitro's status bar.
            let view = |ui: &mut Ui, icon: &str, tip: &str, on: bool| {
                let r = ui.add(egui::Button::new(RichText::new(icon).size(14.0).color(if on { ACCENT } else { ui.visuals().text_color() })).frame(false)).on_hover_text(tip);
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, tip));
                r.clicked()
            };
            if view(ui, icons::ROTATE_RIGHT, "Temporarily rotate view (not saved)", false) {
                view_cmd = Some(Cmd::RotateView(true));
            }
            if view(ui, icons::PRESENTATION, "Presentation (Esc to leave)", false) {
                view_cmd = Some(Cmd::Presentation);
            }
            if view(ui, icons::CORNERS_OUT, "Full Screen (Esc to leave)", false) {
                view_cmd = Some(Cmd::FullScreen);
            }
            for (mode, icon) in [(ViewMode::FacingContinuous, icons::BOOK), (ViewMode::Facing, icons::BOOK_OPEN), (ViewMode::Continuous, icons::ROWS), (ViewMode::SinglePage, icons::FILE)] {
                if view(ui, icon, mode.label(), current_mode == mode) {
                    view_cmd = Some(Cmd::View(mode));
                }
            }
        });
        if let Some(p) = go {
            self.actions.push(Action::GoPage(p));
        }
        if let Some(c) = view_cmd {
            self.actions.push(Action::X(c));
        }
    }
}
