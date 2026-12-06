//! Image processing pipeline (everything Nikon Scan does after the scanner).

pub mod dust;
pub mod enhance;
pub mod film;
pub mod frames;
pub mod geometry;
pub mod hdr;
pub mod highlights;
pub mod local;
pub mod planes;
pub mod register;
pub mod scratch;
pub mod shadows;

use rayon::prelude::*;

use crate::image::RawImage;
pub use dust::{DustParams, DustReport};
pub use enhance::Curve;
pub use film::FilmType;
pub use hdr::RawScan;
pub use local::Stroke;
pub use planes::Planes;
pub use shadows::ShadowsHighlights;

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
    /// Shadows/Highlights: local lift of the dark areas, compression of the bright ones.
    pub shadows_highlights: ShadowsHighlights,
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
    /// Straightening angle in degrees, clockwise, about the centre of the scan.
    pub straighten: f32,
    /// Crop `[left, top, right, bottom]`, fractions 0..1 of the straightened scan
    /// (before rotation and flip). `None` = whole picture.
    pub crop: Option<[f32; 4]>,
    /// Keep the (cleaned) IR channel as a 4th channel in the output.
    pub keep_ir: bool,
    /// HDR scans: how much of the exposure fusion is used (0 = the merged exposures
    /// rendered like a single scan, 1 = full fusion of shadows and highlights).
    pub hdr_fusion: f32,
    /// Dodge & burn brush strokes (see [`local`]).
    pub local: Vec<Stroke>,
    /// Resolution (dpi) of the final scan when the picture processed is a preview of it
    /// at another resolution: the Shadows/Highlights radii are in pixels of the final
    /// scan. `None`: the picture is the final scan. Not a setting: never saved.
    #[serde(skip)]
    pub final_res: Option<u32>,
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
            shadows_highlights: ShadowsHighlights::default(),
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
            straighten: 0.0,
            crop: None,
            keep_ir: false,
            hdr_fusion: 1.0,
            local: vec![],
            final_res: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProcessReport {
    pub dust: Option<DustReport>,
    pub scratches: Option<scratch::ScratchReport>,
    pub film_base: Option<[f32; 3]>,
    /// Alignment and exposure ratios of an HDR scan.
    pub hdr: Option<hdr::MergeReport>,
    pub warnings: Vec<String>,
}

/// Run the full pipeline on a raw scan. Output is 16-bit sRGB (or gray for B&W).
pub fn process(raw: &RawImage, s: &ProcessSettings) -> (RawImage, ProcessReport) {
    finish(&prepare_exposures(&[raw], &[0.0], s), s)
}

/// Run the full pipeline on a scan, single exposure or HDR bracket.
pub fn process_scan(scan: &RawScan, s: &ProcessSettings) -> (RawImage, ProcessReport) {
    finish(&prepare(scan, s), s)
}

/// Film rendering measured on the metered exposure (local adjustments excluded, so that
/// painting never moves the black and white points of the whole picture).
fn measure_film(
    reference: &Planes,
    s: &ProcessSettings,
    rep: &mut ProcessReport,
) -> film::FilmRender {
    match s.film {
        FilmType::ColorNegative | FilmType::BwNegative => {
            let base = s
                .film_base
                .unwrap_or_else(|| film::estimate_base(reference));
            rep.film_base = Some(base);
            film::FilmRender::Negative(film::negative_params(
                reference,
                Some(base),
                s.negative_clip,
                s.negative_white_clip,
                s.film == FilmType::BwNegative,
            ))
        }
        FilmType::Positive | FilmType::BwPositive => {
            if s.auto_levels > 0.0 {
                let (lo, hi) = film::levels_params(reference, s.auto_levels);
                film::FilmRender::Positive { lo, hi }
            } else {
                film::FilmRender::Positive { lo: 0.0, hi: 1.0 }
            }
        }
    }
}

/// The settings [`prepare`] depends on: while they do not change, a [`Prepared`] scan
/// can be finished again with any other settings (tone, colour, dodge & burn...).
#[derive(Debug, Clone, PartialEq)]
pub struct PrepareKey {
    film: FilmType,
    hw_inverted: bool,
    dust: DustMode,
    dust_on_bw: bool,
    auto_levels: f32,
    film_base: Option<[f32; 3]>,
    negative_clip: f32,
    negative_white_clip: f32,
}

