//! Software scratch & spot removal (no infrared needed).
//!
//! Infrared cleaning cannot be used on traditional silver B&W film (silver is
//! opaque in IR) and is unavailable on old scans, so this module detects defects
//! from the visible image alone.
//!
//! **Longitudinal scratches** (made by grit while the film travels through a
//! camera, a developing tank or a scanner) are thin, long and run *along the film*
//! — vertical in LS-40 scans. Detection:
//!
//! 1. *Two-sided thin-line response*: a pixel (or 2–3 px core) must differ from
//!    **both** its left and right neighbourhoods, in the same direction. Ordinary
//!    edges, which only differ from one side, give no response.
//! 2. The response is divided by the local grain noise (robust σ map), giving a z-score.
//! 3. *Coherent integration along the film axis*: z is max-pooled ±1 px across the
//!    film (tolerating slight slant) and averaged over a long window along it.
//!    Grain averages out, real scratches accumulate.
//! 4. Thresholds are derived from the image's own statistics (median + k·MAD).
//!    Seeds (strong evidence, local maximum across the film) are grown by
//!    hysteresis; tracks shorter than a minimum length are discarded.
//! 5. The pixel mask is the track where the local response is positive, widened to
//!    adjacent pixels that still deviate significantly (scratch width).
//!
//! **Removal** interpolates each masked run across the film from clean pixels on
//! both sides (scratches are thin across the film, so this direction carries the
//! information) and transplants the grain of a nearby clean column so the repair
//! is not smoother than its surroundings.
//!
//! **Spots** (dust without IR): small blobs strongly deviating from a local median
//! are found by connected-component analysis with a size limit and inpainted.

use rayon::prelude::*;

