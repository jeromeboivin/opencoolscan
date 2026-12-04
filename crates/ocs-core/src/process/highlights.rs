//! Highlight recovery and highlight clarity: more detail in the brightest tones (a sky)
//! without changing the rest of the picture.

use rayon::prelude::*;

use super::planes::{gauss_blur, Planes};

/// Display-encoded level from which highlight recovery starts compressing: below it
/// the picture is left exactly as it is.
pub const KNEE: f32 = 0.75;

/// Highlight recovery: `unclipped` is the rendering with what lies beyond white kept
/// (values above 1), `clipped` the picture as it would be shown (may come from an HDR
/// fusion). Tones above [`KNEE`] are compressed with a smooth shoulder so that the
/// brightest of the picture lands just under white: what clipped shows its detail
/// again.
/// The brightest channel drives the shoulder, so colours keep their hue. `amount`
/// 0..1 blends from the clipped picture to the full recovery.
pub fn recover(clipped: &mut Planes, unclipped: &Planes, amount: f32) {
    let a = amount.clamp(0.0, 1.0);
    let nc = clipped.channels().min(unclipped.channels()).min(3);
    if a <= 0.0 || nc == 0 {
        return;
    }
    let n = clipped.len();
    let peak = |i: usize| (0..nc).fold(0.0f32, |m, c| m.max(unclipped.c[c][i]));
    // the brightest of the picture (a few stray pixels may stay clipped)
    let step = (n / 400_000).max(1);
    let mut top: Vec<f32> = (0..n)
        .step_by(step)
        .map(peak)
        .filter(|&m| m > 1.0)
        .collect();
    if top.is_empty() {
        return; // nothing beyond white
    }
    // white goes to the 99.97th percentile of the picture (a few stray pixels may stay
    // clipped): its rank among the values beyond white
    let share = top.len() as f32 / n.div_ceil(step) as f32;
    let within = 1.0 - 0.0003 / share;
    if within <= 0.0 {
        return; // only stray pixels clip
    }
    top.sort_by(f32::total_cmp);
    let k = (within * (top.len() - 1) as f32).round() as usize;
    let umax = top[k.min(top.len() - 1)].max(1.0 + 1e-3);
    // shoulder x / (1 + x / l) above the knee: slope 1 at the knee (no visible
    // break), still rising at the top (no flat white), the brightest at 0.98
    let (top_out, big_r) = (0.98 - KNEE, umax - KNEE);
    if big_r <= top_out {
        return; // already fits
    }
    let l = big_r / (big_r / top_out - 1.0);
    let shoulder = |u: f32| -> f32 {
        if u <= KNEE {
            u
        } else {
            let x = u - KNEE;
            KNEE + x / (1.0 + x / l)
        }
    };
    let outs: Vec<(usize, f32)> = (0..n)
        .into_par_iter()
        .filter_map(|i| {
            let m = peak(i);
            (m > KNEE).then(|| (i, shoulder(m) / m))
        })
        .collect();
    for (i, f) in outs {
        for c in 0..nc {
            let full = unclipped.c[c][i] * f;
            let v = &mut clipped.c[c][i];
            *v = (*v + a * (full - *v)).clamp(0.0, 1.0);
        }
    }
}

