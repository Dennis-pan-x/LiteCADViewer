#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo, clippy::unimplemented, clippy::unreachable)]
mod camera;
mod diagnostics;
mod document;
mod gpu_view;
mod icons;
#[cfg(windows)]
mod instance;
mod tabs;
mod theme;
mod worker;

use cadcraft_geom::{Bounds2, Vec2};
use cadcraft_render::raster::View;
use cadcraft_render_wgpu as gpu;
use camera::Camera;
use egui::{Color32, Pos2, Rect, Vec2 as ScreenVec};
use icons::Icon;
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, Sender},
    time::{Duration, Instant},
};
use worker::{Event, Job, Task};

struct DrawingTab {
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    jobs: Sender<Task>,
    events: Receiver<Event>,
    generation: u64,
    camera: Camera,
    bounds: Bounds2,
    layers: Vec<(String, bool)>,
    layouts: Vec<String>,
    layout: String,
    texture: Option<egui::TextureHandle>,
    image_view: Option<View>,
    moving_until: Option<Instant>,
    desired: Option<View>,
    inflight: bool,
    source: Option<PathBuf>,
    status: String,
    notes: Vec<String>,
    queued: bool,
    loading: bool,
    loaded: bool,
    dark: bool,
    show_layers: bool,
    layer_filter: String,
    fit: bool,
    dirty: bool,
    measuring: bool,
    point: Option<Vec2>,
    distance: Option<f64>,
    last_size: [u32; 2],
    density: f32,
    use_gpu: bool,
    gpu_available: bool,
    gpu_slot: gpu::MeshSlot,
    gpu_cache: Option<gpu_view::Cache>,
    gpu_key: u64,
    diagnostics: diagnostics::Diagnostics,
}