use super::dust::{dilate, inpaint};
use super::planes::{box_blur, Planes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Polarity {
    /// Scratches lighter than the surroundings (typical on prints from negatives).
    Bright,
    /// Scratches darker than the surroundings (typical on slides).
    Dark,
    #[default]
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Direction {
    /// Scratches run along image Y (film travel in Coolscan scans).
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScratchParams {
    pub polarity: Polarity,
    pub direction: Direction,
    /// Sensitivity: seed threshold in robust standard deviations (lower = more detections).
    pub sensitivity: f32,
    /// Integration length along the film, in pixels.
    pub window: usize,
    /// Minimum scratch length in pixels.
    pub min_length: usize,
    /// Maximum scratch width in pixels (1..=7).
    pub max_width: usize,
    /// Also remove small spots (dust without IR); max spot diameter in pixels (0 = off).
    pub spot_size: usize,
    /// Spot detection threshold in local noise units.
    pub spot_threshold: f32,
}

impl Default for ScratchParams {
    fn default() -> Self {
        ScratchParams {
            polarity: Polarity::Both,
            direction: Direction::Vertical,
            sensitivity: 6.0,
            window: 65,
            min_length: 40,
            max_width: 5,
            spot_size: 0,
            spot_threshold: 5.0,
        }
    }
}

impl ScratchParams {
    /// Preset scaled to the scan resolution; `strength` 0..1 (higher = more aggressive).
    pub fn for_dpi(dpi: u32, strength: f32) -> Self {
        let k = (dpi as f32 / 2900.0).clamp(0.1, 2.0);
        let s = strength.clamp(0.0, 1.0);
        ScratchParams {
            sensitivity: 8.0 - 4.0 * s,
            window: ((65.0 * k) as usize).max(15) | 1,
            min_length: ((40.0 * k) as usize).max(10),
            max_width: ((5.0 * k).round() as usize).clamp(2, 7),
            spot_size: ((12.0 * k) as usize).max(3),
            spot_threshold: 6.0 - 2.0 * s,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScratchReport {
    pub scratches: usize,
    pub scratch_pixels: usize,
    pub spots: usize,
    pub spot_pixels: usize,
}

/// Transpose a plane (w x h -> h x w).
fn transpose(v: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_mut(h).enumerate().for_each(|(x, col)| {
        for y in 0..h {
            col[y] = v[y * w + x];
        }
    });
    out
}

fn transpose_b(v: &[bool], w: usize, h: usize) -> Vec<bool> {
    let mut out = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            out[x * h + y] = v[y * w + x];
        }
    }
    out
}

/// Robust local noise σ map: RMS of the high-pass residual (pixel - 3x3 mean), smoothed.
fn noise_map(l: &[f32], w: usize, h: usize) -> Vec<f32> {
    let m3 = box_blur(l, w, h, 1);
    let sq: Vec<f32> = l
        .par_iter()
        .zip(m3.par_iter())
        .map(|(&a, &b)| (a - b) * (a - b))
        .collect();
    let r = (w.min(h) / 64).clamp(8, 32);
    let ms = box_blur(&sq, w, h, r);
    // residual of 3x3 mean underestimates σ by ~sqrt(8/9); scale up a little, floor for flat areas.
    ms.par_iter()
        .map(|&v| v.max(0.0).sqrt() * 1.12 + 2e-3)
        .collect()
}

/// Signed thin-line response per pixel (positive = bright line), for vertical lines.
/// Returns (bright_response, dark_response) as z-scores.
fn line_response(
    l: &[f32],
    sigma: &[f32],
    w: usize,
    h: usize,
    max_width: usize,
) -> (Vec<f32>, Vec<f32>) {
    let hw_max = (max_width.saturating_sub(1) / 2).min(3);
    let mut zb = vec![0.0f32; w * h];
    let mut zd = vec![0.0f32; w * h];
    zb.par_chunks_mut(w)
        .zip(zd.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (rb, rd))| {
            let row = &l[y * w..(y + 1) * w];
            // prefix sums for O(1) window means
            let mut ps = vec![0.0f64; w + 1];
            for x in 0..w {
                ps[x + 1] = ps[x] + row[x] as f64;
            }
            let mean = |a: isize, b: isize| -> f32 {
                let a = a.clamp(0, w as isize - 1) as usize;
                let b = b.clamp(0, w as isize - 1) as usize;
                ((ps[b + 1] - ps[a]) / (b + 1 - a) as f64) as f32
            };
            for x in 0..w {
                let xi = x as isize;
                let mut best_b = f32::MIN;
                let mut best_d = f32::MIN;
                for hh in 0..=hw_max as isize {
                    let c = mean(xi - hh, xi + hh);
                    let gap = 2 + hh / 2;
                    let lft = mean(xi - hh - gap - 2, xi - hh - gap);
                    let rgt = mean(xi + hh + gap, xi + hh + gap + 2);
                    best_b = best_b.max(c - lft.max(rgt));
                    best_d = best_d.max(lft.min(rgt) - c);
                }
                let s = sigma[y * w + x];
                let (b, d) = (best_b / s, best_d / s);
                rb[x] = if b.is_finite() { b } else { 0.0 };
                rd[x] = if d.is_finite() { d } else { 0.0 };
            }
        });
    (zb, zd)
}

/// Median and MAD-based σ of a sample of values.
fn robust_stats(v: &[f32]) -> (f32, f32) {
    let step = (v.len() / 400_000).max(1);
    let mut s: Vec<f32> = v
        .iter()
        .step_by(step)
        .copied()
        .filter(|x| x.is_finite())
        .collect();
    if s.is_empty() {
        return (0.0, 1.0);
    }
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let med = s[s.len() / 2];
    let mut dev: Vec<f32> = s.iter().map(|x| (x - med).abs()).collect();
    dev.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (med, (dev[dev.len() / 2] * 1.4826).max(1e-4))
}

/// Detect vertical scratches of one polarity. Returns (mask, number of tracks).
fn detect_vertical(z: &[f32], w: usize, h: usize, p: &ScratchParams) -> (Vec<bool>, usize) {
    // 1. max-pool ±1 across the film
    let mut zm = vec![0.0f32; w * h];
    zm.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let s = &z[y * w..(y + 1) * w];
        for x in 0..w {
            let a = s[x.saturating_sub(1)];
            let b = s[(x + 1).min(w - 1)];
            row[x] = s[x].max(a).max(b);
        }
    });
    // 2. average along the film (vertical box) — work transposed so columns are contiguous
    let t = transpose(&zm, w, h); // now h-wide rows, one row per column x
    let r = p.window / 2;
    let mut zi_t = vec![0.0f32; w * h];
    zi_t.par_chunks_mut(h).enumerate().for_each(|(x, out)| {
        let col = &t[x * h..(x + 1) * h];
        let mut ps = vec![0.0f64; h + 1];
        for y in 0..h {
            ps[y + 1] = ps[y] + col[y] as f64;
        }
        for y in 0..h {
            let a = y.saturating_sub(r);
            let b = (y + r).min(h - 1);
            out[y] = ((ps[b + 1] - ps[a]) / (b + 1 - a) as f64) as f32;
        }
    });
    let zi = transpose(&zi_t, h, w);
    let (med, sd) = robust_stats(&zi);
    if log::log_enabled!(log::Level::Debug) {
        let zeros = zi.iter().filter(|&&v| v == 0.0).count();
        let nonfinite = zi.iter().filter(|v| !v.is_finite()).count();
        let zr = z.iter().filter(|&&v| v == 0.0).count();
        let mean = zi
            .iter()
            .filter(|v| v.is_finite())
            .map(|&v| v as f64)
            .sum::<f64>()
            / zi.len() as f64;
        log::debug!(
            "zi: n {} zeros {zeros} nonfinite {nonfinite} mean {mean:.3}; z zeros {zr}",
            zi.len()
        );
    }
    let hi = med + p.sensitivity * sd;
    let lo = med + (p.sensitivity * 0.5).max(2.0) * sd;

    // 3. candidates: above low threshold and near a local maximum across the film
    let lm: Vec<bool> = (0..w * h)
        .into_par_iter()
        .map(|i| {
            let x = i % w;
            let v = zi[i];
            let x0 = x.saturating_sub(2);
            let x1 = (x + 2).min(w - 1);
            (x0..=x1).all(|xx| zi[i - x + xx] <= v)
        })
        .collect();
    let lm_near = dilate_h(&lm, w, h, 1);
    let cand: Vec<bool> = (0..w * h)
        .into_par_iter()
        .map(|i| zi[i] > lo && lm_near[i])
        .collect();
    let seed: Vec<bool> = (0..w * h)
        .into_par_iter()
        .map(|i| zi[i] > hi && lm[i])
        .collect();

    // 4. connected components (8-connected) with seeds and length filter
    let (labels, n) = label(&cand, w, h);
    let mut has_seed = vec![false; n + 1];
    let mut ymin = vec![usize::MAX; n + 1];
    let mut ymax = vec![0usize; n + 1];
    let mut xmin = vec![usize::MAX; n + 1];
    let mut xmax = vec![0usize; n + 1];
    for i in 0..w * h {
        let l = labels[i] as usize;
        if l == 0 {
            continue;
        }
        let (x, y) = (i % w, i / w);
        has_seed[l] |= seed[i];
        ymin[l] = ymin[l].min(y);
        ymax[l] = ymax[l].max(y);
        xmin[l] = xmin[l].min(x);
        xmax[l] = xmax[l].max(x);
    }
    // Per-row peak of each component: the scratch centre in that row.
    let mut peaks: std::collections::HashMap<(u32, usize), (f32, usize)> =
        std::collections::HashMap::new();
    for i in 0..w * h {
        let l = labels[i];
        if l == 0 {
            continue;
        }
        let (x, y) = (i % w, i / w);
        let e = peaks.entry((l, y)).or_insert((f32::MIN, x));
        if z[i] > e.0 {
            *e = (z[i], x);
        }
    }
    // Consistency: fraction of rows where the scratch is locally visible.
    let mut rows_total = vec![0usize; n + 1];
    let mut rows_visible = vec![0usize; n + 1];
    for (&(l, _), &(zp, _)) in &peaks {
        rows_total[l as usize] += 1;
        if zp > 1.0 {
            rows_visible[l as usize] += 1;
        }
    }
    let mut keep = vec![false; n + 1];
    let mut count = 0;
    for l in 1..=n {
        let len = ymax[l] + 1 - ymin[l];
        let wid = xmax[l] + 1 - xmin[l];
        let consistent = rows_visible[l] as f32 >= 0.5 * rows_total[l].max(1) as f32;
        // long, elongated (slant up to ~1 px per 8 rows), and visible along most of its length
        if has_seed[l] && len >= p.min_length && wid <= p.max_width + len / 8 && consistent {
            keep[l] = true;
            count += 1;
        }
    }

    log::debug!(
        "scratch detect: med {med:.3} sd {sd:.3} hi {hi:.3} lo {lo:.3}; cand {} seeds {} components {n} kept {count}",
        cand.iter().filter(|&&b| b).count(),
        seed.iter().filter(|&&b| b).count()
    );
    // 5. pixel mask: around each row's peak, extend while the response stays
    //    significant relative to the peak (actual scratch width in that row).
    let half = (p.max_width / 2 + 1) as isize;
    let mut mask = vec![false; w * h];
    let mut track = vec![false; w * h];
    for (&(l, y), &(zp, xp)) in &peaks {
        if !keep[l as usize] {
            continue;
        }
        track[y * w + xp] = true;
        if zp <= 0.5 {
            continue;
        }
        let lim = (0.4 * zp).max(1.0);
        mask[y * w + xp] = true;
        for dir in [-1isize, 1] {
            for k in 1..=half {
                let x = xp as isize + dir * k;
                if x < 0 || x >= w as isize {
                    break;
                }
                let i = y * w + x as usize;
                if z[i] > lim {
                    mask[i] = true;
                } else {
                    break;
                }
            }
        }
    }
    // bridge 1-row gaps inside a track so the repair is continuous
    let track = dilate_h(&track, w, h, 1);
    for y in 1..h.saturating_sub(1) {
        for x in 0..w {
            let i = y * w + x;
            if !mask[i] && track[i] && mask[i - w] && mask[i + w] {
                mask[i] = true;
            }
        }
    }
    // one pixel of margin across the film catches the scratch's soft shoulders
    (dilate_h(&mask, w, h, 1), count)
}

/// Horizontal-only dilation.
fn dilate_h(m: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    if r == 0 {
        return m.to_vec();
    }
    let mut out = vec![false; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let s = &m[y * w..(y + 1) * w];
        let mut last: isize = -(r as isize) - 10;
        for x in 0..w {
            if s[x] {
                last = x as isize;
            }
            row[x] = x as isize - last <= r as isize;
        }
        let mut next: isize = isize::MAX / 2;
        for x in (0..w).rev() {
            if s[x] {
                next = x as isize;
            }
            if next - x as isize <= r as isize {
                row[x] = true;
            }
        }
    });
    out
}

