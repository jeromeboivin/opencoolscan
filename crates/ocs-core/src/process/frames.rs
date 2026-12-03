//! Frame detection: split a strip (or a multi-frame overview scan) into individual
//! pictures, and trim film borders. Works on low resolution previews.
//!
//! The film travels along the image's Y axis in the LS-40 (strip adapter SA-21),
//! so frames are separated by horizontal gap bands.

use super::planes::{quantile, Planes};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameRect {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl FrameRect {
    pub fn width(&self) -> usize {
        self.x1 - self.x0
    }
    pub fn height(&self) -> usize {
        self.y1 - self.y0
    }
}

/// What the inter-frame gaps look like in the image given to the detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapLook {
    /// Clear film base (raw negatives).
    Bright,
    /// Opaque (slides, or negatives already inverted by the scanner).
    Dark,
}

fn profile(
    img: &Planes,
    along_y: bool,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
) -> (Vec<f32>, Vec<f32>) {
    let l = img.luma();
    let w = img.width;
    let n = if along_y { y1 - y0 } else { x1 - x0 };
    let mut mean = vec![0.0f32; n];
    let mut sd = vec![0.0f32; n];
    for k in 0..n {
        let (mut s, mut s2, mut cnt) = (0.0f64, 0.0f64, 0.0f64);
        if along_y {
            let y = y0 + k;
            for x in x0..x1 {
                let v = l[y * w + x] as f64;
                s += v;
                s2 += v * v;
                cnt += 1.0;
            }
        } else {
            let x = x0 + k;
            for y in y0..y1 {
                let v = l[y * w + x] as f64;
                s += v;
                s2 += v * v;
                cnt += 1.0;
            }
        }
        let m = s / cnt.max(1.0);
        mean[k] = m as f32;
        sd[k] = ((s2 / cnt.max(1.0) - m * m).max(0.0)).sqrt() as f32;
    }
    (mean, sd)
}

/// Gap likelihood (0..1) per row/column.
fn gap_score(mean: &[f32], sd: &[f32], look: GapLook) -> Vec<f32> {
    let mmax = mean.iter().cloned().fold(1e-6, f32::max);
    let mmin = mean.iter().cloned().fold(f32::MAX, f32::min);
    let smax = quantile(sd, 0.95).max(1e-6);
    mean.iter()
        .zip(sd)
        .map(|(&m, &s)| {
            let lvl = (m - mmin) / (mmax - mmin).max(1e-6);
            let lvl = match look {
                GapLook::Bright => lvl,
                GapLook::Dark => 1.0 - lvl,
            };
            let uni = (1.0 - s / smax).clamp(0.0, 1.0);
            lvl * uni
        })
        .collect()
}

/// Otsu threshold on values in 0..1.
fn otsu(v: &[f32]) -> f32 {
    let mut hist = [0usize; 256];
    for &x in v {
        hist[(x.clamp(0.0, 1.0) * 255.0) as usize] += 1;
    }
    let total = v.len() as f64;
    let sum_all: f64 = hist
        .iter()
        .enumerate()
        .map(|(i, &c)| i as f64 * c as f64)
        .sum();
    let (mut wb, mut sb, mut best, mut thr) = (0.0, 0.0, -1.0, 0usize);
    for (i, &c) in hist.iter().enumerate() {
        wb += c as f64;
        if wb == 0.0 {
            continue;
        }
        let wf = total - wb;
        if wf == 0.0 {
            break;
        }
        sb += i as f64 * c as f64;
        let mb = sb / wb;
        let mf = (sum_all - sb) / wf;
        let between = wb * wf * (mb - mf).powi(2);
        if between > best {
            best = between;
            thr = i;
        }
    }
    thr as f32 / 255.0
}

/// Runs of `true` as (start, end_exclusive).
fn runs(flags: &[bool]) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let mut start = None;
    for (i, &f) in flags.iter().enumerate() {
        match (f, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, flags.len()));
    }
    out
}