impl DrawingTab {
    fn new(ctx: &egui::Context, device: Option<egui_wgpu::wgpu::Device>, started: Instant, benchmark: bool) -> Self {
        let gpu_available = device.is_some();
        let (jobs, events, cancel) = worker::spawn(ctx.clone(), device);
        Self {
            jobs,
            events,
            cancel,
            generation: 0,
            camera: Camera::default(),
            bounds: Bounds2::EMPTY,
            layers: vec![],
            layouts: vec![],
            layout: String::new(),
            texture: None,
            image_view: None,
            moving_until: None,
            desired: None,
            inflight: false,
            source: None,
            status: "Ready".into(),
            notes: vec![],
            queued: false,
            loading: false,
            loaded: false,
            dark: true,
            show_layers: false,
            layer_filter: String::new(),
            fit: true,
            dirty: true,
            measuring: false,
            point: None,
            distance: None,
            last_size: [0, 0],
            density: 1.0,
            use_gpu: gpu_available,
            gpu_available,
            gpu_slot: std::sync::Arc::new(std::sync::Mutex::new(None)),
            gpu_cache: None,
            gpu_key: 0,
            diagnostics: diagnostics::Diagnostics::new(started, benchmark),
        }
    }
    fn send(&mut self, job: Job) {
        match &job {
            Job::Render(..) => self.diagnostics.raster_jobs += 1,
            Job::Mesh(..) => self.diagnostics.mesh_jobs += 1,
            _ => {}
        }
        if matches!(job, Job::Open(..) | Job::Space(..)) {
            self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            self.cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        }
        let token = if matches!(job, Job::Pdf(..)) { std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)) } else { self.cancel.clone() };
        if self.jobs.send(Task { job, cancel: token }).is_err() {
            self.status = "Background worker stopped; restart the viewer.".into();
            self.loading = false;
            self.inflight = false;
        }
    }
    fn queue_open(&mut self, path: PathBuf) {
        self.source = Some(path);
        self.queued = true;
        self.status = "Waiting to open…".into();
    }
    fn begin_open(&mut self) {
        self.queued = false;
        if let Some(path) = self.source.clone() {
            self.diagnostics.opening();
            self.generation = self.generation.wrapping_add(1);
            self.loading = true;
            self.status = "Opening drawing…".into();
            self.send(Job::Open(self.generation, path));
        }
    }
    fn drain(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Loaded(id, m, ms) if id == self.generation => {
                    self.diagnostics.read_ms = m.timings.read_ms;
                    self.diagnostics.parse_ms = m.timings.parse_ms;
                    self.diagnostics.list_ms = m.timings.list_ms;
                    self.bounds = m.bounds;
                    self.layers = m.layers;
                    self.layouts = m.layouts;
                    self.notes = m.notes;
                    self.loading = false;
                    self.loaded = true;
                    self.fit = true;
                    self.dirty = true;
                    self.status = format!("Read only · {} objects · {:.0} ms", m.entities, ms);
                }
                Event::Changed(id, b, refit) if id == self.generation => {
                    self.image_view = None;
                    self.gpu_cache = None;
                    self.bounds = b;
                    self.dirty = true;
                    if refit {
                        self.fit = true;
                        self.loading = false;
                        self.texture = None;
                        self.point = None;
                        self.distance = None;
                    }
                }
                Event::Image(id, v, dark, image, ms) if id == self.generation => {
                    self.inflight = false;
                    if self.dark != dark {
                        self.dirty = true;
                        continue;
                    }
                    if let Some(texture) = &mut self.texture {
                        texture.set(image, egui::TextureOptions::LINEAR);
                    } else {
                        self.texture = Some(ctx.load_texture("drawing", image, egui::TextureOptions::LINEAR));
                    }
                    self.image_view = Some(v);
                    self.status = format!("Read only · {:.0} ms render", ms);
                }
                Event::Mesh(id, frame, ms) if id == self.generation => {
                    self.inflight = false;
                    if self.use_gpu {
                        let frame = *frame;
                        self.diagnostics.gpu_groups = frame.data.breaks.len().saturating_add(1);
                        if let Ok(mut slot) = self.gpu_slot.lock() {
                            *slot = Some(frame.data);
                        }
                        self.gpu_cache = Some(frame.cache);
                        // The renderer shares one drawing layer across tabs.
                        static NEXT_MESH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                        self.gpu_key = NEXT_MESH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        self.diagnostics.mesh_prepare_ms += ms;
                        self.status = format!("Read only · GPU · {:.0} ms", ms);
                    }
                }
                Event::Aborted(id) if id == self.generation => {
                    self.inflight = false;
                }
                Event::Error(id, e) if id == self.generation => {
                    self.status = e;
                    self.loading = false;
                    self.inflight = false;
                }
                Event::Saved(id, p) if id == self.generation => {
                    self.status = format!("PDF: {}", p.display());
                }
                _ => {}
            }
        }
    }
    fn schedule_view(&mut self, ctx: &egui::Context, view: View) {
        self.dirty = false;
        if self.use_gpu {
            if self.gpu_cache.as_ref().is_some_and(|cache| cache.serves(view, self.dark)) {
                return;
            }
            self.inflight = true;
            self.send(Job::Mesh(self.generation, view, self.dark));
            return;
        }
        if let Some(old) = self.image_view {
            let covered = old.world_bounds().contains_box(&view.world_bounds());
            if covered && old.scale == view.scale {
                return;
            }
            // Transform the cached image immediately. Coalesce wheel events but
            // refresh during long gestures if the image no longer covers the view.
            if covered
                && view.scale < old.scale * 1.8
                && let Some(wait) = self.moving_until.and_then(|end| end.checked_duration_since(Instant::now()))
            {
                self.dirty = true;
                ctx.request_repaint_after(wait);
                return;
            }
        }
        self.inflight = true;
        self.send(Job::Render(self.generation, camera::padded_view(view), self.dark));
    }

    fn active_input(&mut self, ctx: &egui::Context) {
        let ready = self.loaded
            && !self.loading
            && !self.inflight
            && !self.dirty
            && if self.use_gpu { self.gpu_cache.is_some() && self.diagnostics.gpu_frames > 0 } else { self.texture.is_some() };
        if ready && self.diagnostics.ready(&mut self.camera) {
            self.dirty = true;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Home)) {
            self.fit = true;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.measuring = false;
            self.point = None;
        }
    }
    fn draw(&mut self, ui: &mut egui::Ui, adapter: &str) {
        egui::Panel::bottom("status").frame(egui::Frame::new().fill(theme::CHROME).inner_margin(6.0)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if self.loading || self.queued {
                    ui.spinner();
                }
                ui.small(&self.status);
                ui.separator();
                ui.small(if self.use_gpu { "GPU" } else { "CPU" }).on_hover_text(adapter);
                ui.separator();
                ui.small("Wheel zoom · Drag to pan · Double-click to fit");
                if let Some(d) = self.distance {
                    ui.strong(format!("Distance {:.4} drawing units", d));
                }
            });
        });
        if self.loaded {
            let previous = self.layout.clone();
            egui::Panel::bottom("spaces").frame(egui::Frame::new().fill(theme::CHROME_DARK).inner_margin(5.0)).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Space");
                    ui.selectable_value(&mut self.layout, String::new(), "Model");
                    for layout in &self.layouts {
                        ui.selectable_value(&mut self.layout, layout.clone(), layout);
                    }
                });
            });
            if self.layout != previous {
                self.loading = true;
                self.send(Job::Space(self.generation, self.layout.clone()));
            }
        }
        if self.show_layers {
            egui::Panel::right("layers").default_size(230.0).resizable(true).show(ui, |ui| {
                ui.heading("Layers");
                ui.text_edit_singleline(&mut self.layer_filter);
                let mut changed = vec![];
                let filter = self.layer_filter.to_lowercase();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (name, on) in &mut self.layers {
                        if (filter.is_empty() || name.to_lowercase().contains(&filter)) && ui.checkbox(on, name.as_str()).changed() {
                            changed.push((name.clone(), *on));
                        }
                    }
                });
                if !changed.is_empty() {
                    self.send(Job::Layers(self.generation, changed));
                }
            });
        }
        let bg = if self.dark && self.layout.is_empty() { theme::CANVAS } else { theme::PAPER };
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(bg)).show(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
            let (w, h, ppp) = if self.use_gpu {
                let ppp = ui.ctx().pixels_per_point();
                ((rect.width() * ppp).ceil().clamp(1.0, 65536.0) as u32, (rect.height() * ppp).ceil().clamp(1.0, 65536.0) as u32, ppp)
            } else {
                camera::raster_size(rect.width(), rect.height(), ui.ctx().pixels_per_point())
            };
            let size = [w, h];
            if !self.fit && self.density != ppp {
                self.camera.scale *= f64::from(ppp / self.density);
                self.dirty = true;
            }
            self.density = ppp;
            if self.loaded && !self.loading && (self.fit || self.last_size != size) {
                if self.fit {
                    let v = View::fit(&self.bounds, size[0], size[1], 0.08);
                    self.camera = Camera { x: v.center.x, y: v.center.y, scale: v.scale };
                    self.fit = false;
                }
                self.last_size = size;
                self.dirty = true;
            }
            if response.double_clicked() && !self.diagnostics.benchmark {
                self.fit = true;
            }
            if self.loaded && !self.loading {
                if response.dragged() && !self.measuring && !self.diagnostics.benchmark {
                    let delta = ui.input(|i| i.pointer.delta());
                    self.camera.pan(f64::from(delta.x * ppp), f64::from(delta.y * ppp));
                    if delta != ScreenVec::ZERO {
                        self.moving_until = Some(Instant::now() + Duration::from_millis(65));
                    }
                    self.dirty = true;
                }
                if response.hovered() && !self.diagnostics.benchmark {
                    let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                    if scroll != 0.0
                        && let Some(p) = response.hover_pos()
                    {
                        let offset = (p - rect.center()) * ppp;
                        self.moving_until = Some(Instant::now() + Duration::from_millis(65));
                        self.camera.zoom((f64::from(scroll) * 0.003).exp().clamp(0.5, 2.0), f64::from(offset.x), f64::from(offset.y));
                        self.dirty = true;
                    }
                    if self.measuring
                        && response.clicked()
                        && let Some(p) = response.interact_pointer_pos()
                    {
                        let o = (p - rect.center()) * ppp;
                        let (x, y) = self.camera.world(f64::from(o.x), f64::from(o.y));
                        let point = Vec2::new(x, y);
                        if let Some(a) = self.point.take() {
                            self.distance = Some(((point.x - a.x).powi(2) + (point.y - a.y).powi(2)).sqrt());
                        } else {
                            self.point = Some(point);
                            self.distance = None;
                        }
                    }
                }
                let view = View { center: Vec2::new(self.camera.x, self.camera.y), scale: self.camera.scale, width: size[0], height: size[1] };
                if self.desired != Some(view) {
                    self.desired = Some(view);
                    self.dirty = true;
                }
                if self.dirty && !self.inflight {
                    self.schedule_view(ui.ctx(), view);
                }
                if self.use_gpu
                    && let Some(cache) = &self.gpu_cache
                {
                    let center = rect.center();
                    ui.painter().add(egui_wgpu::Callback::new_paint_callback(
                        rect,
                        gpu::CanvasCallback {
                            key: self.gpu_key,
                            slot: self.gpu_slot.clone(),
                            offset: [(cache.origin.x - view.center.x) as f32, (cache.origin.y - view.center.y) as f32],
                            scale: (view.scale / f64::from(ppp)) as f32,
                            center: [center.x, center.y],
                            layer: gpu::LAYER_DRAWING,
                            xform: gpu::IDENTITY_XFORM,
                            dash: 0.0,
                            stencil: gpu::Stencil::Off,
                        },
                    ));
                    self.diagnostics.gpu_frames += 1;
                } else if !self.use_gpu
                    && let (Some(texture), Some(old)) = (&self.texture, self.image_view)
                {
                    let ratio = self.camera.scale / old.scale;
                    let center = rect.center()
                        + ScreenVec::new(
                            ((old.center.x - self.camera.x) * self.camera.scale / f64::from(ppp)) as f32,
                            ((self.camera.y - old.center.y) * self.camera.scale / f64::from(ppp)) as f32,
                        );
                    let extent = ScreenVec::new(old.width as f32 / ppp, old.height as f32 / ppp) * ratio as f32;
                    ui.painter().image(
                        texture.id(),
                        Rect::from_center_size(center, extent),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                if let Some(a) = self.point {
                    let p = rect.center()
                        + ScreenVec::new(
                            ((a.x - self.camera.x) * self.camera.scale / f64::from(ppp)) as f32,
                            ((self.camera.y - a.y) * self.camera.scale / f64::from(ppp)) as f32,
                        );
                    ui.painter().circle_stroke(p, 5.0, (2.0, Color32::from_rgb(255, 185, 65)));
                }
            } else if !self.loading && !self.queued {
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Drop a drawing here, or choose Open",
                    egui::FontId::proportional(20.0),
                    Color32::from_rgb(150, 160, 174),
                );
            }
        });
    }
}