/// 8-connected component labelling (union-find). Returns (labels, count).
fn label(m: &[bool], w: usize, h: usize) -> (Vec<u32>, usize) {
    let mut parent: Vec<u32> = Vec::new();
    fn find(p: &mut [u32], mut a: u32) -> u32 {
        while p[a as usize] != a {
            p[a as usize] = p[p[a as usize] as usize];
            a = p[a as usize];
        }
        a
    }
    let mut lab = vec![0u32; w * h];
    parent.push(0);
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if !m[i] {
                continue;
            }
            let mut neigh = [0u32; 4];
            let mut k = 0;
            if x > 0 && lab[i - 1] != 0 {
                neigh[k] = lab[i - 1];
                k += 1;
            }
            if y > 0 {
                for dx in [-1isize, 0, 1] {
                    let xx = x as isize + dx;
                    if xx >= 0 && (xx as usize) < w {
                        let j = (y - 1) * w + xx as usize;
                        if lab[j] != 0 {
                            neigh[k] = lab[j];
                            k += 1;
                        }
                    }
                }
            }
            if k == 0 {
                let l = parent.len() as u32;
                parent.push(l);
                lab[i] = l;
            } else {
                let mut root = find(&mut parent, neigh[0]);
                for &nb in &neigh[1..k] {
                    let r2 = find(&mut parent, nb);
                    if r2 != root {
                        let (a, b) = (root.min(r2), root.max(r2));
                        parent[b as usize] = a;
                        root = a;
                    }
                }
                lab[i] = root;
            }
        }
    }
    // compress to consecutive ids
    let mut remap = vec![0u32; parent.len()];
    let mut n = 0u32;
    for l in 1..parent.len() as u32 {
        let r = find(&mut parent, l);
        if r == l {
            n += 1;
            remap[l as usize] = n;
        }
    }
    for v in lab.iter_mut() {
        if *v != 0 {
            let r = find(&mut parent, *v);
            *v = remap[r as usize];
        }
    }
    (lab, n as usize)
}

