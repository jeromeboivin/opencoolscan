//! "Tool Palette 1": the tool chest of Nikon Scan with its eleven palettes (Layout Tools,
//! Information, Crop, Curves, Color Balance, Unsharp Mask, LCH Editor, Digital ICE4
//! Advanced, Analog Gain, Scan Image Enhancer, Scanner Extras), each mapped onto the
//! OpenCoolScan pipeline, plus OpenCoolScan's own "Shadows/Highlights" and
//! "HDR / Dodge & Burn".

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, Vec2};

use ocs_core::process::{scratch::Polarity, DustMode};
use ocs_core::scanner::AutoExposure;

use crate::app::{App, Cursor};
use crate::curves::{self, CurveCmd};
use crate::settings::{Aspect, CropMode, Unit};
use crate::theme::{self, Dir, Icon};

pub struct PaletteDef {
    pub key: &'static str,
    pub title: &'static str,
    /// Has a settings menu button at the right of its title bar.
    pub menu: bool,
}

pub const PALETTES: [PaletteDef; 13] = [
    PaletteDef {
        key: "layout",
        title: "Layout Tools",
        menu: false,
    },
    PaletteDef {
        key: "info",
        title: "Information",
        menu: false,
    },
    PaletteDef {
        key: "crop",
        title: "Crop",
        menu: true,
    },
    PaletteDef {
        key: "curves",
        title: "Curves",
        menu: true,
    },
    PaletteDef {
        key: "colorbal",
        title: "Color Balance",
        menu: true,
    },
    PaletteDef {
        key: "usm",
        title: "Unsharp Mask",
        menu: true,
    },
    PaletteDef {
        key: "lch",
        title: "LCH Editor",
        menu: true,
    },
    PaletteDef {
        key: "ice",
        title: "Digital ICE4 Advanced",
        menu: true,
    },
    PaletteDef {
        key: "analog",
        title: "Analog Gain",
        menu: false,
    },
    PaletteDef {
        key: "sie",
        title: "Scan Image Enhancer",
        menu: false,
    },
    PaletteDef {
        key: "extras",
        title: "Scanner Extras",
        menu: false,
    },
    PaletteDef {
        key: "shadhigh",
        title: "Shadows/Highlights",
        menu: true,
    },
    PaletteDef {
        key: "local",
        title: "HDR / Dodge & Burn",
        menu: true,
    },
];

/// Row of a palette title bar; returns (toggle expand, toggle enable, menu response).
fn header(
    ui: &mut Ui,
    def: &PaletteDef,
    expanded: bool,
    enabled: Option<bool>,
) -> (bool, bool, Option<egui::Response>) {
    let pl = theme::pal();
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click());
    let p = ui.painter_at(r);
    if resp.hovered() {
        p.rect_filled(r, theme::RADIUS, pl.surface2);
    }
    theme::chevron(
        &p,
        Pos2::new(r.left() + 12.0, r.center().y),
        8.0,
        if expanded { Dir::Down } else { Dir::Right },
        pl.text_dim,
    );
    p.text(
        Pos2::new(r.left() + 26.0, r.center().y),
        Align2::LEFT_CENTER,
        def.title,
        FontId::proportional(13.0),
        pl.text,
    );
    let mut right = r.right() - 6.0;
    let mut menu = None;
    if def.menu {
        let mb =
            Rect::from_center_size(Pos2::new(right - 11.0, r.center().y), Vec2::new(24.0, 22.0));
        let mr = ui.interact(mb, ui.id().with((def.key, "menu")), Sense::click());
        if mr.hovered() {
            p.rect_filled(mb, theme::RADIUS, pl.surface);
        }
        for i in -1..=1 {
            p.circle_filled(
                mb.center() + Vec2::new(i as f32 * 4.5, 0.0),
                1.6,
                pl.text_dim,
            );
        }
        right = mb.left() - 4.0;
        menu = Some(mr.on_hover_text("Settings"));
    }
    let mut toggled = false;
    if let Some(on) = enabled {
        // on/off switch
        let sw =
            Rect::from_center_size(Pos2::new(right - 14.0, r.center().y), Vec2::new(28.0, 16.0));
        let cr = ui.interact(sw, ui.id().with((def.key, "toggle")), Sense::click());
        p.rect_filled(sw, 8.0, if on { pl.accent } else { pl.surface2 });
        p.rect_stroke(
            sw,
            8.0,
            Stroke::new(1.0, if on { pl.accent } else { pl.border }),
            egui::StrokeKind::Inside,
        );
        let knob = if on {
            sw.right() - 8.0
        } else {
            sw.left() + 8.0
        };
        p.circle_filled(
            Pos2::new(knob, sw.center().y),
            5.5,
            if on { pl.on_accent } else { pl.text_dim },
        );
        toggled = cr.clicked();
        let _ = cr.on_hover_text(if on {
            "On: click to turn off"
        } else {
            "Off: click to turn on"
        });
    }
    let clicked_title = resp.clicked() && !toggled && menu.as_ref().is_none_or(|m| !m.clicked());
    (clicked_title, toggled, menu)
}

#[allow(clippy::too_many_arguments)]
/// Nikon slider row: "Label: ◂ ──◆── ▸ [value] unit". Returns true when changed.
fn nslider(
    ui: &mut Ui,
    label: &str,
    v: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
    decimals: usize,
    unit: &str,
    enabled: bool,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.allocate_ui(Vec2::new(76.0, 18.0), |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(label).color(if enabled {
                    theme::pal().text_dim
                } else {
                    theme::pal().disabled
                }));
            });
        });
        let (lo, hi) = (*range.start(), *range.end());
        let arrow = |ui: &mut Ui, d: Dir| -> bool {
            let (r, resp) = ui.allocate_exact_size(
                Vec2::new(10.0, 16.0),
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            theme::chevron(
                ui.painter(),
                r.center(),
                8.0,
                d,
                if enabled {
                    theme::pal().text_dim
                } else {
                    theme::pal().disabled
                },
            );
            resp.clicked()
        };
        if arrow(ui, Dir::Left) {
            *v = (*v - step).max(lo);
            changed = true;
        }
        ui.spacing_mut().slider_width = 100.0;
        if ui
            .add_enabled(
                enabled,
                egui::Slider::new(v, range.clone())
                    .show_value(false)
                    .step_by(step as f64),
            )
            .changed()
        {
            changed = true;
        }
        if arrow(ui, Dir::Right) {
            *v = (*v + step).min(hi);
            changed = true;
        }
        ui.add_space(4.0);
        if ui
            .add_enabled(
                enabled,
                egui::DragValue::new(v)
                    .range(range)
                    .speed(step)
                    .max_decimals(decimals)
                    .min_decimals(decimals),
            )
            .changed()
        {
            changed = true;
        }
        if !unit.is_empty() {
            ui.label(egui::RichText::new(unit).color(theme::pal().text_dim));
        }
    });
    changed
}

