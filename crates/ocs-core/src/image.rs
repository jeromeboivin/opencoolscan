//! In-memory image representation: interleaved 16-bit samples.

/// Interleaved 16-bit image. `channels` is 1 (gray), 3 (RGB) or 4 (RGB + infrared).
#[derive(Debug, Clone, PartialEq)]
pub struct RawImage {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub res_x: u32,
    pub res_y: u32,
    /// Significant bits delivered by the scanner (informational).
    pub bits: u8,
    pub data: Vec<u16>,
}

impl RawImage {
    pub fn new(width: u32, height: u32, channels: u8, res_x: u32, res_y: u32, bits: u8) -> Self {
        RawImage {
            width,
            height,
            channels,
            res_x,
            res_y,
            bits,
            data: vec![0; width as usize * height as usize * channels as usize],
        }
    }

    pub fn stride(&self) -> usize {
        self.width as usize * self.channels as usize
    }

    pub fn row(&self, y: u32) -> &[u16] {
        let s = self.stride();
        &self.data[y as usize * s..(y as usize + 1) * s]
    }

    pub fn row_mut(&mut self, y: u32) -> &mut [u16] {
        let s = self.stride();
        &mut self.data[y as usize * s..(y as usize + 1) * s]
    }

    #[inline]
    pub fn px(&self, x: u32, y: u32, c: u8) -> u16 {
        self.data
            [(y as usize * self.width as usize + x as usize) * self.channels as usize + c as usize]
    }

    #[inline]
    pub fn set(&mut self, x: u32, y: u32, c: u8, v: u16) {
        let i =
            (y as usize * self.width as usize + x as usize) * self.channels as usize + c as usize;
        self.data[i] = v;
    }

    pub fn has_ir(&self) -> bool {
        self.channels == 4
    }

    /// Extract one channel as a separate plane.
    pub fn plane(&self, c: u8) -> Vec<u16> {
        self.data
            .iter()
            .skip(c as usize)
            .step_by(self.channels as usize)
            .copied()
            .collect()
    }

    /// Image without the infrared channel.
    pub fn rgb(&self) -> RawImage {
        if self.channels != 4 {
            return self.clone();
        }
        let mut out = RawImage::new(
            self.width,
            self.height,
            3,
            self.res_x,
            self.res_y,
            self.bits,
        );
        for (o, i) in out.data.chunks_exact_mut(3).zip(self.data.chunks_exact(4)) {
            o.copy_from_slice(&i[..3]);
        }
        out
    }

    /// Crop to a rectangle (clamped to the image).
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> RawImage {
        let x = x.min(self.width.saturating_sub(1));
        let y = y.min(self.height.saturating_sub(1));
        let w = w.min(self.width - x).max(1);
        let h = h.min(self.height - y).max(1);
        let mut out = RawImage::new(w, h, self.channels, self.res_x, self.res_y, self.bits);
        let c = self.channels as usize;
        for yy in 0..h {
            let src = &self.row(y + yy)[x as usize * c..(x + w) as usize * c];
            out.row_mut(yy).copy_from_slice(src);
        }
        out
    }

    /// Rotate by multiples of 90° clockwise and/or mirror.
    pub fn transform(&self, quarter_turns: u8, flip_h: bool) -> RawImage {
        let q = quarter_turns % 4;
        let (w, h) = if q % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        let mut out = RawImage::new(w, h, self.channels, self.res_x, self.res_y, self.bits);
        if q % 2 == 1 {
            out.res_x = self.res_y;
            out.res_y = self.res_x;
        }
        let c = self.channels as usize;
        for y in 0..h {
            for x in 0..w {
                let xx = if flip_h { w - 1 - x } else { x };
                let (sx, sy) = match q {
                    0 => (xx, y),
                    1 => (y, self.height - 1 - xx),
                    2 => (self.width - 1 - xx, self.height - 1 - y),
                    _ => (self.width - 1 - y, xx),
                };
                let si = (sy as usize * self.width as usize + sx as usize) * c;
                let di = (y as usize * w as usize + x as usize) * c;
                out.data[di..di + c].copy_from_slice(&self.data[si..si + c]);
            }
        }
        out
    }

    /// Box downsample by an integer factor (for previews / thumbnails).
    pub fn downsample(&self, f: u32) -> RawImage {
        if f <= 1 {
            return self.clone();
        }
        use rayon::prelude::*;
        let w = (self.width / f).max(1);
        let h = (self.height / f).max(1);
        let c = self.channels as usize;
        let mut out = RawImage::new(
            w,
            h,
            self.channels,
            self.res_x / f,
            self.res_y / f,
            self.bits,
        );
        let (sw, sh) = (self.width as usize, self.height as usize);
        let fu = f as usize;
        out.data
            .par_chunks_mut(w as usize * c)
            .enumerate()
            .for_each(|(y, row)| {
                let y0 = y * fu;
                let y1 = ((y + 1) * fu).min(sh);
                let mut acc = vec![0u64; c];
                for x in 0..w as usize {
                    acc.iter_mut().for_each(|a| *a = 0);
                    let x0 = x * fu;
                    let x1 = ((x + 1) * fu).min(sw);
                    for yy in y0..y1 {
                        let src = &self.data[(yy * sw + x0) * c..(yy * sw + x1) * c];
                        for px in src.chunks_exact(c) {
                            for (a, &v) in acc.iter_mut().zip(px) {
                                *a += v as u64;
                            }
                        }
                    }
                    let n = ((y1 - y0) * (x1 - x0)).max(1) as u64;
                    for (ch, a) in acc.iter().enumerate() {
                        row[x * c + ch] = (a / n) as u16;
                    }
                }
            });
        out
    }

    /// Convert to 8-bit RGBA for display.
    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.width as usize * self.height as usize * 4);
        let c = self.channels as usize;
        for px in self.data.chunks_exact(c) {
            if c == 1 {
                let v = (px[0] >> 8) as u8;
                out.extend_from_slice(&[v, v, v, 255]);
            } else {
                out.extend_from_slice(&[
                    (px[0] >> 8) as u8,
                    (px[1] >> 8) as u8,
                    (px[2] >> 8) as u8,
                    255,
                ]);
            }
        }
        out
    }
}
