//! Crop marquee geometry: handles, ratio-constrained resize and move. Rectangles are in
//! normalised display coordinates (0..1 across the preview image as shown), where an
//! aspect ratio `k` is width / height in those units.

use eframe::egui::{Pos2, Rect, Vec2};

use crate::app::{disp_to_src, src_to_disp, Crop};
use crate::settings::CropSettings;

/// Part of the marquee the pointer grabbed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Grip {
    /// Draw a new marquee from the press point.
    New,
    Move,
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

impl Grip {
    pub fn cursor(self) -> eframe::egui::CursorIcon {
        use eframe::egui::CursorIcon as C;
        match self {
            Grip::New => C::Crosshair,
            Grip::Move => C::Move,
            Grip::N | Grip::S => C::ResizeVertical,
            Grip::E | Grip::W => C::ResizeHorizontal,
            Grip::NE | Grip::SW => C::ResizeNeSw,
            Grip::NW | Grip::SE => C::ResizeNwSe,
        }
    }
}

/// Which grip of `r` (screen coordinates) is under `p`; `tol` is the handle half-size.
pub fn grip_at(r: Rect, p: Pos2, tol: f32) -> Option<Grip> {
    let near = |a: f32, b: f32| (a - b).abs() <= tol;
    let in_x = p.x >= r.left() - tol && p.x <= r.right() + tol;
    let in_y = p.y >= r.top() - tol && p.y <= r.bottom() + tol;
    if !(in_x && in_y) {
        return None;
    }
    let (l, rt, t, b) = (
        near(p.x, r.left()),
        near(p.x, r.right()),
        near(p.y, r.top()),
        near(p.y, r.bottom()),
    );
    Some(match (l, rt, t, b) {
        (true, _, true, _) => Grip::NW,
        (_, true, true, _) => Grip::NE,
        (true, _, _, true) => Grip::SW,
        (_, true, _, true) => Grip::SE,
        (true, ..) => Grip::W,
        (_, true, ..) => Grip::E,
        (_, _, true, _) => Grip::N,
        (_, _, _, true) => Grip::S,
        _ if r.contains(p) => Grip::Move,
        _ => return None,
    })
}

fn unit() -> Rect {
    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
}

/// Rectangle from a fixed `anchor` corner to the pointer `p`, keeping ratio `k` and
/// staying inside the unit square.
fn from_anchor(anchor: Pos2, p: Pos2, k: Option<f32>) -> Rect {
    let (dx, dy) = (p.x - anchor.x, p.y - anchor.y);
    let (sx, sy) = (
        if dx < 0.0 { -1.0 } else { 1.0 },
        if dy < 0.0 { -1.0 } else { 1.0 },
    );
    let (mut w, mut h) = (dx.abs(), dy.abs());
    let max_w = if sx > 0.0 { 1.0 - anchor.x } else { anchor.x };
    let max_h = if sy > 0.0 { 1.0 - anchor.y } else { anchor.y };
    if let Some(k) = k {
        // follow the dominant direction of the pointer
        if h <= 1e-6 || w / h > k {
            h = w / k;
        } else {
            w = h * k;
        }
        if w > max_w {
            w = max_w;
            h = w / k;
        }
        if h > max_h {
            h = max_h;
            w = h * k;
        }
    } else {
        w = w.min(max_w);
        h = h.min(max_h);
    }
    Rect::from_two_pos(anchor, anchor + Vec2::new(sx * w, sy * h))
}

