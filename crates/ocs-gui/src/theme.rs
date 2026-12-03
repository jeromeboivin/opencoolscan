//! Look and feel: Windows-classic widgets for the application frame, tool palettes and
//! dialogs, and the dark metallic "skin" of Nikon Scan's scan window. All icons are drawn
//! with vector primitives (no bitmaps are taken from Nikon Scan).

use eframe::egui::{
    self, epaint::Vertex, Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Response, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2,
};

pub const FACE: Color32 = Color32::from_rgb(0xF0, 0xF0, 0xF0);
pub const FACE_DARK: Color32 = Color32::from_rgb(0xE1, 0xE1, 0xE1);
pub const SHADOW: Color32 = Color32::from_rgb(0xA0, 0xA0, 0xA0);
pub const DARK_SHADOW: Color32 = Color32::from_rgb(0x69, 0x69, 0x69);
pub const HILIGHT: Color32 = Color32::WHITE;
pub const SELECTION: Color32 = Color32::from_rgb(0x33, 0x99, 0xFF);
pub const DESKTOP: Color32 = Color32::from_rgb(0x80, 0x80, 0x80);
pub const TEXT: Color32 = Color32::from_rgb(0x10, 0x10, 0x10);
pub const TEXT_DISABLED: Color32 = Color32::from_rgb(0x8C, 0x8C, 0x8C);
/// Label colour used in the tool palettes (Nikon uses a muted blue-gray).
pub const LABEL: Color32 = Color32::from_rgb(0x55, 0x5E, 0x6E);

// scan window skin
pub const SKIN: Color32 = Color32::from_rgb(0x9A, 0x9A, 0x9A);
pub const SKIN_LIGHT: Color32 = Color32::from_rgb(0xC4, 0xC4, 0xC4);
pub const SKIN_DARK: Color32 = Color32::from_rgb(0x5C, 0x5C, 0x5C);
pub const SKIN_PANEL: Color32 = Color32::from_rgb(0x55, 0x55, 0x55);
pub const PREVIEW_BG: Color32 = Color32::from_rgb(0xA8, 0xA8, 0xA8);
pub const SKIN_TEXT: Color32 = Color32::from_rgb(0x30, 0x30, 0x30);
pub const INFO_TEXT: Color32 = Color32::from_rgb(0xE8, 0xE8, 0xE8);

pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::light();
    v.panel_fill = FACE;
    v.window_fill = FACE;
    v.extreme_bg_color = Color32::WHITE;
    v.faint_bg_color = FACE_DARK;
    v.window_corner_radius = CornerRadius::ZERO;
    v.menu_corner_radius = CornerRadius::ZERO;
    v.window_shadow = egui::epaint::Shadow {
        offset: [2, 2],
        blur: 4,
        spread: 0,
        color: Color32::from_black_alpha(60),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [2, 2],
        blur: 3,
        spread: 0,
        color: Color32::from_black_alpha(60),
    };
    v.window_stroke = Stroke::new(1.0, DARK_SHADOW);
    v.selection.bg_fill = SELECTION;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.hyperlink_color = Color32::from_rgb(0x00, 0x66, 0xCC);
    v.slider_trailing_fill = false;
    v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.45 };
    for (w, fill) in [
        (&mut v.widgets.noninteractive, FACE),
        (&mut v.widgets.inactive, FACE_DARK),
        (&mut v.widgets.hovered, Color32::from_rgb(0xE5, 0xF1, 0xFB)),
        (&mut v.widgets.active, Color32::from_rgb(0xCC, 0xE4, 0xF7)),
        (&mut v.widgets.open, Color32::from_rgb(0xCC, 0xE4, 0xF7)),
    ] {
        w.corner_radius = CornerRadius::ZERO;
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.fg_stroke = Stroke::new(1.0, TEXT);
        w.expansion = 0.0;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, SHADOW);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0xAD, 0xAD, 0xAD));
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x00, 0x78, 0xD7));
    v.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x00, 0x54, 0x99));
    v.widgets.open.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x00, 0x54, 0x99));
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(6.0, 4.0);
        s.spacing.button_padding = Vec2::new(6.0, 2.0);
        s.spacing.interact_size.y = 20.0;
        s.spacing.window_margin = egui::Margin::same(4);
        s.spacing.menu_margin = egui::Margin::same(2);
        s.interaction.tooltip_delay = 0.4;
        for (_, f) in s.text_styles.iter_mut() {
            if f.size > 13.0 {
                f.size = 13.0;
            } else if f.size >= 12.0 {
                f.size = 12.0;
            }
        }
    });
}

