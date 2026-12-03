use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use eframe::egui::{self, Color32, ColorImage, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2};

use ocs_core::output::Format;
use ocs_core::process::{self, DustMode, FilmType, ProcessSettings};
use ocs_core::protocol::{Capabilities, Model};
use ocs_core::scanner::{AreaMm, AutoExposure, Exposure, Focus, ScanParams};
use ocs_core::sim::{FilmKind, SimConfig};
use ocs_core::{workflow, RawImage};

use crate::worker::{self, Cmd, Event, ScanJob};
use ocs_core::workflow::DetectedFrame;

/// Normalised crop rectangle in *scanner* (unrotated) coordinates, 0..1 of the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Crop {
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
}

impl Crop {
    const FULL: Crop = Crop { u0: 0.0, v0: 0.0, u1: 1.0, v1: 1.0 };
    fn norm(self) -> Crop {
        Crop {
            u0: self.u0.min(self.u1).clamp(0.0, 1.0),
            v0: self.v0.min(self.v1).clamp(0.0, 1.0),
            u1: self.u0.max(self.u1).clamp(0.0, 1.0),
            v1: self.v0.max(self.v1).clamp(0.0, 1.0),
        }
    }
    fn is_full(&self) -> bool {
        *self == Crop::FULL
    }
}

/// display (rotated/flipped) normalised coords -> source normalised coords
fn disp_to_src(u: f32, v: f32, q: u8, flip: bool) -> (f32, f32) {
    let uu = if flip { 1.0 - u } else { u };
    match q % 4 {
        0 => (uu, v),
        1 => (v, 1.0 - uu),
        2 => (1.0 - uu, 1.0 - v),
        _ => (1.0 - v, uu),
    }
}

fn src_to_disp(x: f32, y: f32, q: u8, flip: bool) -> (f32, f32) {
    // invert disp_to_src
    let (uu, v) = match q % 4 {
        0 => (x, y),
        1 => (1.0 - y, x),
        2 => (1.0 - x, 1.0 - y),
        _ => (y, 1.0 - x),
    };
    (if flip { 1.0 - uu } else { uu }, v)
}

#[derive(PartialEq, Clone, Copy)]
enum View {
    Preview,
    MultiView,
}

struct Thumb {
    raw: RawImage,
    tex: Option<TextureHandle>,
    dirty: bool,
}

pub struct App {
    tx: Sender<Cmd>,
    rx: Receiver<Event>,
    cancel: Arc<AtomicBool>,
    busy: bool,
    status: String,
    progress: f32,
    log: Vec<String>,

    // device
    connected: Option<(String, Model, Capabilities, String)>,
    use_sim: bool,
    sim_film: FilmKind,

    // scan settings
    dpi: u32,
    bits16: bool,
    ae: AutoExposure,
    exposure: Exposure,
    autofocus: bool,
    focus_pos: u32,
    passes: u32,
    hw_samples: u8,
    hw_negative: bool,
    frame: u32,

    // processing
    proc: ProcessSettings,
    proc_dirty: bool,

    // images
    view: View,
    previews: BTreeMap<u32, RawImage>,
    preview_tex: Option<TextureHandle>,
    crops: BTreeMap<u32, Crop>,
    drag_start: Option<(f32, f32)>,
    thumbs: BTreeMap<u32, Thumb>,
    selected: BTreeSet<u32>,
    histogram: [Vec<u32>; 3],

