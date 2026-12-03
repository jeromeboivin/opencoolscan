//! Infrared dust & scratch removal ("Digital ICE" replacement).
//!
//! The scanner's fourth channel is an infrared exposure. Colour dyes are almost
//! transparent in IR, so the IR image only shows what physically blocks light:
//! dust, hair, scratches. Nikon Scan hands this to Applied Science Fiction's
//! proprietary DICE library (ICEDLL.dll / ICENKNL1.dll); this module is an
//! independent implementation of the same idea:
//!
//! 1. normalise the IR plane against its local clean level (handles lamp falloff),
//! 2. remove red→IR crosstalk (cyan dye absorbs a little IR) by regression,
//! 3. pixels that are only partially attenuated get their lost light restored
//!    (divide by the IR transmission ratio),
//! 4. strongly blocked pixels are masked, the mask is dilated and filled by
//!    edge-aware onion-peel inpainting from the surrounding clean pixels.
//!
//! Works on *linear transmission* data (i.e. before negative inversion).
//! Not applicable to traditional silver-halide B&W film: silver grains are
//! opaque in IR and would be treated as dust.

use rayon::prelude::*;

use super::planes::{box_blur, quantile, Planes};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DustParams {
    /// IR ratio below which a pixel is considered a defect (0.5 .. 0.95).
    pub threshold: f32,
    /// IR ratio below which light is not restored but the pixel is inpainted.
    pub inpaint_below: f32,
    /// Mask dilation radius in pixels.
    pub grow: usize,
    /// Radius of the local IR reference estimation.
    pub reference_radius: usize,
}

impl DustParams {
    /// Presets similar to Nikon's "Normal" and "Fine" ICE modes, scaled to the resolution.
    pub fn normal(dpi: u32) -> Self {
        DustParams {
            threshold: 0.88,
            inpaint_below: 0.55,
            grow: grow_for(dpi, 1.0),
            reference_radius: ref_for(dpi),
        }
    }
    pub fn fine(dpi: u32) -> Self {
        DustParams {
            threshold: 0.93,
            inpaint_below: 0.65,
            grow: grow_for(dpi, 0.5),
            reference_radius: ref_for(dpi),
        }
    }
    pub fn strong(dpi: u32) -> Self {
        DustParams {
            threshold: 0.82,
            inpaint_below: 0.45,
            grow: grow_for(dpi, 1.6),
            reference_radius: ref_for(dpi),
        }
    }
}

fn grow_for(dpi: u32, k: f32) -> usize {
    ((dpi as f32 / 1450.0) * k).round().clamp(0.0, 6.0) as usize
}
fn ref_for(dpi: u32) -> usize {
    ((dpi as f32 / 2900.0) * 40.0).round().clamp(6.0, 60.0) as usize
}

#[derive(Debug, Clone, Default)]
pub struct DustReport {
    pub defect_pixels: usize,
    pub restored_pixels: usize,
    pub crosstalk: f32,
}

/// Compute the IR transmission ratio map (1 = clean, 0 = fully blocked).
pub fn ir_ratio(img: &Planes, p: &DustParams) -> (Vec<f32>, f32) {
    let (w, h) = (img.width, img.height);
    let ir = &img.c[3];
    let red = &img.c[0];
    // Crosstalk estimate: regress IR on red over clean-looking pixels.
    let q = quantile(ir, 0.5);
    let (mut sx, mut sy, mut sxx, mut sxy, mut n) = (0f64, 0f64, 0f64, 0f64, 0f64);
    let step = ((w * h) / 200_000).max(1);
    for i in (0..w * h).step_by(step) {
        if ir[i] > q * 0.9 {
            let x = red[i] as f64;
            let y = ir[i] as f64;
            sx += x;
            sy += y;
            sxx += x * x;
            sxy += x * y;
            n += 1.0;
        }
    }
    let mut k = 0.0f32;
    if n > 100.0 {
        let var = sxx / n - (sx / n).powi(2);
        if var > 1e-6 {
            k = ((sxy / n - sx / n * sy / n) / var) as f32;
            k = k.clamp(-0.5, 0.5);
        }
    }
    let red_mean = (sx / n.max(1.0)) as f32;
    let corrected: Vec<f32> = (0..w * h)
        .into_par_iter()
        .map(|i| ir[i] - k * (red[i] - red_mean))
        .collect();

    // Local clean reference: blur of IR with defects suppressed (iterate twice).
    let mut reference = box_blur(&corrected, w, h, p.reference_radius);
    for _ in 0..2 {
        let cleaned: Vec<f32> = corrected
            .par_iter()
            .zip(reference.par_iter())
            .map(|(&v, &r)| if v < r * 0.95 { r } else { v })
            .collect();
        reference = box_blur(&cleaned, w, h, p.reference_radius);
    }
    let floor = quantile(&reference, 0.02).max(1e-4);
    let ratio: Vec<f32> = corrected
        .par_iter()
        .zip(reference.par_iter())
        .map(|(&v, &r)| (v / r.max(floor)).clamp(0.0, 1.5))
        .collect();
    (ratio, k)
}