impl Drop for DrawingTab {
    fn drop(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

struct Viewer {
    tabs: Vec<DrawingTab>,
    active: usize,
    reveal: bool,
    strip_width: f32,
    device: Option<egui_wgpu::wgpu::Device>,
    shared_memory: bool,
    app_mark: Option<egui::TextureHandle>,
    adapter: String,
    gpu_faults: std::sync::Arc<gpu::GpuFaults>,
    capture: Option<PathBuf>,
    capture_sent: bool,
    capture_since: Instant,
    #[cfg(windows)]
    incoming: Option<instance::Inbox>,
}

impl Viewer {
    fn new(cc: &eframe::CreationContext<'_>, paths: Vec<PathBuf>, capture: Option<PathBuf>, cpu: bool, benchmark: bool, started: Instant) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        #[cfg(windows)]
        for path in ["C:/Windows/Fonts/msyh.ttc", "C:/Windows/Fonts/msjh.ttc", "C:/Windows/Fonts/simhei.ttf"] {
            if let Ok(bytes) = std::fs::read(path) {
                fonts.font_data.insert("viewer-cjk".into(), egui::FontData::from_owned(bytes).into());
                fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "viewer-cjk".into());
                break;
            }
        }
        cc.egui_ctx.set_fonts(fonts);
        theme::apply(&cc.egui_ctx);
        let app_mark = theme::app_icon().map(|icon| {
            cc.egui_ctx.load_texture(
                "cadcraft-app-icon",
                egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba),
                egui::TextureOptions::LINEAR,
            )
        });
        let gpu_faults = std::sync::Arc::new(gpu::GpuFaults::default());
        let mut adapter = "Unavailable".to_owned();
        let device = cc.wgpu_render_state.as_ref().and_then(|rs| {
            let info = rs.adapter.get_info();
            adapter = format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type);
            if cpu || info.device_type == egui_wgpu::wgpu::DeviceType::Cpu {
                return None;
            }
            let installed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gpu::install_with_depth_order(rs, &gpu_faults, 4)));
            (installed.is_ok() && gpu_faults.take().is_none()).then(|| rs.device.clone())
        });

        let shared_memory =
            cpu || cc.wgpu_render_state.as_ref().is_none_or(|rs| rs.adapter.get_info().device_type != egui_wgpu::wgpu::DeviceType::DiscreteGpu);
        let first = DrawingTab::new(&cc.egui_ctx, device.clone(), started, benchmark);
        let mut app = Self {
            tabs: vec![first],
            active: 0,
            reveal: true,
            strip_width: 0.0,
            device,
            shared_memory,
            app_mark,
            adapter,
            gpu_faults,
            capture,
            capture_sent: false,
            capture_since: Instant::now(),
            #[cfg(windows)]
            incoming: None,
        };
        app.open_paths(&cc.egui_ctx, paths);
        app
    }
    fn save_capture(&mut self, ctx: &egui::Context) {
        let tab = &mut self.tabs[self.active];
        let events = ctx.input(|i| i.raw.events.clone());
        for e in events {
            if let egui::Event::Screenshot { image, .. } = e
                && let Some(path) = self.capture.take()
            {
                let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
                if let Err(e) = save_png(&path, &bytes, image.width() as u32, image.height() as u32) {
                    tab.status = e.to_string();
                }
                match serde_json::to_vec_pretty(&tab.diagnostics.report(tab.use_gpu, &self.adapter)) {
                    Ok(bytes) => {
                        if let Err(e) = document::write_new(&path.with_extension("json"), &bytes) {
                            tab.status = e;
                        }
                    }
                    Err(e) => tab.status = e.to_string(),
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        let ready = if tab.use_gpu { tab.gpu_cache.is_some() && tab.diagnostics.gpu_frames > 0 } else { tab.texture.is_some() };
        if self.capture.is_some() && ready && !tab.inflight && !tab.dirty && !self.capture_sent && tab.diagnostics.finished() {
            self.capture_sent = true;
            self.capture_since = Instant::now();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        if self.capture.is_some() && self.capture_since.elapsed() > Duration::from_secs(if self.capture_sent { 15 } else { 90 }) {
            if let Some(p) = self.capture.take() {
                let _ = document::write_new(&p.with_extension("error.txt"), b"Capture did not complete; opening failed or no frame was presented.");
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl eframe::App for Viewer {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        if let Some(inbox) = &self.incoming {
            let paths = inbox.receive();
            if !paths.is_empty() {
                self.open_paths(ctx, paths);
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        for tab in &mut self.tabs {
            tab.drain(ctx);
        }
        if let Some(fault) = self.gpu_faults.take() {
            self.device = None;
            for tab in &mut self.tabs {
                tab.gpu_available = false;
                tab.use_gpu = false;
                tab.gpu_cache = None;
                if let Ok(mut slot) = tab.gpu_slot.lock() {
                    *slot = None;
                }
                tab.dirty = true;
                tab.notes.push(format!("GPU drawing disabled; using CPU raster: {}", fault.message));
            }
        }
        let dropped = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        self.open_paths(ctx, dropped);
        self.shortcuts(ctx);
        self.start_pending();
        let tab = &mut self.tabs[self.active];
        tab.active_input(ctx);
        if self.capture.is_some() && tab.diagnostics.benchmark && !self.capture_sent {
            ctx.request_repaint();
        } else if tab.loading || tab.queued || tab.inflight || self.capture.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        self.save_capture(ctx);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("toolbar").frame(egui::Frame::new().fill(theme::CHROME).inner_margin(8.0)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(mark) = &self.app_mark {
                    ui.image((mark.id(), egui::vec2(26.0, 26.0)));
                }
                ui.strong("LiteCADViewer");
                ui.separator();
                if icons::button(ui, Icon::Open, "Open", false, true).on_hover_text("Ctrl+O / DWG, DXF, DWT").clicked() {
                    self.pick_open(ui.ctx());
                }
                let tab = &mut self.tabs[self.active];
                if icons::button(ui, Icon::Fit, "Fit", false, tab.loaded).on_hover_text("Home / Double click").clicked() {
                    tab.fit = true;
                }
                if icons::button(ui, Icon::Layers, "Layers", tab.show_layers, true).clicked() {
                    tab.show_layers = !tab.show_layers;
                }
                if icons::button(ui, Icon::Measure, "Measure", tab.measuring, tab.loaded).clicked() {
                    tab.measuring = !tab.measuring;
                    tab.point = None;
                }
                if icons::button(ui, Icon::Sun, "Dark / light", !tab.dark, true).clicked() {
                    tab.dark = !tab.dark;
                    tab.image_view = None;
                    tab.dirty = true;
                }
                if icons::button(ui, Icon::Export, "Export PDF", false, tab.loaded && !tab.loading).clicked()
                    && let Some(p) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name("drawing.pdf").save_file()
                {
                    tab.send(Job::Pdf(tab.generation, p));
                }
                if ui
                    .add_enabled(tab.gpu_available && !tab.inflight && !tab.loading, egui::Checkbox::new(&mut tab.use_gpu, "GPU"))
                    .on_hover_text(&self.adapter)
                    .changed()
                {
                    tab.gpu_cache = None;
                    if let Ok(mut slot) = tab.gpu_slot.lock() {
                        *slot = None;
                    }
                    tab.image_view = None;
                    tab.texture = None;
                    tab.desired = None;
                    tab.dirty = true;
                }
            });
            ui.add_space(3.0);
            self.tab_bar(ui);
        });
        self.tabs[self.active].draw(ui, &self.adapter);
    }
}

fn save_png(path: &std::path::Path, bytes: &[u8], width: u32, height: u32) -> Result<(), String> {
    use image::ImageEncoder;
    if path.extension().and_then(|s| s.to_str()).is_none_or(|s| !s.eq_ignore_ascii_case("png")) {
        return Err("Screenshot output must have a .png extension.".into());
    }
    let mut encoded = Vec::new();
    image::codecs::png::PngEncoder::new(&mut encoded)
        .write_image(bytes, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    document::write_new(path, &encoded)
}

fn probe(path: PathBuf, output: PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(&output).map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut d = document::Document::open(&path)?;
    let open_ms = start.elapsed().as_secs_f64() * 1000.0;
    let view = View::fit(&d.list.bounds, 1600, 1000, 0.08);
    let render = Instant::now();
    let rgba = d.render(view, true)?;
    let render_ms = render.elapsed().as_secs_f64() * 1000.0;
    let colors: Vec<Color32> = rgba.as_chunks::<4>().0.iter().map(|p| Color32::from_rgba_premultiplied(p[0], p[1], p[2], p[3])).collect();
    let pixels: Vec<u8> = colors.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
    save_png(&output.join("drawing.png"), &pixels, view.width, view.height).map_err(|e| e.to_string())?;
    d.export_pdf(&output.join("drawing.pdf"))?;
    let before = d.list.prims.len();
    let layer = d.drawing.layers.iter().find(|l| l.name == "DETAIL").map(|l| l.name.clone());
    let hidden = if let Some(name) = layer {
        d.set_layer(&name, false)?;
        Some(d.list.prims.len())
    } else {
        None
    };
    let report = serde_json::json!({"version":env!("CARGO_PKG_VERSION"),"source":path,"open_ms":open_ms,"render_ms":render_ms,"entities":d.drawing.entity_count(),"primitives":before,"primitives_after_hiding_DETAIL":hidden,"notes":d.notes,"editing_engine_linked":false,"space":d.space});
    document::write_new(&output.join("result.json"), &serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(())
}

fn main() -> eframe::Result {
    let started = Instant::now();
    let mut args = std::env::args().skip(1);
    let mut paths = Vec::new();
    let mut capture = None;
    let mut cpu = false;
    #[cfg(windows)]
    let mut software = false;
    let mut benchmark = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--probe" => {
                if let (Some(p), Some(o)) = (args.next(), args.next()) {
                    if let Err(e) = probe(p.into(), o.into()) {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                } else {
                    std::process::exit(2);
                }
                return Ok(());
            }
            "--capture" => capture = args.next().map(PathBuf::from),
            "--cpu" => cpu = true,
            #[cfg(windows)]
            "--software" => {
                software = true;
                cpu = true;
            }
            "--benchmark" => benchmark = true,
            "--lang" => {
                // Accept legacy shortcuts; this edition always uses English.
                let _ = args.next();
            }
            "--version" => {
                println!("LiteCADViewer {} (read-only)", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            _ => paths.push(PathBuf::from(a)),
        }
    }
    #[cfg(windows)]
    let instance = if capture.is_none() && !benchmark && !cpu {
        match instance::start(&paths) {
            instance::Start::Forwarded => return Ok(()),
            instance::Start::Local(owner) => owner,
        }
    } else {
        None
    };
    let mut options = eframe::NativeOptions {
        multisampling: if cpu { 1 } else { 4 },
        depth_buffer: if cpu { 0 } else { 32 },
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 820.0]).with_min_inner_size([760.0, 500.0]).with_drag_and_drop(true),
        ..Default::default()
    };
    if let Some(icon) = theme::app_icon() {
        options.viewport = options.viewport.with_icon(icon);
    }
    #[cfg(windows)]
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup {
        create.instance_descriptor.backends = eframe::wgpu::Backends::from_env().unwrap_or(eframe::wgpu::Backends::DX12);
        create.instance_descriptor.backend_options.dx12.shader_compiler = eframe::wgpu::Dx12Compiler::Fxc;
        if software {
            create.native_adapter_selector = Some(std::sync::Arc::new(|adapters, surface| {
                adapters
                    .iter()
                    .find(|adapter| {
                        adapter.get_info().device_type == eframe::wgpu::DeviceType::Cpu && surface.is_none_or(|s| adapter.is_surface_supported(s))
                    })
                    .cloned()
                    .ok_or_else(|| "Windows software rendering is unavailable.".into())
            }));
        }
    }
    eframe::run_native(
        "LiteCADViewer",
        options,
        Box::new(move |cc| {
            let app = Viewer::new(cc, paths, capture, cpu, benchmark, started);
            #[cfg(windows)]
            let app = Viewer { incoming: instance.map(|owner| owner.listen(cc.egui_ctx.clone())), ..app };
            Ok(Box::new(app))
        }),
    )
}
