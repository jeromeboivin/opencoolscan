//! Application state and main window, laid out like Nikon Scan 4: a menu bar and toolbar,
//! a gray work area holding the scan window, the tool palette, the progress window and
//! image windows, and a status bar.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use eframe::egui::{self, ColorImage, Rect, TextureHandle, TextureOptions, Vec2};

use ocs_core::output::{self, Format};
use ocs_core::process::{self, DustMode, ProcessSettings};
use ocs_core::protocol::{Capabilities, Model};
use ocs_core::scanner::{AreaMm, AutoExposure, Focus, ScanParams};
use ocs_core::sim::{FilmKind as SimFilm, SimConfig};
use ocs_core::workflow::DetectedFrame;
use ocs_core::{workflow, RawImage};

use crate::curves::{CurveCmd, EditorState};
use crate::settings::{self, film_type, GuiSettings};
use crate::theme::{self, Icon};
use crate::worker::{self, Cmd, Event, SaveSpec, ScanJob};

/// Normalised crop rectangle in *scanner* (unrotated) coordinates, 0..1 of the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crop {
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
}

impl Crop {
    pub const FULL: Crop = Crop {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
    };
    pub fn norm(self) -> Crop {
        Crop {
            u0: self.u0.min(self.u1).clamp(0.0, 1.0),
            v0: self.v0.min(self.v1).clamp(0.0, 1.0),
            u1: self.u0.max(self.u1).clamp(0.0, 1.0),
            v1: self.v0.max(self.v1).clamp(0.0, 1.0),
        }
    }
    pub fn is_full(&self) -> bool {
        *self == Crop::FULL
    }
}

/// display (rotated/flipped) normalised coords -> source normalised coords
pub fn disp_to_src(u: f32, v: f32, q: u8, flip: bool) -> (f32, f32) {
    let uu = if flip { 1.0 - u } else { u };
    match q % 4 {
        0 => (uu, v),
        1 => (v, 1.0 - uu),
        2 => (1.0 - uu, 1.0 - v),
        _ => (1.0 - v, uu),
    }
}

pub fn src_to_disp(x: f32, y: f32, q: u8, flip: bool) -> (f32, f32) {
    let (uu, v) = match q % 4 {
        0 => (x, y),
        1 => (1.0 - y, x),
        2 => (1.0 - x, 1.0 - y),
        _ => (y, 1.0 - x),
    };
    (if flip { 1.0 - uu } else { uu }, v)
}

/// Mouse tool of the "Layout Tools" palette.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cursor {
    Select,
    Hand,
    Zoom,
    Focus,
}

/// Which preferences govern a scan (Nikon has separate settings for each).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Context {
    Preview,
    Single,
    Batch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PreviewTab {
    Processed,
    Natural,
}

pub struct Device {
    pub desc: String,
    pub model: Model,
    pub caps: Capabilities,
    pub firmware: String,
}

impl Device {
    /// Title of the scan window, as Nikon Scan shows it ("<scanner> <firmware> @ USB").
    pub fn title(&self) -> String {
        let name = match self.model {
            Model::Ls30 => "Nikon COOLSCAN III",
            Model::Ls40 => "Nikon COOLSCAN IV ED",
            Model::Ls50 => "Nikon COOLSCAN V ED",
            Model::Ls2000 => "Nikon SUPER COOLSCAN 2000",
            Model::Ls4000 => "Nikon SUPER COOLSCAN 4000 ED",
            Model::Ls5000 => "Nikon SUPER COOLSCAN 5000 ED",
            Model::Ls8000 => "Nikon SUPER COOLSCAN 8000 ED",
        };
        format!("{name} {} @ USB", self.firmware)
    }
}

pub struct Thumb {
    pub raw: RawImage,
    pub tex: Option<TextureHandle>,
    pub dirty: bool,
}

/// An image window (a scanned or opened image).
pub struct Doc {
    pub id: u64,
    pub title: String,
    pub img: RawImage,
    pub tex: Option<TextureHandle>,
    pub path: Option<PathBuf>,
    pub open: bool,
    pub zoom: f32,
}

#[derive(Default)]
pub struct Dialogs {
    pub prefs: bool,
    pub prefs_category: usize,
    pub file_saving: bool,
    /// File Saving Options opened from the batch-scan prompt: start the scan on OK.
    pub file_saving_then_scan: bool,
    pub batch: bool,
    pub save_settings: Option<String>,
    pub delete_settings: bool,
    pub about: bool,
    pub message: Option<String>,
}

pub struct App {
    pub tx: Sender<Cmd>,
    pub rx: Receiver<Event>,
    pub cancel: Arc<AtomicBool>,
    pub busy: bool,
    pub task: String,
    pub status: String,
    pub progress: f32,
    pub log: Vec<String>,
    pub queue: Vec<String>,

    pub device: Option<Device>,
    pub use_sim: bool,
    pub sim_film: SimFilm,

    pub st: GuiSettings,
    pub focus_pos: u32,
    pub focus_point: Option<(f32, f32)>,
    pub frame: u32,
    pub selected: BTreeSet<u32>,
    pub layout: Option<Vec<DetectedFrame>>,
    pub previews: BTreeMap<u32, RawImage>,
    /// Part of the frame each preview covers (zoomed previews cover the crop only).
    pub covers: BTreeMap<u32, Crop>,
    /// Cover of the preview being scanned.
    pub pending_cover: Crop,
    pub preview_tex: Option<TextureHandle>,
    /// Pre-curve processed preview (for eyedroppers and auto contrast) and the processed one.
    pub preview_img: Option<RawImage>,
    pub proc_dirty: bool,
    pub crops: BTreeMap<u32, Crop>,
    pub drag_start: Option<(f32, f32)>,
    pub thumbs: BTreeMap<u32, Thumb>,
    pub histogram: [Vec<u32>; 4],
    /// Pixel under the cursor in the preview (R, G, B 0..255).
    pub cursor_rgb: Option<[u8; 3]>,
    pub cursor_xy: Option<(u32, u32)>,

    // scan window
    pub scan_window_open: bool,
    pub drawer_open: bool,
    pub drawer_thumbs: bool,
    pub tab: PreviewTab,
    pub help_text: String,
    pub cursor: Cursor,
    pub show_grid: bool,
    /// Zoomed part of the frame shown in the preview area (scanner coords), None = whole frame.
    pub view: Option<Crop>,

    // tool palette
    pub palette_open: bool,
    pub progress_open: bool,
    pub progress_details: bool,
    pub progress_tab: usize,
    pub curves_channel: usize,
    pub curves_state: EditorState,
    pub lch_channel: usize,
    pub lch_state: EditorState,
    pub pick: Option<CurveCmd>,
    pub ice_more: bool,
    pub analog_dirty: bool,

    pub docs: Vec<Doc>,
    pub next_doc: u64,
    pub dlg: Dialogs,
    pub prefs_draft: Option<crate::prefs::PrefsDraft>,