/// Remove dust in place. `visible_inverted` = the scanner inverted R,G,B (hardware negative mode).
pub fn remove_dust(img: &mut Planes, p: &DustParams, visible_inverted: bool) -> DustReport {
    assert!(
        img.channels() == 4,
        "dust removal needs the infrared channel"
    );
    let (w, h) = (img.width, img.height);
    let (ratio, k) = ir_ratio(img, p);
    let mut report = DustReport {
        crosstalk: k,
        ..Default::default()
    };

    // Opaque areas (film holder, slide mount) are not dust: exclude them and their surroundings.
    let ir = &img.c[3];
    let clean_level = quantile(ir, 0.9).max(1e-4);
    let opaque_core: Vec<bool> = ir.par_iter().map(|&v| v < clean_level * 0.25).collect();
    // Only large opaque areas count as holder: erode away small specks first.
    let big_opaque = dilate(
        &erode(&opaque_core, w, h, 6),
        w,
        h,
        6 + p.reference_radius / 2 + p.grow + 2,
    );

    // Defect mask: strongly blocked pixels, dilated.
    let core: Vec<bool> = ratio
        .par_iter()
        .zip(big_opaque.par_iter())
        .map(|(&r, &o)| r < p.inpaint_below && !o)
        .collect();
    let soft: Vec<bool> = ratio
        .par_iter()
        .zip(big_opaque.par_iter())
        .map(|(&r, &o)| r < p.threshold && !o)
        .collect();
    let mut mask = dilate(&core, w, h, p.grow);
    // Soft defects adjacent to the core are inpainted too (dust halos).
    let near = dilate(&core, w, h, p.grow + 1);
    for i in 0..w * h {
        if soft[i] && near[i] {
            mask[i] = true;
        }
    }

    for c in 0..3 {
        let plane = &mut img.c[c];
        // Work on linear transmission.
        if visible_inverted {
            plane.par_iter_mut().for_each(|v| *v = 1.0 - *v);
        }
        // Restore partially attenuated light.
        let restored: usize = plane
            .par_iter_mut()
            .zip(ratio.par_iter())
            .zip(mask.par_iter())
            .map(|((v, &r), &m)| {
                if !m && r < p.threshold && r > 0.3 {
                    *v = (*v / r).min(1.0);
                    1
                } else {
                    0
                }
            })
            .sum();
        if c == 0 {
            report.restored_pixels = restored;
        }
        inpaint(plane, &mask, w, h);
        if visible_inverted {
            plane.par_iter_mut().for_each(|v| *v = 1.0 - *v);
        }
    }
    // Clean the IR channel too, so it no longer shows defects.
    let ir_clean: Vec<f32> = img.c[3]
        .iter()
        .zip(ratio.iter())
        .map(|(&v, &r)| if r < p.threshold { v / r.max(0.05) } else { v })
        .collect();
    img.c[3] = ir_clean;
    report.defect_pixels = mask.iter().filter(|&&m| m).count();
    report
}

/// Binary erosion (complement of dilating the complement).
pub fn erode(m: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let inv: Vec<bool> = m.iter().map(|&b| !b).collect();
    dilate(&inv, w, h, r).into_iter().map(|b| !b).collect()
}

