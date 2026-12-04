//! HDR scanning: the same frame scanned at several exposures (an exposure bracket),
//! merged into one low-noise, unclipped transmission map, then rendered with exposure
//! fusion so that both the shadows and the highlights keep their detail.
//!
//! * [`RawScan`] holds the original exposures: they are always kept, so the picture
//!   can be re-rendered (fusion strength, dodge & burn...) without rescanning.
//! * [`merge`] aligns the exposures on the metered one (the scanner may land a pixel
//!   off between passes), measures the real exposure ratios from the data (the scanner
//!   can clamp an exposure time) and combines them, each value weighted by how much
//!   light it got and how far it is from clipping.
//! * [`fusion_weight`] / [`fuse`]: exposure fusion (Mertens, Kautz & Van Reeth, 2007) of
//!   rendered exposures, blended in a Laplacian pyramid so the transitions are invisible.

use rayon::prelude::*;

use super::planes::{quantile, Planes};
use crate::image::RawImage;

/// A scan as delivered by the scanner: one exposure, or an exposure bracket.
#[derive(Debug, Clone, PartialEq)]
pub struct RawScan {
    /// The exposures, darkest first.
    pub exposures: Vec<RawImage>,
    /// Exposure of each one in EV relative to the metered exposure (0).
    pub ev: Vec<f32>,
}

impl RawScan {
    pub fn single(img: RawImage) -> Self {
        RawScan {
            exposures: vec![img],
            ev: vec![0.0],
        }
    }

    /// An exposure bracket from (EV, image) pairs, in any order.
    pub fn bracket(mut v: Vec<(f32, RawImage)>) -> Self {
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (ev, exposures) = v.into_iter().unzip();
        RawScan { exposures, ev }
    }

    pub fn is_hdr(&self) -> bool {
        self.exposures.len() > 1
    }

    /// Index of the metered exposure (EV closest to 0).
    pub fn base_index(&self) -> usize {
        base_index(&self.ev)
    }

    pub fn base(&self) -> &RawImage {
        &self.exposures[self.base_index()]
    }

    pub fn width(&self) -> u32 {
        self.base().width
    }

    pub fn height(&self) -> u32 {
        self.base().height
    }

    pub fn downsample(&self, f: u32) -> RawScan {
        RawScan {
            exposures: self.exposures.iter().map(|e| e.downsample(f)).collect(),
            ev: self.ev.clone(),
        }
    }

    /// Largest EV step of the bracket (0 for a single exposure).
    pub fn ev_step(&self) -> f32 {
        self.ev.iter().fold(0.0f32, |a, e| a.max(e.abs()))
    }
}

pub fn base_index(ev: &[f32]) -> usize {
    ev.iter()
        .enumerate()
        .min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .map(|(i, _)| i)
        .unwrap_or(0)
}

/// What [`merge`] measured.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MergeReport {
    /// Per exposure: shift (dx, dy) applied to align it on the metered exposure.
    pub shifts: Vec<(i32, i32)>,
    /// Per exposure: measured exposure ratio to the metered one, per channel.
    pub factors: Vec<[f32; 3]>,
}

/// Result of [`merge`]: transmission scaled into 0..1 (the darkest exposure's scale),
/// with the infrared channel of the metered exposure when there is one.
pub struct Merged {
    pub planes: Planes,
    /// Multiply the visible channels by this to get the metered exposure's scale.
    pub to_base: f32,
    pub report: MergeReport,
}

/// Sample positions (central region) used for alignment and ratio measurements.
fn samples(w: usize, h: usize, margin: usize, n: usize) -> Vec<usize> {
    let (x0, x1) = (
        (w / 8).max(margin),
        (w - w / 8).min(w.saturating_sub(margin)),
    );
    let (y0, y1) = (
        (h / 8).max(margin),
        (h - h / 8).min(h.saturating_sub(margin)),
    );
    if x1 <= x0 || y1 <= y0 {
        return vec![];
    }
    let step = ((((x1 - x0) * (y1 - y0)) as f64 / n as f64).sqrt().floor() as usize).max(1);
    let mut v = vec![];
    for y in (y0..y1).step_by(step) {
        for x in (x0..x1).step_by(step) {
            v.push(y * w + x);
        }
    }
    v
}