impl App {
    #[allow(clippy::needless_range_loop)] // the index addresses PALETTES and st.expanded
    pub fn tool_palette(&mut self, ctx: &egui::Context, area: Rect) {
        let mut open = self.palette_open;
        // fixed width: only the height can be changed (the content never widens it)
        const W: f32 = 322.0;
        let target = match self.target {
            crate::app::Target::Scan => "Scan window".to_string(),
            crate::app::Target::Doc(id) => self
                .docs
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.title.clone())
                .unwrap_or_default(),
        };
        egui::Window::new("Tool Palette 1")
            .id(egui::Id::new("tool_palette"))
            .title_bar(false)
            .default_pos(Pos2::new(area.right() - W - 22.0, area.top() + 4.0))
            .default_size(Vec2::new(W, area.height() - 12.0))
            .min_width(W)
            .max_width(W)
            .constrain_to(area)
            .resizable([false, true])
            .collapsible(false)
            .show(ctx, |ui| {
                ui.set_width(W);
                if theme::title_bar(ui, "Tool Palette 1", true) {
                    open = false;
                }
                // which window the palettes act on (Nikon Scan: the active window)
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Editing:")
                            .small()
                            .color(theme::pal().text_dim),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&target)
                                .small()
                                .color(theme::pal().accent),
                        )
                        .truncate(),
                    );
                });
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for i in 0..PALETTES.len() {
                            let def = &PALETTES[i];
                            let en = self.enable_flag(i);
                            let (toggle_open, toggle_en, menu) =
                                header(ui, def, self.st.expanded[i], en);
                            if toggle_open {
                                self.st.expanded[i] = !self.st.expanded[i];
                            }
                            if toggle_en {
                                self.flip_enable(i);
                                self.proc_dirty = true;
                            }
                            if let Some(m) = menu {
                                let id = ui.make_persistent_id((def.key, "settings_menu"));
                                if m.clicked() {
                                    ui.memory_mut(|mem| mem.toggle_popup(id));
                                }
                                egui::popup::popup_below_widget(
                                    ui,
                                    id,
                                    &m,
                                    egui::PopupCloseBehavior::CloseOnClick,
                                    |ui| {
                                        ui.set_min_width(150.0);
                                        if ui.button("Reset").clicked() {
                                            self.reset_palette(i);
                                        }
                                    },
                                );
                            }
                            if self.st.expanded[i] {
                                egui::Frame::new()
                                    .inner_margin(egui::Margin {
                                        left: 10,
                                        right: 8,
                                        top: 4,
                                        bottom: 10,
                                    })
                                    .show(ui, |ui| {
                                        ui.spacing_mut().item_spacing.y = 4.0;
                                        let before = self.st.proc.clone();
                                        let en_before = self.st.enables;
                                        match def.key {
                                            "layout" => self.p_layout(ui),
                                            "info" => self.p_info(ui),
                                            "crop" => self.p_crop(ui),
                                            "curves" => self.p_curves(ui),
                                            "colorbal" => self.p_color_balance(ui),
                                            "usm" => self.p_usm(ui),
                                            "lch" => self.p_lch(ui),
                                            "ice" => self.p_ice(ui),
                                            "analog" => self.p_analog(ui),
                                            "sie" => self.p_sie(ui),
                                            "shadhigh" => self.p_shadows_highlights(ui),
                                            "local" => self.p_local(ui),
                                            _ => self.p_extras(ui),
                                        }
                                        if self.st.proc != before || self.st.enables != en_before {
                                            self.proc_dirty = true;
                                        }
                                    });
                                theme::etched(ui);
                            }
                        }
                    });
            });
        self.palette_open = open;
    }

    fn enable_flag(&self, i: usize) -> Option<bool> {
        let e = self.st.enables;
        match PALETTES[i].key {
            "curves" => Some(e.curves),
            "colorbal" => Some(e.color_balance),
            "usm" => Some(e.usm),
            "lch" => Some(e.lch),
            "shadhigh" => Some(e.shadows_highlights),
            "local" => Some(e.local),
            _ => None,
        }
    }

    fn flip_enable(&mut self, i: usize) {
        let e = &mut self.st.enables;
        match PALETTES[i].key {
            "curves" => e.curves = !e.curves,
            "colorbal" => e.color_balance = !e.color_balance,
            "usm" => e.usm = !e.usm,
            "lch" => e.lch = !e.lch,
            "shadhigh" => e.shadows_highlights = !e.shadows_highlights,
            "local" => e.local = !e.local,
            _ => {}
        }
    }

    fn reset_palette(&mut self, i: usize) {
        let d = ocs_core::process::ProcessSettings::default();
        let p = &mut self.st.proc;
        match PALETTES[i].key {
            "crop" => {
                self.st.crop = Default::default();
                self.crops.remove(&self.frame);
            }
            "curves" => {
                p.curve = Default::default();
                p.channel_curves = Default::default();
            }
            "colorbal" => {
                p.brightness = 0.0;
                p.contrast = 0.0;
                p.color_balance = [0.0; 3];
            }
            "usm" => {
                p.sharpen = d.sharpen;
                p.sharpen_radius = d.sharpen_radius;
                p.sharpen_threshold = d.sharpen_threshold;
            }
            "lch" => p.lch = Default::default(),
            "shadhigh" => p.shadows_highlights = Default::default(),
            "local" => {
                p.hdr_fusion = d.hdr_fusion;
                p.local.clear();
                self.st.brush = Default::default();
            }
            "ice" => {
                p.dust = DustMode::Normal;
                p.restore_colors = 0.0;
                p.grain = 0.0;
                p.unscratch = 0.0;
                p.despot = false;
                self.st.enables.ice = false;
                self.st.enables.post_processing = false;
            }
            _ => {}
        }
        self.proc_dirty = true;
    }

    // ------------------------------------------------------------------ palettes

    fn p_layout(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            for (ic, c, tip) in [
                (Icon::Hand, Cursor::Hand, "Hand cursor"),
                (Icon::Marquee, Cursor::Select, "Selection cursor"),
                (Icon::Zoom, Cursor::Zoom, "Zoom cursor"),
                (Icon::FocusPoint, Cursor::Focus, "Focus tool"),
            ] {
                let r = theme::icon_button(ui, ic, 24.0, true, false, tip);
                if self.cursor == c {
                    ui.painter().rect_filled(
                        r.rect,
                        theme::RADIUS,
                        theme::pal().accent.gamma_multiply(0.25),
                    );
                    ui.painter().rect_stroke(
                        r.rect,
                        theme::RADIUS,
                        Stroke::new(1.5, theme::pal().accent),
                        egui::StrokeKind::Inside,
                    );
                }
                if r.clicked() {
                    self.cursor = c;
                }
            }
            ui.add_space(14.0);
            if theme::icon_button(ui, Icon::RotateCcw, 24.0, true, false, "Rotate CCW").clicked() {
                self.rotate(false);
            }
            if theme::icon_button(ui, Icon::RotateCw, 24.0, true, false, "Rotate CW").clicked() {
                self.rotate(true);
            }
        });
        ui.horizontal(|ui| {
            ui.checkbox(
                &mut self.show_grid,
                egui::RichText::new("Show grid").color(theme::pal().text_dim),
            );
            ui.add_space(ui.available_width() - 56.0);
            if theme::icon_button(ui, Icon::FlipH, 24.0, true, false, "Flip Horizontal").clicked() {
                self.flip(true);
            }
            if theme::icon_button(ui, Icon::FlipV, 24.0, true, false, "Flip Vertical").clicked() {
                self.flip(false);
            }
        });
    }

    fn p_info(&mut self, ui: &mut Ui) {
        let xy = self.cursor_xy;
        let rgb = self.cursor_rgb;
        let crop = self
            .crops
            .get(&self.frame)
            .copied()
            .unwrap_or(crate::app::Crop::FULL);
        let (pw, ph) = self.output_px(self.frame);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(80.0);
                theme::label(
                    ui,
                    &format!("X: {}", xy.map(|v| v.0.to_string()).unwrap_or_default()),
                );
                theme::label(
                    ui,
                    &format!("Y: {}", xy.map(|v| v.1.to_string()).unwrap_or_default()),
                );
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.set_width(70.0);
                for (i, l) in ["R:", "G:", "B:"].iter().enumerate() {
                    theme::label(
                        ui,
                        &format!("{l} {}", rgb.map(|c| c[i].to_string()).unwrap_or_default()),
                    );
                }
            });
            ui.separator();
            ui.vertical(|ui| {
                let full_w = pw as f32 / (crop.u1 - crop.u0).max(1e-3);
                let full_h = ph as f32 / (crop.v1 - crop.v0).max(1e-3);
                theme::label(ui, &format!("L: {}", (crop.u0 * full_w) as u32));
                theme::label(ui, &format!("T: {}", (crop.v0 * full_h) as u32));
                theme::label(ui, &format!("W: {pw}"));
                theme::label(ui, &format!("H: {ph}"));
            });
        });
    }

    fn p_crop(&mut self, ui: &mut Ui) {
        let (wmm, hmm) = self.area_mm(self.frame);
        let res = self.st.crop.resolution.max(1.0);
        let bytes_per_px =
            if self.film().is_bw() { 1.0 } else { 3.0 } * if self.st.bits16 { 2.0 } else { 1.0 };
        // keep the scale consistent with the chosen mode
        match self.st.crop.mode {
            CropMode::KeepCrop => {}
            CropMode::KeepOutputSize => {
                let to_in = |v: f32| match self.st.crop.unit {
                    Unit::Pixels => v / res,
                    Unit::Inches => v,
                    Unit::Cm => v / 2.54,
                };
                let sx = to_in(self.st.crop.out_w) / (wmm as f32 / 25.4);
                let sy = to_in(self.st.crop.out_h) / (hmm as f32 / 25.4);
                self.st.crop.scale = (sx.min(sy) * 100.0).clamp(1.0, 4000.0);
            }
            CropMode::KeepFileSize => {
                let px100 = (wmm as f32 / 25.4 * res) * (hmm as f32 / 25.4 * res);
                let target = self.st.crop.file_mb * 1024.0 * 1024.0 / bytes_per_px;
                self.st.crop.scale = ((target / px100.max(1.0)).sqrt() * 100.0).clamp(1.0, 4000.0);
            }
        }
        let scale = self.st.crop.scale / 100.0;
        let out_in = (wmm as f32 / 25.4 * scale, hmm as f32 / 25.4 * scale);
        let show = |v_in: f32, u: Unit| match u {
            Unit::Pixels => format!("{:.0}", v_in * res),
            Unit::Inches => format!("{v_in:.2}"),
            Unit::Cm => format!("{:.2}", v_in * 2.54),
        };
        let unit = self.st.crop.unit;
        let unit_combo = |ui: &mut Ui, id: &str, u: &mut Unit| {
            egui::ComboBox::from_id_salt(id)
                .width(70.0)
                .selected_text(u.label())
                .show_ui(ui, |ui| {
                    for x in Unit::ALL {
                        ui.selectable_value(u, x, x.label());
                    }
                });
        };
        // aspect ratio of the crop marquee
        let before = (
            self.st.crop.aspect,
            self.st.crop.aspect_custom,
            self.st.crop.portrait,
        );
        ui.horizontal(|ui| {
            theme::label(ui, "Aspect ratio:");
            egui::ComboBox::from_id_salt("crop_aspect")
                .width(84.0)
                .selected_text(self.st.crop.aspect.label())
                .show_ui(ui, |ui| {
                    for a in Aspect::ALL {
                        ui.selectable_value(&mut self.st.crop.aspect, a, a.label());
                    }
                });
            let fixed = !matches!(
                self.st.crop.aspect,
                Aspect::Free | Aspect::Original | Aspect::R1x1
            );
            let label = if self.st.crop.portrait {
                "Portrait"
            } else {
                "Landscape"
            };
            if ui
                .add_enabled(
                    fixed,
                    egui::Button::new(label).min_size(Vec2::new(78.0, 20.0)),
                )
                .on_hover_text("Turn the ratio between landscape and portrait")
                .clicked()
            {
                self.st.crop.portrait = !self.st.crop.portrait;
            }
        });
        if self.st.crop.aspect == Aspect::Custom {
            ui.horizontal(|ui| {
                ui.add_space(86.0);
                let c = &mut self.st.crop.aspect_custom;
                ui.add(
                    egui::DragValue::new(&mut c.0)
                        .range(0.1..=100.0)
                        .speed(0.05)
                        .max_decimals(2),
                );
                theme::label(ui, ":");
                ui.add(
                    egui::DragValue::new(&mut c.1)
                        .range(0.1..=100.0)
                        .speed(0.05)
                        .max_decimals(2),
                );
            });
        }
        if (
            self.st.crop.aspect,
            self.st.crop.aspect_custom,
            self.st.crop.portrait,
        ) != before
        {
            self.crop_aspect_dirty = true;
        }
        theme::etched(ui);
        ui.radio_value(
            &mut self.st.crop.mode,
            CropMode::KeepCrop,
            egui::RichText::new("Keep this Crop").color(theme::pal().text_dim),
        );
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            theme::label(ui, "W:");
            ui.add_sized(
                [56.0, 18.0],
                egui::Label::new(show(out_in.0, unit)).sense(Sense::hover()),
            );
            theme::label(ui, "H:");
            ui.add_sized([56.0, 18.0], egui::Label::new(show(out_in.1, unit)));
            unit_combo(ui, "crop_unit1", &mut self.st.crop.unit);
        });
        ui.radio_value(
            &mut self.st.crop.mode,
            CropMode::KeepOutputSize,
            egui::RichText::new("Keep this Output Size").color(theme::pal().text_dim),
        );
        let en = self.st.crop.mode == CropMode::KeepOutputSize;
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            theme::label(ui, "W:");
            ui.add_enabled(
                en,
                egui::DragValue::new(&mut self.st.crop.out_w)
                    .range(0.01..=100000.0)
                    .speed(0.05),
            );
            theme::label(ui, "H:");
            ui.add_enabled(
                en,
                egui::DragValue::new(&mut self.st.crop.out_h)
                    .range(0.01..=100000.0)
                    .speed(0.05),
            );
            ui.add_enabled_ui(en, |ui| {
                unit_combo(ui, "crop_unit2", &mut self.st.crop.unit)
            });
        });
        ui.radio_value(
            &mut self.st.crop.mode,
            CropMode::KeepFileSize,
            egui::RichText::new("Keep this File Size").color(theme::pal().text_dim),
        );
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            ui.add_enabled(
                self.st.crop.mode == CropMode::KeepFileSize,
                egui::DragValue::new(&mut self.st.crop.file_mb)
                    .range(0.1..=4000.0)
                    .speed(0.1)
                    .suffix(" MB"),
            );
        });
        theme::etched(ui);
        let keep_crop = self.st.crop.mode == CropMode::KeepCrop;
        nslider(
            ui,
            "Scale:",
            &mut self.st.crop.scale,
            1.0..=400.0,
            1.0,
            0,
            "%",
            keep_crop,
        );
        ui.horizontal(|ui| {
            ui.allocate_ui(Vec2::new(76.0, 18.0), |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::label(ui, "Resolution:")
                });
            });
            ui.add(
                egui::DragValue::new(&mut self.st.crop.resolution)
                    .range(50.0..=12000.0)
                    .speed(5.0),
            );
            theme::label(ui, "pixels/inch");
        });
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            let dpi = self.scan_dpi();
            let (pw, ph) = self.output_px(self.frame);
            ui.small(
                egui::RichText::new(format!(
                    "Scanner: {dpi} dpi, {pw} x {ph} pixels, {}",
                    crate::scan_window::human_size(self.output_bytes(self.frame))
                ))
                .color(theme::pal().text_dim),
            );
        });
    }

    fn p_curves(&mut self, ui: &mut Ui) {
        let en = self.st.enables.curves;
        ui.vertical_centered(|ui| {
            let names = ["RGB", "Red", "Green", "Blue"];
            ui.add_enabled_ui(en, |ui| {
                egui::ComboBox::from_id_salt("curves_channel")
                    .width(110.0)
                    .selected_text(names[self.curves_channel])
                    .show_ui(ui, |ui| {
                        for (i, n) in names.iter().enumerate() {
                            ui.selectable_value(&mut self.curves_channel, i, *n);
                        }
                    });
            });
        });
        let ch = self.curves_channel;
        let hist = self.histogram[if ch == 0 { 3 } else { ch - 1 }].clone();
        let color = [
            theme::pal().text,
            Color32::from_rgb(0xF0, 0x55, 0x55),
            Color32::from_rgb(0x4C, 0xC8, 0x6A),
            Color32::from_rgb(0x4C, 0x8D, 0xFF),
        ][ch];
        let ramp_end = [
            Color32::WHITE,
            Color32::from_rgb(255, 0, 0),
            Color32::from_rgb(0, 255, 0),
            Color32::from_rgb(0, 0, 255),
        ][ch];
        let o = curves::Options {
            histogram: Some(&hist),
            color,
            levels: true,
            pickers: true,
            enabled: en,
            ramp: (Color32::BLACK, ramp_end),
            hue_ramp: false,
            active_pick: self.pick,
        };
        let curve = if ch == 0 {
            &mut self.st.proc.curve
        } else {
            &mut self.st.proc.channel_curves[ch - 1]
        };
        let (_, cmd) = curves::editor(ui, curve, &mut self.curves_state, &o);
        if let Some(c) = cmd {
            self.curve_command(c, None);
        }
        if self.pick.is_some() {
            ui.small(
                egui::RichText::new("Click on the preview image to sample the point.")
                    .color(theme::pal().text_dim),
            );
        }
    }

    fn p_color_balance(&mut self, ui: &mut Ui) {
        let en = self.st.enables.color_balance;
        let gray = self.film().is_bw();
        let p = &mut self.st.proc;
        let mut b = (p.brightness / 0.5 * 100.0).round();
        if nslider(ui, "Brightness:", &mut b, -100.0..=100.0, 1.0, 0, "", en) {
            p.brightness = b / 100.0 * 0.5;
        }
        let mut c = (p.contrast * 100.0).round();
        if nslider(ui, "Contrast:", &mut c, -100.0..=100.0, 1.0, 0, "", en) {
            p.contrast = c / 100.0;
        }
        for (i, l) in ["Red:", "Green:", "Blue:"].iter().enumerate() {
            let mut v = (p.color_balance[i] * 100.0).round();
            if nslider(ui, l, &mut v, -100.0..=100.0, 1.0, 0, "", en && !gray) {
                p.color_balance[i] = v / 100.0;
            }
        }
    }

    fn p_usm(&mut self, ui: &mut Ui) {
        let en = self.st.enables.usm;
        let p = &mut self.st.proc;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                theme::icon_button(ui, Icon::Up, 24.0, false, false, "Move up");
                ui.add_space(38.0);
                theme::icon_button(ui, Icon::Down, 24.0, false, false, "Move down");
            });
            egui::Frame::new()
                .fill(theme::pal().canvas)
                .corner_radius(theme::RADIUS)
                .stroke(Stroke::new(1.0, theme::pal().border))
                .inner_margin(egui::Margin::same(4))
                .show(ui, |ui| {
                    ui.set_width(190.0);
                    ui.set_height(80.0);
                    let row = format!(
                        "All   {:>3}%   {:>3}%   {:>3}",
                        (p.sharpen / 2.0 * 100.0).round(),
                        ((p.sharpen_radius - 0.3) / 4.7 * 100.0).round(),
                        (p.sharpen_threshold * 255.0).round()
                    );
                    let _ =
                        ui.selectable_label(en, egui::RichText::new(row).monospace().size(11.0));
                });
            ui.vertical(|ui| {
                theme::icon_button(ui, Icon::NewItem, 24.0, false, false, "New");
                theme::icon_button(ui, Icon::Trash, 24.0, false, false, "Delete");
            });
        });
        let mut i = (p.sharpen / 2.0 * 100.0).round();
        if nslider(ui, "Intensity", &mut i, 0.0..=100.0, 1.0, 0, "%", en) {
            p.sharpen = i / 100.0 * 2.0;
        }
        let mut h = ((p.sharpen_radius - 0.3) / 4.7 * 100.0).round();
        if nslider(ui, "Halo Width", &mut h, 0.0..=100.0, 1.0, 0, "%", en) {
            p.sharpen_radius = 0.3 + h / 100.0 * 4.7;
        }
        let mut t = (p.sharpen_threshold * 255.0).round();
        if nslider(ui, "Threshold", &mut t, 0.0..=255.0, 1.0, 0, "levels", en) {
            p.sharpen_threshold = t / 255.0;
        }
    }

    fn p_lch(&mut self, ui: &mut Ui) {
        let en = self.st.enables.lch;
        ui.vertical_centered(|ui| {
            let names = ["Lightness", "Chroma", "Hue"];
            ui.add_enabled_ui(en, |ui| {
                egui::ComboBox::from_id_salt("lch_channel")
                    .width(110.0)
                    .selected_text(names[self.lch_channel])
                    .show_ui(ui, |ui| {
                        for (i, n) in names.iter().enumerate() {
                            ui.selectable_value(&mut self.lch_channel, i, *n);
                        }
                    });
            });
        });
        let ch = self.lch_channel;
        let hist = self.histogram[3].clone();
        let o = curves::Options {
            histogram: if ch == 0 { Some(&hist) } else { None },
            color: theme::pal().text,
            levels: ch == 0,
            pickers: false,
            enabled: en,
            ramp: if ch == 1 {
                (
                    Color32::from_gray(0x80),
                    Color32::from_rgb(0xFF, 0x20, 0x20),
                )
            } else {
                (Color32::BLACK, Color32::WHITE)
            },
            hue_ramp: ch == 2,
            active_pick: None,
        };
        let lch = &mut self.st.proc.lch;
        let curve = match ch {
            0 => &mut lch.lightness,
            1 => &mut lch.chroma,
            _ => &mut lch.hue,
        };
        let (_, cmd) = curves::editor(ui, curve, &mut self.lch_state, &o);
        if cmd == Some(CurveCmd::ResetAll) {
            *lch = Default::default();
        }
    }

    fn p_ice(&mut self, ui: &mut Ui) {
        let bw = self.film().is_bw();
        ui.horizontal(|ui| {
            ui.checkbox(
                &mut self.st.enables.ice,
                egui::RichText::new("Enable Digital ICE").color(theme::pal().text_dim),
            );
            let mut mode = self.ice_mode();
            ui.add_enabled_ui(self.st.enables.ice, |ui| {
                egui::ComboBox::from_id_salt("ice_mode")
                    .width(110.0)
                    .selected_text(mode.label())
                    .show_ui(ui, |ui| {
                        for m in [DustMode::Normal, DustMode::Fine, DustMode::Strong] {
                            ui.selectable_value(&mut mode, m, m.label());
                        }
                    });
            });
            self.st.proc.dust = mode;
        });
        if bw && self.st.enables.ice {
            ui.checkbox(
                &mut self.st.proc.dust_on_bw,
                egui::RichText::new("Chromogenic B&W film (XP2, BW400CN)")
                    .color(theme::pal().text_dim),
            );
            if !self.st.proc.dust_on_bw {
                ui.small(
                    egui::RichText::new(
                        "Silver B&W film is opaque in infrared: Digital ICE is skipped.",
                    )
                    .color(theme::pal().warning),
                );
            }
        }
        theme::etched(ui);
        ui.checkbox(
            &mut self.st.enables.post_processing,
            egui::RichText::new("Enable Post Processing").color(theme::pal().text_dim),
        );
        let pp = self.st.enables.post_processing;
        let p = &mut self.st.proc;
        let mut roc = (p.restore_colors * 10.0).round();
        if nslider(ui, "Digital ROC:", &mut roc, 0.0..=10.0, 1.0, 0, "", pp) {
            p.restore_colors = roc / 10.0;
        }
        let mut gem = (p.grain * 4.0).round();
        if nslider(ui, "Digital GEM:", &mut gem, 0.0..=4.0, 1.0, 0, "", pp) {
            p.grain = gem / 4.0;
        }
        theme::etched(ui);
        // OpenCoolScan addition, always visible: works on silver B&W film, where ICE cannot
        ui.label(
            egui::RichText::new("Scratch & Dust Removal (no infrared)").color(theme::pal().text),
        );
        let p = &mut self.st.proc;
        let mut on = p.unscratch > 0.0;
        if ui
            .checkbox(&mut on, egui::RichText::new("Remove scratches").color(theme::pal().text_dim))
            .on_hover_text("Removes long scratches running along the film, without infrared: also works on silver B&W film.")
            .changed()
        {
            p.unscratch = if on { 0.5 } else { 0.0 };
        }
        let mut us = (p.unscratch * 100.0).round();
        if nslider(ui, "Strength:", &mut us, 0.0..=100.0, 1.0, 0, "", on) {
            p.unscratch = (us / 100.0).max(if on { 0.01 } else { 0.0 });
        }
        ui.horizontal(|ui| {
            ui.allocate_ui(Vec2::new(76.0, 18.0), |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::label(ui, "Scratches:")
                });
            });
            ui.add_enabled_ui(on, |ui| {
                egui::ComboBox::from_id_salt("scratch_pol")
                    .width(110.0)
                    .selected_text(match p.scratch_polarity {
                        Polarity::Both => "Light + dark",
                        Polarity::Bright => "Light",
                        Polarity::Dark => "Dark",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut p.scratch_polarity,
                            Polarity::Both,
                            "Light + dark",
                        );
                        ui.selectable_value(&mut p.scratch_polarity, Polarity::Bright, "Light");
                        ui.selectable_value(&mut p.scratch_polarity, Polarity::Dark, "Dark");
                    });
            });
        });
        ui.checkbox(
            &mut p.despot,
            egui::RichText::new("Remove dust spots").color(theme::pal().text_dim),
        )
        .on_hover_text("Removes small dust specks without infrared.");
        if on || p.despot {
            ui.small(egui::RichText::new("The scan window's preview only approximates it: judge it in the image window at 1:1.").color(theme::pal().text_dim));
        }
        ui.vertical_centered(|ui| {
            if ui
                .add_enabled(
                    self.ready(),
                    egui::Button::new("Redraw").min_size(Vec2::new(70.0, 20.0)),
                )
                .on_hover_text("Preview again with these settings (ICE needs the infrared channel)")
                .clicked()
            {
                self.do_preview();
            }
        });
    }

    fn p_analog(&mut self, ui: &mut Ui) {
        let gray = self.film().is_bw();
        let mut changed = false;
        changed |= nslider(
            ui,
            "Master:",
            &mut self.st.analog_ev[0],
            -2.0..=2.0,
            0.05,
            2,
            "",
            true,
        );
        if gray {
            changed |= nslider(
                ui,
                "Gray:",
                &mut self.st.analog_ev[2],
                -2.0..=2.0,
                0.05,
                2,
                "",
                true,
            );
        } else {
            changed |= nslider(
                ui,
                "Red:",
                &mut self.st.analog_ev[1],
                -2.0..=2.0,
                0.05,
                2,
                "",
                true,
            );
            changed |= nslider(
                ui,
                "Green:",
                &mut self.st.analog_ev[2],
                -2.0..=2.0,
                0.05,
                2,
                "",
                true,
            );
            changed |= nslider(
                ui,
                "Blue:",
                &mut self.st.analog_ev[3],
                -2.0..=2.0,
                0.05,
                2,
                "",
                true,
            );
        }
        ui.horizontal(|ui| {
            ui.add_space(70.0);
            if ui
                .add_enabled(
                    self.ready(),
                    egui::Button::new("Redraw").min_size(Vec2::new(64.0, 20.0)),
                )
                .clicked()
            {
                self.analog_dirty = false;
                self.do_preview();
            }
            if ui.button("Reset").clicked() {
                self.st.analog_ev = [0.0; 4];
                changed = true;
            }
        });
        if gray {
            self.st.analog_ev[1] = self.st.analog_ev[2];
            self.st.analog_ev[3] = self.st.analog_ev[2];
        }
        if changed {
            self.analog_dirty = !self.previews.is_empty();
        }
    }

    fn p_sie(&mut self, ui: &mut Ui) {
        let name = self.device.as_ref().map(|d| d.title()).unwrap_or_default();
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(format!("Not supported by the {name}."))
                .color(theme::pal().disabled),
        );
        ui.add_space(8.0);
    }

    fn p_extras(&mut self, ui: &mut Ui) {
        let caps = self.caps().cloned();
        let model = self.device.as_ref().map(|d| d.model);
        if self.strip_adapter() {
            theme::label(ui, "Strip Film Offset");
            let mut off = self.st.offset_mm as f32;
            if nslider(ui, "Offset:", &mut off, -10.0..=10.0, 0.1, 1, "mm", true) {
                // moves every frame, like dragging frame 1 in the thumbnail drawer
                let now = self.st.offset_mm;
                self.nudge_frame(1, off as f64 - now);
            }
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                if ui.add_enabled(self.ready(), egui::Button::new("Detect Frames")).on_hover_text("Find the pictures actually on the strip and scan each one where it is (OpenCoolScan)").clicked() {
                    self.do_detect();
                }
                if ui.add_enabled(self.layout.is_some(), egui::Button::new("Use Holder Slots")).clicked() {
                    self.layout = None;
                    self.thumbs.clear();
                    self.previews.clear();
        self.covers.clear();
                    self.proc_dirty = true;
                }
            });
            theme::etched(ui);
        }
        theme::label(ui, "Manual Focus Adjustment");
        let fmax = caps.as_ref().map(|c| c.focus_max.max(1)).unwrap_or(500) as f32;
        let mut pos = self.focus_pos as f32;
        let manual = !self.st.prefs.single.before.autofocus;
        if nslider(ui, "Position:", &mut pos, 0.0..=fmax, 1.0, 0, "", manual) {
            self.focus_pos = pos as u32;
        }
        let mut af = !manual;
        if ui
            .checkbox(
                &mut af,
                egui::RichText::new("Auto focus before each scan").color(theme::pal().text_dim),
            )
            .changed()
        {
            self.st.prefs.single.before.autofocus = af;
            self.st.prefs.batch.before.autofocus = af;
            self.st.prefs.preview.before.autofocus = af;
        }
        theme::etched(ui);
        theme::label(ui, "Pixel Data Size");
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            let max = caps.as_ref().map(|c| c.max_bits).unwrap_or(14);
            ui.radio_value(&mut self.st.bits16, false, "8 bits");
            ui.radio_value(&mut self.st.bits16, true, format!("{max} bits"));
        });
        theme::etched(ui);
        if model.is_some_and(|m| m.hw_multisample()) {
            theme::label(ui, "Multi-Sample Scanning");
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                egui::ComboBox::from_id_salt("multisample")
                    .selected_text(format!("{}x", self.st.hw_samples))
                    .show_ui(ui, |ui| {
                        for (n, l) in [
                            (1, "Normal (1x)"),
                            (2, "Fine (2x)"),
                            (4, "Fine (4x)"),
                            (8, "Super Fine (8x)"),
                            (16, "Super Fine (16x)"),
                        ] {
                            ui.selectable_value(&mut self.st.hw_samples, n, l);
                        }
                    });
            });
        } else {
            theme::label(ui, "Multi-Pass Scanning (OpenCoolScan)");
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                egui::ComboBox::from_id_salt("multipass").selected_text(format!("{}x", self.st.passes.max(1))).show_ui(ui, |ui| {
                    for n in [1u32, 2, 4, 8] {
                        ui.selectable_value(&mut self.st.passes, n, if n == 1 { "Normal (1x)".to_string() } else { format!("{n} passes, averaged") });
                    }
                });
            })
            .response
            .on_hover_text("The LS-40 has no hardware multi-sampling: scan several times and average (less noise in dense areas).");
        }
        theme::etched(ui);
        theme::label(ui, "HDR Scanning (OpenCoolScan)");
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            let label = |ev: f32| {
                if ev <= 0.0 {
                    "Off (1 exposure)".to_string()
                } else {
                    format!("3 exposures, \u{b1}{ev} EV")
                }
            };
            let was = self.st.hdr_ev;
            egui::ComboBox::from_id_salt("hdr_ev")
                .width(190.0)
                .selected_text(label(self.st.hdr_ev))
                .show_ui(ui, |ui| {
                    for ev in [0.0f32, 1.0, 1.5, 2.0, 3.0] {
                        ui.selectable_value(&mut self.st.hdr_ev, ev, label(ev));
                    }
                });
            if self.st.hdr_ev != was {
                // off: the preview shows the metered exposure at once; another step
                // needs a new preview (the scan window says so)
                self.proc_dirty = true;
            }
        })
        .response
        .on_hover_text(
            "Scan each frame three times: metered, darker and brighter (focus and exposure locked), \
             then fuse them to keep detail in both the shadows and the highlights. \
             The three raw exposures are kept, for dodge & burn later. Previews and scans take three times as long; \
             \"Compare HDR off / on\" above the preview shows the difference.",
        );
        theme::etched(ui);
        theme::label(ui, "Exposure (OpenCoolScan)");
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            egui::ComboBox::from_id_salt("ae_method")
                .width(190.0)
                .selected_text(match self.st.ae {
                    AutoExposure::Smart | AutoExposure::Off => "Metered inside the picture",
                    AutoExposure::On => "Scanner auto exposure",
                    AutoExposure::WhiteBalance => "Scanner AE + white balance",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.st.ae,
                        AutoExposure::Smart,
                        "Metered inside the picture",
                    );
                    ui.selectable_value(&mut self.st.ae, AutoExposure::On, "Scanner auto exposure");
                    ui.selectable_value(
                        &mut self.st.ae,
                        AutoExposure::WhiteBalance,
                        "Scanner AE + white balance",
                    );
                });
        });
    }
}

