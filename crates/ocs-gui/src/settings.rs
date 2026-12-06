//! Persistent GUI settings (~/.config/opencoolscan/settings.json): the scan window
//! settings, the tool palettes and Nikon Scan's "Preferences" categories.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use ocs_core::output::Format;
use ocs_core::process::{FilmType, ProcessSettings};
use ocs_core::scanner::{AutoExposure, Exposure};

pub use ocs_core::develop::{film_type, Develop, FilmKind, ToolEnables};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[allow(clippy::enum_variant_names)] // the palette's own wording: "Keep this …"
pub enum CropMode {
    #[default]
    KeepCrop,
    KeepOutputSize,
    KeepFileSize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Unit {
    #[default]
    Pixels,
    Inches,
    Cm,
}

impl Unit {
    pub const ALL: [Unit; 3] = [Unit::Pixels, Unit::Inches, Unit::Cm];
    pub fn label(self) -> &'static str {
        match self {
            Unit::Pixels => "pixels",
            Unit::Inches => "inches",
            Unit::Cm => "cm",
        }
    }
}

/// Aspect ratio imposed on the crop marquee.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Aspect {
    #[default]
    Free,
    /// The proportions of the frame.
    Original,
    R3x2,
    R4x3,
    R5x4,
    R7x5,
    R1x1,
    R16x9,
    Custom,
}

impl Aspect {
    pub const ALL: [Aspect; 9] = [
        Aspect::Free,
        Aspect::Original,
        Aspect::R3x2,
        Aspect::R4x3,
        Aspect::R5x4,
        Aspect::R7x5,
        Aspect::R1x1,
        Aspect::R16x9,
        Aspect::Custom,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Aspect::Free => "Free",
            Aspect::Original => "Original",
            Aspect::R3x2 => "3:2",
            Aspect::R4x3 => "4:3",
            Aspect::R5x4 => "5:4",
            Aspect::R7x5 => "7:5",
            Aspect::R1x1 => "1:1",
            Aspect::R16x9 => "16:9",
            Aspect::Custom => "Custom",
        }
    }

    /// Width / height of the crop as displayed. `frame` is the displayed frame's ratio,
    /// `custom` the custom W:H; `portrait` turns landscape ratios upright.
    pub fn ratio(self, frame: f32, custom: (f32, f32), portrait: bool) -> Option<f32> {
        let (a, b) = match self {
            Aspect::Free => return None,
            Aspect::Original => return Some(frame),
            Aspect::R3x2 => (3.0, 2.0),
            Aspect::R4x3 => (4.0, 3.0),
            Aspect::R5x4 => (5.0, 4.0),
            Aspect::R7x5 => (7.0, 5.0),
            Aspect::R1x1 => (1.0, 1.0),
            Aspect::R16x9 => (16.0, 9.0),
            Aspect::Custom => (custom.0.max(0.01), custom.1.max(0.01)),
        };
        Some(if portrait { b / a } else { a / b })
    }
}

/// The "Crop" palette: output size and resolution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CropSettings {
    pub mode: CropMode,
    pub unit: Unit,
    /// Output resolution (pixels per inch of output).
    pub resolution: f32,
    /// Scale in percent (output size / original size on the film).
    pub scale: f32,
    /// Requested output size for "Keep this Output Size", in `unit`.
    pub out_w: f32,
    pub out_h: f32,
    /// Requested file size for "Keep this File Size", in MB.
    pub file_mb: f32,
    /// Ratio imposed on the crop marquee.
    pub aspect: Aspect,
    pub aspect_custom: (f32, f32),
    pub portrait: bool,
}

impl Default for CropSettings {
    fn default() -> Self {
        CropSettings {
            mode: CropMode::KeepCrop,
            unit: Unit::Pixels,
            resolution: 2900.0,
            scale: 100.0,
            out_w: 6.0,
            out_h: 4.0,
            file_mb: 20.0,
            aspect: Aspect::Free,
            aspect_custom: (3.0, 2.0),
            portrait: false,
        }
    }
}

/// "File Saving Options" dialog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileNaming {
    pub prefix: String,
    pub suffix: String,
    pub digits: u32,
    pub next_index: u32,
}

impl Default for FileNaming {
    fn default() -> Self {
        FileNaming {
            prefix: "scan".into(),
            suffix: String::new(),
            digits: 3,
            next_index: 1,
        }
    }
}