/// Shift (dx, dy) such that `img(x + dx, y + dy)` matches `reference(x, y)`, `img`
/// being `ratio` times brighter. Only values unclipped and above the noise in both
/// exposures are compared.
pub fn estimate_shift(
    reference: &[f32],
    img: &[f32],
    w: usize,
    h: usize,
    ratio: f32,
    range: i32,
) -> (i32, i32) {
    let r = range.max(0) as usize;
    let lo = 0.01 * (1.0f32).max(1.0 / ratio);
    let hi = 0.9 * (1.0f32).min(1.0 / ratio);
    let idx: Vec<usize> = samples(w, h, r + 1, 60_000)
        .into_iter()
        .filter(|&i| reference[i] > lo && reference[i] < hi)
        .collect();
    if idx.len() < 200 {
        return (0, 0);
    }
    let cands: Vec<(i32, i32)> = (-range..=range)
        .flat_map(|dy| (-range..=range).map(move |dx| (dx, dy)))
        .collect();
    // normalised cross-correlation: insensitive to the actual exposure ratio (the
    // scanner may not give exactly the nominal one)
    let n = idx.len() as f64;
    let (sa, saa) = idx.iter().fold((0.0f64, 0.0f64), |(s, ss), &i| {
        let a = reference[i] as f64;
        (s + a, ss + a * a)
    });
    let var_a = (saa / n - (sa / n).powi(2)).max(1e-20);
    cands
        .into_par_iter()
        .map(|(dx, dy)| {
            let off = dy as isize * w as isize + dx as isize;
            let (mut sb, mut sbb, mut sab) = (0.0f64, 0.0f64, 0.0f64);
            for &i in &idx {
                let a = reference[i] as f64;
                let b = img[(i as isize + off) as usize] as f64;
                sb += b;
                sbb += b * b;
                sab += a * b;
            }
            let var_b = (sbb / n - (sb / n).powi(2)).max(1e-20);
            let cov = sab / n - sa / n * sb / n;
            let ncc = cov / (var_a * var_b).sqrt();
            // prefer no shift on ties (flat images)
            (ncc - 1e-9 * (dx.abs() + dy.abs()) as f64, (dx, dy))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, s)| s)
        .unwrap_or((0, 0))
}

/// Alignment and exposure ratios of a bracket, without merging (for reports).
pub fn measure(scan: &RawScan, hw_inverted: bool) -> MergeReport {
    let planes = scan
        .exposures
        .iter()
        .map(|r| {
            let mut p = Planes::from_raw(r);
            if hw_inverted {
                for c in 0..p.channels().min(3) {
                    p.c[c].iter_mut().for_each(|v| *v = 1.0 - *v);
                }
            }
            p
        })
        .collect();
    merge(planes, &scan.ev).report
}

/// Translate a plane so that `out(x, y) = src(x + dx, y + dy)` (edges repeated).
pub fn shift_plane(src: &[f32], w: usize, h: usize, dx: i32, dy: i32) -> Vec<f32> {
    if dx == 0 && dy == 0 {
        return src.to_vec();
    }
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let sy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
        let s = &src[sy * w..(sy + 1) * w];
        for (x, o) in row.iter_mut().enumerate() {
            *o = s[(x as i32 + dx).clamp(0, w as i32 - 1) as usize];
        }
    });
    out
}

