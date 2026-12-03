//! Curve editor shared by the "Curves" and "LCH Editor" palettes: a free-form curve with
//! Nikon Scan's input levels (black / gray / white triangles under the graph), output
//! levels (triangles on the left) and the side buttons (histogram, auto contrast,
//! eyedroppers, reset).

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use ocs_core::process::Curve;

use crate::theme::{self, Icon};

/// Commands the editor cannot perform by itself (they need the preview image).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CurveCmd {
    AutoContrast,
    PickBlack,
    PickGray,
    PickWhite,
    ResetAll,
}

pub struct EditorState {
    drag: Option<Handle>,
    pub show_histogram: bool,
    /// Last cursor readout (input, output) 0..255.
    readout: Option<(u8, u8)>,
}

impl Default for EditorState {
    fn default() -> Self {
        EditorState {
            drag: None,
            show_histogram: true,
            readout: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Handle {
    Point(usize),
    InBlack,
    InWhite,
    Gamma,
    OutBlack,
    OutWhite,
}

pub struct Options<'a> {
    /// Histogram (256 bins) drawn behind the curve.
    pub histogram: Option<&'a [u32]>,
    /// Curve colour (white for RGB, red/green/blue for single channels).
    pub color: Color32,
    /// Show the level controls (black / gray / white points).
    pub levels: bool,
    /// Show the eyedroppers and auto contrast (Curves palette only).
    pub pickers: bool,
    pub enabled: bool,
    /// Gradient under the graph (left to right).
    pub ramp: (Color32, Color32),
    /// Optional per-x colour ramp (hue editor) instead of `ramp`.
    pub hue_ramp: bool,
    pub active_pick: Option<CurveCmd>,
}

const GRAPH: f32 = 172.0;

/// Draw the editor; returns (changed, command).
pub fn editor(
    ui: &mut Ui,
    curve: &mut Curve,
    st: &mut EditorState,
    o: &Options,
) -> (bool, Option<CurveCmd>) {
    let mut changed = false;
    let mut cmd = None;
    ui.horizontal_top(|ui| {
        // output level boxes (white at the top, black at the bottom)
        ui.vertical(|ui| {
            ui.set_width(40.0);
            ui.add_space(2.0);
            changed |= level_box(ui, &mut curve.levels.out_white, o.enabled && o.levels);
            ui.add_space(GRAPH - 44.0);
            changed |= level_box(ui, &mut curve.levels.out_black, o.enabled && o.levels);
        });
        ui.vertical(|ui| {
            let (c, k) = graph(ui, curve, st, o);
            changed |= c;
            if k.is_some() {
                cmd = k;
            }
        });
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if theme::icon_button(ui, Icon::Histogram, 22.0, o.enabled, false, "Histogram")
                .clicked()
            {
                st.show_histogram = !st.show_histogram;
            }
            if o.pickers {
                if theme::icon_button(
                    ui,
                    Icon::AutoContrast,
                    22.0,
                    o.enabled,
                    false,
                    "Auto Contrast",
                )
                .clicked()
                {
                    cmd = Some(CurveCmd::AutoContrast);
                }
                for (ic, c, tip) in [
                    (Icon::BlackPoint, CurveCmd::PickBlack, "Black point"),
                    (Icon::GrayPoint, CurveCmd::PickGray, "Gray point"),
                    (Icon::WhitePoint, CurveCmd::PickWhite, "White point"),
                ] {
                    let r = theme::icon_button(ui, ic, 22.0, o.enabled, false, tip);
                    if o.active_pick == Some(c) {
                        ui.painter().rect_stroke(
                            r.rect,
                            0.0,
                            Stroke::new(1.5, theme::pal().accent),
                            StrokeKind::Inside,
                        );
                    }
                    if r.clicked() {
                        cmd = Some(c);
                    }
                }
            } else {
                ui.add_space(26.0 * 4.0);
            }
            if theme::icon_button(ui, Icon::ResetCurve, 22.0, o.enabled, false, "Reset").clicked() {
                *curve = Curve::default();
                changed = true;
            }
            if theme::icon_button(
                ui,
                Icon::ResetAll,
                22.0,
                o.enabled,
                false,
                "Reset all curves",
            )
            .clicked()
            {
                cmd = Some(CurveCmd::ResetAll);
            }
        });
    });
    // input level boxes under the bar
    ui.horizontal(|ui| {
        ui.add_space(46.0);
        changed |= level_box(ui, &mut curve.levels.in_black, o.enabled && o.levels);
        ui.add_space(GRAPH / 2.0 - 70.0);
        let mut g = curve.levels.gamma;
        let r = ui.add_enabled(
            o.enabled && o.levels,
            egui::DragValue::new(&mut g)
                .range(0.1..=10.0)
                .speed(0.01)
                .max_decimals(2),
        );
        if r.changed() {
            curve.levels.gamma = g;
            changed = true;
        }
        ui.add_space(GRAPH / 2.0 - 70.0);
        changed |= level_box(ui, &mut curve.levels.in_white, o.enabled && o.levels);
    });
    ui.horizontal(|ui| {
        ui.add_space(60.0);
        let (i, out) = st
            .readout
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .unwrap_or_default();
        theme::label(ui, &format!("Input: {i:>3}"));
        ui.add_space(30.0);
        theme::label(ui, &format!("Output: {out:>3}"));
    });
    (changed, cmd)
}

