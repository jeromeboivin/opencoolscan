//! Look and feel: a flat, modern style (rounded corners, soft shadows, one accent colour)
//! in a dark (default) or light variant. The layout is Nikon Scan's; all icons are drawn
//! with vector primitives (no bitmaps are taken from Nikon Scan).

use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{
    self, Color32, CornerRadius, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind,
    Ui, Vec2,
};

/// Colours of the current theme.
pub struct Pal {
    /// Work area behind the windows.
    pub bg: Color32,
    /// Window and panel background.
    pub panel: Color32,
    /// Buttons, fields, cards.
    pub surface: Color32,
    /// Hovered surfaces, tracks.
    pub surface2: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub disabled: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    /// Behind the preview image.
    pub canvas: Color32,
    /// Scan window control column.
    pub control: Color32,
    /// Information panel.
    pub info_bg: Color32,
    pub danger: Color32,
    pub warning: Color32,
    /// Curve editor graph.
    pub graph: Color32,
    pub grid: Color32,
}

const DARK: Pal = Pal {
    bg: Color32::from_rgb(0x16, 0x17, 0x1A),
    panel: Color32::from_rgb(0x24, 0x26, 0x2B),
    surface: Color32::from_rgb(0x30, 0x33, 0x39),
    surface2: Color32::from_rgb(0x3B, 0x3E, 0x46),
    border: Color32::from_rgb(0x3F, 0x42, 0x4A),
    text: Color32::from_rgb(0xE8, 0xEA, 0xED),
    text_dim: Color32::from_rgb(0xA2, 0xA7, 0xB0),
    disabled: Color32::from_rgb(0x67, 0x6B, 0x74),
    accent: Color32::from_rgb(0x4C, 0x8D, 0xFF),
    on_accent: Color32::WHITE,
    canvas: Color32::from_rgb(0x1B, 0x1C, 0x20),
    control: Color32::from_rgb(0x2A, 0x2D, 0x33),
    info_bg: Color32::from_rgb(0x1E, 0x20, 0x24),
    danger: Color32::from_rgb(0xE5, 0x48, 0x4D),
    warning: Color32::from_rgb(0xF2, 0xA9, 0x3B),
    graph: Color32::from_rgb(0x1B, 0x1C, 0x20),
    grid: Color32::from_rgb(0x34, 0x37, 0x3E),
};

const LIGHT: Pal = Pal {
    bg: Color32::from_rgb(0xDD, 0xE0, 0xE6),
    panel: Color32::from_rgb(0xF6, 0xF7, 0xF9),
    surface: Color32::WHITE,
    surface2: Color32::from_rgb(0xEC, 0xEE, 0xF2),
    border: Color32::from_rgb(0xD3, 0xD7, 0xDE),
    text: Color32::from_rgb(0x1D, 0x21, 0x27),
    text_dim: Color32::from_rgb(0x5E, 0x66, 0x72),
    disabled: Color32::from_rgb(0xA7, 0xAD, 0xB6),
    accent: Color32::from_rgb(0x2F, 0x6F, 0xEB),
    on_accent: Color32::WHITE,
    canvas: Color32::from_rgb(0xE4, 0xE7, 0xEC),
    control: Color32::from_rgb(0xEF, 0xF1, 0xF4),
    info_bg: Color32::WHITE,
    danger: Color32::from_rgb(0xD9, 0x30, 0x36),
    warning: Color32::from_rgb(0xE0, 0x90, 0x10),
    graph: Color32::WHITE,
    grid: Color32::from_rgb(0xE3, 0xE6, 0xEB),
};

static IS_DARK: AtomicBool = AtomicBool::new(true);

pub fn pal() -> &'static Pal {
    if IS_DARK.load(Ordering::Relaxed) {
        &DARK
    } else {
        &LIGHT
    }
}

pub fn is_dark() -> bool {
    IS_DARK.load(Ordering::Relaxed)
}