/// Move an edge to `pos` (x for E/W, y for N/S); with a ratio, the other dimension
/// follows, centred on the marquee.
fn edge(start: Rect, grip: Grip, pos: f32, k: Option<f32>) -> Rect {
    let c = start.center();
    match grip {
        Grip::E | Grip::W => {
            let fixed = if grip == Grip::E {
                start.left()
            } else {
                start.right()
            };
            let mut w = (pos - fixed).abs().max(1e-4);
            let toward = if pos >= fixed { 1.0 - fixed } else { fixed };
            w = w.min(toward);
            let (y0, y1) = match k {
                Some(k) => {
                    let mut h = w / k;
                    let room = 2.0 * c.y.min(1.0 - c.y);
                    if h > room {
                        h = room;
                        w = h * k;
                    }
                    (c.y - h / 2.0, c.y + h / 2.0)
                }
                None => (start.top(), start.bottom()),
            };
            let x1 = if pos >= fixed { fixed + w } else { fixed - w };
            Rect::from_two_pos(Pos2::new(fixed, y0), Pos2::new(x1, y1))
        }
        _ => {
            let fixed = if grip == Grip::S {
                start.top()
            } else {
                start.bottom()
            };
            let mut h = (pos - fixed).abs().max(1e-4);
            let toward = if pos >= fixed { 1.0 - fixed } else { fixed };
            h = h.min(toward);
            let (x0, x1) = match k {
                Some(k) => {
                    let mut w = h * k;
                    let room = 2.0 * c.x.min(1.0 - c.x);
                    if w > room {
                        w = room;
                        h = w / k;
                    }
                    (c.x - w / 2.0, c.x + w / 2.0)
                }
                None => (start.left(), start.right()),
            };
            let y1 = if pos >= fixed { fixed + h } else { fixed - h };
            Rect::from_two_pos(Pos2::new(x0, fixed), Pos2::new(x1, y1))
        }
    }
}

/// New marquee after dragging `grip` from `from` to `to` (normalised coordinates);
/// `start` is the marquee when the drag began.
pub fn drag(grip: Grip, start: Rect, from: Pos2, to: Pos2, k: Option<f32>) -> Rect {
    let to = unit().clamp(to);
    match grip {
        Grip::New => from_anchor(from, to, k),
        Grip::Move => {
            let d = to - from;
            let dx = d.x.clamp(-start.left(), 1.0 - start.right());
            let dy = d.y.clamp(-start.top(), 1.0 - start.bottom());
            start.translate(Vec2::new(dx, dy))
        }
        Grip::NW => from_anchor(start.right_bottom(), to, k),
        Grip::NE => from_anchor(start.left_bottom(), to, k),
        Grip::SW => from_anchor(start.right_top(), to, k),
        Grip::SE => from_anchor(start.left_top(), to, k),
        Grip::E | Grip::W => edge(start, grip, to.x, k),
        Grip::N | Grip::S => edge(start, grip, to.y, k),
    }
}

/// `r` changed to ratio `k` around its centre (keeping the width, or the height when
/// the width would not fit), inside the unit square.
pub fn fit_ratio(r: Rect, k: f32) -> Rect {
    let c = r.center();
    let (mut w, mut h) = (r.width(), r.width() / k);
    if h > 1.0 {
        h = 1.0;
        w = h * k;
    }
    if w > 1.0 {
        w = 1.0;
        h = w / k;
    }
    let cx = c.x.clamp(w / 2.0, 1.0 - w / 2.0);
    let cy = c.y.clamp(h / 2.0, 1.0 - h / 2.0);
    Rect::from_center_size(Pos2::new(cx, cy), Vec2::new(w, h))
}

/// The largest centred rectangle of ratio `k` in the unit square.
pub fn largest(k: f32) -> Rect {
    let (w, h) = if k >= 1.0 { (1.0, 1.0 / k) } else { (k, 1.0) };
    Rect::from_center_size(Pos2::new(0.5, 0.5), Vec2::new(w, h))
}

/// The ratio the Crop palette `crop` imposes on the marquee, in normalised display
/// coordinates of a preview covering the part `cover` of a frame of `frame_mm` (as
/// scanned) shown turned `q` quarter turns: the ratio × displayed height / displayed
/// width. `None` for a free ratio.
pub fn display_ratio(cover: Crop, frame_mm: (f32, f32), q: u8, crop: &CropSettings) -> Option<f32> {
    let (fw, fh) = frame_mm;
    let rot = q % 2 == 1;
    let (cw, ch) = ((cover.u1 - cover.u0) * fw, (cover.v1 - cover.v0) * fh);
    let (wd, hd) = if rot { (ch, cw) } else { (cw, ch) };
    let frame_ratio = if rot { fh / fw } else { fw / fh };
    crop.aspect
        .ratio(frame_ratio, crop.aspect_custom, crop.portrait)
        .map(|r| r * hd / wd.max(1e-6))
}

