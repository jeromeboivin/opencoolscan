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
        img.c[c]
            .par_iter_mut()
            .for_each(|v| *v = ((*v - lo) / (hi - lo)).clamp(0.0, 1.0));
        mids[c] = ((q[1] - lo) / (hi - lo)).clamp(0.05, 0.95);
    }
    // gamma per channel so medians align with the mean median (grey-world on mid-tones)
    let target = (mids[0] + mids[1] + mids[2]) / 3.0;
    for c in 0..3 {
        let g = target.ln() / mids[c].ln();
        img.c[c].par_iter_mut().for_each(|v| *v = v.powf(g));
    }
    for c in 0..3 {
        img.c[c]
            .par_iter_mut()
            .zip(orig.c[c].par_iter())
            .for_each(|(v, &o)| *v = o + (*v - o) * amount);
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
        img.c[0]
            .par_iter_mut()
            .zip(g.par_iter())
            .for_each(|(v, &s)| *v += (s - *v) * amount);
        return;
    }
    // YCbCr split
    let n = w * h;
    let y: Vec<f32> = (0..n)
        .into_par_iter()
        .map(|i| 0.299 * img.c[0][i] + 0.587 * img.c[1][i] + 0.114 * img.c[2][i])
        .collect();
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
    let a: Vec<f32> = mean
        .par_iter()
        .zip(mean_sq.par_iter())
        .map(|(&m, &m2)| {
            let var = (m2 - m * m).max(0.0);
            var / (var + eps)
        })
        .collect();
    let b: Vec<f32> = mean
        .par_iter()
        .zip(a.par_iter())
        .map(|(&m, &a)| m - a * m)
        .collect();
    let ma = super::planes::box_blur(&a, w, h, r);
    let mb = super::planes::box_blur(&b, w, h, r);
    p.par_iter()
        .zip(ma.par_iter().zip(mb.par_iter()))
        .map(|(&v, (&a, &b))| a * v + b)
        .collect()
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
        img.c[c]
            .par_iter_mut()
            .zip(gain.par_iter())
            .for_each(|(v, &g)| {
                // apply in a way that keeps whites from blowing: soft clip
                let x = *v * g;
                *v = if x > 0.9 {
                    0.9 + 0.1 * (1.0 - (-(x - 0.9) * 10.0).exp())
                } else {
                    x
                };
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
        img.c[c]
            .par_iter_mut()
            .zip(blur.par_iter())
            .for_each(|(v, &b)| {
                let d = *v - b;
                if d.abs() > threshold {
                    *v = (*v + amount * d).clamp(0.0, 1.0);
                }
            });
    }
}

/// Input/output levels applied around a [`Curve`] (Nikon Scan's black, gray and white
/// point sliders): input is normalised to `in_black..in_white`, raised to `1/gamma`,
/// passed through the curve, then mapped to `out_black..out_white`.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Levels {
    pub in_black: f32,
    pub in_white: f32,
    pub gamma: f32,
    pub out_black: f32,
    pub out_white: f32,
}

impl Default for Levels {
    fn default() -> Self {
        Levels {
            in_black: 0.0,
            in_white: 1.0,
            gamma: 1.0,
            out_black: 0.0,
            out_white: 1.0,
        }
    }
}

impl Levels {
    pub fn is_identity(&self) -> bool {
        *self == Levels::default()
    }
    fn input(&self, x: f32) -> f32 {
        let t = ((x - self.in_black) / (self.in_white - self.in_black).max(1e-4)).clamp(0.0, 1.0);
        if (self.gamma - 1.0).abs() < 1e-4 {
            t
        } else {
            t.powf(1.0 / self.gamma.max(0.05))
        }
    }
    fn output(&self, y: f32) -> f32 {
        self.out_black + (self.out_white - self.out_black) * y
    }
}

/// Tone curve through control points (x,y in 0..1), monotone cubic interpolation,
/// with optional input/output [`Levels`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Curve {
    pub points: Vec<(f32, f32)>,
    #[serde(default)]
    pub levels: Levels,
}

impl Default for Curve {
    fn default() -> Self {
        Curve {
            points: vec![(0.0, 0.0), (1.0, 1.0)],
            levels: Levels::default(),
        }
    }
}