pub const RADIUS: f32 = 6.0;

pub fn apply(ctx: &egui::Context, dark: bool) {
    IS_DARK.store(dark, Ordering::Relaxed);
    let p = pal();
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = p.panel;
    v.window_fill = p.panel;
    v.extreme_bg_color = if dark { p.canvas } else { p.surface };
    v.faint_bg_color = p.surface2;
    v.code_bg_color = p.surface2;
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    let shadow_alpha = if dark { 110 } else { 45 };
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(shadow_alpha),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(shadow_alpha),
    };
    v.window_stroke = Stroke::new(1.0, p.border);
    v.selection.bg_fill = p.accent;
    v.selection.stroke = Stroke::new(1.0, p.on_accent);
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.striped = false;
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.panel;
    w.noninteractive.weak_bg_fill = p.panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.inactive.bg_fill = p.surface2;
    w.inactive.weak_bg_fill = p.surface;
    w.inactive.bg_stroke = Stroke::new(1.0, p.border);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.hovered.bg_fill = p.surface2;
    w.hovered.weak_bg_fill = p.surface2;
    w.hovered.bg_stroke = Stroke::new(1.0, lerp(p.border, p.accent, 0.5));
    w.hovered.fg_stroke = Stroke::new(1.0, p.text);
    w.active.bg_fill = lerp(p.surface2, p.accent, 0.3);
    w.active.weak_bg_fill = lerp(p.surface2, p.accent, 0.3);
    w.active.bg_stroke = Stroke::new(1.0, p.accent);
    w.active.fg_stroke = Stroke::new(1.0, p.text);
    w.open.bg_fill = p.surface2;
    w.open.weak_bg_fill = p.surface2;
    w.open.bg_stroke = Stroke::new(1.0, p.accent);
    w.open.fg_stroke = Stroke::new(1.0, p.text);
    for x in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        // small radius: check boxes and fields stay square-ish; custom widgets use RADIUS
        x.corner_radius = CornerRadius::same(4);
        x.expansion = 0.0;
    }
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 5.0);
        s.spacing.button_padding = Vec2::new(10.0, 3.0);
        s.spacing.interact_size.y = 22.0;
        s.spacing.window_margin = egui::Margin::same(8);
        s.spacing.menu_margin = egui::Margin::same(6);
        s.spacing.slider_rail_height = 4.0;
        s.interaction.tooltip_delay = 0.4;
        use egui::{FontId, TextStyle};
        s.text_styles = [
            (TextStyle::Heading, FontId::proportional(18.0)),
            (TextStyle::Body, FontId::proportional(13.0)),
            (TextStyle::Button, FontId::proportional(13.0)),
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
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

/// Rounded card: filled surface with a hairline border.
pub fn card(p: &Painter, r: Rect, fill: Color32) {
    p.rect_filled(r, RADIUS, fill);
    p.rect_stroke(
        r,
        RADIUS,
        Stroke::new(1.0, pal().border),
        StrokeKind::Inside,
    );
}

/// "HDR" badge of a frame scanned as a bracket of three exposures: a pill with three
/// bars, dark to light (the bracket), and the word, its top-right corner at `corner`.
pub fn hdr_badge(p: &Painter, corner: Pos2) {
    let pl = pal();
    let text = p.layout_no_wrap(
        "HDR".to_string(),
        egui::FontId::proportional(9.5),
        pl.on_accent,
    );
    let (bar_w, gap, pad) = (2.0, 1.5, 4.0);
    let bars_w = 3.0 * bar_w + 2.0 * gap;
    let size = Vec2::new(
        pad + bars_w + 3.0 + text.size().x + pad,
        text.size().y + 3.0,
    );
    let r = Rect::from_min_size(Pos2::new(corner.x - size.x, corner.y), size);
    p.rect_filled(r, size.y / 2.0, pl.accent);
    let bar_h = size.y - 7.0;
    for (i, alpha) in [0.4, 0.7, 1.0].into_iter().enumerate() {
        let x = r.left() + pad + i as f32 * (bar_w + gap);
        let bar = Rect::from_min_size(
            Pos2::new(x, r.center().y - bar_h / 2.0),
            Vec2::new(bar_w, bar_h),
        );
        p.rect_filled(bar, 0.5, pl.on_accent.gamma_multiply(alpha));
    }
    let tx = r.left() + pad + bars_w + 3.0;
    p.galley(
        Pos2::new(tx, r.center().y - text.size().y / 2.0),
        text,
        pl.on_accent,
    );
}

/// Open chevron (disclosure and drop-down marks).
pub fn chevron(p: &Painter, c: Pos2, size: f32, dir: Dir, color: Color32) {
    let s = size / 2.0;
    let h = s * 0.55;
    let pts = match dir {
        Dir::Right => [
            c + Vec2::new(-h, -s),
            c + Vec2::new(h, 0.0),
            c + Vec2::new(-h, s),
        ],
        Dir::Left => [
            c + Vec2::new(h, -s),
            c + Vec2::new(-h, 0.0),
            c + Vec2::new(h, s),
        ],
        Dir::Down => [
            c + Vec2::new(-s, -h),
            c + Vec2::new(0.0, h),
            c + Vec2::new(s, -h),
        ],
        Dir::Up => [
            c + Vec2::new(-s, h),
            c + Vec2::new(0.0, -h),
            c + Vec2::new(s, h),
        ],
    };
    p.add(Shape::line(pts.to_vec(), Stroke::new(1.6, color)));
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
    Gear,
    Sliders,
    Eye,
    ScanGo,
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
                Color32::TRANSPARENT,
                st,
            ));
            p.add(Shape::convex_polygon(
                vec![at(3.5, 7.5), at(15.5, 7.5), at(13.0, 13.0), at(1.0, 13.0)],
                Color32::TRANSPARENT,
                st,
            ));
        }
        Icon::Save => {
            fill_rect(2.0, 2.0, 14.0, 14.0, Color32::TRANSPARENT);
            rect(2.0, 2.0, 14.0, 14.0);
            fill_rect(4.5, 2.0, 11.5, 7.0, Color32::TRANSPARENT);
            rect(4.5, 2.0, 11.5, 7.0);
            fill_rect(5.0, 9.5, 11.0, 14.0, c);
        }
        Icon::Copy => {
            fill_rect(2.0, 1.5, 10.0, 11.0, Color32::TRANSPARENT);
            rect(2.0, 1.5, 10.0, 11.0);
            fill_rect(6.0, 5.0, 14.0, 14.5, Color32::TRANSPARENT);
            rect(6.0, 5.0, 14.0, 14.5);
            for y in [8.0, 10.0, 12.0] {
                line(&[(8.0, y), (12.0, y)]);
            }
        }
        Icon::Print => {
            fill_rect(4.0, 1.5, 12.0, 6.0, Color32::TRANSPARENT);
            rect(4.0, 1.5, 12.0, 6.0);
            fill_rect(1.5, 6.0, 14.5, 11.5, Color32::TRANSPARENT);
            rect(1.5, 6.0, 14.5, 11.5);
            fill_rect(4.0, 9.5, 12.0, 14.5, Color32::TRANSPARENT);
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
            fill_rect(3.0, 1.0, 13.0, 15.0, Color32::TRANSPARENT);
            rect(3.0, 1.0, 13.0, 15.0);
            fill_rect(5.0, 3.0, 11.0, 9.0, c);
            fill_rect(5.0, 11.0, 11.0, 13.0, pal().accent);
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
            fill_rect(3.0, 1.5, 11.0, 13.0, Color32::TRANSPARENT);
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
                pal().warning,
                Stroke::NONE,
            ));
            p.text(
                at(8.0, 9.5),
                egui::Align2::CENTER_CENTER,
                "!",
                egui::FontId::proportional(10.0 * k),
                Color32::BLACK,
            );
        }
        Icon::Gear => {
            p.circle_stroke(at(8.0, 8.0), 2.3 * k, st);
            p.circle_stroke(at(8.0, 8.0), 5.0 * k, st);
            for i in 0..8 {
                let a = (i as f32 * 45.0f32).to_radians();
                p.line_segment(
                    [
                        at(8.0 + 5.0 * a.cos(), 8.0 + 5.0 * a.sin()),
                        at(8.0 + 7.0 * a.cos(), 8.0 + 7.0 * a.sin()),
                    ],
                    Stroke::new(2.0 * k, c),
                );
            }
        }
        Icon::Sliders => {
            for (y, x) in [(3.5, 10.5), (8.0, 5.0), (12.5, 9.0)] {
                line(&[(1.5, y), (14.5, y)]);
                p.circle_filled(at(x, y), 2.0 * k, c);
            }
        }
        Icon::Eye => {
            arc(8.0, 13.5, 8.0, 218.0, 322.0);
            arc(8.0, 2.5, 8.0, 38.0, 142.0);
            p.circle_filled(at(8.0, 8.0), 2.4 * k, c);
        }
        Icon::ScanGo => {
            line(&[(8.0, 1.5), (8.0, 10.0)]);
            line(&[(4.5, 6.5), (8.0, 10.0), (11.5, 6.5)]);
            line(&[(2.0, 11.0), (2.0, 14.0), (14.0, 14.0), (14.0, 11.0)]);
        }
    }
}