    // output
    out_dir: PathBuf,
    basename: String,
    format: Format,
    save_raw: bool,
    /// Pictures detected on the strip (None = use the holder's nominal slots).
    layout: Option<Vec<DetectedFrame>>,
    /// Film position adjustment along the film (mm).
    offset_mm: f64,
    /// Scripted request to open the Curves panel.
    open_curves: bool,
    /// Index of the curve point being dragged.
    curve_drag: Option<usize>,
    /// Last settings written to disk, and when we last compared.
    saved_json: String,
    last_save_check: std::time::Instant,
    /// Scripted actions for headless testing (OCS_GUI_SCRIPT="detect,preview,...").
    script: std::collections::VecDeque<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (tx_cmd, rx_cmd) = channel();
        let (tx_ev, rx_ev) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let ctx = cc.egui_ctx.clone();
        worker::spawn(rx_cmd, tx_ev, cancel.clone(), move || ctx.request_repaint());
        let st = crate::settings::load();
        let saved_json = crate::settings::to_json(&st);
        let use_sim = std::env::var_os("OCS_SIM").is_some();
        let app = App {
            tx: tx_cmd,
            rx: rx_ev,
            cancel,
            busy: false,
            status: "not connected".into(),
            progress: 0.0,
            log: vec![],
            connected: None,
            use_sim,
            sim_film: FilmKind::ColorNegative,
            dpi: st.dpi,
            bits16: st.bits16,
            ae: st.ae,
            exposure: st.exposure,
            autofocus: st.autofocus,
            focus_pos: 0,
            passes: st.passes,
            hw_samples: st.hw_samples,
            hw_negative: st.hw_negative,
            frame: 1,
            proc: st.proc.clone(),
            proc_dirty: true,
            view: View::Preview,
            previews: BTreeMap::new(),
            preview_tex: None,
            crops: BTreeMap::new(),
            drag_start: None,
            thumbs: BTreeMap::new(),
            selected: BTreeSet::new(),
            histogram: Default::default(),
            out_dir: st.out_dir.clone(),
            basename: st.basename.clone(),
            format: st.format,
            save_raw: st.save_raw,
            layout: None,
            offset_mm: st.offset_mm,
            curve_drag: None,
            open_curves: false,
            saved_json,
            last_save_check: std::time::Instant::now(),
            script: std::env::var("OCS_GUI_SCRIPT")
                .map(|v| v.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect())
                .unwrap_or_default(),
        };
        // Auto-connect on start.
        let _ = app.tx.send(Cmd::Connect { sim: app.sim_config() });
        app
    }

    fn sim_config(&self) -> Option<SimConfig> {
        let env_u32 = |k: &str, d: u32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        self.use_sim.then(|| SimConfig {
            film: self.sim_film,
            // e.g. OCS_SIM_EXPOSED=2 OCS_SIM_SHIFT=2000: a short strip whose pictures
            // straddle the holder slots, like a real roll
            exposed_frames: env_u32("OCS_SIM_EXPOSED", 6),
            picture_shift: env_u32("OCS_SIM_SHIFT", 0),
            ..Default::default()
        })
    }

    fn send(&mut self, c: Cmd) {
        self.busy = true;
        self.progress = 0.0;
        let _ = self.tx.send(c);
    }

    fn caps(&self) -> Option<&Capabilities> {
        self.connected.as_ref().map(|c| &c.2)
    }

    fn wants_ir(&self) -> bool {
        self.proc.dust != DustMode::Off || self.proc.keep_ir || self.save_raw
    }

    fn crop_area(&self, frame: u32) -> Option<AreaMm> {
        let caps = self.caps()?;
        let c = self.crops.get(&frame).copied().unwrap_or(Crop::FULL).norm();
        if c.is_full() {
            return None;
        }
        let wmm = caps.boundary_x as f64 * caps.unit_mm;
        let hmm = caps.boundary_y as f64 * caps.unit_mm;
        Some(AreaMm { x0: c.u0 as f64 * wmm, y0: c.v0 as f64 * hmm, x1: c.u1 as f64 * wmm, y1: c.v1 as f64 * hmm })
    }

    fn scan_params(&self, frame: u32, final_scan: bool) -> ScanParams {
        let mut p = ScanParams {
            dpi: self.dpi,
            area: if final_scan { self.crop_area(frame) } else { None },
            frame,
            bits: if self.bits16 { 16 } else { 8 },
            infrared: self.wants_ir(),
            hw_negative: self.hw_negative,
            hw_samples: self.hw_samples,
            exposure: self.exposure,
            auto_exposure: self.ae,
            focus: if self.autofocus { Focus::AutoCentre } else { Focus::Manual(self.focus_pos) },
            lines_per_read: 16,
            offset_mm: self.offset_mm,
        };
        // detected picture: position the window on it (frame = picture index)
        if let (Some(layout), Some(caps)) = (&self.layout, self.caps()) {
            if let Some(f) = layout.get(frame as usize - 1) {
                let user_crop = self.crops.get(&frame).copied().filter(|c| !c.is_full() && final_scan);
                let mut q = workflow::params_for_detected(&p, f, caps, workflow::DETECTED_MARGIN_MM);
                q.offset_mm += self.offset_mm;
                if let (Some(c), Some(a)) = (user_crop, q.area) {
                    let c = c.norm();
                    let (w, h) = (a.x1 - a.x0, a.y1 - a.y0);
                    q.area = Some(AreaMm {
                        x0: a.x0 + c.u0 as f64 * w,
                        x1: a.x0 + c.u1 as f64 * w,
                        y0: a.y0 + c.v0 as f64 * h,
                        y1: a.y0 + c.v1 as f64 * h,
                    });
                }
                p = q;
            }
        }
        p
    }

    fn n_frames(&self) -> u32 {
        match &self.layout {
            Some(l) => l.len().max(1) as u32,
            None => self.caps().map(|c| c.frames.max(1)).unwrap_or(1),
        }
    }

    fn negative_raw(&self) -> bool {
        self.proc.film.is_negative() && !self.hw_negative
    }

    fn preview_settings(&self) -> ProcessSettings {
        let mut s = self.proc.clone();
        s.hw_inverted = self.hw_negative;
        s.keep_ir = false;
        s
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Connected { desc, model, caps, firmware } => {
                    self.status = format!("connected: {desc}");
                    self.log.push(format!("Connected to {} (firmware {firmware}), {} frame(s) in holder", model.name(), caps.frames));
                    if self.dpi > caps.res_x_max {
                        self.dpi = caps.res_x_max;
                    }
                    if self.frame > caps.frames.max(1) {
                        self.frame = 1;
                    }
                    self.connected = Some((desc, model, caps, firmware));
                }
                Event::Status(s) => self.status = s,
                Event::Progress(p) => self.progress = p,
                Event::Preview { frame, raw } => {
                    self.previews.insert(frame, raw);
                    self.frame = frame;
                    self.view = View::Preview;
                    self.proc_dirty = true;
                }
                Event::Strip { frames, thumbs } => {
                    self.log.push(format!("{} picture(s) detected on the strip", frames.len()));
                    for (i, f) in frames.iter().enumerate() {
                        self.log.push(format!(
                            "  picture {}: {:.1}..{:.1} mm along the film{}",
                            i + 1,
                            f.y0_mm,
                            f.y1_mm,
                            if f.truncated { " (touches holder end)" } else { "" }
                        ));
                    }
                    self.layout = Some(frames);
                    self.previews.clear();
                    self.crops.clear();
                    self.selected.clear();
                    self.thumbs.clear();
                    for (i, t) in thumbs.into_iter().enumerate() {
                        self.thumbs.insert(i as u32 + 1, Thumb { raw: t, tex: None, dirty: true });
                        self.selected.insert(i as u32 + 1);
                    }
                    self.frame = 1;
                    self.view = View::MultiView;
                }
                Event::Thumb { frame, raw } => {
                    self.previews.insert(frame, raw.clone());
                    self.thumbs.insert(frame, Thumb { raw, tex: None, dirty: true });
                    self.view = View::MultiView;
                }
                Event::Scanned { frame, path, warnings } => {
                    for w in warnings {
                        self.log.push(format!("warning: {w}"));
                    }
                    self.log.push(format!("frame {frame} saved to {}", path.display()));
                }
                Event::Focus(f) => {
                    self.focus_pos = f;
                }
                Event::Error(e) => {
                    self.log.push(format!("error: {e}"));
                    self.status = format!("error: {e}");
                }
                Event::Idle => {
                    self.busy = false;
                    self.progress = 0.0;
                }
            }
            ctx.request_repaint();
        }
    }

    fn refresh_preview(&mut self, ctx: &egui::Context) {
        if !self.proc_dirty {
            return;
        }
        self.proc_dirty = false;
        let s = self.preview_settings();
        if let Some(raw) = self.previews.get(&self.frame) {
            let (img, _) = process::process(raw, &s);
            self.histogram = histogram(&img);
            let tex = ctx.load_texture(
                "preview",
                ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.to_rgba8()),
                TextureOptions::LINEAR,
            );
            self.preview_tex = Some(tex);
        } else {
            self.preview_tex = None;
        }
        for t in self.thumbs.values_mut() {
            t.dirty = true;
        }
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Scanner");
            match &self.connected {
                Some((_, model, caps, fw)) => {
                    ui.label(format!("{} — fw {}", model.name(), fw));
                    ui.label(format!("{} dpi max, {} bits, {} frame(s)", caps.res_x_max, caps.max_bits, caps.frames));
                }
                None => {
                    ui.colored_label(Color32::LIGHT_RED, "not connected");
                }
            }
            ui.horizontal(|ui| {
                if ui.checkbox(&mut self.use_sim, "Simulator").changed() {
                    self.previews.clear();
                    self.thumbs.clear();
                }
                if self.use_sim {
                    egui::ComboBox::from_id_salt("simfilm")
                        .selected_text(format!("{:?}", self.sim_film))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.sim_film, FilmKind::ColorNegative, "ColorNegative");
                            ui.selectable_value(&mut self.sim_film, FilmKind::Slide, "Slide");
                            ui.selectable_value(&mut self.sim_film, FilmKind::BlackAndWhite, "BlackAndWhite");
                        });
                }
            });
            ui.add_enabled_ui(!self.busy, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Connect").clicked() {
                        self.previews.clear();
                        self.thumbs.clear();
                        let sim = self.sim_config();
                        self.send(Cmd::Connect { sim });
                    }
                    let c = self.connected.is_some();
                    if ui.add_enabled(c, egui::Button::new("Eject")).clicked() {
                        self.previews.clear();
                        self.thumbs.clear();
                        self.send(Cmd::Eject);
                    }
                    if ui.add_enabled(c, egui::Button::new("Load")).clicked() {
                        self.send(Cmd::Load);
                    }
                });
            });
            ui.separator();

            ui.heading("Film");
            let before = self.proc.clone();
            egui::ComboBox::from_label("Film type").selected_text(self.proc.film.label()).show_ui(ui, |ui| {
                for f in FilmType::ALL {
                    ui.selectable_value(&mut self.proc.film, f, f.label());
                }
            });
            ui.checkbox(&mut self.hw_negative, "Scanner inverts negative (Nikon mode)")
                .on_hover_text("Let the scanner invert; otherwise OpenCoolScan inverts in software (more control).");
            ui.separator();

            ui.heading("Scan");
            let max_frames = self.n_frames();
            ui.add(egui::Slider::new(&mut self.frame, 1..=max_frames).text(if self.layout.is_some() { "Picture" } else { "Frame" }));
            if self.layout.is_some() {
                ui.horizontal(|ui| {
                    ui.small("positions from frame detection");
                    if ui.small_button("use holder slots").clicked() {
                        self.layout = None;
                        self.thumbs.clear();
                        self.previews.clear();
                    }
                });
            }
            ui.add(egui::Slider::new(&mut self.offset_mm, -10.0..=10.0).step_by(0.1).text("Film offset (mm)"))
                .on_hover_text("Shift the scan window along the film (Nikon Scan's frame position adjustment)");
            let resolutions = self.caps().map(|c| c.resolutions()).unwrap_or_else(|| vec![2900, 1450, 966, 725]);
            egui::ComboBox::from_label("Resolution").selected_text(format!("{} dpi", self.dpi)).show_ui(ui, |ui| {
                for r in resolutions {
                    ui.selectable_value(&mut self.dpi, r, format!("{r} dpi"));
                }
            });
            ui.horizontal(|ui| {
                ui.label("Depth");
                ui.selectable_value(&mut self.bits16, false, "8 bit");
                ui.selectable_value(&mut self.bits16, true, "16 bit");
            });
            egui::ComboBox::from_label("Auto exposure")
                .selected_text(match self.ae {
                    AutoExposure::Off => "Off (manual)",
                    AutoExposure::On => "On",
                    AutoExposure::WhiteBalance => "On + white balance",
                    AutoExposure::Smart => "Smart (inside picture)",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.ae, AutoExposure::Smart, "Smart (inside picture)");
                    ui.selectable_value(&mut self.ae, AutoExposure::Off, "Off (manual)");
                    ui.selectable_value(&mut self.ae, AutoExposure::On, "On");
                    ui.selectable_value(&mut self.ae, AutoExposure::WhiteBalance, "On + white balance");
                });
            ui.collapsing("Analog gain / exposure", |ui| {
                ui.add(egui::Slider::new(&mut self.exposure.multiplier, 0.25..=4.0).logarithmic(true).text("Master"));
                ui.add_enabled_ui(self.ae == AutoExposure::Off, |ui| {
                    ui.add(egui::Slider::new(&mut self.exposure.r, 50.0..=20000.0).logarithmic(true).text("Red"));
                    ui.add(egui::Slider::new(&mut self.exposure.g, 50.0..=20000.0).logarithmic(true).text("Green"));
                    ui.add(egui::Slider::new(&mut self.exposure.b, 50.0..=20000.0).logarithmic(true).text("Blue"));
                });
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.autofocus, "Autofocus");
                if !self.autofocus {
                    let fmax = self.caps().map(|c| c.focus_max.max(1)).unwrap_or(1000);
                    ui.add(egui::DragValue::new(&mut self.focus_pos).range(0..=fmax));
                }
                if ui.add_enabled(!self.busy && self.connected.is_some(), egui::Button::new("Focus now")).clicked() {
                    let params = self.scan_params(self.frame, true);
                    self.send(Cmd::Autofocus { params });
                }
            });
            let hw_ms = self.connected.as_ref().map(|c| c.1.hw_multisample()).unwrap_or(false);
            if hw_ms {
                ui.add(egui::Slider::new(&mut self.hw_samples, 1..=16).text("Multi-sample"));
            }
            ui.add(egui::Slider::new(&mut self.passes, 1..=8).text("Multi-pass"))
                .on_hover_text("Scan several times and average (reduces noise in dense areas).");
            ui.separator();

            ui.heading("Image enhancement");
            egui::ComboBox::from_label("Dust removal (IR)").selected_text(self.proc.dust.label()).show_ui(ui, |ui| {
                for d in DustMode::ALL {
                    ui.selectable_value(&mut self.proc.dust, d, d.label());
                }
            });
            if self.proc.film.is_bw() && self.proc.dust != DustMode::Off {
                ui.checkbox(&mut self.proc.dust_on_bw, "Chromogenic B&W (XP2, BW400CN)");
                if !self.proc.dust_on_bw {
                    ui.colored_label(Color32::YELLOW, "IR cleaning disabled: silver B&W film is opaque in infrared");
                }
            }
            ui.add(egui::Slider::new(&mut self.proc.unscratch, 0.0..=1.0).text("Scratch removal"))
                .on_hover_text("Removes long scratches along the film without infrared (works on B&W). Applied at full resolution; barely visible on the low-res preview.");
            if self.proc.unscratch > 0.0 {
                egui::ComboBox::from_label("Scratch type")
                    .selected_text(match self.proc.scratch_polarity {
                        process::scratch::Polarity::Bright => "Light",
                        process::scratch::Polarity::Dark => "Dark",
                        process::scratch::Polarity::Both => "Light + dark",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.proc.scratch_polarity, process::scratch::Polarity::Both, "Light + dark");
                        ui.selectable_value(&mut self.proc.scratch_polarity, process::scratch::Polarity::Bright, "Light");
                        ui.selectable_value(&mut self.proc.scratch_polarity, process::scratch::Polarity::Dark, "Dark");
                    });
            }
            ui.checkbox(&mut self.proc.despot, "Spot removal (no IR)");
            ui.add(egui::Slider::new(&mut self.proc.restore_colors, 0.0..=1.0).text("Colour restoration"));
            ui.add(egui::Slider::new(&mut self.proc.grain, 0.0..=1.0).text("Grain reduction"));
            ui.add(egui::Slider::new(&mut self.proc.shadows, 0.0..=1.0).text("Shadows"));
            ui.add(egui::Slider::new(&mut self.proc.highlights, 0.0..=1.0).text("Highlights"));
            ui.collapsing("Tone & colour", |ui| {
                ui.add(egui::Slider::new(&mut self.proc.brightness, -0.5..=0.5).text("Brightness"));
                ui.add(egui::Slider::new(&mut self.proc.contrast, -0.8..=1.5).text("Contrast"));
                ui.add(egui::Slider::new(&mut self.proc.gamma, 0.3..=3.0).logarithmic(true).text("Gamma"));
                ui.add(egui::Slider::new(&mut self.proc.saturation, 0.0..=2.0).text("Saturation"));
                ui.add(egui::Slider::new(&mut self.proc.auto_levels, 0.0..=0.02).text("Auto levels clip"));
                ui.add(egui::Slider::new(&mut self.proc.negative_clip, 0.0..=0.03).text("Negative black clip"));
                ui.add(egui::Slider::new(&mut self.proc.negative_white_clip, 0.0..=0.05).text("Negative white clip"));
            });
            let force = std::mem::take(&mut self.open_curves);
            egui::CollapsingHeader::new("Curves")
                .open(if force { Some(true) } else { None })
                .show(ui, |ui| self.curve_editor(ui));
            ui.collapsing("Sharpening", |ui| {
                ui.add(egui::Slider::new(&mut self.proc.sharpen, 0.0..=3.0).text("Amount"));
                ui.add(egui::Slider::new(&mut self.proc.sharpen_radius, 0.3..=5.0).text("Radius"));
                ui.add(egui::Slider::new(&mut self.proc.sharpen_threshold, 0.0..=0.1).text("Threshold"));
            });
            ui.horizontal(|ui| {
                if ui.button("⟲").on_hover_text("Rotate left").clicked() {
                    self.proc.rotate = (self.proc.rotate + 3) % 4;
                }
                if ui.button("⟳").on_hover_text("Rotate right").clicked() {
                    self.proc.rotate = (self.proc.rotate + 1) % 4;
                }
                ui.checkbox(&mut self.proc.flip, "Flip");
                if ui.button("Reset").clicked() {
                    let film = self.proc.film;
                    self.proc = ProcessSettings { film, ..Default::default() };
                }
            });
            if self.proc != before {
                self.proc_dirty = true;
            }
            ui.separator();

            ui.heading("Output");
            ui.horizontal(|ui| {
                ui.label("Folder");
                if ui.button("…").clicked() {
                    if let Some(d) = rfd::FileDialog::new().set_directory(&self.out_dir).pick_folder() {
                        self.out_dir = d;
                    }
                }
            });
            ui.small(self.out_dir.display().to_string());
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut self.basename);
            });
            egui::ComboBox::from_label("Format")
                .selected_text(fmt_label(self.format))
                .show_ui(ui, |ui| {
                    for f in [Format::Tiff16, Format::Tiff8, Format::Png16, Format::Png8, Format::Jpeg] {
                        ui.selectable_value(&mut self.format, f, fmt_label(f));
                    }
                });
            ui.checkbox(&mut self.proc.keep_ir, "Keep IR channel in TIFF");
            ui.checkbox(&mut self.save_raw, "Also save raw scan (RGBI TIFF)");
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let ready = !self.busy && self.connected.is_some();
            if ui.add_enabled(ready, egui::Button::new("🔍 Preview")).clicked() {
                let params = self.scan_params(self.frame, false);
                self.send(Cmd::Preview { params });
            }
            if ui
                .add_enabled(ready, egui::Button::new("🎞 Detect frames"))
                .on_hover_text("One fast pass over the strip to find the pictures actually present and their exact positions")
                .clicked()
            {
                let params = self.scan_params(1, false);
                let negative = self.negative_raw();
                self.send(Cmd::Detect { params, negative });
            }
            if ui.add_enabled(ready, egui::Button::new("▦ Thumbnails")).clicked() {
                self.thumbs.clear();
                let dpi = self.caps().map(|c| c.res_x_max / 10).unwrap_or(290);
                let jobs: Vec<(u32, ScanParams)> = (1..=self.n_frames())
                    .map(|f| {
                        let mut p = self.scan_params(f, false);
                        p.dpi = dpi;
                        p.infrared = false;
                        if f > 1 {
                            p.focus = Focus::Keep;
                        }
                        (f, p)
                    })
                    .collect();
                self.send(Cmd::Thumbnails { jobs });
            }
            let n_sel = self.selected.len();
            let label = if n_sel > 1 { format!("📷 Scan {n_sel} frames") } else { format!("📷 Scan frame {}", self.frame) };
            if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                self.start_scan();
            }
            if ui.add_enabled(self.busy, egui::Button::new("✖ Cancel")).clicked() {
                self.cancel.store(true, Ordering::SeqCst);
            }
            ui.separator();
            ui.selectable_value(&mut self.view, View::Preview, "Preview");
            ui.selectable_value(&mut self.view, View::MultiView, "Multi-view");
            ui.separator();
            if ui.button("Clear crop").clicked() {
                self.crops.remove(&self.frame);
            }
        });
    }

    fn start_scan(&mut self) {
        let frames: Vec<u32> = if self.selected.len() > 1 { self.selected.iter().copied().collect() } else { vec![self.frame] };
        let mut settings = self.proc.clone();
        settings.hw_inverted = self.hw_negative;
        let jobs: Vec<(u32, ScanParams)> = frames
            .iter()
            .enumerate()
            .map(|(i, &f)| {
                let mut p = self.scan_params(f, true);
                if i > 0 && self.autofocus {
                    // refocus each frame: film flatness varies along strips
                    p.focus = Focus::AutoCentre;
                }
                (f, p)
            })
            .collect();
        self.send(Cmd::Scan(Box::new(ScanJob {
            frames: jobs,
            passes: self.passes,
            settings,
            out_dir: self.out_dir.clone(),
            basename: self.basename.clone(),
            format: self.format,
            save_raw: self.save_raw,
        })));
    }

    fn preview_view(&mut self, ui: &mut egui::Ui) {
        let Some(tex) = &self.preview_tex else {
            ui.centered_and_justified(|ui| {
                ui.label(if self.connected.is_some() {
                    "Press Preview (or Thumbnails for a strip) to see the film."
                } else {
                    "Connect the scanner (or enable the simulator)."
                });
            });
            return;
        };
        let avail = ui.available_size() - Vec2::new(0.0, 90.0);
        let ts = tex.size_vec2();
        let scale = (avail.x / ts.x).min(avail.y / ts.y).max(0.05);
        let size = ts * scale;
        let (resp, painter) = ui.allocate_painter(size, Sense::click_and_drag());
        let rect = resp.rect;
        painter.image(tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        let (q, flip) = (self.proc.rotate, self.proc.flip);
        let to_norm = |p: Pos2| (((p.x - rect.min.x) / rect.width()).clamp(0.0, 1.0), ((p.y - rect.min.y) / rect.height()).clamp(0.0, 1.0));
        if resp.drag_started() {
            if let Some(p) = resp.interact_pointer_pos() {
                self.drag_start = Some(to_norm(p));
            }
        }
        if resp.dragged() {
            if let (Some(s), Some(p)) = (self.drag_start, resp.interact_pointer_pos()) {
                let e = to_norm(p);
                let a = disp_to_src(s.0, s.1, q, flip);
                let b = disp_to_src(e.0, e.1, q, flip);
                self.crops.insert(self.frame, Crop { u0: a.0, v0: a.1, u1: b.0, v1: b.1 }.norm());
            }
        }
        if resp.drag_stopped() {
            self.drag_start = None;
            if let Some(c) = self.crops.get(&self.frame) {
                if (c.u1 - c.u0) < 0.02 || (c.v1 - c.v0) < 0.02 {
                    self.crops.remove(&self.frame);
                }
            }
        }
        if let Some(c) = self.crops.get(&self.frame) {
            let a = src_to_disp(c.u0, c.v0, q, flip);
            let b = src_to_disp(c.u1, c.v1, q, flip);
            let r = Rect::from_two_pos(
                Pos2::new(rect.min.x + a.0 * rect.width(), rect.min.y + a.1 * rect.height()),
                Pos2::new(rect.min.x + b.0 * rect.width(), rect.min.y + b.1 * rect.height()),
            );
            // dim outside
            let dim = Color32::from_black_alpha(140);
            painter.rect_filled(Rect::from_min_max(rect.min, Pos2::new(rect.max.x, r.min.y)), 0.0, dim);
            painter.rect_filled(Rect::from_min_max(Pos2::new(rect.min.x, r.max.y), rect.max), 0.0, dim);
            painter.rect_filled(Rect::from_min_max(Pos2::new(rect.min.x, r.min.y), Pos2::new(r.min.x, r.max.y)), 0.0, dim);
            painter.rect_filled(Rect::from_min_max(Pos2::new(r.max.x, r.min.y), Pos2::new(rect.max.x, r.max.y)), 0.0, dim);
            painter.rect_stroke(r, 0.0, Stroke::new(1.5, Color32::YELLOW), StrokeKind::Outside);
            if let (Some(caps), Some(area)) = (self.caps(), self.scan_params(self.frame, true).area) {
                let w = ((area.x1 - area.x0) / 25.4 * self.dpi as f64) as u32;
                let h = ((area.y1 - area.y0) / 25.4 * self.dpi as f64) as u32;
                let _ = caps;
                ui.label(format!("Crop: {:.1} x {:.1} mm → {} x {} px at {} dpi", area.x1 - area.x0, area.y1 - area.y0, w, h, self.dpi));
            }
        } else {
            ui.label("Drag on the image to select the scan area.");
        }
        draw_histogram(ui, &self.histogram);
    }

    fn multiview(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.thumbs.is_empty() {
            ui.label("Press \"Thumbnails\" to scan all frames of the strip at low resolution.");
            return;
        }
        let s = self.preview_settings();
        for (f, t) in self.thumbs.iter_mut() {
            if t.dirty || t.tex.is_none() {
                let (img, _) = process::process(&t.raw, &s);
                t.tex = Some(ctx.load_texture(
                    format!("thumb{f}"),
                    ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.to_rgba8()),
                    TextureOptions::LINEAR,
                ));
                t.dirty = false;
            }
        }
        ui.horizontal(|ui| {
            if ui.button("Select all").clicked() {
                self.selected = self.thumbs.keys().copied().collect();
            }
            if ui.button("Select none").clicked() {
                self.selected.clear();
            }
            ui.label(format!("{} selected", self.selected.len()));
        });
        let mut clicked = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (f, t) in self.thumbs.iter() {
                    let Some(tex) = &t.tex else { continue };
                    ui.vertical(|ui| {
                        let ts = tex.size_vec2();
                        let h = 260.0;
                        let size = Vec2::new(ts.x * h / ts.y, h);
                        let (resp, painter) = ui.allocate_painter(size, Sense::click());
                        painter.image(tex.id(), resp.rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                        if let Some(c) = self.crops.get(f) {
                            let (q, fl) = (self.proc.rotate, self.proc.flip);
                            let a = src_to_disp(c.u0, c.v0, q, fl);
                            let b = src_to_disp(c.u1, c.v1, q, fl);
                            let r = Rect::from_two_pos(
                                resp.rect.min + Vec2::new(a.0 * size.x, a.1 * size.y),
                                resp.rect.min + Vec2::new(b.0 * size.x, b.1 * size.y),
                            );
                            painter.rect_stroke(r, 0.0, Stroke::new(1.0, Color32::YELLOW), StrokeKind::Inside);
                        }
                        let sel = self.selected.contains(f);
                        if *f == self.frame {
                            painter.rect_stroke(resp.rect, 2.0, Stroke::new(2.0, Color32::LIGHT_BLUE), StrokeKind::Outside);
                        }
                        if resp.double_clicked() {
                            clicked = Some((*f, true));
                        } else if resp.clicked() {
                            clicked = Some((*f, false));
                        }
                        let mut s = sel;
                        if ui.checkbox(&mut s, format!("Frame {f}")).changed() {
                            if s {
                                self.selected.insert(*f);
                            } else {
                                self.selected.remove(f);
                            }
                        }
                    });
                }
            });
        });
        if let Some((f, open)) = clicked {
            self.frame = f;
            self.proc_dirty = true;
            if open {
                self.view = View::Preview;
            }
        }
    }
}