pub fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        m(a.r(), b.r()),
        m(a.g(), b.g()),
        m(a.b(), b.b()),
        m(a.a(), b.a()),
    )
}

/// Vertical gradient.
pub fn vgradient(p: &Painter, r: Rect, top: Color32, bottom: Color32) {
    let mut m = Mesh::default();
    m.colored_vertex(r.left_top(), top);
    m.colored_vertex(r.right_top(), top);
    m.colored_vertex(r.left_bottom(), bottom);
    m.colored_vertex(r.right_bottom(), bottom);
    m.add_triangle(0, 1, 2);
    m.add_triangle(1, 2, 3);
    p.add(Shape::mesh(m));
}

/// Disc with a radial gradient whose bright spot is offset towards the top-left.
pub fn shaded_disc(p: &Painter, c: Pos2, r: f32, light: Color32, dark: Color32) {
    let mut m = Mesh::default();
    let hot = c + Vec2::new(-r * 0.35, -r * 0.4);
    m.vertices.push(Vertex {
        pos: hot,
        uv: egui::epaint::WHITE_UV,
        color: light,
    });
    let n = 40;
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        let pos = c + Vec2::new(a.cos(), a.sin()) * r;
        // darker on the far side from the light
        let d = ((pos - hot).length() / (2.0 * r)).clamp(0.0, 1.0);
        m.vertices.push(Vertex {
            pos,
            uv: egui::epaint::WHITE_UV,
            color: lerp(light, dark, 0.35 + d * 0.65),
        });
    }
    for i in 1..=n as u32 {
        m.add_triangle(0, i, i + 1);
    }
    p.add(Shape::mesh(m));
}

/// Classic 3D frame: raised (button) or sunken (field).
pub fn bevel(p: &Painter, r: Rect, raised: bool) {
    let (a, b) = if raised {
        (HILIGHT, DARK_SHADOW)
    } else {
        (SHADOW, HILIGHT)
    };
    let r = r.shrink(0.5);
    p.line_segment([r.left_bottom(), r.left_top()], Stroke::new(1.0, a));
    p.line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, a));
    p.line_segment([r.right_top(), r.right_bottom()], Stroke::new(1.0, b));
    p.line_segment([r.right_bottom(), r.left_bottom()], Stroke::new(1.0, b));
}

pub fn triangle(p: &Painter, c: Pos2, size: f32, dir: Dir, color: Color32) {
    let s = size / 2.0;
    let pts = match dir {
        Dir::Right => vec![
            c + Vec2::new(-s * 0.6, -s),
            c + Vec2::new(s * 0.6, 0.0),
            c + Vec2::new(-s * 0.6, s),
        ],
        Dir::Left => vec![
            c + Vec2::new(s * 0.6, -s),
            c + Vec2::new(-s * 0.6, 0.0),
            c + Vec2::new(s * 0.6, s),
        ],
        Dir::Down => vec![
            c + Vec2::new(-s, -s * 0.6),
            c + Vec2::new(s, -s * 0.6),
            c + Vec2::new(0.0, s * 0.6),
        ],
        Dir::Up => vec![
            c + Vec2::new(-s, s * 0.6),
            c + Vec2::new(s, s * 0.6),
            c + Vec2::new(0.0, -s * 0.6),
        ],
    };
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Every icon used by the toolbar, the scan window and the palettes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Open,
    Save,
    Copy,
    Print,
    Hand,
    Marquee,
    Zoom,
    ZoomIn,
    ZoomOut,
    RotateCcw,
    RotateCw,
    FlipH,
    FlipV,
    Help,
    ScanWindow,
    Eject,
    AutoFocus,
    AutoExposure,
    FocusPoint,
    Histogram,
    AutoContrast,
    BlackPoint,
    GrayPoint,
    WhitePoint,
    ResetCurve,
    ResetAll,
    Up,
    Down,
    NewItem,
    Trash,
    Thumbnails,
    Warning,
}