/// Flat toolbar button: icon only, rounded highlight on hover, accent tint when `selected`.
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
    let pl = pal();
    if selected {
        p.rect_filled(r, RADIUS, pl.accent.gamma_multiply(0.25));
    } else if enabled && resp.hovered() {
        p.rect_filled(r, RADIUS, pl.surface2);
    }
    let col = if !enabled {
        pl.disabled
    } else if selected {
        pl.accent
    } else {
        pl.text
    };
    icon(&p, r.shrink(size * 0.22), which, col);
    if tip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tip)
    }
}

/// Small square icon button (palettes and the scan window's control column).
pub fn icon_button(
    ui: &mut Ui,
    which: Icon,
    size: f32,
    enabled: bool,
    _dark: bool,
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
    let pl = pal();
    let fill = if !enabled {
        pl.surface
    } else if resp.is_pointer_button_down_on() {
        lerp(pl.surface2, pl.accent, 0.35)
    } else if resp.hovered() {
        pl.surface2
    } else {
        pl.surface
    };
    p.rect_filled(r, RADIUS, fill);
    p.rect_stroke(
        r,
        RADIUS,
        Stroke::new(
            1.0,
            if enabled && resp.hovered() {
                lerp(pl.border, pl.accent, 0.6)
            } else {
                pl.border
            },
        ),
        StrokeKind::Inside,
    );
    icon(
        &p,
        r.shrink(size * 0.24),
        which,
        if enabled { pl.text } else { pl.disabled },
    );
    if tip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tip)
    }
}

