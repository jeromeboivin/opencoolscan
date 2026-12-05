//! Film rendering: linear scanner data → viewable positive.
//!
//! * Slides (positive): linear → optional per-channel levels → sRGB gamma.
//! * Colour negatives: either the scanner already inverted them and balanced the
//!   orange mask through per-channel analog exposure (Nikon's method, `hw` path),
//!   or we receive raw transmission and convert in the density domain:
//!   `D = log10(base / T)`, which turns the orange mask into a per-channel
//!   offset; each channel is then normalised between its own black/white points.
//! * B&W negatives: same as colour negative on the luminance only.

use rayon::prelude::*;

use super::planes::{quantile, quantiles, Planes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum FilmType {
    #[default]
    Positive,
    ColorNegative,
    BwNegative,
    BwPositive,
}

impl FilmType {
    pub fn is_negative(&self) -> bool {
        matches!(self, FilmType::ColorNegative | FilmType::BwNegative)
    }
    pub fn is_bw(&self) -> bool {
        matches!(self, FilmType::BwNegative | FilmType::BwPositive)
    }
    pub fn label(&self) -> &'static str {
        match self {
            FilmType::Positive => "Positive (slide)",
            FilmType::ColorNegative => "Colour negative",
            FilmType::BwNegative => "B&W negative",
            FilmType::BwPositive => "B&W positive",
        }
    }
    pub const ALL: [FilmType; 4] = [
        FilmType::Positive,
        FilmType::ColorNegative,
        FilmType::BwNegative,
        FilmType::BwPositive,
    ];
}

#[inline]
pub fn srgb_oetf(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
pub fn srgb_eotf(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Sample pixel indices used for statistics: the inner part of the image (borders
/// usually contain film holder, sprockets or mount), subsampled to ~250k pixels.
pub fn stat_indices(w: usize, h: usize) -> Vec<usize> {
    let (ix, iy) = (w / 12, h / 12);
    let (x0, x1, y0, y1) = (ix, w - ix, iy, h - iy);
    let n = (x1 - x0) * (y1 - y0);
    let step = ((n as f64 / 250_000.0).sqrt().floor() as usize).max(1);
    let mut v = Vec::with_capacity(n / (step * step) + 1);
    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            v.push(y * w + x);
            x += step;
        }
        y += step;
    }
    v
}

fn sample(plane: &[f32], idx: &[usize]) -> Vec<f32> {
    idx.iter().map(|&i| plane[i]).collect()
}

/// Film base (unexposed, orange mask) transmission per channel estimated from the
/// brightest part of the raw negative.
pub fn estimate_base(img: &Planes) -> [f32; 3] {
    let mut b = [1.0f32; 3];
    // Whole image: the clear film between frames is the best base reference.
    for (c, item) in b.iter_mut().enumerate().take(img.channels().min(3)) {
        *item = quantile(&img.c[c], 0.998).max(1e-3);
    }
    b
}

/// How a raw negative is turned into a positive: film base and, per channel, the
/// density range mapped onto black..white. Measured once ([`negative_params`]) and then
/// applied to any exposure of the same frame ([`apply_negative`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NegativeParams {
    pub base: [f32; 3],
    pub lo: [f32; 3],
    pub range: [f32; 3],
    pub bw: bool,
}

/// Film rendering of one frame, measured on a reference exposure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FilmRender {
    /// Positive: linear black/white points (identity when `lo = 0, hi = 1`).
    Positive {
        lo: f32,
        hi: f32,
    },
    Negative(NegativeParams),
}

impl FilmRender {
    /// Apply to linear transmission in place; output linear positive.
    pub fn apply(&self, img: &mut Planes) {
        match self {
            FilmRender::Positive { lo, hi } => {
                let nc = img.channels().min(3);
                for c in 0..nc {
                    stretch(&mut img.c[c], *lo, *hi);
                }
            }
            FilmRender::Negative(n) => apply_negative(img, n),
        }
    }

