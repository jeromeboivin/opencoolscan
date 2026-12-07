//! Application state and main window, laid out like Nikon Scan 4: a menu bar and toolbar,
//! a gray work area holding the scan window, the tool palette, the progress window and
//! image windows, and a status bar.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use eframe::egui::{self, ColorImage, Rect, TextureHandle, TextureOptions, Vec2};

use ocs_core::document::Document;
use ocs_core::output::{self, Format};
use ocs_core::process::{self, DustMode, ProcessSettings, RawScan, Stroke};
use ocs_core::protocol::{Capabilities, Model};
use ocs_core::scanner::{AreaMm, AutoExposure, Focus, ScanParams};
use ocs_core::sim::{FilmKind as SimFilm, SimConfig};
use ocs_core::workflow::DetectedFrame;
use ocs_core::{workflow, RawImage};

use crate::curves::{CurveCmd, EditorState};
use crate::docview::{self, EditState};
use crate::frame_state::FrameStates;
use crate::repreview::{self, Poll};
use crate::settings::{self, film_type, FrameSettings, GuiSettings};
use crate::theme::{self, Icon};
use crate::worker::{self, Cmd, Event, FrameJob, FramePreview, PreviewJob, SaveSpec, ScanJob};

/// Sampling for every picture texture. Pictures are nearly always shown much smaller than
/// their pixels (a 4000 px scan fitted into a window), and plain bilinear then skips most
/// of the source pixels and renders film grain as harsh aliased noise. Mipmaps with
/// trilinear filtering average all the pixels instead, like a proper area resample.
pub const IMAGE_TEXTURE: TextureOptions = TextureOptions {
    magnification: egui::TextureFilter::Linear,
    minification: egui::TextureFilter::Linear,
    wrap_mode: egui::TextureWrapMode::ClampToEdge,
    mipmap_mode: Some(egui::TextureFilter::Linear),
};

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

/// What the "before" side of an image window's before/after comparison shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CompareMode {
    /// The metered exposure alone (an HDR scan as a normal scan), dodge & burn kept.
    HdrOff,
    /// The image without its dodge & burn strokes.
    NoLocal,
    /// The metered exposure alone, without dodge & burn.
    Original,
}

impl CompareMode {
    pub fn label(self) -> &'static str {
        match self {
            CompareMode::HdrOff => "HDR off",
            CompareMode::NoLocal => "No dodge & burn",
            CompareMode::Original => "Single scan, no dodge & burn",
        }
    }
}

/// Before/after comparison of an image window: the "before" image is shown left of a
/// divider dragged across the picture.
pub struct Compare {
    pub on: bool,
    pub mode: CompareMode,
    /// Divider position, fraction of the displayed width.
    pub split: f32,
    pub tex: Option<TextureHandle>,
    pub gen: u64,
    pub tex_gen: u64,
    pub sent: Option<(CompareMode, ProcessSettings)>,
    /// The metered exposure alone, as a scan of its own (made when first needed).
    pub single: Option<Arc<RawScan>>,
}

impl Default for Compare {
    fn default() -> Self {
        Compare {
            on: false,
            mode: CompareMode::HdrOff,
            split: 0.5,
            tex: None,
            gen: 0,
            tex_gen: u64::MAX,
            sent: None,
            single: None,
        }
    }
}

/// An image window (a scanned or opened image).
pub struct Doc {
    pub id: u64,
    pub title: String,
    /// Latest processed image (full resolution once `full_gen == gen`).
    pub img: RawImage,
    pub tex: Option<TextureHandle>,
    pub path: Option<PathBuf>,
    pub open: bool,
    /// Physical pixels per image pixel (1.0 = 1:1); 0 = fit to the window.
    pub zoom: f32,
    pub maximized: bool,
    /// The unprocessed full-resolution scan (every exposure of an HDR scan), kept to
    /// re-process without rescanning.
    pub raw: Option<Arc<RawScan>>,
    /// The document's XMP sidecar (raw scans saved as DNG; see `App::documents`).
    pub sidecar: Option<PathBuf>,
    /// Version shown: `""` = main version, else a virtual copy's name.
    pub copy: String,
    /// When the sidecar should be written (edits not saved yet).
    pub save_due: Option<std::time::Instant>,
    /// Crop & straighten tool open: the picture is shown uncropped.
    pub crop_tool: bool,
    /// Settings of this image (None = no raw scan: not editable).
    pub edit: Option<docview::EditState>,
    /// Settings generation, the one rendered at full resolution, the one on screen.
    pub gen: u64,
    pub full_gen: u64,
    pub tex_gen: u64,
    /// Settings last sent to the renderer, and when the settings last changed.
    pub sent: Option<ProcessSettings>,
    pub changed_at: Option<std::time::Instant>,
    pub scroll: Vec2,
    /// Dodge & burn overlay and what it was drawn for (strokes, rotation, flip).
    pub mask_tex: Option<TextureHandle>,
    pub mask_for: Option<MaskKey>,
    pub cmp: Compare,
}

/// What a dodge & burn overlay was drawn for: strokes, rotation, flip, straightening,
/// crop.
pub type MaskKey = (Vec<Stroke>, u8, bool, f32, Option<[f32; 4]>);

/// Window the tool palette edits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Scan,
    Doc(u64),
}

/// Low-resolution overview of the whole strip holder (from frame detection), kept until
/// new film is inserted; the vignettes are cut from it.
pub struct Strip {
    pub overview: RawImage,
    pub tex: Option<TextureHandle>,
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
    /// Stems of the new scans whose files already exist (asked before scanning).
    pub clash: Option<Vec<String>>,
    /// An export whose raw document was found: (export, sidecar, version).
    pub open_link: Option<(PathBuf, PathBuf, String)>,
    /// Name asked for a new virtual copy or snapshot of a window.
    pub name_prompt: Option<(crate::documents::NameFor, u64, String)>,
    /// File Info of a window being edited (draft).
    pub file_info: Option<(u64, crate::documents::InfoDraft)>,
    /// Delete Scan asked for a window.
    pub delete_scan: Option<u64>,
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
    /// HDR brackets of the previews scanned with HDR Scanning on (the metered exposure is
    /// the one in `previews`).
    pub preview_hdr: BTreeMap<u32, RawScan>,
    /// Before/after comparison of the preview (HDR off | HDR on) and its divider position.
    pub preview_compare: bool,
    pub preview_split: f32,
    pub preview_before_tex: Option<TextureHandle>,
    /// Part of the frame each preview covers (zoomed previews cover the crop only).
    pub covers: BTreeMap<u32, Crop>,
    /// Cover of the preview being scanned.
    pub pending_cover: Crop,
    pub preview_tex: Option<TextureHandle>,
    /// Pre-curve processed preview (for eyedroppers and auto contrast) and the processed one.
    pub preview_img: Option<RawImage>,
    pub proc_dirty: bool,
    pub crops: BTreeMap<u32, Crop>,
    /// Crop marquee being dragged: grip, marquee and pointer at the start (display coords).
    pub crop_drag: Option<(crate::crop::Grip, Rect, egui::Pos2)>,
    /// The crop ratio setting changed: refit the marquee.
    pub crop_aspect_dirty: bool,
    pub thumbs: BTreeMap<u32, Thumb>,
    pub histogram: [Vec<u32>; 4],
    /// Pixel under the cursor in the preview (R, G, B 0..255).
    pub cursor_rgb: Option<[u8; 3]>,
    pub cursor_xy: Option<(u32, u32)>,

    // scan window
    pub scan_window_open: bool,
    pub scan_maximized: bool,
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
    /// Shadows/Highlights palette: "Show more options".
    pub sh_more: bool,
    pub analog_dirty: bool,
    /// Dodge & burn brush active on the edited image window, and a stroke in progress.
    pub brush_on: bool,
    pub painting: bool,

    pub docs: Vec<Doc>,
    pub next_doc: u64,
    pub dlg: Dialogs,
    pub prefs_draft: Option<crate::prefs::PrefsDraft>,

    /// Window edited by the tool palette; the scan window's settings while an image
    /// window is being edited.
    pub target: Target,
    pub scan_backup: Option<EditState>,
    render_tx: Sender<docview::Job>,
    render_rx: Receiver<docview::Done>,
    /// Documents of the open image windows, by sidecar (several windows can show
    /// versions of the same document).
    pub documents: BTreeMap<PathBuf, Document>,
    /// Crop marquee being dragged in an image window (grip, start rectangle, start
    /// point; display coordinates 0..1).
    pub doc_crop_drag: Option<(crate::crop::Grip, Rect, egui::Pos2)>,

    pub strip: Option<Strip>,
    /// Position adjustment of each frame (mm along the film), on top of `st.offset_mm`.
    pub frame_offsets: BTreeMap<u32, f64>,
    /// Each frame's own settings, and the exposure and focus measured at its preview.
    pub frame_states: FrameStates,
    /// The frame shown and its settings at the start of the pass of the UI: what the
    /// pass changes in them is synced to the selection (see [`App::auto_sync`]).
    sync_base: Option<(u32, FrameSettings)>,
    /// Frames to preview again because their exposure settings or position changed, and
    /// a scan waiting for them (with its answer to the file-clash question).
    pub repreview: repreview::Queue<(Vec<u32>, Option<crate::documents::ClashChoice>)>,
    /// Frames with a real preview (not just a vignette).
    pub real_previews: BTreeSet<u32>,
    /// Make the strip overview as soon as the scanner is idle (film just inserted).
    pub auto_overview: bool,
    /// Frame position editor open in the thumbnail drawer, frame being dragged there.
    pub strip_edit: bool,
    pub strip_drag: Option<(u32, f64, f32)>,