/// Confidence in a raw value: 1 when well below full scale, falling to 0 at clipping.
#[inline]
fn unclipped(v: f32) -> f32 {
    let t = ((0.98 - v) / 0.13).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Measured exposure ratio of `img` to `base` (same channel, aligned), or `nominal`
/// when there is too little usable data or the ratio is not consistent across the
/// picture. The measurement wins over the nominal ratio: the scanner may not give an
/// exposure what was asked (a dense negative already exposed near the limit), and a
/// wrong ratio would distort the tones of the merge.
fn measure_ratio(base: &[f32], img: &[f32], w: usize, h: usize, nominal: f32) -> f32 {
    let mut r: Vec<f32> = samples(w, h, 0, 60_000)
        .into_iter()
        .filter(|&i| {
            let (a, b) = (base[i], img[i]);
            a > 0.02 && a < 0.85 && b > 0.02 && b < 0.85
        })
        .map(|i| img[i] / base[i])
        .collect();
    if r.len() < 500 {
        log::warn!("HDR: too little data to measure an exposure ratio, using {nominal:.2}");
        return nominal;
    }
    let n = r.len();
    let q = |r: &mut Vec<f32>, k: usize| *r.select_nth_unstable_by(k, f32::total_cmp).1;
    let m = q(&mut r, n / 2);
    let lo = q(&mut r, n / 4);
    let hi = q(&mut r, 3 * n / 4);
    if !(m.is_finite() && m > 0.0) || (hi - lo) / m > 0.3 {
        log::warn!(
            "HDR: inconsistent exposure ratio (quartiles {lo:.2} {m:.2} {hi:.2}), using {nominal:.2}"
        );
        return nominal;
    }
    m
}

/// Merge exposures (linear transmission, hardware inversion already undone) into one
/// low-noise, unclipped transmission map. `ev` = nominal exposure of each one.
pub fn merge(mut exps: Vec<Planes>, ev: &[f32]) -> Merged {
    assert!(!exps.is_empty() && exps.len() == ev.len());
    let bi = base_index(ev);
    // same size for all (scans of the same area should match; be safe)
    let w = exps.iter().map(|p| p.width).min().unwrap();
    let h = exps.iter().map(|p| p.height).min().unwrap();
    for p in exps.iter_mut() {
        if p.width != w || p.height != h {
            let pw = p.width;
            for c in p.c.iter_mut() {
                *c = (0..h)
                    .flat_map(|y| c[y * pw..y * pw + w].to_vec())
                    .collect();
            }
            p.width = w;
            p.height = h;
        }
    }
    let nc = exps[bi].channels().min(3);
    let align_c = if nc >= 3 { 1 } else { 0 };
    let mut report = MergeReport::default();
    let mut factors: Vec<[f32; 3]> = vec![[1.0; 3]; exps.len()];
    for k in 0..exps.len() {
        if k == bi {
            report.shifts.push((0, 0));
            continue;
        }
        let nominal = 2f32.powf(ev[k] - ev[bi]);
        let (dx, dy) = estimate_shift(&exps[bi].c[align_c], &exps[k].c[align_c], w, h, nominal, 4);
        report.shifts.push((dx, dy));
        let vis = exps[k].channels().min(3);
        for c in 0..vis {
            exps[k].c[c] = shift_plane(&exps[k].c[c], w, h, dx, dy);
        }
        let f: Vec<f32> = (0..nc)
            .map(|c| measure_ratio(&exps[bi].c[c], &exps[k].c[c], w, h, nominal))
            .collect();
        factors[k][..nc].copy_from_slice(&f);
        if nc == 1 {
            factors[k] = [factors[k][0]; 3];
        }
    }
    for (k, f) in factors.iter().enumerate() {
        let (m, nominal) = ((f[0] + f[1] + f[2]) / 3.0, 2f32.powf(ev[k] - ev[bi]));
        if k != bi && (m / nominal - 1.0).abs() > 0.15 {
            log::warn!(
                "HDR: the {:+.1} EV exposure got {m:.2}x the metered light instead of {nominal:.2}x",
                ev[k] - ev[bi]
            );
        }
    }
    report.factors = factors.clone();
    log::info!(
        "HDR merge: shifts {:?}, exposure ratios {:?}",
        report.shifts,
        report.factors
    );
    // darkest factor per channel: everything is expressed in that scale (0..1)
    let tmin = (0..nc)
        .map(|c| factors.iter().map(|f| f[c]).fold(f32::INFINITY, f32::min))
        .fold(f32::INFINITY, f32::min)
        .max(1e-3);
    let mut out = Planes::new(w, h, nc);
    for c in 0..nc {
        let planes: Vec<&[f32]> = exps.iter().map(|p| p.c[c].as_slice()).collect();
        let t: Vec<f32> = factors.iter().map(|f| f[c]).collect();
        let darkest = (0..t.len()).min_by(|&a, &b| t[a].total_cmp(&t[b])).unwrap();
        out.c[c].par_iter_mut().enumerate().for_each(|(i, o)| {
            let (mut num, mut den) = (0.0f32, 0.0f32);
            for k in 0..planes.len() {
                let v = planes[k][i];
                let conf = unclipped(v);
                num += conf * v;
                den += conf * t[k];
            }
            let r = if den > 1e-6 {
                num / den
            } else {
                planes[darkest][i] / t[darkest]
            };
            *o = (r * tmin).clamp(0.0, 1.0);
        });
    }
    if exps[bi].channels() == 4 {
        out.c.push(std::mem::take(&mut exps[bi].c[3]));
    }
    Merged {
        planes: out,
        to_base: 1.0 / tmin,
        report,
    }
}

// ------------------------------------------------------------------ exposure fusion

/// Exposures (EV) rendered for the fusion: the metered one and, on each side, steps of
/// at most 1 EV up to the bracket's range. They are rebuilt from the merged data, so a
/// highlight is only darkened as much as it needs to keep its detail.
pub fn fusion_evs(ev: &[f32]) -> Vec<f32> {
    let lo = ev.iter().fold(0.0f32, |a, &e| a.min(e));
    let hi = ev.iter().fold(0.0f32, |a, &e| a.max(e));
    let mut v = vec![0.0];
    for end in [lo, hi] {
        let n = end.abs().ceil() as usize;
        for j in 1..=n {
            v.push(end * j as f32 / n as f32);
        }
    }
    v.sort_by(f32::total_cmp);
    v
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fusion weight of an exposure rendered `ev` stops from the metered one (display
/// encoded, 0..1): high where it is neither blown (brightest channel at white) nor
/// crushed (luminance at black), times a steep preference for exposures close to the
/// metered one. So the metered rendering is kept as it is wherever it shows a tone, and
/// the other exposures only fill in where it clips, the closest one that does not.
pub fn fusion_weight(p: &Planes, ev: f32) -> Vec<f32> {
    let n = p.len();
    let nc = p.channels().min(3);
    // 1 EV away weighs 1/1024 of the metered exposure: only clipping hands over
    let prox = (-ev.abs() * 10.0).exp2();
    (0..n)
        .into_par_iter()
        .map(|i| {
            let (mx, l) = if nc >= 3 {
                let (r, g, b) = (p.c[0][i], p.c[1][i], p.c[2][i]);
                (r.max(g).max(b), 0.2126 * r + 0.7152 * g + 0.0722 * b)
            } else {
                (p.c[0][i], p.c[0][i])
            };
            let well = smoothstep(1.0, 0.965, mx) * smoothstep(0.0, 0.02, l);
            well * prox + 1e-6 * prox
        })
        .collect()
}

/// Blur with [1 4 6 4 1]/16 and keep every other pixel.
pub fn pyr_down(src: &[f32], w: usize, h: usize) -> (Vec<f32>, usize, usize) {
    let (w2, h2) = (w.div_ceil(2), h.div_ceil(2));
    const K: [f32; 5] = [1.0 / 16.0, 4.0 / 16.0, 6.0 / 16.0, 4.0 / 16.0, 1.0 / 16.0];
    let mut tmp = vec![0.0f32; w2 * h];
    tmp.par_chunks_mut(w2).enumerate().for_each(|(y, row)| {
        let s = &src[y * w..(y + 1) * w];
        for (x2, o) in row.iter_mut().enumerate() {
            let x = 2 * x2 as isize;
            let mut acc = 0.0;
            for (j, kk) in K.iter().enumerate() {
                acc += kk * s[(x + j as isize - 2).clamp(0, w as isize - 1) as usize];
            }
            *o = acc;
        }
    });
    let mut out = vec![0.0f32; w2 * h2];
    out.par_chunks_mut(w2).enumerate().for_each(|(y2, row)| {
        let y = 2 * y2 as isize;
        for (j, kk) in K.iter().enumerate() {
            let yy = (y + j as isize - 2).clamp(0, h as isize - 1) as usize;
            let s = &tmp[yy * w2..(yy + 1) * w2];
            for (o, v) in row.iter_mut().zip(s) {
                *o += kk * v;
            }
        }
    });
    (out, w2, h2)
}

/// Expand a level to `w × h` (inverse of [`pyr_down`]'s decimation).
fn pyr_up(src: &[f32], w2: usize, h2: usize, w: usize, h: usize) -> Vec<f32> {
    let at = |n: usize, i: isize| i.clamp(0, n as isize - 1) as usize;
    let mut tmp = vec![0.0f32; w * h2];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let s = &src[y * w2..(y + 1) * w2];
        for (x, o) in row.iter_mut().enumerate() {
            let c = (x / 2) as isize;
            *o = if x % 2 == 0 {
                (s[at(w2, c - 1)] + 6.0 * s[at(w2, c)] + s[at(w2, c + 1)]) / 8.0
            } else {
                (s[at(w2, c)] + s[at(w2, c + 1)]) / 2.0
            };
        }
    });
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let c = (y / 2) as isize;
        let r = |k: isize| &tmp[at(h2, k) * w..(at(h2, k) + 1) * w];
        if y % 2 == 0 {
            let (a, b, d) = (r(c - 1), r(c), r(c + 1));
            for x in 0..w {
                row[x] = (a[x] + 6.0 * b[x] + d[x]) / 8.0;
            }
        } else {
            let (a, b) = (r(c), r(c + 1));
            for x in 0..w {
                row[x] = (a[x] + b[x]) / 2.0;
            }
        }
    });
    out
}