impl PrepareKey {
    pub fn of(s: &ProcessSettings) -> Self {
        PrepareKey {
            film: s.film,
            hw_inverted: s.hw_inverted,
            dust: s.dust,
            dust_on_bw: s.dust_on_bw,
            auto_levels: s.auto_levels,
            film_base: s.film_base,
            negative_clip: s.negative_clip,
            negative_white_clip: s.negative_white_clip,
        }
    }
}

/// A scan made ready for rendering: exposures merged, infrared dust removed, film
/// rendering measured. Everything after that ([`finish`]) is cheap to redo.
pub struct Prepared {
    pub key: PrepareKey,
    /// Linear transmission (visible channels), in the darkest exposure's scale.
    planes: Planes,
    ir: Option<Vec<f32>>,
    to_base: f32,
    ev: Vec<f32>,
    film_render: film::FilmRender,
    /// HDR: the planes reduced to the fusion weights' pyramid level.
    small: Option<Planes>,
    res: (u32, u32),
    report: ProcessReport,
}

impl Prepared {
    pub fn width(&self) -> usize {
        self.planes.width
    }
    pub fn height(&self) -> usize {
        self.planes.height
    }
}

pub fn prepare(scan: &RawScan, s: &ProcessSettings) -> Prepared {
    let exps: Vec<&RawImage> = scan.exposures.iter().collect();
    prepare_exposures(&exps, &scan.ev, s)
}

fn prepare_exposures(exps: &[&RawImage], ev: &[f32], s: &ProcessSettings) -> Prepared {
    let mut rep = ProcessReport::default();
    let bi = hdr::base_index(ev);
    let raw = exps[bi];
    let to_planes = |r: &RawImage| {
        let mut p = Planes::from_raw(r);
        // Back to linear transmission if the scanner inverted.
        if s.hw_inverted {
            for c in 0..p.channels().min(3) {
                p.c[c].iter_mut().for_each(|v| *v = 1.0 - *v);
            }
        }
        p
    };

    // 0. HDR: merge the exposures into one unclipped transmission map
    let (mut p, to_base) = if exps.len() > 1 {
        let m = hdr::merge(exps.iter().map(|r| to_planes(r)).collect(), ev);
        rep.hdr = Some(m.report);
        (m.planes, m.to_base)
    } else {
        (to_planes(raw), 1.0)
    };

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

    // 2. film rendering → positive, display encoded. Every exposure (real or rebuilt
    //    from the merged data) is rendered with the metered exposure's film rendering.
    let film_render = if to_base != 1.0 {
        let mut r = p.clone();
        r.c.iter_mut()
            .for_each(|c| c.par_iter_mut().for_each(|v| *v *= to_base));
        measure_film(&r, s, &mut rep)
    } else {
        measure_film(&p, s, &mut rep)
    };
    let small = (exps.len() > 1).then(|| hdr::reduce(&p, hdr::weight_level(p.width, p.height)));
    Prepared {
        key: PrepareKey::of(s),
        small,
        planes: p,
        ir,
        to_base,
        ev: if exps.len() > 1 {
            ev.to_vec()
        } else {
            vec![0.0]
        },
        film_render,
        res: (raw.res_x, raw.res_y),
        report: rep,
    }
}

/// Render a [`Prepared`] scan with the settings: exposure fusion, dodge & burn, then the
/// enhancements, rotation and output encoding. `s` should match the preparation's
/// [`PrepareKey`] (the film settings), the rest may differ.
pub fn finish(pre: &Prepared, s: &ProcessSettings) -> (RawImage, ProcessReport) {
    finish_cancellable(pre, s, &|| false).expect("not cancelled")
}