    saved_json: String,
    last_save_check: std::time::Instant,
    /// Last silent check of the film holder.
    last_poll: std::time::Instant,
    /// Scripted actions for headless testing (OCS_GUI_SCRIPT="preview,palette=curves,...").
    script: VecDeque<String>,
    /// Script paused until then (`wait=SECONDS`).
    script_wait: Option<std::time::Instant>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (tx_cmd, rx_cmd) = channel();
        let (tx_ev, rx_ev) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let ctx = cc.egui_ctx.clone();
        worker::spawn(rx_cmd, tx_ev, cancel.clone(), move || ctx.request_repaint());
        let (render_tx, rx_job) = channel();
        let (tx_done, render_rx) = channel();
        let ctx2 = cc.egui_ctx.clone();
        docview::spawn(rx_job, tx_done, move || ctx2.request_repaint());
        let mut st = settings::load();
        // each session starts from landscape and unadjusted settings, whatever the last
        // one left in the palette
        st.reset_frame_settings();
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
            preview_hdr: BTreeMap::new(),
            preview_compare: false,
            preview_split: 0.5,
            preview_before_tex: None,
            covers: BTreeMap::new(),
            pending_cover: Crop::FULL,
            preview_tex: None,
            preview_img: None,
            proc_dirty: true,
            crops: BTreeMap::new(),
            crop_drag: None,
            crop_aspect_dirty: false,
            thumbs: BTreeMap::new(),
            histogram: Default::default(),
            cursor_rgb: None,
            cursor_xy: None,
            scan_window_open: true,
            scan_maximized: false,
            drawer_open: true,
            drawer_thumbs: true,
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
            sh_more: false,
            analog_dirty: false,
            brush_on: false,
            painting: false,
            docs: vec![],
            next_doc: 1,
            dlg: Dialogs::default(),
            prefs_draft: None,
            target: Target::Scan,
            scan_backup: None,
            render_tx,
            render_rx,
            documents: BTreeMap::new(),
            doc_crop_drag: None,
            strip: None,
            frame_offsets: BTreeMap::new(),
            frame_states: FrameStates::default(),
            sync_base: None,
            repreview: repreview::Queue::default(),
            real_previews: BTreeSet::new(),
            auto_overview: false,
            strip_edit: false,
            strip_drag: None,
            saved_json,
            last_save_check: std::time::Instant::now(),
            last_poll: std::time::Instant::now(),
            script_wait: None,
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
        // OCS_SIM_PICTURES=a.tif,b.tif,…: real pictures on the simulated strip
        let pictures: Vec<_> = std::env::var("OCS_SIM_PICTURES")
            .unwrap_or_default()
            .split(',')
            .filter_map(|p| ocs_core::sim::SimPicture::load(std::path::Path::new(p)))
            .map(std::sync::Arc::new)
            .collect();
        self.use_sim.then(|| SimConfig {
            film: if pictures.is_empty() {
                self.sim_film
            } else {
                ocs_core::sim::FilmKind::BlackAndWhite
            },
            pictures,
            // e.g. OCS_SIM_EXPOSED=2 OCS_SIM_SHIFT=2000: a short strip whose pictures
            // straddle the holder slots, like a real roll
            exposed_frames: env_u32("OCS_SIM_EXPOSED", 6),
            picture_shift: env_u32("OCS_SIM_SHIFT", 0),
            // OCS_SIM_FRAMES=1: slide mount, 0: no holder
            frames: env_u32("OCS_SIM_FRAMES", 6),
            // OCS_SIM_MAX_EXPOSURE=150000: a scanner that cannot expose any longer
            max_exposure: std::env::var("OCS_SIM_MAX_EXPOSURE")
                .ok()
                .and_then(|v| v.parse().ok()),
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

    /// The Digital ICE mode chosen in the palette (kept while ICE is switched off).
    pub fn ice_mode(&self) -> DustMode {
        if self.st.proc.dust == DustMode::Off {
            DustMode::Normal
        } else {
            self.st.proc.dust
        }
    }

    /// Process settings with the palettes' on/off switches and the film menus applied.
    /// Settings of the scan window (previews, scans), whichever window is being edited.
    pub fn effective_proc(&self, natural: bool) -> ProcessSettings {
        docview::effective(&self.scan_edit(), natural)
    }

    /// What the tool palette currently edits.
    pub fn current_edit(&self) -> EditState {
        docview::edit_of(&self.st)
    }

    /// The scan window's edit state.
    pub fn scan_edit(&self) -> EditState {
        match (&self.target, &self.scan_backup) {
            (Target::Doc(_), Some(b)) => b.clone(),
            _ => self.current_edit(),
        }
    }

    /// Make `t` the window edited by the tool palette (Nikon Scan: the active window).
    pub fn activate(&mut self, t: Target) {
        if t == self.target {
            return;
        }
        if let Target::Doc(id) = t {
            if !self
                .docs
                .iter()
                .any(|d| d.id == id && d.open && d.edit.is_some())
            {
                return; // not editable (no raw scan)
            }
        }
        let cur = self.current_edit();
        match self.target {
            Target::Scan => self.scan_backup = Some(cur.clone()),
            Target::Doc(id) => {
                if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
                    d.edit = Some(cur.clone());
                }
            }
        }
        let next = match t {
            Target::Scan => self.scan_backup.take().unwrap_or(cur),
            Target::Doc(id) => self
                .docs
                .iter()
                .find(|d| d.id == id)
                .and_then(|d| d.edit.clone())
                .unwrap_or(cur),
        };
        docview::store_edit(&next, &mut self.st);
        self.target = t;
        self.proc_dirty = true;
    }

    /// Settings to persist: the scan window's, even while an image is being edited.
    pub fn settings_for_save(&self) -> GuiSettings {
        let mut st = self.st.clone();
        if let (Target::Doc(_), Some(b)) = (&self.target, &self.scan_backup) {
            docview::store_edit(b, &mut st);
        }
        st
    }

    /// Start of every scanner action: the scanner works for the scan window.
    fn scanner_action(&mut self) -> bool {
        if !self.ready() {
            return false;
        }
        self.activate(Target::Scan);
        true
    }

    /// Where each frame is scanned along the strip (start, end in mm), with the strip
    /// offset and each frame's own adjustment applied.
    pub fn strip_positions(&self) -> Vec<(f64, f64)> {
        let Some(caps) = self.caps() else {
            return vec![];
        };
        let off = |k: u32| self.st.offset_mm + self.frame_offsets.get(&k).copied().unwrap_or(0.0);
        match &self.layout {
            Some(l) if !l.is_empty() => l
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let len = (f.length_mm() + 2.0 * workflow::DETECTED_MARGIN_MM)
                        .min(caps.boundary_y as f64 * caps.unit_mm);
                    let start = (f.y0_mm + f.y1_mm) / 2.0 - len / 2.0 + off(i as u32 + 1);
                    (start, start + len)
                })
                .collect(),
            _ => {
                let pitch = caps.frame_offset as f64 * caps.unit_mm;
                let len = caps.boundary_y as f64 * caps.unit_mm;
                (0..caps.frames)
                    .map(|k| {
                        let start = k as f64 * pitch + off(k + 1);
                        (start, start + len)
                    })
                    .collect()
            }
        }
    }

    /// Re-cut the vignettes from the strip overview (instant: no scanning).
    pub fn rebuild_strip_thumbs(&mut self) {
        let Some(strip) = &self.strip else { return };
        let ov = &strip.overview;
        let k = ov.res_y.max(1) as f64 / 25.4;
        let mut thumbs = BTreeMap::new();
        for (i, (y0, y1)) in self.strip_positions().into_iter().enumerate() {
            let r0 = ((y0 * k).round().max(0.0) as u32).min(ov.height.saturating_sub(1));
            let r1 = ((y1 * k).round().max(0.0) as u32).clamp(r0 + 1, ov.height);
            thumbs.insert(
                i as u32 + 1,
                Thumb {
                    raw: ov.crop(0, r0, ov.width, r1 - r0),
                    tex: None,
                    dirty: true,
                },
            );
        }
        self.thumbs = thumbs;
        // previewed frames keep their preview as vignette
        let previewed: Vec<u32> = self.previews.keys().copied().collect();
        for f in previewed {
            self.preview_vignette(f);
        }
        self.proc_dirty = true;
    }

    /// The vignette of `frame` becomes its preview of the whole frame (not a zoomed
    /// one), brought down to the resolution of the strip overview.
    fn preview_vignette(&mut self, frame: u32) {
        if self.covers.get(&frame).is_some_and(|c| *c != Crop::FULL) {
            return;
        }
        let Some(raw) = self.previews.get(&frame) else {
            return;
        };
        let f = self
            .strip
            .as_ref()
            .map_or(1, |s| raw.res_x / s.overview.res_x.max(1))
            .max(1);
        self.thumbs.insert(
            frame,
            Thumb {
                raw: raw.downsample(f),
                tex: None,
                dirty: true,
            },
        );
    }

    /// Move frame `frame` by `delta_mm` along the film: frame 1 moves the whole strip (as
    /// Nikon Scan's first-frame offset), the others move alone. The frames moved lose
    /// their previews, and the exposure and focus measured there: those that had one are
    /// previewed again (re-preview queue).
    pub fn nudge_frame(&mut self, frame: u32, delta_mm: f64) {
        if delta_mm == 0.0 {
            return;
        }
        // a frame alone cannot go past the end of the film: the scanner would only read
        // one stalled line there (frame 1 moves the whole strip, which stays free)
        let delta_mm = match self.reach_room(frame) {
            Some(room) if frame > 1 && delta_mm > 0.0 && delta_mm > room => {
                let line = format!(
                    "Frame {frame} is at the end of the film: it cannot move further that way."
                );
                log::info!("{line}");
                self.log.push(line);
                room.max(0.0)
            }
            _ => delta_mm,
        };
        if delta_mm == 0.0 {
            return;
        }
        // the frames moved that had a preview are previewed again where they are now
        let moved: Vec<u32> = if frame <= 1 {
            let others: Vec<u32> = self.real_previews.iter().copied().collect();
            repreview::affected(self.frame, &others, |f| self.real_previews.contains(&f))
        } else {
            repreview::affected(frame, &[], |f| self.real_previews.contains(&f))
        };
        if frame <= 1 {
            self.st.offset_mm = (self.st.offset_mm + delta_mm).clamp(-10.0, 10.0);
            self.previews.clear();
            self.real_previews.clear();
            self.covers.clear();
        } else {
            let o = self.frame_offsets.entry(frame).or_insert(0.0);
            *o = (*o + delta_mm).clamp(-10.0, 10.0);
            self.previews.remove(&frame);
            self.real_previews.remove(&frame);
            self.covers.remove(&frame);
        }
        self.queue_re_preview(&moved);
        self.rebuild_strip_thumbs();
    }

    /// The settings each of `frames` is previewed or scanned with: its own, else the
    /// palette's.
    pub fn frame_settings_of(&self, frames: &[u32]) -> Vec<(u32, FrameSettings)> {
        frames
            .iter()
            .map(|&f| (f, self.frame_states.settings_for(f, self.frame, &self.st)))
            .collect()
    }

    /// Show frame `f` in the preview area: the frame shown keeps the palette's settings
    /// and the palette shows `f`'s own (if it has any).
    pub fn show_frame(&mut self, f: u32) {
        if f != self.frame {
            self.activate(Target::Scan);
            self.frame_states.show(self.frame, f, &mut self.st);
            self.frame = f;
        }
        self.proc_dirty = true;
    }

    /// Whether palette edits go to the other selected frames too (auto-sync): several
    /// frames selected, the one shown among them.
    fn syncs_selection(&self) -> bool {
        self.selected.len() > 1 && self.selected.contains(&self.frame)
    }

    /// The frame shown and its settings now, as the base of an auto-sync: what changes
    /// from here on is synced to the selection, and makes previews stale or not.
    fn sync_base_now(&self) -> Option<(u32, FrameSettings)> {
        (self.target == Target::Scan).then(|| (self.frame, FrameSettings::of(&self.st)))
    }

    /// Settings > Load, Import, Reset: `s` replaces the scan window's settings for the
    /// frame shown alone. They are not synced to the selection (the auto-sync of this
    /// pass starts from them); the frame shown is previewed again if it has a preview
    /// and its film type, auto exposure mode, exposure or analog gain changed.
    pub fn load_settings(&mut self, s: &GuiSettings) {
        let before = FrameSettings::of(&self.st);
        self.st.apply_scan_settings(s);
        self.proc_dirty = true;
        if self.target != Target::Scan {
            return;
        }
        let again = repreview::loaded(self.frame, &before, &FrameSettings::of(&self.st), |f| {
            self.real_previews.contains(&f)
        });
        self.queue_re_preview(&again);
        if self.sync_base.is_some() {
            self.sync_base = self.sync_base_now();
        }
    }

    /// Auto-sync, after that pass: the controls the palette changed for the frame shown
    /// (still shown, still edited) are written to the other selected frames. Not when
    /// another frame was shown or an image window took the palette meanwhile. A change
    /// of film type, exposure or analog gain queues new previews of the frames it reached
    /// (the shown one among them).
    fn auto_sync(&mut self, base: Option<(u32, FrameSettings)>, ctx: &egui::Context) {
        let Some((frame, before)) = base else { return };
        if frame != self.frame || self.target != Target::Scan {
            return;
        }
        let after = FrameSettings::of(&self.st);
        if after == before {
            return;
        }
        let (controls, reached) = if self.syncs_selection() {
            let frames: Vec<u32> = self.selected.iter().copied().collect();
            let synced = self.frame_states.sync(&frames, frame, &before, &after);
            if !synced.frames.is_empty() {
                log::info!(
                    "auto-sync {:?} to frames {:?}",
                    synced.controls,
                    synced.frames
                );
            }
            self.vignettes_changed(&synced.frames, ctx);
            if synced.controls.iter().any(|c| {
                matches!(
                    c,
                    crate::sync::Control::CropAspect
                        | crate::sync::Control::CropAspectCustom
                        | crate::sync::Control::CropPortrait
                )
            }) {
                self.refit_marquees(&synced.frames);
            }
            (synced.controls, synced.frames)
        } else {
            (crate::sync::changed(&before, &after), vec![])
        };
        if repreview::invalidates(&controls) {
            let frames = repreview::affected(frame, &reached, |f| self.real_previews.contains(&f));
            self.queue_re_preview(&frames);
        }
    }

    /// The crop ratio of `frames` (not the one shown) changed: their marquees take it,
    /// each around its centre in the frame as it is shown. Frames without a marquee
    /// stay without.
    fn refit_marquees(&mut self, frames: &[u32]) {
        for &f in frames.iter().filter(|&&f| f != self.frame) {
            let Some(&c) = self.crops.get(&f) else {
                continue;
            };
            let fs = self.frame_states.settings_for(f, self.frame, &self.st);
            let (fw, fh) = self.frame_mm(f);
            let (q, flip) = (fs.edit.proc.rotate, fs.edit.proc.flip);
            let mm = (fw as f32, fh as f32);
            if let Some(c) = crate::crop::refit(Some(c), Crop::FULL, mm, q, flip, &fs.crop) {
                self.crops.insert(f, c);
            }
        }
    }

    /// The previews of `frames` (shown frame first) and the exposure and focus measured
    /// there are stale: they are unlocked at once (a scan never uses them) and queued for
    /// new previews, which start once the settings stay put.
    fn queue_re_preview(&mut self, frames: &[u32]) {
        for &f in frames {
            self.frame_states.unlock(f);
        }
        if self.repreview.change(frames, std::time::Instant::now()) {
            let line = "Settings changed again: the previews start over.";
            log::info!("{line}");
            self.log.push(line.into());
            self.cancel_task();
        }
    }

    /// Run the re-preview queue: start its previews when the settings stayed put and the
    /// scanner is free, and the scan that waited for them when they are done.
    fn pump_repreview(&mut self, ctx: &egui::Context) {
        if !self.repreview.active() && self.repreview.waiting_scan().is_none() {
            return;
        }
        let idle = self.ready();
        match self
            .repreview
            .poll(std::time::Instant::now(), idle, self.frame)
        {
            Poll::Wait => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            Poll::Start(frames) => {
                let list = frames
                    .iter()
                    .map(|f| f.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                let line = format!(
                    "Frame(s) {list}: exposure settings or position changed, previewing again."
                );
                log::info!("{line}");
                self.log.push(line);
                if frames.contains(&self.frame) {
                    self.view = None;
                }
                self.pending_cover = Crop::FULL;
                let job = self.preview_job(&frames);
                self.send("Re-preview", Cmd::Preview(job));
                self.queue = frames
                    .iter()
                    .map(|f| format!("Item {f} Preview (again)"))
                    .collect();
                if let Some((frames, _)) = self.repreview.waiting_scan() {
                    self.queue.push(waiting_scan_line(frames));
                }
            }
            Poll::Scan((frames, choice)) => self.scan_of(frames, choice),
        }
    }

    /// Whether `frame` is scanned in HDR (a bracket of three exposures).
    pub fn frame_hdr(&self, frame: u32) -> bool {
        self.frame_states.hdr(frame, self.frame, &self.st) > 0.0
    }

    /// Whether "Copy settings to selected frames" has frames to copy to.
    pub fn can_copy_settings(&self) -> bool {
        self.selected.iter().any(|&f| f != self.frame)
    }

    /// "Copy settings to selected frames": the other selected frames take every setting
    /// of the frame shown but its HDR (the marquee stays each frame's own). Those whose
    /// film type, exposure or analog gain changed lose their locked exposure and focus,
    /// and are previewed again if they had a preview, as with an auto-sync.
    pub fn copy_settings_to_selected(&mut self, ctx: &egui::Context) {
        self.activate(Target::Scan);
        let frames: Vec<u32> = self.selected.iter().copied().collect();
        let copied = self
            .frame_states
            .copy_settings(&frames, self.frame, &self.st);
        let written: Vec<u32> = copied.iter().map(|&(f, _)| f).collect();
        log::info!(
            "settings of frame {} copied to frames {written:?}",
            self.frame
        );
        self.vignettes_changed(&written, ctx);
        let stale = repreview::stale(&copied);
        for &f in &stale {
            self.frame_states.unlock(f);
        }
        let again: Vec<u32> = stale
            .into_iter()
            .filter(|f| self.real_previews.contains(f))
            .collect();
        self.queue_re_preview(&again);
    }

    /// `frames` have new settings: their vignettes are rendered again.
    fn vignettes_changed(&mut self, frames: &[u32], ctx: &egui::Context) {
        for f in frames {
            if let Some(t) = self.thumbs.get_mut(f) {
                t.dirty = true;
            }
        }
        if !frames.is_empty() {
            ctx.request_repaint();
        }
    }

    /// The film changed, or where its frames are: each frame's settings and locked
    /// exposure and focus, the re-preview queue (with a scan waiting for it), the
    /// previews and the vignettes go.
    pub fn film_changed(&mut self) {
        self.frame_states.forget_film();
        self.repreview.forget();
        self.previews.clear();
        self.real_previews.clear();
        self.covers.clear();
        self.thumbs.clear();
    }

    /// `frames` are about to be previewed by hand (Preview, Autoexposure): those
    /// previewed for the first time take a copy of the palette, and they leave the
    /// re-preview queue (they measure the settings as they are).
    pub fn previewing(&mut self, frames: &[u32]) {
        self.frame_states.previewing(frames, self.frame, &self.st);
        self.repreview.previewing(frames);
    }

    /// Forget everything about the film in the holder (new film, holder changed).
    pub fn forget_film(&mut self) {
        self.layout = None;
        self.strip = None;
        self.frame_offsets.clear();
        self.film_changed();
        self.crops.clear();
        self.selected.clear();
        self.frame = 1;
        self.view = None;
        self.preview_tex = None;
        self.preview_img = None;
        self.proc_dirty = true;
    }

    /// Settings for the on-screen preview (no IR kept; ICE only if the preferences say so).
    pub fn preview_settings(&self, natural: bool) -> ProcessSettings {
        self.frame_preview_settings(self.frame, natural)
    }

    /// Settings for the on-screen preview of `frame`: its own, or the palette's. The
    /// final scan is at the frame's scan resolution (Crop palette).
    pub fn frame_preview_settings(&self, frame: u32, natural: bool) -> ProcessSettings {
        let (mut s, crop) = match self.frame_states.own_settings(frame, self.frame) {
            Some(fs) => (docview::effective(&fs.edit, natural), &fs.crop),
            None => {
                let mut s = self.effective_proc(natural);
                if let Some((rotate, flip)) = self.frame_states.own_orientation(frame, self.frame) {
                    s.rotate = rotate;
                    s.flip = flip;
                }
                (s, &self.st.crop)
            }
        };
        s.final_res = Some(self.dpi_for(crop));
        s.keep_ir = false;
        if !self.st.prefs.preview.digital_ice {
            s.dust = DustMode::Off;
        }
        s
    }

    /// Scanner resolution from the Crop palette (output resolution × scale), snapped to
    /// what the scanner supports.
    pub fn scan_dpi(&self) -> u32 {
        self.dpi_for(&self.st.crop)
    }

    /// Scanner resolution for the values of a Crop palette.
    fn dpi_for(&self, crop: &settings::CropSettings) -> u32 {
        let want = (crop.resolution * crop.scale / 100.0).max(1.0) as u32;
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
        let hmm = self.slot_window_mm(frame, caps);
        Some(AreaMm {
            x0: c.u0 as f64 * wmm,
            y0: c.v0 as f64 * hmm,
            x1: c.u1 as f64 * wmm,
            y1: c.v1 as f64 * hmm,
        })
    }

    /// Size in mm (scanner orientation) of the frame shown in the preview: the detected
    /// picture with its margin, or the holder's whole frame window.
    pub fn frame_mm(&self, frame: u32) -> (f64, f64) {
        if let Some(a) = self.scan_params(frame, Context::Preview).area {
            return ((a.x1 - a.x0).abs().max(0.1), (a.y1 - a.y0).abs().max(0.1));
        }
        let caps = self.caps();
        (
            caps.map(|c| c.boundary_x as f64 * c.unit_mm)
                .unwrap_or(25.1),
            caps.map(|c| c.boundary_y as f64 * c.unit_mm)
                .unwrap_or(37.9),
        )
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

    fn wants_ir(&self, ice_on: bool, ctx: Context) -> bool {
        let ice = ice_on && (ctx != Context::Preview || self.st.prefs.preview.digital_ice);
        // final scans keep the infrared channel in their raw DNGs (dust removal stays
        // possible later)
        ice || ctx != Context::Preview
    }

    /// How `frame` is scanned with the settings shown in the scan window.
    pub fn scan_params(&self, frame: u32, ctx: Context) -> ScanParams {
        self.frame_scan_params(frame, &FrameSettings::of(&self.st), ctx)
    }

    /// How `frame` is scanned with the frame settings `fs`.
    pub fn frame_scan_params(&self, frame: u32, fs: &FrameSettings, ctx: Context) -> ScanParams {
        let prefs = &self.st.prefs;
        let before = match ctx {
            Context::Preview => prefs.preview.before,
            Context::Single => prefs.single.before,
            Context::Batch => prefs.batch.before,
        };
        let ae_on = if fs.edit.film_kind.is_negative() {
            before.ae_negative
        } else {
            before.ae_positive
        };
        let mut exposure = fs.exposure;
        let ev = fs.analog_ev;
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
            dpi: self.dpi_for(&fs.crop),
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
            infrared: self.wants_ir(fs.edit.enables.ice, ctx),
            hw_negative: false,
            hw_samples: if multi { self.st.hw_samples } else { 1 },
            exposure,
            auto_exposure: if ae_on { fs.ae } else { AutoExposure::Off },
            focus,
            lines_per_read: 16,
            offset_mm: self.st.offset_mm + self.frame_offsets.get(&frame).copied().unwrap_or(0.0),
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
                q.offset_mm +=
                    self.st.offset_mm + self.frame_offsets.get(&frame).copied().unwrap_or(0.0);
                // the preview shows what the film can reach: a crop is a part of that
                workflow::clamp_to_reach(&mut q, caps);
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
        if let Some(caps) = self.caps() {
            workflow::clamp_to_reach(&mut p, caps);
        }
        p
    }

    /// Length in mm of the window of `frame` in its holder slot, shortened where the film
    /// ends (the last frames, moved towards the strip end).
    fn slot_window_mm(&self, frame: u32, caps: &Capabilities) -> f64 {
        let mut p = ScanParams {
            frame,
            offset_mm: self.st.offset_mm + self.frame_offsets.get(&frame).copied().unwrap_or(0.0),
            ..Default::default()
        };
        workflow::clamp_to_reach(&mut p, caps);
        p.area
            .map_or(caps.boundary_y as f64 * caps.unit_mm, |a| a.y1 - a.y0)
    }

    /// How far (mm) `frame`'s picture can still move towards the strip end before the
    /// film ends; negative when it is already beyond.
    pub fn reach_room(&self, frame: u32) -> Option<f64> {
        let caps = self.caps()?;
        if caps.frames <= 1 {
            return None;
        }
        let off = self.st.offset_mm + self.frame_offsets.get(&frame).copied().unwrap_or(0.0);
        let picture_end = match &self.layout {
            Some(l) if !l.is_empty() => l.get(frame as usize - 1)?.y1_mm + off,
            _ => {
                (frame - 1) as f64 * caps.frame_offset as f64 * caps.unit_mm
                    + off
                    + caps.boundary_y as f64 * caps.unit_mm
            }
        };
        Some(workflow::film_end_mm(caps) - picture_end)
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

    /// Frames the inserted holder can take (0 = no holder detected).
    pub fn holder_frames(&self) -> u32 {
        self.caps().map(|c| c.frames).unwrap_or(0)
    }

    /// While idle, re-read the holder every few seconds so that inserting, removing or
    /// swapping it updates the window (Nikon Scan does the same).
    fn poll_holder(&mut self, ctx: &egui::Context) {
        let period = std::time::Duration::from_secs(3);
        if self.device.is_none() || self.busy || !self.scan_window_open {
            return;
        }
        if self.last_poll.elapsed() >= period {
            self.last_poll = std::time::Instant::now();
            let _ = self.tx.send(Cmd::Poll);
        }
        ctx.request_repaint_after(period);
    }

    fn holder_changed(&mut self, caps: Capabilities) {
        let Some(d) = self.device.as_mut() else {
            return;
        };
        let changed = d.caps.frames != caps.frames;
        let frames = caps.frames;
        d.caps = caps;
        if changed {
            self.log.push(match frames {
                0 => "Film holder removed.".to_string(),
                1 => "Film holder: one frame (slide mount).".to_string(),
                n => format!("Film holder: {n} frames (strip holder)."),
            });
            // new film: the vignettes, previews and positions of the old one are gone
            self.forget_film();
            self.st.reset_frame_settings();
            self.st.offset_mm = 0.0;
            self.drawer_open = true;
            self.auto_overview = frames > 1 && self.st.prefs.auto.thumbs_on_insert;
        }
    }

    /// The film was just inserted: make the strip overview (Preferences > Automatic
    /// Actions > Thumbnail when film is inserted), as soon as the scanner is idle.
    fn run_auto_overview(&mut self) {
        if self.auto_overview && self.ready() && self.strip_adapter() {
            self.auto_overview = false;
            self.do_detect();
        }
    }

    // ------------------------------------------------------------------ actions

    /// The Preview button: previews the selected frames (or the current one) in turn;
    /// the preview area stays on the frame shown.
    pub fn do_preview(&mut self) {
        if !self.scanner_action() {
            return;
        }
        let frames = self.scan_frames();
        self.previewing(&frames);
        let job = self.preview_job(&frames);
        self.progress_open = true;
        self.pending_cover = Crop::FULL;
        if frames.contains(&self.frame) {
            self.view = None;
        }
        if frames.len() > 1 {
            self.send("Batch preview", Cmd::Preview(job));
            self.queue = frames.iter().map(|f| format!("Item {f} Preview")).collect();
        } else {
            self.send("Acquiring preview", Cmd::Preview(job));
        }
    }

    /// Previews of `frames`, each with its own settings.
    fn preview_job(&self, frames: &[u32]) -> PreviewJob {
        PreviewJob {
            frames: self
                .frame_settings_of(frames)
                .iter()
                .map(|(f, fs)| FramePreview {
                    frame: *f,
                    params: self.frame_scan_params(*f, fs, Context::Preview),
                    hdr_ev: fs.hdr_ev,
                })
                .collect(),
        }
    }

    pub fn do_autofocus(&mut self) {
        if !self.scanner_action() {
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
        if !self.scanner_action() {
            return;
        }
        self.previewing(&[self.frame]);
        let mut params = self.scan_params(self.frame, Context::Preview);
        params.auto_exposure = if self.st.ae == AutoExposure::Off {
            AutoExposure::Smart
        } else {
            self.st.ae
        };
        self.progress_open = true;
        self.pending_cover = Crop::FULL;
        self.view = None;
        let job = PreviewJob {
            frames: vec![FramePreview {
                frame: self.frame,
                params,
                hdr_ev: self.st.hdr_ev,
            }],
        };
        self.send("Auto exposure", Cmd::Preview(job));
    }

    pub fn do_eject(&mut self) {
        if !self.scanner_action() {
            return;
        }
        self.film_changed();
        self.preview_tex = None;
        self.preview_img = None;
        self.layout = None;
        self.send("Ejecting film", Cmd::Eject);
    }

    pub fn do_thumbnails(&mut self) {
        if !self.scanner_action() {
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
        if !self.scanner_action() {
            return;
        }
        let params = self.scan_params(1, Context::Preview);
        let negative = self.film().is_negative();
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
        // while frames are previewed again, the scan waits for them
        if self.repreview.running() {
            self.activate(Target::Scan);
        } else if !self.scanner_action() {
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
        self.start_scan_with(None);
    }

    /// Start the scan; `choice` answers the question asked when a file of the new
    /// scans already exists (asked once, before scanning).
    pub fn start_scan_with(&mut self, choice: Option<crate::documents::ClashChoice>) {
        self.scan_of(self.scan_frames(), choice);
    }

    /// Scan `frames` (see [`App::start_scan_with`]).
    fn scan_of(&mut self, frames: Vec<u32>, choice: Option<crate::documents::ClashChoice>) {
        use crate::documents::ClashChoice;
        // frames waiting for a new preview: the scan starts after them, so that every
        // frame is scanned with the exposure and focus measured with its settings
        let line = waiting_scan_line(&frames);
        let (frames, choice) = match self.repreview.wait_scan((frames, choice)) {
            Ok(()) => {
                let msg = "Scan queued: it starts when the frames being previewed again are done.";
                log::info!("{msg}");
                self.log.push(msg.into());
                self.queue.push(line);
                self.progress_open = true;
                return;
            }
            Err(waiting) => waiting,
        };
        if !self.scanner_action() {
            return;
        }
        let batch = frames.len() > 1;
        let ctx = if batch {
            Context::Batch
        } else {
            Context::Single
        };
        // each frame with its own settings; frames never previewed with the palette's
        let per_frame = self.frame_settings_of(&frames);
        // every scan is saved: export, raw DNGs and sidecar
        let ext = ext_of(self.st.format);
        let out = self.st.out_dir.clone();
        let raw_dir = ocs_core::library::raw_dir(&out, &self.st.prefs.raw_folder);
        let evs_of = |fs: &FrameSettings| ocs_core::library::bracket_evs(Some(fs.hdr_ev));
        let mut stems: Vec<String> = (0..frames.len() as u32)
            .map(|k| {
                let name = self.st.naming.name(self.st.naming.next_index + k, ext);
                std::path::Path::new(&name)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or(name)
            })
            .collect();
        let clashing: Vec<String> = stems
            .iter()
            .zip(&per_frame)
            .filter(|(s, (_, fs))| ocs_core::library::clashes(&out, &raw_dir, s, &evs_of(fs), ext))
            .map(|(s, _)| s.clone())
            .collect();
        if !clashing.is_empty() && choice.is_none() {
            self.dlg.clash = Some(clashing);
            return;
        }
        if choice == Some(ClashChoice::KeepBoth) {
            // names free of the files of any exposure a frame of the batch may write
            let mut evs: Vec<f32> = per_frame.iter().flat_map(|(_, fs)| evs_of(fs)).collect();
            evs.sort_by(f32::total_cmp);
            evs.dedup();
            stems = ocs_core::library::free_stems(&out, &raw_dir, &stems, &evs, ext);
        }
        let jobs: Vec<FrameJob> = per_frame
            .iter()
            .enumerate()
            .map(|(i, (f, fs))| {
                let mut params = self.frame_scan_params(*f, fs, ctx);
                // refocus each frame not previewed only if the preferences ask for it
                if i > 0 && !self.st.prefs.batch.before.autofocus {
                    params.focus = Focus::Keep;
                }
                FrameJob {
                    frame: *f,
                    params,
                    hdr_ev: fs.hdr_ev,
                    // brush strokes, crop and straightening belong to an image, not to
                    // new scans
                    develop: fs.edit.for_new_scan(),
                    // a frame previewed is scanned with the exposure and focus of its
                    // preview; the others are metered and focused now
                    locked: self.frame_states.locked(*f),
                }
            })
            .collect();
        let save = SaveSpec {
            paths: stems
                .iter()
                .map(|s| out.join(format!("{s}.{ext}")))
                .collect(),
            raw_dir,
            format: self.st.format,
            jpeg_quality: self.st.prefs.jpeg_quality,
            replace: choice == Some(ClashChoice::Replace),
        };
        self.st.naming.next_index += frames.len() as u32;
        let meta = ocs_core::document::Descriptive {
            film_stock: self.st.film_stock.clone(),
            roll: self.st.roll.clone(),
            ..Default::default()
        };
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
                meta,
                save,
                stop_on_errors: !batch || self.st.prefs.batch.stop_on_errors,
            })),
        );
        self.queue = frames.iter().map(|f| format!("Item {f} Scan")).collect();
    }

    pub fn reconnect(&mut self) {
        self.film_changed();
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
            maximized: false,
            raw: None,
            sidecar: None,
            copy: String::new(),
            save_due: None,
            crop_tool: false,
            edit: None,
            gen: 0,
            full_gen: 0,
            tex_gen: u64::MAX,
            sent: None,
            changed_at: None,
            scroll: Vec2::ZERO,
            mask_tex: None,
            mask_for: None,
            cmp: Compare::default(),
        });
    }

    /// The processed image of a window, at full resolution with its current settings
    /// (rendered now if the background rendering is not finished).
    pub fn doc_output(&mut self, id: u64) -> Option<RawImage> {
        if self.target == Target::Doc(id) {
            let cur = self.current_edit();
            if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
                d.edit = Some(cur);
            }
        }
        let d = self.docs.iter().find(|d| d.id == id)?;
        match (&d.raw, &d.edit) {
            (Some(raw), Some(e)) => {
                let s = docview::effective(e, false);
                if d.full_gen == d.gen && d.sent.as_ref() == Some(&s) && d.img.width > 0 {
                    Some(d.img.clone())
                } else {
                    Some(process::process_scan(raw, &s).0)
                }
            }
            _ => Some(d.img.clone()),
        }
    }

    pub fn active_doc(&mut self) -> Option<&mut Doc> {
        if let Target::Doc(id) = self.target {
            if let Some(i) = self.docs.iter().position(|d| d.id == id && d.open) {
                return self.docs.get_mut(i);
            }
        }
        self.docs.iter_mut().rev().find(|d| d.open)
    }

    pub fn save_doc_as(&mut self) {
        let fmt = self.st.prefs.default_format;
        let dir = self.st.out_dir.clone();
        let Some(doc) = self.active_doc() else { return };
        let (id, name) = (doc.id, doc.title.clone());
        if let Some(p) = rfd::FileDialog::new()
            .set_directory(&dir)
            .set_file_name(&name)
            .add_filter("TIFF", &["tif", "tiff"])
            .add_filter("PNG", &["png"])
            .add_filter("JPEG", &["jpg", "jpeg"])
            .save_file()
        {
            let f = Format::from_path(&p, matches!(fmt, Format::Tiff16 | Format::Png16));
            self.save_doc(id, p, f);
        }
    }

    /// File > Save: write the image again where it was saved (with its new settings).
    pub fn save_doc(&mut self, id: u64, p: PathBuf, f: Format) {
        let q = self.st.prefs.jpeg_quality;
        let Some(img) = self.doc_output(id) else {
            return;
        };
        match output::save(&img, &p, f, q) {
            Ok(()) => {
                if let Some(doc) = self.docs.iter_mut().find(|d| d.id == id) {
                    doc.title = p
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    doc.path = Some(p.clone());
                }
                self.status = format!("Saved {}", p.display());
            }
            Err(e) => self.dlg.message = Some(format!("Error writing the image: {e}")),
        }
    }

    /// A picture's orientation is its own: the other frames keep theirs.
    fn pin_orientation(&mut self) {
        if self.target == Target::Scan {
            self.frame_states.pin_orientation(&self.st);
        }
    }

    pub fn rotate(&mut self, cw: bool) {
        self.pin_orientation();
        self.st.proc.rotate = (self.st.proc.rotate + if cw { 1 } else { 3 }) % 4;
        self.proc_dirty = true;
    }

    pub fn flip(&mut self, horizontal: bool) {
        self.pin_orientation();
        // vertical flip = horizontal flip + half turn
        self.st.proc.flip = !self.st.proc.flip;
        if !horizontal {
            self.st.proc.rotate = (self.st.proc.rotate + 2) % 4;
        }
        self.proc_dirty = true;
    }

    pub fn reset_to_defaults(&mut self) {
        let d = GuiSettings::default();
        self.load_settings(&GuiSettings {
            out_dir: self.st.out_dir.clone(),
            naming: self.st.naming.clone(),
            ..d
        });
        self.crops.clear();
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
                    self.forget_film();
                    self.st.reset_frame_settings();
                    let multi = self.device.as_ref().is_some_and(|d| d.caps.frames > 1);
                    self.auto_overview = multi && self.st.prefs.auto.thumbs_on_insert;
                }
                Event::Status(s) => self.status = s,
                Event::Progress(p) => self.progress = p,
                Event::Preview {
                    frame,
                    raw,
                    bracket,
                    measured,
                } => {
                    // the frame's scan reuses the exposure and focus of its preview of
                    // the whole frame (unless a change made them stale meanwhile: it is
                    // previewed again); a zoomed preview leaves them as they are
                    if let Some(measured) = measured {
                        if self.repreview.previewed(frame) {
                            self.frame_states.lock(frame, measured);
                        }
                    }
                    match bracket {
                        Some(b) => {
                            self.preview_hdr.insert(frame, *b);
                        }
                        None => {
                            self.preview_hdr.remove(&frame);
                        }
                    }
                    let cover = std::mem::replace(&mut self.pending_cover, Crop::FULL);
                    self.previews.insert(frame, raw);
                    self.real_previews.insert(frame);
                    self.covers.insert(frame, cover);
                    // the vignette turns into the preview of the whole frame
                    self.preview_vignette(frame);
                    // the preview area stays on the frame shown
                    if frame == self.frame {
                        self.proc_dirty = true;
                    }
                }
                Event::Strip { frames, overview } => {
                    self.log
                        .push(format!("{} picture(s) detected on the strip", frames.len()));
                    let sel = self.frame;
                    self.forget_film();
                    // detection placed the frames: start without any manual adjustment
                    self.st.offset_mm = 0.0;
                    self.layout = (!frames.is_empty()).then_some(frames);
                    self.strip = Some(Strip {
                        overview: *overview,
                        tex: None,
                    });
                    self.rebuild_strip_thumbs();
                    self.frame = sel.clamp(1, self.n_frames());
                    self.selected.insert(self.frame);
                    self.drawer_open = true;
                    self.drawer_thumbs = true;
                }
                Event::Thumb { frame, raw } => {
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
                    raw,
                    sidecar,
                    doc,
                    develop,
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
                    // Like Nikon Scan: the scanned image opens in its own window; it keeps its
                    // raw scan and settings, to be re-processed from the tool palette.
                    let edit = *develop;
                    let settings = docview::effective(&edit, false);
                    // a window still showing a scan this one replaced: it no longer
                    // belongs to that document (its raw went to the Trash)
                    if let Some(p) = &sidecar {
                        for d in self.docs.iter_mut() {
                            if d.sidecar.as_ref() == Some(p) {
                                d.sidecar = None;
                                d.title.push_str("  (replaced)");
                            }
                        }
                    }
                    self.add_doc(title, *image, path);
                    if let Some(d) = self.docs.last_mut() {
                        d.raw = Some(Arc::new(*raw));
                        if let (Some(p), Some(doc)) = (&sidecar, doc) {
                            self.documents.insert(p.clone(), *doc);
                        }
                        d.sidecar = sidecar;
                        d.edit = Some(edit);
                        d.sent = Some(settings);
                    }
                    if let Some(d) = self.docs.last() {
                        if let (Some(p), Some(e)) = (d.sidecar.clone(), d.edit.clone()) {
                            let t = self.doc_title(&p, "", &e);
                            self.docs.last_mut().unwrap().title = t;
                        }
                    }
                    if close {
                        self.scan_window_open = false;
                    }
                }
                Event::Log(l) => self.log.push(l),
                Event::Holder(caps) => self.holder_changed(caps),
                Event::Focus(f) => self.focus_pos = f,
                Event::Error(e) => {
                    self.log.push(format!("{} failed: {e}", self.task));
                    self.status = format!("Error: {e}");
                    self.dlg.message = Some(e);
                }
                Event::Idle => {
                    if self.repreview.running() {
                        self.repreview.idle();
                    }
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
        if let Some(s) = &mut self.strip {
            s.tex = None;
        }
        // until the frame is previewed, its vignette stands in for the preview
        let Some(raw) = self
            .previews
            .get(&self.frame)
            .or_else(|| self.thumbs.get(&self.frame).map(|t| &t.raw))
        else {
            self.preview_tex = None;
            self.preview_img = None;
            return;
        };
        let natural = self.tab == PreviewTab::Natural;
        let mut s = self.preview_settings(natural);
        // an HDR preview (HDR Scanning on, and the bracket of this very preview)
        let bracket = self
            .preview_hdr
            .get(&self.frame)
            .filter(|b| self.st.hdr_ev > 0.0 && b.base() == raw);
        // the preview shows the whole frame unrotated in scanner orientation, then rotated
        let (img, _) = match bracket {
            Some(b) => process::process_scan(b, &s),
            None => process::process(raw, &s),
        };
        self.histogram = histogram(&img);
        let disp = gamma_adjust(&img, self.st.prefs.preview_gamma);
        // "before" side of the comparison: the metered exposure alone
        self.preview_before_tex = (bracket.is_some() && self.preview_compare).then(|| {
            let before = gamma_adjust(&process::process(raw, &s).0, self.st.prefs.preview_gamma);
            ctx.load_texture(
                "preview_before",
                ColorImage::from_rgba_unmultiplied(
                    [before.width as usize, before.height as usize],
                    &before.to_rgba8(),
                ),
                IMAGE_TEXTURE,
            )
        });
        self.preview_tex = Some(ctx.load_texture(
            "preview",
            ColorImage::from_rgba_unmultiplied(
                [disp.width as usize, disp.height as usize],
                &disp.to_rgba8(),
            ),
            IMAGE_TEXTURE,
        ));
        // pre-curve image for the eyedroppers / auto contrast (unrotated)
        s.curve = Default::default();
        s.channel_curves = Default::default();
        s.lch = Default::default();
        s.rotate = 0;
        s.flip = false;
        self.preview_img = Some(match bracket {
            Some(b) => process::process_scan(b, &s).0,
            None => process::process(raw, &s).0,
        });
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
        let json = settings::to_json(&self.settings_for_save());
        if json != self.saved_json {
            settings::save_json(&json);
            self.saved_json = json;
        }
    }

    /// Run the next scripted action when the scanner thread is idle.
    fn run_script(&mut self, ctx: &egui::Context) {
        if let Some(t) = self.script_wait {
            if std::time::Instant::now() < t {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            self.script_wait = None;
        }
        // "&step": run it even while the scanner works (e.g. a change during a preview)
        let now = self.script.front().is_some_and(|s| s.starts_with('&'));
        if (self.busy && !now) || self.device.is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        let Some(step) = self.script.pop_front() else {
            return;
        };
        let step = step.trim_start_matches('&').to_string();
        log::info!("script: {step}");
        let (cmd, arg) = step.split_once('=').unwrap_or((step.as_str(), ""));
        match cmd {
            "detect" => self.do_detect(),
            "preview" => self.do_preview(),
            "thumbs" => self.do_thumbnails(),
            "frame" => {
                let f = arg.parse().unwrap_or(1);
                self.show_frame(f);
                self.selected = [f].into();
            }
            "select" => {
                self.selected = arg.split(':').filter_map(|f| f.parse().ok()).collect();
            }
            "copysettings" => self.copy_settings_to_selected(ctx),
            "ae" => {
                self.st.ae = match arg {
                    "scanner" => AutoExposure::On,
                    "wb" => AutoExposure::WhiteBalance,
                    _ => AutoExposure::Smart,
                }
            }
            "gain" => self.st.analog_ev[0] = arg.parse().unwrap_or(0.0),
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
            // every scan is saved: "nosave" sends them to a scratch folder
            "nosave" => self.st.out_dir = std::env::temp_dir().join("opencoolscan-nosave"),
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
            "maximize" => self.scan_maximized = arg != "0",
            "positions" => self.strip_edit = arg != "0",
            "editdoc" => {
                if let Some(id) = self.docs.last().map(|d| d.id) {
                    self.activate(Target::Doc(id));
                }
            }
            "doczoom" => {
                if let Some(d) = self.docs.last_mut() {
                    d.zoom = arg.parse().unwrap_or(1.0);
                }
            }
            "unscratch" => {
                self.st.proc.unscratch = arg.parse().unwrap_or(0.5);
                self.st.proc.despot = true;
            }
            "brightness" => self.st.proc.brightness = arg.parse().unwrap_or(0.0),
            "shadows" => {
                self.st.proc.shadows_highlights.shadows.amount = arg.parse().unwrap_or(0.35);
                self.proc_dirty = true;
            }
            "highlights" => {
                self.st.proc.shadows_highlights.highlights.amount = arg.parse().unwrap_or(0.35);
                self.proc_dirty = true;
            }
            "shmore" => self.sh_more = arg != "0",
            "nudge" => {
                if let Some((f, mm)) = arg.split_once(':') {
                    if let (Ok(f), Ok(mm)) = (f.parse::<u32>(), mm.parse::<f64>()) {
                        self.nudge_frame(f, mm);
                    }
                }
            }
            "dblclick" => {
                let f: u32 = arg.parse().unwrap_or(1);
                self.selected = [f].into();
                self.show_frame(f);
                if !self.real_previews.contains(&f) {
                    self.do_preview();
                }
            }
            "openraw" | "open" => self.open_any(PathBuf::from(arg)),
            "aspect" => {
                self.st.crop.aspect = match arg {
                    "3x2" => settings::Aspect::R3x2,
                    "4x3" => settings::Aspect::R4x3,
                    "1x1" => settings::Aspect::R1x1,
                    "original" => settings::Aspect::Original,
                    _ => settings::Aspect::Free,
                };
                self.crop_aspect_dirty = true;
            }
            "portrait" => {
                self.st.crop.portrait = arg != "0";
                self.crop_aspect_dirty = true;
            }
            "theme" => self.st.prefs.dark_theme = arg != "light",
            "hdr" => {
                self.st.hdr_ev = arg.parse().unwrap_or(0.0);
                self.proc_dirty = true;
            }
            "fusion" => self.st.proc.hdr_fusion = arg.parse().unwrap_or(1.0),
            "clarity" => {
                self.st.proc.shadows_highlights.highlight_clarity = arg.parse().unwrap_or(0.0);
                self.proc_dirty = true;
            }
            "brush" => self.brush_on = arg != "0",
            // pcompare=SPLIT (0..1) or pcompare=off: HDR before/after on the preview
            "pcompare" => {
                self.preview_compare = arg != "off";
                if let Ok(v) = arg.parse::<f32>() {
                    self.preview_split = v.clamp(0.0, 1.0);
                }
                self.proc_dirty = true;
            }
            // compare=MODE[:SPLIT] on the last image window (hdr, nolocal, original, off)
            "compare" => {
                if let Some(d) = self.docs.last_mut() {
                    let (m, split) = arg.split_once(':').unwrap_or((arg, ""));
                    d.cmp.on = m != "off";
                    d.cmp.mode = match m {
                        "nolocal" => CompareMode::NoLocal,
                        "original" => CompareMode::Original,
                        _ => CompareMode::HdrOff,
                    };
                    if let Ok(v) = split.parse::<f32>() {
                        d.cmp.split = v.clamp(0.0, 1.0);
                    }
                }
            }
            "showmask" => self.st.brush.show_mask = arg != "0",
            // stroke=EV:SIZE:x0:y0:x1:y1... (normalised, unrotated coordinates)
            "stroke" => {
                let v: Vec<f32> = arg.split(':').filter_map(|x| x.parse().ok()).collect();
                if v.len() >= 4 {
                    self.st.proc.local.push(Stroke {
                        ev: v[0],
                        radius: v[1],
                        feather: self.st.brush.feather,
                        points: v[2..].chunks_exact(2).map(|p| [p[0], p[1]]).collect(),
                    });
                    self.proc_dirty = true;
                }
            }
            // documents (raw DNG + XMP sidecar)
            "croptool" => {
                if let Some(d) = self.docs.last_mut() {
                    d.crop_tool = arg != "0";
                }
            }
            // doccrop=l:t:r:b (fractions of the picture before rotation), empty = none
            "doccrop" => {
                let v: Vec<f32> = arg.split(':').filter_map(|x| x.parse().ok()).collect();
                self.st.proc.crop = (v.len() == 4).then(|| [v[0], v[1], v[2], v[3]]);
                self.proc_dirty = true;
            }
            "straighten" => {
                self.st.proc.straighten = arg.parse().unwrap_or(0.0);
                self.proc_dirty = true;
            }
            "export" => self.export_active(),
            "rotate" => {
                self.st.proc.rotate = arg.parse::<u8>().unwrap_or(0) % 4;
                self.proc_dirty = true;
            }
            "vcopy" => {
                if let Some(id) = self.docs.last().map(|d| d.id) {
                    self.new_virtual_copy(id, arg);
                }
            }
            "rename" => {
                if let Some(id) = self.docs.last().map(|d| d.id) {
                    self.rename_scan(id, arg);
                }
            }
            "snapshot" => {
                if let Some(id) = self.docs.last().map(|d| d.id) {
                    self.new_snapshot(id, arg);
                }
            }
            "wait" => {
                self.script_wait = Some(
                    std::time::Instant::now()
                        + std::time::Duration::from_secs_f32(arg.parse().unwrap_or(1.0)),
                );
            }
            "fileinfo" => {
                if let Some(id) = self.docs.last().map(|d| d.id) {
                    self.dlg.file_info = Some((id, Default::default()));
                }
            }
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
                    self.open_dialog();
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
                self.file_menu_documents(ui, has_doc);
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
                self.edit_menu_documents(ui);
                if ui
                    .add_enabled(
                        self.device.is_some() && self.can_copy_settings(),
                        egui::Button::new("Copy Settings to Selected Frames"),
                    )
                    .on_hover_text(
                        "Give the other selected frames all the settings of the frame shown, but HDR and its crop",
                    )
                    .clicked()
                {
                    self.copy_settings_to_selected(ui.ctx());
                    ui.close_menu();
                }
                ui.separator();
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
                        self.film_changed();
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
                    Some(s) => self.load_settings(&s),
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
                    self.load_settings(&s);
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
                self.load_settings(&u);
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
                self.open_dialog();
            }
            if theme::tool_button(ui, Icon::Save, 28.0, false, has_doc, "Export As").clicked() {
                self.export_as_active();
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

    /// Keep image windows in step with their settings: the active one follows the tool
    /// palette; changed settings are re-rendered in the background (debounced).
    fn pump_renders(&mut self, ctx: &egui::Context) {
        let debounce = std::time::Duration::from_millis(180);
        if let Target::Doc(id) = self.target {
            let cur = self.current_edit();
            if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
                if d.edit.as_ref() != Some(&cur) {
                    d.edit = Some(cur);
                    d.changed_at = Some(std::time::Instant::now());
                }
            }
        }
        for d in self.docs.iter_mut().filter(|d| d.open) {
            let (Some(raw), Some(e)) = (&d.raw, &d.edit) else {
                continue;
            };
            let mut s = docview::effective(e, false);
            if d.crop_tool {
                s.crop = None; // the whole picture, to draw the crop on
            }
            if d.sent.as_ref() == Some(&s) {
                continue;
            }
            let quiet = d.changed_at.is_none_or(|t| t.elapsed() >= debounce);
            if !quiet {
                ctx.request_repaint_after(debounce);
                continue;
            }
            d.gen += 1;
            let _ = self.render_tx.send(docview::Job {
                doc: d.id,
                before: false,
                gen: d.gen,
                raw: raw.clone(),
                settings: s.clone(),
            });
            d.sent = Some(s);
        }
        // "before" images of the windows comparing
        for d in self.docs.iter_mut().filter(|d| d.open && d.cmp.on) {
            let (Some(raw), Some(e)) = (&d.raw, &d.edit) else {
                continue;
            };
            let mode = match d.cmp.mode {
                CompareMode::HdrOff | CompareMode::Original if !raw.is_hdr() => {
                    CompareMode::NoLocal
                }
                m => m,
            };
            let mut s = docview::effective(e, false);
            if mode != CompareMode::HdrOff {
                s.local.clear();
            }
            let key = (mode, s);
            if d.cmp.sent.as_ref() == Some(&key) {
                continue;
            }
            if d.changed_at.is_some_and(|t| t.elapsed() < debounce) {
                ctx.request_repaint_after(debounce);
                continue;
            }
            let scan = if mode == CompareMode::NoLocal {
                raw.clone()
            } else {
                d.cmp
                    .single
                    .get_or_insert_with(|| Arc::new(RawScan::single(raw.base().clone())))
                    .clone()
            };
            d.cmp.gen += 1;
            let _ = self.render_tx.send(docview::Job {
                doc: d.id,
                before: true,
                gen: d.cmp.gen,
                raw: scan,
                settings: key.1.clone(),
            });
            d.cmp.sent = Some(key);
        }
        let max_side = ctx.input(|i| i.max_texture_side).max(2048) as u32;
        while let Ok(done) = self.render_rx.try_recv() {
            let Some(d) = self.docs.iter_mut().find(|d| d.id == done.doc) else {
                continue;
            };
            if done.before {
                if done.gen == d.cmp.gen {
                    let f = done
                        .img
                        .width
                        .max(done.img.height)
                        .div_ceil(max_side)
                        .max(1);
                    let shown = done.img.downsample(f);
                    d.cmp.tex = Some(ctx.load_texture(
                        format!("before{}", d.id),
                        ColorImage::from_rgba_unmultiplied(
                            [shown.width as usize, shown.height as usize],
                            &shown.to_rgba8(),
                        ),
                        IMAGE_TEXTURE,
                    ));
                    d.cmp.tex_gen = done.gen;
                }
                continue;
            }
            if done.gen != d.gen {
                continue; // stale
            }
            let f = done
                .img
                .width
                .max(done.img.height)
                .div_ceil(max_side)
                .max(1);
            let shown = if f > 1 {
                done.img.downsample(f)
            } else {
                done.img.clone()
            };
            d.tex = Some(ctx.load_texture(
                format!("doc{}", d.id),
                ColorImage::from_rgba_unmultiplied(
                    [shown.width as usize, shown.height as usize],
                    &shown.to_rgba8(),
                ),
                IMAGE_TEXTURE,
            ));
            d.tex_gen = done.gen;
            if done.full {
                d.full_gen = done.gen;
                d.img = done.img;
            }
        }
    }

    fn doc_windows(&mut self, ctx: &egui::Context, area: Rect) {
        const STEPS: [f32; 12] = [
            0.0625,
            0.125,
            0.25,
            1.0 / 3.0,
            0.5,
            2.0 / 3.0,
            1.0,
            1.5,
            2.0,
            3.0,
            4.0,
            8.0,
        ];
        let ppp = ctx.pixels_per_point();
        let mut activate: Option<Target> = None;
        let mut closed: Vec<u64> = vec![];
        let target = self.target;
        let pal = theme::pal();
        // dodge & burn brush (on the window being edited)
        let brush = self.st.brush;
        let brush_on = self.brush_on && matches!(target, Target::Doc(_));
        let strokes = self.st.proc.local.clone();
        let (rot, flip) = (self.st.proc.rotate, self.st.proc.flip);
        let (straighten, crop_cur) = (self.st.proc.straighten, self.st.proc.crop);
        let aspect = (
            self.st.crop.aspect,
            self.st.crop.aspect_custom,
            self.st.crop.portrait,
        );
        let mut crop_drag = self.doc_crop_drag;
        let mut crop_set: Option<Option<[f32; 4]>> = None;
        let mut straighten_set: Option<f32> = None;
        let mut paint: Option<(bool, [f32; 2])> = None; // (new stroke, point)
        let mut painting = self.painting;
        for (k, d) in self.docs.iter_mut().enumerate() {
            if !d.open {
                continue;
            }
            if d.tex.is_none() {
                let f = (d.img.width.max(d.img.height) / 4096).max(1);
                let small = d.img.downsample(f);
                d.tex = Some(ctx.load_texture(
                    format!("doc{}", d.id),
                    ColorImage::from_rgba_unmultiplied(
                        [small.width as usize, small.height as usize],
                        &small.to_rgba8(),
                    ),
                    IMAGE_TEXTURE,
                ));
                d.tex_gen = d.gen; // shows the image as it is (not "Processing...")
            }
            let tex = d.tex.clone().unwrap();
            let editing = target == Target::Doc(d.id);
            if !editing {
                d.crop_tool = false;
            }
            let mut open = true;
            let title = format!(
                "{}{}",
                d.title,
                if editing { "  \u{2022} editing" } else { "" }
            );
            let max = d.maximized;
            let mut toggle_max = false;
            let mut win = egui::Window::new(title.clone())
                .id(egui::Id::new(("doc", d.id, max)))
                .title_bar(false)
                .constrain_to(area);
            if editing {
                win = win.frame(
                    egui::Frame::window(&ctx.style()).stroke(egui::Stroke::new(1.5, pal.accent)),
                );
            }
            win = if max {
                win.fixed_pos(area.min)
                    .fixed_size(area.size() - Vec2::splat(18.0))
                    .resizable(false)
                    .movable(false)
            } else {
                win.default_pos(
                    area.min
                        + Vec2::new(40.0 + 24.0 * (k % 8) as f32, 40.0 + 24.0 * (k % 8) as f32),
                )
                .default_size({
                    let a = d.img.width as f32 / d.img.height.max(1) as f32;
                    let h = 460.0f32.min(area.height() - 80.0);
                    Vec2::new((h * a).clamp(320.0, area.width() - 80.0), h + 40.0)
                })
                .resizable(true)
            };
            let resp = win.show(ctx, |ui| {
                match theme::title_bar_ex(ui, &title, true, Some(max)) {
                    theme::TitleAction::Close => open = false,
                    theme::TitleAction::ToggleMaximize => toggle_max = true,
                    theme::TitleAction::None => {}
                }
                let (iw, ih) = (d.img.width.max(1) as f32, d.img.height.max(1) as f32);
                // scale that fits the image area (below the zoom bar)
                let area0 = ui.available_size() - Vec2::new(0.0, 30.0);
                let fit = ((area0.x - 4.0) / iw).min((area0.y - 4.0) / ih).max(0.01) * ppp;
                // zoom bar
                let mut zoom_to: Option<f32> = None;
                ui.horizontal(|ui| {
                    let cur = d.zoom;
                    if ui
                        .selectable_label(cur <= 0.0, "Fit")
                        .on_hover_text("Fit in the window")
                        .clicked()
                    {
                        d.zoom = 0.0;
                    }
                    if ui
                        .selectable_label((cur - 1.0).abs() < 1e-3, "1:1")
                        .on_hover_text("Actual pixels (100 %)")
                        .clicked()
                    {
                        zoom_to = Some(1.0);
                    }
                    if theme::icon_button(
                        ui,
                        Icon::ZoomOut,
                        22.0,
                        true,
                        false,
                        "Zoom out (Ctrl+wheel)",
                    )
                    .clicked()
                    {
                        let z = if cur <= 0.0 { fit } else { cur };
                        zoom_to = Some(
                            STEPS
                                .iter()
                                .rev()
                                .copied()
                                .find(|&s| s < z - 1e-4)
                                .unwrap_or(STEPS[0]),
                        );
                    }
                    if theme::icon_button(
                        ui,
                        Icon::ZoomIn,
                        22.0,
                        true,
                        false,
                        "Zoom in (Ctrl+wheel)",
                    )
                    .clicked()
                    {
                        let z = if cur <= 0.0 { fit } else { cur };
                        zoom_to = Some(
                            STEPS
                                .iter()
                                .copied()
                                .find(|&s| s > z + 1e-4)
                                .unwrap_or(STEPS[STEPS.len() - 1]),
                        );
                    }
                    ui.label(
                        egui::RichText::new(if cur <= 0.0 {
                            "Fit".to_string()
                        } else {
                            format!("{:.0} %", cur * 100.0)
                        })
                        .color(pal.text_dim),
                    );
                    ui.separator();
                    if d.raw.is_some() {
                        let hdr = d.raw.as_ref().is_some_and(|r| r.is_hdr());
                        if ui
                            .selectable_label(d.cmp.on, "Compare")
                            .on_hover_text("Before / after: drag the divider across the picture")
                            .clicked()
                        {
                            d.cmp.on = !d.cmp.on;
                            if d.cmp.on && !hdr {
                                d.cmp.mode = CompareMode::NoLocal;
                            }
                        }
                        if d.cmp.on && hdr {
                            egui::ComboBox::from_id_salt(("cmp_mode", d.id))
                                .width(110.0)
                                .selected_text(d.cmp.mode.label())
                                .show_ui(ui, |ui| {
                                    for m in [
                                        CompareMode::HdrOff,
                                        CompareMode::NoLocal,
                                        CompareMode::Original,
                                    ] {
                                        ui.selectable_value(&mut d.cmp.mode, m, m.label());
                                    }
                                })
                                .response
                                .on_hover_text("What the left (\"before\") side shows");
                        }
                    }
                    if d.raw.is_some() && editing {
                        if ui
                            .selectable_label(d.crop_tool, "Crop")
                            .on_hover_text(
                                "Crop and straighten the picture (the raw scan is kept whole)",
                            )
                            .clicked()
                        {
                            d.crop_tool = !d.crop_tool;
                        }
                        if d.crop_tool {
                            let mut a = straighten;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut a)
                                        .speed(0.05)
                                        .range(-45.0..=45.0)
                                        .max_decimals(2)
                                        .suffix("\u{b0}"),
                                )
                                .on_hover_text("Straighten: turn the picture clockwise (degrees)")
                                .changed()
                            {
                                straighten_set = Some(a);
                            }
                            if ui
                                .button("Reset")
                                .on_hover_text("No crop, no straightening")
                                .clicked()
                            {
                                straighten_set = Some(0.0);
                                crop_set = Some(None);
                            }
                        }
                    }
                    if let Some(raw) = d.raw.as_ref().filter(|r| r.is_hdr()) {
                        ui.label(
                            egui::RichText::new(format!("HDR \u{b1}{:.1} EV", raw.ev_step()))
                                .color(pal.accent),
                        )
                        .on_hover_text(format!(
                            "{} exposures kept: {} EV",
                            raw.ev.len(),
                            raw.ev
                                .iter()
                                .map(|e| format!("{e:+.1}"))
                                .collect::<Vec<_>>()
                                .join(" / ")
                        ));
                    }
                    if d.raw.is_some() {
                        if d.full_gen != d.gen || d.tex_gen != d.gen {
                            ui.spinner();
                            ui.label(egui::RichText::new("Processing...").color(pal.text_dim));
                        } else if editing {
                            ui.label(
                                egui::RichText::new("Editing with the Tool Palette")
                                    .color(pal.accent),
                            );
                        } else {
                            ui.label(
                                egui::RichText::new("Click to edit with the Tool Palette")
                                    .color(pal.text_dim),
                            );
                        }
                    } else {
                        ui.label(
                            egui::RichText::new("No raw scan: open a raw scan to re-process")
                                .color(pal.text_dim),
                        );
                    }
                });
                let avail = ui.available_size();
                // Ctrl+wheel zooms around the pointer
                let hovered = ui.rect_contains_pointer(ui.available_rect_before_wrap());
                if hovered {
                    let (ctrl, dy) = ctx.input(|i| (i.modifiers.command, i.raw_scroll_delta.y));
                    if ctrl && dy != 0.0 {
                        let z = if d.zoom <= 0.0 { fit } else { d.zoom };
                        zoom_to = Some(
                            (z * if dy > 0.0 { 1.25 } else { 0.8 })
                                .clamp(STEPS[0], STEPS[STEPS.len() - 1]),
                        );
                        ctx.input_mut(|i| i.raw_scroll_delta = Vec2::ZERO);
                    }
                }
                let old = if d.zoom <= 0.0 { fit } else { d.zoom };
                if let Some(z) = zoom_to {
                    // keep the centre of the view where it is
                    let view = avail;
                    let centre = (d.scroll + view / 2.0) / (old / ppp);
                    d.zoom = z;
                    d.scroll = (centre * (z / ppp) - view / 2.0).max(Vec2::ZERO);
                }
                let z = if d.zoom <= 0.0 { fit } else { d.zoom };
                let size = Vec2::new(iw, ih) * (z / ppp);
                let mut sa = egui::ScrollArea::both().auto_shrink([false, false]);
                if zoom_to.is_some() {
                    sa = sa.scroll_offset(d.scroll);
                }
                let out = sa.show(ui, |ui| {
                    let pad = ((ui.available_size() - size) / 2.0).max(Vec2::ZERO);
                    ui.add_space(pad.y);
                    ui.horizontal(|ui| {
                        ui.add_space(pad.x);
                        let r = ui.add(
                            egui::Image::from_texture((tex.id(), size))
                                .sense(egui::Sense::click_and_drag()),
                        );
                        let brushing = editing && brush_on && d.raw.is_some() && !d.crop_tool;
                        let (rw, rh) = d
                            .raw
                            .as_ref()
                            .map(|r| (r.width(), r.height()))
                            .unwrap_or((1, 1));
                        if brushing {
                            // middle or right drag pans, left drag paints
                            if r.dragged_by(egui::PointerButton::Middle)
                                || r.dragged_by(egui::PointerButton::Secondary)
                            {
                                d.scroll -= r.drag_delta();
                            }
                            let to_src = |p: egui::Pos2| {
                                let u = ((p.x - r.rect.left()) / r.rect.width()).clamp(0.0, 1.0);
                                let v = ((p.y - r.rect.top()) / r.rect.height()).clamp(0.0, 1.0);
                                let (x, y) = disp_to_src(u, v, rot, flip);
                                let (x, y) = process::geometry::view_to_source(
                                    x, y, rw, rh, straighten, crop_cur,
                                );
                                [x, y]
                            };
                            if let Some(p) = r.interact_pointer_pos() {
                                if r.drag_started_by(egui::PointerButton::Primary)
                                    || (r.clicked() && !painting)
                                {
                                    let o = ctx.input(|i| i.pointer.press_origin()).unwrap_or(p);
                                    paint = Some((true, to_src(o)));
                                    painting = true;
                                } else if painting && r.dragged_by(egui::PointerButton::Primary) {
                                    paint = Some((false, to_src(p)));
                                }
                            }
                            if r.drag_stopped() || r.clicked() {
                                painting = false;
                            }
                            // painted areas: shown while painting, or on request
                            if brush.show_mask || painting {
                                let key = (strokes.clone(), rot, flip, straighten, crop_cur);
                                if d.mask_for.as_ref() != Some(&key) {
                                    d.mask_tex = mask_texture(
                                        ctx,
                                        d.id,
                                        &strokes,
                                        d.raw.as_ref().unwrap(),
                                        (rot, flip),
                                        (straighten, crop_cur),
                                    );
                                    d.mask_for = Some(key);
                                }
                                if let Some(m) = &d.mask_tex {
                                    ui.painter().image(
                                        m.id(),
                                        r.rect,
                                        Rect::from_min_max(
                                            egui::pos2(0.0, 0.0),
                                            egui::pos2(1.0, 1.0),
                                        ),
                                        egui::Color32::WHITE,
                                    );
                                }
                            }
                            if let Some(h) = r.hover_pos() {
                                let rad = brush.size * r.rect.width().max(r.rect.height());
                                let p = ui.painter();
                                let col = if brush.dodge {
                                    egui::Color32::from_rgb(255, 200, 80)
                                } else {
                                    egui::Color32::from_rgb(90, 150, 255)
                                };
                                p.circle_stroke(
                                    h,
                                    rad,
                                    egui::Stroke::new(1.5, egui::Color32::BLACK),
                                );
                                p.circle_stroke(h, rad, egui::Stroke::new(1.0, col));
                                p.circle_stroke(
                                    h,
                                    rad * (1.0 - brush.feather),
                                    egui::Stroke::new(1.0, col.gamma_multiply(0.6)),
                                );
                                ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
                            }
                        } else if d.crop_tool {
                            let k = aspect
                                .0
                                .ratio(iw / ih, aspect.1, aspect.2)
                                .map(|a| a * ih / iw);
                            if let Some(c) = crop_marquee(
                                ui,
                                &r,
                                d.tex_gen == d.gen,
                                crop_cur,
                                (rot, flip),
                                k,
                                &mut crop_drag,
                            ) {
                                crop_set = Some(c);
                            }
                        } else if r.dragged() {
                            d.scroll -= r.drag_delta();
                        }
                        if d.cmp.on {
                            compare_overlay(ui, &r, d);
                        }
                    });
                });
                d.scroll = out.state.offset;
            });
            if let Some(ir) = resp {
                if pressed_on(ctx, &ir.response) {
                    activate = Some(Target::Doc(d.id));
                }
            }
            if toggle_max {
                d.maximized = !d.maximized;
                d.zoom = 0.0;
            }
            if !open {
                closed.push(d.id);
            }
        }
        self.painting = painting;
        self.doc_crop_drag = crop_drag;
        if let Some(c) = crop_set {
            self.st.proc.crop = c;
            self.proc_dirty = true;
        }
        if let Some(a) = straighten_set {
            self.st.proc.straighten = a;
            self.proc_dirty = true;
        }
        if brush_on && !ctx.wants_keyboard_input() {
            let (undo, smaller, bigger) = ctx.input(|i| {
                (
                    i.modifiers.command && i.key_pressed(egui::Key::Z),
                    i.key_pressed(egui::Key::OpenBracket),
                    i.key_pressed(egui::Key::CloseBracket),
                )
            });
            if undo && self.st.proc.local.pop().is_some() {
                self.proc_dirty = true;
            }
            if smaller {
                self.st.brush.size = (self.st.brush.size / 1.25).max(0.005);
            }
            if bigger {
                self.st.brush.size = (self.st.brush.size * 1.25).min(0.5);
            }
        }
        if let Some((new, pt)) = paint {
            let b = self.st.brush;
            let local = &mut self.st.proc.local;
            match (new, local.last_mut()) {
                (false, Some(s)) => {
                    // keep points about a tenth of the brush apart
                    let far = s
                        .points
                        .last()
                        .is_none_or(|l| (l[0] - pt[0]).hypot(l[1] - pt[1]) > s.radius * 0.1);
                    if far {
                        s.points.push(pt);
                    }
                }
                _ => local.push(Stroke {
                    ev: if b.dodge { b.amount } else { -b.amount },
                    radius: b.size,
                    feather: b.feather,
                    points: vec![pt],
                }),
            }
            self.proc_dirty = true;
        }
        if let Some(t) = activate {
            self.activate(t);
        }
        for id in closed {
            if self.target == Target::Doc(id) {
                self.activate(Target::Scan);
            }
            if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
                d.open = false;
            }
        }
        self.save_closed_docs();
        self.docs.retain(|d| d.open);
    }
}