    saved_json: String,
    last_save_check: std::time::Instant,
    /// Scripted actions for headless testing (OCS_GUI_SCRIPT="preview,palette=curves,...").
    script: VecDeque<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (tx_cmd, rx_cmd) = channel();
        let (tx_ev, rx_ev) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let ctx = cc.egui_ctx.clone();
        worker::spawn(rx_cmd, tx_ev, cancel.clone(), move || ctx.request_repaint());
        let mut st = settings::load();
        theme::apply(&cc.egui_ctx, st.prefs.dark_theme);
        if st.expanded.len() < crate::palettes::PALETTES.len() {
            st.expanded.resize(crate::palettes::PALETTES.len(), false);
        }
        let saved_json = settings::to_json(&st);
        let use_sim = std::env::var_os("OCS_SIM").is_some();
        let app = App {
            tx: tx_cmd,
            rx: rx_ev,
            cancel,
            busy: false,
            task: String::new(),
            status: "Ready.".into(),
            progress: 0.0,
            log: vec![],
            queue: vec![],
            device: None,
            use_sim,
            sim_film: SimFilm::ColorNegative,
            st,
            focus_pos: 0,
            focus_point: None,
            frame: 1,
            selected: BTreeSet::new(),
            layout: None,
            previews: BTreeMap::new(),
            covers: BTreeMap::new(),
            pending_cover: Crop::FULL,
            preview_tex: None,
            preview_img: None,
            proc_dirty: true,
            crops: BTreeMap::new(),
            drag_start: None,
            thumbs: BTreeMap::new(),
            histogram: Default::default(),
            cursor_rgb: None,
            cursor_xy: None,
            scan_window_open: true,
            drawer_open: false,
            drawer_thumbs: false,
            tab: PreviewTab::Processed,
            help_text: String::new(),
            cursor: Cursor::Select,
            show_grid: false,
            view: None,
            palette_open: true,
            progress_open: false,
            progress_details: false,
            progress_tab: 0,
            curves_channel: 0,
            curves_state: EditorState::default(),
            lch_channel: 0,
            lch_state: EditorState::default(),
            pick: None,
            ice_more: false,
            analog_dirty: false,
            docs: vec![],
            next_doc: 1,
            dlg: Dialogs::default(),
            prefs_draft: None,
            saved_json,
            last_save_check: std::time::Instant::now(),
            script: std::env::var("OCS_GUI_SCRIPT")
                .map(|v| {
                    v.split(',')
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        };
        let _ = app.tx.send(Cmd::Connect {
            sim: app.sim_config(),
        });
        app
    }

    pub fn sim_config(&self) -> Option<SimConfig> {
        let env_u32 = |k: &str, d: u32| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(d)
        };
        self.use_sim.then(|| SimConfig {
            film: self.sim_film,
            // e.g. OCS_SIM_EXPOSED=2 OCS_SIM_SHIFT=2000: a short strip whose pictures
            // straddle the holder slots, like a real roll
            exposed_frames: env_u32("OCS_SIM_EXPOSED", 6),
            picture_shift: env_u32("OCS_SIM_SHIFT", 0),
            ..Default::default()
        })
    }

    pub fn send(&mut self, task: &str, c: Cmd) {
        self.busy = true;
        self.progress = 0.0;
        self.task = task.to_string();
        self.queue = vec![task.to_string()];
        self.log.push(format!("{task} started {}.", now()));
        let _ = self.tx.send(c);
    }

    pub fn caps(&self) -> Option<&Capabilities> {
        self.device.as_ref().map(|d| &d.caps)
    }

    pub fn ready(&self) -> bool {
        !self.busy && self.device.is_some()
    }

    // ------------------------------------------------------------------ derived settings

    pub fn film(&self) -> process::FilmType {
        film_type(self.st.film_kind, self.st.grayscale)
    }

    pub fn ice_on(&self) -> bool {
        self.st.enables.ice
    }

    /// The Digital ICE mode chosen in the palette (kept while ICE is switched off).
    pub fn ice_mode(&self) -> DustMode {
        if self.st.proc.dust == DustMode::Off {
            DustMode::Normal
        } else {
            self.st.proc.dust
        }
    }

    /// Process settings with the palettes' on/off switches and the film menus applied.
    pub fn effective_proc(&self, natural: bool) -> ProcessSettings {
        let base = &self.st.proc;
        let mut s = if natural {
            ProcessSettings {
                film: base.film,
                auto_levels: base.auto_levels,
                negative_clip: base.negative_clip,
                negative_white_clip: base.negative_white_clip,
                film_base: base.film_base,
                ..Default::default()
            }
        } else {
            base.clone()
        };
        s.film = self.film();
        s.hw_inverted = self.st.hw_negative;
        let e = self.st.enables;
        s.dust = if e.ice {
            self.ice_mode()
        } else {
            DustMode::Off
        };
        if !natural {
            if !e.post_processing {
                s.restore_colors = 0.0;
                s.grain = 0.0;
            }
            if !e.dee {
                s.shadows = 0.0;
                s.highlights = 0.0;
            }
            if !e.curves {
                s.curve = Default::default();
                s.channel_curves = Default::default();
            }
            if !e.color_balance {
                s.brightness = 0.0;
                s.contrast = 0.0;
                s.color_balance = [0.0; 3];
            }
            if !e.usm {
                s.sharpen = 0.0;
            }
            if !e.lch {
                s.lch = Default::default();
            }
        }
        s
    }

    /// Settings for the on-screen preview (no IR kept; ICE only if the preferences say so).
    pub fn preview_settings(&self, natural: bool) -> ProcessSettings {
        let mut s = self.effective_proc(natural);
        s.keep_ir = false;
        if !self.st.prefs.preview.digital_ice {
            s.dust = DustMode::Off;
        }
        s
    }

    /// Scanner resolution from the Crop palette (output resolution × scale), snapped to
    /// what the scanner supports.
    pub fn scan_dpi(&self) -> u32 {
        let want = (self.st.crop.resolution * self.st.crop.scale / 100.0).max(1.0) as u32;
        let res = self
            .caps()
            .map(|c| c.resolutions())
            .unwrap_or_else(|| vec![2900, 1450, 966, 725, 580, 483, 414, 362, 322, 290]);
        // smallest supported resolution that is at least what was asked, else the maximum
        res.iter()
            .copied()
            .filter(|&r| r >= want)
            .min()
            .unwrap_or_else(|| res.iter().copied().max().unwrap_or(2900))
    }

    /// Crop area in mm (scanner coordinates) for the current frame.
    pub fn crop_area(&self, frame: u32) -> Option<AreaMm> {
        let caps = self.caps()?;
        let c = self.crops.get(&frame).copied().unwrap_or(Crop::FULL).norm();
        if c.is_full() {
            return None;
        }
        let wmm = caps.boundary_x as f64 * caps.unit_mm;
        let hmm = caps.boundary_y as f64 * caps.unit_mm;
        Some(AreaMm {
            x0: c.u0 as f64 * wmm,
            y0: c.v0 as f64 * hmm,
            x1: c.u1 as f64 * wmm,
            y1: c.v1 as f64 * hmm,
        })
    }