pub fn levels_for(w: usize, h: usize) -> usize {
    let mut n = 1;
    let (mut a, mut b) = (w, h);
    while a.min(b) >= 16 && n < 12 {
        a = a.div_ceil(2);
        b = b.div_ceil(2);
        n += 1;
    }
    n
}

fn gaussian_pyramid(src: Vec<f32>, w: usize, h: usize, n: usize) -> Vec<(Vec<f32>, usize, usize)> {
    let mut v = vec![(src, w, h)];
    while v.len() < n {
        let (s, ww, hh) = v.last().unwrap();
        let next = pyr_down(s, *ww, *hh);
        v.push(next);
    }
    v
}

/// Pyramid level the fusion weights are computed at (1/4 size): they are smooth, so
/// each exposure is rendered at full size only once.
pub const WEIGHT_LEVEL: usize = 2;

/// Level of the weights for a `w × h` image (lower for tiny images).
pub fn weight_level(w: usize, h: usize) -> usize {
    WEIGHT_LEVEL.min(levels_for(w, h) - 1)
}

/// Indices of the weight maps that reach `min_share` of the total weight somewhere
/// (always at least the strongest one).
pub fn significant(weights: &[Vec<f32>], min_share: f32) -> Vec<usize> {
    let n = weights.first().map_or(0, |w| w.len());
    let sums: Vec<f32> = (0..n)
        .into_par_iter()
        .map(|i| weights.iter().map(|w| w[i]).sum::<f32>().max(1e-30))
        .collect();
    let share: Vec<f32> = weights
        .iter()
        .map(|w| {
            w.par_iter()
                .zip(sums.par_iter())
                .map(|(a, s)| a / s)
                .reduce(|| 0.0, f32::max)
        })
        .collect();
    let mut keep: Vec<usize> = (0..weights.len())
        .filter(|&k| share[k] >= min_share)
        .collect();
    if keep.is_empty() {
        let best = (0..weights.len())
            .max_by(|&a, &b| share[a].total_cmp(&share[b]))
            .unwrap_or(0);
        keep.push(best);
    }
    keep
}