impl FileNaming {
    pub fn name(&self, index: u32, ext: &str) -> String {
        format!(
            "{}{:0w$}{}.{}",
            self.prefix,
            index,
            self.suffix,
            ext,
            w = self.digits as usize
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BeforeScan {
    pub autofocus: bool,
    pub ae_positive: bool,
    pub ae_negative: bool,
}

impl Default for BeforeScan {
    fn default() -> Self {
        BeforeScan {
            autofocus: true,
            ae_positive: true,
            ae_negative: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SingleScanPrefs {
    pub before: BeforeScan,
    pub close_and_eject: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BatchScanPrefs {
    pub prompt: bool,
    pub scan_log: bool,
    pub before: BeforeScan,
    pub stop_on_errors: bool,
    pub close_and_eject: bool,
}

impl Default for BatchScanPrefs {
    fn default() -> Self {
        BatchScanPrefs {
            prompt: true,
            scan_log: true,
            before: BeforeScan::default(),
            stop_on_errors: true,
            close_and_eject: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PreviewPrefs {
    pub before: BeforeScan,
    pub multi_sampling: bool,
    pub digital_ice: bool,
    pub cache: bool,
}

impl Default for PreviewPrefs {
    fn default() -> Self {
        PreviewPrefs {
            before: BeforeScan::default(),
            multi_sampling: false,
            digital_ice: true,
            cache: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoActions {
    pub preview_single: bool,
    pub preview_multiple: bool,
    /// Strip overview and vignettes as soon as film is inserted in a strip holder.
    pub thumbs_on_insert: bool,
    pub thumbs_many: bool,
    pub af_on_focus_move: bool,
}

impl Default for AutoActions {
    fn default() -> Self {
        AutoActions {
            preview_single: false,
            preview_multiple: false,
            thumbs_on_insert: true,
            thumbs_many: false,
            af_on_focus_move: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdvancedColor {
    /// White / gray / black point targets: master, R, G, B.
    pub white: [u8; 4],
    pub gray: [u8; 3],
    pub black: [u8; 4],
    /// Auto contrast: percent excluded at the black and white ends.
    pub ac_black: f32,
    pub ac_white: f32,
    /// Sample point size (1, 3 or 5 pixels square).
    pub sample: u8,
}

impl Default for AdvancedColor {
    fn default() -> Self {
        AdvancedColor {
            white: [255; 4],
            gray: [128; 3],
            black: [0; 4],
            ac_black: 0.5,
            ac_white: 0.5,
            sample: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GridPrefs {
    pub color: [u8; 3],
    pub spacing_mm: f32,
    pub subdivisions: u32,
}

impl Default for GridPrefs {
    fn default() -> Self {
        GridPrefs {
            color: [0x40, 0x80, 0xFF],
            spacing_mm: 5.0,
            subdivisions: 2,
        }
    }
}

/// Dodge & burn brush of the "HDR / Dodge & Burn" palette.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrushSettings {
    /// Lighten (dodge) rather than darken (burn).
    pub dodge: bool,
    /// Exposure change of one stroke, in stops.
    pub amount: f32,
    /// Radius, fraction of the image's longer side.
    pub size: f32,
    /// Soft edge, fraction of the radius.
    pub feather: f32,
    /// Show the painted areas over the image.
    pub show_mask: bool,
}

impl Default for BrushSettings {
    fn default() -> Self {
        BrushSettings {
            dodge: true,
            amount: 1.0,
            size: 0.06,
            feather: 0.7,
            show_mask: false,
        }
    }
}

/// Nikon Scan's "Preferences" dialog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Dark interface (View → Dark Theme).
    pub dark_theme: bool,
    pub preview_gamma: f32,
    pub use_cms: bool,
    pub temp_dir: PathBuf,
    pub single: SingleScanPrefs,
    pub batch: BatchScanPrefs,
    pub default_format: Format,
    pub jpeg_quality: u8,
    pub auto: AutoActions,
    pub advanced: AdvancedColor,
    pub preview: PreviewPrefs,
    pub grid: GridPrefs,
    /// Folder of the raw DNGs and sidecars, inside the folder of the exports.
    pub raw_folder: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            dark_theme: true,
            preview_gamma: 2.2,
            use_cms: true,
            temp_dir: std::env::temp_dir().join("opencoolscan"),
            single: SingleScanPrefs::default(),
            batch: BatchScanPrefs::default(),
            default_format: Format::Tiff16,
            jpeg_quality: 90,
            auto: AutoActions::default(),
            advanced: AdvancedColor::default(),
            preview: PreviewPrefs::default(),
            grid: GridPrefs::default(),
            raw_folder: "raw".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuiSettings {
    pub dpi: u32,
    pub bits16: bool,
    /// Exposure metering used when auto exposure is on (see the Preferences).
    pub ae: AutoExposure,
    pub exposure: Exposure,
    /// Analog gain in EV: master, red, green, blue.
    pub analog_ev: [f32; 4],
    pub passes: u32,
    /// HDR scanning: EV step of the exposure bracket (-step, metered, +step); 0 = off.
    /// The shown frame's own choice: never saved, so the app starts with it off.
    #[serde(skip)]
    pub hdr_ev: f32,
    pub hw_samples: u8,
    pub offset_mm: f64,
    pub out_dir: PathBuf,
    pub naming: FileNaming,
    pub format: Format,
    /// Film stock and roll of the next scans (stored in their sidecars).
    pub film_stock: String,
    pub roll: String,
    pub film_kind: FilmKind,
    pub grayscale: bool,
    pub proc: ProcessSettings,
    pub enables: ToolEnables,
    pub crop: CropSettings,
    pub brush: BrushSettings,
    pub prefs: Prefs,
    /// Expanded palettes in the tool chest, by palette index.
    pub expanded: Vec<bool>,
    /// User settings (Settings menu → Set User Settings).
    pub user_settings: Option<Box<GuiSettings>>,
}

impl Default for GuiSettings {
    fn default() -> Self {
        GuiSettings {
            dpi: 2900,
            bits16: true,
            ae: AutoExposure::Smart,
            exposure: Exposure::default(),
            analog_ev: [0.0; 4],
            passes: 1,
            hdr_ev: 0.0,
            hw_samples: 1,
            offset_mm: 0.0,
            out_dir: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join("Pictures")
                .join("OpenCoolScan"),
            naming: FileNaming::default(),
            format: Format::Tiff16,
            film_stock: String::new(),
            roll: String::new(),
            film_kind: FilmKind::NegColor,
            grayscale: false,
            // 35 mm frames are read upright by the LS-40: turn them landscape by default
            proc: ProcessSettings {
                film: FilmType::ColorNegative,
                rotate: 3,
                ..Default::default()
            },
            enables: ToolEnables::default(),
            crop: CropSettings::default(),
            brush: BrushSettings::default(),
            prefs: Prefs::default(),
            expanded: vec![],
            user_settings: None,
        }
    }
}

impl GuiSettings {
    /// The scan-window settings only (what "Save Settings" stores), without
    /// preferences, palette layout or nested user settings.
    pub fn scan_settings(&self) -> GuiSettings {
        GuiSettings {
            prefs: Prefs::default(),
            expanded: vec![],
            user_settings: None,
            ..self.clone()
        }
    }

    /// A new film or a new session starts from the user's settings if it set some
    /// (Settings > Set User Settings), else from the defaults (landscape, nothing
    /// adjusted): the frame settings of the palette go back, the scan-wide ones (output
    /// folder, naming, resolution), the preferences and the layout stay.
    pub fn reset_frame_settings(&mut self) {
        let base = self.user_settings.as_deref().cloned().unwrap_or_default();
        let mut fs = FrameSettings::of(&base);
        fs.hdr_ev = 0.0;
        fs.store(self);
    }

    /// Replace the scan-window settings, keeping preferences, layout and the HDR of the
    /// frame shown (chosen frame by frame, never loaded).
    pub fn apply_scan_settings(&mut self, s: &GuiSettings) {
        let prefs = self.prefs.clone();
        let expanded = self.expanded.clone();
        let user = self.user_settings.take();
        let hdr_ev = self.hdr_ev;
        *self = s.clone();
        self.prefs = prefs;
        self.expanded = expanded;
        self.user_settings = user;
        self.hdr_ev = hdr_ev;
    }
}

/// The settings of one frame of the strip: the part of the scan window that belongs to
/// the frame shown, as opposed to the settings of the whole scan (resolution, passes,
/// bit depth, output folder and naming, film stock...).
#[derive(Debug, Clone, PartialEq)]
pub struct FrameSettings {
    /// The tool palette and its on/off switches, the film type and colour model menus.
    pub edit: Develop,
    /// Exposure metering used when auto exposure is on.
    pub ae: AutoExposure,
    pub exposure: Exposure,
    /// Analog gain in EV: master, red, green, blue.
    pub analog_ev: [f32; 4],
    /// HDR: EV step of the exposure bracket; 0 = a single exposure.
    pub hdr_ev: f32,
    /// The Crop palette (output resolution, scale, ratio).
    pub crop: CropSettings,
}

impl FrameSettings {
    /// The frame settings shown in the scan window.
    pub fn of(st: &GuiSettings) -> FrameSettings {
        FrameSettings {
            edit: Develop {
                proc: st.proc.clone(),
                enables: st.enables,
                film_kind: st.film_kind,
                grayscale: st.grayscale,
            },
            ae: st.ae,
            exposure: st.exposure,
            analog_ev: st.analog_ev,
            hdr_ev: st.hdr_ev,
            crop: st.crop.clone(),
        }
    }

    /// Show these frame settings in the scan window, leaving the scan-wide ones alone.
    pub fn store(&self, st: &mut GuiSettings) {
        st.proc = self.edit.proc.clone();
        st.enables = self.edit.enables;
        st.film_kind = self.edit.film_kind;
        st.grayscale = self.edit.grayscale;
        st.ae = self.ae;
        st.exposure = self.exposure;
        st.analog_ev = self.analog_ev;
        st.hdr_ev = self.hdr_ev;
        st.crop = self.crop.clone();
    }
}

fn enabled() -> bool {
    std::env::var_os("OCS_NO_SETTINGS").is_none()
}

pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("opencoolscan")
}

pub fn path() -> PathBuf {
    config_dir().join("settings.json")
}

/// Folder holding the named settings of the Settings menu ("Saved Settings").
pub fn saved_dir() -> PathBuf {
    config_dir().join("saved")
}

pub fn load() -> GuiSettings {
    if !enabled() {
        return GuiSettings::default();
    }
    match std::fs::read_to_string(path()) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
            log::warn!("ignoring unreadable settings {}: {e}", path().display());
            GuiSettings::default()
        }),
        Err(_) => GuiSettings::default(),
    }
}

/// Serialise; the caller compares with the last saved text to avoid needless writes.
pub fn to_json(s: &GuiSettings) -> String {
    serde_json::to_string_pretty(s).unwrap_or_default()
}

pub fn save_json(json: &str) {
    if !enabled() {
        return;
    }
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&p, json) {
        log::warn!("cannot save settings to {}: {e}", p.display());
    }
}

/// Names of the settings saved with "Save Settings...", sorted.
pub fn saved_names() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(saved_dir())
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter_map(|e| {
                    e.path()
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .map(String::from)
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

pub fn save_named(name: &str, s: &GuiSettings) -> std::io::Result<()> {
    std::fs::create_dir_all(saved_dir())?;
    std::fs::write(
        saved_dir().join(format!("{name}.json")),
        to_json(&s.scan_settings()),
    )
}

pub fn load_file(p: &std::path::Path) -> Option<GuiSettings> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

pub fn load_named(name: &str) -> Option<GuiSettings> {
    load_file(&saved_dir().join(format!("{name}.json")))
}

pub fn delete_named(name: &str) {
    let _ = std::fs::remove_file(saved_dir().join(format!("{name}.json")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_tolerant_of_missing_fields() {
        let mut s = GuiSettings::default();
        s.dpi = 1450;
        s.proc.unscratch = 0.5;
        s.prefs.single.close_and_eject = true;
        let j = to_json(&s);
        let back: GuiSettings = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        // older files with fewer fields still load
        let partial: GuiSettings =
            serde_json::from_str(r#"{"dpi": 725, "basename": "x"}"#).unwrap();
        assert_eq!(partial.dpi, 725);
        assert_eq!(partial.naming.prefix, "scan");
        assert!(!partial.prefs.single.close_and_eject);
        assert_eq!(partial.prefs.raw_folder, "raw");
    }

    #[test]
    fn file_names_follow_the_naming_options() {
        let n = FileNaming {
            prefix: "roll1-".into(),
            suffix: "_v".into(),
            digits: 4,
            next_index: 7,
        };
        assert_eq!(n.name(7, "tif"), "roll1-0007_v.tif");
    }

    #[test]
    fn film_menus_map_to_pipeline_film_types() {
        assert_eq!(film_type(FilmKind::Positive, false), FilmType::Positive);
        assert_eq!(film_type(FilmKind::Positive, true), FilmType::BwPositive);
        assert_eq!(
            film_type(FilmKind::NegColor, false),
            FilmType::ColorNegative
        );
        assert_eq!(film_type(FilmKind::NegMono, false), FilmType::BwNegative);
    }

    #[test]
    fn aspect_ratios_follow_orientation() {
        assert_eq!(Aspect::Free.ratio(0.66, (3.0, 2.0), false), None);
        assert_eq!(Aspect::R3x2.ratio(0.66, (3.0, 2.0), false), Some(1.5));
        assert_eq!(Aspect::R3x2.ratio(0.66, (3.0, 2.0), true), Some(2.0 / 3.0));
        assert_eq!(Aspect::Original.ratio(0.66, (3.0, 2.0), true), Some(0.66));
        assert_eq!(Aspect::Custom.ratio(1.0, (10.0, 8.0), false), Some(1.25));
    }

    #[test]
    fn frame_settings_go_back_into_the_scan_window_unchanged() {
        // a frame set up with something other than the defaults in every per-frame field
        let mut st = GuiSettings::default();
        st.proc.curve.points = vec![(0.0, 0.0), (0.5, 0.7), (1.0, 1.0)];
        st.proc.shadows_highlights.shadows.amount = 0.4;
        st.proc.rotate = 1;
        st.enables.curves = false;
        st.enables.ice = true;
        st.film_kind = FilmKind::Positive;
        st.grayscale = true;
        st.ae = AutoExposure::WhiteBalance;
        st.exposure.r = 1300.0;
        st.analog_ev = [0.5, -0.2, 0.1, 0.3];
        st.hdr_ev = 1.5;
        st.crop.resolution = 300.0;
        st.crop.scale = 250.0;
        st.crop.aspect = Aspect::R3x2;
        let f = FrameSettings::of(&st);

        // stored into a window showing another frame, with other scan-wide settings
        let mut other = GuiSettings {
            dpi: 966,
            passes: 4,
            out_dir: PathBuf::from("/elsewhere"),
            film_stock: "HP5".into(),
            ..Default::default()
        };
        other.prefs.preview_gamma = 1.8;
        f.store(&mut other);
        let mut expected = st.clone();
        expected.dpi = 966;
        expected.passes = 4;
        expected.out_dir = PathBuf::from("/elsewhere");
        expected.film_stock = "HP5".into();
        expected.prefs.preview_gamma = 1.8;
        assert_eq!(other, expected);

        // and stored back where they were taken from, they change nothing
        let mut same = st.clone();
        f.store(&mut same);
        assert_eq!(same, st);
    }

    #[test]
    fn hdr_is_never_restored_from_saved_settings() {
        // left on when the app quit, or when the settings were saved: it starts off
        let mut s = GuiSettings::default();
        s.hdr_ev = 2.0;
        s.user_settings = Some(Box::new(s.scan_settings()));
        let back: GuiSettings = serde_json::from_str(&to_json(&s)).unwrap();
        assert_eq!(back.hdr_ev, 0.0);
        assert_eq!(back.user_settings.unwrap().hdr_ev, 0.0);
        let old: GuiSettings = serde_json::from_str(r#"{"hdr_ev": 1.5}"#).unwrap();
        assert_eq!(old.hdr_ev, 0.0, "older files that kept it");

        // loading or resetting settings leaves the shown frame's HDR as it is
        let mut st = GuiSettings {
            hdr_ev: 1.0,
            ..Default::default()
        };
        let loaded = GuiSettings {
            hdr_ev: 2.0,
            dpi: 966,
            ..Default::default()
        };
        st.apply_scan_settings(&loaded);
        assert_eq!(st.dpi, 966);
        assert_eq!(st.hdr_ev, 1.0);
        st.hdr_ev = 0.0;
        st.apply_scan_settings(&loaded);
        assert_eq!(st.hdr_ev, 0.0);
    }

    #[test]
    fn a_new_film_starts_from_landscape_and_unadjusted_settings() {
        let mut st = GuiSettings::default();
        st.proc.rotate = 0;
        st.proc.flip = true;
        st.proc.curve.points = vec![(0.0, 0.0), (0.5, 0.7), (1.0, 1.0)];
        st.analog_ev = [0.5, 0.0, 0.0, 0.0];
        st.hdr_ev = 1.0;
        st.dpi = 966;
        st.reset_frame_settings();
        assert_eq!(FrameSettings::of(&st), FrameSettings::of(&GuiSettings::default()));
        assert_eq!(st.proc.rotate, 3);
        assert_eq!(st.dpi, 966);

        // the user's own settings are the baseline when it set some
        let mut mine = GuiSettings::default();
        mine.proc.rotate = 1;
        st.user_settings = Some(Box::new(mine));
        st.reset_frame_settings();
        assert_eq!(st.proc.rotate, 1);
    }

    #[test]
    fn scan_settings_leave_preferences_alone() {
        let mut a = GuiSettings::default();
        a.prefs.preview_gamma = 1.8;
        let mut b = GuiSettings::default();
        b.dpi = 966;
        a.apply_scan_settings(&b);
        assert_eq!(a.dpi, 966);
        assert_eq!(a.prefs.preview_gamma, 1.8);
    }
}