/// Detect frames along Y. `expected_len` = nominal frame length in pixels (e.g. 36 mm at
/// the preview resolution), used to split frames without visible gaps and reject noise.
pub fn detect_frames(img: &Planes, look: GapLook, expected_len: Option<f32>) -> Vec<FrameRect> {
    let (w, h) = (img.width, img.height);
    if w < 8 || h < 8 {
        return vec![FrameRect {
            x0: 0,
            y0: 0,
            x1: w,
            y1: h,
        }];
    }
    // Ignore the outer 10% across the film (sprocket holes / holder edges).
    let mx = w / 10;
    let (mean, sd) = profile(img, true, mx, w - mx, 0, h);
    let score = gap_score(&mean, &sd, look);
    let t = otsu(&score).max(0.35);
    let gaps: Vec<bool> = score.iter().map(|&s| s > t).collect();
    let content = runs(&gaps.iter().map(|g| !g).collect::<Vec<_>>());
    let min_len = expected_len.map(|e| e * 0.4).unwrap_or(h as f32 * 0.08) as usize;
    let mut frames = vec![];
    for (a, b) in content {
        if b - a < min_len {
            continue;
        }
        // Split over-long segments (adjacent frames without a visible gap).
        let pieces = match expected_len {
            Some(e) if e > 1.0 => ((b - a) as f32 / e).round().max(1.0) as usize,
            _ => 1,
        };
        let step = (b - a) as f32 / pieces as f32;
        for k in 0..pieces {
            let y0 = a + (k as f32 * step) as usize;
            let y1 = a + ((k + 1) as f32 * step) as usize;
            let (x0, x1) = trim_x(img, look, y0, y1);
            frames.push(FrameRect { x0, y0, x1, y1 });
        }
    }
    if frames.is_empty() {
        frames.push(FrameRect {
            x0: 0,
            y0: 0,
            x1: w,
            y1: h,
        });
    }
    frames
}