/// Whether the primary button went down on the window `r` (the topmost thing there) during
/// this frame. The press event itself is read: `press_origin` is already cleared when the
/// button came up in the same frame, which a quick click does on a slow frame.
pub fn pressed_on(ctx: &egui::Context, r: &egui::Response) -> bool {
    let pos = ctx.input(|i| press_pos(&i.events));
    pos.is_some_and(|p| r.rect.contains(p) && ctx.layer_id_at(p) == Some(r.layer_id))
}

/// Where the primary button went down in `events`, if it did.
fn press_pos(events: &[egui::Event]) -> Option<egui::Pos2> {
    events.iter().find_map(|e| match e {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            ..
        } => Some(*pos),
        _ => None,
    })
}

/// The crop marquee of an image window's crop tool, over the whole (uncropped) picture
/// `r`. Returns the new crop (`[left, top, right, bottom]` of the picture before
/// rotation and flip, `None` = no crop) when it changed. `ready`: the picture shown is
/// the uncropped one (not a stale rendering); `k`: imposed width / height in display
/// coordinates.
fn crop_marquee(
    ui: &mut egui::Ui,
    r: &egui::Response,
    ready: bool,
    crop: Option<[f32; 4]>,
    (rot, flip): (u8, bool),
    k: Option<f32>,
    drag: &mut Option<(crate::crop::Grip, Rect, egui::Pos2)>,
) -> Option<Option<[f32; 4]>> {
    use egui::{pos2, Color32, Pos2, Stroke as Line};
    if !ready {
        return None;
    }
    let rect = r.rect;
    let to_norm = |p: Pos2| {
        pos2(
            ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0),
            ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0),
        )
    };
    let from_norm = |p: Pos2| {
        pos2(
            rect.left() + p.x * rect.width(),
            rect.top() + p.y * rect.height(),
        )
    };
    let disp = crop
        .map(|c| {
            let (a, b) = src_to_disp(c[0], c[1], rot, flip);
            let (e, f) = src_to_disp(c[2], c[3], rot, flip);
            Rect::from_two_pos(pos2(a, b), pos2(e, f))
        })
        .unwrap_or(Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)));
    let on_screen = Rect::from_two_pos(from_norm(disp.min), from_norm(disp.max));
    // shade what is cropped away, rule of thirds inside
    let p = ui.painter().with_clip_rect(rect);
    let shade = Color32::from_black_alpha(150);
    for s in [
        Rect::from_x_y_ranges(rect.x_range(), rect.top()..=on_screen.top()),
        Rect::from_x_y_ranges(rect.x_range(), on_screen.bottom()..=rect.bottom()),
        Rect::from_x_y_ranges(rect.left()..=on_screen.left(), on_screen.y_range()),
        Rect::from_x_y_ranges(on_screen.right()..=rect.right(), on_screen.y_range()),
    ] {
        p.rect_filled(s, 0.0, shade);
    }
    let thin = Line::new(1.0, Color32::from_white_alpha(90));
    for t in [1.0 / 3.0, 2.0 / 3.0] {
        let x = on_screen.left() + t * on_screen.width();
        let y = on_screen.top() + t * on_screen.height();
        p.line_segment(
            [pos2(x, on_screen.top()), pos2(x, on_screen.bottom())],
            thin,
        );
        p.line_segment(
            [pos2(on_screen.left(), y), pos2(on_screen.right(), y)],
            thin,
        );
    }
    p.rect_stroke(
        on_screen,
        0.0,
        Line::new(1.5, Color32::WHITE),
        egui::StrokeKind::Middle,
    );
    let grip_under =
        |h: Pos2| crate::crop::grip_at(on_screen, h, 8.0).unwrap_or(crate::crop::Grip::New);
    if let Some(h) = r.hover_pos() {
        let g = drag.map(|d| d.0).unwrap_or_else(|| grip_under(h));
        ui.ctx().set_cursor_icon(g.cursor());
    }
    if r.drag_started_by(egui::PointerButton::Primary) {
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .or(r.interact_pointer_pos());
        if let Some(h) = origin {
            *drag = Some((grip_under(h), disp, to_norm(h)));
        }
    }
    let mut out = None;
    if r.dragged_by(egui::PointerButton::Primary) {
        if let (Some((g, start, from)), Some(h)) = (*drag, r.interact_pointer_pos()) {
            let n = crate::crop::drag(g, start, from, to_norm(h), k);
            let n = n.intersect(Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)));
            if n.width() > 0.01 && n.height() > 0.01 {
                let (a, b) = disp_to_src(n.min.x, n.min.y, rot, flip);
                let (e, f) = disp_to_src(n.max.x, n.max.y, rot, flip);
                let c = [a.min(e), b.min(f), a.max(e), b.max(f)];
                let whole =
                    c[0] <= 1e-3 && c[1] <= 1e-3 && c[2] >= 1.0 - 1e-3 && c[3] >= 1.0 - 1e-3;
                out = Some(if whole { None } else { Some(c) });
            }
        }
    }
    if r.drag_stopped() {
        *drag = None;
    }
    if r.double_clicked() {
        out = Some(None);
    }
    out
}