/// Reduce planes to pyramid level `level` (what [`fuse`] expects the weights at).
pub fn reduce(p: &Planes, level: usize) -> Planes {
    let mut out = p.clone();
    for _ in 0..level {
        let mut size = (out.width, out.height);
        for c in out.c.iter_mut() {
            let (v, w2, h2) = pyr_down(c, out.width, out.height);
            *c = v;
            size = (w2, h2);
        }
        out.width = size.0;
        out.height = size.1;
    }
    out
}

/// Fuse rendered exposures. `exposure(k)` gives the fusion weight of exposure `k` at
/// pyramid level `wl` (from [`fusion_weight`] on how it looks *without* local
/// adjustments, see [`reduce`]) and the exposure to blend at full size (display
/// encoded). The weights are normalised at every pyramid level. Output clamped to 0..1;
/// `None` when `cancel` answered true (checked before each exposure).
pub fn fuse(
    n: usize,
    w: usize,
    h: usize,
    wl: usize,
    exposure: &(dyn Fn(usize) -> (Vec<f32>, Planes) + Sync),
    cancel: &dyn Fn() -> bool,
) -> Option<Planes> {
    assert!(n > 0);
    let levels = levels_for(w, h);
    let wl = wl.min(levels - 1);
    let mut sizes = vec![(w, h)];
    while sizes.len() < levels {
        let (a, b) = *sizes.last().unwrap();
        sizes.push((a.div_ceil(2), b.div_ceil(2)));
    }
    let mut acc: Vec<Vec<(Vec<f32>, usize, usize)>> = vec![];
    let mut wsum: Vec<Vec<f32>> = vec![];
    for k in 0..n {
        if cancel() {
            return None;
        }
        let (wk, img) = exposure(k);
        let (sw, sh) = sizes[wl];
        assert_eq!(wk.len(), sw * sh, "weights at level {wl}");
        // weight pyramid: its own Gaussian pyramid from level wl, expanded below it
        let mut gw = vec![(vec![], 0, 0); wl];
        gw.extend(gaussian_pyramid(wk, sw, sh, levels - wl));
        for l in (0..wl).rev() {
            let (a, b) = sizes[l];
            let (nx, nw, nh) = &gw[l + 1];
            gw[l] = (pyr_up(nx, *nw, *nh, a, b), a, b);
        }
        if acc.is_empty() {
            acc = (0..img.channels())
                .map(|_| {
                    sizes
                        .iter()
                        .map(|&(a, b)| (vec![0.0; a * b], a, b))
                        .collect()
                })
                .collect();
            wsum = sizes.iter().map(|&(a, b)| vec![0.0; a * b]).collect();
        }
        for (s, (g, _, _)) in wsum.iter_mut().zip(&gw) {
            s.par_iter_mut()
                .zip(g.par_iter())
                .for_each(|(s, g)| *s += g);
        }
        for (c, plane) in img.c.into_iter().enumerate().take(acc.len()) {
            let gp = gaussian_pyramid(plane, w, h, levels);
            for l in 0..levels {
                let (g, lw, lh) = &gp[l];
                let wl = &gw[l].0;
                let a = &mut acc[c][l].0;
                if l + 1 < levels {
                    // Laplacian level: this level minus the expanded next one
                    let (nx, nw, nh) = &gp[l + 1];
                    let up = pyr_up(nx, *nw, *nh, *lw, *lh);
                    a.par_iter_mut()
                        .zip(g.par_iter().zip(up.par_iter()).zip(wl.par_iter()))
                        .for_each(|(o, ((&v, &u), &ww))| *o += (v - u) * ww);
                } else {
                    a.par_iter_mut()
                        .zip(g.par_iter().zip(wl.par_iter()))
                        .for_each(|(o, (&v, &ww))| *o += v * ww);
                }
            }
        }
    }
    // normalise, then collapse
    let mut out = Planes::new(w, h, acc.len());
    for (c, mut pyr) in acc.into_iter().enumerate() {
        for ((a, _, _), s) in pyr.iter_mut().zip(&wsum) {
            a.par_iter_mut()
                .zip(s.par_iter())
                .for_each(|(a, &s)| *a /= s.max(1e-30));
        }
        let (mut cur, mut cw, mut ch) = pyr.pop().unwrap();
        while let Some((lap, lw, lh)) = pyr.pop() {
            let up = pyr_up(&cur, cw, ch, lw, lh);
            cur = lap
                .par_iter()
                .zip(up.par_iter())
                .map(|(a, b)| a + b)
                .collect();
            cw = lw;
            ch = lh;
        }
        cur.par_iter_mut().for_each(|v| *v = v.clamp(0.0, 1.0));
        out.c[c] = cur;
    }
    Some(out)
}