/// Draw `icon` inside `r` with colour `c`.
pub fn icon(p: &Painter, r: Rect, which: Icon, c: Color32) {
    let s = r.width().min(r.height());
    let k = s / 16.0;
    let o = r.center() - Vec2::splat(8.0 * k);
    let at = |x: f32, y: f32| o + Vec2::new(x * k, y * k);
    let st = Stroke::new((1.2 * k).max(1.0), c);
    let fill_rect = |x0: f32, y0: f32, x1: f32, y1: f32, col: Color32| {
        p.rect_filled(Rect::from_min_max(at(x0, y0), at(x1, y1)), 0.0, col)
    };
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
        p.rect_stroke(
            Rect::from_min_max(at(x0, y0), at(x1, y1)),
            0.0,
            st,
            StrokeKind::Middle,
        )
    };
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(
            pts.iter().map(|&(x, y)| at(x, y)).collect(),
            st,
        ))
    };
    let arc = |cx: f32, cy: f32, rad: f32, a0: f32, a1: f32| {
        let n = 16;
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
                at(cx + rad * a.cos(), cy + rad * a.sin())
            })
            .collect();
        p.add(Shape::line(pts, st));
    };
    match which {
        Icon::Open => {
            p.add(Shape::convex_polygon(
                vec![
                    at(1.0, 4.0),
                    at(6.0, 4.0),
                    at(7.0, 5.5),
                    at(13.0, 5.5),
                    at(13.0, 13.0),
                    at(1.0, 13.0),
                ],
                Color32::from_rgb(0xE8, 0xC8, 0x6A),
                st,
            ));
            p.add(Shape::convex_polygon(
                vec![at(3.5, 7.5), at(15.5, 7.5), at(13.0, 13.0), at(1.0, 13.0)],
                Color32::from_rgb(0xF6, 0xDE, 0x8E),
                st,
            ));
        }
        Icon::Save => {
            fill_rect(2.0, 2.0, 14.0, 14.0, lerp(c, Color32::WHITE, 0.55));
            rect(2.0, 2.0, 14.0, 14.0);
            fill_rect(4.5, 2.0, 11.5, 7.0, Color32::WHITE);
            rect(4.5, 2.0, 11.5, 7.0);
            fill_rect(5.0, 9.5, 11.0, 14.0, c);
        }
        Icon::Copy => {
            fill_rect(2.0, 1.5, 10.0, 11.0, Color32::WHITE);
            rect(2.0, 1.5, 10.0, 11.0);
            fill_rect(6.0, 5.0, 14.0, 14.5, Color32::WHITE);
            rect(6.0, 5.0, 14.0, 14.5);
            for y in [8.0, 10.0, 12.0] {
                line(&[(8.0, y), (12.0, y)]);
            }
        }
        Icon::Print => {
            fill_rect(4.0, 1.5, 12.0, 6.0, Color32::WHITE);
            rect(4.0, 1.5, 12.0, 6.0);
            fill_rect(1.5, 6.0, 14.5, 11.5, lerp(c, Color32::WHITE, 0.6));
            rect(1.5, 6.0, 14.5, 11.5);
            fill_rect(4.0, 9.5, 12.0, 14.5, Color32::WHITE);
            rect(4.0, 9.5, 12.0, 14.5);
        }
        Icon::Hand => {
            for (i, x) in [4.5f32, 6.8, 9.1, 11.4].iter().enumerate() {
                let top = [4.0, 2.0, 2.5, 4.0][i];
                line(&[(*x, 9.0), (*x, top)]);
            }
            line(&[(2.0, 8.0), (4.5, 11.0)]);
            arc(8.0, 10.5, 4.0, 0.0, 180.0);
            line(&[(12.0, 10.5), (11.4, 4.0)]);
        }
        Icon::Marquee => {
            let d = Stroke::new(st.width, c);
            let r2 = Rect::from_min_max(at(2.5, 3.5), at(13.5, 12.5));
            for seg in egui::Shape::dashed_line(
                &[
                    r2.left_top(),
                    r2.right_top(),
                    r2.right_bottom(),
                    r2.left_bottom(),
                    r2.left_top(),
                ],
                d,
                2.0 * k,
                1.5 * k,
            ) {
                p.add(seg);
            }
        }
        Icon::Zoom | Icon::ZoomIn | Icon::ZoomOut => {
            p.circle_stroke(at(6.5, 6.5), 4.5 * k, st);
            line(&[(10.0, 10.0), (14.5, 14.5)]);
            p.line_segment([at(10.0, 10.0), at(14.5, 14.5)], Stroke::new(2.4 * k, c));
            if which != Icon::Zoom {
                line(&[(4.5, 6.5), (8.5, 6.5)]);
            }
            if which == Icon::ZoomIn {
                line(&[(6.5, 4.5), (6.5, 8.5)]);
            }
        }
        Icon::RotateCcw | Icon::RotateCw => {
            let ccw = which == Icon::RotateCcw;
            arc(8.0, 9.0, 5.0, 200.0, 470.0);
            let (tip, a, b) = if ccw {
                ((2.7, 7.0), (0.8, 4.2), (5.4, 5.6))
            } else {
                ((13.3, 7.0), (15.2, 4.2), (10.6, 5.6))
            };
            p.add(Shape::convex_polygon(
                vec![at(tip.0, tip.1 + 2.5), at(a.0, a.1), at(b.0, b.1)],
                c,
                Stroke::NONE,
            ));
        }
        Icon::FlipH => {
            line(&[(8.0, 2.0), (8.0, 14.0)]);
            p.add(Shape::convex_polygon(
                vec![at(6.5, 4.0), at(6.5, 12.0), at(1.5, 8.0)],
                c,
                Stroke::NONE,
            ));
            p.add(Shape::convex_polygon(
                vec![at(9.5, 4.0), at(14.5, 8.0), at(9.5, 12.0)],
                Color32::TRANSPARENT,
                st,
            ));
        }
        Icon::FlipV => {
            line(&[(2.0, 8.0), (14.0, 8.0)]);
            p.add(Shape::convex_polygon(
                vec![at(4.0, 6.5), at(12.0, 6.5), at(8.0, 1.5)],
                c,
                Stroke::NONE,
            ));
            p.add(Shape::convex_polygon(
                vec![at(4.0, 9.5), at(8.0, 14.5), at(12.0, 9.5)],
                Color32::TRANSPARENT,
                st,
            ));
        }
        Icon::Help => {
            p.text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                "?",
                egui::FontId::proportional(15.0 * k),
                c,
            );
        }
        Icon::ScanWindow => {
            fill_rect(3.0, 1.0, 13.0, 15.0, lerp(c, Color32::WHITE, 0.7));
            rect(3.0, 1.0, 13.0, 15.0);
            fill_rect(5.0, 3.0, 11.0, 9.0, Color32::from_rgb(0x55, 0x55, 0x55));
            fill_rect(5.0, 11.0, 11.0, 13.0, Color32::from_rgb(0xD0, 0xB0, 0x40));
        }
        Icon::Eject => {
            p.add(Shape::convex_polygon(
                vec![at(2.5, 9.0), at(13.5, 9.0), at(8.0, 3.0)],
                c,
                Stroke::NONE,
            ));
            fill_rect(2.5, 11.0, 13.5, 13.5, c);
        }
        Icon::AutoFocus => {
            for j in 0..6 {
                for i in 0..6 {
                    if (i + j) % 2 == 0 {
                        fill_rect(
                            2.0 + i as f32 * 2.0,
                            2.0 + j as f32 * 2.0,
                            4.0 + i as f32 * 2.0,
                            4.0 + j as f32 * 2.0,
                            c,
                        );
                    }
                }
            }
        }
        Icon::AutoExposure => {
            p.circle_stroke(at(8.0, 8.0), 6.0 * k, st);
            let mut pts = vec![at(8.0, 2.0)];
            for i in 0..=16 {
                let a = (-90.0 + 180.0 * i as f32 / 16.0f32).to_radians();
                pts.push(at(8.0 + 6.0 * a.cos(), 8.0 + 6.0 * a.sin()));
            }
            p.add(Shape::convex_polygon(pts, c, Stroke::NONE));
            for i in 0..8 {
                let a = (i as f32 * 45.0f32).to_radians();
                p.line_segment(
                    [
                        at(8.0 + 6.5 * a.cos(), 8.0 + 6.5 * a.sin()),
                        at(8.0 + 8.0 * a.cos(), 8.0 + 8.0 * a.sin()),
                    ],
                    st,
                );
            }
        }
        Icon::FocusPoint => {
            p.circle_stroke(at(8.0, 8.0), 5.0 * k, st);
            line(&[(8.0, 1.0), (8.0, 5.0)]);
            line(&[(8.0, 11.0), (8.0, 15.0)]);
            line(&[(1.0, 8.0), (5.0, 8.0)]);
            line(&[(11.0, 8.0), (15.0, 8.0)]);
        }
        Icon::Histogram => {
            let hs = [3.0, 6.0, 10.0, 12.0, 8.0, 11.0, 6.0, 4.0];
            for (i, h) in hs.iter().enumerate() {
                let x = 2.0 + i as f32 * 1.6;
                fill_rect(x, 14.0 - h, x + 1.0, 14.0, c);
            }
            line(&[(1.0, 14.5), (15.0, 14.5)]);
        }
        Icon::AutoContrast => {
            p.circle_stroke(at(8.0, 8.0), 6.0 * k, st);
            let mut pts = vec![];
            for i in 0..=16 {
                let a = (90.0 + 180.0 * i as f32 / 16.0f32).to_radians();
                pts.push(at(8.0 + 6.0 * a.cos(), 8.0 + 6.0 * a.sin()));
            }
            p.add(Shape::convex_polygon(pts, c, Stroke::NONE));
        }
        Icon::BlackPoint | Icon::GrayPoint | Icon::WhitePoint => {
            let fill = match which {
                Icon::BlackPoint => Color32::BLACK,
                Icon::GrayPoint => Color32::from_gray(140),
                _ => Color32::WHITE,
            };
            // eyedropper
            p.add(Shape::convex_polygon(
                vec![
                    at(2.0, 14.0),
                    at(3.0, 11.0),
                    at(9.0, 5.0),
                    at(11.0, 7.0),
                    at(5.0, 13.0),
                ],
                fill,
                st,
            ));
            p.add(Shape::convex_polygon(
                vec![at(9.0, 3.5), at(12.5, 7.0), at(14.5, 5.0), at(11.0, 1.5)],
                c,
                Stroke::NONE,
            ));
        }
        Icon::ResetCurve => {
            line(&[(2.0, 14.0), (14.0, 2.0)]);
            rect(2.0, 2.0, 14.0, 14.0);
        }
        Icon::ResetAll => {
            line(&[(2.0, 14.0), (14.0, 2.0)]);
            line(&[(4.0, 14.0), (14.0, 4.0)]);
            line(&[(6.0, 14.0), (14.0, 6.0)]);
            rect(2.0, 2.0, 14.0, 14.0);
        }
        Icon::Up => {
            p.add(Shape::convex_polygon(
                vec![
                    at(8.0, 2.0),
                    at(14.0, 9.0),
                    at(10.5, 9.0),
                    at(10.5, 14.0),
                    at(5.5, 14.0),
                    at(5.5, 9.0),
                    at(2.0, 9.0),
                ],
                c,
                Stroke::NONE,
            ));
        }
        Icon::Down => {
            p.add(Shape::convex_polygon(
                vec![
                    at(8.0, 14.0),
                    at(2.0, 7.0),
                    at(5.5, 7.0),
                    at(5.5, 2.0),
                    at(10.5, 2.0),
                    at(10.5, 7.0),
                    at(14.0, 7.0),
                ],
                c,
                Stroke::NONE,
            ));
        }
        Icon::NewItem => {
            fill_rect(3.0, 1.5, 11.0, 13.0, Color32::WHITE);
            rect(3.0, 1.5, 11.0, 13.0);
            line(&[(11.5, 10.0), (11.5, 15.0)]);
            line(&[(9.0, 12.5), (14.0, 12.5)]);
        }
        Icon::Trash => {
            rect(4.0, 4.0, 12.0, 14.5);
            line(&[(2.5, 4.0), (13.5, 4.0)]);
            line(&[(6.5, 2.0), (9.5, 2.0)]);
            for x in [6.0, 8.0, 10.0] {
                line(&[(x, 6.0), (x, 12.5)]);
            }
        }
        Icon::Thumbnails => {
            for (x, y) in [(2.0, 2.0), (9.0, 2.0), (2.0, 9.0), (9.0, 9.0)] {
                fill_rect(x, y, x + 5.0, y + 5.0, c);
            }
        }
        Icon::Warning => {
            p.add(Shape::convex_polygon(
                vec![at(8.0, 1.5), at(15.0, 14.5), at(1.0, 14.5)],
                Color32::from_rgb(0xF5, 0xC5, 0x18),
                Stroke::new(k, DARK_SHADOW),
            ));
            p.text(
                at(8.0, 9.5),
                egui::Align2::CENTER_CENTER,
                "!",
                egui::FontId::proportional(10.0 * k),
                Color32::BLACK,
            );
        }
    }
}

