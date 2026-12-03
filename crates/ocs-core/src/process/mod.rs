//! Image processing pipeline (everything Nikon Scan does after the scanner).

pub mod dust;
pub mod enhance;
pub mod film;
pub mod frames;
pub mod planes;
pub mod register;
pub mod scratch;

use crate::image::RawImage;
pub use dust::{DustParams, DustReport};
pub use enhance::Curve;
pub use film::FilmType;
pub use planes::Planes;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum DustMode {
    #[default]
    Off,
    Fine,
    Normal,
    Strong,
}

impl DustMode {
    pub const ALL: [DustMode; 4] = [
        DustMode::Off,
        DustMode::Fine,
        DustMode::Normal,
        DustMode::Strong,
    ];
    pub fn label(&self) -> &'static str {
        match self {
            DustMode::Off => "Off",
            DustMode::Fine => "Fine",
            DustMode::Normal => "Normal",
            DustMode::Strong => "Strong",
        }
    }
    pub fn params(&self, dpi: u32) -> Option<DustParams> {
        match self {
            DustMode::Off => None,
            DustMode::Fine => Some(DustParams::fine(dpi)),
            DustMode::Normal => Some(DustParams::normal(dpi)),
            DustMode::Strong => Some(DustParams::strong(dpi)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ProcessSettings {
    pub film: FilmType,
    /// The scanner was told to invert (hardware negative mode).
    pub hw_inverted: bool,
    pub dust: DustMode,
    /// Allow IR cleaning on B&W film (only safe for chromogenic C-41 B&W such as XP2).
    pub dust_on_bw: bool,
    /// Auto levels clip fraction (0 = no auto levels) for positives.
    pub auto_levels: f32,
    /// Fixed film base (orange mask) transmission for negatives, None = auto.
    pub film_base: Option<[f32; 3]>,
    /// Clip fraction used when normalising negatives.
    pub negative_clip: f32,
    /// Fraction of the densest negative areas (highlights) clipped to white.
    pub negative_white_clip: f32,
    /// ROC-like colour restoration 0..1.
    pub restore_colors: f32,
    /// Software scratch removal strength 0..1 (0 = off). Works without infrared,
    /// so it is the tool for silver B&W film and old scans.
    pub unscratch: f32,
    pub scratch_polarity: scratch::Polarity,
    /// Also remove small dust spots without infrared.
    pub despot: bool,
    /// GEM-like grain reduction 0..1.
    pub grain: f32,
    /// DEE-like shadow lift / highlight compression 0..1.
    pub shadows: f32,
    pub highlights: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub gamma: f32,
    pub saturation: f32,
    pub curve: Curve,
    /// Per-channel curves (R, G, B), applied after the master curve.
    pub channel_curves: [Curve; 3],
    /// Colour balance per channel (R, G, B), -1..1 (Nikon's ±100), 0 = neutral.
    pub color_balance: [f32; 3],
    /// LCH editor: lightness curve, chroma curve (input → output chroma) and hue curve
    /// (input hue → output hue, both 0..1 = 0..360°).
    pub lch: enhance::Lch,
    /// Unsharp mask amount (0 = off), radius in pixels, threshold.
    pub sharpen: f32,
    pub sharpen_radius: f32,
    pub sharpen_threshold: f32,
    /// Rotation in quarter turns clockwise, horizontal flip.
    pub rotate: u8,
    pub flip: bool,
    /// Keep the (cleaned) IR channel as a 4th channel in the output.
    pub keep_ir: bool,
}

impl Default for ProcessSettings {
    fn default() -> Self {
        ProcessSettings {
            film: FilmType::Positive,
            hw_inverted: false,
            dust: DustMode::Off,
            dust_on_bw: false,
            auto_levels: 0.0005,
            film_base: None,
            negative_clip: 0.005,
            negative_white_clip: 0.015,
            restore_colors: 0.0,
            unscratch: 0.0,
            scratch_polarity: scratch::Polarity::Both,
            despot: false,
            grain: 0.0,
            shadows: 0.0,
            highlights: 0.0,
            brightness: 0.0,
            contrast: 0.0,
            gamma: 1.0,
            saturation: 1.0,
            curve: Curve::default(),
            channel_curves: Default::default(),
            color_balance: [0.0; 3],
            lch: Default::default(),
            sharpen: 0.0,
            sharpen_radius: 1.0,
            sharpen_threshold: 0.01,
            rotate: 0,
            flip: false,
            keep_ir: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProcessReport {
    pub dust: Option<DustReport>,
    pub scratches: Option<scratch::ScratchReport>,
    pub film_base: Option<[f32; 3]>,
    pub warnings: Vec<String>,
}

/// Run the full pipeline on a raw scan. Output is 16-bit sRGB (or gray for B&W).
pub fn process(raw: &RawImage, s: &ProcessSettings) -> (RawImage, ProcessReport) {
    let mut rep = ProcessReport::default();
    let mut p = Planes::from_raw(raw);
    let nc_vis = p.channels().min(3);

    // Back to linear transmission if the scanner inverted.
    if s.hw_inverted {
        for c in 0..nc_vis {
            p.c[c].iter_mut().for_each(|v| *v = 1.0 - *v);
        }
    }

    // 1. infrared dust removal
    if let Some(params) = s.dust.params(raw.res_x) {
        if !raw.has_ir() {
            rep.warnings
                .push("dust removal requested but the scan has no infrared channel".into());
        } else if s.film.is_bw() && !s.dust_on_bw {
            rep.warnings.push(
                "dust removal skipped: silver B&W film is opaque in infrared (enable 'dust on B&W' for chromogenic film)"
                    .into(),
            );
        } else {
            rep.dust = Some(dust::remove_dust(&mut p, &params, false));
        }
    }
    let ir = if p.channels() == 4 {
        Some(p.c.pop().unwrap())
    } else {
        None
    };

    // 2. film rendering → linear positive
    match s.film {
        FilmType::ColorNegative | FilmType::BwNegative => {
            let base = s.film_base.unwrap_or_else(|| film::estimate_base(&p));
            rep.film_base = Some(base);
            film::invert_negative(
                &mut p,
                Some(base),
                s.negative_clip,
                s.negative_white_clip,
                s.film == FilmType::BwNegative,
            );
        }
        FilmType::Positive | FilmType::BwPositive => {
            if s.auto_levels > 0.0 {
                film::auto_levels(&mut p, s.auto_levels, false);
            }
        }
    }
    film::encode_srgb(&mut p);

    // 3. B&W → single channel
    if s.film.is_bw() && p.channels() >= 3 {
        p = film::to_gray(&p);
    }

    // 4. software scratch / spot removal (on the rendered positive, before grain reduction
    //    and sharpening; scratches run along the film = image Y before rotation)
    if s.unscratch > 0.0 || s.despot {
        let mut sp = scratch::ScratchParams::for_dpi(raw.res_x, s.unscratch);
        sp.polarity = s.scratch_polarity;
        if s.unscratch <= 0.0 {
            sp.sensitivity = f32::INFINITY; // spots only
        }
        if !s.despot {
            sp.spot_size = 0;
        }
        let (r, _) = scratch::remove_scratches(&mut p, &sp);
        rep.scratches = Some(r);
    }

    // 5. enhancements
    enhance::restore_colors(&mut p, s.restore_colors);
    let grain_sigma = (raw.res_x as f32 / 2900.0 * 2.0).max(1.0);
    enhance::reduce_grain(&mut p, s.grain, grain_sigma);
    enhance::shadow_highlight(&mut p, s.shadows, s.highlights);
    enhance::tone(&mut p, s.brightness, s.contrast, s.gamma, &s.curve);
    enhance::channel_curves(&mut p, &s.channel_curves);
    enhance::color_balance(&mut p, s.color_balance);
    enhance::lch(&mut p, &s.lch);
    enhance::saturation(&mut p, s.saturation);
    enhance::unsharp_mask(&mut p, s.sharpen, s.sharpen_radius, s.sharpen_threshold);

    if s.keep_ir {
        if let Some(ir) = ir {
            p.c.push(ir);
        }
    }
    let mut out = p.to_raw(raw.res_x, raw.res_y);
    if s.rotate % 4 != 0 || s.flip {
        out = out.transform(s.rotate, s.flip);
    }
    (out, rep)
}
