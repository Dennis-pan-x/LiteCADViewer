use crate::{DrawingTab, Viewer, theme};
use egui::{Button, Color32, Key, RichText};
use std::{path::PathBuf, time::Instant};

impl Viewer {
    fn activate(&mut self, ctx: &egui::Context, index: usize) {
        self.active = index;
        self.reveal = true;
        let title = self.tabs[index]
            .source
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|name| format!("{} — LiteCADViewer", name.to_string_lossy()))
            .unwrap_or_else(|| "LiteCADViewer".into());
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        ctx.request_repaint();
    }

    pub(super) fn open_paths(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let mut target = None;
        for path in paths.into_iter().filter(|p| !p.as_os_str().is_empty()) {
            let path = std::path::absolute(&path).unwrap_or(path);
            if let Some(index) = self.tabs.iter().position(|tab| tab.source.as_ref().is_some_and(|p| same_path(p, &path))) {
                let tab = &mut self.tabs[index];
                if !tab.loaded && !tab.loading {
                    tab.queue_open(path);
                }
                target = Some(index);
                continue;
            }
            let index = if self.tabs[self.active].source.is_none() {
                self.active
            } else {
                let mut tab = DrawingTab::new(ctx, self.device.clone(), Instant::now(), false);
                tab.dark = self.tabs[self.active].dark;
                tab.use_gpu = self.tabs[self.active].use_gpu;
                self.tabs.push(tab);
                self.tabs.len() - 1
            };
            self.tabs[index].queue_open(path);
            target = Some(index);
        }
        if let Some(index) = target {
            self.activate(ctx, index);
        }
    }

    // Bound peak parsing work when a whole selection is dropped at once.
    pub(super) fn start_pending(&mut self) {
        // Shared-memory adapters compete with DWG decoding for system RAM.
        let limit: usize = if self.shared_memory || !self.tabs[self.active].use_gpu { 1 } else { 2 };
        let mut available = limit.saturating_sub(self.tabs.iter().filter(|tab| tab.loading && !tab.loaded).count());
        let order = std::iter::once(self.active).chain((0..self.tabs.len()).filter(|index| *index != self.active));
        for index in order {
            if available == 0 {
                break;
            }
            let tab = &mut self.tabs[index];
            if tab.queued {
                tab.begin_open();
                available -= 1;
            }
        }
    }

    pub(super) fn pick_open(&mut self, ctx: &egui::Context) {
        if let Some(files) = rfd::FileDialog::new().add_filter("CAD drawings", &["dwg", "dxf", "dwt"]).pick_files() {
            self.open_paths(ctx, files);
        }
    }

    fn close_tab(&mut self, ctx: &egui::Context, index: usize) {
        if self.tabs.len() == 1 {
            let mut empty = DrawingTab::new(ctx, self.device.clone(), Instant::now(), false);
            empty.dark = self.tabs[0].dark;
            empty.use_gpu = self.tabs[0].use_gpu;
            self.tabs[0] = empty;
        } else {
            self.tabs.remove(index);
            if index < self.active || self.active == self.tabs.len() {
                self.active -= 1;
            }
        }
        self.activate(ctx, self.active);
    }

    pub(super) fn shortcuts(&mut self, ctx: &egui::Context) {
        let (open, close, cycle, reverse) = ctx.input(|i| {
            let command = i.modifiers.command;
            (command && i.key_pressed(Key::O), command && i.key_pressed(Key::W), command && i.key_pressed(Key::Tab), i.modifiers.shift)
        });
        if open {
            self.pick_open(ctx);
        } else if close && self.tabs[self.active].source.is_some() {
            self.close_tab(ctx, self.active);
        } else if cycle && self.tabs.len() > 1 {
            let count = self.tabs.len();
            let step = if reverse { count - 1 } else { 1 };
            self.activate(ctx, (self.active + step) % count);
        }
    }

    pub(super) fn tab_bar(&mut self, ui: &mut egui::Ui) {
        let mut select = None;
        let mut close = None;
        let mut open = false;
        ui.horizontal(|ui| {
            let current = &self.tabs[self.active];
            ui.small("Read-only 2D preview").on_hover_text("SHX fonts, custom objects and 3D may display differently.");
            if !current.notes.is_empty() {
                ui.menu_button(RichText::new(format!("Read notes ({})", current.notes.len())).small().color(theme::WARN), |ui| {
                    ui.set_max_width(420.0);
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        for note in &current.notes {
                            ui.label(note);
                        }
                    });
                });
            }
            ui.separator();
            if current.source.is_none() {
                ui.label(RichText::new("Drop DWG / DXF / DWT drawings here").small().color(theme::TEXT_DIM));
                return;
            }
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.style_mut().always_scroll_the_only_direction = true;
            let width = (ui.available_width() - 32.0).max(100.0);
            // A newly loaded file may add a notes button and narrow the strip.
            let reveal = self.reveal || self.strip_width != width;
            self.strip_width = width;
            let tab_width = (width / self.tabs.len() as f32 - 3.0).clamp(125.0, 202.0);
            egui::ScrollArea::horizontal()
                .id_salt("drawing-tabs")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .max_width(width)
                .max_height(24.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (index, tab) in self.tabs.iter().enumerate() {
                            let Some(path) = &tab.source else { continue };
                            let active = self.active == index;
                            let title = path.file_name().unwrap_or_default().to_string_lossy();
                            let color = if active { Color32::WHITE } else { theme::TEXT };
                            let fill = if active { theme::TAB_ACTIVE } else { theme::CHROME_DARK };
                            let response = egui::Frame::new()
                                .fill(fill)
                                .corner_radius(4)
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    let label = Button::new(RichText::new(title).small().color(color)).truncate().frame_when_inactive(false);
                                    let name = ui.add_sized([tab_width - 24.0, 24.0], label).on_hover_text(path.display().to_string());
                                    if name.clicked() {
                                        select = Some(index);
                                    }
                                    let cross = ui
                                        .add_sized([24.0, 24.0], Button::new("×").frame_when_inactive(false))
                                        .on_hover_text("Close drawing (Ctrl+W)");
                                    if cross.clicked() || name.middle_clicked() || cross.middle_clicked() {
                                        close = Some(index);
                                    }
                                })
                                .response;
                            if active {
                                let rect = response.rect;
                                ui.painter().hline(rect.x_range().shrink(3.0), rect.bottom() - 1.0, (2.0, theme::ICON_ACCENT));
                                if reveal {
                                    response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
                                }
                            }
                        }
                    });
                });
            open = ui.add_sized([24.0, 24.0], Button::new("+").frame_when_inactive(false)).on_hover_text("Open drawings (Ctrl+O)").clicked();
        });
        self.reveal = false;
        if let Some(index) = close {
            self.close_tab(ui.ctx(), index);
        } else if let Some(index) = select {
            self.activate(ui.ctx(), index);
        } else if open {
            self.pick_open(ui.ctx());
        }
    }
}

fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b || (cfg!(windows) && a.as_os_str().eq_ignore_ascii_case(b.as_os_str()))
}