/// Flat toolbar button: icon only, raised frame on hover, sunken when `selected`.
pub fn tool_button(
    ui: &mut Ui,
    which: Icon,
    size: f32,
    selected: bool,
    enabled: bool,
    tip: &str,
) -> Response {
    let (r, resp) = ui.allocate_exact_size(
        Vec2::splat(size),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter_at(r.expand(1.0));
    if selected {
        p.rect_filled(r, 0.0, Color32::from_rgb(0xE0, 0xE8, 0xF4));
        bevel(&p, r, false);
    } else if enabled && resp.hovered() {
        bevel(&p, r, !resp.is_pointer_button_down_on());
    }
    let col = if enabled {
        Color32::from_rgb(0x30, 0x30, 0x38)
    } else {
        TEXT_DISABLED
    };
    icon(&p, r.shrink(size * 0.15), which, col);
    if tip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tip)
    }
}

/// Small square framed icon button as used inside the tool palettes and the scan
/// window's control area (`dark` = metallic scan-window style).
pub fn icon_button(
    ui: &mut Ui,
    which: Icon,
    size: f32,
    enabled: bool,
    dark: bool,
    tip: &str,
) -> Response {
    let (r, resp) = ui.allocate_exact_size(
        Vec2::splat(size),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter_at(r.expand(1.0));
    let down = resp.is_pointer_button_down_on();
    if dark {
        vgradient(
            &p,
            r,
            if down {
                SKIN_DARK
            } else {
                Color32::from_gray(0xD8)
            },
            if down {
                SKIN_LIGHT
            } else {
                Color32::from_gray(0x80)
            },
        );
        p.rect_stroke(
            r,
            1.0,
            Stroke::new(1.0, Color32::from_gray(0x40)),
            StrokeKind::Inside,
        );
    } else {
        p.rect_filled(r, 0.0, if down { FACE_DARK } else { FACE });
        bevel(&p, r, !down);
    }
    let col = if !enabled {
        TEXT_DISABLED
    } else if dark {
        Color32::from_gray(0x28)
    } else {
        Color32::from_rgb(0x40, 0x40, 0x48)
    };
    icon(&p, r.shrink(size * 0.18), which, col);
    if tip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tip)
    }
}

