//! Planar f32 image used by the processing pipeline (values nominally 0..1).

use rayon::prelude::*;

use crate::image::RawImage;

#[derive(Debug, Clone, PartialEq)]
pub struct Planes {
    pub width: usize,
    pub height: usize,
    pub c: Vec<Vec<f32>>,
}

impl Planes {
    pub fn new(width: usize, height: usize, channels: usize) -> Self {
        Planes {
            width,
            height,
            c: vec![vec![0.0; width * height]; channels],
        }
    }

    pub fn from_raw(img: &RawImage) -> Self {
        let (w, h, ch) = (
            img.width as usize,
            img.height as usize,
            img.channels as usize,
        );
        let mut p = Planes::new(w, h, ch);
        for (c, plane) in p.c.iter_mut().enumerate() {
            plane.par_iter_mut().enumerate().for_each(|(i, v)| {
                *v = img.data[i * ch + c] as f32 / 65535.0;
            });
        }
        p
    }

    pub fn to_raw(&self, res_x: u32, res_y: u32) -> RawImage {
        let ch = self.c.len();
        let mut img = RawImage::new(
            self.width as u32,
            self.height as u32,
            ch as u8,
            res_x,
            res_y,
            16,
        );
        img.data.par_chunks_mut(ch).enumerate().for_each(|(i, px)| {
            for c in 0..ch {
                px[c] = (self.c[c][i].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
            }
        });
        img
    }

    pub fn channels(&self) -> usize {
        self.c.len()
    }

    pub fn len(&self) -> usize {
        self.width * self.height
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Luminance (Rec.709 weights) of the first three channels, or channel 0 for gray.
    pub fn luma(&self) -> Vec<f32> {
        if self.c.len() < 3 {
            return self.c[0].clone();
        }
        (0..self.len())
            .into_par_iter()
            .map(|i| 0.2126 * self.c[0][i] + 0.7152 * self.c[1][i] + 0.0722 * self.c[2][i])
            .collect()
    }
}

/// Separable box blur with radius `r` (window 2r+1), edge-clamped. O(n) per pixel.
pub fn box_blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    if r == 0 {
        return src.to_vec();
    }
    let mut tmp = vec![0.0f32; w * h];
    // horizontal
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let s = &src[y * w..(y + 1) * w];
        // f64 running sums: f32 drifts over long rows (and can turn a variance negative)
        let n = (2 * r + 1) as f64;
        let mut acc: f64 = 0.0;
        for k in 0..=2 * r {
            let i = k as isize - r as isize;
            acc += s[i.clamp(0, w as isize - 1) as usize] as f64;
        }
        for x in 0..w {
            row[x] = (acc / n) as f32;
            let out_i = (x as isize - r as isize).clamp(0, w as isize - 1) as usize;
            let in_i = (x as isize + r as isize + 1).clamp(0, w as isize - 1) as usize;
            acc += s[in_i] as f64 - s[out_i] as f64;
        }
    });
    // vertical (process in column blocks for cache friendliness)
    let mut out = vec![0.0f32; w * h];
    let n = (2 * r + 1) as f64;
    let cols: Vec<usize> = (0..w).collect();
    let results: Vec<(usize, Vec<f32>)> = cols
        .par_chunks(64)
        .map(|chunk| {
            let x0 = chunk[0];
            let cw = chunk.len();
            let mut col_out = vec![0.0f32; cw * h];
            let mut acc = vec![0.0f64; cw];
            for k in 0..=2 * r {
                let yy = (k as isize - r as isize).clamp(0, h as isize - 1) as usize;
                for j in 0..cw {
                    acc[j] += tmp[yy * w + x0 + j] as f64;
                }
            }
            for y in 0..h {
                for j in 0..cw {
                    col_out[y * cw + j] = (acc[j] / n) as f32;
                }
                let yo = (y as isize - r as isize).clamp(0, h as isize - 1) as usize;
                let yi = (y as isize + r as isize + 1).clamp(0, h as isize - 1) as usize;
                for j in 0..cw {
                    acc[j] += tmp[yi * w + x0 + j] as f64 - tmp[yo * w + x0 + j] as f64;
                }
            }
            (x0, col_out)
        })
        .collect();
    for (x0, col) in results {
        let cw = col.len() / h;
        for y in 0..h {
            out[y * w + x0..y * w + x0 + cw].copy_from_slice(&col[y * cw..(y + 1) * cw]);
        }
    }
    out
}

/// Approximate Gaussian blur with three box passes.
pub fn gauss_blur(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    if sigma <= 0.3 {
        return src.to_vec();
    }
    // box radius for 3 passes approximating sigma
    let r = (((12.0 * sigma * sigma / 3.0) + 1.0).sqrt() / 2.0)
        .round()
        .max(1.0) as usize;
    let a = box_blur(src, w, h, r);
    let b = box_blur(&a, w, h, r);
    box_blur(&b, w, h, r)
}

/// Value at quantile `q` (0..1) using a 16-bit histogram (fast, adequate precision).
pub fn quantile(v: &[f32], q: f32) -> f32 {
    quantiles(v, &[q])[0]
}

pub fn quantiles(v: &[f32], qs: &[f32]) -> Vec<f32> {
    const BINS: usize = 65536;
    let mut hist = vec![0u64; BINS];
    let mut n = 0u64;
    for &x in v {
        if x.is_finite() {
            let b = (x.clamp(0.0, 1.0) * (BINS - 1) as f32) as usize;
            hist[b] += 1;
            n += 1;
        }
    }
    qs.iter()
        .map(|&q| {
            let target = (q.clamp(0.0, 1.0) as f64 * n as f64) as u64;
            let mut acc = 0u64;
            for (i, &c) in hist.iter().enumerate() {
                acc += c;
                if acc > target {
                    return i as f32 / (BINS - 1) as f32;
                }
            }
            1.0
        })
        .collect()
}