    /// Size in mm of the scanned area (crop, or the whole frame) for the current frame.
    pub fn area_mm(&self, frame: u32) -> (f64, f64) {
        if let Some(a) = self.scan_params(frame, Context::Single).area {
            return ((a.x1 - a.x0).abs(), (a.y1 - a.y0).abs());
        }
        let caps = self.caps();
        let w = caps
            .map(|c| c.boundary_x as f64 * c.unit_mm)
            .unwrap_or(25.1);
        let h = caps
            .map(|c| c.boundary_y as f64 * c.unit_mm)
            .unwrap_or(37.9);
        (w, h)
    }

    /// Output size in pixels of the final scan of `frame` (rotation applied).
    pub fn output_px(&self, frame: u32) -> (u32, u32) {
        let (w, h) = self.area_mm(frame);
        let dpi = self.scan_dpi() as f64;
        let (pw, ph) = (
            (w / 25.4 * dpi).round() as u32,
            (h / 25.4 * dpi).round() as u32,
        );
        if self.st.proc.rotate % 2 == 1 {
            (ph, pw)
        } else {
            (pw, ph)
        }
    }

    pub fn output_bytes(&self, frame: u32) -> u64 {
        let (w, h) = self.output_px(frame);
        let ch = if self.film().is_bw() { 1 } else { 3 };
        let bpc = if self.st.bits16 { 2 } else { 1 };
        w as u64 * h as u64 * ch * bpc
    }

    fn wants_ir(&self, ctx: Context) -> bool {
        let ice = self.ice_on() && (ctx != Context::Preview || self.st.prefs.preview.digital_ice);
        ice || (ctx != Context::Preview && (self.st.proc.keep_ir || self.st.save_raw))
    }

