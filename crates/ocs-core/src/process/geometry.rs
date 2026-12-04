//! Straightening and cropping of the rendered picture (before rotation and flip).

use crate::image::RawImage;

/// Pixel rectangle `(x0, y0, w, h)` of a crop on a `w`×`h` picture (at least 1×1).
pub fn crop_rect(crop: [f32; 4], w: u32, h: u32) -> (u32, u32, u32, u32) {
    let (w, h) = (w.max(1), h.max(1));
    let c = |v: f32| v.clamp(0.0, 1.0);
    let (l, t) = (c(crop[0].min(crop[2])), c(crop[1].min(crop[3])));
    let (r, b) = (c(crop[0].max(crop[2])), c(crop[1].max(crop[3])));
    let x0 = ((l * w as f32).round() as u32).min(w - 1);
    let y0 = ((t * h as f32).round() as u32).min(h - 1);
    let x1 = ((r * w as f32).round() as u32).clamp(x0 + 1, w);
    let y1 = ((b * h as f32).round() as u32).clamp(y0 + 1, h);
    (x0, y0, x1 - x0, y1 - y0)
}

/// A point of the straightened, cropped picture (`u`, `v`: fractions 0..1, before
/// rotation and flip) as fractions of the `w`×`h` scan it comes from.
pub fn view_to_source(
    u: f32,
    v: f32,
    w: u32,
    h: u32,
    angle: f32,
    crop: Option<[f32; 4]>,
) -> (f32, f32) {
    let (w, h) = (w.max(1), h.max(1));
    // in the straightened picture, pixels
    let (x0, y0, cw, ch) = crop.map_or((0, 0, w, h), |c| crop_rect(c, w, h));
    if angle == 0.0 && crop.is_none() {
        return (u, v);
    }
    // continuous coordinates: pixel i covers [i, i + 1)
    let px = x0 as f64 + u as f64 * cw as f64;
    let py = y0 as f64 + v as f64 * ch as f64;
    let (sin, cos) = (angle as f64).to_radians().sin_cos();
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let (dx, dy) = (px - cx, py - cy);
    let sx = cos * dx + sin * dy + cx;
    let sy = -sin * dx + cos * dy + cy;
    (
        (sx / w as f64).clamp(0.0, 1.0) as f32,
        (sy / h as f64).clamp(0.0, 1.0) as f32,
    )
}