fn fmt_label(f: Format) -> &'static str {
    match f {
        Format::Tiff16 => "TIFF 16-bit",
        Format::Tiff8 => "TIFF 8-bit",
        Format::Png16 => "PNG 16-bit",
        Format::Png8 => "PNG 8-bit",
        Format::Jpeg => "JPEG",
    }
}

fn histogram(img: &RawImage) -> [Vec<u32>; 3] {
    let mut h: [Vec<u32>; 3] = [vec![0; 256], vec![0; 256], vec![0; 256]];
    let c = img.channels as usize;
    for px in img.data.chunks_exact(c) {
        for k in 0..3 {
            h[k][(px[k.min(c - 1)] >> 8) as usize] += 1;
        }
    }
    h
}

fn draw_histogram(ui: &mut egui::Ui, h: &[Vec<u32>; 3]) {
    if h[0].is_empty() {
        return;
    }
    let (resp, painter) = ui.allocate_painter(Vec2::new(256.0, 60.0), Sense::hover());
    let r = resp.rect;
    painter.rect_filled(r, 2.0, Color32::from_gray(20));
    let max = h.iter().flat_map(|v| v[1..255].iter()).copied().max().unwrap_or(1).max(1) as f32;
    let colors = [Color32::from_rgba_unmultiplied(255, 80, 80, 160), Color32::from_rgba_unmultiplied(80, 255, 80, 160), Color32::from_rgba_unmultiplied(90, 140, 255, 160)];
    for (k, col) in colors.iter().enumerate() {
        let pts: Vec<Pos2> = (0..256)
            .map(|i| Pos2::new(r.min.x + i as f32 * r.width() / 256.0, r.max.y - (h[k][i] as f32 / max).min(1.0) * r.height()))
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(1.0, *col)));
    }
}

