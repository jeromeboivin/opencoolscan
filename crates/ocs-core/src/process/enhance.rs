//! Image enhancements comparable to Nikon Scan's "Digital ROC / GEM / DEE",
//! curves and unsharp mask. Independent implementations (the originals are
//! proprietary Applied Science Fiction / Kodak algorithms).

use rayon::prelude::*;

use super::planes::{gauss_blur, quantiles, Planes};

/// ROC-like colour restoration for faded film: each dye layer fades differently,
/// so stretch every channel to its own range and re-balance the mid-tones to grey.
/// `amount` 0..1 blends with the original. Operates on sRGB-encoded data.
pub fn restore_colors(img: &mut Planes, amount: f32) {
    if img.channels() < 3 || amount <= 0.0 {
        return;
    }
    let orig = img.clone();
    let mut mids = [0.0f32; 3];
    for c in 0..3 {
        let q = quantiles(&img.c[c], &[0.002, 0.5, 0.998]);
        let (lo, hi) = (q[0], q[2].max(q[0] + 1e-3));
        img.c[c].par_iter_mut().for_each(|v| *v = ((*v - lo) / (hi - lo)).clamp(0.0, 1.0));
        mids[c] = ((q[1] - lo) / (hi - lo)).clamp(0.05, 0.95);
    }
    // gamma per channel so medians align with the mean median (grey-world on mid-tones)
    let target = (mids[0] + mids[1] + mids[2]) / 3.0;
    for c in 0..3 {
        let g = target.ln() / mids[c].ln();
        img.c[c].par_iter_mut().for_each(|v| *v = v.powf(g));
    }
    for c in 0..3 {
        img.c[c].par_iter_mut().zip(orig.c[c].par_iter()).for_each(|(v, &o)| *v = o + (*v - o) * amount);
    }
}

/// GEM-like grain reduction: guided-filter smoothing of luminance (edge preserving)
/// plus stronger chroma smoothing. `amount` 0..1 (0 = off). `sigma` in pixels.
pub fn reduce_grain(img: &mut Planes, amount: f32, sigma: f32) {
    if amount <= 0.0 {
        return;
    }
    let (w, h) = (img.width, img.height);
    if img.channels() < 3 {
        let g = guided_self(&img.c[0], w, h, sigma, 0.002 * amount + 1e-5);
        img.c[0].par_iter_mut().zip(g.par_iter()).for_each(|(v, &s)| *v += (s - *v) * amount);
        return;
    }
    // YCbCr split
    let n = w * h;
    let y: Vec<f32> = (0..n).into_par_iter().map(|i| 0.299 * img.c[0][i] + 0.587 * img.c[1][i] + 0.114 * img.c[2][i]).collect();
    let cb: Vec<f32> = (0..n).into_par_iter().map(|i| img.c[2][i] - y[i]).collect();
    let cr: Vec<f32> = (0..n).into_par_iter().map(|i| img.c[0][i] - y[i]).collect();
    let ys = guided_self(&y, w, h, sigma, 0.0015 * amount + 1e-5);
    let cbs = gauss_blur(&cb, w, h, sigma * 2.0);
    let crs = gauss_blur(&cr, w, h, sigma * 2.0);
    let a = amount;
    (0..n).for_each(|i| {
        let yy = y[i] + (ys[i] - y[i]) * a;
        let b = cb[i] + (cbs[i] - cb[i]) * a;
        let r = cr[i] + (crs[i] - cr[i]) * a;
        let rr = r + yy;
        let bb = b + yy;
        let gg = (yy - 0.299 * rr - 0.114 * bb) / 0.587;
        img.c[0][i] = rr;
        img.c[1][i] = gg;
        img.c[2][i] = bb;
    });
}

/// Self-guided filter (He et al.), radius from sigma, regularisation `eps`.
fn guided_self(p: &[f32], w: usize, h: usize, sigma: f32, eps: f32) -> Vec<f32> {
    let r = sigma.round().max(1.0) as usize;
    let mean = super::planes::box_blur(p, w, h, r);
    let sq: Vec<f32> = p.par_iter().map(|v| v * v).collect();
    let mean_sq = super::planes::box_blur(&sq, w, h, r);
    let a: Vec<f32> = mean.par_iter().zip(mean_sq.par_iter()).map(|(&m, &m2)| {
        let var = (m2 - m * m).max(0.0);
        var / (var + eps)
    }).collect();
    let b: Vec<f32> = mean.par_iter().zip(a.par_iter()).map(|(&m, &a)| m - a * m).collect();
    let ma = super::planes::box_blur(&a, w, h, r);
    let mb = super::planes::box_blur(&b, w, h, r);
    p.par_iter().zip(ma.par_iter().zip(mb.par_iter())).map(|(&v, (&a, &b))| a * v + b).collect()
}