/// Repair masked vertical runs row by row: interpolate across the film and add grain
/// copied from a nearby clean column.
fn repair_rows(plane: &mut [f32], mask: &[bool], w: usize, h: usize) {
    let smooth = box_blur(plane, w, h, 1);
    let src = plane.to_vec();
    plane.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let m = &mask[y * w..(y + 1) * w];
        let s = &src[y * w..(y + 1) * w];
        let sm = &smooth[y * w..(y + 1) * w];
        let mut x = 0;
        while x < w {
            if !m[x] {
                x += 1;
                continue;
            }
            let a = x;
            while x < w && m[x] {
                x += 1;
            }
            let b = x - 1; // inclusive
            let n = b + 1 - a;
            // anchors: mean of up to 3 clean pixels on each side
            let left: Vec<f32> = (a.saturating_sub(3)..a)
                .filter(|&i| !m[i])
                .map(|i| s[i])
                .collect();
            let right: Vec<f32> = ((b + 1)..(b + 4).min(w))
                .filter(|&i| !m[i])
                .map(|i| s[i])
                .collect();
            let avg = |v: &Vec<f32>| v.iter().sum::<f32>() / v.len().max(1) as f32;
            let (la, rb) = match (left.is_empty(), right.is_empty()) {
                (false, false) => (avg(&left), avg(&right)),
                (false, true) => (avg(&left), avg(&left)),
                (true, false) => (avg(&right), avg(&right)),
                (true, true) => continue,
            };
            if n > 3 && !left.is_empty() && !right.is_empty() {
                // Wide run: distance-weighted blend of mirrored real texture from both sides.
                let mirror = |start: isize, step: isize, k: usize| -> Option<f32> {
                    let mut x = start + step * k as isize;
                    for _ in 0..8 {
                        if x < 0 || x >= w as isize {
                            return None;
                        }
                        if !m[x as usize] {
                            return Some(s[x as usize]);
                        }
                        x += step;
                    }
                    None
                };
                for (k, xx) in (a..=b).enumerate() {
                    let t = (k + 1) as f32 / (n + 1) as f32;
                    let lv = mirror(a as isize - 1, -1, k).unwrap_or(la);
                    let rv = mirror(b as isize + 1, 1, n - 1 - k).unwrap_or(rb);
                    // correct each mirrored sample so the blend follows the side-to-side ramp
                    let base = la * (1.0 - t) + rb * t;
                    let detail = (1.0 - t) * (lv - la) + t * (rv - rb);
                    row[xx] = base + detail;
                }
                continue;
            }
            for (k, xx) in (a..=b).enumerate() {
                let t = (k + 1) as f32 / (n + 1) as f32;
                let base = la * (1.0 - t) + rb * t;
                // grain donor: a clean pixel n+2 away, alternating sides
                let off = n + 2;
                let cand = if k % 2 == 0 {
                    [xx.checked_sub(off), Some(xx + off)]
                } else {
                    [Some(xx + off), xx.checked_sub(off)]
                };
                let donor = cand.into_iter().flatten().find(|&d| d < w && !m[d]);
                let grain = donor.map(|d| s[d] - sm[d]).unwrap_or(0.0);
                row[xx] = base + grain;
            }
        }
    });
}

