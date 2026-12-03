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

/// Convert raw (non-inverted) negative transmission into a positive, output linear.
///
/// `clip` = fraction of pixels clipped at each end (per channel).
/// `clip_black` / `clip_white` = fraction of picture pixels clipped at each end
/// (Nikon Scan's LS-40 rendering of B&W negatives ≈ 0.5 % / 1.5 %).
pub fn invert_negative(
    img: &mut Planes,
    base: Option<[f32; 3]>,
    clip_black: f32,
    clip_white: f32,
    bw: bool,
) {
    let base = base.unwrap_or_else(|| estimate_base(img));
    let nc = img.channels().min(3);
    let eps = 1e-4f32;
    // density per channel
    let mut dens: Vec<Vec<f32>> = (0..nc)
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
        dens = vec![l.clone(), l.clone(), l];
    }
    let idx = stat_indices(img.width, img.height);
    // Exclude opaque areas (holder) from statistics: transmission < 1.5% of base.
    let idx: Vec<usize> = idx
        .into_iter()
        .filter(|&i| (0..nc).all(|c| img.c[c][i] > base[c] * 0.015))
        .collect();
    for c in 0..nc {
        let d = &dens[c];
        let maxd = idx.iter().map(|&i| d[i]).fold(0.0f32, f32::max).max(1e-3);
        let norm: Vec<f32> = idx.iter().map(|&i| d[i] / maxd).collect();
        let q = quantiles(&norm, &[clip_black, 1.0 - clip_white]);
        let (lo, hi) = (q[0] * maxd, (q[1] * maxd).max(q[0] * maxd + 1e-3));
        // Density maps to log exposure; positive linear light = 10^(k * (D - hi)).
        // k chosen so the density range spans ~2.3 stops of print contrast per unit.
        let range = hi - lo;
        let opaque_d = (1.0f32 / 0.015).log10();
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
        let l = img.luma();
        let q = quantiles(&sample(&l, &idx), &[clip, 1.0 - clip]);
        for c in 0..nc {
            stretch(&mut img.c[c], q[0], q[1]);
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