impl App {
    /// Nikon Scan-like master curve editor (input → output, 0..1, sRGB-encoded).
    fn curve_editor(&mut self, ui: &mut egui::Ui) {
        let size = Vec2::splat(220.0);
        let (resp, painter) = ui.allocate_painter(size, Sense::click_and_drag());
        let r = resp.rect;
        let to_screen = |x: f32, y: f32| Pos2::new(r.min.x + x * r.width(), r.max.y - y * r.height());
        let from_screen = |p: Pos2| (((p.x - r.min.x) / r.width()).clamp(0.0, 1.0), ((r.max.y - p.y) / r.height()).clamp(0.0, 1.0));
        painter.rect_filled(r, 2.0, Color32::from_gray(24));
        // luminance histogram (from the preview), faint
        if !self.histogram[1].is_empty() {
            let max = self.histogram[1][1..255].iter().copied().max().unwrap_or(1).max(1) as f32;
            for i in 0..256 {
                let v = (self.histogram[1][i] as f32 / max).min(1.0);
                let x = r.min.x + i as f32 * r.width() / 256.0;
                painter.line_segment([Pos2::new(x, r.max.y), Pos2::new(x, r.max.y - v * r.height())], Stroke::new(1.0, Color32::from_gray(48)));
            }
        }
        for k in 1..4 {
            let t = k as f32 / 4.0;
            painter.line_segment([to_screen(t, 0.0), to_screen(t, 1.0)], Stroke::new(0.5, Color32::from_gray(60)));
            painter.line_segment([to_screen(0.0, t), to_screen(1.0, t)], Stroke::new(0.5, Color32::from_gray(60)));
        }
        painter.line_segment([to_screen(0.0, 0.0), to_screen(1.0, 1.0)], Stroke::new(0.5, Color32::from_gray(90)));
        // interactions
        let pts = &mut self.proc.curve.points;
        pts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let nearest = |pts: &Vec<(f32, f32)>, p: Pos2| -> Option<usize> {
            pts.iter()
                .enumerate()
                .map(|(i, &(x, y))| (i, to_screen(x, y).distance(p)))
                .filter(|(_, d)| *d < 10.0)
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
                .map(|(i, _)| i)
        };
        if resp.drag_started() {
            if let Some(p) = resp.interact_pointer_pos() {
                self.curve_drag = nearest(pts, p);
            }
        }
        if resp.dragged() {
            if let (Some(i), Some(p)) = (self.curve_drag, resp.interact_pointer_pos()) {
                let (mut x, y) = from_screen(p);
                let n = pts.len();
                // keep the order of points; end points keep their x
                if i == 0 {
                    x = x.min(pts[1].0 - 0.01);
                } else if i == n - 1 {
                    x = x.max(pts[n - 2].0 + 0.01);
                } else {
                    x = x.clamp(pts[i - 1].0 + 0.01, pts[i + 1].0 - 0.01);
                }
                pts[i] = (x, y);
            }
        }
        if resp.drag_stopped() {
            self.curve_drag = None;
        }
        if resp.double_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                if nearest(pts, p).is_none() {
                    let (x, y) = from_screen(p);
                    pts.push((x, y));
                    pts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
                }
            }
        }
        if resp.secondary_clicked() {
            if let Some(i) = resp.interact_pointer_pos().and_then(|p| nearest(pts, p)) {
                if i != 0 && i != pts.len() - 1 {
                    pts.remove(i);
                }
            }
        }
        // the curve itself, exactly as the engine applies it
        let lut = self.proc.curve.lut(256);
        let line: Vec<Pos2> = lut.iter().enumerate().map(|(i, &v)| to_screen(i as f32 / 255.0, v)).collect();
        painter.add(egui::Shape::line(line, Stroke::new(1.5, Color32::WHITE)));
        for &(x, y) in &self.proc.curve.points {
            painter.circle_filled(to_screen(x, y), 4.0, Color32::YELLOW);
        }
        ui.horizontal(|ui| {
            ui.small("drag • double-click: add • right-click: remove");
            if ui.small_button("Reset").clicked() {
                self.proc.curve = ocs_core::process::Curve::default();
            }
        });
    }

    fn gui_settings(&self) -> crate::settings::GuiSettings {
        crate::settings::GuiSettings {
            dpi: self.dpi,
            bits16: self.bits16,
            ae: self.ae,
            exposure: self.exposure,
            autofocus: self.autofocus,
            passes: self.passes,
            hw_samples: self.hw_samples,
            hw_negative: self.hw_negative,
            offset_mm: self.offset_mm,
            out_dir: self.out_dir.clone(),
            basename: self.basename.clone(),
            format: self.format,
            save_raw: self.save_raw,
            proc: self.proc.clone(),
        }
    }

    /// Persist settings when they changed (checked at most once a second).
    fn autosave(&mut self, ctx: &egui::Context, force: bool) {
        let period = std::time::Duration::from_secs(1);
        let elapsed = self.last_save_check.elapsed();
        if !force && elapsed < period {
            // egui only redraws on events: make sure we come back to check
            ctx.request_repaint_after(period - elapsed);
            return;
        }
        self.last_save_check = std::time::Instant::now();
        let json = crate::settings::to_json(&self.gui_settings());
        if json != self.saved_json {
            crate::settings::save_json(&json);
            self.saved_json = json;
        }
    }

    /// Run the next scripted action when the scanner thread is idle.
    fn run_script(&mut self, ctx: &egui::Context) {
        if self.busy || self.connected.is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        let Some(step) = self.script.pop_front() else { return };
        log::info!("script: {step}");
        let (cmd, arg) = step.split_once('=').unwrap_or((step.as_str(), ""));
        match cmd {
            "detect" => {
                let params = self.scan_params(1, false);
                let negative = self.negative_raw();
                self.send(Cmd::Detect { params, negative });
            }
            "preview" => {
                let params = self.scan_params(self.frame, false);
                self.send(Cmd::Preview { params });
            }
            "frame" => self.frame = arg.parse().unwrap_or(1),
            "film" => {
                self.proc.film = match arg {
                    "bw-negative" => FilmType::BwNegative,
                    "positive" => FilmType::Positive,
                    "bw-positive" => FilmType::BwPositive,
                    _ => FilmType::ColorNegative,
                };
                self.proc_dirty = true;
            }
            "opencurves" => self.open_curves = true,
            "curve" => {
                if let Some((x, y)) = arg.split_once(':') {
                    if let (Ok(x), Ok(y)) = (x.parse::<f32>(), y.parse::<f32>()) {
                        self.proc.curve.points.push((x, y));
                        self.proc.curve.points.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
                        self.proc_dirty = true;
                    }
                }
            }
            "multiview" => self.view = View::MultiView,
            "previewview" => self.view = View::Preview,
            "dpi" => self.dpi = arg.parse().unwrap_or(self.dpi),
            "outdir" => self.out_dir = PathBuf::from(arg),
            "scan" => self.start_scan(),
            "quit" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            other => log::warn!("unknown script step {other}"),
        }
        ctx.request_repaint();
    }
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let json = crate::settings::to_json(&self.gui_settings());
        if json != self.saved_json {
            crate::settings::save_json(&json);
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events(ctx);
        self.autosave(ctx, false);
        if !self.script.is_empty() {
            self.run_script(ctx);
        }
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| self.toolbar(ui));
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.busy {
                    ui.spinner();
                }
                ui.label(&self.status);
                if self.busy && self.progress > 0.0 {
                    ui.add(egui::ProgressBar::new(self.progress).show_percentage().desired_width(240.0));
                }
            });
            egui::CollapsingHeader::new(format!("Log ({})", self.log.len())).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(120.0).stick_to_bottom(true).show(ui, |ui| {
                    for l in &self.log {
                        ui.small(l);
                    }
                });
            });
        });
        egui::SidePanel::left("settings").default_width(300.0).show(ctx, |ui| self.side_panel(ui));
        let prev_frame = self.frame;
        egui::CentralPanel::default().show(ctx, |ui| match self.view {
            View::Preview => {
                self.refresh_preview(ctx);
                self.preview_view(ui);
            }
            View::MultiView => self.multiview(ui, ctx),
        });
        if self.frame != prev_frame {
            self.proc_dirty = true;
        }
    }
}