/// Find the picture's horizontal extent between film borders.
fn trim_x(img: &Planes, look: GapLook, y0: usize, y1: usize) -> (usize, usize) {
    let w = img.width;
    let (mean, sd) = profile(img, false, 0, w, y0, y1);
    let score = gap_score(&mean, &sd, look);
    let t = otsu(&score).max(0.35);
    let content = runs(&score.iter().map(|&s| s <= t).collect::<Vec<_>>());
    content
        .into_iter()
        .max_by_key(|(a, b)| b - a)
        .filter(|(a, b)| b - a > w / 3)
        .unwrap_or((0, w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_three_frames() {
        let (w, h) = (60, 330);
        let mut p = Planes::new(w, h, 3);
        for y in 0..h {
            for x in 0..w {
                // gaps (bright base) at 0..10, 110..120, 220..230, 320..330
                let in_gap = y % 110 < 10;
                let v = if in_gap {
                    0.9
                } else {
                    0.2 + 0.3 * (((x * 7 + y * 13) % 17) as f32 / 17.0)
                };
                for c in 0..3 {
                    p.c[c][y * w + x] = v;
                }
            }
        }
        let f = detect_frames(&p, GapLook::Bright, Some(100.0));
        assert_eq!(f.len(), 3, "{f:?}");
        assert!((f[1].y0 as i32 - 120).abs() <= 2);
    }
}

/// What a row/column of a raw (non-inverted, linear) film scan contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    /// Holder, mount or end of strip: no light.
    Opaque,
    /// Unexposed film (clear base on negatives, black on slides) or inter-frame gap.
    Blank,
    Picture,
}

/// Classify a 1-D profile (means and standard deviations along rows or columns)
/// of a *raw* film scan. `negative`: blank film is clear (bright) rather than dense.
pub fn classify_profile(mean: &[f32], sd: &[f32], negative: bool) -> Vec<Content> {
    let mmax = quantile(mean, 0.995).max(1e-4);
    let sd_floor = quantile(sd, 0.1);
    mean.iter()
        .zip(sd)
        .map(|(&m, &s)| {
            let lvl = m / mmax;
            let uniform = s < sd_floor * 2.5 + 0.004;
            if lvl < 0.03 {
                Content::Opaque
            } else if negative && lvl > 0.80 && uniform {
                Content::Blank
            } else if !negative && lvl < 0.10 && uniform {
                Content::Blank
            } else {
                Content::Picture
            }
        })
        .collect()
}

/// Fraction of each row (along_y) / column whose luminance lies within ±`tol`
/// (relative) of `level`, over the given span.
fn near_level_fraction(
    l: &[f32],
    w: usize,
    along_y: bool,
    a0: usize,
    a1: usize,
    b0: usize,
    b1: usize,
    level: f32,
    tol: f32,
) -> Vec<f32> {
    let n = if along_y { b1 - b0 } else { a1 - a0 };
    (0..n)
        .map(|k| {
            let mut c = 0usize;
            let mut t = 0usize;
            if along_y {
                let y = b0 + k;
                for x in a0..a1 {
                    t += 1;
                    if (l[y * w + x] - level).abs() <= tol * level {
                        c += 1;
                    }
                }
            } else {
                let x = a0 + k;
                for y in b0..b1 {
                    t += 1;
                    if (l[y * w + x] - level).abs() <= tol * level {
                        c += 1;
                    }
                }
            }
            c as f32 / t.max(1) as f32
        })
        .collect()
}

/// Level of blank (unexposed) film. Negatives: clear base, the *brightest* well
/// populated level among uniform rows that is not saturated / open holder.
/// Positives: the densest populated uniform level above the opaque holder.
fn blank_level(mean: &[f32], sd: &[f32], negative: bool) -> f32 {
    let mmax = mean.iter().cloned().fold(1e-4, f32::max);
    let mut cand: Vec<f32> = mean
        .iter()
        .zip(sd)
        .filter(|(&m, &s)| m > 0.03 * mmax && s <= 0.12 * m + 0.004)
        .map(|(&m, _)| m)
        .collect();
    if cand.is_empty() {
        return if negative { mmax } else { 0.03 * mmax };
    }
    cand.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let min_count = (mean.len() / 100).max(3);
    // clusters of levels within 10 %
    let mut clusters: Vec<(f32, usize)> = vec![];
    let mut start = 0;
    for i in 1..=cand.len() {
        if i == cand.len() || cand[i] > cand[start] * 1.10 {
            clusters.push((cand[(start + i - 1) / 2], i - start));
            start = i;
        }
    }
    let pop: Vec<(f32, usize)> = clusters.into_iter().filter(|c| c.1 >= min_count).collect();
    if negative {
        // brightest populated cluster, excluding saturated / open-holder levels
        pop.iter()
            .filter(|c| c.0 < 0.97 || pop.len() == 1) // open holder saturates the sensor
            .map(|c| c.0)
            .fold(None, |acc: Option<f32>, v| {
                Some(acc.map_or(v, |a| a.max(v)))
            })
            .unwrap_or(mmax)
    } else {
        pop.iter()
            .map(|c| c.0)
            .fold(None, |acc: Option<f32>, v| {
                Some(acc.map_or(v, |a| a.min(v)))
            })
            .unwrap_or(0.03 * mmax)
    }
}

/// Picture evidence per row from the variation *along the film* (row-to-row
/// differences, relative to the level). Longitudinal scratches and streaks on blank
/// or fogged film are constant along the film and score ~0; picture rows score ~1.
pub fn along_film_score(img: &Planes, span: (usize, usize)) -> Vec<f32> {
    let (w, h) = (img.width, img.height);
    let l = img.luma();
    let raw: Vec<f32> = (0..h)
        .map(|y| {
            let yn = if y + 1 < h {
                y + 1
            } else {
                y.saturating_sub(1)
            };
            let (mut d, mut m) = (0.0f64, 0.0f64);
            for x in span.0..span.1 {
                d += (l[y * w + x] - l[yn * w + x]).abs() as f64;
                m += l[y * w + x] as f64;
            }
            let n = (span.1 - span.0).max(1) as f64;
            ((d / n) / (m / n + 1e-3) / 0.05).min(1.0) as f32
        })
        .collect();
    // light smoothing along the film
    (0..h)
        .map(|y| {
            let a = y.saturating_sub(2);
            let b = (y + 3).min(h);
            raw[a..b].iter().sum::<f32>() / (b - a) as f32
        })
        .collect()
}

/// Per row/column "picture-ness" in 0..1 (1 - fraction of pixels at the blank-film level).
pub fn picture_score(
    img: &Planes,
    negative: bool,
    along_y: bool,
    span: (usize, usize),
) -> Vec<f32> {
    let (w, h) = (img.width, img.height);
    let l = img.luma();
    let (mean, sd) = if along_y {
        profile(img, true, span.0, span.1, 0, h)
    } else {
        profile(img, false, 0, w, span.0, span.1)
    };
    let blank = blank_level(&mean, &sd, negative);
    let mmax = quantile(&mean, 0.995).max(1e-4);
    let frac = if along_y {
        near_level_fraction(&l, w, true, span.0, span.1, 0, h, blank, 0.15)
    } else {
        near_level_fraction(&l, w, false, 0, w, span.0, span.1, blank, 0.15)
    };
    // picture evidence = texture (relative variation) x distance from blank film;
    // fogged leader and blank film are flat, pictures are not
    mean.iter()
        .zip(&frac)
        .zip(&sd)
        .map(|((&m, &f), &s)| {
            if m < 0.03 * mmax {
                0.0
            } else {
                (1.0 - f) * (s / (m + 1e-3) / 0.15).min(1.0)
            }
        })
        .collect()
}

/// Classify every row (along_y) or column of a raw film scan.
pub fn classify(img: &Planes, negative: bool, along_y: bool, span: (usize, usize)) -> Vec<Content> {
    let (w, h) = (img.width, img.height);
    let l = img.luma();
    let (mean, sd) = if along_y {
        profile(img, true, span.0, span.1, 0, h)
    } else {
        profile(img, false, 0, w, span.0, span.1)
    };
    let mmax = quantile(&mean, 0.995).max(1e-4);
    let blank = blank_level(&mean, &sd, negative);
    log::debug!("classify: blank level {blank:.3} (max {mmax:.3})");
    let frac = if along_y {
        near_level_fraction(&l, w, true, span.0, span.1, 0, h, blank, 0.15)
    } else {
        near_level_fraction(&l, w, false, 0, w, span.0, span.1, blank, 0.15)
    };
    mean.iter()
        .zip(&frac)
        .zip(&sd)
        .map(|((&m, &f), &s)| {
            let uniform = s <= 0.12 * m + 0.004;
            if m < 0.03 * mmax {
                Content::Opaque
            } else if f >= 0.8 {
                Content::Blank
            } else if negative && uniform && m > blank * 1.15 {
                // brighter than clear film: open holder, no film
                Content::Opaque
            } else {
                Content::Picture
            }
        })
        .collect()
}

/// Close gaps shorter than `close` and remove runs shorter than `open` in a boolean profile.
fn clean_runs(mut v: Vec<bool>, close: usize, open: usize) -> Vec<bool> {
    let n = v.len();
    // closing: fill false runs shorter than `close` that are between trues
    let mut i = 0;
    while i < n {
        if !v[i] {
            let s = i;
            while i < n && !v[i] {
                i += 1;
            }
            if s > 0 && i < n && i - s < close {
                for x in &mut v[s..i] {
                    *x = true;
                }
            }
        } else {
            i += 1;
        }
    }
    // opening: drop short true runs
    let mut i = 0;
    while i < n {
        if v[i] {
            let s = i;
            while i < n && v[i] {
                i += 1;
            }
            if i - s < open {
                for x in &mut v[s..i] {
                    *x = false;
                }
            }
        } else {
            i += 1;
        }
    }
    v
}

/// A picture found on a strip, in pixels of the analysed image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Picture {
    pub rect: FrameRect,
    /// True when the picture touches the start/end of the analysed image (may be cut).
    pub truncated: bool,
}