/// Binary dilation with a square structuring element (separable).
pub fn dilate(m: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    if r == 0 {
        return m.to_vec();
    }
    let mut tmp = vec![false; w * h];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let src = &m[y * w..(y + 1) * w];
        let mut last: isize = -(10 * r as isize) - 10;
        // forward pass
        for x in 0..w {
            if src[x] {
                last = x as isize;
            }
            row[x] = x as isize - last <= r as isize;
        }
        let mut next: isize = isize::MAX / 2;
        for x in (0..w).rev() {
            if src[x] {
                next = x as isize;
            }
            if next - x as isize <= r as isize {
                row[x] = true;
            }
        }
    });
    let mut out = vec![false; w * h];
    for x in 0..w {
        let mut last: isize = -(10 * r as isize) - 10;
        for y in 0..h {
            if tmp[y * w + x] {
                last = y as isize;
            }
            out[y * w + x] = y as isize - last <= r as isize;
        }
        let mut next: isize = isize::MAX / 2;
        for y in (0..h).rev() {
            if tmp[y * w + x] {
                next = y as isize;
            }
            if next - y as isize <= r as isize {
                out[y * w + x] = true;
            }
        }
    }
    out
}

/// Onion-peel inpainting: repeatedly fill masked pixels on the boundary of the
/// hole with a distance-weighted average of known neighbours (5x5), then smooth
/// the filled region slightly to hide the peel structure.
pub fn inpaint(plane: &mut [f32], mask: &[bool], w: usize, h: usize) {
    let mut known: Vec<bool> = mask.iter().map(|&m| !m).collect();
    let mut todo: Vec<usize> = (0..w * h).filter(|&i| mask[i]).collect();
    if todo.is_empty() {
        return;
    }
    const OFFS: [(isize, isize, f32); 24] = {
        let mut o = [(0isize, 0isize, 0f32); 24];
        let mut k = 0;
        let mut dy = -2isize;
        while dy <= 2 {
            let mut dx = -2isize;
            while dx <= 2 {
                if !(dx == 0 && dy == 0) {
                    let d2 = (dx * dx + dy * dy) as f32;
                    o[k] = (dx, dy, 1.0 / d2);
                    k += 1;
                }
                dx += 1;
            }
            dy += 1;
        }
        o
    };
    let mut guard = 0;
    while !todo.is_empty() && guard < 10_000 {
        guard += 1;
        let mut fills: Vec<(usize, f32)> = Vec::new();
        let mut rest = Vec::with_capacity(todo.len());
        for &i in &todo {
            let x = (i % w) as isize;
            let y = (i / w) as isize;
            let mut acc = 0.0f32;
            let mut wsum = 0.0f32;
            let mut cnt = 0;
            for &(dx, dy, wt) in OFFS.iter() {
                let xx = x + dx;
                let yy = y + dy;
                if xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize {
                    continue;
                }
                let j = yy as usize * w + xx as usize;
                if known[j] {
                    acc += plane[j] * wt;
                    wsum += wt;
                    cnt += 1;
                }
            }
            if cnt >= 3 || (cnt > 0 && guard > 50) {
                fills.push((i, acc / wsum));
            } else {
                rest.push(i);
            }
        }
        if fills.is_empty() {
            break;
        }
        for (i, v) in fills {
            plane[i] = v;
            known[i] = true;
        }
        todo = rest;
    }
    // light smoothing restricted to the filled area
    for _ in 0..2 {
        let snapshot = plane.to_vec();
        for i in 0..w * h {
            if !mask[i] {
                continue;
            }
            let x = i % w;
            let y = i / w;
            let mut acc = 0.0;
            let mut n = 0.0;
            for yy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for xx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    acc += snapshot[yy * w + xx];
                    n += 1.0;
                }
            }
            plane[i] = acc / n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_a_speck() {
        let (w, h) = (128, 96);
        let mut p = Planes::new(w, h, 4);
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let g = x as f32 / w as f32;
                p.c[0][i] = 0.2 + 0.5 * g;
                p.c[1][i] = 0.3 + 0.3 * g;
                p.c[2][i] = 0.6 - 0.2 * g;
                p.c[3][i] = 0.9;
                let d = ((x as f32 - 60.0).powi(2) + (y as f32 - 40.0).powi(2)).sqrt();
                if d < 4.0 {
                    for c in 0..4 {
                        p.c[c][i] *= 0.05;
                    }
                }
            }
        }
        let rep = remove_dust(&mut p, &DustParams::normal(2900), false);
        assert!(rep.defect_pixels > 40);
        let i = 40 * w + 60;
        let expect = 0.2 + 0.5 * (60.0 / 128.0);
        assert!(
            (p.c[0][i] - expect).abs() < 0.03,
            "got {} expected {}",
            p.c[0][i],
            expect
        );
    }
}