/// Before/after comparison over an image window's picture `r`: the "before" image left
/// of a divider that can be dragged across.
fn compare_overlay(ui: &mut egui::Ui, r: &egui::Response, d: &mut Doc) {
    let rect = r.rect;
    let vis = rect.intersect(ui.clip_rect());
    if vis.width() <= 0.0 || vis.height() <= 0.0 {
        return;
    }
    let x = rect.left() + d.cmp.split * rect.width();
    // divider (on top of the picture: it wins over panning and painting)
    let grip = Rect::from_x_y_ranges(x - 7.0..=x + 7.0, vis.y_range());
    let gr = ui
        .interact(
            grip,
            ui.id().with(("cmp_divider", d.id)),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    if gr.dragged() {
        if let Some(p) = gr.interact_pointer_pos() {
            d.cmp.split = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        }
    }
    let x = rect.left() + d.cmp.split * rect.width();
    let p = ui.painter();
    let left = Rect::from_x_y_ranges(rect.left()..=x, rect.y_range());
    match &d.cmp.tex {
        Some(t) => {
            p.image(
                t.id(),
                left,
                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(d.cmp.split, 1.0)),
                egui::Color32::WHITE,
            );
        }
        None => {
            p.rect_filled(
                left.intersect(vis),
                0.0,
                egui::Color32::from_black_alpha(120),
            );
        }
    }
    let line = if gr.hovered() || gr.dragged() {
        2.5
    } else {
        1.5
    };
    p.line_segment(
        [egui::pos2(x, vis.top()), egui::pos2(x, vis.bottom())],
        egui::Stroke::new(line + 1.5, egui::Color32::from_black_alpha(140)),
    );
    p.line_segment(
        [egui::pos2(x, vis.top()), egui::pos2(x, vis.bottom())],
        egui::Stroke::new(line, egui::Color32::WHITE),
    );
    let c = egui::pos2(x, vis.center().y);
    p.circle_filled(c, 13.0, egui::Color32::from_black_alpha(150));
    p.circle_stroke(c, 13.0, egui::Stroke::new(1.5, egui::Color32::WHITE));
    for dir in [-1.0f32, 1.0] {
        let tip = c + Vec2::new(dir * 8.0, 0.0);
        p.add(egui::Shape::convex_polygon(
            vec![
                tip,
                c + Vec2::new(dir * 3.0, -4.5),
                c + Vec2::new(dir * 3.0, 4.5),
            ],
            egui::Color32::WHITE,
            egui::Stroke::NONE,
        ));
    }
    // labels
    let hdr = d.raw.as_ref().is_some_and(|r| r.is_hdr());
    let mode = if hdr {
        d.cmp.mode
    } else {
        CompareMode::NoLocal
    };
    let before = if d.cmp.tex.is_none() || d.cmp.tex_gen != d.cmp.gen {
        format!("Before: {} (rendering...)", mode.label())
    } else {
        format!("Before: {}", mode.label())
    };
    let chip = |text: &str, anchor: egui::Pos2, align: egui::Align2| {
        let galley = p.layout_no_wrap(
            text.to_string(),
            egui::FontId::proportional(12.0),
            egui::Color32::WHITE,
        );
        let r = align.anchor_size(anchor, galley.size() + Vec2::new(12.0, 6.0));
        p.rect_filled(r, 4.0, egui::Color32::from_black_alpha(150));
        p.galley(r.min + Vec2::new(6.0, 3.0), galley, egui::Color32::WHITE);
    };
    let top = vis.top() + 8.0;
    if x - vis.left() > 60.0 {
        chip(
            &before,
            egui::pos2(vis.left().max(rect.left()) + 8.0, top),
            egui::Align2::LEFT_TOP,
        );
    }
    if vis.right() - x > 50.0 {
        chip(
            "After",
            egui::pos2(vis.right() - 8.0, top),
            egui::Align2::RIGHT_TOP,
        );
    }
}