/// Find the exposed pictures along Y in a raw scan of a strip (or of one frame).
/// `frame_len` = nominal picture length along the film in pixels (36 mm for 135).
pub fn find_pictures(img: &Planes, negative: bool, frame_len: f32) -> Vec<Picture> {
    let (w, h) = (img.width, img.height);
    if w < 8 || h < 8 {
        return vec![];
    }
    let mx = w / 5;
    let cls = classify(img, negative, true, (mx, w - mx));
    if std::env::var_os("OCS_DEBUG_FRAMES").is_some() {
        let line: String = cls
            .iter()
            .map(|c| match c {
                Content::Opaque => '#',
                Content::Blank => '.',
                Content::Picture => 'P',
            })
            .collect();
        eprintln!("{line}");
    }
    log::debug!(
        "find_pictures: {} rows: opaque {} blank {} picture {}",
        cls.len(),
        cls.iter().filter(|c| **c == Content::Opaque).count(),
        cls.iter().filter(|c| **c == Content::Blank).count(),
        cls.iter().filter(|c| **c == Content::Picture).count()
    );
    let pic: Vec<bool> = cls.iter().map(|c| *c == Content::Picture).collect();
    let px_per_mm = frame_len / 36.0;
    let pic = clean_runs(
        pic,
        (px_per_mm * 0.6).max(1.0) as usize,
        (px_per_mm * 4.0).max(2.0) as usize,
    );
    let score = along_film_score(img, (mx, w - mx));
    let flen = frame_len.round() as usize;
    let mut out = vec![];
    for (a, b) in runs(&pic) {
        let len = (b - a) as f32;
        if len < frame_len * 0.25 {
            continue;
        }
        // adjacent frames without a visible gap: split by the nominal length
        let pieces = if len > frame_len * 1.6 {
            (len / frame_len).round().max(1.0) as usize
        } else {
            1
        };
        let step = len / pieces as f32;
        for k in 0..pieces {
            let mut y0 = a + (k as f32 * step) as usize;
            let mut y1 = a + ((k + 1) as f32 * step) as usize;
            // longer than a frame: keep the frame-long window with the most picture evidence
            if y1 - y0 > flen + flen / 30 {
                let mut best = (f32::MIN, y0);
                for s0 in y0..=(y1 - flen) {
                    let sc: f32 = score[s0..s0 + flen].iter().sum();
                    if sc > best.0 {
                        best = (sc, s0);
                    }
                }
                y0 = best.1;
                y1 = y0 + flen;
            }
            let (x0, x1) = picture_x(img, negative, y0, y1);
            out.push(Picture {
                rect: FrameRect { x0, y0, x1, y1 },
                truncated: y0 == 0 || y1 >= h,
            });
        }
    }
    out
}