fn level_box(ui: &mut Ui, v: &mut f32, enabled: bool) -> bool {
    let mut x = (*v * 255.0).round() as i32;
    let r = ui.add_enabled(
        enabled,
        egui::DragValue::new(&mut x).range(0..=255).speed(1.0),
    );
    if r.changed() {
        *v = x as f32 / 255.0;
        true
    } else {
        false
    }
}

fn graph(
    ui: &mut Ui,
    curve: &mut Curve,
    st: &mut EditorState,
    o: &Options,
) -> (bool, Option<CurveCmd>) {
    let mut changed = false;
    let (outer, resp) = ui.allocate_exact_size(
        Vec2::new(GRAPH + 8.0, GRAPH + 24.0),
        if o.enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        },
    );
    let r = Rect::from_min_size(outer.min + Vec2::new(6.0, 2.0), Vec2::splat(GRAPH));
    let bar = Rect::from_min_size(Pos2::new(r.left(), r.bottom() + 3.0), Vec2::new(GRAPH, 6.0));
    let p = ui.painter_at(outer.expand(2.0));
    p.rect_filled(r, 4.0, theme::pal().graph);
    // histogram
    if st.show_histogram {
        if let Some(h) = o.histogram.filter(|h| h.len() >= 256) {
            let max = h[1..255].iter().copied().max().unwrap_or(1).max(1) as f32;
            for (i, &v) in h.iter().take(256).enumerate() {
                let x = r.left() + (i as f32 + 0.5) * GRAPH / 256.0;
                let t = (v as f32 / max).min(1.0);
                p.line_segment(
                    [
                        Pos2::new(x, r.bottom()),
                        Pos2::new(x, r.bottom() - t * GRAPH),
                    ],
                    Stroke::new(1.0, theme::pal().text_dim.gamma_multiply(0.35)),
                );
            }
        }
    }
    for k in 1..4 {
        let t = k as f32 / 4.0;
        p.line_segment(
            [
                Pos2::new(r.left() + t * GRAPH, r.top()),
                Pos2::new(r.left() + t * GRAPH, r.bottom()),
            ],
            Stroke::new(1.0, theme::pal().grid),
        );
        p.line_segment(
            [
                Pos2::new(r.left(), r.top() + t * GRAPH),
                Pos2::new(r.right(), r.top() + t * GRAPH),
            ],
            Stroke::new(1.0, theme::pal().grid),
        );
    }
    p.rect_stroke(
        r,
        0.0,
        Stroke::new(1.0, theme::pal().border),
        StrokeKind::Outside,
    );
    // ramp bar
    if o.hue_ramp {
        let n = 36;
        for i in 0..n {
            let h = i as f32 / n as f32;
            let seg = Rect::from_min_max(
                Pos2::new(bar.left() + h * GRAPH, bar.top()),
                Pos2::new(
                    bar.left() + (h + 1.0 / n as f32) * GRAPH + 0.5,
                    bar.bottom(),
                ),
            );
            let c = egui::ecolor::Hsva::new(h, 0.8, 0.9, 1.0);
            p.rect_filled(seg, 0.0, Color32::from(c));
        }
    } else {
        let mut m = egui::Mesh::default();
        m.colored_vertex(bar.left_top(), o.ramp.0);
        m.colored_vertex(bar.right_top(), o.ramp.1);
        m.colored_vertex(bar.left_bottom(), o.ramp.0);
        m.colored_vertex(bar.right_bottom(), o.ramp.1);
        m.add_triangle(0, 1, 2);
        m.add_triangle(1, 2, 3);
        p.add(Shape::mesh(m));
    }
    p.rect_stroke(
        bar,
        0.0,
        Stroke::new(1.0, theme::pal().border),
        StrokeKind::Outside,
    );

    let lv = curve.levels;
    let to_screen = |x: f32, y: f32| Pos2::new(r.left() + x * GRAPH, r.bottom() - y * GRAPH);
    let from_screen = |q: Pos2| {
        (
            ((q.x - r.left()) / GRAPH).clamp(0.0, 1.0),
            ((r.bottom() - q.y) / GRAPH).clamp(0.0, 1.0),
        )
    };
    // spline space <-> display space (levels)
    let disp = |sx: f32, sy: f32| {
        let x = lv.in_black + (lv.in_white - lv.in_black) * sx.max(0.0).powf(lv.gamma);
        (x, lv.out_black + (lv.out_white - lv.out_black) * sy)
    };
    let undisp = |x: f32, y: f32| {
        let t = ((x - lv.in_black) / (lv.in_white - lv.in_black).max(1e-3)).clamp(0.0, 1.0);
        (
            t.powf(1.0 / lv.gamma.max(0.05)),
            ((y - lv.out_black) / (lv.out_white - lv.out_black).abs().max(1e-3)).clamp(0.0, 1.0),
        )
    };
    // level handles
    let tri_y = bar.bottom() + 5.0;
    let in_b = Pos2::new(r.left() + lv.in_black * GRAPH, tri_y);
    let in_w = Pos2::new(r.left() + lv.in_white * GRAPH, tri_y);
    let gx = lv.in_black + (lv.in_white - lv.in_black) * 0.5f32.powf(lv.gamma);
    let gam = Pos2::new(r.left() + gx * GRAPH, tri_y);
    let out_w = Pos2::new(r.left() - 4.0, r.bottom() - lv.out_white * GRAPH);
    let out_b = Pos2::new(r.left() - 4.0, r.bottom() - lv.out_black * GRAPH);
    if o.levels {
        let up = |c: Pos2, fill: Color32| {
            p.add(Shape::convex_polygon(
                vec![
                    c + Vec2::new(0.0, -5.0),
                    c + Vec2::new(5.0, 4.0),
                    c + Vec2::new(-5.0, 4.0),
                ],
                fill,
                Stroke::new(1.0, theme::pal().text_dim),
            ));
        };
        up(in_b, Color32::BLACK);
        up(gam, Color32::from_gray(0x90));
        up(in_w, Color32::WHITE);
        let right = |c: Pos2, fill: Color32| {
            p.add(Shape::convex_polygon(
                vec![
                    c + Vec2::new(4.0, 0.0),
                    c + Vec2::new(-4.0, -5.0),
                    c + Vec2::new(-4.0, 5.0),
                ],
                fill,
                Stroke::new(1.0, theme::pal().text_dim),
            ));
        };
        right(out_w, Color32::WHITE);
        right(out_b, Color32::BLACK);
    }

    // the curve as applied
    let lut = curve.lut(256);
    let line: Vec<Pos2> = lut
        .iter()
        .enumerate()
        .map(|(i, &v)| to_screen(i as f32 / 255.0, v))
        .collect();
    let col = if o.enabled {
        o.color
    } else {
        theme::pal().disabled
    };
    p.add(Shape::line(line, Stroke::new(1.0, col)));
    let pts: Vec<Pos2> = curve
        .points
        .iter()
        .map(|&(x, y)| {
            let (dx, dy) = disp(x, y);
            to_screen(dx, dy)
        })
        .collect();
    for (i, q) in pts.iter().enumerate() {
        let sel = st.drag == Some(Handle::Point(i));
        let rr = Rect::from_center_size(*q, Vec2::splat(5.0));
        p.rect_filled(
            rr,
            0.0,
            if sel {
                theme::pal().accent
            } else {
                theme::pal().graph
            },
        );
        p.rect_stroke(
            rr,
            0.0,
            Stroke::new(1.0, theme::pal().text),
            StrokeKind::Inside,
        );
    }

    if let Some(h) = resp.hover_pos().filter(|h| r.contains(*h)) {
        let (x, _) = from_screen(h);
        let i = (x * 255.0).round() as usize;
        st.readout = Some((i as u8, (lut[i.min(255)] * 255.0).round() as u8));
    }
    if !o.enabled {
        return (false, None);
    }
    let near = |q: Pos2| -> Option<Handle> {
        if o.levels {
            for (h, c) in [
                (Handle::InBlack, in_b),
                (Handle::Gamma, gam),
                (Handle::InWhite, in_w),
                (Handle::OutWhite, out_w),
                (Handle::OutBlack, out_b),
            ] {
                if c.distance(q) < 7.0 {
                    return Some(h);
                }
            }
        }
        pts.iter()
            .enumerate()
            .map(|(i, c)| (i, c.distance(q)))
            .filter(|(_, d)| *d < 7.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| Handle::Point(i))
    };
    if resp.drag_started() {
        if let Some(q) = resp.interact_pointer_pos() {
            st.drag = near(q);
            if st.drag.is_none() && r.contains(q) {
                // start dragging a new point on the curve
                let (x, y) = from_screen(q);
                let (sx, sy) = undisp(x, y);
                curve.points.push((sx, sy));
                curve.points.sort_by(|a, b| a.0.total_cmp(&b.0));
                st.drag = curve
                    .points
                    .iter()
                    .position(|&(a, _)| a == sx)
                    .map(Handle::Point);
                changed = true;
            }
        }
    }
    if resp.dragged() {
        if let (Some(h), Some(q)) = (st.drag, resp.interact_pointer_pos()) {
            let (x, y) = from_screen(q);
            let l = &mut curve.levels;
            match h {
                Handle::InBlack => l.in_black = x.min(l.in_white - 0.02),
                Handle::InWhite => l.in_white = x.max(l.in_black + 0.02),
                Handle::Gamma => {
                    let t =
                        ((x - l.in_black) / (l.in_white - l.in_black).max(1e-3)).clamp(0.02, 0.98);
                    l.gamma = (0.5f32.ln() / t.ln()).recip().clamp(0.1, 10.0);
                }
                Handle::OutWhite => l.out_white = y,
                Handle::OutBlack => l.out_black = y,
                Handle::Point(i) => {
                    let n = curve.points.len();
                    if i < n {
                        let (mut sx, sy) = undisp(x, y);
                        let outside = !r.expand(14.0).contains(q);
                        if outside && n > 2 && i != 0 && i != n - 1 {
                            curve.points.remove(i);
                            st.drag = None;
                        } else {
                            if i == 0 {
                                sx = sx.min(curve.points[1].0 - 0.01);
                            } else if i == n - 1 {
                                sx = sx.max(curve.points[n - 2].0 + 0.01);
                            } else {
                                sx = sx.clamp(
                                    curve.points[i - 1].0 + 0.01,
                                    curve.points[i + 1].0 - 0.01,
                                );
                            }
                            curve.points[i] = (sx, sy);
                        }
                    }
                }
            }
            changed = true;
        }
    }
    if resp.drag_stopped() {
        st.drag = None;
    }
    if resp.secondary_clicked() {
        if let Some(Handle::Point(i)) = resp.interact_pointer_pos().and_then(near) {
            if i != 0 && i != curve.points.len() - 1 {
                curve.points.remove(i);
                changed = true;
            }
        }
    }
    (changed, None)
}