/// Small blob ("spot") detection. A spot must deviate from its surroundings on
/// all four sides (left, right, above, below) — thin lines and edges, which only
/// differ across one axis, are rejected.
fn detect_spots(
    l: &[f32],
    sigma: &[f32],
    w: usize,
    h: usize,
    p: &ScratchParams,
    exclude: &[bool],
) -> (Vec<bool>, usize) {
    let r = p.spot_size.max(2);
    let pol = p.polarity;
    let thr = p.spot_threshold;
    let core = box_blur(l, w, h, 1);
    // side means at distance d..d+2 from the centre, d = r/2+2 (beyond a typical spot radius)
    let d = (r / 2 + 2) as isize;
    let at = |x: isize, y: isize| -> f32 {
        let x = x.clamp(0, w as isize - 1) as usize;
        let y = y.clamp(0, h as isize - 1) as usize;
        core[y * w + x]
    };
    let cand: Vec<bool> = (0..w * h)
        .into_par_iter()
        .map(|i| {
            if exclude[i] {
                return false;
            }
            let (x, y) = ((i % w) as isize, (i / w) as isize);
            let c = core[i];
            let sides = [at(x - d, y), at(x + d, y), at(x, y - d), at(x, y + d)];
            let s = sigma[i];
            let bright = sides.iter().map(|&v| (c - v) / s).fold(f32::MAX, f32::min);
            let dark = sides.iter().map(|&v| (v - c) / s).fold(f32::MAX, f32::min);
            match pol {
                Polarity::Bright => bright > thr,
                Polarity::Dark => dark > thr,
                Polarity::Both => bright > thr || dark > thr,
            }
        })
        .collect();
    let (labels, n) = label(&cand, w, h);
    let mut size = vec![0usize; n + 1];
    let mut bb = vec![(usize::MAX, usize::MAX, 0usize, 0usize); n + 1];
    for i in 0..w * h {
        let l = labels[i] as usize;
        if l > 0 {
            size[l] += 1;
            let (x, y) = (i % w, i / w);
            let b = &mut bb[l];
            *b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
        }
    }
    let maxd = p.spot_size;
    let keep: Vec<bool> = (0..=n)
        .map(|l| {
            if l == 0 {
                return false;
            }
            let (x0, y0, x1, y1) = bb[l];
            let (bw, bh) = (x1 + 1 - x0, y1 + 1 - y0);
            // small, roughly compact, at least 3 px (smaller blobs are grain)
            size[l] >= 3 && bw <= maxd && bh <= maxd && bw.max(bh) <= 3 * bw.min(bh) + 2
        })
        .collect();
    let count = keep.iter().filter(|&&k| k).count();
    let m: Vec<bool> = labels.par_iter().map(|&l| keep[l as usize]).collect();
    // grow to cover the blob's soft halo (the 3x3 core blur shrinks detections)
    (dilate(&m, w, h, 2), count)
}