    pub fn scan_params(&self, frame: u32, ctx: Context) -> ScanParams {
        let prefs = &self.st.prefs;
        let before = match ctx {
            Context::Preview => prefs.preview.before,
            Context::Single => prefs.single.before,
            Context::Batch => prefs.batch.before,
        };
        let ae_on = if self.st.film_kind.is_negative() {
            before.ae_negative
        } else {
            before.ae_positive
        };
        let mut exposure = self.st.exposure;
        let ev = self.st.analog_ev;
        exposure.multiplier = 1.0;
        exposure.gain = [0, 1, 2].map(|c| 2f64.powf((ev[0] + ev[c + 1]) as f64));
        let focus = match (before.autofocus, self.focus_point) {
            (true, Some((u, v))) => {
                let caps = self.caps();
                let (bx, by) = caps
                    .map(|c| (c.boundary_x, c.boundary_y))
                    .unwrap_or((2900, 4300));
                Focus::AutoAt((u * bx as f32) as u32, (v * by as f32) as u32)
            }
            (true, None) => Focus::AutoCentre,
            (false, _) => Focus::Manual(self.focus_pos),
        };
        let multi = ctx != Context::Preview || prefs.preview.multi_sampling;
        let mut p = ScanParams {
            dpi: self.scan_dpi(),
            area: if ctx != Context::Preview {
                self.crop_area(frame)
            } else {
                None
            },
            frame,
            bits: if self.st.bits16 {
                self.caps().map(|c| c.max_bits).unwrap_or(14)
            } else {
                8
            },
            infrared: self.wants_ir(ctx),
            hw_negative: self.st.hw_negative,
            hw_samples: if multi { self.st.hw_samples } else { 1 },
            exposure,
            auto_exposure: if ae_on { self.st.ae } else { AutoExposure::Off },
            focus,
            lines_per_read: 16,
            offset_mm: self.st.offset_mm,
        };
        if let (Some(layout), Some(caps)) = (&self.layout, self.caps()) {
            if let Some(f) = layout.get(frame as usize - 1) {
                let user_crop = self
                    .crops
                    .get(&frame)
                    .copied()
                    .filter(|c| !c.is_full() && ctx != Context::Preview);
                let mut q =
                    workflow::params_for_detected(&p, f, caps, workflow::DETECTED_MARGIN_MM);
                q.offset_mm += self.st.offset_mm;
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

    pub fn n_frames(&self) -> u32 {
        match &self.layout {
            Some(l) => l.len().max(1) as u32,
            None => self.caps().map(|c| c.frames.max(1)).unwrap_or(1),
        }
    }

    pub fn strip_adapter(&self) -> bool {
        self.n_frames() > 1
    }

    // ------------------------------------------------------------------ actions

    pub fn do_preview(&mut self) {
        if !self.ready() {
            return;
        }
        let params = self.scan_params(self.frame, Context::Preview);
        self.progress_open = true;
        self.pending_cover = Crop::FULL;
        self.view = None;
        self.send("Acquiring preview", Cmd::Preview { params });
    }

    pub fn do_autofocus(&mut self) {
        if !self.ready() {
            return;
        }
        let mut params = self.scan_params(self.frame, Context::Single);
        if let Focus::Manual(_) = params.focus {
            params.focus = Focus::AutoCentre;
        }
        self.send("Focusing", Cmd::Autofocus { params });
    }

    pub fn do_autoexposure(&mut self) {
        // Nikon's AE button runs a preview with auto exposure forced on.
        if !self.ready() {
            return;
        }
        let mut params = self.scan_params(self.frame, Context::Preview);
        params.auto_exposure = if self.st.ae == AutoExposure::Off {
            AutoExposure::Smart
        } else {
            self.st.ae
        };
        self.progress_open = true;
        self.pending_cover = Crop::FULL;
        self.view = None;
        self.send("Auto exposure", Cmd::Preview { params });
    }

    pub fn do_eject(&mut self) {
        if !self.ready() {
            return;
        }
        self.previews.clear();
        self.covers.clear();
        self.thumbs.clear();
        self.preview_tex = None;
        self.preview_img = None;
        self.layout = None;
        self.send("Ejecting film", Cmd::Eject);
    }

    pub fn do_thumbnails(&mut self) {
        if !self.ready() {
            return;
        }
        self.thumbs.clear();
        let dpi = self.caps().map(|c| c.res_x_max / 10).unwrap_or(290);
        let jobs: Vec<(u32, ScanParams)> = (1..=self.n_frames())
            .map(|f| {
                let mut p = self.scan_params(f, Context::Preview);
                p.dpi = dpi;
                p.infrared = false;
                p.area = None;
                if f > 1 {
                    p.focus = Focus::Keep;
                }
                (f, p)
            })
            .collect();
        self.drawer_open = true;
        self.drawer_thumbs = true;
        self.progress_open = true;
        self.send("Thumbnail scan", Cmd::Thumbnails { jobs });
    }

    pub fn do_detect(&mut self) {
        if !self.ready() {
            return;
        }
        let params = self.scan_params(1, Context::Preview);
        let negative = self.film().is_negative() && !self.st.hw_negative;
        self.progress_open = true;
        self.send("Detecting frames", Cmd::Detect { params, negative });
    }

    /// The selected frames (or the current one) to scan.
    pub fn scan_frames(&self) -> Vec<u32> {
        if self.selected.len() > 1 {
            self.selected.iter().copied().collect()
        } else {
            vec![self.frame]
        }
    }

    /// The Scan button: batch scans first show the File Saving Options when the
    /// preferences ask for it.
    pub fn press_scan(&mut self) {
        if !self.ready() {
            return;
        }
        let batch = self.scan_frames().len() > 1;
        if batch && self.st.prefs.batch.prompt {
            self.dlg.batch = true;
            return;
        }
        self.start_scan();
    }

    pub fn start_scan(&mut self) {
        if !self.ready() {
            return;
        }
        let frames = self.scan_frames();
        let batch = frames.len() > 1;
        let ctx = if batch {
            Context::Batch
        } else {
            Context::Single
        };
        let settings = self.effective_proc(false);
        let jobs: Vec<(u32, ScanParams)> = frames
            .iter()
            .enumerate()
            .map(|(i, &f)| {
                let mut p = self.scan_params(f, ctx);
                // refocus each frame only if the preferences ask for it
                if i > 0 && !self.st.prefs.batch.before.autofocus {
                    p.focus = Focus::Keep;
                }
                (f, p)
            })
            .collect();
        let save_to_disk = if batch {
            self.st.prefs.batch.save_to_disk
        } else {
            self.st.prefs.single.save_to_disk
        };
        let save = save_to_disk.then(|| {
            let ext = ext_of(self.st.format);
            let paths = (0..frames.len() as u32)
                .map(|k| {
                    self.st
                        .out_dir
                        .join(self.st.naming.name(self.st.naming.next_index + k, ext))
                })
                .collect();
            SaveSpec {
                paths,
                format: self.st.format,
                jpeg_quality: self.st.prefs.jpeg_quality,
                save_raw: self.st.save_raw,
            }
        });
        if save.is_some() {
            self.st.naming.next_index += frames.len() as u32;
        }
        self.progress_open = true;
        let task = if batch {
            "Batch scan"
        } else {
            "Acquiring scan"
        };
        self.send(
            task,
            Cmd::Scan(Box::new(ScanJob {
                frames: jobs,
                passes: self.st.passes,
                settings,
                save,
                stop_on_errors: !batch || self.st.prefs.batch.stop_on_errors,
            })),
        );
        self.queue = frames.iter().map(|f| format!("Item {f} Scan")).collect();
    }

    pub fn reconnect(&mut self) {
        self.previews.clear();
        self.covers.clear();
        self.thumbs.clear();
        self.preview_tex = None;
        self.layout = None;
        let sim = self.sim_config();
        self.send("Connecting", Cmd::Connect { sim });
    }

    pub fn cancel_task(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn open_image(&mut self, path: PathBuf) {
        match output::load(&path) {
            Ok(img) => {
                let title = path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                self.add_doc(title, img, Some(path));
            }
            Err(e) => self.dlg.message = Some(format!("Error opening {}: {e}", path.display())),
        }
    }

    pub fn add_doc(&mut self, title: String, img: RawImage, path: Option<PathBuf>) {
        let id = self.next_doc;
        self.next_doc += 1;
        self.docs.push(Doc {
            id,
            title,
            img,
            tex: None,
            path,
            open: true,
            zoom: 0.0,
        });
    }

    pub fn active_doc(&mut self) -> Option<&mut Doc> {
        self.docs.iter_mut().rev().find(|d| d.open)
    }

    pub fn save_doc_as(&mut self) {
        let fmt = self.st.prefs.default_format;
        let q = self.st.prefs.jpeg_quality;
        let dir = self.st.out_dir.clone();
        let Some(doc) = self.active_doc() else { return };
        let name = doc.title.clone();
        if let Some(p) = rfd::FileDialog::new()
            .set_directory(&dir)
            .set_file_name(&name)
            .add_filter("TIFF", &["tif", "tiff"])
            .add_filter("PNG", &["png"])
            .add_filter("JPEG", &["jpg", "jpeg"])
            .save_file()
        {
            let f = Format::from_path(&p, matches!(fmt, Format::Tiff16 | Format::Png16));
            match output::save(&doc.img, &p, f, q) {
                Ok(()) => {
                    doc.title = p
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    doc.path = Some(p);
                }
                Err(e) => self.dlg.message = Some(format!("Error writing the image: {e}")),
            }
        }
    }

    pub fn rotate(&mut self, cw: bool) {
        self.st.proc.rotate = (self.st.proc.rotate + if cw { 1 } else { 3 }) % 4;
        self.proc_dirty = true;
    }

    pub fn flip(&mut self, horizontal: bool) {
        // vertical flip = horizontal flip + half turn
        self.st.proc.flip = !self.st.proc.flip;
        if !horizontal {
            self.st.proc.rotate = (self.st.proc.rotate + 2) % 4;
        }
        self.proc_dirty = true;
    }

    pub fn reset_to_defaults(&mut self) {
        let d = GuiSettings::default();
        self.st.apply_scan_settings(&GuiSettings {
            out_dir: self.st.out_dir.clone(),
            naming: self.st.naming.clone(),
            ..d
        });
        self.crops.clear();
        self.proc_dirty = true;
    }

    // ------------------------------------------------------------------ events

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Connected {
                    desc,
                    model,
                    caps,
                    firmware,
                } => {
                    self.log.push(format!(
                        "Connected to {} (firmware {firmware}), {} frame(s) in holder",
                        model.name(),
                        caps.frames
                    ));
                    if self.frame > caps.frames.max(1) {
                        self.frame = 1;
                    }
                    if self.st.crop.resolution > caps.res_x_max as f32 * 4.0 {
                        self.st.crop.resolution = caps.res_x_max as f32;
                    }
                    self.device = Some(Device {
                        desc,
                        model,
                        caps,
                        firmware,
                    });
                    self.scan_window_open = true;
                    self.status = "Ready.".into();
                }
                Event::Status(s) => self.status = s,
                Event::Progress(p) => self.progress = p,
                Event::Preview { frame, raw } => {
                    self.previews.insert(frame, raw);
                    self.covers.insert(
                        frame,
                        std::mem::replace(&mut self.pending_cover, Crop::FULL),
                    );
                    self.frame = frame;
                    self.proc_dirty = true;
                }
                Event::Strip { frames, thumbs } => {
                    self.log
                        .push(format!("{} picture(s) detected on the strip", frames.len()));
                    self.layout = Some(frames);
                    self.previews.clear();
                    self.covers.clear();
                    self.crops.clear();
                    self.selected.clear();
                    self.thumbs.clear();
                    for (i, t) in thumbs.into_iter().enumerate() {
                        self.thumbs.insert(
                            i as u32 + 1,
                            Thumb {
                                raw: t,
                                tex: None,
                                dirty: true,
                            },
                        );
                    }
                    self.frame = 1;
                    self.selected.insert(1);
                    self.drawer_open = true;
                    self.drawer_thumbs = true;
                }
                Event::Thumb { frame, raw } => {
                    // until a real preview is made, the thumbnail stands in for it
                    self.previews.entry(frame).or_insert_with(|| raw.clone());
                    if frame == self.frame {
                        self.proc_dirty = true;
                    }
                    self.thumbs.insert(
                        frame,
                        Thumb {
                            raw,
                            tex: None,
                            dirty: true,
                        },
                    );
                }
                Event::Scanned {
                    frame,
                    path,
                    image,
                    warnings,
                } => {
                    for w in warnings {
                        self.log.push(format!("warning: {w}"));
                    }
                    let title = match &path {
                        Some(p) => p
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        None => format!("Untitled-{frame}"),
                    };
                    let close = if self.scan_frames().len() > 1 {
                        self.st.prefs.batch.close_and_eject
                    } else {
                        self.st.prefs.single.close_and_eject
                    };
                    // Like Nikon Scan: the scanned image opens in its own window.
                    self.add_doc(title, *image, path);
                    if close {
                        self.scan_window_open = false;
                    }
                }
                Event::Log(l) => self.log.push(l),
                Event::Focus(f) => self.focus_pos = f,
                Event::Error(e) => {
                    self.log.push(format!("{} failed: {e}", self.task));
                    self.status = format!("Error: {e}");
                    self.dlg.message = Some(e);
                }
                Event::Idle => {
                    if self.busy {
                        self.log.push(format!("{} completed {}.", self.task, now()));
                    }
                    self.busy = false;
                    self.progress = 0.0;
                    self.queue.clear();
                    if !self.status.starts_with("Error") {
                        self.status = "Ready.".into();
                    }
                }
            }
            ctx.request_repaint();
        }
    }

    /// Re-render the preview when the settings or the image changed.
    pub fn refresh_preview(&mut self, ctx: &egui::Context) {
        if !self.proc_dirty {
            return;
        }
        self.proc_dirty = false;
        for t in self.thumbs.values_mut() {
            t.dirty = true;
        }
        let Some(raw) = self.previews.get(&self.frame) else {
            self.preview_tex = None;
            self.preview_img = None;
            return;
        };
        let natural = self.tab == PreviewTab::Natural;
        let mut s = self.preview_settings(natural);
        // the preview shows the whole frame unrotated in scanner orientation, then rotated
        let (img, _) = process::process(raw, &s);
        self.histogram = histogram(&img);
        let disp = gamma_adjust(&img, self.st.prefs.preview_gamma);
        self.preview_tex = Some(ctx.load_texture(
            "preview",
            ColorImage::from_rgba_unmultiplied(
                [disp.width as usize, disp.height as usize],
                &disp.to_rgba8(),
            ),
            TextureOptions::LINEAR,
        ));
        // pre-curve image for the eyedroppers / auto contrast (unrotated)
        s.curve = Default::default();
        s.channel_curves = Default::default();
        s.lch = Default::default();
        s.rotate = 0;
        s.flip = false;
        self.preview_img = Some(process::process(raw, &s).0);
    }

    /// Auto contrast / eyedropper results applied to the curves (Nikon's Curves palette).
    #[allow(clippy::needless_range_loop)] // the channel indexes the sample and the curves
    pub fn curve_command(&mut self, cmd: CurveCmd, sample: Option<[f32; 3]>) {
        match cmd {
            CurveCmd::ResetAll => {
                self.st.proc.curve = Default::default();
                self.st.proc.channel_curves = Default::default();
                self.st.proc.lch = Default::default();
            }
            CurveCmd::AutoContrast => {
                let Some(img) = &self.preview_img else { return };
                let (lo, hi) = (
                    self.st.prefs.advanced.ac_black / 100.0,
                    self.st.prefs.advanced.ac_white / 100.0,
                );
                let nc = img.channels.min(3) as usize;
                for c in 0..3 {
                    let ch = c.min(nc - 1);
                    let mut v: Vec<u16> = img
                        .data
                        .chunks_exact(img.channels as usize)
                        .map(|p| p[ch])
                        .collect();
                    v.sort_unstable();
                    let n = v.len().max(1);
                    let q = |f: f32| v[((n as f32 * f) as usize).min(n - 1)] as f32 / 65535.0;
                    let l = &mut self.st.proc.channel_curves[c].levels;
                    l.in_black = q(lo);
                    l.in_white = q(1.0 - hi).max(l.in_black + 0.02);
                }
            }
            CurveCmd::PickBlack | CurveCmd::PickWhite | CurveCmd::PickGray => {
                let Some(rgb) = sample else {
                    self.pick = if self.pick == Some(cmd) {
                        None
                    } else {
                        Some(cmd)
                    };
                    return;
                };
                let adv = self.st.prefs.advanced;
                for c in 0..3 {
                    let l = &mut self.st.proc.channel_curves[c].levels;
                    match cmd {
                        CurveCmd::PickBlack => {
                            l.in_black = rgb[c].min(l.in_white - 0.02);
                            l.out_black = adv.black[c + 1] as f32 / 255.0;
                        }
                        CurveCmd::PickWhite => {
                            l.in_white = rgb[c].max(l.in_black + 0.02);
                            l.out_white = adv.white[c + 1] as f32 / 255.0;
                        }
                        _ => {
                            // gamma so that the sample lands on the gray target
                            let t = ((rgb[c] - l.in_black) / (l.in_white - l.in_black).max(1e-3))
                                .clamp(0.02, 0.98);
                            let target = adv.gray[c] as f32 / 255.0;
                            l.gamma = (t.ln() / target.clamp(0.02, 0.98).ln()).clamp(0.1, 10.0);
                        }
                    }
                }
                self.pick = None;
            }
        }
        self.proc_dirty = true;
    }

    // ------------------------------------------------------------------ persistence

    fn autosave(&mut self, ctx: &egui::Context, force: bool) {
        let period = std::time::Duration::from_secs(1);
        let elapsed = self.last_save_check.elapsed();
        if !force && elapsed < period {
            ctx.request_repaint_after(period - elapsed);
            return;
        }
        self.last_save_check = std::time::Instant::now();
        let json = settings::to_json(&self.st);
        if json != self.saved_json {
            settings::save_json(&json);
            self.saved_json = json;
        }
    }

    /// Run the next scripted action when the scanner thread is idle.
    fn run_script(&mut self, ctx: &egui::Context) {
        if self.busy || self.device.is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        let Some(step) = self.script.pop_front() else {
            return;
        };
        log::info!("script: {step}");
        let (cmd, arg) = step.split_once('=').unwrap_or((step.as_str(), ""));
        match cmd {
            "detect" => self.do_detect(),
            "preview" => self.do_preview(),
            "thumbs" => self.do_thumbnails(),
            "frame" => {
                self.frame = arg.parse().unwrap_or(1);
                self.selected = [self.frame].into();
                self.proc_dirty = true;
            }
            "select" => {
                self.selected = arg.split(':').filter_map(|f| f.parse().ok()).collect();
            }
            "film" => {
                self.st.film_kind = match arg {
                    "positive" => settings::FilmKind::Positive,
                    "bw-negative" | "mono" => settings::FilmKind::NegMono,
                    _ => settings::FilmKind::NegColor,
                };
                self.proc_dirty = true;
            }
            "palette" => {
                if let Some(i) = crate::palettes::PALETTES.iter().position(|p| p.key == arg) {
                    self.st.expanded[i] = true;
                    self.palette_open = true;
                }
            }
            "collapse" => self.st.expanded.iter_mut().for_each(|e| *e = false),
            "curve" => {
                if let Some((x, y)) = arg.split_once(':') {
                    if let (Ok(x), Ok(y)) = (x.parse::<f32>(), y.parse::<f32>()) {
                        self.st.proc.curve.points.push((x, y));
                        self.st
                            .proc
                            .curve
                            .points
                            .sort_by(|a, b| a.0.total_cmp(&b.0));
                        self.proc_dirty = true;
                    }
                }
            }
            "crop" => {
                let v: Vec<f32> = arg.split(':').filter_map(|x| x.parse().ok()).collect();
                if v.len() == 4 {
                    self.crops.insert(
                        self.frame,
                        Crop {
                            u0: v[0],
                            v0: v[1],
                            u1: v[2],
                            v1: v[3],
                        }
                        .norm(),
                    );
                }
            }
            "prefs" => {
                self.dlg.prefs = true;
                self.dlg.prefs_category = arg.parse().unwrap_or(0);
            }
            "closeprefs" => self.dlg.prefs = false,
            "drawer" => self.drawer_open = arg != "0",
            "natural" => {
                self.tab = PreviewTab::Natural;
                self.proc_dirty = true;
            }
            "processed" => {
                self.tab = PreviewTab::Processed;
                self.proc_dirty = true;
            }
            "progress" => {
                self.progress_open = true;
                self.progress_details = arg == "details";
            }
            "nosave" => {
                self.st.prefs.single.save_to_disk = false;
                self.st.prefs.batch.save_to_disk = false;
            }
            "outdir" => self.st.out_dir = PathBuf::from(arg),
            "dpi" => {
                self.st.crop.resolution = arg.parse().unwrap_or(self.st.crop.resolution);
                self.st.crop.scale = 100.0;
            }
            "scan" => self.start_scan(),
            "zoomin" => self.zoom_in(),
            "zoomout" => self.zoom_out(),
            "autocontrast" => self.curve_command(CurveCmd::AutoContrast, None),
            "cursor" => {
                self.cursor = match arg {
                    "hand" => Cursor::Hand,
                    "zoom" => Cursor::Zoom,
                    "focus" => Cursor::Focus,
                    _ => Cursor::Select,
                }
            }
            "focuspoint" => {
                let v: Vec<f32> = arg.split(':').filter_map(|x| x.parse().ok()).collect();
                if v.len() == 2 {
                    self.focus_point = Some((v[0], v[1]));
                }
            }
            "ice" => self.st.enables.ice = arg != "0",
            "filesaving" => self.dlg.file_saving = true,
            "batchdlg" => self.dlg.batch = true,
            "about" => self.dlg.about = true,
            "theme" => self.st.prefs.dark_theme = arg != "light",
            "quit" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            other => log::warn!("unknown script step {other}"),
        }
        ctx.request_repaint();
    }

    // ------------------------------------------------------------------ main window

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::menu::bar(ui, |ui| {
            let ready = self.ready();
            ui.menu_button("File", |ui| {
                if ui
                    .add_enabled(self.device.is_some(), egui::Button::new("Open Scan Window"))
                    .clicked()
                {
                    self.scan_window_open = true;
                    ui.close_menu();
                }
                if ui.button("Connect / Rescan Scanners").clicked() {
                    self.reconnect();
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .add(egui::Button::new("Open...").shortcut_text("Ctrl+O"))
                    .clicked()
                {
                    ui.close_menu();
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter("Images", &["tif", "tiff", "png", "jpg", "jpeg"])
                        .pick_file()
                    {
                        self.open_image(p);
                    }
                }
                let has_doc = self.docs.iter().any(|d| d.open);
                if ui
                    .add_enabled(has_doc, egui::Button::new("Close"))
                    .clicked()
                {
                    if let Some(d) = self.active_doc() {
                        d.open = false;
                    }
                    ui.close_menu();
                }
                if ui
                    .add_enabled(
                        has_doc,
                        egui::Button::new("Save As...").shortcut_text("Ctrl+S"),
                    )
                    .clicked()
                {
                    ui.close_menu();
                    self.save_doc_as();
                }
                ui.separator();
                if ui.button("File Saving Options...").clicked() {
                    self.dlg.file_saving = true;
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                if ui
                    .add(egui::Button::new("Preferences...").shortcut_text("Ctrl+K"))
                    .clicked()
                {
                    self.dlg.prefs = true;
                    ui.close_menu();
                }
            });
            ui.menu_button("View", |ui| {
                ui.checkbox(&mut self.st.prefs.dark_theme, "Dark Theme");
                ui.separator();
                ui.checkbox(&mut self.show_grid, "Show Grid");
                ui.separator();
                ui.checkbox(&mut self.palette_open, "Tool Palette 1");
                ui.checkbox(&mut self.progress_open, "Progress Window");
                ui.checkbox(&mut self.scan_window_open, "Scan Window");
            });
            ui.add_enabled_ui(self.device.is_some() && self.scan_window_open, |ui| {
                ui.menu_button("Scanner", |ui| {
                    ui.menu_button("Film Type", |ui| {
                        for k in settings::FilmKind::ALL {
                            if ui.radio(self.st.film_kind == k, k.label()).clicked() {
                                self.st.film_kind = k;
                                self.proc_dirty = true;
                                ui.close_menu();
                            }
                        }
                    });
                    ui.menu_button("Scan Color Space", |ui| {
                        for (g, l) in [(false, "Calibrated RGB (sRGB)"), (true, "Grayscale")] {
                            if ui.radio(self.st.grayscale == g, l).clicked() {
                                self.st.grayscale = g;
                                self.proc_dirty = true;
                                ui.close_menu();
                            }
                        }
                    });
                    ui.menu_button("Bit Depth", |ui| {
                        let max = self.caps().map(|c| c.max_bits).unwrap_or(14);
                        for (b, l) in [(false, "8 bits".to_string()), (true, format!("{max} bits (16-bit file)"))] {
                            if ui.radio(self.st.bits16 == b, l).clicked() {
                                self.st.bits16 = b;
                                ui.close_menu();
                            }
                        }
                    });
                    ui.menu_button("Transform", |ui| {
                        if ui.button("Rotate CW").clicked() {
                            self.rotate(true);
                        }
                        if ui.button("Rotate CCW").clicked() {
                            self.rotate(false);
                        }
                        if ui.button("Flip Horizontal").clicked() {
                            self.flip(true);
                        }
                        if ui.button("Flip Vertical").clicked() {
                            self.flip(false);
                        }
                    });
                    ui.menu_button("Settings", |ui| self.settings_menu(ui));
                    ui.separator();
                    if ui.add_enabled(ready, egui::Button::new("Eject")).clicked() {
                        self.do_eject();
                        ui.close_menu();
                    }
                    if ui.add_enabled(ready, egui::Button::new("Load / Feed")).clicked() {
                        self.send("Feeding", Cmd::Load);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.add_enabled(ready && self.strip_adapter(), egui::Button::new("Detect Frames on Strip")).on_hover_text("OpenCoolScan: find the pictures actually on the strip and scan them where they are").clicked() {
                        self.do_detect();
                        ui.close_menu();
                    }
                    if ui.add_enabled(self.layout.is_some(), egui::Button::new("Use Holder Slot Positions")).clicked() {
                        self.layout = None;
                        self.thumbs.clear();
                        self.previews.clear();
        self.covers.clear();
                        self.proc_dirty = true;
                        ui.close_menu();
                    }
                });
            });
            ui.menu_button("Tools", |ui| {
                if ui
                    .checkbox(&mut self.use_sim, "Use Simulated Scanner")
                    .changed()
                {
                    self.reconnect();
                }
                if self.use_sim {
                    ui.horizontal(|ui| {
                        for (f, l) in [
                            (SimFilm::ColorNegative, "Negative"),
                            (SimFilm::Slide, "Slide"),
                            (SimFilm::BlackAndWhite, "B&W"),
                        ] {
                            if ui.radio(self.sim_film == f, l).clicked() {
                                self.sim_film = f;
                                self.reconnect();
                            }
                        }
                    });
                }
                ui.separator();
                match &self.device {
                    Some(d) => {
                        ui.label(format!("Connected: {}", d.title()));
                    }
                    None => {
                        ui.label("No scanner connected");
                    }
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("About OpenCoolScan...").clicked() {
                    self.dlg.about = true;
                    ui.close_menu();
                }
            });
        });
    }

    /// The Settings menu (scan window drop-down and Scanner → Settings).
    pub fn settings_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button("Save Settings...").clicked() {
            self.dlg.save_settings = Some(String::new());
            ui.close_menu();
        }
        if ui.button("Export Settings...").clicked() {
            ui.close_menu();
            if let Some(p) = rfd::FileDialog::new()
                .add_filter("OpenCoolScan settings", &["json"])
                .set_file_name("settings.json")
                .save_file()
            {
                if let Err(e) = std::fs::write(&p, settings::to_json(&self.st.scan_settings())) {
                    self.dlg.message = Some(format!("Error writing to settings file: {e}"));
                }
            }
        }
        if ui.button("Import Settings...").clicked() {
            ui.close_menu();
            if let Some(p) = rfd::FileDialog::new()
                .add_filter("OpenCoolScan settings", &["json"])
                .pick_file()
            {
                match settings::load_file(&p) {
                    Some(s) => {
                        self.st.apply_scan_settings(&s);
                        self.proc_dirty = true;
                    }
                    None => self.dlg.message = Some("Error reading from settings file.".into()),
                }
            }
        }
        if ui.button("Delete Settings...").clicked() {
            self.dlg.delete_settings = true;
            ui.close_menu();
        }
        ui.separator();
        if ui.button("Reset to Factory Defaults").clicked() {
            self.reset_to_defaults();
            ui.close_menu();
        }
        let names = settings::saved_names();
        if names.is_empty() {
            ui.add_enabled(false, egui::Button::new("No Saved Settings"));
        }
        for n in names.iter().take(9) {
            if ui.button(n).clicked() {
                if let Some(s) = settings::load_named(n) {
                    self.st.apply_scan_settings(&s);
                    self.proc_dirty = true;
                }
                ui.close_menu();
            }
        }
        ui.separator();
        if ui.button("Set User Settings").clicked() {
            self.st.user_settings = Some(Box::new(self.st.scan_settings()));
            ui.close_menu();
        }
        if ui
            .add_enabled(
                self.st.user_settings.is_some(),
                egui::Button::new("Reset to User Settings"),
            )
            .clicked()
        {
            if let Some(u) = self.st.user_settings.clone() {
                self.st.apply_scan_settings(&u);
                self.proc_dirty = true;
            }
            ui.close_menu();
        }
        if ui
            .add_enabled(
                self.st.user_settings.is_some(),
                egui::Button::new("Clear User Settings"),
            )
            .clicked()
        {
            self.st.user_settings = None;
            ui.close_menu();
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let has_doc = self.docs.iter().any(|d| d.open);
            if theme::tool_button(ui, Icon::Open, 28.0, false, true, "Open").clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("Images", &["tif", "tiff", "png", "jpg", "jpeg"])
                    .pick_file()
                {
                    self.open_image(p);
                }
            }
            if theme::tool_button(ui, Icon::Save, 28.0, false, has_doc, "Save As").clicked() {
                self.save_doc_as();
            }
            sep(ui);
            theme::tool_button(ui, Icon::Copy, 28.0, false, false, "Copy");
            sep(ui);
            theme::tool_button(ui, Icon::Print, 28.0, false, false, "Print");
            sep(ui);
            for (ic, c, tip) in [
                (Icon::Hand, Cursor::Hand, "Hand cursor"),
                (Icon::Marquee, Cursor::Select, "Selection cursor"),
                (Icon::Zoom, Cursor::Zoom, "Zoom cursor"),
            ] {
                if theme::tool_button(ui, ic, 28.0, self.cursor == c, true, tip).clicked() {
                    self.cursor = c;
                }
            }
            sep(ui);
            if theme::tool_button(ui, Icon::RotateCcw, 28.0, false, true, "Rotate CCW").clicked() {
                self.rotate(false);
            }
            if theme::tool_button(ui, Icon::RotateCw, 28.0, false, true, "Rotate CW").clicked() {
                self.rotate(true);
            }
            sep(ui);
            if theme::tool_button(ui, Icon::Help, 28.0, false, true, "About").clicked() {
                self.dlg.about = true;
            }
            sep(ui);
            if theme::tool_button(
                ui,
                Icon::ScanWindow,
                28.0,
                self.scan_window_open,
                self.device.is_some(),
                "Scan window",
            )
            .clicked()
            {
                self.scan_window_open = !self.scan_window_open;
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let w = ui.available_width();
            ui.allocate_ui(Vec2::new(w - 260.0, 18.0), |ui| {
                ui.label(&self.status);
            });
            ui.separator();
            if self.busy {
                ui.add(
                    egui::ProgressBar::new(self.progress)
                        .desired_width(150.0)
                        .desired_height(12.0),
                );
            } else {
                ui.label(match &self.device {
                    Some(d) => d.desc.clone(),
                    None => "No scanner".into(),
                });
            }
        });
    }

    fn doc_windows(&mut self, ctx: &egui::Context, area: Rect) {
        let mut close_all_closed = false;
        for (k, d) in self.docs.iter_mut().enumerate() {
            if !d.open {
                close_all_closed = true;
                continue;
            }
            if d.tex.is_none() {
                let f = (d.img.width.max(d.img.height) / 1600).max(1);
                let small = d.img.downsample(f);
                d.tex = Some(ctx.load_texture(
                    format!("doc{}", d.id),
                    ColorImage::from_rgba_unmultiplied(
                        [small.width as usize, small.height as usize],
                        &small.to_rgba8(),
                    ),
                    TextureOptions::LINEAR,
                ));
            }
            let tex = d.tex.clone().unwrap();
            let mut open = true;
            let title = format!("{} @ {}%", d.title, (d.zoom.max(0.01) * 100.0).round());
            egui::Window::new(title.clone())
                .id(egui::Id::new(("doc", d.id)))
                .title_bar(false)
                .default_pos(
                    area.min
                        + Vec2::new(40.0 + 24.0 * (k % 8) as f32, 40.0 + 24.0 * (k % 8) as f32),
                )
                .default_size({
                    let a = d.img.width as f32 / d.img.height.max(1) as f32;
                    let h = 420.0f32.min(area.height() - 80.0);
                    Vec2::new((h * a).clamp(200.0, area.width() - 80.0), h + 4.0)
                })
                .constrain_to(area)
                .resizable(true)
                .show(ctx, |ui| {
                    if theme::title_bar(ui, &title, true) {
                        open = false;
                    }
                    let avail = ui.available_size();
                    let ts = tex.size_vec2();
                    let fit = (avail.x / ts.x).min(avail.y / ts.y).max(0.01);
                    let scale = if d.zoom <= 0.0 {
                        fit
                    } else {
                        d.zoom * d.img.width as f32 / ts.x
                    };
                    d.zoom = scale * ts.x / d.img.width as f32;
                    egui::ScrollArea::both().show(ui, |ui| {
                        let r = ui.add(
                            egui::Image::from_texture((tex.id(), ts * scale))
                                .sense(egui::Sense::click()),
                        );
                        r.context_menu(|ui| {
                            if ui.button("Zoom In").clicked() {
                                d.zoom *= 1.5;
                                ui.close_menu();
                            }
                            if ui.button("Zoom Out").clicked() {
                                d.zoom /= 1.5;
                                ui.close_menu();
                            }
                            if ui.button("Fit in Window").clicked() {
                                d.zoom = 0.0;
                                ui.close_menu();
                            }
                        });
                    });
                });
            if !open {
                d.open = false;
            }
        }
        if close_all_closed {
            self.docs.retain(|d| d.open);
        }
    }
}

fn sep(ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(9.0, 20.0), egui::Sense::hover());
    ui.painter().line_segment(
        [r.center_top(), r.center_bottom()],
        egui::Stroke::new(1.0, theme::pal().border),
    );
}

pub fn ext_of(f: Format) -> &'static str {
    match f {
        Format::Tiff16 | Format::Tiff8 => "tif",
        Format::Png16 | Format::Png8 => "png",
        Format::Jpeg => "jpg",
    }
}