/// Overlay showing the dodge (warm) and burn (cool) strokes of an image, in its displayed
/// orientation, at a low resolution.
fn mask_texture(
    ctx: &egui::Context,
    id: u64,
    strokes: &[Stroke],
    raw: &RawScan,
    (rot, flip): (u8, bool),
    (straighten, crop): (f32, Option<[f32; 4]>),
) -> Option<TextureHandle> {
    let (w0, h0) = (raw.width().max(1), raw.height().max(1));
    let f = (w0.max(h0) as f32 / 480.0).max(1.0);
    let (w, h) = (
        ((w0 as f32 / f).round() as usize).max(1),
        ((h0 as f32 / f).round() as usize).max(1),
    );
    let map = process::local::ev_map(strokes, w, h).unwrap_or_else(|| vec![0.0; w * h]);
    let mut img = RawImage::new(w as u32, h as u32, 4, 1, 1, 16);
    for (px, &e) in img.data.chunks_exact_mut(4).zip(&map) {
        let a = (e.abs() / 1.5).min(1.0) * 0.55;
        let (r, g, b) = if e >= 0.0 {
            (255u16, 190, 60)
        } else {
            (70, 140, 255)
        };
        px.copy_from_slice(&[r * 257, g * 257, b * 257, (a * 65535.0) as u16]);
    }
    let img = if straighten != 0.0 || crop.is_some() {
        process::geometry::straighten_crop(&img, straighten, crop)
    } else {
        img
    };
    let img = img.transform(rot, flip);
    let rgba: Vec<u8> = img.data.iter().map(|&v| (v >> 8) as u8).collect();
    Some(ctx.load_texture(
        format!("mask{id}"),
        ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &rgba),
        IMAGE_TEXTURE,
    ))
}