/// Horizontal extent of the picture (between the film rebates / sprocket areas).
fn picture_x(img: &Planes, negative: bool, y0: usize, y1: usize) -> (usize, usize) {
    let w = img.width;
    let my = (y1 - y0) / 6;
    let cls = classify(img, negative, false, (y0 + my, y1 - my));
    let pic: Vec<bool> = cls.iter().map(|c| *c == Content::Picture).collect();
    let pic = clean_runs(pic, (w / 100).max(1), (w / 20).max(2));
    // span from the first to the last picture column (a picture may contain blank-looking
    // areas such as sky); implausibly narrow results fall back to the full film width
    let first = pic.iter().position(|&b| b);
    let last = pic.iter().rposition(|&b| b);
    match (first, last) {
        (Some(a), Some(b)) if b + 1 - a >= w * 3 / 4 => (a, b + 1),
        _ => (0, w),
    }
}

#[cfg(test)]
mod strip_tests {
    use super::*;

    /// Synthetic raw negative strip: holder | base | 2 pictures | unexposed base | holder.
    #[test]
    fn two_frames_on_strip() {
        let (w, h) = (90, 820); // ~90 dpi: 36 mm ≈ 128 px, pitch 135 px
        let mut p = Planes::new(w, h, 3);
        let mut s = 7u64;
        for y in 0..h {
            for x in 0..w {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let n = ((s >> 33) as f32 / (1u64 << 31) as f32 - 0.5) * 0.02;
                let v = if y < 20 || y > 700 {
                    0.005 // holder
                } else if (40..168).contains(&y) || (178..306).contains(&y) {
                    if x < 8 || x > 82 {
                        0.9
                    } else {
                        0.2 + 0.3 * (((x * 7 + y * 3) % 23) as f32 / 23.0)
                    }
                } else {
                    0.9 // clear base
                };
                for c in 0..3 {
                    p.c[c][y * w + x] = v + n;
                }
            }
        }
        let f = find_pictures(&p, true, 128.0);
        assert_eq!(f.len(), 2, "{f:?}");
        assert!(
            (f[0].rect.y0 as i32 - 40).abs() <= 2 && (f[0].rect.y1 as i32 - 168).abs() <= 2,
            "{f:?}"
        );
        assert!((f[1].rect.y0 as i32 - 178).abs() <= 2, "{f:?}");
        assert!(f[0].rect.x0 >= 7 && f[0].rect.x1 <= 84, "{f:?}");
    }
}