/// DEE-like shadow/highlight adjustment using a large-scale luminance estimate.
/// `shadows` and `highlights` in 0..1.
pub fn shadow_highlight(img: &mut Planes, shadows: f32, highlights: f32) {
    if shadows <= 0.0 && highlights <= 0.0 {
        return;
    }
    let (w, h) = (img.width, img.height);
    let l = img.luma();
    let sigma = (w.max(h) as f32 / 60.0).max(4.0);
    let base = gauss_blur(&l, w, h, sigma);
    let gain: Vec<f32> = base
        .par_iter()
        .map(|&b| {
            let s = shadows * (1.0 - b).powi(3) * 1.5; // lift dark areas
            let hgl = highlights * b.powi(3) * 0.6; // compress bright areas
            (1.0 + s) * (1.0 - hgl)
        })
        .collect();
    let nc = img.channels().min(3);
    for c in 0..nc {
        img.c[c].par_iter_mut().zip(gain.par_iter()).for_each(|(v, &g)| {
            // apply in a way that keeps whites from blowing: soft clip
            let x = *v * g;
            *v = if x > 0.9 { 0.9 + 0.1 * (1.0 - (-(x - 0.9) * 10.0).exp()) } else { x };
        });
    }
}

/// Unsharp mask. `amount` (0..3), `radius` sigma in pixels, `threshold` 0..0.1.
pub fn unsharp_mask(img: &mut Planes, amount: f32, radius: f32, threshold: f32) {
    if amount <= 0.0 {
        return;
    }
    let (w, h) = (img.width, img.height);
    let nc = img.channels().min(3);
    for c in 0..nc {
        let blur = gauss_blur(&img.c[c], w, h, radius);
        img.c[c].par_iter_mut().zip(blur.par_iter()).for_each(|(v, &b)| {
            let d = *v - b;
            if d.abs() > threshold {
                *v = (*v + amount * d).clamp(0.0, 1.0);
            }
        });
    }
}

/// Tone curve through control points (x,y in 0..1), monotone cubic interpolation.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Curve {
    pub points: Vec<(f32, f32)>,
}

impl Default for Curve {
    fn default() -> Self {
        Curve { points: vec![(0.0, 0.0), (1.0, 1.0)] }
    }
}

impl Curve {
    pub fn is_identity(&self) -> bool {
        self.points.iter().all(|(x, y)| (x - y).abs() < 1e-4)
    }

    pub fn lut(&self, n: usize) -> Vec<f32> {
        let mut pts = self.points.clone();
        pts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let m = pts.len();
        if m < 2 {
            return (0..n).map(|i| i as f32 / (n - 1) as f32).collect();
        }
        // Fritsch–Carlson slopes
        let mut d = vec![0.0f32; m - 1];
        for i in 0..m - 1 {
            d[i] = (pts[i + 1].1 - pts[i].1) / (pts[i + 1].0 - pts[i].0).max(1e-6);
        }
        let mut t = vec![0.0f32; m];
        t[0] = d[0];
        t[m - 1] = d[m - 2];
        for i in 1..m - 1 {
            t[i] = if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) / 2.0 };
        }
        (0..n)
            .map(|k| {
                let x = k as f32 / (n - 1) as f32;
                if x <= pts[0].0 {
                    return pts[0].1;
                }
                if x >= pts[m - 1].0 {
                    return pts[m - 1].1;
                }
                let i = pts.windows(2).position(|w| x >= w[0].0 && x <= w[1].0).unwrap_or(0);
                let (x0, y0) = pts[i];
                let (x1, y1) = pts[i + 1];
                let hh = x1 - x0;
                let s = (x - x0) / hh;
                let h00 = 2.0 * s * s * s - 3.0 * s * s + 1.0;
                let h10 = s * s * s - 2.0 * s * s + s;
                let h01 = -2.0 * s * s * s + 3.0 * s * s;
                let h11 = s * s * s - s * s;
                (h00 * y0 + h10 * hh * t[i] + h01 * y1 + h11 * hh * t[i + 1]).clamp(0.0, 1.0)
            })
            .collect()
    }
}

/// Apply brightness/contrast/gamma and an optional master curve.
pub fn tone(img: &mut Planes, brightness: f32, contrast: f32, gamma: f32, curve: &Curve) {
    let lut = if curve.is_identity() { None } else { Some(curve.lut(4096)) };
    if brightness == 0.0 && contrast == 0.0 && (gamma - 1.0).abs() < 1e-4 && lut.is_none() {
        return;
    }
    let nc = img.channels().min(3);
    let g = 1.0 / gamma.max(0.05);
    let k = (1.0 + contrast).max(0.0);
    for c in 0..nc {
        img.c[c].par_iter_mut().for_each(|v| {
            let mut x = v.clamp(0.0, 1.0).powf(g);
            x = (x - 0.5) * k + 0.5 + brightness;
            x = x.clamp(0.0, 1.0);
            if let Some(l) = &lut {
                x = l[(x * 4095.0) as usize];
            }
            *v = x;
        });
    }
}

/// Saturation adjustment (sRGB domain). 1.0 = unchanged.
pub fn saturation(img: &mut Planes, sat: f32) {
    if img.channels() < 3 || (sat - 1.0).abs() < 1e-4 {
        return;
    }
    let n = img.len();
    for i in 0..n {
        let l = 0.2126 * img.c[0][i] + 0.7152 * img.c[1][i] + 0.0722 * img.c[2][i];
        for c in 0..3 {
            img.c[c][i] = (l + (img.c[c][i] - l) * sat).clamp(0.0, 1.0);
        }
    }
}