    /// Render the visible channels of `src` (linear transmission, the film got `gain`
    /// times the light) straight to display-encoded values (what [`FilmRender::apply`]
    /// then [`encode_srgb`] give), in one pass. `local` = per-pixel exposure change in
    /// stops (dodge & burn), applied to the picture's linear light *before* the white
    /// point clips, so burning brings back what lies beyond white and the hue is kept.
    pub fn render(&self, src: &Planes, gain: f32, local: Option<&[f32]>) -> Planes {
        self.render_ex(src, gain, local, false)
    }

    /// [`FilmRender::render`]; with `unclipped`, what lies beyond white and below black is
    /// kept (values above 1 and below 0, display encoded), for the recovery of clipped
    /// data (Shadows/Highlights).
    pub fn render_ex(
        &self,
        src: &Planes,
        gain: f32,
        local: Option<&[f32]>,
        unclipped: bool,
    ) -> Planes {
        let nc = src.channels().min(3);
        let enc = |v: f32| {
            if unclipped {
                encode_unclipped(v)
            } else {
                oetf_lut().encode(v)
            }
        };
        let (w, h) = (src.width, src.height);
        let mut out = Planes::new(w, h, nc);
        let ev_at = |i: usize| local.map_or(0.0, |m| m[i]);
        match self {
            FilmRender::Positive { lo, hi } => {
                let r = (hi - lo).max(1e-4);
                for (c, o) in out.c.iter_mut().enumerate() {
                    let s = &src.c[c];
                    o.par_iter_mut().enumerate().for_each(|(i, o)| {
                        let x = (s[i] * gain - lo) / r;
                        let e = ev_at(i);
                        *o = enc(if e != 0.0 { x * e.exp2() } else { x });
                    });
                }
            }
            FilmRender::Negative(n) => {
                let eps = 1e-4f32;
                let lb = n.base.map(|b| b.log10());
                let opaque_d = (1.0f32 / 0.015).log10() + 0.3;
                let dens =
                    |i: usize, c: usize| (lb[c] - (src.c[c][i] * gain).max(eps).log10()).max(0.0);
                let tone = |d: f32, c: usize, e: f32| {
                    if d > opaque_d {
                        return 0.0;
                    }
                    let t = (d - n.lo[c]) / n.range[c];
                    if e == 0.0 {
                        if unclipped {
                            t
                        } else {
                            t.clamp(0.0, 1.0)
                        }
                    } else {
                        // to linear light (not clipped at white), expose, back
                        let t = if unclipped { t } else { t.max(0.0) };
                        enc(srgb_eotf_unclipped(t) * e.exp2())
                    }
                };
                if n.bw && nc == 3 {
                    let d: Vec<f32> = (0..w * h)
                        .into_par_iter()
                        .map(|i| (dens(i, 0) + dens(i, 1) + dens(i, 2)) / 3.0)
                        .collect();
                    for (c, o) in out.c.iter_mut().enumerate() {
                        o.par_iter_mut()
                            .enumerate()
                            .for_each(|(i, o)| *o = tone(d[i], c, ev_at(i)));
                    }
                } else {
                    for (c, o) in out.c.iter_mut().enumerate() {
                        o.par_iter_mut()
                            .enumerate()
                            .for_each(|(i, o)| *o = tone(dens(i, c), c, ev_at(i)));
                    }
                }
            }
        }
        out
    }
}