pub fn fmt_label(f: Format) -> &'static str {
    match f {
        Format::Tiff16 => "TIFF (16-bit)",
        Format::Tiff8 => "TIFF (8-bit)",
        Format::Png16 => "PNG (16-bit)",
        Format::Png8 => "PNG (8-bit)",
        Format::Jpeg => "JPEG",
    }
}

pub fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    format!("at {h:02}:{m:02}:{s:02} UTC")
}

/// 256-bin histograms of R, G, B and luminance (8-bit scale).
pub fn histogram(img: &RawImage) -> [Vec<u32>; 4] {
    let mut h: [Vec<u32>; 4] = [vec![0; 256], vec![0; 256], vec![0; 256], vec![0; 256]];
    let c = img.channels as usize;
    for px in img.data.chunks_exact(c) {
        let v = [px[0], px[1.min(c - 1)], px[2.min(c - 1)]];
        for k in 0..3 {
            h[k][(v[k] >> 8) as usize] += 1;
        }
        let l = (0.299 * v[0] as f32 + 0.587 * v[1] as f32 + 0.114 * v[2] as f32) as u32 >> 8;
        h[3][l.min(255) as usize] += 1;
    }
    h
}

/// Preview gamma (Preferences → Gamma): the pipeline renders sRGB (≈2.2); a different
/// display gamma re-encodes for viewing only.
fn gamma_adjust(img: &RawImage, gamma: f32) -> RawImage {
    if (gamma - 2.2).abs() < 0.01 {
        return img.clone();
    }
    let k = 2.2 / gamma.max(0.5);
    let lut: Vec<u16> = (0..=65535u32)
        .map(|v| ((v as f32 / 65535.0).powf(k) * 65535.0).round() as u16)
        .collect();
    let mut out = img.clone();
    let c = img.channels as usize;
    for px in out.data.chunks_exact_mut(c) {
        for v in px.iter_mut().take(3) {
            *v = lut[*v as usize];
        }
    }
    out
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let json = settings::to_json(&self.st);
        if json != self.saved_json {
            settings::save_json(&json);
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.st.prefs.dark_theme != theme::is_dark() {
            theme::apply(ctx, self.st.prefs.dark_theme);
            self.proc_dirty = true;
        }
        self.handle_events(ctx);
        self.autosave(ctx, false);
        if !self.script.is_empty() {
            self.run_script(ctx);
        }
        if ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::K,
            ))
        }) {
            self.dlg.prefs = true;
        }
        if ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::O,
            ))
        }) {
            if let Some(p) = rfd::FileDialog::new()
                .add_filter("Images", &["tif", "tiff", "png", "jpg", "jpeg"])
                .pick_file()
            {
                self.open_image(p);
            }
        }
        egui::TopBottomPanel::top("menu")
            .frame(
                egui::Frame::new()
                    .fill(theme::pal().panel)
                    .inner_margin(egui::Margin::symmetric(8, 3)),
            )
            .show(ctx, |ui| self.menu_bar(ui));
        egui::TopBottomPanel::top("toolbar")
            .frame(
                egui::Frame::new()
                    .fill(theme::pal().panel)
                    .inner_margin(egui::Margin::symmetric(8, 4)),
            )
            .show(ctx, |ui| self.toolbar(ui));
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::new()
                    .fill(theme::pal().panel)
                    .inner_margin(egui::Margin::symmetric(8, 3)),
            )
            .show(ctx, |ui| self.status_bar(ui));
        let area = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::pal().bg))
            .show(ctx, |_ui| {})
            .response
            .rect;

        self.doc_windows(ctx, area);
        if self.device.is_some() && self.scan_window_open {
            self.scan_window(ctx, area);
        }
        if self.palette_open {
            self.tool_palette(ctx, area);
        }
        if self.progress_open {
            self.progress_window(ctx, area);
        }
        self.dialogs(ctx, area);
    }
}