/// Median of a plane (diagnostics and tests).
pub fn median(v: &[f32]) -> f32 {
    quantile(v, 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A smooth gradient scene with fine detail, spanning 10 stops of transmission.
    fn scene(w: usize, h: usize) -> Vec<f32> {
        (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                let stops = -10.0 + 10.0 * x / w as f32;
                let detail = 1.0 + 0.15 * ((x * 0.9).sin() * (y * 0.7).cos());
                2f32.powf(stops) * detail * 1.6
            })
            .collect()
    }

    fn expose(t: &[f32], f: f32, w: usize, h: usize, dx: i32, dy: i32) -> Planes {
        let mut p = Planes::new(w, h, 3);
        let shifted = shift_plane(t, w, h, -dx, -dy);
        for c in 0..3 {
            p.c[c] = shifted
                .iter()
                .map(|&v| {
                    // 14-bit quantisation and clipping
                    let q = ((v * f).min(1.0) * 16383.0).round() / 16383.0;
                    q.clamp(0.0, 1.0)
                })
                .collect();
        }
        p
    }

    #[test]
    fn merge_aligns_measures_and_extends_the_range() {
        let (w, h) = (400, 300);
        let t = scene(w, h);
        // the scanner gave the bright exposure 3.6x instead of 4x, one pixel off
        let exps = vec![
            expose(&t, 0.25, w, h, 0, 0),
            expose(&t, 1.0, w, h, 0, 0),
            expose(&t, 3.6, w, h, 1, -2),
        ];
        let m = merge(exps, &[-2.0, 0.0, 2.0]);
        assert_eq!(m.report.shifts[2], (1, -2));
        assert!(
            (m.report.factors[2][1] - 3.6).abs() < 0.1,
            "{:?}",
            m.report.factors
        );
        assert!((m.report.factors[0][1] - 0.25).abs() < 0.02);
        // highlights clipped in the metered exposure are recovered
        let base = m.to_base;
        let i_bright = 150 * w + w - 5;
        let truth = t[i_bright];
        assert!(truth > 1.0);
        let got = m.planes.c[1][i_bright] * base;
        assert!((got / truth - 1.0).abs() < 0.03, "{got} vs {truth}");
        // deep shadows come from the bright exposure: far less quantisation error
        let i_dark = 150 * w + 60;
        let got = m.planes.c[1][i_dark] * base;
        assert!(
            (got / t[i_dark] - 1.0).abs() < 0.05,
            "{got} vs {}",
            t[i_dark]
        );
    }

    #[test]
    fn pyramid_round_trip_is_exact() {
        let (w, h) = (97, 61);
        let src: Vec<f32> = (0..w * h)
            .map(|i| ((i * 37) % 101) as f32 / 100.0)
            .collect();
        let p = Planes {
            width: w,
            height: h,
            c: vec![src.clone()],
        };
        // one exposure with weight 1 everywhere: fusion must give the image back
        let out = fuse(1, w, h, 0, &|_| (vec![1.0; w * h], p.clone()), &|| false).unwrap();
        let err = out.c[0]
            .iter()
            .zip(&src)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(err < 1e-4, "max error {err}");
    }

    #[test]
    fn fusion_prefers_well_exposed_content() {
        let (w, h) = (64, 64);
        let mk = |v: f32| Planes {
            width: w,
            height: h,
            c: vec![
                (0..w * h)
                    .map(|i| (v + 0.05 * ((i % 7) as f32 - 3.0) / 3.0).clamp(0.0, 1.0))
                    .collect();
                3
            ],
        };
        // the metered exposure is blown: the fusion takes the darker one
        let blown = Planes {
            width: w,
            height: h,
            c: vec![vec![1.0; w * h]; 3],
        };
        let imgs = [mk(0.6), blown.clone(), blown];
        let ev = [-1.0, 0.0, 1.0];
        let out = fuse(
            3,
            w,
            h,
            2,
            &|k| (fusion_weight(&reduce(&imgs[k], 2), ev[k]), imgs[k].clone()),
            &|| false,
        )
        .unwrap();
        let m = median(&out.c[1]);
        assert!((m - 0.6).abs() < 0.08, "fused median {m}");
        // a well exposed metered exposure is kept as it is
        let imgs = [mk(0.2), mk(0.5), mk(0.8)];
        let out = fuse(
            3,
            w,
            h,
            2,
            &|k| (fusion_weight(&reduce(&imgs[k], 2), ev[k]), imgs[k].clone()),
            &|| false,
        )
        .unwrap();
        let m = median(&out.c[1]);
        assert!((m - 0.5).abs() < 0.03, "fused median {m}");
    }
}