/// Detect the defect mask on luminance. Returns (scratch mask, spot mask, report).
pub fn detect(img: &Planes, p: &ScratchParams) -> (Vec<bool>, Vec<bool>, ScratchReport) {
    let (mut w, mut h) = (img.width, img.height);
    let mut l = img.luma();
    let vertical = p.direction == Direction::Vertical;
    if !vertical {
        l = transpose(&l, w, h);
        std::mem::swap(&mut w, &mut h);
    }
    let sigma = noise_map(&l, w, h);
    let (zb, zd) = line_response(&l, &sigma, w, h, p.max_width);
    let mut mask = vec![false; w * h];
    let mut rep = ScratchReport::default();
    if matches!(p.polarity, Polarity::Bright | Polarity::Both) {
        let (m, n) = detect_vertical(&zb, w, h, p);
        mask.iter_mut().zip(m).for_each(|(a, b)| *a |= b);
        rep.scratches += n;
    }
    if matches!(p.polarity, Polarity::Dark | Polarity::Both) {
        let (m, n) = detect_vertical(&zd, w, h, p);
        mask.iter_mut().zip(m).for_each(|(a, b)| *a |= b);
        rep.scratches += n;
    }
    let spots = if p.spot_size > 0 {
        let (s, n) = detect_spots(&l, &sigma, w, h, p, &mask);
        rep.spots = n;
        s
    } else {
        vec![false; w * h]
    };
    if !vertical {
        mask = transpose_b(&mask, w, h);
        let sp = transpose_b(&spots, w, h);
        rep.scratch_pixels = mask.iter().filter(|&&b| b).count();
        rep.spot_pixels = sp.iter().filter(|&&b| b).count();
        return (mask, sp, rep);
    }
    rep.scratch_pixels = mask.iter().filter(|&&b| b).count();
    rep.spot_pixels = spots.iter().filter(|&&b| b).count();
    (mask, spots, rep)
}