/// [`finish`] that gives up (`None`) as soon as `cancel` answers true (it is asked
/// between the expensive steps).
pub fn finish_cancellable(
    pre: &Prepared,
    s: &ProcessSettings,
    cancel: &dyn Fn() -> bool,
) -> Option<(RawImage, ProcessReport)> {
    let mut rep = pre.report.clone();
    let (p, to_base, ev, film_render) = (&pre.planes, pre.to_base, &pre.ev, &pre.film_render);
    let (w, h) = (p.width, p.height);
    let ir = pre.ir.clone();
    let (res_x, res_y) = pre.res;

    // dodge & burn: exposure change of the picture's light (see `FilmRender::render`)
    let local = local::ev_map(&s.local, w, h);
    let bw = s.film.is_bw();
    let render = |ev_k: f32, with_local: bool| -> Planes {
        let gain = to_base * 2f32.powf(ev_k);
        let m = local.as_deref().filter(|_| with_local);
        let q = film_render.render(p, gain, m);
        // 3. B&W → single channel
        if bw && q.channels() >= 3 {
            film::to_gray(&q)
        } else {
            q
        }
    };
    let p0 = p; // the scan (linear transmission), before `p` becomes the rendering
    let mut p = if ev.len() > 1 && s.hdr_fusion > 0.0 {
        // exposure fusion: the weights come from how each exposure looks without the
        // local adjustments, so dodging and burning are not "corrected" by the fusion
        let evs = hdr::fusion_evs(ev);
        let wl = hdr::weight_level(w, h);
        let small = pre.small.as_ref().filter(|q| q.width < w || wl == 0);
        let weights: Vec<Vec<f32>> = evs
            .iter()
            .map(|&e| {
                let gain = to_base * 2f32.powf(e);
                let mut plain = film_render.render(small.unwrap_or(p), gain, None);
                if bw && plain.channels() >= 3 {
                    plain = film::to_gray(&plain);
                }
                hdr::fusion_weight(&plain, e)
            })
            .collect();
        // exposures that matter nowhere are not rendered at all
        let keep = hdr::significant(&weights, 0.004);
        let mut fused = hdr::fuse(
            keep.len(),
            w,
            h,
            wl,
            &|j| (weights[keep[j]].clone(), render(evs[keep[j]], true)),
            cancel,
        )?;
        // partial strength: blend with the metered exposure's rendering
        if s.hdr_fusion < 1.0 {
            let base = render(0.0, true);
            let a = s.hdr_fusion.max(0.0);
            for (f, b) in fused.c.iter_mut().zip(&base.c) {
                f.par_iter_mut()
                    .zip(b.par_iter())
                    .for_each(|(f, &b)| *f = b + (*f - b) * a);
            }
        }
        fused
    } else {
        render(0.0, true)
    };

    // Shadows/Highlights, first step: what the rendering clips beyond white (or crushes
    // below black) brought back from the unclipped rendering of the scan
    let sh = &s.shadows_highlights;
    if sh.shadows.amount > 0.0 || sh.highlights.amount > 0.0 {
        let mut u = film_render.render_ex(p0, to_base, local.as_deref(), true);
        if bw && u.channels() >= 3 {
            u = film::to_gray(&u);
        }
        shadows::recover_clipped(&mut p, &u, sh);
    }

    if cancel() {
        return None;
    }
    // 4. software scratch / spot removal (on the rendered positive, before grain reduction
    //    and sharpening; scratches run along the film = image Y before rotation)
    if s.unscratch > 0.0 || s.despot {
        let mut sp = scratch::ScratchParams::for_dpi(res_x, s.unscratch);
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
    let grain_sigma = (res_x as f32 / 2900.0 * 2.0).max(1.0);
    enhance::reduce_grain(&mut p, s.grain, grain_sigma);
    let sh_scale = s.final_res.map_or(1.0, |f| res_x as f32 / f.max(1) as f32);
    shadows::apply(&mut p, &s.shadows_highlights, sh_scale);
    enhance::tone(&mut p, s.brightness, s.contrast, s.gamma, &s.curve);
    enhance::channel_curves(&mut p, &s.channel_curves);
    enhance::color_balance(&mut p, s.color_balance);
    highlights::clarity(&mut p, sh.highlight_clarity, res_x);
    enhance::lch(&mut p, &s.lch);
    enhance::saturation(&mut p, s.saturation);
    enhance::unsharp_mask(&mut p, s.sharpen, s.sharpen_radius, s.sharpen_threshold);

    if s.keep_ir {
        if let Some(ir) = ir {
            p.c.push(ir);
        }
    }
    let mut out = p.to_raw(res_x, res_y);
    if s.straighten != 0.0 || s.crop.is_some() {
        out = geometry::straighten_crop(&out, s.straighten, s.crop);
    }
    if s.rotate % 4 != 0 || s.flip {
        out = out.transform(s.rotate, s.flip);
    }
    Some((out, rep))
}