/// A frame's marquee `c` (frame coordinates) made to the ratio of the Crop palette
/// `crop` around its centre (keeping its width as shown, or its height when the width
/// would not fit), or with no marquee the largest one of that ratio, inside the part
/// `cover` of the frame its preview shows. `frame_mm`: the frame's size as scanned;
/// `q` and `flip`: how it is shown (quarter turns, mirrored). `None` for a free ratio.
pub fn refit(
    c: Option<Crop>,
    cover: Crop,
    frame_mm: (f32, f32),
    q: u8,
    flip: bool,
    crop: &CropSettings,
) -> Option<Crop> {
    let k = display_ratio(cover, frame_mm, q, crop)?;
    let to_disp = |c: Crop| {
        let img = |x: f32, y: f32| {
            (
                (x - cover.u0) / (cover.u1 - cover.u0).max(1e-6),
                (y - cover.v0) / (cover.v1 - cover.v0).max(1e-6),
            )
        };
        let (a0, b0) = img(c.u0, c.v0);
        let (a1, b1) = img(c.u1, c.v1);
        let a = src_to_disp(a0, b0, q, flip);
        let b = src_to_disp(a1, b1, q, flip);
        Rect::from_two_pos(Pos2::new(a.0, a.1), Pos2::new(b.0, b.1))
    };
    let r = c
        .map(|c| fit_ratio(to_disp(c), k))
        .unwrap_or_else(|| largest(k));
    let frame = |x: f32, y: f32| {
        let (x, y) = disp_to_src(x, y, q, flip);
        (
            cover.u0 + x * (cover.u1 - cover.u0),
            cover.v0 + y * (cover.v1 - cover.v0),
        )
    };
    let (a, b) = (frame(r.min.x, r.min.y), frame(r.max.x, r.max.y));
    Some(
        Crop {
            u0: a.0,
            v0: a.1,
            u1: b.0,
            v1: b.1,
        }
        .norm(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Aspect;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn grips_are_found_on_corners_edges_and_inside() {
        let r = Rect::from_min_max(Pos2::new(100.0, 100.0), Pos2::new(300.0, 200.0));
        assert_eq!(grip_at(r, Pos2::new(101.0, 99.0), 6.0), Some(Grip::NW));
        assert_eq!(grip_at(r, Pos2::new(300.0, 203.0), 6.0), Some(Grip::SE));
        assert_eq!(grip_at(r, Pos2::new(200.0, 100.0), 6.0), Some(Grip::N));
        assert_eq!(grip_at(r, Pos2::new(298.0, 150.0), 6.0), Some(Grip::E));
        assert_eq!(grip_at(r, Pos2::new(200.0, 150.0), 6.0), Some(Grip::Move));
        assert_eq!(grip_at(r, Pos2::new(50.0, 150.0), 6.0), None);
    }

    #[test]
    fn new_marquee_keeps_the_ratio() {
        let r = drag(
            Grip::New,
            Rect::NOTHING,
            Pos2::new(0.1, 0.1),
            Pos2::new(0.7, 0.3),
            Some(1.5),
        );
        assert!(close(r.width() / r.height(), 1.5));
        assert!(close(r.left(), 0.1) && close(r.top(), 0.1));
        // free: follows the pointer
        let f = drag(
            Grip::New,
            Rect::NOTHING,
            Pos2::new(0.1, 0.1),
            Pos2::new(0.7, 0.3),
            None,
        );
        assert!(close(f.right(), 0.7) && close(f.bottom(), 0.3));
    }

    #[test]
    fn corner_resize_anchors_the_opposite_corner_and_stays_inside() {
        let start = Rect::from_min_max(Pos2::new(0.2, 0.2), Pos2::new(0.5, 0.4));
        let r = drag(
            Grip::SE,
            start,
            Pos2::new(0.5, 0.4),
            Pos2::new(2.0, 2.0),
            Some(1.5),
        );
        assert!(close(r.left(), 0.2) && close(r.top(), 0.2));
        assert!(r.right() <= 1.0 + 1e-6 && r.bottom() <= 1.0 + 1e-6);
        assert!(close(r.width() / r.height(), 1.5));
    }

    #[test]
    fn edge_resize_with_ratio_grows_the_other_side_around_the_centre() {
        let start = Rect::from_min_max(Pos2::new(0.3, 0.4), Pos2::new(0.5, 0.6));
        let r = drag(
            Grip::E,
            start,
            Pos2::new(0.5, 0.5),
            Pos2::new(0.7, 0.5),
            Some(1.0),
        );
        assert!(close(r.left(), 0.3) && close(r.width(), 0.4) && close(r.height(), 0.4));
        assert!(close(r.center().y, 0.5));
        let free = drag(
            Grip::N,
            start,
            Pos2::new(0.4, 0.4),
            Pos2::new(0.4, 0.1),
            None,
        );
        assert!(close(free.top(), 0.1) && close(free.bottom(), 0.6) && close(free.left(), 0.3));
    }

    #[test]
    fn move_is_clamped_to_the_image() {
        let start = Rect::from_min_max(Pos2::new(0.6, 0.6), Pos2::new(0.9, 0.8));
        let r = drag(
            Grip::Move,
            start,
            Pos2::new(0.7, 0.7),
            Pos2::new(1.0, 1.0),
            None,
        );
        assert!(close(r.right(), 1.0) && close(r.bottom(), 1.0) && close(r.width(), 0.3));
    }

    fn close_crop(a: Crop, b: Crop) -> bool {
        close(a.u0, b.u0) && close(a.v0, b.v0) && close(a.u1, b.u1) && close(a.v1, b.v1)
    }

    #[test]
    fn a_new_ratio_reshapes_a_frame_marquee_around_its_centre() {
        let square = CropSettings {
            aspect: Aspect::R1x1,
            ..Default::default()
        };
        // a 36 x 24 mm frame shown as scanned; the marquee is 14.4 x 9.6 mm
        let c = Crop {
            u0: 0.1,
            v0: 0.2,
            u1: 0.5,
            v1: 0.6,
        };
        let r = refit(Some(c), Crop::FULL, (36.0, 24.0), 0, false, &square).unwrap();
        // 14.4 mm wide, so 14.4 mm high: 0.6 of the frame's height, around v = 0.4
        let want = Crop {
            u0: 0.1,
            v0: 0.1,
            u1: 0.5,
            v1: 0.7,
        };
        assert!(close_crop(r, want), "{r:?}");
        // shown turned a quarter: its width on screen is 9.6 mm of the frame's height,
        // so it becomes 9.6 mm along the frame's width, around u = 0.3
        let r = refit(Some(c), Crop::FULL, (36.0, 24.0), 1, true, &square).unwrap();
        let want = Crop {
            u0: 0.3 - 4.8 / 36.0,
            v0: 0.2,
            u1: 0.3 + 4.8 / 36.0,
            v1: 0.6,
        };
        assert!(close_crop(r, want), "{r:?}");
        // a free ratio changes nothing
        let free = CropSettings {
            aspect: Aspect::Free,
            ..Default::default()
        };
        assert_eq!(
            refit(Some(c), Crop::FULL, (36.0, 24.0), 0, false, &free),
            None
        );
    }

    #[test]
    fn fitting_a_ratio_keeps_the_centre_when_possible() {
        let r = fit_ratio(
            Rect::from_min_max(Pos2::new(0.2, 0.2), Pos2::new(0.6, 0.8)),
            2.0,
        );
        assert!(
            close(r.width() / r.height(), 2.0)
                && close(r.center().x, 0.4)
                && close(r.center().y, 0.5)
        );
        let big = fit_ratio(
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
            0.5,
        );
        assert!(close(big.height(), 1.0) && close(big.width(), 0.5));
        assert!(close(largest(1.5).width(), 1.0) && close(largest(0.5).height(), 1.0));
    }
}