/// Straighten `img` by `angle` degrees clockwise about its centre (same size, bilinear,
/// edges repeated), then keep the `crop` rectangle (fractions of the straightened
/// picture, `[left, top, right, bottom]`).
pub fn straighten_crop(img: &RawImage, angle: f32, crop: Option<[f32; 4]>) -> RawImage {
    use rayon::prelude::*;
    let (w, h) = (img.width, img.height);
    if w == 0 || h == 0 {
        return img.clone();
    }
    let (x0, y0, cw, ch) = crop.map_or((0, 0, w, h), |c| crop_rect(c, w, h));
    let ch_n = img.channels as usize;
    let mut out = RawImage::new(cw, ch, img.channels, img.res_x, img.res_y, img.bits);
    if angle == 0.0 {
        for y in 0..ch {
            let src = &img.row(y0 + y)[x0 as usize * ch_n..(x0 + cw) as usize * ch_n];
            out.row_mut(y).copy_from_slice(src);
        }
        return out;
    }
    let (sin, cos) = (angle as f64).to_radians().sin_cos();
    let (cx, cy) = ((w as f64 - 1.0) / 2.0, (h as f64 - 1.0) / 2.0);
    let stride = cw as usize * ch_n;
    out.data
        .par_chunks_mut(stride)
        .enumerate()
        .for_each(|(oy, row)| {
            let dy = (y0 as usize + oy) as f64 - cy;
            for ox in 0..cw as usize {
                let dx = (x0 as usize + ox) as f64 - cx;
                // inverse of a clockwise turn (y down)
                let sx = (cos * dx + sin * dy + cx).clamp(0.0, w as f64 - 1.0);
                let sy = (-sin * dx + cos * dy + cy).clamp(0.0, h as f64 - 1.0);
                let (ix, iy) = (sx.floor() as u32, sy.floor() as u32);
                let (fx, fy) = (sx - ix as f64, sy - iy as f64);
                let (jx, jy) = ((ix + 1).min(w - 1), (iy + 1).min(h - 1));
                for c in 0..ch_n {
                    let p = |x, y| img.px(x, y, c as u8) as f64;
                    let top = p(ix, iy) * (1.0 - fx) + p(jx, iy) * fx;
                    let bot = p(ix, jy) * (1.0 - fx) + p(jx, jy) * fx;
                    row[ox * ch_n + c] = (top * (1.0 - fy) + bot * fy).round() as u16;
                }
            }
        });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: u32, h: u32) -> RawImage {
        let mut img = RawImage::new(w, h, 3, 2900, 2900, 16);
        for y in 0..h {
            for x in 0..w {
                img.set(x, y, 0, (x * 100) as u16);
                img.set(x, y, 1, (y * 100) as u16);
                img.set(x, y, 2, 7);
            }
        }
        img
    }

    #[test]
    fn view_points_map_back_to_the_scan() {
        // no geometry: identity
        assert_eq!(view_to_source(0.3, 0.7, 100, 80, 0.0, None), (0.3, 0.7));
        // crop: fractions of the cropped picture
        let (x, y) = view_to_source(0.5, 0.0, 100, 80, 0.0, Some([0.2, 0.5, 0.6, 1.0]));
        assert!((x - 0.4).abs() < 1e-6 && (y - 0.5).abs() < 1e-6);
        // straightening: the centre stays, other points follow the picture
        let (x, y) = view_to_source(0.5, 0.5, 100, 80, 10.0, None);
        assert!((x - 0.5).abs() < 0.01 && (y - 0.5).abs() < 0.01);
        let img = ramp(101, 81);
        let out = straighten_crop(&img, 7.0, Some([0.1, 0.2, 0.9, 0.8]));
        let (ox, oy) = (20u32, 10u32);
        let (u, v) = (
            (ox as f32 + 0.5) / out.width as f32,
            (oy as f32 + 0.5) / out.height as f32,
        );
        let (x, y) = view_to_source(u, v, 101, 81, 7.0, Some([0.1, 0.2, 0.9, 0.8]));
        // the ramp encodes the source coordinates
        let (sx, sy) = (
            out.px(ox, oy, 0) as f32 / 100.0,
            out.px(ox, oy, 1) as f32 / 100.0,
        );
        // (the ramp holds pixel indices: centre of pixel i = i + 0.5)
        assert!(
            (x * 101.0 - 0.5 - sx).abs() < 0.6,
            "x {} vs {sx}",
            x * 101.0 - 0.5
        );
        assert!(
            (y * 81.0 - 0.5 - sy).abs() < 0.6,
            "y {} vs {sy}",
            y * 81.0 - 0.5
        );
    }

    #[test]
    fn nothing_to_do_returns_the_picture() {
        let img = ramp(40, 30);
        assert_eq!(straighten_crop(&img, 0.0, None), img);
    }

    #[test]
    fn crop_keeps_the_pixels_of_the_rectangle() {
        let img = ramp(100, 80);
        let out = straighten_crop(&img, 0.0, Some([0.25, 0.5, 0.75, 1.0]));
        assert_eq!((out.width, out.height), (50, 40));
        assert_eq!(out.px(0, 0, 0), img.px(25, 40, 0));
        assert_eq!(out.px(49, 39, 1), img.px(74, 79, 1));
    }

    #[test]
    fn a_bad_crop_is_clamped_to_at_least_one_pixel() {
        let img = ramp(10, 10);
        let out = straighten_crop(&img, 0.0, Some([0.9, 0.9, 0.2, 2.0]));
        assert!(out.width >= 1 && out.height >= 1);
    }

    #[test]
    fn straightening_turns_about_the_centre_and_keeps_the_size() {
        let img = ramp(101, 81);
        let out = straighten_crop(&img, 3.0, None);
        assert_eq!((out.width, out.height), (101, 81));
        // the centre does not move
        assert!((out.px(50, 40, 0) as i32 - img.px(50, 40, 0) as i32).abs() <= 1);
        // a pixel off the centre does (x ramp seen along a tilted row)
        assert_ne!(out.px(50, 0, 0), img.px(50, 0, 0));
    }

    #[test]
    fn quarter_turn_matches_the_exact_rotation() {
        let img = ramp(60, 60);
        let a = straighten_crop(&img, 90.0, None);
        let b = img.transform(1, false);
        let d = a
            .data
            .iter()
            .zip(&b.data)
            .map(|(&x, &y)| (x as i32 - y as i32).abs())
            .max()
            .unwrap();
        assert!(d <= 1, "max difference {d}");
    }
}