/// [`srgb_oetf`] without the clips at 0 and 1 (values beyond white stay above 1, below
/// black below 0, mirrored).
#[inline]
pub fn encode_unclipped(v: f32) -> f32 {
    if v < 0.0 {
        -encode_unclipped(-v)
    } else if v <= 1.0 {
        oetf_lut().encode(v)
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// [`srgb_eotf`] without the clips at 0 and 1 (mirrored below 0).
#[inline]
pub fn srgb_eotf_unclipped(v: f32) -> f32 {
    if v < 0.0 {
        -srgb_eotf_unclipped(-v)
    } else if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Linearly interpolated table of [`srgb_oetf`] (much faster than `powf`).
pub struct OetfLut(Vec<f32>);

const LUT_N: usize = 65536;

impl OetfLut {
    #[inline]
    pub fn encode(&self, v: f32) -> f32 {
        let x = v.clamp(0.0, 1.0) * LUT_N as f32;
        let i = (x as usize).min(LUT_N - 1);
        let f = x - i as f32;
        self.0[i] + (self.0[i + 1] - self.0[i]) * f
    }
}

pub fn oetf_lut() -> &'static OetfLut {
    static LUT: std::sync::OnceLock<OetfLut> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        OetfLut(
            (0..=LUT_N)
                .map(|i| srgb_oetf(i as f32 / LUT_N as f32))
                .collect(),
        )
    })
}

fn densities(img: &Planes, base: &[f32; 3], bw: bool) -> Vec<Vec<f32>> {
    let nc = img.channels().min(3);
    let eps = 1e-4f32;
    let dens: Vec<Vec<f32>> = (0..nc)
        .map(|c| {
            img.c[c]
                .par_iter()
                .map(|&t| (base[c] / t.max(eps)).max(1.0).log10())
                .collect()
        })
        .collect();
    if bw && nc == 3 {
        let l: Vec<f32> = (0..img.len())
            .into_par_iter()
            .map(|i| (dens[0][i] + dens[1][i] + dens[2][i]) / 3.0)
            .collect();
        return vec![l.clone(), l.clone(), l];
    }
    dens
}

/// Measure the negative rendering (see [`invert_negative`]).
pub fn negative_params(
    img: &Planes,
    base: Option<[f32; 3]>,
    clip_black: f32,
    clip_white: f32,
    bw: bool,
) -> NegativeParams {
    let base = base.unwrap_or_else(|| estimate_base(img));
    let nc = img.channels().min(3);
    let dens = densities(img, &base, bw);
    let idx = stat_indices(img.width, img.height);
    // Exclude opaque areas (holder) from statistics: transmission < 1.5% of base.
    let idx: Vec<usize> = idx
        .into_iter()
        .filter(|&i| (0..nc).all(|c| img.c[c][i] > base[c] * 0.015))
        .collect();
    let mut lo = [0.0f32; 3];
    let mut range = [1.0f32; 3];
    for c in 0..nc {
        let d = &dens[c];
        let maxd = idx.iter().map(|&i| d[i]).fold(0.0f32, f32::max).max(1e-3);
        let norm: Vec<f32> = idx.iter().map(|&i| d[i] / maxd).collect();
        let q = quantiles(&norm, &[clip_black, 1.0 - clip_white]);
        let (l, h) = (q[0] * maxd, (q[1] * maxd).max(q[0] * maxd + 1e-3));
        lo[c] = l;
        range[c] = h - l;
    }
    NegativeParams {
        base,
        lo,
        range,
        bw,
    }
}

/// Apply a measured negative rendering; output linear positive.
pub fn apply_negative(img: &mut Planes, n: &NegativeParams) {
    let nc = img.channels().min(3);
    let dens = densities(img, &n.base, n.bw);
    let opaque_d = (1.0f32 / 0.015).log10();
    for (c, d) in dens.iter().enumerate().take(nc) {
        let (lo, range) = (n.lo[c], n.range[c]);
        img.c[c]
            .par_iter_mut()
            .zip(d.par_iter())
            .for_each(|(o, &dv)| {
                // Opaque holder / mount: render black rather than blown-out white.
                if dv > opaque_d + 0.3 {
                    *o = 0.0;
                    return;
                }
                let t = ((dv - lo) / range).clamp(0.0, 1.0);
                // Display value proportional to normalised density (stored linear here, the
                // sRGB encoding at the end of the pipeline turns it back into `t`). Fitted
                // against Nikon Scan's own output for the same LS-40 frame.
                *o = srgb_eotf(t);
            });
    }
}