/// Nikon-style skinned drop-down (dark gradient bar with ribbing and a triangle).
/// Returns the response of the bar; the caller opens a popup menu on click.
pub fn skin_combo(ui: &mut Ui, text: &str, width: f32, enabled: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(
        Vec2::new(width, 17.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter_at(r.expand(1.0));
    vgradient(&p, r, Color32::from_gray(0xE6), Color32::from_gray(0x7A));
    p.rect_stroke(
        r,
        0.0,
        Stroke::new(1.0, Color32::from_gray(0x30)),
        StrokeKind::Inside,
    );
    for i in 0..5 {
        let y = r.top() + 3.0 + i as f32 * 2.4;
        p.line_segment(
            [Pos2::new(r.left() + 2.0, y), Pos2::new(r.left() + 7.0, y)],
            Stroke::new(1.0, Color32::from_gray(0x20)),
        );
    }
    let btn = Rect::from_min_max(
        Pos2::new(r.right() - 16.0, r.top() + 1.0),
        r.right_bottom() - Vec2::new(1.0, 1.0),
    );
    vgradient(&p, btn, Color32::from_gray(0x60), Color32::from_gray(0x18));
    triangle(&p, btn.center(), 9.0, Dir::Down, Color32::from_gray(0xF0));
    p.text(
        Pos2::new(r.left() + 10.0, r.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(11.0),
        if enabled {
            Color32::from_rgb(0x10, 0x18, 0x40)
        } else {
            Color32::from_rgb(0x60, 0x68, 0x80)
        },
    );
    resp
}

/// Round "gem" button of the control area (Prefs / Help / Tools).
pub fn gem_button(
    ui: &mut Ui,
    label: &str,
    color: Color32,
    enabled: bool,
    menu_arrow: bool,
) -> Response {
    let (r, resp) = ui.allocate_exact_size(
        Vec2::new(40.0, 34.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter_at(r.expand(2.0));
    p.text(
        Pos2::new(r.center().x, r.top() + 5.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(11.0),
        SKIN_TEXT,
    );
    let c = Pos2::new(r.center().x, r.bottom() - 9.0);
    p.circle_filled(c, 8.5, Color32::from_gray(0x50));
    let col = if enabled {
        color
    } else {
        Color32::from_gray(0x90)
    };
    let down = resp.is_pointer_button_down_on();
    shaded_disc(
        &p,
        c,
        7.0,
        lerp(col, Color32::WHITE, if down { 0.2 } else { 0.6 }),
        lerp(col, Color32::BLACK, 0.45),
    );
    if menu_arrow {
        triangle(
            &p,
            c + Vec2::new(4.0, 4.0),
            7.0,
            Dir::Down,
            Color32::from_gray(0xF4),
        );
    }
    resp
}

/// Big round Preview / Scan button.
pub fn round_button(ui: &mut Ui, label: &str, enabled: bool, active: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(
        Vec2::new(56.0, 56.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter_at(r.expand(2.0));
    p.text(
        Pos2::new(r.center().x, r.top() + 6.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(11.5),
        SKIN_TEXT,
    );
    let c = Pos2::new(r.center().x, r.bottom() - 21.0);
    shaded_disc(
        &p,
        c,
        19.0,
        Color32::from_gray(0xE0),
        Color32::from_gray(0x40),
    );
    let down = resp.is_pointer_button_down_on() || active;
    let (light, dark) = if !enabled {
        (Color32::from_gray(0xC8), Color32::from_gray(0x70))
    } else if down {
        (
            Color32::from_rgb(0x70, 0xE0, 0xB0),
            Color32::from_rgb(0x08, 0x60, 0x40),
        )
    } else {
        (
            Color32::from_rgb(0x9C, 0xF8, 0xD0),
            Color32::from_rgb(0x10, 0x88, 0x5A),
        )
    };
    shaded_disc(&p, c, 15.5, light, dark);
    resp
}

/// Thin horizontal etched separator as used in the palettes.
pub fn etched(ui: &mut Ui) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 4.0), Sense::hover());
    let y = r.center().y.round() + 0.5;
    ui.painter().line_segment(
        [Pos2::new(r.left(), y), Pos2::new(r.right(), y)],
        Stroke::new(1.0, SHADOW),
    );
    ui.painter().line_segment(
        [Pos2::new(r.left(), y + 1.0), Pos2::new(r.right(), y + 1.0)],
        Stroke::new(1.0, HILIGHT),
    );
}

/// Text in the palette label colour.
pub fn label(ui: &mut Ui, text: &str) -> Response {
    ui.label(egui::RichText::new(text).color(LABEL))
}

/// Windows-style title bar drawn at the top of a window created with `title_bar(false)`
/// (blue gradient, left-aligned title, close box). Dragging it moves the window.
/// Returns true when the close box was clicked.
pub fn title_bar(ui: &mut Ui, title: &str, closable: bool) -> bool {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 21.0), Sense::hover());
    let p = ui.painter();
    vgradient(
        p,
        r,
        Color32::from_rgb(0x44, 0x9C, 0xFF),
        Color32::from_rgb(0x2A, 0x7E, 0xEA),
    );
    p.text(
        r.left_center() + Vec2::new(6.0, 0.0),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(13.0),
        Color32::WHITE,
    );
    if !closable {
        return false;
    }
    let b = Rect::from_min_size(
        Pos2::new(r.right() - 19.0, r.top() + 3.0),
        Vec2::new(16.0, 15.0),
    );
    let resp = ui.interact(b, ui.id().with(("close", title)), Sense::click());
    let p = ui.painter();
    p.rect_filled(
        b,
        0.0,
        if resp.hovered() {
            Color32::from_rgb(0xE8, 0x11, 0x23)
        } else {
            FACE
        },
    );
    bevel(p, b, !resp.is_pointer_button_down_on());
    let c = b.center();
    let col = if resp.hovered() {
        Color32::WHITE
    } else {
        Color32::BLACK
    };
    p.line_segment(
        [c + Vec2::new(-3.5, -3.5), c + Vec2::new(3.5, 3.5)],
        Stroke::new(1.6, col),
    );
    p.line_segment(
        [c + Vec2::new(-3.5, 3.5), c + Vec2::new(3.5, -3.5)],
        Stroke::new(1.6, col),
    );
    resp.clicked()
}
