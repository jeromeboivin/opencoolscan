//! Shadows/Highlights: lifts dark areas and darkens bright ones from a local estimate
//! of their tone, as Photoshop's tool of that name does (an independent implementation;
//! it does not match it pixel for pixel).

use rayon::prelude::*;

use super::enhance::guided_self;
use super::planes::Planes;

/// Resolution the radii are given at (the LS-40's full resolution).
const FULL_RES: f32 = 2900.0;

/// Edge-preserving filter regularisation: steps of the local tone much larger than
/// `sqrt(EDGE_EPS)` (a dark tree against the sky) are kept in the tone estimate, so the
/// adjustment stops at them (no halo); smaller detail is averaged away.
const EDGE_EPS: f32 = 0.003;

/// One end of the tonal range (shadows or highlights).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ToneRange {
    /// Strength 0..1 (0 = off).
    pub amount: f32,
    /// Tonal width 0..1: how far into the midtones the adjustment reaches.
    pub tone: f32,
    /// Size of the neighbourhood that decides whether a pixel is in the shadows (or the
    /// highlights), in pixels of a full-resolution scan (2900 dpi).
    pub radius: f32,
}

impl Default for ToneRange {
    fn default() -> Self {
        ToneRange {
            amount: 0.0,
            tone: 0.5,
            radius: 150.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ShadowsHighlights {
    pub shadows: ToneRange,
    pub highlights: ToneRange,
    /// Saturation of the adjusted areas -1..1 (Photoshop's "Color").
    pub color: f32,
    /// Contrast of the midtones -1..1.
    pub midtone_contrast: f32,
}

impl Default for ShadowsHighlights {
    fn default() -> Self {
        ShadowsHighlights {
            shadows: ToneRange::default(),
            highlights: ToneRange::default(),
            color: 0.2,
            midtone_contrast: 0.0,
        }
    }
}

impl ShadowsHighlights {
    /// True when the adjustment leaves every picture as it is.
    pub fn is_identity(&self) -> bool {
        self.shadows.amount <= 0.0 && self.highlights.amount <= 0.0 && self.midtone_contrast == 0.0
    }
}

/// Strongest gain of the shadows (at black, Amount 100 %), minus one.
const LIFT: f32 = 2.5;

/// Gain of a pixel whose local tone is `b`: 1 + LIFT·amount at black, falling smoothly to
/// 1 at the tonal width. `b · gain(b)` is monotonic (a darker area never ends up brighter
/// than a lighter one) since LIFT < 3.
fn gain(b: f32, r: &ToneRange) -> f32 {
    let t = r.tone.clamp(0.01, 1.0);
    let u = (b / t).clamp(0.0, 1.0);
    1.0 + LIFT * r.amount.clamp(0.0, 1.0) * (1.0 - u) * (1.0 - u)
}

/// S-curve (or its inverse) that changes the midtones' slope by `1 + mc / 2` and the
/// ends' by `1 - mc / 2`; monotonic for `mc` in -1..1.
fn midtone_contrast(y: f32, mc: f32) -> f32 {
    if mc == 0.0 {
        return y;
    }
    let tau = std::f32::consts::TAU;
    y - 0.5 * mc.clamp(-1.0, 1.0) * (tau * y.clamp(0.0, 1.0)).sin() / tau
}

/// Apply Shadows/Highlights to a display-encoded picture scanned at `res` dpi.
pub fn apply(img: &mut Planes, s: &ShadowsHighlights, res: u32) {
    if s.is_identity() || img.is_empty() {
        return;
    }
    let (w, h) = (img.width, img.height);
    let l = img.luma();
    // local tone of each end, at its own radius (shared when they are the same)
    let scale = res.max(1) as f32 / FULL_RES;
    let local = |r: &ToneRange| -> Option<Vec<f32>> {
        (r.amount > 0.0).then(|| guided_self(&l, w, h, r.radius * scale, EDGE_EPS))
    };
    let bs = local(&s.shadows);
    let bh = if s.highlights.radius == s.shadows.radius && bs.is_some() {
        None
    } else {
        local(&s.highlights)
    };
    let bh = bh.as_ref().or(bs.as_ref());
    // per pixel: luminance gain, and saturation of the colour around the luminance
    let ks: Vec<(f32, f32)> = (0..img.len())
        .into_par_iter()
        .map(|i| {
            let y = l[i];
            // shadows: a gain; highlights: the same on the picture's negative
            let y1 = bs.as_ref().map_or(y, |b| y * gain(b[i], &s.shadows));
            let y2 = bh.map_or(y1, |b| 1.0 - (1.0 - y1) * gain(1.0 - b[i], &s.highlights));
            let y3 = midtone_contrast(y2, s.midtone_contrast);
            let k = if y > 1e-6 { y3 / y } else { 1.0 };
            // Color: more (or less) saturation where the tones were moved
            let sat = (1.0 + s.color * k.ln().abs().min(1.0)).max(0.0);
            (k, sat)
        })
        .collect();
    let nc = img.channels().min(3);
    if nc < 3 {
        img.c[0]
            .par_iter_mut()
            .zip(ks.par_iter())
            .for_each(|(v, &(k, _))| *v *= k);
        return;
    }
    let (c0, rest) = img.c.split_at_mut(1);
    let (c1, c2) = rest.split_at_mut(1);
    c0[0]
        .par_iter_mut()
        .zip(c1[0].par_iter_mut())
        .zip(c2[0].par_iter_mut())
        .zip(ks.par_iter().zip(l.par_iter()))
        .for_each(|(((r, g), b), (&(k, sat), &y))| {
            for v in [r, g, b] {
                *v = k * (y + (*v - y) * sat);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A gray picture from a function of (x, y).
    fn gray(w: usize, h: usize, f: impl Fn(usize, usize) -> f32) -> Planes {
        let mut p = Planes::new(w, h, 1);
        for y in 0..h {
            for x in 0..w {
                p.c[0][y * w + x] = f(x, y);
            }
        }
        p
    }

    fn mean(p: &Planes, c: usize, xs: std::ops::Range<usize>, ys: std::ops::Range<usize>) -> f32 {
        let mut s = 0.0;
        let n = (xs.len() * ys.len()) as f32;
        for y in ys {
            for x in xs.clone() {
                s += p.c[c][y * p.width + x];
            }
        }
        s / n
    }

    fn with(shadows: f32, highlights: f32) -> ShadowsHighlights {
        let mut s = ShadowsHighlights::default();
        s.shadows.amount = shadows;
        s.highlights.amount = highlights;
        s
    }

    #[test]
    fn shadows_amount_lifts_a_dark_area() {
        let mut p = gray(64, 64, |_, _| 0.1);
        apply(&mut p, &with(1.0, 0.0), 2900);
        let m = mean(&p, 0, 0..64, 0..64);
        assert!(m > 0.2, "dark area 0.1 → {m}");
    }

    #[test]
    fn highlights_amount_darkens_a_bright_area() {
        let mut p = gray(64, 64, |_, _| 0.9);
        apply(&mut p, &with(0.0, 1.0), 2900);
        let m = mean(&p, 0, 0..64, 0..64);
        assert!(m < 0.8, "bright area 0.9 → {m}");
    }

    /// Mean of a flat picture of level `v` after the adjustment.
    fn flat(v: f32, s: &ShadowsHighlights) -> f32 {
        let mut p = gray(32, 32, |_, _| v);
        apply(&mut p, s, 2900);
        mean(&p, 0, 0..32, 0..32)
    }

    #[test]
    fn tone_limits_how_far_into_the_midtones_each_acts() {
        let mut s = with(1.0, 0.0);
        s.shadows.tone = 0.25;
        assert!(
            (flat(0.4, &s) - 0.4).abs() < 1e-4,
            "narrow shadows leave 0.4 alone"
        );
        assert!(flat(0.1, &s) > 0.15, "narrow shadows still lift 0.1");
        s.shadows.tone = 0.75;
        assert!(flat(0.4, &s) > 0.45, "wide shadows lift 0.4");
        let mut s = with(0.0, 1.0);
        s.highlights.tone = 0.25;
        assert!(
            (flat(0.6, &s) - 0.6).abs() < 1e-4,
            "narrow highlights leave 0.6 alone"
        );
        assert!(flat(0.9, &s) < 0.85, "narrow highlights still darken 0.9");
        s.highlights.tone = 0.75;
        assert!(flat(0.6, &s) < 0.55, "wide highlights darken 0.6");
    }

    #[test]
    fn amounts_at_zero_change_nothing() {
        let w = 40;
        let mut p = Planes::new(w, 30, 3);
        for c in 0..3 {
            for (i, v) in p.c[c].iter_mut().enumerate() {
                *v = ((i * 37 + c * 11) % 101) as f32 / 100.0;
            }
        }
        let before = p.clone();
        apply(&mut p, &ShadowsHighlights::default(), 2900);
        assert!(p == before, "the picture changed");
    }

    fn std_dev(p: &Planes, xs: std::ops::Range<usize>, ys: std::ops::Range<usize>) -> f32 {
        let m = mean(p, 0, xs.clone(), ys.clone());
        let mut s = 0.0;
        let n = (xs.len() * ys.len()) as f32;
        for y in ys {
            for x in xs.clone() {
                s += (p.c[0][y * p.width + x] - m).powi(2);
            }
        }
        (s / n).sqrt()
    }

    #[test]
    fn lifted_shadows_keep_the_contrast_of_their_detail() {
        // fine texture (4 px checker) on a dark area
        let tex = |x: usize, y: usize| {
            if (x / 2 + y / 2).is_multiple_of(2) {
                0.08
            } else {
                0.12
            }
        };
        let mut p = gray(128, 128, tex);
        let (m0, d0) = (mean(&p, 0, 16..112, 16..112), std_dev(&p, 16..112, 16..112));
        apply(&mut p, &with(1.0, 0.0), 2900);
        let (m1, d1) = (mean(&p, 0, 16..112, 16..112), std_dev(&p, 16..112, 16..112));
        assert!(m1 > m0 * 1.5, "lifted {m0} → {m1}");
        // the detail grows with the area's brightness: same relative contrast
        let (c0, c1) = (d0 / m0, d1 / m1);
        assert!((c1 - c0).abs() < c0 * 0.1, "relative contrast {c0} → {c1}");
    }

    /// Dark textured subject (left) against a bright textured sky (right).
    fn edge_scene(x: usize, y: usize) -> f32 {
        let t = if (x / 2 + y / 2).is_multiple_of(2) {
            -0.01
        } else {
            0.01
        };
        if x < 200 {
            0.08 + t
        } else {
            0.85 + t
        }
    }

    #[test]
    fn no_halo_at_a_strong_edge_with_a_large_radius() {
        let (w, h) = (400, 100);
        let orig = gray(w, h, edge_scene);
        let ys = 10..90;
        // shadows: the subject is lifted as much next to the sky as far from it, and the
        // sky next to the subject is not lifted
        let mut p = orig.clone();
        apply(&mut p, &with(1.0, 0.0), 2900); // radius 150 px
        let lift = |xs: std::ops::Range<usize>| {
            mean(&p, 0, xs.clone(), ys.clone()) - mean(&orig, 0, xs, ys.clone())
        };
        let (far, near) = (lift(0..40), lift(190..198));
        assert!(far > 0.05, "subject lifted {far}");
        assert!(
            near > far * 0.85,
            "subject lift next to the sky {near} vs {far}"
        );
        let sky = lift(202..210);
        assert!(
            sky.abs() < 2.0 / 255.0,
            "sky next to the subject moved {sky}"
        );
        // highlights: the same at the other end
        let mut p = orig.clone();
        apply(&mut p, &with(0.0, 1.0), 2900);
        let dark = |xs: std::ops::Range<usize>| {
            mean(&orig, 0, xs.clone(), ys.clone()) - mean(&p, 0, xs, ys.clone())
        };
        let (far, near) = (dark(360..400), dark(202..210));
        assert!(far > 0.05, "sky darkened {far}");
        assert!(
            near > far * 0.85,
            "sky darkening next to the subject {near} vs {far}"
        );
        let subj = dark(190..198);
        assert!(
            subj.abs() < 2.0 / 255.0,
            "subject next to the sky moved {subj}"
        );
    }

    #[test]
    fn preview_and_full_resolution_scan_look_the_same() {
        // dark picture with soft, large-scale tone variations and fine grain, scanned
        // at 2900 dpi and previewed at a quarter of that
        let scene = |x: usize, y: usize| {
            let (x, y) = (x as f32, y as f32);
            let grain = if (x as usize / 2 + y as usize / 2).is_multiple_of(2) {
                -0.01
            } else {
                0.01
            };
            0.2 + 0.08 * (x / 60.0).sin() * (y / 45.0).cos() + grain
        };
        let full = gray(800, 320, scene);
        let preview = Planes::from_raw(&full.to_raw(2900, 2900).downsample(4));
        let mut s = with(0.8, 0.0);
        s.shadows.radius = 120.0;
        let mut a = full;
        apply(&mut a, &s, 2900);
        let a = Planes::from_raw(&a.to_raw(2900, 2900).downsample(4));
        let mut b = preview;
        apply(&mut b, &s, 725);
        let n = a.len() as f32;
        let d = a.c[0]
            .iter()
            .zip(&b.c[0])
            .map(|(x, y)| (x - y).abs())
            .sum::<f32>()
            / n;
        assert!(
            d < 0.0015,
            "preview differs from the scan by {d} on average"
        );
    }

    /// Relative saturation (spread of the channels over the luminance) of a flat colour
    /// after the adjustment.
    fn saturation_after(rgb: [f32; 3], s: &ShadowsHighlights) -> f32 {
        let mut p = Planes::new(16, 16, 3);
        for (plane, v) in p.c.iter_mut().zip(rgb) {
            plane.fill(v);
        }
        apply(&mut p, s, 2900);
        let px = [p.c[0][0], p.c[1][0], p.c[2][0]];
        let y = 0.2126 * px[0] + 0.7152 * px[1] + 0.0722 * px[2];
        (px[0].max(px[1]).max(px[2]) - px[0].min(px[1]).min(px[2])) / y
    }

    #[test]
    fn color_sets_the_saturation_of_the_adjusted_areas_only() {
        let dark = [0.12, 0.08, 0.06];
        let sat0 = saturation_after(dark, &ShadowsHighlights::default());
        let mut s = with(1.0, 0.0);
        s.color = 0.0;
        let neutral = saturation_after(dark, &s);
        assert!(
            (neutral - sat0).abs() < sat0 * 0.02,
            "Color 0 keeps it: {sat0} → {neutral}"
        );
        s.color = 0.5;
        let more = saturation_after(dark, &s);
        assert!(more > sat0 * 1.15, "Color +50 saturates: {sat0} → {more}");
        s.color = -0.5;
        let less = saturation_after(dark, &s);
        assert!(less < sat0 * 0.85, "Color -50 desaturates: {sat0} → {less}");
        // a midtone colour beyond the shadows' tonal width is left alone
        let mid = [0.7, 0.5, 0.4];
        let m0 = saturation_after(mid, &ShadowsHighlights::default());
        s.color = 1.0;
        let m1 = saturation_after(mid, &s);
        assert!((m1 - m0).abs() < 1e-4, "midtone {m0} → {m1}");
    }

    #[test]
    fn midtone_contrast_spreads_the_midtones_and_spares_black_and_white() {
        let mut s = ShadowsHighlights {
            midtone_contrast: 0.5,
            ..Default::default()
        };
        let (lo, hi) = (flat(0.4, &s), flat(0.6, &s));
        assert!(
            lo < 0.385 && hi > 0.615,
            "more contrast: 0.4 → {lo}, 0.6 → {hi}"
        );
        for v in [0.02, 0.98] {
            let o = flat(v, &s);
            assert!((o - v).abs() < 0.01, "{v} → {o}");
        }
        s.midtone_contrast = -0.5;
        let (lo, hi) = (flat(0.4, &s), flat(0.6, &s));
        assert!(
            lo > 0.415 && hi < 0.585,
            "less contrast: 0.4 → {lo}, 0.6 → {hi}"
        );
    }

    #[test]
    fn the_pipeline_lifts_the_preview_and_the_scan_alike() {
        use crate::process::{process, FilmType, ProcessSettings};
        // a slide: dark subject with soft tone variations next to a bright sky
        let (w, h) = (800u32, 320u32);
        let mut raw = crate::image::RawImage::new(w, h, 3, 2900, 2900, 16);
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f32, y as f32);
                let t = if x < 560 {
                    0.04 + 0.02 * (fx / 60.0).sin() * (fy / 45.0).cos()
                } else {
                    0.85
                };
                for c in 0..3 {
                    raw.set(x, y, c, (t * [1.0, 0.9, 0.8][c as usize] * 65535.0) as u16);
                }
            }
        }
        let mut s = ProcessSettings {
            film: FilmType::Positive,
            auto_levels: 0.0,
            rotate: 0,
            ..Default::default()
        };
        s.shadows_highlights.shadows.amount = 1.0;
        let (plain, _) = process(
            &raw.downsample(4),
            &ProcessSettings {
                shadows_highlights: Default::default(),
                ..s.clone()
            },
        );
        let (scan, _) = process(&raw, &s);
        let scan = scan.downsample(4);
        let (preview, _) = process(&raw.downsample(4), &s);
        let at = |img: &crate::image::RawImage, i: usize| img.data[i] as f32 / 65535.0;
        let n = preview.data.len();
        let lift = (0..n).map(|i| at(&preview, i) - at(&plain, i)).sum::<f32>() / n as f32;
        assert!(lift > 0.03, "the preview is lifted ({lift})");
        let d = (0..n)
            .map(|i| (at(&preview, i) - at(&scan, i)).abs())
            .sum::<f32>()
            / n as f32;
        assert!(d < 0.003, "preview differs from the scan by {d} on average");
    }
}