/// Highlight clarity: local contrast of cloud-sized detail in the bright tones, with
/// their grain reduced; tones below the highlights are left alone. `res` = scan
/// resolution in dpi (detail sizes follow it).
pub fn clarity(p: &mut Planes, amount: f32, res: u32) {
    let a = amount.clamp(0.0, 1.0);
    let nc = p.channels().min(3);
    if a <= 0.0 || nc == 0 {
        return;
    }
    let (w, h) = (p.width, p.height);
    let k = res.max(1) as f32 / 2900.0;
    let (s_fine, s_large) = ((2.5 * k).max(0.8), (60.0 * k).max(6.0));
    // where: the bright regions (the mask follows the large-scale brightness, so that
    // it does not flicker with the grain)
    let lum: Vec<f32> = if nc >= 3 {
        (0..w * h)
            .into_par_iter()
            .map(|i| 0.2126 * p.c[0][i] + 0.7152 * p.c[1][i] + 0.0722 * p.c[2][i])
            .collect()
    } else {
        p.c[0].clone()
    };
    let lum_l = gauss_blur(&lum, w, h, s_large);
    let mask: Vec<f32> = lum_l
        .par_iter()
        .map(|&l| {
            let t = ((l - 0.55) / 0.25).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        })
        .collect();
    if mask.iter().all(|&m| m == 0.0) {
        return;
    }
    for c in 0..nc {
        let x = &p.c[c];
        let b_fine = gauss_blur(x, w, h, s_fine);
        let b_large = gauss_blur(&b_fine, w, h, s_large);
        let out: Vec<f32> = (0..w * h)
            .into_par_iter()
            .map(|i| {
                let fine = x[i] - b_fine[i];
                let band = b_fine[i] - b_large[i];
                let m = mask[i] * a;
                (x[i] + m * (1.5 * band - 0.6 * fine)).clamp(0.0, 1.0)
            })
            .collect();
        p.c[c] = out;
    }
}

#[cfg(test)]
mod tests {
    use crate::image::RawImage;
    use crate::process::{process, FilmType, ProcessSettings};

    /// Left half dark, right half bright; `f(x, y)` = transmission of the right half.
    fn scan(f: &dyn Fn(u32, u32) -> f32, dark: f32) -> RawImage {
        let (w, h) = (320u32, 200u32);
        let mut img = RawImage::new(w, h, 3, 2900, 2900, 16);
        for y in 0..h {
            for x in 0..w {
                let t = if x < w / 2 {
                    dark + 0.1 * (y as f32 / h as f32)
                } else {
                    f(x, y)
                };
                for c in 0..3 {
                    img.set(x, y, c, (t.clamp(0.0, 1.0) * 65535.0) as u16);
                }
            }
        }
        img
    }

    fn noise(x: u32, y: u32) -> f32 {
        let mut v = x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663);
        v = v.wrapping_mul(1664525).wrapping_add(1013904223);
        (v >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    }

    /// White fraction and values of the left or right half of a rendering (rotate 0).
    fn half(img: &RawImage, right: bool) -> (f64, Vec<f64>) {
        let (w, h) = (img.width, img.height);
        let xs = if right {
            w / 2 + 4..w - 2
        } else {
            2..w / 2 - 4
        };
        let mut v = vec![];
        for y in 2..h - 2 {
            for x in xs.clone() {
                v.push(img.px(x, y, 0) as f64 / 65535.0);
            }
        }
        let white = v.iter().filter(|&&a| a >= 0.995).count() as f64 / v.len() as f64;
        (white, v)
    }

    fn check_recovery(film: FilmType, bright: &dyn Fn(u32, u32) -> f32, dark: f32) {
        let raw = scan(bright, dark);
        let mut s = ProcessSettings {
            film,
            auto_levels: 0.08,
            negative_white_clip: 0.08,
            rotate: 0,
            ..Default::default()
        };
        let (plain, _) = process(&raw, &s);
        s.highlight_recovery = 1.0;
        let (rec, _) = process(&raw, &s);
        let (w0, p0) = half(&plain, true);
        let (w1, p1) = half(&rec, true);
        assert!(w0 > 0.05, "{film:?}: the test picture clips ({w0})");
        assert!(w1 < w0 / 10.0, "{film:?}: white {w0} → {w1}");
        // where it was pure white, the texture is back
        let was_white: Vec<f64> = p0
            .iter()
            .zip(&p1)
            .filter(|(a, _)| **a >= 0.995)
            .map(|(_, b)| *b)
            .collect();
        let m = was_white.iter().sum::<f64>() / was_white.len() as f64;
        let sd = (was_white.iter().map(|b| (b - m).powi(2)).sum::<f64>() / was_white.len() as f64)
            .sqrt();
        assert!(sd > 0.005, "{film:?}: texture where it was white {sd}");
        // brighter stays brighter (no tone reversal)
        let mut pairs: Vec<(f64, f64)> = p0.iter().copied().zip(p1.iter().copied()).collect();
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(pairs
            .windows(2)
            .all(|w| w[0].0 >= 0.995 || w[1].1 >= w[0].1 - 1.0 / 255.0));
        // the dark half is left alone
        let (_, a) = half(&plain, false);
        let (_, b) = half(&rec, false);
        let d = a
            .iter()
            .zip(&b)
            .map(|(x, y)| (x - y).abs())
            .fold(0.0, f64::max);
        assert!(d < 2.0 / 255.0, "{film:?}: dark half moved by {d}");
    }