/// Detect and repair scratches (and optionally spots) in place, on all channels.
pub fn remove_scratches(img: &mut Planes, p: &ScratchParams) -> (ScratchReport, Vec<bool>) {
    let (mask, spots, rep) = detect(img, p);
    let (w, h) = (img.width, img.height);
    let nc = img.channels().min(3);
    for c in 0..nc {
        let plane = &mut img.c[c];
        if p.direction == Direction::Vertical {
            repair_rows(plane, &mask, w, h);
        } else {
            let mut t = transpose(plane, w, h);
            let mt = transpose_b(&mask, w, h);
            repair_rows(&mut t, &mt, h, w);
            *plane = transpose(&t, h, w);
        }
        if rep.spots > 0 {
            inpaint(plane, &spots, w, h);
        }
    }
    let combined: Vec<bool> = mask.iter().zip(&spots).map(|(&a, &b)| a || b).collect();
    (rep, combined)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noisy(w: usize, h: usize) -> Planes {
        let mut p = Planes::new(w, h, 1);
        let mut s = 12345u64;
        for y in 0..h {
            for x in 0..w {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let n = ((s >> 33) as f32 / (1u64 << 31) as f32 - 0.5) * 0.12;
                // vertical edge at x=100 (real structure) + noise
                let base = if x < 100 { 0.3 } else { 0.6 };
                p.c[0][y * w + x] = base + n + 0.1 * (y as f32 / h as f32);
            }
        }
        p
    }

    #[test]
    fn finds_scratch_ignores_edge() {
        let (w, h) = (200, 300);
        let mut p = noisy(w, h);
        let orig = p.clone();
        // bright 2-px scratch at x=50, rows 40..260
        for y in 40..260 {
            for x in 50..52 {
                p.c[0][y * w + x] += 0.25;
            }
        }
        let params = ScratchParams {
            sensitivity: 6.0,
            ..Default::default()
        };
        let (rep, mask) = remove_scratches(&mut p, &params);
        assert!(rep.scratches >= 1, "{rep:?}");
        // edge at x=100 must not be masked
        assert!(
            (0..h).all(|y| !mask[y * w + 100] && !mask[y * w + 99]),
            "edge detected as scratch"
        );
        // the repaired scratch should be close to the original level
        let mut err = 0.0;
        for y in 60..240 {
            err += (p.c[0][y * w + 50] - orig.c[0][y * w + 50]).abs();
        }
        err /= 180.0;
        assert!(err < 0.07, "mean error {err}");
    }
}

#[cfg(test)]
mod equivalence {
    use super::*;

    #[test]
    fn horizontal_equals_transposed_vertical() {
        let (w, h) = (160, 240);
        let mut p = Planes::new(w, h, 1);
        let mut s = 99u64;
        for y in 0..h {
            for x in 0..w {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let n = ((s >> 33) as f32 / (1u64 << 31) as f32 - 0.5) * 0.1;
                let mut v = 0.4 + n + 0.2 * (x as f32 / w as f32);
                if (x == 40 || x == 41) && y > 20 && y < 200 {
                    v += 0.2;
                }
                p.c[0][y * w + x] = v;
            }
        }
        let pt = Planes {
            width: h,
            height: w,
            c: vec![transpose(&p.c[0], w, h)],
        };
        let pv = ScratchParams::default();
        let ph = ScratchParams {
            direction: Direction::Horizontal,
            ..pv
        };
        let (mv, _, rv) = detect(&p, &pv);
        let (mh, _, rh) = detect(&pt, &ph);
        let mh_back = transpose_b(&mh, h, w);
        let diff = mv.iter().zip(&mh_back).filter(|(a, b)| a != b).count();
        assert_eq!(diff, 0, "vertical {rv:?} vs horizontal {rh:?}");
    }
}