impl Curve {
    pub fn is_identity(&self) -> bool {
        self.points.iter().all(|(x, y)| (x - y).abs() < 1e-4) && self.levels.is_identity()
    }

    /// The curve as a lookup table of `n` entries over 0..1, levels included.
    pub fn lut(&self, n: usize) -> Vec<f32> {
        let raw = self.spline_lut(n);
        if self.levels.is_identity() {
            return raw;
        }
        (0..n)
            .map(|k| {
                let t = self.levels.input(k as f32 / (n - 1) as f32);
                let y = raw[((t * (n - 1) as f32).round() as usize).min(n - 1)];
                self.levels.output(y).clamp(0.0, 1.0)
            })
            .collect()
    }

    /// The control-point spline alone (no levels).
    pub fn spline_lut(&self, n: usize) -> Vec<f32> {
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
            t[i] = if d[i - 1] * d[i] <= 0.0 {
                0.0
            } else {
                (d[i - 1] + d[i]) / 2.0
            };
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
                let i = pts
                    .windows(2)
                    .position(|w| x >= w[0].0 && x <= w[1].0)
                    .unwrap_or(0);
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
    let lut = if curve.is_identity() {
        None
    } else {
        Some(curve.lut(4096))
    };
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

/// Per-channel curves (R, G, B) on sRGB-encoded data; gray images use the green curve.
pub fn channel_curves(img: &mut Planes, curves: &[Curve; 3]) {
    let nc = img.channels().min(3);
    for c in 0..nc {
        let curve = if nc == 1 { &curves[1] } else { &curves[c] };
        if curve.is_identity() {
            continue;
        }
        let lut = curve.lut(4096);
        img.c[c]
            .par_iter_mut()
            .for_each(|v| *v = lut[(v.clamp(0.0, 1.0) * 4095.0) as usize]);
    }
}

/// Colour balance: per-channel mid-tone shift, `k` in -1..1 per channel (0 = neutral).
/// Like a per-channel gamma, so black and white stay put.
pub fn color_balance(img: &mut Planes, k: [f32; 3]) {
    if img.channels() < 3 {
        return;
    }
    for (plane, k) in img.c.iter_mut().zip(k) {
        if k.abs() < 1e-4 {
            continue;
        }
        let g = 2f32.powf(-k.clamp(-1.0, 1.0));
        plane
            .par_iter_mut()
            .for_each(|v| *v = v.clamp(0.0, 1.0).powf(g));
    }
}

/// LCH editor settings (Nikon Scan's "LCH Editor" palette).
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Lch {
    pub lightness: Curve,
    pub chroma: Curve,
    pub hue: Curve,
}

impl Lch {
    pub fn is_identity(&self) -> bool {
        self.lightness.is_identity() && self.chroma.is_identity() && self.hue.is_identity()
    }
}

/// Largest chroma (in YCbCr units) mapped to 1.0 on the chroma curve.
const CHROMA_MAX: f32 = 0.5;

/// Apply the LCH curves in a luma / chroma / hue decomposition of YCbCr (sRGB-encoded).
pub fn lch(img: &mut Planes, s: &Lch) {
    if s.is_identity() {
        return;
    }
    let l_lut = s.lightness.lut(4096);
    if img.channels() < 3 {
        img.c[0]
            .par_iter_mut()
            .for_each(|v| *v = l_lut[(v.clamp(0.0, 1.0) * 4095.0) as usize]);
        return;
    }
    let c_lut = (!s.chroma.is_identity()).then(|| s.chroma.lut(4096));
    let h_lut = (!s.hue.is_identity()).then(|| s.hue.lut(4096));
    let n = img.len();
    let (r, rest) = img.c.split_at_mut(1);
    let (g, b) = rest.split_at_mut(1);
    let (r, g, b) = (&mut r[0], &mut g[0], &mut b[0]);
    r[..n]
        .par_iter_mut()
        .zip(g[..n].par_iter_mut())
        .zip(b[..n].par_iter_mut())
        .for_each(|((r, g), b)| {
            let y = 0.299 * *r + 0.587 * *g + 0.114 * *b;
            let cb = (*b - y) * 0.564;
            let cr = (*r - y) * 0.713;
            let y2 = l_lut[(y.clamp(0.0, 1.0) * 4095.0) as usize];
            let mut chroma = (cb * cb + cr * cr).sqrt();
            let mut hue = cr.atan2(cb); // -pi..pi
            if let Some(l) = &c_lut {
                let x = (chroma / CHROMA_MAX).clamp(0.0, 1.0);
                chroma = l[(x * 4095.0) as usize] * CHROMA_MAX;
            }
            if let Some(l) = &h_lut {
                let x = (hue / std::f32::consts::TAU).rem_euclid(1.0);
                hue = l[(x * 4095.0) as usize] * std::f32::consts::TAU;
            }
            let (cb2, cr2) = (chroma * hue.cos(), chroma * hue.sin());
            let rr = y2 + cr2 / 0.713;
            let bb = y2 + cb2 / 0.564;
            let gg = (y2 - 0.299 * rr - 0.114 * bb) / 0.587;
            *r = rr.clamp(0.0, 1.0);
            *g = gg.clamp(0.0, 1.0);
            *b = bb.clamp(0.0, 1.0);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: f32, g: f32, b: f32) -> Planes {
        let mut p = Planes::new(1, 1, 3);
        p.c[0][0] = r;
        p.c[1][0] = g;
        p.c[2][0] = b;
        p
    }

    #[test]
    fn identity_lch_keeps_colours() {
        let mut p = rgb(0.7, 0.3, 0.2);
        let mut s = Lch::default();
        lch(&mut p, &s);
        assert_eq!((p.c[0][0], p.c[1][0], p.c[2][0]), (0.7, 0.3, 0.2));
        // a non-identity lightness curve that is identity on this luma still round-trips
        s.lightness.points = vec![(0.0, 0.0), (0.999, 0.999), (1.0, 1.0)];
        s.chroma.points = vec![(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)];
        s.chroma.points[1].1 = 0.5;
        lch(&mut p, &s);
        assert!(
            (p.c[0][0] - 0.7).abs() < 0.01
                && (p.c[1][0] - 0.3).abs() < 0.01
                && (p.c[2][0] - 0.2).abs() < 0.01
        );
    }

    #[test]
    fn zero_chroma_curve_makes_gray() {
        let mut p = rgb(0.8, 0.4, 0.1);
        let s = Lch {
            chroma: Curve {
                points: vec![(0.0, 0.0), (1.0, 0.0)],
                ..Default::default()
            },
            ..Default::default()
        };
        lch(&mut p, &s);
        assert!((p.c[0][0] - p.c[1][0]).abs() < 0.01 && (p.c[1][0] - p.c[2][0]).abs() < 0.01);
    }

    #[test]
    fn color_balance_shifts_mid_tones_only() {
        let mut p = rgb(0.5, 0.5, 0.0);
        p.c[2][0] = 1.0;
        color_balance(&mut p, [0.5, -0.5, 0.5]);
        assert!(p.c[0][0] > 0.5, "red up");
        assert!(p.c[1][0] < 0.5, "green down");
        assert!((p.c[2][0] - 1.0).abs() < 1e-6, "white stays white");
    }

    #[test]
    fn levels_map_black_white_and_gamma() {
        let mut c = Curve::default();
        c.levels = Levels {
            in_black: 0.2,
            in_white: 0.8,
            gamma: 1.0,
            out_black: 0.1,
            out_white: 0.9,
        };
        let l = c.lut(1001);
        assert!(
            (l[200] - 0.1).abs() < 0.01
                && (l[800] - 0.9).abs() < 0.01
                && (l[500] - 0.5).abs() < 0.01
        );
        c.levels = Levels {
            gamma: 2.0,
            ..Default::default()
        };
        assert!(c.lut(1001)[250] > 0.45, "gamma 2 brightens mid-tones");
        assert!(!c.is_identity());
    }

    #[test]
    fn channel_curve_only_touches_its_channel() {
        let mut p = rgb(0.5, 0.5, 0.5);
        let mut curves: [Curve; 3] = Default::default();
        curves[2].points = vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)];
        channel_curves(&mut p, &curves);
        assert_eq!(p.c[0][0], 0.5);
        assert!((p.c[2][0] - 0.25).abs() < 0.01);
    }
}
