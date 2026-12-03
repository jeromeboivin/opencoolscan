//! Multi-pass averaging with registration (host-side "multi-sampling" for scanners
//! like the LS-40 that lack hardware multi-sampling).

use crate::image::RawImage;

/// Estimate the integer (dx, dy) that best aligns `img` onto `reference`
/// (search ±`range` pixels), using the green channel over the central region.
pub fn estimate_shift(reference: &RawImage, img: &RawImage, range: i32) -> (i32, i32) {
    let (w, h) = (reference.width as i32, reference.height as i32);
    let c = reference.channels.min(3).saturating_sub(2) as u8; // green if RGB, else 0
    let ch = if reference.channels >= 3 { 1 } else { c };
    let m = range + 2;
    let x0 = (w / 4).max(m);
    let x1 = (3 * w / 4).min(w - m);
    let y0 = (h / 4).max(m);
    let y1 = (3 * h / 4).min(h - m);
    if x1 <= x0 || y1 <= y0 {
        return (0, 0);
    }
    let step = (((x1 - x0) * (y1 - y0)) as f64 / 40_000.0).sqrt().max(1.0) as i32;
    let mut best = (0, 0);
    let mut best_err = u64::MAX;
    for dy in -range..=range {
        for dx in -range..=range {
            let mut err = 0u64;
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    let a = reference.px(x as u32, y as u32, ch) as i64;
                    let b = img.px((x + dx) as u32, (y + dy) as u32, ch) as i64;
                    err += (a - b).unsigned_abs();
                    x += step;
                }
                y += step;
            }
            if err < best_err {
                best_err = err;
                best = (dx, dy);
            }
        }
    }
    best
}

/// Average several passes after aligning them to the first one.
pub fn average_passes(passes: &[RawImage], range: i32) -> RawImage {
    assert!(!passes.is_empty());
    let r = &passes[0];
    let shifts: Vec<(i32, i32)> = std::iter::once((0, 0))
        .chain(passes[1..].iter().map(|p| estimate_shift(r, p, range)))
        .collect();
    log::debug!("multi-pass shifts: {shifts:?}");
    let mut out = r.clone();
    let c = r.channels as usize;
    let (w, h) = (r.width as i32, r.height as i32);
    for y in 0..h {
        for x in 0..w {
            for ch in 0..c {
                let mut acc = 0u32;
                let mut n = 0u32;
                for (p, &(dx, dy)) in passes.iter().zip(&shifts) {
                    let (xx, yy) = (x + dx, y + dy);
                    if xx >= 0 && yy >= 0 && xx < w && yy < h {
                        acc += p.px(xx as u32, yy as u32, ch as u8) as u32;
                        n += 1;
                    }
                }
                out.set(
                    x as u32,
                    y as u32,
                    ch as u8,
                    ((acc + n / 2) / n.max(1)) as u16,
                );
            }
        }
    }
    out
}