    #[test]
    fn recovery_brings_back_what_clips_and_leaves_the_rest() {
        // slide: bright = clear film
        check_recovery(
            FilmType::Positive,
            &|x, y| 0.7 + 0.25 * ((x as f32 / 9.0).sin() * (y as f32 / 7.0).cos()),
            0.1,
        );
        // negative: bright in the picture = dense on the film
        check_recovery(
            FilmType::BwNegative,
            &|x, y| 0.05 + 0.03 * ((x as f32 / 9.0).sin() * (y as f32 / 7.0).cos()),
            0.6,
        );
    }

    /// Band (clouds-sized) and fine (grain-sized) detail of half a rendering.
    fn bands(img: &RawImage, right: bool) -> (f64, f64) {
        let (w, h) = (img.width as usize, img.height as usize);
        let g: Vec<f32> = (0..w * h)
            .map(|i| img.data[i * img.channels as usize] as f32 / 65535.0)
            .collect();
        let b2 = crate::process::planes::box_blur(&g, w, h, 2);
        let b12 = crate::process::planes::box_blur(&g, w, h, 12);
        let xs = if right {
            w / 2 + 16..w - 16
        } else {
            16..w / 2 - 16
        };
        let (mut fine, mut band, mut n) = (0.0, 0.0, 0.0);
        for y in 16..h - 16 {
            for x in xs.clone() {
                let i = y * w + x;
                fine += ((g[i] - b2[i]) as f64).powi(2);
                band += ((b2[i] - b12[i]) as f64).powi(2);
                n += 1.0;
            }
        }
        ((fine / n).sqrt(), (band / n).sqrt())
    }

    #[test]
    fn clarity_shows_the_clouds_not_the_grain_and_only_in_the_highlights() {
        // same texture in both halves: clouds (period ~40 px) + grain
        let tex = |x: u32, y: u32| {
            0.03 * ((x as f32 / 6.0).sin() * (y as f32 / 6.5).cos()) + 0.04 * noise(x, y)
        };
        // a small scan (725 dpi): detail sizes follow the resolution
        let raw = {
            let (w, h) = (320u32, 200u32);
            let mut img = RawImage::new(w, h, 3, 725, 725, 16);
            for y in 0..h {
                for x in 0..w {
                    let base = if x < w / 2 { 0.25 } else { 0.8 };
                    let t = (base + tex(x, y)).clamp(0.0, 1.0);
                    for c in 0..3 {
                        img.set(x, y, c, (t * 65535.0) as u16);
                    }
                }
            }
            img
        };
        let mut s = ProcessSettings {
            film: FilmType::Positive,
            auto_levels: 0.0,
            rotate: 0,
            ..Default::default()
        };
        let (plain, _) = process(&raw, &s);
        s.highlight_clarity = 1.0;
        let (cl, _) = process(&raw, &s);
        let (f0, b0) = bands(&plain, true);
        let (f1, b1) = bands(&cl, true);
        assert!(b1 > b0 * 1.5, "clouds {b0} → {b1}");
        assert!(f1 < f0, "grain {f0} → {f1}");
        let (fd0, bd0) = bands(&plain, false);
        let (fd1, bd1) = bands(&cl, false);
        assert!((bd1 - bd0).abs() < bd0 * 0.1, "dark clouds {bd0} → {bd1}");
        assert!((fd1 - fd0).abs() < fd0 * 0.1, "dark grain {fd0} → {fd1}");
    }
}