/// Drop-down field (the Settings, Film Type and colour model menus of the scan window).
/// Returns the response; the caller opens a popup menu on click.
pub fn skin_combo(ui: &mut Ui, text: &str, width: f32, enabled: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(
        Vec2::new(width, 26.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter_at(r.expand(1.0));
    let pl = pal();
    p.rect_filled(
        r,
        RADIUS,
        if enabled && resp.hovered() {
            pl.surface2
        } else {
            pl.surface
        },
    );
    p.rect_stroke(
        r,
        RADIUS,
        Stroke::new(
            1.0,
            if enabled && resp.hovered() {
                lerp(pl.border, pl.accent, 0.6)
            } else {
                pl.border
            },
        ),
        StrokeKind::Inside,
    );
    p.text(
        Pos2::new(r.left() + 10.0, r.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(12.5),
        if enabled { pl.text } else { pl.disabled },
    );
    chevron(
        &p,
        Pos2::new(r.right() - 13.0, r.center().y),
        8.0,
        Dir::Down,
        if enabled { pl.text_dim } else { pl.disabled },
    );
    resp
}

/// Round icon button with a caption (Prefs / Help / Tools). The icon is chosen from the
/// caption; `menu_arrow` marks a button that opens a menu.
pub fn gem_button(
    ui: &mut Ui,
    label: &str,
    _color: Color32,
    enabled: bool,
    menu_arrow: bool,
) -> Response {
    let (r, resp) = ui.allocate_exact_size(
        Vec2::new(40.0, 46.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter_at(r.expand(2.0));
    let pl = pal();
    let c = Pos2::new(r.center().x, r.top() + 15.0);
    let hov = enabled && resp.hovered();
    p.circle_filled(
        c,
        14.0,
        if resp.is_pointer_button_down_on() {
            lerp(pl.surface2, pl.accent, 0.35)
        } else if hov {
            pl.surface2
        } else {
            pl.surface
        },
    );
    p.circle_stroke(
        c,
        14.0,
        Stroke::new(1.0, if hov { pl.accent } else { pl.border }),
    );
    let which = match label {
        "Prefs" => Icon::Gear,
        "Tools" => Icon::Sliders,
        _ => Icon::Help,
    };
    icon(
        &p,
        Rect::from_center_size(c, Vec2::splat(15.0)),
        which,
        if enabled { pl.text } else { pl.disabled },
    );
    if menu_arrow {
        chevron(&p, c + Vec2::new(10.0, 10.0), 5.0, Dir::Down, pl.text_dim);
    }
    p.text(
        Pos2::new(r.center().x, r.bottom() - 6.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(11.0),
        pl.text_dim,
    );
    resp
}

/// Big round Preview / Scan button: Scan is the primary (accent) action.
pub fn round_button(ui: &mut Ui, label: &str, enabled: bool, active: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(
        Vec2::new(58.0, 64.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter_at(r.expand(4.0));
    let pl = pal();
    let primary = label == "Scan";
    let c = Pos2::new(r.center().x, r.top() + 24.0);
    let rad = 22.0;
    let down = resp.is_pointer_button_down_on();
    let hov = enabled && resp.hovered();
    if active {
        p.circle_stroke(
            c,
            rad + 3.5,
            Stroke::new(2.0, pl.accent.gamma_multiply(0.6)),
        );
    }
    let (fill, fg) = match (enabled, primary) {
        (false, _) => (pl.surface, pl.disabled),
        (true, true) => (
            if down {
                lerp(pl.accent, Color32::BLACK, 0.2)
            } else if hov {
                lerp(pl.accent, Color32::WHITE, 0.12)
            } else {
                pl.accent
            },
            pl.on_accent,
        ),
        (true, false) => (
            if down {
                lerp(pl.surface2, pl.accent, 0.3)
            } else if hov {
                pl.surface2
            } else {
                pl.surface
            },
            pl.accent,
        ),
    };
    p.circle_filled(c, rad, fill);
    if !primary || !enabled {
        p.circle_stroke(
            c,
            rad,
            Stroke::new(1.5, if enabled { pl.accent } else { pl.border }),
        );
    }
    icon(
        &p,
        Rect::from_center_size(c, Vec2::splat(20.0)),
        if primary { Icon::ScanGo } else { Icon::Eye },
        fg,
    );
    p.text(
        Pos2::new(r.center().x, r.bottom() - 6.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(12.0),
        if enabled { pl.text } else { pl.disabled },
    );
    resp
}

/// Thin horizontal separator.
pub fn etched(ui: &mut Ui) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 7.0), Sense::hover());
    let y = r.center().y.round() + 0.5;
    ui.painter().line_segment(
        [Pos2::new(r.left(), y), Pos2::new(r.right(), y)],
        Stroke::new(1.0, pal().border),
    );
}

/// Secondary (label) text.
pub fn label(ui: &mut Ui, text: &str) -> Response {
    ui.label(egui::RichText::new(text).color(pal().text_dim))
}

/// What the user did in a window's title bar.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TitleAction {
    None,
    Close,
    /// Maximize button or double-click on the title: toggle maximized / restored.
    ToggleMaximize,
}

/// Window header drawn at the top of a window created with `title_bar(false)`: title on
/// the left, close button on the right, hairline below. Dragging it moves the window.
/// Returns true when the close button was clicked.
pub fn title_bar(ui: &mut Ui, title: &str, closable: bool) -> bool {
    title_bar_ex(ui, title, closable, None) == TitleAction::Close
}

/// Title bar with an optional maximize / restore button (`maximized` = Some(state)).
pub fn title_bar_ex(
    ui: &mut Ui,
    title: &str,
    closable: bool,
    maximized: Option<bool>,
) -> TitleAction {
    let w = ui.available_width();
    // click-only: a drag on the title still moves the window, a double-click maximizes
    let (r, resp) = ui.allocate_exact_size(
        Vec2::new(w, 26.0),
        if maximized.is_some() {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let pl = pal();
    let p = ui.painter();
    p.text(
        r.left_center() + Vec2::new(2.0, -1.0),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(13.5),
        pl.text,
    );
    let y = r.bottom() + 1.5;
    let ext = ui.spacing().window_margin.left as f32;
    p.line_segment(
        [Pos2::new(r.left() - ext, y), Pos2::new(r.right() + ext, y)],
        Stroke::new(1.0, pl.border),
    );
    ui.add_space(4.0);
    let mut action = if resp.double_clicked() {
        TitleAction::ToggleMaximize
    } else {
        TitleAction::None
    };
    let mut right = r.right();
    if closable {
        let b = Rect::from_center_size(
            Pos2::new(right - 11.0, r.center().y - 1.0),
            Vec2::new(24.0, 22.0),
        );
        let resp = ui.interact(b, ui.id().with(("close", title)), Sense::click());
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(b, RADIUS, pl.danger);
        }
        let c = b.center();
        let col = if resp.hovered() {
            Color32::WHITE
        } else {
            pl.text_dim
        };
        p.line_segment(
            [c + Vec2::new(-4.0, -4.0), c + Vec2::new(4.0, 4.0)],
            Stroke::new(1.5, col),
        );
        p.line_segment(
            [c + Vec2::new(-4.0, 4.0), c + Vec2::new(4.0, -4.0)],
            Stroke::new(1.5, col),
        );
        if resp.clicked() {
            action = TitleAction::Close;
        }
        right = b.left() - 2.0;
    }
    if let Some(max) = maximized {
        let b = Rect::from_center_size(
            Pos2::new(right - 12.0, r.center().y - 1.0),
            Vec2::new(24.0, 22.0),
        );
        let resp = ui.interact(b, ui.id().with(("maximize", title)), Sense::click());
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(b, RADIUS, pl.surface2);
        }
        let c = b.center();
        let st = Stroke::new(1.3, if resp.hovered() { pl.text } else { pl.text_dim });
        if max {
            // restore: two overlapping squares
            p.rect_stroke(
                Rect::from_center_size(c + Vec2::new(-1.5, 1.5), Vec2::splat(7.0)),
                1.0,
                st,
                StrokeKind::Middle,
            );
            p.line_segment([c + Vec2::new(-1.0, -4.5), c + Vec2::new(4.5, -4.5)], st);
            p.line_segment([c + Vec2::new(4.5, -4.5), c + Vec2::new(4.5, 1.0)], st);
        } else {
            p.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(9.0)),
                1.5,
                st,
                StrokeKind::Middle,
            );
        }
        let resp = resp.on_hover_text(if max { "Restore" } else { "Maximize" });
        if resp.clicked() {
            action = TitleAction::ToggleMaximize;
        }
    }
    action
}