fn sep(ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(9.0, 20.0), egui::Sense::hover());
    ui.painter().line_segment(
        [r.center_top(), r.center_bottom()],
        egui::Stroke::new(1.0, theme::pal().border),
    );
}

pub use ocs_core::output::ext_of;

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
        self.sync_active_edit();
        self.autosave_documents_now();
        let json = settings::to_json(&self.settings_for_save());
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
        self.pump_repreview(ctx);
        self.poll_holder(ctx);
        self.run_auto_overview();
        self.pump_renders(ctx);
        self.autosave(ctx, false);
        self.autosave_documents(ctx, false);
        // what the script and the windows change from here on is synced to the selection
        self.sync_base = self.sync_base_now();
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
            self.open_dialog();
        }
        if ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::E,
            ))
        }) {
            self.export_active();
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
        let base = self.sync_base.take();
        self.auto_sync(base, ctx);
    }
}

/// The Progress Window's queue line of a scan of `frames` waiting for the re-previews.
fn waiting_scan_line(frames: &[u32]) -> String {
    let list = frames
        .iter()
        .map(|f| f.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    format!("Scan of frame(s) {list} (after the previews)")
}

#[cfg(test)]
mod press_tests {
    use super::*;

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }

    /// A click whose press and release arrive in one frame still focuses the window it
    /// went down on (egui forgets `press_origin` by then).
    #[test]
    fn a_click_within_one_frame_focuses_the_window() {
        let ctx = egui::Context::default();
        let at = egui::pos2(120.0, 90.0);
        let run = |events: Vec<egui::Event>| {
            let mut hit = false;
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                let r = egui::Window::new("w")
                    .fixed_pos(egui::pos2(100.0, 60.0))
                    .fixed_size(egui::vec2(200.0, 100.0))
                    .show(ctx, |_| {});
                hit = pressed_on(ctx, &r.unwrap().response);
            });
            hit
        };
        // the window is laid out (and its layer known) before the click
        run(vec![]);
        assert!(!run(vec![]), "no click, no focus");
        assert!(run(vec![
            egui::Event::PointerMoved(at),
            button(at, true),
            button(at, false)
        ]));
        let outside = egui::pos2(900.0, 900.0);
        assert!(!run(vec![
            egui::Event::PointerMoved(outside),
            button(outside, true),
            button(outside, false)
        ]));
    }
}
