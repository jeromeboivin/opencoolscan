//! Local adjustments: dodge & burn painted with a brush, like the adjustment brush of
//! a raw developer. Each stroke changes the exposure (in stops) under its path: the
//! picture's linear light is multiplied by `2^EV` (hue and saturation kept), before
//! the white point clips and before the exposure fusion of an HDR scan, whose weights
//! ignore the strokes. So burning a highlight brings back what the darker exposure
//! recorded, and dodging a shadow uses the cleaner, brighter exposure.
//!
//! Strokes are stored in normalised coordinates of the unrotated scan, so they apply
//! unchanged to the quick low-resolution rendering and to the full-resolution one.

use rayon::prelude::*;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Stroke {
    /// Exposure change in stops as seen on the final picture: > 0 dodge (lighter),
    /// < 0 burn (darker).
    pub ev: f32,
    /// Brush radius, fraction of the image's longer side.
    pub radius: f32,
    /// Soft edge, fraction of the radius (0 = hard edge, 1 = soft all the way).
    pub feather: f32,
    /// Brush path, normalised coordinates of the unrotated scan (0..1).
    pub points: Vec<[f32; 2]>,
}

impl Default for Stroke {
    fn default() -> Self {
        Stroke {
            ev: 0.5,
            radius: 0.05,
            feather: 0.6,
            points: vec![],
        }
    }
}

#[inline]
fn falloff(d: f32, r: f32, feather: f32) -> f32 {
    let inner = r * (1.0 - feather.clamp(0.0, 1.0));
    if d <= inner {
        1.0
    } else if d >= r {
        0.0
    } else {
        let t = (d - inner) / (r - inner).max(1e-6);
        1.0 - t * t * (3.0 - 2.0 * t)
    }
}

/// Distance from `p` to the segment `a`–`b`.
#[inline]
fn seg_dist(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (a[0] + t * dx - p[0], a[1] + t * dy - p[1]);
    (qx * qx + qy * qy).sqrt()
}

/// Coverage (0..1) of one stroke, added to `map` times its EV. Overlapping dabs of the
/// same stroke do not add up (the stroke is one mask); separate strokes do.
fn paint(map: &mut [f32], w: usize, h: usize, s: &Stroke) {
    if s.points.is_empty() || s.ev == 0.0 {
        return;
    }
    let r = (s.radius * w.max(h) as f32).max(0.5);
    let pts: Vec<[f32; 2]> = s
        .points
        .iter()
        .map(|p| [p[0] * w as f32, p[1] * h as f32])
        .collect();
    let segs: Vec<([f32; 2], [f32; 2])> = if pts.len() == 1 {
        vec![(pts[0], pts[0])]
    } else {
        pts.windows(2).map(|p| (p[0], p[1])).collect()
    };
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in &pts {
        x0 = x0.min(p[0]);
        y0 = y0.min(p[1]);
        x1 = x1.max(p[0]);
        y1 = y1.max(p[1]);
    }
    let bx0 = (x0 - r).floor().max(0.0) as usize;
    let by0 = (y0 - r).floor().max(0.0) as usize;
    let bx1 = ((x1 + r).ceil().max(0.0) as usize).min(w);
    let by1 = ((y1 + r).ceil().max(0.0) as usize).min(h);
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }
    let ev = s.ev;
    map[by0 * w..by1 * w]
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(k, row)| {
            let y = (by0 + k) as f32 + 0.5;
            // segments that reach this row
            let near: Vec<&([f32; 2], [f32; 2])> = segs
                .iter()
                .filter(|(a, b)| y >= a[1].min(b[1]) - r && y <= a[1].max(b[1]) + r)
                .collect();
            if near.is_empty() {
                return;
            }
            for (x, o) in row.iter_mut().enumerate().take(bx1).skip(bx0) {
                let p = [x as f32 + 0.5, y];
                let mut d = f32::MAX;
                for (a, b) in &near {
                    d = d.min(seg_dist(p, *a, *b));
                    if d == 0.0 {
                        break;
                    }
                }
                let m = falloff(d, r, s.feather);
                if m > 0.0 {
                    *o += ev * m;
                }
            }
        });
}

/// Exposure change in stops for every pixel of a `w × h` image (None = no strokes).
pub fn ev_map(strokes: &[Stroke], w: usize, h: usize) -> Option<Vec<f32>> {
    if strokes.iter().all(|s| s.points.is_empty() || s.ev == 0.0) || w == 0 || h == 0 {
        return None;
    }
    let mut map = vec![0.0f32; w * h];
    for s in strokes {
        paint(&mut map, w, h, s);
    }
    Some(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strokes_cover_their_path_with_a_soft_edge() {
        let s = Stroke {
            ev: 1.0,
            radius: 0.1,
            feather: 0.5,
            points: vec![[0.2, 0.5], [0.8, 0.5]],
        };
        let (w, h) = (200, 100);
        let m = ev_map(std::slice::from_ref(&s), w, h).unwrap();
        assert!((m[50 * w + 100] - 1.0).abs() < 1e-6, "on the path");
        assert_eq!(m[5 * w + 100], 0.0, "far from the path");
        // radius 20 px, hard core 10 px: 15 px away = half way through the soft edge
        let v = m[(50 + 15) * w + 100];
        assert!(v > 0.3 && v < 0.7, "{v}");
        // a second, opposite stroke cancels it; the same stroke twice adds up
        let burn = Stroke {
            ev: -1.0,
            ..s.clone()
        };
        let m2 = ev_map(&[s.clone(), burn], w, h).unwrap();
        assert!(m2[50 * w + 100].abs() < 1e-6);
        let m3 = ev_map(&[s.clone(), s], w, h).unwrap();
        assert!((m3[50 * w + 100] - 2.0).abs() < 1e-6);
        assert!(ev_map(&[], w, h).is_none());
    }

    #[test]
    fn a_stroke_does_not_add_up_with_itself() {
        // dabs back and forth over the same spot stay at the stroke's EV
        let s = Stroke {
            ev: 0.7,
            radius: 0.2,
            feather: 0.0,
            points: vec![[0.5, 0.5], [0.52, 0.5], [0.5, 0.5], [0.51, 0.5]],
        };
        let m = ev_map(&[s], 50, 50).unwrap();
        assert!(m.iter().all(|&v| v <= 0.7 + 1e-6));
    }
}