/// Convert raw (non-inverted) negative transmission into a positive, output linear.
///
/// `clip` = fraction of pixels clipped at each end (per channel).
/// `clip_black` / `clip_white` = fraction of picture pixels clipped at each end
/// (Nikon Scan's LS-40 rendering of B&W negatives ≈ 0.5 % / 1.5 %).
/// Density maps to log exposure: the normalised density is the display value.
pub fn invert_negative(
    img: &mut Planes,
    base: Option<[f32; 3]>,
    clip_black: f32,
    clip_white: f32,
    bw: bool,
) {
    let n = negative_params(img, base, clip_black, clip_white, bw);
    apply_negative(img, &n);
}

/// Black/white points of [`auto_levels`] (luminance based, same for every channel).
pub fn levels_params(img: &Planes, clip: f32) -> (f32, f32) {
    let idx = stat_indices(img.width, img.height);
    let l = img.luma();
    let q = quantiles(&sample(&l, &idx), &[clip, 1.0 - clip]);
    (q[0], q[1])
}

/// Per-channel black/white point stretch on linear data.
pub fn auto_levels(img: &mut Planes, clip: f32, per_channel: bool) {
    let nc = img.channels().min(3);
    let idx = stat_indices(img.width, img.height);
    if per_channel {
        for c in 0..nc {
            let q = quantiles(&sample(&img.c[c], &idx), &[clip, 1.0 - clip]);
            stretch(&mut img.c[c], q[0], q[1]);
        }
    } else {
        let (lo, hi) = levels_params(img, clip);
        for c in 0..nc {
            stretch(&mut img.c[c], lo, hi);
        }
    }
}

fn stretch(v: &mut [f32], lo: f32, hi: f32) {
    let r = (hi - lo).max(1e-4);
    v.par_iter_mut()
        .for_each(|x| *x = ((*x - lo) / r).clamp(0.0, 1.0));
}

/// Encode linear → sRGB (in place, RGB channels only).
pub fn encode_srgb(img: &mut Planes) {
    let nc = img.channels().min(3);
    for c in 0..nc {
        img.c[c].par_iter_mut().for_each(|v| *v = srgb_oetf(*v));
    }
}

/// Collapse to one luminance channel (Rec.709), keeping IR out.
pub fn to_gray(img: &Planes) -> Planes {
    let l = img.luma();
    Planes {
        width: img.width,
        height: img.height,
        c: vec![l],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_pass_render_matches_apply_then_encode() {
        let (w, h) = (64, 48);
        let mut src = Planes::new(w, h, 3);
        for c in 0..3 {
            src.c[c] = (0..w * h)
                .map(|i| 0.002 + 0.9 * ((i * (c + 3)) % 97) as f32 / 97.0)
                .collect();
        }
        for bw in [false, true] {
            for r in [
                FilmRender::Positive { lo: 0.05, hi: 0.8 },
                FilmRender::Negative(negative_params(&src, None, 0.005, 0.015, bw)),
            ] {
                let mut a = src.clone();
                r.apply(&mut a);
                encode_srgb(&mut a);
                let b = r.render(&src, 1.0, None);
                for c in 0..3 {
                    for i in 0..w * h {
                        assert!((a.c[c][i] - b.c[c][i]).abs() < 2e-4, "{r:?} {c} {i}");
                    }
                }
                // one stop of dodge doubles the linear light and keeps the hue
                let ev = vec![1.0f32; w * h];
                let d = r.render(&src, 1.0, Some(&ev));
                for i in (0..w * h).step_by(7) {
                    let lin = |p: &Planes, c: usize| srgb_eotf(p.c[c][i]);
                    let (r0, g0) = (lin(&b, 0), lin(&b, 1));
                    let (r1, g1) = (lin(&d, 0), lin(&d, 1));
                    if r1 < 0.98 && g1 < 0.98 && r0 > 0.01 && g0 > 0.01 {
                        assert!((r1 / r0 - 2.0).abs() < 0.05, "{r:?} {r0} {r1}");
                        assert!((r1 / g1 - r0 / g0).abs() < 0.05 * r0 / g0, "hue {r:?}");
                    }
                }
            }
        }
    }
}