impl App {
    /// OpenCoolScan's "Shadows/Highlights" palette: the two Amounts, and with "Show more
    /// options" their tonal width and radius, the colour and the midtone contrast.
    fn p_shadows_highlights(&mut self, ui: &mut Ui) {
        let on = self.st.enables.shadows_highlights;
        let more = self.sh_more;
        let sh = &mut self.st.proc.shadows_highlights;
        for (title, r) in [
            ("Shadows", &mut sh.shadows),
            ("Highlights", &mut sh.highlights),
        ] {
            theme::label(ui, title);
            let mut a = (r.amount * 100.0).round();
            if nslider(ui, "Amount:", &mut a, 0.0..=100.0, 1.0, 0, "%", on) {
                r.amount = a / 100.0;
            }
            if more {
                let mut t = (r.tone * 100.0).round();
                if nslider(ui, "Tone:", &mut t, 0.0..=100.0, 1.0, 0, "%", on) {
                    r.tone = t / 100.0;
                }
                nslider(ui, "Radius:", &mut r.radius, 1.0..=1000.0, 1.0, 0, "px", on);
            }
        }
        if more {
            theme::label(ui, "Adjustments");
            let mut c = (sh.color * 100.0).round();
            if nslider(ui, "Color:", &mut c, -100.0..=100.0, 1.0, 0, "", on) {
                sh.color = c / 100.0;
            }
            let mut m = (sh.midtone_contrast * 100.0).round();
            if nslider(ui, "Midtone:", &mut m, -100.0..=100.0, 1.0, 0, "", on) {
                sh.midtone_contrast = m / 100.0;
            }
        }
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            ui.checkbox(
                &mut self.sh_more,
                egui::RichText::new("Show more options").color(theme::pal().text_dim),
            )
            .on_hover_text(
                "Tone: how far into the midtones each acts. Radius: the size of the \
                 neighbourhood that decides what is a shadow or a highlight, in pixels of a \
                 full-resolution scan (the preview is scaled to match). Color: saturation of \
                 the adjusted areas. Midtone: contrast of the midtones.",
            );
        });
    }

    /// OpenCoolScan's "HDR / Dodge & Burn" palette: exposure fusion of HDR scans and the
    /// dodge & burn brush of image windows.
    fn p_local(&mut self, ui: &mut Ui) {
        let pl = theme::pal();
        let on = self.st.enables.local;
        let doc = match self.target {
            crate::app::Target::Doc(id) => self.docs.iter().find(|d| d.id == id),
            crate::app::Target::Scan => None,
        };
        let hdr = doc
            .and_then(|d| d.raw.as_ref())
            .filter(|r| r.is_hdr())
            .cloned();
        let editable = doc.is_some_and(|d| d.raw.is_some());

        theme::label(ui, "HDR Fusion");
        let mut f = self.st.proc.hdr_fusion * 100.0;
        if nslider(ui, "Fusion:", &mut f, 0.0..=100.0, 5.0, 0, "%", on) {
            self.st.proc.hdr_fusion = f / 100.0;
        }
        let note = match (&hdr, doc.is_some()) {
            (Some(r), _) => format!(
                "This image: {} exposures ({} EV).",
                r.ev.len(),
                r.ev.iter()
                    .map(|e| format!("{e:+.1}"))
                    .collect::<Vec<_>>()
                    .join(" / ")
            ),
            (None, true) => "This image has a single exposure: fusion does not apply.".into(),
            (None, false) => {
                if self.st.hdr_ev > 0.0 {
                    format!(
                        "Previews and scans: 3 exposures, \u{b1}{} EV (Scanner Extras).",
                        self.st.hdr_ev
                    )
                } else {
                    "Turn on HDR Scanning in Scanner Extras to scan 3 exposures.".into()
                }
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.add_space(20.0);
            ui.label(egui::RichText::new(note).small().color(pl.text_dim));
        });
        theme::etched(ui);

        theme::label(ui, "Highlights");
        let mut r = self.st.proc.highlight_recovery * 100.0;
        if nslider(ui, "Recovery:", &mut r, 0.0..=100.0, 5.0, 0, "%", on) {
            self.st.proc.highlight_recovery = r / 100.0;
        }
        let mut c = self.st.proc.highlight_clarity * 100.0;
        if nslider(ui, "Clarity:", &mut c, 0.0..=100.0, 5.0, 0, "%", on) {
            self.st.proc.highlight_clarity = c / 100.0;
        }
        ui.horizontal_wrapped(|ui| {
            ui.add_space(20.0);
            ui.label(
                egui::RichText::new(
                    "Recovery brings back what the rendering clips to white (a sky); Clarity shows its clouds and calms its grain. Darker tones are left as they are. Works on any scan.",
                )
                .small()
                .color(pl.text_dim),
            );
        });
        theme::etched(ui);

        theme::label(ui, "Dodge & Burn");
        let can_paint = on && editable;
        if !can_paint {
            self.brush_on = false;
        }
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            let paint = egui::Button::new(if self.brush_on { "Painting" } else { "Paint" })
                .selected(self.brush_on)
                .min_size(Vec2::new(72.0, 20.0));
            if ui
                .add_enabled(can_paint, paint)
                .on_hover_text("Paint on the image window being edited (left drag). Middle or right drag pans; [ and ] change the size; Ctrl+Z undoes a stroke.")
                .on_disabled_hover_text("Click an image window to edit it, then paint on it.")
                .clicked()
            {
                self.brush_on = !self.brush_on;
            }
            ui.add_space(6.0);
            ui.add_enabled_ui(on, |ui| {
                ui.radio_value(&mut self.st.brush.dodge, true, "Dodge")
                    .on_hover_text("Lighten");
                ui.radio_value(&mut self.st.brush.dodge, false, "Burn")
                    .on_hover_text("Darken");
            });
        });
        nslider(
            ui,
            "Exposure:",
            &mut self.st.brush.amount,
            0.1..=3.0,
            0.1,
            1,
            "EV",
            on,
        );
        let mut size = self.st.brush.size * 100.0;
        if nslider(ui, "Size:", &mut size, 0.5..=50.0, 0.5, 1, "%", on) {
            self.st.brush.size = size / 100.0;
        }
        let mut feather = self.st.brush.feather * 100.0;
        if nslider(ui, "Feather:", &mut feather, 0.0..=100.0, 5.0, 0, "%", on) {
            self.st.brush.feather = feather / 100.0;
        }
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            ui.add_enabled(
                on,
                egui::Checkbox::new(&mut self.st.brush.show_mask, "Show painted areas"),
            );
        });
        let n = self.st.proc.local.len();
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            if ui
                .add_enabled(on && n > 0, egui::Button::new("Undo Stroke"))
                .clicked()
            {
                self.st.proc.local.pop();
            }
            if ui
                .add_enabled(on && n > 0, egui::Button::new("Clear All"))
                .clicked()
            {
                self.st.proc.local.clear();
            }
            ui.label(
                egui::RichText::new(format!("{n} stroke{}", if n == 1 { "" } else { "s" }))
                    .color(pl.text_dim),
            );
        });
        if hdr.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(20.0);
                ui.label(
                    egui::RichText::new(
                        "Burning a highlight uses the darker exposure, dodging a shadow the brighter one.",
                    )
                    .small()
                    .color(pl.text_dim),
                );
            });
        }
    }
}
